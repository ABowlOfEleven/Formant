//! `formant-audio` - OS audio I/O backends.
//!
//! One mic in, the DSP callback, and the result fanned out to one or more
//! outputs: a low-latency monitor for the user's headphones, and the virtual
//! microphone that other apps select as their mic.
//!
//! - Windows: WASAPI in shared, event-driven mode ([`WasapiBackend`]). The
//!   virtual microphone is a separate virtual-cable product.
//! - Linux: PipeWire ([`PipewireBackend`]). Formant makes the virtual
//!   microphone itself.
//!
//! The app uses the platform-neutral names: [`Backend`], [`devices`],
//! [`select`], [`hotkeys`], [`Stats`].

#[cfg(any(windows, target_os = "linux"))]
pub mod com;
#[cfg(any(windows, target_os = "linux"))]
pub mod devices;
#[cfg(any(windows, target_os = "linux"))]
mod feed;
#[cfg(any(windows, target_os = "linux"))]
pub mod hotkeys;
#[cfg(any(windows, target_os = "linux"))]
pub mod select;
#[cfg(any(windows, target_os = "linux"))]
mod stats;

#[cfg(windows)]
pub mod client;
#[cfg(windows)]
pub mod duplex;
#[cfg(windows)]
mod keys_windows;
#[cfg(windows)]
pub mod wasapi_devices;

#[cfg(target_os = "linux")]
mod keys_linux;
#[cfg(target_os = "linux")]
pub mod pipewire_backend;
#[cfg(target_os = "linux")]
pub mod pipewire_devices;

#[cfg(any(windows, target_os = "linux"))]
pub use hotkeys::{Action, SharedBindings};
#[cfg(any(windows, target_os = "linux"))]
pub use select::{default_device_name, resolve, role_for, Routing};
#[cfg(any(windows, target_os = "linux"))]
pub use stats::Stats;

#[cfg(windows)]
pub use duplex::WasapiBackend;
/// The audio backend for this system.
#[cfg(windows)]
pub type Backend = WasapiBackend;

#[cfg(target_os = "linux")]
pub use pipewire_backend::PipewireBackend;
/// The audio backend for this system.
#[cfg(target_os = "linux")]
pub type Backend = PipewireBackend;
