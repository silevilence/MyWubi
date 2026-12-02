//! Stable TSF entry. Both the pinned baseline and active version are stored
//! in machine-protected directories beside this module.
#![cfg(windows)]

use core::ffi::c_void;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::core::{s, GUID, HRESULT, HSTRING};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, E_POINTER, HMODULE, S_FALSE};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
mod service;

type GetClass = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
#[derive(Clone, Copy)]
struct Exports {
    class: GetClass,
    ready: unsafe extern "system" fn(*mut c_void) -> i32,
    route: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
}
static MODULE: AtomicUsize = AtomicUsize::new(0);
const ENGINE: &str = if cfg!(target_arch = "x86") {
    "im_engine_x86.dll"
} else {
    "im_engine.dll"
};

#[no_mangle]
pub extern "system" fn DllMain(module: HMODULE, reason: u32, _: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module.0 as usize, Ordering::Relaxed);
    }
    1
}

fn own_path() -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let module = HMODULE(MODULE.load(Ordering::Relaxed) as *mut _);
    let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    (len > 0 && len < buf.len()).then(|| PathBuf::from(OsString::from_wide(&buf[..len])))
}

fn package_directory(original: &Path, version: &semver::Version) -> Option<PathBuf> {
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    if !original.ends_with("entry") {
        return None;
    }
    Some(
        original
            .parent()?
            .join("versions")
            .join(version.to_string()),
    )
}

fn selected_directory(original: &Path) -> Option<PathBuf> {
    if !original.ends_with("entry") {
        return None;
    }
    let version = tip_manager::runtime_package::active(original.parent()?).ok()?;
    package_directory(original, &version)
}

fn baseline_directory(original: &Path) -> Option<PathBuf> {
    let version = std::fs::read_to_string(original.join("baseline-version")).ok()?;
    package_directory(original, &version.trim().parse().ok()?)
}

fn factory(directory: &Path) -> Option<Exports> {
    use std::os::windows::fs::OpenOptionsExt;
    type Loaded = (Exports, Option<std::fs::File>);
    static MODULES: OnceLock<Mutex<std::collections::HashMap<PathBuf, Loaded>>> = OnceLock::new();
    let modules = MODULES.get_or_init(Default::default);
    let mut loaded = modules.lock().ok()?;
    if let Some((entry, _)) = loaded.get(directory) {
        return Some(*entry);
    }
    let lease = std::fs::File::options()
        .read(true)
        .share_mode(1)
        .open(directory.join("lease"))
        .ok();
    if lease.is_none() && !cfg!(test) {
        return None;
    }
    let path = HSTRING::from(directory.join(ENGINE).as_os_str());
    // Rust engine globals, TSF callbacks and its watcher threads may outlive
    // a service. Retain the module for as long as the host process is alive.
    let module = unsafe { LoadLibraryExW(&path, None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()? };
    let addresses = unsafe {
        (
            GetProcAddress(module, s!("DllGetClassObject")),
            GetProcAddress(module, s!("MyWubiCanSwitchEngineV1")),
            GetProcAddress(module, s!("MyWubiSetKeyRoutingV1")),
        )
    };
    let (Some(class), Some(ready), Some(route)) = addresses else {
        unsafe {
            let _ = windows::Win32::Foundation::FreeLibrary(module);
        }
        return None;
    };
    let entry = unsafe {
        Exports {
            class: std::mem::transmute::<unsafe extern "system" fn() -> isize, GetClass>(class),
            ready: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut c_void) -> i32,
            >(ready),
            route: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
            >(route),
        }
    };
    loaded.insert(directory.to_owned(), (entry, lease));
    Some(entry)
}

/// # Safety
/// The caller must supply valid COM identifiers and a writable interface pointer.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = std::ptr::null_mut();
    if *clsid != tip_manager::guids::CLSID_TEXT_SERVICE {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let Some(path) = own_path() else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let Some(original) = path.parent() else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    service::class_object(original.to_owned(), &*iid, out)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[no_mangle]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    let Some(path) = own_path() else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let Some(path) = path.to_str() else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    match tip_manager::install_bundle(path) {
        Ok(()) => HRESULT(0),
        Err(_) => windows::Win32::Foundation::E_FAIL,
    }
}

#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    let Some(path) = own_path() else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    match tip_manager::uninstall_bundle(&path) {
        Ok(()) => HRESULT(0),
        Err(_) => windows::Win32::Foundation::E_FAIL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_only_select_children_of_the_provisioned_runtime() {
        let base = Path::new(r"C:\MyWubi Runtime\entry");
        assert_eq!(
            package_directory(base, &"1.3.0".parse().unwrap()).unwrap(),
            base.parent().unwrap().join("versions/1.3.0")
        );
        assert!(
            package_directory(Path::new(r"C:\apps\current"), &"1.3.0".parse().unwrap()).is_none()
        );
        assert!(package_directory(base, &"1.3.0-alpha".parse().unwrap()).is_none());
    }
}
