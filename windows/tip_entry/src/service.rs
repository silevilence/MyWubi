//! Open the class factory from the selected protected generation.
use std::{ffi::c_void, path::PathBuf};
use windows::{core::{GUID,HRESULT}, Win32::Foundation::CLASS_E_CLASSNOTAVAILABLE};

pub(super) unsafe fn class_object(entry: PathBuf, iid: &GUID, out: *mut *mut c_void) -> HRESULT {
    let engine = super::selected_directory(&entry)
        .and_then(|p| super::factory(&p))
        .or_else(|| super::baseline_directory(&entry).and_then(|p| super::factory(&p)));
    match engine {
        Some(exports) => (exports.class)(&tip_manager::guids::CLSID_TEXT_SERVICE, iid, out),
        None => CLASS_E_CLASSNOTAVAILABLE,
    }
}
