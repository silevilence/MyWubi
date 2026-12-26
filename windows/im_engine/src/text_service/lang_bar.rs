//! Shared styling and independent TSF subscriptions for the two language-bar buttons.
use super::*;
use crate::shared_input::client::Adapter;
use std::rc::Rc;

pub(super) struct ButtonState {
    sink: Mutex<Option<ITfLangBarItemSink>>,
    visible: AtomicBool,
}

impl ButtonState {
    pub(super) fn new() -> Self {
        Self {
            sink: Mutex::default(),
            visible: AtomicBool::new(true),
        }
    }

    pub(super) fn clear(&self) {
        self.sink.lock().take();
    }

    pub(super) fn notify(&self, flags: u32) {
        let sink = self.sink.lock().clone();
        if let Some(sink) = sink {
            if let Err(error) = unsafe { sink.OnUpdate(flags) } {
                log::warn!("[TSF] 语言栏更新通知失败: {error}");
            }
        }
    }

    pub(super) fn advise(&self, riid: Option<&GUID>, punk: Ref<'_, IUnknown>) -> Result<u32> {
        let punk = punk
            .as_ref()
            .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
        if *riid.ok_or(E_INVALIDARG)? != <ITfLangBarItemSink as Interface>::IID {
            return Err(CONNECT_E_CANNOTCONNECT.into());
        }
        if self.sink.lock().is_some() {
            return Err(CONNECT_E_ADVISELIMIT.into());
        }
        let sink: ITfLangBarItemSink = punk
            .cast()
            .map_err(|_| windows::core::Error::from(CONNECT_E_CANNOTCONNECT))?;

        let mut current = self.sink.lock();
        if current.is_some() {
            return Err(CONNECT_E_ADVISELIMIT.into());
        }
        *current = Some(sink);
        Ok(1)
    }

    pub(super) fn unadvise(&self, dwcookie: u32) -> Result<()> {
        if dwcookie != 1 {
            return Err(CONNECT_E_NOCONNECTION.into());
        }
        if self.sink.lock().take().is_none() {
            return Err(CONNECT_E_NOCONNECTION.into());
        }
        Ok(())
    }

    pub(super) fn status(&self) -> Result<u32> {
        Ok(if self.visible.load(Ordering::Acquire) {
            0
        } else {
            TF_LBI_STATUS_HIDDEN
        })
    }

    pub(super) fn show(&self, fshow: BOOL) -> Result<()> {
        let visible = fshow.as_bool();
        if self.visible.swap(visible, Ordering::AcqRel) != visible {
            self.notify(TF_LBI_STATUS);
        }
        Ok(())
    }
}

pub(super) fn icon(label: &str) -> Result<HICON> {
    use windows::Win32::UI::{
        HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi},
        WindowsAndMessaging::{GetForegroundWindow, SM_CXSMICON},
    };
    let size = unsafe {
        let dpi = GetDpiForWindow(GetForegroundWindow());
        GetSystemMetricsForDpi(SM_CXSMICON, if dpi == 0 { GetDpiForSystem() } else { dpi })
    };
    create_lang_bar_icon(label, crate::skin_runtime::taskbar_ink(), size)
}

#[implement(ITfLangBarItemButton, ITfSource)]
pub(super) struct WidthButton {
    input: Rc<Adapter>,
    pub(super) state: ButtonState,
    last_full: AtomicBool,
}

impl WidthButton {
    pub(super) fn new(input: Rc<Adapter>) -> Self {
        Self {
            input,
            state: ButtonState::new(),
            last_full: AtomicBool::new(false),
        }
    }

    pub(super) fn sync(&self) {
        let full = self.input.full_width();
        if self.last_full.swap(full, Ordering::AcqRel) != full {
            self.state
                .notify(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP);
        }
    }

    pub(super) fn toggle(&self) {
        if self.input.toggle_width() {
            self.last_full
                .store(self.input.full_width(), Ordering::Release);
            self.state
                .notify(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP);
        }
    }

    fn label(&self) -> &'static str {
        if self.input.full_width() {
            "全"
        } else {
            "半"
        }
    }
}

impl ITfSource_Impl for WidthButton_Impl {
    fn AdviseSink(&self, riid: *const GUID, punk: Ref<'_, IUnknown>) -> Result<u32> {
        // SAFETY: TSF supplies a GUID for the duration of this callback.
        self.state.advise(unsafe { riid.as_ref() }, punk)
    }
    fn UnadviseSink(&self, cookie: u32) -> Result<()> {
        self.state.unadvise(cookie)
    }
}

impl ITfLangBarItem_Impl for WidthButton_Impl {
    fn GetInfo(&self, info: *mut TF_LANGBARITEMINFO) -> Result<()> {
        if info.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: TSF supplies writable storage for one item.
        unsafe {
            info.write(TF_LANGBARITEMINFO {
                clsidService: CLSID_TEXT_SERVICE,
                guidItem: crate::guids::GUID_LBI_WIDTH,
                dwStyle: TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_SHOWNINTRAY,
                ulSort: 1,
                szDescription: fixed_utf16("MyWubi 全半角切换"),
            })
        };
        Ok(())
    }
    fn GetStatus(&self) -> Result<u32> {
        self.state.status()
    }
    fn Show(&self, show: BOOL) -> Result<()> {
        self.state.show(show)
    }
    fn GetTooltipString(&self) -> Result<windows::core::BSTR> {
        Ok(format!("当前为{}角，点击切换全半角", self.label()).into())
    }
}

impl ITfLangBarItemButton_Impl for WidthButton_Impl {
    fn OnClick(&self, click: TfLBIClick, _: &POINT, _: *const RECT) -> Result<()> {
        if click == TF_LBI_CLK_LEFT {
            self.toggle();
        }
        Ok(())
    }
    fn InitMenu(&self, _: Ref<'_, ITfMenu>) -> Result<()> {
        Ok(())
    }
    fn OnMenuSelect(&self, _: u32) -> Result<()> {
        Ok(())
    }
    fn GetIcon(&self) -> Result<HICON> {
        icon(self.label())
    }
    fn GetText(&self) -> Result<windows::core::BSTR> {
        Ok(self.label().into())
    }
}
