//! Win32 透明分层候选框窗口。
//!
//! 独立线程 + `WS_EX_LAYERED` + `UpdateLayeredWindow` 贴图 + `ArcSwap` 无锁
//! 跨线程读取 + 16ms 定时器轮询。

use std::ffi::c_void;
use std::mem;
use std::sync::mpsc;
use std::thread::JoinHandle;

use arc_swap::ArcSwap;
use windows::core::w;
use windows::core::Interface;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::candidate_data::CandidateData;

/// 窗口类名（使用 w!() 宏）。
const CLASS_NAME: windows::core::PCWSTR = w!("MyWubiCandidateWindow");

const TIMER_ID: usize = 1;
const SET_OWNER: u32 = WM_APP + 1;
const TIMER_INTERVAL_MS: u32 = 16;
const SHUTDOWN_TIMEOUT_MS: u64 = 500;

/// `GWLP_USERDATA` 中嵌入的实例数据。
struct WindowData {
    data_src: std::sync::Arc<ArcSwap<CandidateData>>,
    target: HWND,
    hits: std::cell::RefCell<crate::candidate_renderer::HitMap>,
    pressed: std::cell::Cell<Option<ClickTarget>>,
    renderer: std::cell::RefCell<crate::candidate_renderer::Renderer>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ClickTarget {
    token: u64,
    id: usize,
    right: bool,
}

impl ClickTarget {
    fn is_current(self, view: &CandidateData) -> bool {
        // Local scroll buttons can also appear on a panel without a selection.
        view.visible && view.selection_token.unwrap_or_default() == self.token
    }
}

impl WindowData {
    fn item_at(&self, x: i32, y: i32, right: bool) -> Option<ClickTarget> {
        let hits = self.hits.borrow();
        if !hits.body.contains(x, y) {
            return None;
        }
        let (_, token, id) = hits.items.iter().find(|(rect, _, _)| {
            x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
        })?;
        // The TSF thread can publish a different page before the next timer tick.
        let view = self.data_src.load();
        let hit = ClickTarget {
            token: *token,
            id: *id,
            right,
        };
        (hit.is_current(&view) && (!right || view.selection_ids.contains(id))).then_some(hit)
    }

    fn end_press(&self, hwnd: HWND) -> Option<ClickTarget> {
        let pressed = self.pressed.take()?;
        unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
        }
        Some(pressed)
    }
}

/// 透明候选框窗口句柄（拥有窗口线程生命周期）。
pub struct CandidateWindow {
    join_handle: Option<JoinHandle<()>>,
    hwnd: HWND,
    attach_to_host: bool,
}

fn is_ica_station(name: &str) -> bool {
    name.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ICA-"))
}

fn citrix_host() -> bool {
    // A single-session VDA can host the editor with a console-style station name.
    // Inspect the already loaded VDA module, without loading Citrix on client PCs.
    std::env::var("SESSIONNAME").is_ok_and(|name| is_ica_station(&name))
        || unsafe {
            windows::Win32::System::LibraryLoader::GetModuleHandleW(w!("PicaWtsHook.dll")).is_ok()
        }
}

impl CandidateWindow {
    pub fn is_running(&self) -> bool {
        self.join_handle
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
            && unsafe { IsWindow(Some(self.hwnd)).as_bool() }
    }

    /// 在窗口线程中更新宿主，确保候选框位于 Windows 搜索等沉浸式窗口之上。
    pub fn set_owner(&self, owner: HWND) {
        if !self.attach_to_host {
            return;
        }
        unsafe {
            let _ = PostMessageW(
                Some(self.hwnd),
                SET_OWNER,
                WPARAM(0),
                LPARAM(owner.0 as isize),
            );
        }
    }

    /// 在独立线程中启动候选框窗口。
    pub fn spawn(
        data_src: std::sync::Arc<ArcSwap<CandidateData>>,
        owner: HWND,
        target: HWND,
    ) -> Self {
        let (hwnd_tx, hwnd_rx) = mpsc::channel::<isize>();
        // Cross-thread ownership joins the candidate and editor input queues. In
        // Citrix keep them independent at creation and on subsequent keystrokes.
        let attach_to_host = !citrix_host();
        let owner = if attach_to_host { owner.0 as isize } else { 0 };
        if !attach_to_host {
            log::info!("Citrix 候选窗使用独立输入队列 pid={}", std::process::id());
        }
        let target = target.0 as isize;
        // 安全创建窗口线程——失败时不 panic，避免崩溃宿主进程
        let join_handle = match std::thread::Builder::new()
            .name("MyWubiCandidateThread".into())
            .spawn(move || run_window_thread(data_src, hwnd_tx, owner, target))
        {
            Ok(h) => Some(h),
            Err(e) => {
                log::error!("候选窗口线程启动失败: {e}");
                return Self {
                    join_handle: None,
                    hwnd: HWND::default(),
                    attach_to_host,
                };
            }
        };
        let hwnd = match hwnd_rx.recv() {
            Ok(raw) => HWND(raw as *mut c_void),
            Err(e) => {
                log::error!("候选窗口线程未能发送 HWND: {e}");
                // join_handle 已有效但窗口未创建——join 之
                if let Some(h) = join_handle {
                    let _ = h.join();
                }
                return Self {
                    join_handle: None,
                    hwnd: HWND::default(),
                    attach_to_host,
                };
            }
        };
        Self {
            join_handle,
            hwnd,
            attach_to_host,
        }
    }

    /// 发送退出信号（WM_CLOSE, 最多重试 3 次）并等待线程结束（超时后分离）。
    pub fn shutdown(&mut self) {
        if self
            .join_handle
            .as_ref()
            .is_some_and(|thread| thread.is_finished())
        {
            if let Some(thread) = self.join_handle.take() {
                let _ = thread.join();
            }
            return;
        }
        if self.hwnd.0.is_null() || self.join_handle.is_none() {
            // 窗口未成功创建，无需关闭
            return;
        }
        if self.join_handle.is_some() {
            // 尝试发送关闭消息（最多重试 3 次，因为窗口线程可能还未初始化完成）
            for _ in 0..3 {
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Some(handle) = self.join_handle.take() {
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_millis(SHUTDOWN_TIMEOUT_MS);
                while std::time::Instant::now() < deadline {
                    if handle.is_finished() {
                        let _ = handle.join();
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                // 超时：分离线程避免阻塞 Deactivate
                log::warn!(
                    "候选窗口: 线程未在 {}ms 内退出，分离线程",
                    SHUTDOWN_TIMEOUT_MS
                );
                // handle 被 drop，线程分离（OS 回收资源）
            }
        }
    }
}

impl Drop for CandidateWindow {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ── 窗口线程 ──────────────────────────────────────────────────────

fn run_window_thread(
    data_src: std::sync::Arc<ArcSwap<CandidateData>>,
    hwnd_tx: mpsc::Sender<isize>,
    owner: isize,
    target: isize,
) {
    // MSAA marshals snapshots out of this window's apartment. Balance COM even
    // when window creation fails; the guard drops after the window is destroyed.
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { windows::Win32::System::Com::CoUninitialize() }
        }
    }
    let _apartment = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
        .ok()
        .map(|()| Apartment)
    };
    let hinstance = HINSTANCE(crate::module_handle() as *mut c_void);
    if hinstance.0.is_null() {
        log::error!("候选窗口: module_handle 未初始化");
        return;
    }

    // 窗口类只需注册一次（整个进程生命周期内有效）。
    // TSF 在同一进程中可能多次 Activate/Deactivate，重复注册会失败。
    static CLASS_REGISTERED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static REGISTER_ONCE: std::sync::Once = std::sync::Once::new();
    REGISTER_ONCE.call_once(|| {
        let class_name = CLASS_NAME;
        let wc = WNDCLASSW {
            style: WNDCLASS_STYLES(CS_HREDRAW.0 | CS_VREDRAW.0),
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: HICON::default(),
            hCursor: HCURSOR::default(),
            hbrBackground: HBRUSH::default(),
            lpszMenuName: windows::core::PCWSTR::null(),
            lpszClassName: class_name,
        };
        let ok = unsafe { RegisterClassW(&wc) } != 0;
        CLASS_REGISTERED.store(ok, std::sync::atomic::Ordering::Release);
        if !ok {
            let err = unsafe { windows::Win32::Foundation::GetLastError() };
            log::error!("候选窗口: RegisterClassW 失败, err={err:?}");
        }
    });
    if !CLASS_REGISTERED.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }

    // 创建窗口数据
    let window_data = Box::new(WindowData {
        data_src,
        target: HWND(target as *mut c_void),
        hits: Default::default(),
        pressed: Default::default(),
        renderer: Default::default(),
    });
    let window_data_ptr = Box::into_raw(window_data);

    // 创建分层窗口
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(
                WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0,
            ),
            CLASS_NAME,
            windows::core::PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            Some(HWND(owner as *mut c_void)),
            None,
            Some(hinstance),
            None,
        )
    } {
        Ok(h) => h,
        Err(e) => {
            log::error!("候选窗口: CreateWindowExW 失败: {e}");
            unsafe {
                let _ = Box::from_raw(window_data_ptr);
            }
            return;
        }
    };

    // 注意：class_name 变量在 Once 闭包内作用域，此处使用静态常量 CLASS_NAME。
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, window_data_ptr as _);
    }
    unsafe {
        let _ = SetTimer(Some(hwnd), TIMER_ID, TIMER_INTERVAL_MS, None);
    }

    // 将 HWND 发回给 CandidateWindow，以便 shutdown 时可以发消息。
    let _ = hwnd_tx.send(hwnd.0 as isize);

    // 消息泵（panic 安全）
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }));
    if let Err(e) = result {
        log::error!("候选窗口消息泵 panic: {:?}", e);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    // 清理
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let _ = DestroyWindow(hwnd);
    }
}

// ── 窗口过程 ──────────────────────────────────────────────────────

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETOBJECT if lparam.0 as i32 == OBJID_CLIENT.0 => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
            if ptr.is_null() {
                return LRESULT(0);
            }
            let data = &*ptr;
            let accessible: windows::Win32::UI::Accessibility::IAccessible =
                crate::candidate_accessibility::Accessible {
                    hwnd,
                    target: data.target,
                    items: data
                        .renderer
                        .borrow()
                        .accessible_items(&data.hits.borrow().items),
                    name: "MyWubi 候选与特殊输入".into(),
                }
                .into();
            windows::Win32::UI::Accessibility::LresultFromObject(
                &windows::Win32::UI::Accessibility::IAccessible::IID,
                wparam,
                &accessible,
            )
        }
        WM_NCHITTEST => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
            if !ptr.is_null() {
                // Returning HTTRANSPARENT in gaps can keep the editor and popup
                // waking each other. Only button handlers need a specific item.
                let mut point = POINT {
                    x: (lparam.0 as u16) as i16 as i32,
                    y: ((lparam.0 >> 16) as u16) as i16 as i32,
                };
                if ScreenToClient(hwnd, &mut point).as_bool()
                    && (*ptr).hits.borrow().body.contains(point.x, point.y)
                {
                    return LRESULT(HTCLIENT as isize);
                }
            }
            LRESULT(HTTRANSPARENT as isize)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR if lparam.0 as u16 as u32 == HTCLIENT => {
            if let Ok(cursor) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(cursor));
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
            if !ptr.is_null() {
                let data = &*ptr;
                let x = (lparam.0 as u16) as i16 as i32;
                let y = ((lparam.0 >> 16) as u16) as i16 as i32;
                let right = matches!(msg, WM_RBUTTONDOWN | WM_RBUTTONUP);
                let hit = data.item_at(x, y, right);
                if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
                    if data.pressed.get().is_some() {
                        data.end_press(hwnd);
                        return LRESULT(0);
                    }
                    data.pressed.set(hit);
                    if hit.is_some() {
                        SetCapture(hwnd);
                    }
                } else if let Some(click) = data.end_press(hwnd).filter(|p| Some(*p) == hit) {
                    use crate::candidate_dispatch::{RANK_MENU, SELECT};
                    use crate::candidate_renderer::{SCROLL_DOWN, SCROLL_UP};
                    match click.id {
                        SCROLL_UP => data.renderer.borrow_mut().scroll(-120.0),
                        SCROLL_DOWN => data.renderer.borrow_mut().scroll(120.0),
                        id if !data.target.is_invalid() => {
                            let _ = PostMessageW(
                                Some(data.target),
                                if click.right { RANK_MENU } else { SELECT },
                                WPARAM(click.token as usize),
                                LPARAM(id as isize),
                            );
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
            if !ptr.is_null() {
                let delta = ((wparam.0 >> 16) as u16) as i16;
                (*ptr).renderer.borrow_mut().scroll(-f32::from(delta));
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
            if !ptr.is_null() {
                (*ptr).pressed.set(None);
            }
            LRESULT(0)
        }
        SET_OWNER => {
            if GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) as isize != lparam.0 {
                SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, lparam.0 as _);
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_ID => {
            handle_timer(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // 宿主销毁时系统也会销毁 owned window，不能等消息泵退出后再取数据。
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ── 定时器处理 ────────────────────────────────────────────────────

fn handle_timer(hwnd: HWND) {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowData };
    if ptr.is_null() {
        return;
    }
    let window_data = unsafe { &*ptr };

    let data = window_data.data_src.load_full();
    if let Some(press) = window_data.pressed.get() {
        if press.is_current(&data) {
            return;
        }
        window_data.end_press(hwnd);
    }

    if data.visible {
        // 实际文字尺寸、位置和贴图由 UpdateLayeredWindow 一次性提交。
        // 先用估算尺寸 SetWindowPos 会在每轮定时器中裁切右侧候选。
        let mut renderer = window_data.renderer.borrow_mut();
        match renderer.draw(hwnd, data) {
            Ok(Some(hits)) => *window_data.hits.borrow_mut() = hits,
            Ok(None) => {}
            Err(error) => {
                renderer.reset(hwnd);
                window_data.hits.take();
                log::error!("候选窗口系统文字渲染失败: {error}");
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                return;
            }
        }
        drop(renderer);

        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNA);
        }
    } else {
        window_data.renderer.borrow_mut().reset(hwnd);
        window_data.hits.take();
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

// ── 辅助函数 ──────────────────────────────────────────────────────

pub(crate) fn get_monitor_rect(
    hwnd: HWND,
    anchor: Option<crate::candidate_data::ScreenPoint>,
) -> (i32, i32, i32, i32) {
    unsafe {
        let monitor = anchor
            .map(|point| {
                MonitorFromPoint(
                    POINT {
                        x: point.x,
                        y: point.y,
                    },
                    MONITOR_DEFAULTTONEAREST,
                )
            })
            .unwrap_or_else(|| MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
        let mut info = MONITORINFO {
            cbSize: mem::size_of::<MONITORINFO>() as u32,
            ..mem::zeroed()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcWork;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (
                0,
                0,
                GetSystemMetrics(SM_CXSCREEN),
                GetSystemMetrics(SM_CYSCREEN),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ica_station_prefix_excludes_console_and_rdp() {
        for name in ["ICA-CGP#4", "ica-tcp#0"] {
            assert!(is_ica_station(name));
        }
        for name in ["Console", "RDP-Tcp#1", "", "ICA", "本地会话"] {
            assert!(!is_ica_station(name));
        }
    }

    struct TestWindow {
        hwnd: HWND,
        view: std::sync::Arc<ArcSwap<CandidateData>>,
    }

    impl TestWindow {
        fn new(mut view: CandidateData) -> Self {
            view.visible = true;
            view.anchor = Some(crate::candidate_data::ScreenPoint { x: 100, y: 100 });
            let view = std::sync::Arc::new(ArcSwap::from_pointee(view));
            unsafe {
                let hwnd = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let data = Box::new(WindowData {
                    data_src: view.clone(),
                    // Observe posted host actions on the test window's message queue.
                    target: hwnd,
                    hits: Default::default(),
                    pressed: Default::default(),
                    renderer: Default::default(),
                });
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(data) as _);
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wnd_proc as *const () as _);
                let window = Self { hwnd, view };
                window.send(WM_TIMER, TIMER_ID, 0);
                window
            }
        }

        fn send(&self, msg: u32, wp: usize, lp: isize) -> isize {
            unsafe { SendMessageW(self.hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
        }

        fn action(&self) -> Option<(u32, usize, usize)> {
            use crate::candidate_dispatch::{RANK_MENU, SELECT};
            let mut msg = MSG::default();
            unsafe { PeekMessageW(&mut msg, Some(self.hwnd), SELECT, RANK_MENU, PM_REMOVE) }
                .as_bool()
                .then_some((msg.message, msg.wParam.0, msg.lParam.0 as usize))
        }

        fn bounds(&self) -> RECT {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(self.hwnd, &mut rect).unwrap() };
            assert!(rect.right > rect.left && rect.bottom > rect.top);
            rect
        }

        fn hit(&self, x: i32, y: i32) -> isize {
            let rect = self.bounds();
            let point = ((rect.top + y) << 16) | ((rect.left + x) & 0xffff);
            self.send(WM_NCHITTEST, 0, point as isize)
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                DestroyWindow(self.hwnd).unwrap();
                // WM_DESTROY ends the production message loop. Drain its WM_QUIT
                // before creating another test window on this thread.
                let _ = PeekMessageW(&mut MSG::default(), None, WM_QUIT, WM_QUIT, PM_REMOVE);
            }
        }
    }

    #[test]
    fn empty_candidate_row_and_padding_belong_to_the_nonactivating_window() {
        let window = TestWindow::new(CandidateData {
            spelling: "zzzz".into(),
            ..Default::default()
        });
        let rect = window.bounds();
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        for (x, y) in [
            (w - 12, h / 4),
            (w / 2, h * 3 / 4),
            (1, h / 2),
            (w - 1, h - 1),
        ] {
            assert_eq!(window.hit(x, y), HTCLIENT as isize, "{x}, {y}");
        }
        for (x, y) in [(-1, 0), (0, -1), (w, 0), (0, h)] {
            assert_eq!(window.hit(x, y), HTTRANSPARENT as isize, "{x}, {y}");
        }
        assert_eq!(window.send(WM_MOUSEACTIVATE, 0, 0), MA_NOACTIVATE as isize);
    }

    #[test]
    fn rounded_body_stops_at_the_edge_of_the_skin_before_the_shadow() {
        let skin = core_engine::skin::parameters::builtin("plain", false).unwrap();
        let window = TestWindow::new(CandidateData {
            spelling: "a".into(),
            theme: crate::candidate_data::ThemeSnapshot::from_parameters(skin.into()),
            ..Default::default()
        });
        let rect = window.bounds();
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        // A single letter leaves the ordinary row at its 200 px minimum.
        let margin = (w - 200) / 2;
        assert!(margin > 0);
        for (x, y) in [
            (margin - 1, h / 2),
            (w / 2, h - margin),
            (margin, margin),
            (w - margin - 1, h - margin - 1),
        ] {
            assert_eq!(window.hit(x, y), HTTRANSPARENT as isize, "{x}, {y}");
        }
        for (x, y) in [(margin, h / 2), (w / 2, h - margin - 1), (w / 2, margin)] {
            assert_eq!(window.hit(x, y), HTCLIENT as isize, "{x}, {y}");
        }
    }

    #[test]
    fn click_through_shadow_follows_its_owner_and_hides_with_the_frame() {
        let skin = core_engine::skin::parameters::builtin("plain", false).unwrap();
        let window = TestWindow::new(CandidateData {
            spelling: "a".into(),
            theme: crate::candidate_data::ThemeSnapshot::from_parameters(skin.into()),
            ..Default::default()
        });
        let shadow = unsafe { GetWindow(window.hwnd, GW_ENABLEDPOPUP) }.unwrap();
        assert_eq!(unsafe { GetWindow(shadow, GW_OWNER) }.unwrap(), window.hwnd);
        let style = unsafe { GetWindowLongPtrW(shadow, GWL_EXSTYLE) } as u32;
        let required = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        assert_eq!(style & required.0, required.0);
        let mut view = (**window.view.load()).clone();
        for x in [100, 200] {
            view.anchor.as_mut().unwrap().x = x;
            window.view.store(view.clone().into());
            window.send(WM_TIMER, TIMER_ID, 0);
            let mut rect = RECT::default();
            unsafe { GetWindowRect(shadow, &mut rect) }.unwrap();
            assert_eq!(rect, window.bounds());
            assert!(unsafe { IsWindowVisible(shadow) }.as_bool());
        }
        let mut plain = view.clone();
        plain.theme = Default::default();
        window.view.store(plain.into());
        window.send(WM_TIMER, TIMER_ID, 0);
        assert!(!unsafe { IsWindowVisible(shadow) }.as_bool());
        window.view.store(view.into());
        window.send(WM_TIMER, TIMER_ID, 0);
        assert!(unsafe { IsWindowVisible(shadow) }.as_bool());
        window.view.store(CandidateData::default().into());
        window.send(WM_TIMER, TIMER_ID, 0);
        assert!(!unsafe { IsWindowVisible(shadow) }.as_bool());
        drop(window);
        assert!(!unsafe { IsWindow(Some(shadow)) }.as_bool());
    }

    #[test]
    fn losing_the_decoration_does_not_hide_or_disable_the_candidate() {
        let skin = core_engine::skin::parameters::builtin("plain", false).unwrap();
        let window = TestWindow::new(CandidateData {
            spelling: "a".into(),
            theme: crate::candidate_data::ThemeSnapshot::from_parameters(skin.into()),
            ..Default::default()
        });
        let shadow = unsafe { GetWindow(window.hwnd, GW_ENABLEDPOPUP) }.unwrap();
        assert_ne!(shadow, window.hwnd);
        unsafe { DestroyWindow(shadow) }.unwrap();
        let mut view = (**window.view.load()).clone();
        view.spelling.push('b');
        window.view.store(view.into());
        window.send(WM_TIMER, TIMER_ID, 0);
        assert!(unsafe { IsWindowVisible(window.hwnd) }.as_bool());
        let rect = window.bounds();
        assert_eq!(
            window.hit((rect.right - rect.left) / 2, (rect.bottom - rect.top) / 2),
            HTCLIENT as isize
        );
    }

    fn first_page() -> (TestWindow, isize) {
        let window = TestWindow::new(CandidateData {
            spelling: "a".into(),
            selection_token: Some(17),
            selection_ids: vec![42],
            items: vec![crate::candidate_data::CandidateItem {
                text: "工".into(),
                label: "1. ".into(),
                hint: String::new(),
                disabled: false,
                expression_kind: None,
            }],
            total_pages: 2,
            ..Default::default()
        });
        let rect = window.bounds();
        let h = rect.bottom - rect.top;
        let word = ((h * 3 / 4) << 16) | (h / 4);
        (window, word as isize)
    }

    #[test]
    fn page_change_between_press_and_release_cancels_selection_and_ranking() {
        for (down, up) in [
            (WM_LBUTTONDOWN, WM_LBUTTONUP),
            (WM_RBUTTONDOWN, WM_RBUTTONUP),
        ] {
            let (window, word) = first_page();
            window.send(down, 0, word);
            let mut page = (**window.view.load()).clone();
            page.page = 1;
            page.selection_token = Some(18);
            page.items[0].text = "式".into();
            window.view.store(page.into());
            window.send(up, 0, word); // before the next 16 ms refresh
            assert_eq!(window.action(), None);
            window.send(WM_TIMER, TIMER_ID, 0);
            window.send(down, 0, word);
            window.send(up, 0, word);
            assert_eq!(
                window.action().map(|(_, token, id)| (token, id)),
                Some((18, 42))
            );
        }
    }

    #[test]
    fn cancelling_input_while_pressed_hides_the_popup_and_releases_capture() {
        let (window, word) = first_page();
        window.send(WM_LBUTTONDOWN, 0, word);
        assert_eq!(unsafe { GetCapture() }, window.hwnd);
        window.view.store(CandidateData::default().into());
        window.send(WM_TIMER, TIMER_ID, 0);
        assert!(!unsafe { IsWindowVisible(window.hwnd) }.as_bool());
        assert_ne!(unsafe { GetCapture() }, window.hwnd);
        assert_eq!(window.hit(1, 1), HTTRANSPARENT as isize);
        window.send(WM_LBUTTONUP, 0, word);
        assert_eq!(window.action(), None);
    }

    #[test]
    fn only_a_matching_button_on_the_same_word_posts_one_action() {
        use crate::candidate_dispatch::{RANK_MENU, SELECT};
        let (window, word) = first_page();
        let padding = (1 << 16) | 1;
        for (down, up, other_up, action) in [
            (WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONUP, SELECT),
            (WM_RBUTTONDOWN, WM_RBUTTONUP, WM_LBUTTONUP, RANK_MENU),
        ] {
            window.send(down, 0, word);
            window.send(up, 0, word);
            assert_eq!(window.action(), Some((action, 17, 42)));
            assert_eq!(window.action(), None);
            for (from, to) in [(word, padding), (padding, word), (padding, padding)] {
                window.send(down, 0, from);
                window.send(up, 0, to);
                assert_eq!(window.action(), None);
            }
            window.send(down, 0, word);
            window.send(other_up, 0, word);
            assert_eq!(window.action(), None);
            window.send(down, 0, word);
            window.send(WM_CANCELMODE, 0, 0);
            window.send(up, 0, word);
            assert_eq!(window.action(), None);
        }
    }

    thread_local! {
        static RESIZES: std::cell::RefCell<Vec<(i32, i32)>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    unsafe extern "system" fn observe_size(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_WINDOWPOSCHANGING {
            let position = &*(lparam.0 as *const WINDOWPOS);
            if !position.flags.contains(SWP_NOSIZE) {
                RESIZES.with_borrow_mut(|sizes| sizes.push((position.cx, position.cy)));
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn candidate_body_uses_the_standard_arrow_cursor() {
        let window = TestWindow::new(CandidateData {
            spelling: "a".into(),
            ..Default::default()
        });
        let set_cursor = ((WM_MOUSEMOVE << 16) | HTCLIENT) as isize;
        assert_eq!(
            window.send(WM_SETCURSOR, window.hwnd.0 as isize as usize, set_cursor),
            1
        );
        let arrow = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap();
        assert_eq!(unsafe { GetCursor() }, arrow);
    }

    #[test]
    fn unchanged_candidates_never_resize_to_a_clipped_intermediate_width() {
        use crate::candidate_data::{CandidateItem, ScreenPoint};
        let data = CandidateData {
            visible: true,
            anchor: Some(ScreenPoint { x: 100, y: 100 }),
            items: ["节", "期间", "长假", "个", "下"]
                .into_iter()
                .enumerate()
                .map(|(index, text)| CandidateItem {
                    expression_kind: None,
                    disabled: false,
                    label: format!("{}.", index + 1),
                    text: text.into(),
                    hint: String::new(),
                })
                .collect(),
            ..Default::default()
        };
        let window_data = WindowData {
            data_src: std::sync::Arc::new(ArcSwap::from_pointee(data)),
            target: HWND::default(),
            hits: Default::default(),
            pressed: Default::default(),
            renderer: Default::default(),
        };
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("MyWubi render regression"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &window_data as *const _ as _);
            SetWindowLongPtrW(hwnd, GWLP_WNDPROC, observe_size as *const () as _);
            RESIZES.with_borrow_mut(Vec::clear);
            for _ in 0..3 {
                handle_timer(hwnd);
                let mut final_rect = RECT::default();
                GetWindowRect(hwnd, &mut final_rect).unwrap();
                RESIZES.with_borrow_mut(|sizes| {
                    sizes.push((
                        final_rect.right - final_rect.left,
                        final_rect.bottom - final_rect.top,
                    ))
                });
            }
            let _ = DestroyWindow(hwnd);
        }
        let sizes = RESIZES.with_borrow(Clone::clone);
        assert!(
            sizes
                .first()
                .is_some_and(|(width, height)| *width > 0 && *height > 0),
            "test must observe the real layered window update"
        );
        assert!(
            sizes.iter().all(|size| *size == sizes[0]),
            "candidate width oscillates: {sizes:?}"
        );
    }
}
