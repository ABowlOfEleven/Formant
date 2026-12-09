//! Host-side `IBStream` over memory, and the full saved state of a plugin.
//!
//! A plugin writes its state into a stream that the host supplies
//! (`getState`) and reads it back from one (`setState`). This is the only way
//! to keep what a plugin holds outside its parameters: a loaded impulse
//! response, an internal preset name, a drawn curve.

use std::cell::RefCell;

use vst3::Steinberg::{
    int32, int64, kInvalidArgument, kResultOk, tresult, IBStream, IBStreamTrait,
    IBStream_::IStreamSeekMode_::{kIBSeekCur, kIBSeekEnd, kIBSeekSet},
};
use vst3::{Class, ComPtr, ComWrapper};

/// The most state Formant keeps for one plugin, per half. A larger state is
/// not saved (the parameters still are). This also bounds what a shared
/// preset can make Formant hand to a plugin.
pub const MAX_STATE_BYTES: usize = 4 * 1024 * 1024;

/// The saved state of one plugin: the processor half and the controller half.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginState {
    pub component: Vec<u8>,
    pub controller: Vec<u8>,
}

impl PluginState {
    pub fn is_empty(&self) -> bool {
        self.component.is_empty() && self.controller.is_empty()
    }
}

/// Bytes as lowercase hex text, for a preset file.
pub fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        text.push(DIGITS[(b >> 4) as usize] as char);
        text.push(DIGITS[(b & 15) as usize] as char);
    }
    text
}

/// Parse hex text. `None` if it is not hex, has an odd length, or is longer
/// than [`MAX_STATE_BYTES`] allows.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(2) || text.len() / 2 > MAX_STATE_BYTES {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    text.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

struct Inner {
    data: Vec<u8>,
    pos: usize,
    /// Set when a write would pass the size limit; the state is then dropped.
    overflow: bool,
}

/// A growable memory stream. The plugin only sees `IBStream`.
pub(crate) struct MemoryStream {
    inner: RefCell<Inner>,
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut std::ffi::c_void, num_bytes: int32, num_read: *mut int32) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let mut inner = self.inner.borrow_mut();
        let start = inner.pos.min(inner.data.len());
        let n = (num_bytes as usize).min(inner.data.len() - start);
        // SAFETY: the plugin gives a buffer of at least `num_bytes` bytes.
        std::ptr::copy_nonoverlapping(inner.data.as_ptr().add(start), buffer as *mut u8, n);
        inner.pos = start + n;
        if !num_read.is_null() {
            *num_read = n as int32;
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut std::ffi::c_void, num_bytes: int32, num_written: *mut int32) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let mut inner = self.inner.borrow_mut();
        let n = num_bytes as usize;
        let end = inner.pos.saturating_add(n);
        if end > MAX_STATE_BYTES {
            inner.overflow = true;
            if !num_written.is_null() {
                *num_written = 0;
            }
            return kInvalidArgument;
        }
        if inner.data.len() < end {
            inner.data.resize(end, 0);
        }
        let pos = inner.pos;
        // SAFETY: the plugin gives a buffer of at least `num_bytes` bytes.
        std::ptr::copy_nonoverlapping(buffer as *const u8, inner.data.as_mut_ptr().add(pos), n);
        inner.pos = end;
        if !num_written.is_null() {
            *num_written = n as int32;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let mut inner = self.inner.borrow_mut();
        let base = match mode {
            m if m == kIBSeekSet as int32 => 0,
            m if m == kIBSeekCur as int32 => inner.pos as int64,
            m if m == kIBSeekEnd as int32 => inner.data.len() as int64,
            _ => return kInvalidArgument,
        };
        let target = base.saturating_add(pos);
        if target < 0 || target as u64 > MAX_STATE_BYTES as u64 {
            return kInvalidArgument;
        }
        inner.pos = target as usize;
        if !result.is_null() {
            *result = target;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        *pos = self.inner.borrow().pos as int64;
        kResultOk
    }
}

/// A stream with the wrapper that owns it, so the host can read the bytes
/// back after the plugin has written them.
pub(crate) struct HostStream {
    wrapper: ComWrapper<MemoryStream>,
    ptr: ComPtr<IBStream>,
}

impl HostStream {
    /// A stream that holds `data`, positioned at the start.
    pub(crate) fn new(data: Vec<u8>) -> Option<Self> {
        let wrapper = ComWrapper::new(MemoryStream {
            inner: RefCell::new(Inner { data, pos: 0, overflow: false }),
        });
        let ptr = wrapper.to_com_ptr::<IBStream>()?;
        Some(Self { wrapper, ptr })
    }

    pub(crate) fn as_ptr(&self) -> *mut IBStream {
        self.ptr.as_ptr()
    }

    /// What the plugin wrote. `None` if it wrote more than the size limit.
    pub(crate) fn into_bytes(self) -> Option<Vec<u8>> {
        let mut inner = self.wrapper.inner.borrow_mut();
        if inner.overflow {
            return None;
        }
        Some(std::mem::take(&mut inner.data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes: Vec<u8> = (0..=255).collect();
        let text = to_hex(&bytes);
        assert_eq!(text.len(), 512);
        assert_eq!(from_hex(&text), Some(bytes));
        assert_eq!(from_hex(""), Some(Vec::new()));
    }

    #[test]
    fn bad_hex_is_refused() {
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex("+1"), None);
    }

    #[test]
    fn stream_writes_seeks_and_reads() {
        let stream = HostStream::new(Vec::new()).unwrap();
        let s = &*stream.wrapper;
        unsafe {
            let mut src = *b"formant!";
            let mut done = 0;
            assert_eq!(s.write(src.as_mut_ptr().cast(), 8, &mut done), kResultOk);
            assert_eq!(done, 8);

            let mut at = 0;
            assert_eq!(s.seek(-4, kIBSeekEnd as int32, &mut at), kResultOk);
            assert_eq!(at, 4);
            let mut dst = [0u8; 16];
            assert_eq!(s.read(dst.as_mut_ptr().cast(), 16, &mut done), kResultOk);
            assert_eq!(done, 4);
            assert_eq!(&dst[..4], b"ant!");
            assert_eq!(s.seek(-1, kIBSeekSet as int32, &mut at), kInvalidArgument);
        }
        assert_eq!(stream.into_bytes().unwrap(), b"formant!");
    }

    #[test]
    fn a_state_over_the_limit_is_dropped() {
        let stream = HostStream::new(Vec::new()).unwrap();
        unsafe {
            let mut at = 0;
            stream.wrapper.seek(MAX_STATE_BYTES as int64, kIBSeekSet as int32, &mut at);
            let mut byte = [1u8];
            let mut done = 0;
            assert_eq!(stream.wrapper.write(byte.as_mut_ptr().cast(), 1, &mut done), kInvalidArgument);
        }
        assert!(stream.into_bytes().is_none());
    }
}
