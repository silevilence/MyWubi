//! Notification-area UI runs only in the elected desktop service process.
use std::{
    cell::{Cell, RefCell},
    io,
    path::PathBuf,
    process::Command,
    sync::mpsc::{self, Receiver, Sender},
};
use tip_manager::{engine_startup, runtime_package};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

pub(super) enum Event {
    Restart(Sender<Result<(), String>>),
    Reload(Sender<Result<(), String>>),
}

pub(super) fn desktop_owner() -> Option<bool> {
    let mut shell_pid = 0;
    unsafe {
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut shell_pid));
    }
    model_ipc::session_pipe::desktop_owner(shell_pid).ok()?
}

pub(super) fn start(elevated: bool) -> Option<Receiver<Event>> {
    let helper = std::env::current_exe().ok()?;
    let dir = helper.parent()?.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("MyWubi tray".into())
        .spawn(move || {
            let state = Tray {
                // An elevated shell must only execute the helper already running in this process.
                program: if elevated {
                    helper
                } else {
                    engine_startup::shell_for(&dir)
                },
                shell: engine_startup::shell_for(&dir),
                dir,
                tx,
                explorer: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
                visible: Cell::new(false),
                restarting: RefCell::new(None),
            };
            if state.retired() {
                return;
            }
            if let Err(error) = unsafe { state.run() } {
                log::warn!("无法建立托盘：{error}");
            }
        })
        .ok()?;
    Some(rx)
}

struct Tray {
    program: PathBuf,
    shell: PathBuf,
    dir: PathBuf,
    tx: Sender<Event>,
    explorer: u32,
    visible: Cell<bool>,
    restarting: RefCell<Option<Receiver<Result<(), String>>>>,
}
const CALLBACK: u32 = WM_APP + 40;
const RESTART: usize = 1;
const SETTINGS: usize = 2;
const WORD: usize = 3;
const LOGON: usize = 4;
const RELOAD: usize = 5;
impl Tray {
    unsafe fn run(&self) -> windows::core::Result<()> {
        let module = GetModuleHandleW(None)?;
        let class = w!("MyWubi.InputEngine.Tray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        // A hidden top-level window also receives Explorer's TaskbarCreated broadcast.
        let hwnd = CreateWindowExW(
            Default::default(),
            class,
            w!("MyWubi 输入引擎"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            Some(self as *const _ as _),
        )?;
        self.add(hwnd);
        SetTimer(Some(hwnd), 1, 3000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
    unsafe fn data(&self, hwnd: HWND) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            ..Default::default()
        };
        data.hIcon = LoadIconW(GetModuleHandleW(None).ok().map(Into::into), PCWSTR(1 as _))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();
        let mut tip = [0; 128];
        for (slot, c) in tip.iter_mut().zip("MyWubi 输入引擎".encode_utf16()) {
            *slot = c;
        }
        data.szTip = tip;
        data
    }
    unsafe fn add(&self, hwnd: HWND) {
        self.visible
            .set(Shell_NotifyIconW(NIM_ADD, &self.data(hwnd)).as_bool());
    }
    unsafe fn menu(&self, hwnd: HWND) -> windows::core::Result<()> {
        let menu = CreatePopupMenu()?;
        let result = (|| {
            AppendMenuW(menu, MF_STRING, WORD, w!("快速造词"))?;
            AppendMenuW(menu, MF_STRING, SETTINGS, w!("打开设置"))?;
            let restart = if self.restarting.borrow().is_some() {
                MF_GRAYED
            } else {
                MF_STRING
            };
            AppendMenuW(menu, restart, RELOAD, w!("重新加载码表"))?;
            AppendMenuW(menu, restart, RESTART, w!("重启引擎"))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            let check = if engine_startup::enabled(&self.shell).unwrap_or(false) {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            AppendMenuW(menu, MF_STRING | check, LOGON, w!("登录时启动"))?;
            let mut pt = POINT::default();
            GetCursorPos(&mut pt)?;
            let _ = SetForegroundWindow(hwnd);
            let selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            self.action(selected.0 as usize);
            Ok(())
        })();
        let _ = DestroyMenu(menu);
        result
    }
    fn action(&self, id: usize) {
        let result: io::Result<()> = match id {
            WORD | SETTINGS => Command::new(&self.program)
                .arg(if id == WORD {
                    "--new-word"
                } else {
                    "--show-settings"
                })
                .spawn()
                .map(|_| ()),
            RELOAD | RESTART => {
                let (reply, done) = mpsc::channel();
                self.tx
                    .send(if id == RELOAD {
                        Event::Reload(reply)
                    } else {
                        Event::Restart(reply)
                    })
                    .map(|()| {
                        self.restarting.replace(Some(done));
                    })
                    .map_err(|_| io::ErrorKind::BrokenPipe.into())
            }
            LOGON => engine_startup::enabled(&self.shell)
                .and_then(|enabled| engine_startup::set_enabled(&self.shell, !enabled)),
            _ => Ok(()),
        };
        if let Err(error) = result {
            log::warn!("托盘操作失败：{error}");
        }
    }
    unsafe fn show_restart_result(&self, hwnd: HWND) {
        let result = match self.restarting.borrow().as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(result)) => result,
            Some(Err(mpsc::TryRecvError::Disconnected)) => Err("后台连接已关闭".into()),
            _ => return,
        };
        self.restarting.take();
        let mut data = self.data(hwnd);
        data.uFlags = NIF_INFO;
        let text = match result {
            Ok(()) => {
                data.dwInfoFlags = NIIF_INFO;
                "引擎已就绪。正在输入的词会在结束后切换。".to_owned()
            }
            Err(error) => {
                data.dwInfoFlags = NIIF_ERROR;
                format!("更新失败，继续使用原引擎。{error}")
            }
        };
        let mut info = [0; 256];
        for (slot, ch) in info[..255].iter_mut().zip(text.encode_utf16()) {
            *slot = ch;
        }
        data.szInfo = info;
        let mut title = [0; 64];
        for (slot, ch) in title.iter_mut().zip("MyWubi 输入引擎".encode_utf16()) {
            *slot = ch;
        }
        data.szInfoTitle = title;
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
    fn retired(&self) -> bool {
        if !self.shell.is_file() {
            return true;
        }
        if !runtime_package::is_installed_engine(&self.dir)
            && runtime_package::debug_root(&self.dir).is_none()
        {
            return false;
        }
        self.dir
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| runtime_package::active(p).ok())
            .is_some_and(|v| {
                self.dir
                    .file_name()
                    .is_none_or(|name| name != std::ffi::OsStr::new(&v.to_string()))
            })
    }
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(l.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as _);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Tray;
    if let Some(tray) = ptr.as_ref() {
        if msg == tray.explorer && msg != 0 {
            tray.add(hwnd);
            return LRESULT(0);
        }
        match msg {
            CALLBACK => {
                match l.0 as u32 {
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        if let Err(e) = tray.menu(hwnd) {
                            log::warn!("打开托盘菜单失败：{e}");
                        }
                    }
                    WM_LBUTTONDBLCLK => tray.action(SETTINGS),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_TIMER => {
                tray.show_restart_result(hwnd);
                if tray.retired() {
                    let _ = DestroyWindow(hwnd);
                } else if !tray.visible.get() {
                    tray.add(hwnd);
                }
                return LRESULT(0);
            }
            WM_DESTROY => {
                let _ = Shell_NotifyIconW(NIM_DELETE, &tray.data(hwnd));
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, w, l)
}
