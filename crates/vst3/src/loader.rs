//! Load a VST3 module and enumerate its classes via the COM plugin factory.
//!
//! For discovery we load (`Module::open`), enumerate with
//! `IPluginFactory::getClassInfo`, and unload. The audio-processing host keeps
//! the module resident through the same `Module` type. The OS-specific load,
//! entry and unload steps live in `module.rs`; this file is shared.

use std::path::Path;

use vst3::Steinberg::{
    kResultOk, IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2,
};

use crate::module::Module;
use crate::RawClass;

/// Load `binary`, enumerate its factory classes, then unload.
pub fn load_classes(binary: &Path) -> Vec<RawClass> {
    let mut classes = Vec::new();
    let Ok((module, factory)) = Module::open(binary) else {
        return classes;
    };

    // SAFETY: the factory is valid while the module is loaded; it is released
    // (dropped) below before the module unloads.
    unsafe {
        // Prefer IPluginFactory2 (gives sub-categories + vendor); fall back to
        // the base factory's plainer class info.
        if let Some(factory2) = factory.cast::<IPluginFactory2>() {
            let count = factory2.countClasses();
            for i in 0..count {
                let mut info: PClassInfo2 = std::mem::zeroed();
                if factory2.getClassInfo2(i, &mut info) == kResultOk {
                    classes.push(RawClass {
                        category: cstr(&info.category),
                        name: cstr(&info.name),
                        cid_hex: tuid_hex(&info.cid),
                        sub_categories: split_subcats(&info.subCategories),
                        vendor: cstr(&info.vendor),
                    });
                }
            }
        } else {
            let count = factory.countClasses();
            for i in 0..count {
                let mut info: PClassInfo = std::mem::zeroed();
                if factory.getClassInfo(i, &mut info) == kResultOk {
                    classes.push(RawClass {
                        category: cstr(&info.category),
                        name: cstr(&info.name),
                        cid_hex: tuid_hex(&info.cid),
                        sub_categories: Vec::new(),
                        vendor: String::new(),
                    });
                }
            }
        }
    }

    // Release the factory before the module exit runs and the library unloads.
    drop(factory);
    drop(module);
    classes
}

fn cstr(buf: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn tuid_hex(cid: &[std::ffi::c_char]) -> String {
    cid.iter().map(|&b| format!("{:02X}", b as u8)).collect()
}

/// VST3 sub-categories are a single pipe-separated string, e.g. "Fx|Dynamics".
fn split_subcats(buf: &[std::ffi::c_char]) -> Vec<String> {
    cstr(buf)
        .split('|')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}
