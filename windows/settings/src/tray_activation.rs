//! Tray launches can bring the existing settings draft to the foreground.
use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};
use windows::{
    core::{w, BOOL, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        UI::{
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
};

static NEW_WORD: AtomicBool = AtomicBool::new(false);
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();

fn marker() -> &'static HSTRING {
    static KEY: OnceLock<HSTRING> = OnceLock::new();
    KEY.get_or_init(|| {
        let path = std::env::current_exe().unwrap_or_default();
        let digest = Sha256::digest(path.to_string_lossy().to_lowercase().as_bytes());
        format!(
            "MyWubi.Settings.{}",
            u64::from_le_bytes(digest[..8].try_into().unwrap())
        )
        .into()
    })
}
fn message() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| unsafe { RegisterWindowMessageW(w!("MyWubi.Settings.NewWord.v1")) })
}
unsafe extern "system" fn find(hwnd: HWND, l: LPARAM) -> BOOL {
    if !GetPropW(hwnd, PCWSTR(marker().as_ptr())).is_invalid() {
        *(l.0 as *mut HWND) = hwnd;
        return false.into();
    }
    true.into()
}
pub fn activate(new_word: bool) -> bool {
    let mut hwnd = HWND::default();
    unsafe {
        let _ = EnumWindows(Some(find), LPARAM(&mut hwnd as *mut HWND as isize));
        if hwnd.is_invalid() {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        !new_word || PostMessageW(Some(hwnd), message(), WPARAM(0), LPARAM(0)).is_ok()
    }
}
pub fn register(cc: &eframe::CreationContext<'_>) {
    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win.hwnd.get() as _);
    unsafe {
        if message() != 0 && SetWindowSubclass(hwnd, Some(dispatch), 1, 0).as_bool() {
            let _ = CONTEXT.set(cc.egui_ctx.clone());
            let _ = SetPropW(hwnd, PCWSTR(marker().as_ptr()), Some(HANDLE(1 as _)));
        }
    }
}
unsafe extern "system" fn dispatch(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == message() {
        NEW_WORD.store(true, Ordering::Release);
        if let Some(ctx) = CONTEXT.get() {
            ctx.request_repaint();
        }
        return LRESULT(0);
    }
    DefSubclassProc(hwnd, msg, w, l)
}
pub fn take_new_word() -> bool {
    NEW_WORD.swap(false, Ordering::AcqRel)
}
