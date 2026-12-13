//! Host `IMessage` and `IAttributeList`: the objects a plugin asks the host
//! for (`IHostApplication::createInstance`) to send data between its
//! processor and its controller. Some plugins send all of their meter and
//! graph data this way.
//!
//! A message can be made on one thread and read on another, so the contents
//! are behind locks.

use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::sync::Mutex;

use vst3::Steinberg::Vst::IAttributeList_::AttrID;
use vst3::Steinberg::Vst::{IAttributeList, IAttributeListTrait, IMessage, IMessageTrait, TChar};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultOk, tresult, FIDString};
use vst3::{Class, ComPtr, ComWrapper};

enum Value {
    Int(i64),
    Float(f64),
    /// UTF-16 with no end mark.
    Text(Vec<u16>),
    Binary(Vec<u8>),
}

/// The longest text attribute, in UTF-16 units. A text with no end mark would
/// otherwise be read without limit.
const MAX_TEXT: usize = 1 << 20;

struct Attributes {
    values: Mutex<HashMap<Vec<u8>, Value>>,
}

impl Attributes {
    unsafe fn set(&self, id: AttrID, value: Value) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        let key = CStr::from_ptr(id).to_bytes().to_vec();
        self.values.lock().unwrap_or_else(|e| e.into_inner()).insert(key, value);
        kResultOk
    }

    /// Run `read` on the value of `id`. `read` says if the value had the
    /// right type.
    unsafe fn get(&self, id: AttrID, read: impl FnOnce(&Value) -> bool) -> tresult {
        if id.is_null() {
            return kInvalidArgument;
        }
        let values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        match values.get(CStr::from_ptr(id).to_bytes()) {
            Some(value) if read(value) => kResultOk,
            _ => kResultFalse,
        }
    }
}

impl Class for Attributes {
    type Interfaces = (IAttributeList,);
}

impl IAttributeListTrait for Attributes {
    unsafe fn setInt(&self, id: AttrID, value: i64) -> tresult {
        self.set(id, Value::Int(value))
    }

    unsafe fn getInt(&self, id: AttrID, value: *mut i64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        self.get(id, |v| match v {
            Value::Int(x) => {
                *value = *x;
                true
            }
            _ => false,
        })
    }

    unsafe fn setFloat(&self, id: AttrID, value: f64) -> tresult {
        self.set(id, Value::Float(value))
    }

    unsafe fn getFloat(&self, id: AttrID, value: *mut f64) -> tresult {
        if value.is_null() {
            return kInvalidArgument;
        }
        self.get(id, |v| match v {
            Value::Float(x) => {
                *value = *x;
                true
            }
            _ => false,
        })
    }

    unsafe fn setString(&self, id: AttrID, string: *const TChar) -> tresult {
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut len = 0;
        while len < MAX_TEXT && *string.add(len) != 0 {
            len += 1;
        }
        self.set(id, Value::Text(std::slice::from_raw_parts(string, len).to_vec()))
    }

    unsafe fn getString(&self, id: AttrID, string: *mut TChar, size_in_bytes: u32) -> tresult {
        let room = size_in_bytes as usize / std::mem::size_of::<TChar>();
        if string.is_null() || room == 0 {
            return kInvalidArgument;
        }
        self.get(id, |v| match v {
            Value::Text(text) => {
                // The text is cut if the buffer is short; the end mark is always there.
                let n = text.len().min(room - 1);
                std::ptr::copy_nonoverlapping(text.as_ptr(), string, n);
                *string.add(n) = 0;
                true
            }
            _ => false,
        })
    }

    unsafe fn setBinary(&self, id: AttrID, data: *const c_void, size_in_bytes: u32) -> tresult {
        if data.is_null() && size_in_bytes != 0 {
            return kInvalidArgument;
        }
        let bytes = if size_in_bytes == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data as *const u8, size_in_bytes as usize).to_vec()
        };
        self.set(id, Value::Binary(bytes))
    }

    unsafe fn getBinary(&self, id: AttrID, data: *mut *const c_void, size_in_bytes: *mut u32) -> tresult {
        if data.is_null() || size_in_bytes.is_null() {
            return kInvalidArgument;
        }
        // The pointer stays good until the attribute is set again or the
        // message goes away, as the interface says.
        self.get(id, |v| match v {
            Value::Binary(bytes) => {
                *data = bytes.as_ptr() as *const c_void;
                *size_in_bytes = bytes.len() as u32;
                true
            }
            _ => false,
        })
    }
}

struct Message {
    id: Mutex<CString>,
    attributes: ComPtr<IAttributeList>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        // Good until the id is set again.
        self.id.lock().unwrap_or_else(|e| e.into_inner()).as_ptr()
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        let text = if id.is_null() { CString::default() } else { CStr::from_ptr(id).to_owned() };
        *self.id.lock().unwrap_or_else(|e| e.into_inner()) = text;
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        // Owned by the message: the caller gets no reference of its own.
        self.attributes.as_ptr()
    }
}

pub fn new_attributes() -> Option<ComPtr<IAttributeList>> {
    ComWrapper::new(Attributes { values: Mutex::new(HashMap::new()) }).to_com_ptr::<IAttributeList>()
}

pub fn new_message() -> Option<ComPtr<IMessage>> {
    let attributes = new_attributes()?;
    ComWrapper::new(Message { id: Mutex::new(CString::default()), attributes }).to_com_ptr::<IMessage>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_keeps_its_id_and_each_kind_of_attribute() {
        // SAFETY: every pointer points at a live local or a C string literal.
        unsafe {
            let message = new_message().unwrap();
            assert_eq!(CStr::from_ptr(message.getMessageID()).to_bytes(), b"");
            message.setMessageID(c"Meters".as_ptr());
            assert_eq!(CStr::from_ptr(message.getMessageID()).to_bytes(), b"Meters");

            let list = ComPtr::<IAttributeList>::from_raw(message.getAttributes()).unwrap();
            // `from_raw` took a reference that the message still owns.
            std::mem::forget(list.clone());

            assert_eq!(list.setInt(c"n".as_ptr(), -7), kResultOk);
            assert_eq!(list.setFloat(c"x".as_ptr(), 0.25), kResultOk);
            let text: Vec<u16> = "voix\0".encode_utf16().collect();
            assert_eq!(list.setString(c"s".as_ptr(), text.as_ptr()), kResultOk);
            assert_eq!(list.setBinary(c"b".as_ptr(), [1u8, 2, 3].as_ptr() as *const c_void, 3), kResultOk);

            let mut n = 0i64;
            assert_eq!(list.getInt(c"n".as_ptr(), &mut n), kResultOk);
            assert_eq!(n, -7);
            let mut x = 0f64;
            assert_eq!(list.getFloat(c"x".as_ptr(), &mut x), kResultOk);
            assert_eq!(x, 0.25);

            let mut out = [0xFFFFu16; 8];
            assert_eq!(list.getString(c"s".as_ptr(), out.as_mut_ptr(), 16), kResultOk);
            assert_eq!(&out[..5], &text[..]);
            // A short buffer gets a cut text with an end mark.
            let mut short = [0xFFFFu16; 3];
            assert_eq!(list.getString(c"s".as_ptr(), short.as_mut_ptr(), 6), kResultOk);
            assert_eq!(short, ['v' as u16, 'o' as u16, 0]);

            let mut data: *const c_void = std::ptr::null();
            let mut size = 0u32;
            assert_eq!(list.getBinary(c"b".as_ptr(), &mut data, &mut size), kResultOk);
            assert_eq!(std::slice::from_raw_parts(data as *const u8, size as usize), [1, 2, 3]);

            // A missing id and a wrong type both fail.
            assert_eq!(list.getInt(c"none".as_ptr(), &mut n), kResultFalse);
            assert_eq!(list.getInt(c"x".as_ptr(), &mut n), kResultFalse);
            assert_eq!(list.getInt(std::ptr::null(), &mut n), kInvalidArgument);
        }
    }
}
