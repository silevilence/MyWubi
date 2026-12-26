//! Windows TSF 文本服务实现。
//!
//! 通过 `#[windows::core::implement]` 宏将 [`TextService`] 同时实现
//! `ITfTextInputProcessor` / `ITfThreadMgrEventSink` / `ITfKeyEventSink`
//! 三个核心 COM 接口，完成 ROADMAP“TSF 接口对接”阶段：
//!
//! * **激活/去激活**：`ITfTextInputProcessor::Activate` 中保存线程管理器，
//!   并把本对象作为 `ITfKeyEventSink` / `ITfThreadMgrEventSink` 注册到 TSF；
//!   `Deactivate` 中反转该过程，释放 cookie 与线程管理器引用。
//! * **按键过滤**：`ITfKeyEventSink::OnKeyDown` 把虚拟键翻译为
//!   [`InputEvent`] 后驱动输入会话，依据处理结果
//!   决定是否“吃掉”按键。上屏文本由同步 EditSession 写入，
//!   候选框由 GDI 独立渲染。
//! * **焦点切换**：`ITfThreadMgrEventSink::OnSetFocus` 用于跟踪文档管理器焦点，
//!   为后续候选框定位提供基础（暂记当前 ITfDocumentMgr 指针）。

use core_engine::{config::SwitchKey, Config, Dictionary, InputEvent};
use parking_lot::Mutex;
use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::core::{implement, w, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT};
use windows::Win32::Foundation::{
    COLORREF, E_FAIL, E_INVALIDARG, LPARAM, POINT, RECT, S_FALSE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GdiFlush, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_NORMAL, HGDIOBJ, OUT_DEFAULT_PRECIS,
    RGBQUAD, TRANSPARENT,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Ole::{
    CONNECT_E_ADVISELIMIT, CONNECT_E_CANNOTCONNECT, CONNECT_E_NOCONNECTION,
};
use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CAPITAL, VK_LSHIFT, VK_RSHIFT, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_LangBarItemMgr, IEnumTfDisplayAttributeInfo, IEnumTfDisplayAttributeInfo_Impl,
    ITfCategoryMgr, ITfCompartment, ITfCompartmentEventSink, ITfCompartmentEventSink_Impl,
    ITfCompartmentMgr, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
    ITfContextComposition, ITfDisplayAttributeInfo, ITfDisplayAttributeInfo_Impl,
    ITfDisplayAttributeProvider, ITfDisplayAttributeProvider_Impl, ITfDocumentMgr, ITfEditRecord,
    ITfEditSession, ITfEditSession_Impl, ITfFnGetPreferredTouchKeyboardLayout,
    ITfFnGetPreferredTouchKeyboardLayout_Impl, ITfFunction, ITfFunctionProvider,
    ITfFunctionProvider_Impl, ITfFunction_Impl, ITfKeyEventSink, ITfKeyEventSink_Impl,
    ITfKeystrokeMgr, ITfLangBarItem, ITfLangBarItemButton, ITfLangBarItemButton_Impl,
    ITfLangBarItemMgr, ITfLangBarItemSink, ITfLangBarItem_Impl, ITfMenu, ITfProperty, ITfRange,
    ITfSource, ITfSource_Impl, ITfTextEditSink, ITfTextEditSink_Impl, ITfTextInputProcessor,
    ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl,
    ITfThreadFocusSink, ITfThreadFocusSink_Impl, ITfThreadMgr, ITfThreadMgrEventSink,
    ITfThreadMgrEventSink_Impl, TKBLayoutType, TfLBIClick, GUID_COMPARTMENT_KEYBOARD_OPENCLOSE,
    GUID_LBI_INPUTMODE, GUID_PROP_ATTRIBUTE, GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER, TF_AE_END,
    TF_ANCHOR_END, TF_ANCHOR_START, TF_CT_COLORREF, TF_CT_NONE, TF_DA_COLOR, TF_DA_COLOR_0,
    TF_DEFAULT_SELECTION, TF_DISPLAYATTRIBUTE, TF_ES_READWRITE, TF_ES_SYNC, TF_LANGBARITEMINFO,
    TF_LBI_CLK_LEFT, TF_LBI_ICON, TF_LBI_STATUS, TF_LBI_STATUS_HIDDEN, TF_LBI_STYLE_BTN_BUTTON,
    TF_LBI_STYLE_SHOWNINTRAY, TF_LBI_TEXT, TF_LBI_TOOLTIP, TF_LS_DOT, TF_LS_SOLID, TF_MOD_CONTROL,
    TF_MOD_ON_KEYUP, TF_PRESERVEDKEY, TF_SELECTION, TF_SELECTIONSTYLE, TKBLT_OPTIMIZED,
    TKBL_OPT_SIMPLIFIED_CHINESE_PINYIN,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

use arc_swap::ArcSwap;

use crate::candidate_data::{CandidateData, ScreenPoint, ThemeSnapshot};
use crate::candidate_window::CandidateWindow;
use crate::guids::{CLSID_TEXT_SERVICE, GUID_PRESERVED_SHIFT};
use crate::input_session::{DisplayAttrKind, EditSessionOp};
use crate::key_filter;
use crate::lifecycle::{remove_registration, Registration, TsfLifecycle};
use crate::screen_geometry::get_range_position;
use crate::RuntimeSnapshot;
mod lang_bar;

// ── 类型定义 ────────────────────────────────────────────────────────

/// 编码输入态 display attribute 的 GUID.
const GUID_DISPLAY_ATTR_INPUT: GUID = GUID::from_u128(0x8a2e3b4c_1d5f_4a7b_9e6c_3f8d2b1a5e7d);
/// 有候选态 display attribute 的 GUID.
const GUID_DISPLAY_ATTR_CONVERTED: GUID = GUID::from_u128(0x6b1c8d9e_2f3a_4c5b_8d7e_1a2b3c4d5e6f);

#[derive(Default)]
struct DigitPunctuation {
    last_was_digit: bool,
    // Repeated TSF queries for the same Windows key message must agree.
    ascii_press: Option<(u16, i32)>,
}

impl DigitPunctuation {
    fn key_down(&mut self, press: (u16, i32), typed_digit: bool, is_punctuation: bool) -> bool {
        let ascii = is_punctuation && (self.last_was_digit || self.ascii_press == Some(press));
        self.last_was_digit = typed_digit;
        self.ascii_press = ascii.then_some(press);
        ascii
    }

    fn key_up(&mut self, key: u16) {
        if self.ascii_press.is_some_and(|(vk, _)| vk == key) {
            self.ascii_press = None;
        }
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ShiftKeyToggleTracker {
    used_with_other_key: bool,
}

impl ShiftKeyToggleTracker {
    fn on_key_down(&mut self, vk: u16, shift_pressed: bool) {
        if is_shift_vk(vk) {
            self.used_with_other_key = false;
        } else if shift_pressed {
            self.used_with_other_key = true;
        }
    }

    fn consume_preserved_key(&mut self) -> bool {
        let should_toggle = !self.used_with_other_key;
        self.used_with_other_key = false;
        should_toggle
    }
}

fn is_shift_vk(vk: u16) -> bool {
    matches!(vk, v if v == VK_SHIFT.0 || v == VK_LSHIFT.0 || v == VK_RSHIFT.0)
}

fn lang_bar_display(chinese: bool) -> (&'static str, &'static str) {
    if chinese {
        ("中", "中文模式")
    } else {
        ("英", "英文模式")
    }
}

fn preserved_key_for_switch_key(switch_key: SwitchKey) -> (TF_PRESERVEDKEY, &'static str) {
    match switch_key {
        SwitchKey::Shift => (
            TF_PRESERVEDKEY {
                uVKey: VK_SHIFT.0 as u32,
                uModifiers: TF_MOD_ON_KEYUP,
            },
            "中英文切换 (Shift)",
        ),
        SwitchKey::CapsLock => (
            TF_PRESERVEDKEY {
                uVKey: VK_CAPITAL.0 as u32,
                uModifiers: TF_MOD_ON_KEYUP,
            },
            "中英文切换 (CapsLock)",
        ),
        SwitchKey::CtrlSpace => (
            TF_PRESERVEDKEY {
                uVKey: VK_SPACE.0 as u32,
                uModifiers: TF_MOD_CONTROL,
            },
            "中英文切换 (Ctrl+Space)",
        ),
    }
}

fn fixed_utf16<const N: usize>(text: &str) -> [u16; N] {
    let mut output = [0; N];
    if N > 0 {
        for (slot, value) in output[..N - 1].iter_mut().zip(text.encode_utf16()) {
            *slot = value;
        }
    }
    output
}

fn create_lang_bar_icon(text: &str, ink: [u8; 3], size: i32) -> Result<HICON> {
    let size = size.clamp(16, 128);

    // SAFETY: Every GDI handle created here is restored/deleted before return.
    // CreateIconIndirect copies both bitmaps, so the returned HICON owns no
    // reference to the temporary color and mask bitmaps.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return Err(E_FAIL.into());
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [RGBQUAD::default(); 1],
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let color = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bitmap.is_invalid() && !bits.is_null() => bitmap,
            Ok(bitmap) => {
                if !bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(bitmap.0));
                }
                let _ = DeleteDC(dc);
                return Err(E_FAIL.into());
            }
            Err(error) => {
                let _ = DeleteDC(dc);
                return Err(error);
            }
        };
        let old_bitmap = SelectObject(dc, HGDIOBJ(color.0));

        let font = CreateFontW(
            -(size * 15 / 16),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0).into(),
            w!("Microsoft YaHei UI"),
        );
        if font.is_invalid() {
            let _ = SelectObject(dc, old_bitmap);
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteDC(dc);
            return Err(E_FAIL.into());
        }
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        let _ = SetBkMode(dc, TRANSPARENT);
        // Render white coverage first; a dark glyph still needs opaque strokes.
        let _ = SetTextColor(dc, COLORREF(0x00ffffff));

        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (size * size * 4) as usize);
        pixels.fill(0);
        let mut utf16: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        };
        let drawn = DrawTextW(
            dc,
            &mut utf16,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        let _ = GdiFlush();

        for pixel in pixels.as_chunks_mut::<4>().0 {
            let alpha = pixel[0].max(pixel[1]).max(pixel[2]);
            for (channel, color) in pixel[..3].iter_mut().zip(ink) {
                *channel = (u16::from(alpha) * u16::from(color) / 255) as u8;
            }
            pixel[3] = alpha;
        }

        let mask_bits = vec![0u8; (((size + 15) / 16) * 2 * size) as usize];
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let icon = if drawn != 0 && !mask.is_invalid() {
            CreateIconIndirect(&ICONINFO {
                fIcon: true.into(),
                hbmColor: color,
                hbmMask: mask,
                ..Default::default()
            })
        } else {
            Err(E_FAIL.into())
        };

        let _ = SelectObject(dc, old_font);
        let _ = SelectObject(dc, old_bitmap);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(color.0));
        if !mask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(mask.0));
        }
        let _ = DeleteDC(dc);
        icon
    }
}

/// 自定义 DisplayAttributeInfo 实现。每个实例对应用户自定义的 display attribute。
#[implement(ITfDisplayAttributeInfo)]
struct DisplayAttributeInfo {
    /// 对应 GUID_DISPLAY_ATTR_INPUT 或 GUID_DISPLAY_ATTR_CONVERTED。
    guid: GUID,
    /// 显示名称。
    description: &'static str,
    /// TF_DISPLAYATTRIBUTE 数据。
    attr: TF_DISPLAYATTRIBUTE,
}

impl ITfDisplayAttributeInfo_Impl for DisplayAttributeInfo_Impl {
    fn GetGUID(&self) -> Result<GUID> {
        Ok(self.guid)
    }

    fn GetDescription(&self) -> Result<windows::core::BSTR> {
        Ok(windows::core::BSTR::from(self.description))
    }

    fn GetAttributeInfo(&self, pda: *mut TF_DISPLAYATTRIBUTE) -> Result<()> {
        unsafe { *pda = self.attr.clone() };
        Ok(())
    }

    fn SetAttributeInfo(&self, _pda: *const TF_DISPLAYATTRIBUTE) -> Result<()> {
        Ok(()) // 自定义属性不支持外部修改
    }

    fn Reset(&self) -> Result<()> {
        Ok(())
    }
}

/// 辅助函数：创建一个 TF_DA_COLOR（指定 RGB）。
fn make_color(r: u8, g: u8, b: u8) -> TF_DA_COLOR {
    TF_DA_COLOR {
        r#type: TF_CT_COLORREF,
        Anonymous: TF_DA_COLOR_0 {
            cr: COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16)),
        },
    }
}

/// 创建一个 ComObject 包裹的 DisplayAttributeInfo，返回其 ITfDisplayAttributeInfo 接口。
fn make_display_attr_info(
    guid: GUID,
    desc: &'static str,
    attr: TF_DISPLAYATTRIBUTE,
) -> ITfDisplayAttributeInfo {
    let info = DisplayAttributeInfo {
        guid,
        description: desc,
        attr,
    };
    let obj = windows::core::ComObject::new(info);
    obj.to_interface()
}

/// 构建「编码输入态」display attribute：灰色点线。
fn attr_input() -> TF_DISPLAYATTRIBUTE {
    TF_DISPLAYATTRIBUTE {
        // Leave host text/background colors intact. COLORREF with a zeroed
        // union means black, not transparent (classic Edit honors it).
        crText: TF_DA_COLOR {
            r#type: TF_CT_NONE,
            ..Default::default()
        },
        crBk: TF_DA_COLOR {
            r#type: TF_CT_NONE,
            ..Default::default()
        },
        lsStyle: TF_LS_DOT,
        fBoldLine: false.into(),
        crLine: make_color(0x80, 0x80, 0x80),
        bAttr: Default::default(),
    }
}

/// 构建「有候选态」display attribute：使用宿主颜色的实线。
fn attr_converted() -> TF_DISPLAYATTRIBUTE {
    TF_DISPLAYATTRIBUTE {
        crText: TF_DA_COLOR {
            r#type: TF_CT_NONE,
            ..Default::default()
        },
        crBk: TF_DA_COLOR {
            r#type: TF_CT_NONE,
            ..Default::default()
        },
        lsStyle: TF_LS_SOLID,
        fBoldLine: false.into(),
        crLine: TF_DA_COLOR {
            r#type: TF_CT_NONE,
            ..Default::default()
        },
        bAttr: Default::default(),
    }
}

fn make_display_attr_infos() -> Vec<ITfDisplayAttributeInfo> {
    vec![
        make_display_attr_info(GUID_DISPLAY_ATTR_INPUT, "编码输入态", attr_input()),
        make_display_attr_info(GUID_DISPLAY_ATTR_CONVERTED, "候选态", attr_converted()),
    ]
}

#[implement(IEnumTfDisplayAttributeInfo)]
struct DisplayAttributeInfoEnum {
    items: Vec<ITfDisplayAttributeInfo>,
    index: Mutex<usize>,
}

impl IEnumTfDisplayAttributeInfo_Impl for DisplayAttributeInfoEnum_Impl {
    fn Clone(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        let cloned = DisplayAttributeInfoEnum {
            items: self.items.clone(),
            index: Mutex::new(*self.index.lock()),
        };
        Ok(windows::core::ComObject::new(cloned).to_interface())
    }

    fn Next(
        &self,
        ulcount: u32,
        rginfo: *mut Option<ITfDisplayAttributeInfo>,
        pcfetched: *mut u32,
    ) -> Result<()> {
        if rginfo.is_null() || (ulcount != 1 && pcfetched.is_null()) {
            return Err(E_INVALIDARG.into());
        }

        let requested = ulcount as usize;
        let mut index = self.index.lock();
        let start = *index;
        let fetched = self.items.len().saturating_sub(start).min(requested);

        for offset in 0..fetched {
            unsafe {
                rginfo
                    .add(offset)
                    .write(Some(self.items[start + offset].clone()));
            }
        }
        for offset in fetched..requested {
            unsafe {
                rginfo.add(offset).write(None);
            }
        }

        *index += fetched;
        if !pcfetched.is_null() {
            unsafe {
                *pcfetched = fetched as u32;
            }
        }

        if fetched == requested {
            Ok(())
        } else {
            Err(S_FALSE.into())
        }
    }

    fn Reset(&self) -> Result<()> {
        *self.index.lock() = 0;
        Ok(())
    }

    fn Skip(&self, ulcount: u32) -> Result<()> {
        let requested = ulcount as usize;
        let mut index = self.index.lock();
        let skipped = self.items.len().saturating_sub(*index).min(requested);
        *index += skipped;
        if skipped == requested {
            Ok(())
        } else {
            Err(S_FALSE.into())
        }
    }
}

fn make_i32_variant(value: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: VARIANT_0_0_0 { lVal: value },
            }),
        },
    }
}

/// ITfEditSession 的 COM 实现。由 run_edit 创建并传递给
/// ITfContext::RequestEditSession 调度。
#[implement(ITfEditSession)]
struct EditSession {
    op: EditSessionOp,
    context: ITfContext,
    anchor: Arc<Mutex<Option<ScreenPoint>>>,
    committed: Arc<AtomicBool>,
    /// 指向 `_service_owner` 持有的 TextService COM 对象。
    service_ptr: *const TextService,
    /// 保持 TextService COM 对象存活直到同步 EditSession 完成。
    _service_owner: windows::core::IUnknown,
}

impl ITfEditSession_Impl for EditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        // SAFETY: _service_owner keeps the COM allocation containing
        // service_ptr alive for the entire EditSession lifetime.
        let service = unsafe { &*self.service_ptr };
        *self.anchor.lock() =
            service.execute_edit_session(ec, &self.op, &self.context, &self.committed)?;
        Ok(())
    }
}

/// TSF 文本服务 COM 对象。
///
/// 一次实例对应一次 TIP 激活；`Activate` 时由系统通过 ClassFactory 创建并
/// 注入线程管理器，`Deactivate` 时自动反转连接并使本对象自洽回收。
///
/// 内部的输入会话 通过 `Mutex` 保护，多线程可见且无需发送数据
/// 跨线程锁竞争（TSF 单线程模型 + Mutex 互斥访问足够）。
#[implement(
    ITfTextInputProcessor,
    ITfThreadMgrEventSink,
    ITfKeyEventSink,
    ITfCompositionSink,
    ITfDisplayAttributeProvider,
    ITfTextInputProcessorEx,
    ITfThreadFocusSink,
    ITfTextEditSink,
    ITfFunctionProvider,
    ITfFunction,
    ITfFnGetPreferredTouchKeyboardLayout,
    ITfCompartmentEventSink,
    ITfLangBarItemButton,
    ITfSource
)]
pub struct TextService {
    entry_keys: Mutex<Option<bool>>,
    trace_next_key: AtomicBool,
    digit_punctuation: Mutex<DigitPunctuation>,
    writing_host: AtomicBool,
    prediction_check_queued: AtomicBool,
    candidate_dispatch: Mutex<Option<crate::candidate_dispatch::CandidateDispatch>>,
    /// 编码、候选显示与编辑结果的统一会话。
    input: std::rc::Rc<crate::shared_input::client::Adapter>,
    /// 注册记录、管理器与自身 owner 由生命周期模块共同持有。
    lifecycle: TsfLifecycle,
    /// 当前焦点所在文档管理器。
    focus_doc_mgr: Mutex<Option<ITfDocumentMgr>>,
    /// 候选框数据发布通道——TSF 按键处理通过 ArcSwap 推送 CandidateData。
    candidate_tx: Arc<ArcSwap<CandidateData>>,
    /// 候选框窗口实例（Activate 中启动，Deactivate 中关闭）。
    candidate_window: Mutex<Option<CandidateWindow>>,
    /// ── Phase 1 新增字段 ──
    /// 当前激活的 composition 对象。
    composition: Mutex<Option<ITfComposition>>,
    /// 编码输入态 display attribute 对应的 GUID atom。
    ga_input: Mutex<u32>,
    /// 候选态 display attribute 对应的 GUID atom。
    ga_converted: Mutex<u32>,
    /// 自己发起的 EndComposition 回调不应重置下一轮输入。
    ending_composition: AtomicBool,
    /// ── Phase 2 新增字段 ──
    /// ITfTextInputProcessorEx 的激活标志（TF_TMAE_COMLESS 等）。
    activate_flags: Mutex<u32>,
    /// 跟踪本轮 Shift 是否与其他按键组合使用，避免组合键误触发中英文切换。
    shift_toggle_tracker: Mutex<ShiftKeyToggleTracker>,
    language_button: lang_bar::ButtonState,
    width_button: windows::core::ComObject<lang_bar::WidthButton>,
}

impl TextService {
    pub(crate) fn set_entry_keys(&self, keystroke_manager: bool) {
        *self.entry_keys.lock() = Some(keystroke_manager);
    }
    pub(crate) fn ready_for_upgrade(&self) -> bool {
        !self.writing_host.load(Ordering::Acquire)
            && !self.ending_composition.load(Ordering::Acquire)
            && !self.prediction_check_queued.load(Ordering::Acquire)
            && self
                .composition
                .try_lock()
                .is_some_and(|composition| composition.is_none())
            && self.input.ready_for_upgrade()
    }
    /// 创建一个绑定码表与状态机的文本服务实例（不带 back-pointer）。
    pub fn new(
        dict: Arc<Dictionary>,
        page_size: usize,
        auto_commit_unique: bool,
        candidate_tx: Arc<ArcSwap<CandidateData>>,
    ) -> Self {
        let mut cfg = Config::default();
        cfg.basic.candidate_count = page_size.clamp(1, 10) as u8;
        cfg.basic.auto_commit_unique = auto_commit_unique;
        Self::from_config(dict, &cfg, candidate_tx)
    }

    /// 从配置创建独立会话。
    pub fn from_config(
        dict: Arc<Dictionary>,
        cfg: &Config,
        candidate_tx: Arc<ArcSwap<CandidateData>>,
    ) -> Self {
        let runtime = Arc::new(ArcSwap::from_pointee(RuntimeSnapshot {
            expressions: Arc::default(),
            temporary: Arc::default(),
            revision: 0,
            dict,
            config: cfg.clone(),
            config_path: "config.toml".into(),
            system_table_path: "tables/wubi86.dict".into(),
            user_table_path: "tables/user.dict".into(),
        }));
        Self::from_runtime(runtime, candidate_tx)
    }

    pub(crate) fn from_runtime(
        runtime: Arc<ArcSwap<RuntimeSnapshot>>,
        candidate_tx: Arc<ArcSwap<CandidateData>>,
    ) -> Self {
        let input = crate::shared_input::client::Adapter::local(runtime, candidate_tx.clone());
        Self::with_adapter(input, candidate_tx)
    }

    pub(crate) fn with_adapter(
        input: crate::shared_input::client::Adapter,
        candidate_tx: Arc<ArcSwap<CandidateData>>,
    ) -> Self {
        let input = std::rc::Rc::new(input);
        Self {
            language_button: lang_bar::ButtonState::new(),
            width_button: windows::core::ComObject::new(lang_bar::WidthButton::new(input.clone())),
            input,
            digit_punctuation: Mutex::default(),
            entry_keys: Mutex::new(None),
            trace_next_key: AtomicBool::new(false),
            writing_host: AtomicBool::new(false),
            prediction_check_queued: AtomicBool::new(false),
            candidate_dispatch: Mutex::new(None),
            lifecycle: TsfLifecycle::default(),
            focus_doc_mgr: Mutex::new(None),
            candidate_tx,
            candidate_window: Mutex::new(None),
            composition: Mutex::new(None),
            ga_input: Mutex::new(0),
            ga_converted: Mutex::new(0),
            ending_composition: AtomicBool::new(false),
            activate_flags: Mutex::new(0),
            shift_toggle_tracker: Mutex::new(ShiftKeyToggleTracker::default()),
        }
    }

    /// 内部：取一份 IUnknown 副本（已 AddRef），用于 AdviseSink 注册。
    fn clone_self_unknown(&self) -> Option<windows::core::IUnknown> {
        self.lifecycle.owner()
    }

    fn bind_edit_sink(&self, context: Option<&ITfContext>) {
        let Some((revision, previous)) = self
            .lifecycle
            .begin_edit_binding(|old| context.is_some_and(|new| old.as_raw() == new.as_raw()))
        else {
            return;
        };
        if let Some((old, cookie)) = previous {
            *self.digit_punctuation.lock() = DigitPunctuation::default();
            if let Ok(source) = old.cast::<ITfSource>() {
                let _ = unsafe { source.UnadviseSink(cookie) };
            }
        }
        let (Some(context), Some(owner)) = (context, self.clone_self_unknown()) else {
            return;
        };
        let Ok(source) = context.cast::<ITfSource>() else {
            return;
        };
        if let Ok(cookie) = unsafe { source.AdviseSink(&ITfTextEditSink::IID, &owner) } {
            if !self
                .lifecycle
                .finish_edit_binding(revision, context.clone(), cookie)
            {
                let _ = unsafe { source.UnadviseSink(cookie) };
            }
        }
    }

    fn bind_focused_edit_sink(&self) {
        let top = self
            .lifecycle
            .manager()
            .and_then(|tm| unsafe { tm.GetFocus().ok() })
            .and_then(|dm| unsafe { dm.GetTop().ok() });
        self.bind_edit_sink(top.as_ref());
    }

    fn queue_context_read(&self) {
        if self.prediction_check_queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let target = self.candidate_dispatch.lock().as_ref().map(|d| d.hwnd());
        let posted = target.is_some_and(|hwnd| unsafe {
            // WM_TIMER runs after pending bridge/input messages, unlike a posted
            // callback which may still observe the legacy pre-commit selection.
            windows::Win32::UI::WindowsAndMessaging::SetTimer(
                Some(hwnd),
                crate::candidate_dispatch::VERIFY_TIMER,
                20,
                None,
            ) != 0
        });
        if !posted {
            self.prediction_check_queued.store(false, Ordering::Release);
            self.input.clear_prediction_context();
        }
    }

    fn choose_prediction(&self, version: u64, id: usize) {
        if version != 0 {
            *self.digit_punctuation.lock() = DigitPunctuation::default();
        }
        if version == 0 && id == 1 {
            self.pump_prediction();
            return;
        }
        if version == 0 {
            self.prediction_check_queued.store(false, Ordering::Release);
            if self.composition.lock().is_some() {
                return;
            }
        }
        self.sync_runtime_if_needed();
        let Some(context) = self
            .lifecycle
            .manager()
            .and_then(|tm| unsafe { tm.GetFocus().ok() })
            .and_then(|dm| unsafe { dm.GetTop().ok() })
        else {
            return;
        };
        if !self.prepare_context(Some(&context)).unwrap_or(false) {
            return;
        }
        let editor = context
            .cast::<IUnknown>()
            .map(|u| u.as_raw() as usize as u64)
            .unwrap_or(0);
        let prediction = version == 0 || self.input.has_prediction();
        let prefix = crate::prediction_context::read(
            &context,
            self.lifecycle.tid(),
            prediction
                || (self.config_snapshot().personal.collect
                    || self.config_snapshot().frequency.record),
        );
        // After an external notification (or just before a click), an unreadable
        // range cannot prove that a previously displayed suggestion is still current.
        if prediction && prefix.allowed && prefix.text.is_none() {
            self.input.sync_prediction_context(editor, prefix);
            self.input.clear_prediction_context();
            return;
        }
        self.input.sync_prediction_context(editor, prefix);
        if version != 0 {
            self.input
                .choose_candidate(version, id, |op| self.run_edit(op, Some(&context)));
            self.pump_prediction();
        }
    }

    fn quick_word_key(&self, vk: usize) -> bool {
        use core_engine::config::QuickWordKey;
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        if vk != 0x57 && vk != VK_F12.0 as usize {
            return false;
        }
        let expected = match self.config_snapshot().hotkey.quick_word {
            QuickWordKey::CtrlShiftW => 0x57,
            QuickWordKey::CtrlShiftF12 => VK_F12.0 as usize,
            QuickWordKey::Disabled => return false,
        };
        let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) < 0 };
        vk == expected
            && down(VK_CONTROL)
            && down(VK_SHIFT)
            && !down(VK_MENU)
            && !down(VK_LWIN)
            && !down(VK_RWIN)
    }

    fn open_quick_word(&self, context: Option<&ITfContext>) -> Result<()> {
        use std::{
            io::Write,
            process::{Command, Stdio},
        };
        let word = context
            .and_then(|ctx| crate::prediction_context::read_selected(ctx, self.lifecycle.tid()))
            .unwrap_or_default();
        let dir = std::path::PathBuf::from(crate::dll_directory().ok_or(E_FAIL)?);
        let config = crate::config_path::frontend_path(&dir)
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        let mut child = Command::new(dir.join("settings.exe"))
            .arg("--compose-word")
            .arg(config)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| windows::core::Error::from(E_FAIL))?;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(child.id());
        }
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(word.as_bytes())
                .map_err(|_| windows::core::Error::from(E_FAIL))?;
        }
        Ok(())
    }

    fn input_menu(&self, point: &POINT) -> Result<()> {
        use windows::{core::w, Win32::UI::WindowsAndMessaging::*};
        let context = self.get_focus_context().ok().map(|(ctx, _)| ctx);
        unsafe {
            let menu = CreatePopupMenu()?;
            let selection = (|| -> Result<_> {
                AppendMenuW(menu, MF_STRING, 1, w!("辅助输入"))?;
                AppendMenuW(menu, MF_STRING, 2, w!("快速造词"))?;
                let label = if self.input.full_width() {
                    w!("全角 → 切换为半角")
                } else {
                    w!("半角 → 切换为全角")
                };
                AppendMenuW(menu, MF_STRING, 3, label)?;
                Ok(TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    point.x,
                    point.y,
                    None,
                    GetForegroundWindow(),
                    None,
                )
                .0)
            })();
            let _ = DestroyMenu(menu);
            match selection? {
                1 => self.show_mode_chooser(),
                2 => self.open_quick_word(context.as_ref())?,
                3 => self.width_button.toggle(),
                _ => {}
            }
        }
        Ok(())
    }

    fn show_mode_chooser(&self) {
        self.sync_runtime_if_needed();
        if !self.input.chinese() {
            return;
        }
        let Some(context) = self
            .lifecycle
            .manager()
            .and_then(|tm| unsafe { tm.GetFocus().ok() })
            .and_then(|dm| unsafe { dm.GetTop().ok() })
        else {
            return;
        };
        if !self.prepare_context(Some(&context)).unwrap_or(false) {
            return;
        }
        let editor = context
            .cast::<IUnknown>()
            .map(|u| u.as_raw() as usize as u64)
            .unwrap_or(0);
        self.input.sync_prediction_context(
            editor,
            crate::prediction_context::read(&context, self.lifecycle.tid(), false),
        );
        self.ensure_candidate_window(Some(&context));
        let anchor = crate::screen_geometry::get_selection_position(&context, self.lifecycle.tid())
            .or_else(|| {
                crate::screen_geometry::get_caret_position_win32(self.theme_snapshot().font_size)
            })
            .or_else(crate::screen_geometry::get_cursor_position);
        self.input
            .mode_chooser(anchor, |op| self.run_edit(op, Some(&context)));
    }

    fn ensure_candidate_window(&self, context: Option<&ITfContext>) {
        let owner = unsafe {
            context
                .and_then(|context| context.GetActiveView().ok())
                .and_then(|view| view.GetWnd().ok())
                .filter(|hwnd| !hwnd.is_invalid())
                .unwrap_or_else(|| windows::Win32::UI::Input::KeyboardAndMouse::GetFocus())
        };
        let mut window = self.candidate_window.lock();
        if window.as_ref().is_some_and(|window| !window.is_running()) {
            window.take();
        }
        if let Some(window) = window.as_ref() {
            window.set_owner(owner);
        } else {
            *window = Some(CandidateWindow::spawn(
                Arc::clone(&self.candidate_tx),
                owner,
                self.candidate_dispatch
                    .lock()
                    .as_ref()
                    .map(|d| d.hwnd())
                    .unwrap_or_default(),
            ));
        }
    }
    fn pump_prediction(&self) {
        if self.input.pump_prediction() {
            let armed = if let Some(dispatch) = self.candidate_dispatch.lock().as_ref() {
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::SetTimer(
                        Some(dispatch.hwnd()),
                        crate::candidate_dispatch::MODEL_TIMER,
                        16,
                        None,
                    ) != 0
                }
            } else {
                false
            };
            if !armed {
                self.input.abandon_prediction();
            }
        }
    }

    fn theme_snapshot(&self) -> ThemeSnapshot {
        self.input.theme()
    }

    fn config_snapshot(&self) -> Config {
        self.input.config()
    }

    fn sync_runtime_if_needed(&self) {
        self.input.reload(|op| self.run_edit(op, None));
        self.width_button.sync();
    }

    /// 按键来自新 context 时，先结束旧文档的会话，失败则阻止本次输入。
    fn prepare_context(&self, context: Option<&ITfContext>) -> Result<bool> {
        use windows::{
            core::w,
            Win32::UI::{Input::KeyboardAndMouse::GetActiveWindow, WindowsAndMessaging::GetPropW},
        };
        if unsafe { !GetPropW(GetActiveWindow(), w!("MyWubi.LiteralPhraseCode")).is_invalid() } {
            return Ok(false);
        }
        if context.is_some() {
            self.bind_edit_sink(context);
        }
        let composition = self.composition.lock().clone();
        if let (Some(comp), Some(context)) = (composition, context) {
            let previous = unsafe { comp.GetRange()?.GetContext()? };
            if previous.cast::<IUnknown>()? != context.cast::<IUnknown>()? {
                self.lose_focus();
            }
        }
        Ok(self.input.recover(|op| self.run_edit(op, None)))
    }

    /// 将会话操作交给当前文档 adapter，并同时检查请求与执行 HRESULT。
    fn run_edit(
        &self,
        op: &EditSessionOp,
        context: Option<&ITfContext>,
    ) -> std::result::Result<Option<ScreenPoint>, crate::input_session::SessionEditError> {
        let committed = Arc::new(AtomicBool::new(false));
        struct Guard<'a>(&'a AtomicBool, bool);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.store(self.1, Ordering::Release);
            }
        }
        let _guard = Guard(
            &self.writing_host,
            self.writing_host.swap(true, Ordering::AcqRel),
        );
        let result = self
            .run_edit_inner(op, context, Arc::clone(&committed))
            .map_err(|error| crate::input_session::SessionEditError {
                message: error.to_string(),
                text_committed: committed.load(Ordering::Acquire),
            });
        if result.is_ok()
            && matches!(op, EditSessionOp::CommitAndReplace { .. })
            && (self.config_snapshot().personal.collect || self.config_snapshot().frequency.record)
        {
            // Observe the committed range after TSF releases the write transaction.
            self.queue_context_read();
        }
        result
    }

    fn run_edit_inner(
        &self,
        op: &EditSessionOp,
        context: Option<&ITfContext>,
        committed: Arc<AtomicBool>,
    ) -> Result<Option<ScreenPoint>> {
        if matches!(op, EditSessionOp::NoOp) {
            return Ok(None);
        }
        let composition = self.composition.lock().clone();
        if matches!(op, EditSessionOp::EndComposition { .. }) && composition.is_none() {
            return Ok(None);
        }
        let context = if let Some(comp) = composition {
            unsafe { comp.GetRange()?.GetContext()? }
        } else if let Some(ctx) = context {
            ctx.clone()
        } else {
            self.get_focus_context()?.0
        };
        let service_owner = self
            .clone_self_unknown()
            .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let tid = self.lifecycle.tid();
        if tid == 0 {
            return Err(E_FAIL.into());
        }
        let anchor = Arc::new(Mutex::new(None));
        let edit_session = EditSession {
            op: op.clone(),
            context: context.clone(),
            anchor: Arc::clone(&anchor),
            committed,
            service_ptr: self as *const TextService,
            _service_owner: service_owner,
        };
        let com_obj = windows::core::ComObject::new(edit_session);
        let edit_session_com: ITfEditSession = com_obj.to_interface();
        unsafe {
            context.RequestEditSession(tid, &edit_session_com, TF_ES_SYNC | TF_ES_READWRITE)
        }?
        .ok()?;
        let position = *anchor.lock();
        Ok(position)
    }

    /// 在 TSF EditSession 回调中执行实际的 composition 操作。
    fn execute_edit_session(
        &self,
        ec: u32,
        op: &EditSessionOp,
        context: &ITfContext,
        committed: &AtomicBool,
    ) -> Result<Option<ScreenPoint>> {
        match op {
            EditSessionOp::NoOp => Ok(None),
            EditSessionOp::CompositionUpdate { spelling, attr } => {
                self.edit_session_composition_update(ec, spelling, *attr, context)
            }
            EditSessionOp::CommitAndReplace { text, replace_len } => {
                self.edit_session_commit_and_replace(ec, text, *replace_len, context, committed)?;
                Ok(None)
            }
            EditSessionOp::CommitThenUpdate {
                text,
                replace_len,
                spelling,
                attr,
            } => {
                self.edit_session_commit_and_replace(ec, text, *replace_len, context, committed)?;
                self.edit_session_composition_update(ec, spelling, *attr, context)
            }
            EditSessionOp::EndComposition { delete_text } => {
                self.edit_session_end_composition(ec, *delete_text)?;
                Ok(None)
            }
        }
    }

    fn edit_session_composition_update(
        &self,
        ec: u32,
        spelling: &str,
        attr: DisplayAttrKind,
        context: &ITfContext,
    ) -> Result<Option<ScreenPoint>> {
        let current = self.composition.lock().clone();
        let comp = if let Some(comp) = current {
            comp
        } else {
            let ctx_comp: ITfContextComposition = context.cast()?;
            let selection = self.get_selection_range(context, ec)?;
            let sink = self
                .clone_self_unknown()
                .ok_or_else(|| windows::core::Error::from(E_FAIL))?
                .cast::<ITfCompositionSink>()?;
            let comp = unsafe { ctx_comp.StartComposition(ec, &selection, &sink) }?;
            *self.composition.lock() = Some(comp.clone());
            comp
        };
        let range = unsafe { comp.GetRange() }?;
        let wide: Vec<u16> = spelling.encode_utf16().collect();
        unsafe { range.SetText(ec, 0, &wide) }?;
        self.set_range_display_attribute(context, ec, &range, attr)?;
        // Query a collapsed copy so a wrapped composition follows its insertion end.
        let position = unsafe { range.Clone() }.ok().and_then(|end| {
            unsafe { end.Collapse(ec, TF_ANCHOR_END) }.ok()?;
            get_range_position(context, ec, &end)
        });
        Ok(position)
    }

    fn edit_session_commit_and_replace(
        &self,
        ec: u32,
        text: &str,
        replace_len: usize,
        context: &ITfContext,
        committed: &AtomicBool,
    ) -> Result<()> {
        let comp = self.composition.lock().clone();
        let range = if let Some(comp) = &comp {
            unsafe { comp.GetRange() }?
        } else {
            let range = self.get_selection_range(context, ec)?;
            if replace_len > 0 {
                let mut shifted = 0;
                unsafe {
                    range.ShiftStart(ec, -(replace_len as i32), &mut shifted, ptr::null())?;
                    range.Collapse(ec, TF_ANCHOR_START)?;
                    range.ShiftEnd(ec, replace_len as i32, &mut shifted, ptr::null())?;
                }
            }
            range
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe { range.SetText(ec, 0, &wide) }?;
        committed.store(true, Ordering::Release);
        unsafe { range.Collapse(ec, TF_ANCHOR_END) }?;
        if let Some(comp) = comp {
            self.end_composition(ec, &comp)?;
        }
        self.set_selection_to_range_end(context, ec, &range)
    }

    fn edit_session_end_composition(&self, ec: u32, delete_text: bool) -> Result<()> {
        let comp = self.composition.lock().clone();
        if let Some(comp) = comp {
            if delete_text {
                unsafe { comp.GetRange()?.SetText(ec, 0, &[]) }?;
            }
            self.end_composition(ec, &comp)?;
        }
        Ok(())
    }

    fn end_composition(&self, ec: u32, comp: &ITfComposition) -> Result<()> {
        struct EndGuard<'a>(&'a AtomicBool);
        impl Drop for EndGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        self.ending_composition.store(true, Ordering::Release);
        let _guard = EndGuard(&self.ending_composition);
        unsafe { comp.EndComposition(ec) }?;
        let old = self.composition.lock().take();
        drop(old);
        Ok(())
    }

    /// 获取当前焦点文档管理器的顶 context.
    fn get_focus_context(&self) -> Result<(ITfContext, ITfDocumentMgr)> {
        let tm = self
            .lifecycle
            .manager()
            .ok_or_else(|| windows::core::Error::from(HRESULT(-1)))?;
        let doc_mgr: ITfDocumentMgr = unsafe { tm.GetFocus() }?;
        let ctx: ITfContext = unsafe { doc_mgr.GetBase() }?;
        Ok((ctx, doc_mgr))
    }

    /// 获取当前光标处的文本 range.
    fn get_selection_range(&self, ctx: &ITfContext, ec: u32) -> Result<ITfRange> {
        let mut sel = [TF_SELECTION::default()];
        let mut fetched: u32 = 0;
        unsafe { ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut sel, &mut fetched) }?;
        if fetched == 0 || sel[0].range.is_none() {
            return Err(windows::core::Error::from(HRESULT(-1)));
        }
        Ok(Option::clone(&sel[0].range).unwrap())
    }

    fn set_selection_to_range_end(
        &self,
        ctx: &ITfContext,
        ec: u32,
        range: &ITfRange,
    ) -> Result<()> {
        let mut selection = [TF_SELECTION {
            range: mem::ManuallyDrop::new(Some(range.clone())),
            style: TF_SELECTIONSTYLE {
                ase: TF_AE_END,
                fInterimChar: BOOL(0),
            },
        }];
        let result = unsafe { ctx.SetSelection(ec, &selection) };
        unsafe { mem::ManuallyDrop::drop(&mut selection[0].range) };
        result
    }

    /// 注册本 TIP 的自定义 display attribute 类别，使 TSF 能调用
    /// ITfDisplayAttributeProvider::GetDisplayAttributeInfo。
    fn register_display_attribute_categories(&self) {
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

        let category_mgr: Result<ITfCategoryMgr> = unsafe {
            CoCreateInstance(
                &windows::Win32::UI::TextServices::CLSID_TF_CategoryMgr,
                None,
                CLSCTX_INPROC_SERVER,
            )
        };
        match category_mgr {
            Ok(cat) => {
                let guids = [GUID_DISPLAY_ATTR_INPUT, GUID_DISPLAY_ATTR_CONVERTED];
                for guid in &guids {
                    let _ = unsafe {
                        cat.RegisterCategory(
                            &CLSID_TEXT_SERVICE,
                            &GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
                            guid,
                        )
                    };
                }
            }
            Err(e) => log::warn!("[TSF] 无法创建 ITfCategoryMgr: {e}，DisplayAttribute 不可用"),
        }
    }

    fn initialize_display_attribute_atoms(&self) {
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

        *self.ga_input.lock() = 0;
        *self.ga_converted.lock() = 0;

        let category_mgr: Result<ITfCategoryMgr> = unsafe {
            CoCreateInstance(
                &windows::Win32::UI::TextServices::CLSID_TF_CategoryMgr,
                None,
                CLSCTX_INPROC_SERVER,
            )
        };

        let Ok(cat) = category_mgr else {
            log::warn!("[TSF] 无法初始化 DisplayAttribute GUID atom");
            return;
        };

        match unsafe { cat.RegisterGUID(&GUID_DISPLAY_ATTR_INPUT) } {
            Ok(atom) => *self.ga_input.lock() = atom,
            Err(e) => log::warn!("[TSF] 注册编码态 GUID atom 失败: {e}"),
        }
        match unsafe { cat.RegisterGUID(&GUID_DISPLAY_ATTR_CONVERTED) } {
            Ok(atom) => *self.ga_converted.lock() = atom,
            Err(e) => log::warn!("[TSF] 注册候选态 GUID atom 失败: {e}"),
        }
    }

    fn display_attr_atom(&self, attr: DisplayAttrKind) -> Option<u32> {
        let atom = match attr {
            DisplayAttrKind::Input => *self.ga_input.lock(),
            DisplayAttrKind::Converted => *self.ga_converted.lock(),
        };
        (atom != 0).then_some(atom)
    }

    fn set_range_display_attribute(
        &self,
        context: &ITfContext,
        ec: u32,
        range: &ITfRange,
        attr: DisplayAttrKind,
    ) -> Result<()> {
        let Some(atom) = self.display_attr_atom(attr) else {
            return Ok(());
        };
        let atom = i32::try_from(atom).map_err(|_| windows::core::Error::from(HRESULT(-1)))?;
        let property: ITfProperty = unsafe { context.GetProperty(&GUID_PROP_ATTRIBUTE) }?;
        let value = make_i32_variant(atom);
        unsafe { property.SetValue(ec, range, &value) }?;
        Ok(())
    }

    fn keyboard_openclose_compartment(&self) -> Result<ITfCompartment> {
        let thread_mgr = self
            .lifecycle
            .manager()
            .ok_or_else(|| windows::core::Error::from(E_INVALIDARG))?;
        let manager: ITfCompartmentMgr = thread_mgr.cast()?;
        unsafe { manager.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE) }
    }

    fn read_compartment_mode(&self) -> Result<bool> {
        let value = unsafe { self.keyboard_openclose_compartment()?.GetValue() }?;
        let inner = unsafe { &value.Anonymous.Anonymous };
        if inner.vt != VT_I4 {
            return Err(E_INVALIDARG.into());
        }
        Ok(unsafe { inner.Anonymous.lVal != 0 })
    }

    fn write_compartment_mode(&self, chinese: bool) -> Result<()> {
        let tid = self.lifecycle.tid();
        let value = make_i32_variant(i32::from(chinese));
        unsafe { self.keyboard_openclose_compartment()?.SetValue(tid, &value) }
    }

    fn notify_lang_bar_flags(&self, flags: u32) {
        self.language_button.notify(flags);
        if flags & TF_LBI_ICON != 0 {
            self.width_button.state.notify(TF_LBI_ICON);
        }
    }

    fn notify_lang_bar(&self) {
        self.notify_lang_bar_flags(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP | TF_LBI_STATUS);
    }

    fn register_language_bar(&self, punk: &windows::core::IUnknown) -> Result<()> {
        let manager: ITfLangBarItemMgr =
            unsafe { CoCreateInstance(&CLSID_TF_LangBarItemMgr, None, CLSCTX_INPROC_SERVER) }?;
        let item: ITfLangBarItem = punk.cast()?;
        unsafe { manager.AddItem(&item) }?;
        self.lifecycle.record(Registration::LanguageBar);
        let width: ITfLangBarItem = self
            .width_button
            .to_interface::<ITfLangBarItemButton>()
            .cast()?;
        match unsafe { manager.AddItem(&width) } {
            Ok(()) => self.lifecycle.record(Registration::WidthBar(width)),
            Err(error) => log::warn!("[TSF] 注册全半角按钮失败: {error}"),
        }
        Ok(())
    }

    fn release_button_sinks(&self) {
        if !self.lifecycle.has_language_bar() {
            self.language_button.clear();
        }
        if !self.lifecycle.has_width_bar() {
            self.width_button.state.clear();
        }
    }

    fn register_compartment_sink(&self, punk: &windows::core::IUnknown) -> Result<()> {
        let compartment = self.keyboard_openclose_compartment()?;
        let source: ITfSource = compartment.cast()?;
        let sink: ITfCompartmentEventSink = punk.cast()?;
        let cookie =
            unsafe { source.AdviseSink(&<ITfCompartmentEventSink as Interface>::IID, &sink) }?;
        self.lifecycle.record(Registration::Compartment(cookie));

        match self.read_compartment_mode() {
            Ok(chinese) => self.apply_ime_mode(chinese),
            Err(error) => {
                log::debug!("[TSF] 键盘开关 compartment 尚无可读值: {error}");
                let chinese = self.input.chinese();
                self.write_compartment_mode(chinese)?;
            }
        }
        Ok(())
    }

    fn apply_ime_mode(&self, chinese: bool) {
        if !chinese {
            *self.digit_punctuation.lock() = DigitPunctuation::default();
        }
        self.input
            .set_chinese(chinese, |op| self.run_edit(op, None));
        self.notify_lang_bar();
    }

    /// 反转中英文模式。
    pub fn toggle_ime_mode(&self) {
        let next = !self.input.chinese();
        if let Err(error) = self.write_compartment_mode(next) {
            log::warn!("[TSF] 写入键盘开关 compartment 失败: {error}");
        }
        self.apply_ime_mode(next);
    }

    fn track_shift_toggle_keydown(&self, wparam: WPARAM) {
        self.shift_toggle_tracker
            .lock()
            .on_key_down(wparam.0 as u16, key_filter::is_shift_pressed());
    }

    fn lose_focus(&self) {
        *self.digit_punctuation.lock() = DigitPunctuation::default();
        self.input.lose_focus(|op| self.run_edit(op, None));
    }

    fn width_key(&self, wparam: WPARAM) -> bool {
        use core_engine::config::WidthKey;
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let vk = VIRTUAL_KEY(wparam.0 as u16);
        if !matches!(vk, VK_SPACE | VK_F12) || !key_filter::is_shift_pressed() {
            return false;
        }
        let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) < 0 };
        if down(VK_MENU) || down(VK_LWIN) || down(VK_RWIN) {
            return false;
        }
        let binding = match (vk, down(VK_CONTROL)) {
            (VK_SPACE, false) => WidthKey::ShiftSpace,
            (VK_SPACE, true) => WidthKey::CtrlShiftSpace,
            (VK_F12, false) => WidthKey::ShiftF12,
            (VK_F12, true) => WidthKey::CtrlShiftF12,
            _ => return false,
        };
        self.config_snapshot().hotkey.toggle_width == binding
    }

    fn prepare_key(&self, context: Option<&ITfContext>, wparam: WPARAM) -> Result<bool> {
        if !self.prepare_context(context)? {
            return Ok(false);
        }
        self.sync_runtime_if_needed();
        self.track_shift_toggle_keydown(wparam);
        Ok(self.input.recover(|op| self.run_edit(op, None)))
    }

    /// 两个按键回调共用同一组模式、修饰键与编码规则。
    fn translated_key(&self, wparam: WPARAM, lparam: LPARAM) -> Option<InputEvent> {
        if key_filter::is_system_modifier_pressed() {
            *self.digit_punctuation.lock() = DigitPunctuation::default();
            return None;
        }
        if !self.input.chinese() {
            return self
                .input
                .full_width()
                .then(|| key_filter::direct_key(wparam.0, lparam.0))
                .flatten();
        }
        let config = self.config_snapshot();
        let mode = self.input.mode();
        let event = key_filter::translate_for_mode(
            wparam.0,
            lparam.0,
            self.input.selecting(),
            &config.hotkey,
            mode,
            self.input.temporary_trigger(),
        );
        if !config.basic.ascii_punctuation_after_digit
            || mode != core_engine::InputMode::Main
            || self.composition.lock().is_some()
        {
            *self.digit_punctuation.lock() = DigitPunctuation::default();
        } else if !is_shift_vk(wparam.0 as u16) {
            // A number consumed as a selection or a table code isn't a typed digit.
            let digit = event.as_ref().is_some_and(|e| {
                matches!(e, InputEvent::Char(c) if c.is_ascii_digit())
                    && !self.input.would_handle_key(e, false)
            });
            let press = (wparam.0 as u16, unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetMessageTime()
            });
            if self.digit_punctuation.lock().key_down(
                press,
                digit,
                matches!(event, Some(InputEvent::Punctuation(_))),
            ) {
                // A raw key still belongs to a table that declares it as a code.
                // Otherwise Char is passed through to the editor unchanged.
                if let Some(InputEvent::Punctuation(c)) = event {
                    return Some(InputEvent::Char(c));
                }
            }
        }
        event
    }
}

impl ITfSource_Impl for TextService_Impl {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "windows-rs fixes this COM trait method as safe; TSF supplies riid and the method checks it for null before dereferencing"
    )]
    fn AdviseSink(&self, riid: *const GUID, punk: Ref<'_, windows::core::IUnknown>) -> Result<u32> {
        // SAFETY: TSF supplies a GUID for the duration of this callback.
        self.language_button.advise(unsafe { riid.as_ref() }, punk)
    }

    fn UnadviseSink(&self, cookie: u32) -> Result<()> {
        self.language_button.unadvise(cookie)
    }
}

impl ITfLangBarItem_Impl for TextService_Impl {
    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "windows-rs fixes this COM trait method as safe; TSF supplies pinfo and the method checks it for null before writing"
    )]
    fn GetInfo(&self, pinfo: *mut TF_LANGBARITEMINFO) -> Result<()> {
        if pinfo.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let info = TF_LANGBARITEMINFO {
            clsidService: CLSID_TEXT_SERVICE,
            guidItem: GUID_LBI_INPUTMODE,
            dwStyle: TF_LBI_STYLE_BTN_BUTTON | TF_LBI_STYLE_SHOWNINTRAY,
            ulSort: 0,
            szDescription: fixed_utf16("MyWubi 中英文切换"),
        };
        // SAFETY: pinfo was checked non-null and TSF supplies writable storage
        // for exactly one TF_LANGBARITEMINFO value.
        unsafe { pinfo.write(info) };
        Ok(())
    }

    fn GetStatus(&self) -> Result<u32> {
        self.language_button.status()
    }

    fn Show(&self, fshow: BOOL) -> Result<()> {
        self.language_button.show(fshow)
    }

    fn GetTooltipString(&self) -> Result<windows::core::BSTR> {
        let chinese = self.input.chinese();
        Ok(windows::core::BSTR::from(format!(
            "{}；右键打开辅助输入与快速造词",
            lang_bar_display(chinese).1
        )))
    }
}

impl ITfLangBarItemButton_Impl for TextService_Impl {
    fn OnClick(&self, click: TfLBIClick, _pt: &POINT, _prcarea: *const RECT) -> Result<()> {
        if click == TF_LBI_CLK_LEFT {
            self.toggle_ime_mode();
        } else if click == windows::Win32::UI::TextServices::TF_LBI_CLK_RIGHT {
            self.input_menu(_pt)?;
        }
        Ok(())
    }

    fn InitMenu(&self, _pmenu: Ref<'_, ITfMenu>) -> Result<()> {
        Ok(())
    }

    fn OnMenuSelect(&self, _wid: u32) -> Result<()> {
        Ok(())
    }

    fn GetIcon(&self) -> Result<HICON> {
        let chinese = self.input.chinese();
        lang_bar::icon(lang_bar_display(chinese).0)
    }

    fn GetText(&self) -> Result<windows::core::BSTR> {
        let chinese = self.input.chinese();
        Ok(windows::core::BSTR::from(lang_bar_display(chinese).0))
    }
}

impl ITfTextInputProcessor_Impl for TextService_Impl {
    fn Activate(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32) -> Result<()> {
        // ITfTextInputProcessorEx::ActivateEx 的退化调用。
        self.ActivateEx(ptim, tid, 0)
    }

    fn Deactivate(&self) -> Result<()> {
        self.lose_focus();
        let old = self.composition.lock().take();
        drop(old);
        self.input.terminated();
        if let Some(mut cw) = self.candidate_window.lock().take() {
            cw.shutdown();
        }

        self.prediction_check_queued.store(false, Ordering::Release);
        let dispatch = self.candidate_dispatch.lock().take();
        drop(dispatch);
        let result = self.lifecycle.deactivate(remove_registration);
        self.release_button_sinks();
        *self.focus_doc_mgr.lock() = None;

        // 清理状态机内部缓冲。
        *self.ga_input.lock() = 0;
        *self.ga_converted.lock() = 0;

        result?;
        self.entry_keys.lock().take();
        log::info!("[TSF] TIP deactivated");
        Ok(())
    }
}

impl ITfTextInputProcessorEx_Impl for TextService_Impl {
    fn ActivateEx(&self, ptim: Ref<'_, ITfThreadMgr>, tid: u32, dwflags: u32) -> Result<()> {
        let tm = match ptim.as_ref() {
            Some(tm) => tm,
            None => {
                log::error!("[TSF] ActivateEx: ptim 为空");
                return Err(HRESULT(-1).into());
            }
        };
        if self.lifecycle.owner().is_none() {
            // The subscriptions retain the service for this activation only.
            use windows::core::IUnknownImpl;
            self.lifecycle.set_owner(self.to_interface());
        }
        self.trace_next_key.store(true, Ordering::Relaxed);
        if !self.lifecycle.begin(tm.clone(), tid) {
            log::warn!("[TSF] ActivateEx: TIP 已激活，忽略重复激活");
            return Ok(());
        }
        {
            use windows::core::IUnknownImpl;
            let owner = self.to_object();
            let theme_owner = owner.clone();
            match crate::candidate_dispatch::CandidateDispatch::new(
                move |version, id, rank| {
                    if rank {
                        owner.input.open_rank_menu(version, id);
                    } else {
                        owner.choose_prediction(version, id);
                    }
                },
                move || theme_owner.notify_lang_bar_flags(TF_LBI_ICON),
            ) {
                Ok(dispatch) => *self.candidate_dispatch.lock() = Some(dispatch),
                Err(error) => log::warn!("候选点击窗口不可用: {error}"),
            }
        }
        let tm = tm.clone();
        // 保存激活标志（如 TF_TMAE_COMLESS）
        *self.activate_flags.lock() = dwflags;

        if let Some(punk_self) = self.clone_self_unknown() {
            if self.entry_keys.lock().is_none() {
                // ── 主路径：通过 ITfKeystrokeMgr 注册按键事件 sink ──
                // 这是 Microsoft 官方 TSF 示例推荐的方式，比 ITfSource::AdviseSink
                // 更可靠，确保 OnKeyDown/OnTestKeyDown 被正确调用。
                let kmgr_ok = match tm.cast::<ITfKeystrokeMgr>() {
                    Ok(kmgr) => match punk_self.cast::<ITfKeyEventSink>() {
                        Ok(key_sink) => {
                            match unsafe { kmgr.AdviseKeyEventSink(tid, &key_sink, true) } {
                                Ok(()) => {
                                    self.lifecycle.record(Registration::KeyEvent(tid));
                                    log::info!("[TSF] ITfKeystrokeMgr::AdviseKeyEventSink 成功");
                                    true
                                }
                                Err(e) => {
                                    log::error!("[TSF] AdviseKeyEventSink 失败: {e}");
                                    false
                                }
                            }
                        }
                        Err(e) => {
                            log::error!("[TSF] QI for ITfKeyEventSink 失败: {e}");
                            false
                        }
                    },
                    Err(e) => {
                        log::warn!(
                            "[TSF] ITfKeystrokeMgr 不可用 ({e})，回退到 ITfSource::AdviseSink"
                        );
                        false
                    }
                };

                if !kmgr_ok {
                    // ── 回退路径：通过 ITfSource::AdviseSink 注册 ──
                    if let Ok(source) = tm.cast::<ITfSource>() {
                        let iid_key = <ITfKeyEventSink as windows::core::Interface>::IID;
                        match unsafe { source.AdviseSink(&iid_key, &punk_self) } {
                            Ok(c) => {
                                self.lifecycle.record(Registration::SourceKey(c));
                                log::info!(
                                    "[TSF] 回退: ITfSource::AdviseSink ITfKeyEventSink 成功"
                                );
                            }
                            Err(e) => {
                                log::error!("[TSF] 回退: AdviseSink ITfKeyEventSink 仍然失败: {e}")
                            }
                        }
                    }
                }
            }
            // ── ITfThreadMgrEventSink：始终通过 ITfSource ──
            if let Ok(source) = tm.cast::<ITfSource>() {
                let iid_thread = <ITfThreadMgrEventSink as windows::core::Interface>::IID;
                match unsafe { source.AdviseSink(&iid_thread, &punk_self) } {
                    Ok(c) => self.lifecycle.record(Registration::ThreadEvent(c)),
                    Err(e) => log::error!("[TSF] AdviseSink ITfThreadMgrEventSink 失败: {e}"),
                }
            }
        } else {
            log::warn!("[TSF] Activate: self_unknown 未注入，跳过所有 AdviseSink");
        }
        let saved_using_kmgr = self
            .entry_keys
            .lock()
            .unwrap_or_else(|| self.lifecycle.using_keystroke_mgr());
        let saved_tid = tid;

        // 获取 self_unknown 引用于后续注册（clone 保持引用计数）
        let punk_self_later = self.clone_self_unknown();

        if let Some(ref punk) = punk_self_later {
            if !self.lifecycle.has_language_bar() {
                if let Err(error) = self.register_language_bar(punk) {
                    log::warn!("[TSF] 注册语言栏按钮失败: {error}");
                }
            }
            if let Err(error) = self.register_compartment_sink(punk) {
                log::warn!("[TSF] 注册键盘开关 compartment sink 失败: {error}");
            }
        }

        // 注册自定义 DisplayAttribute 类别。
        self.register_display_attribute_categories();
        self.initialize_display_attribute_atoms();

        // 注册 PreservedKey（中英文切换）
        if saved_tid != 0 && saved_using_kmgr {
            if let Ok(kmgr) = tm.cast::<ITfKeystrokeMgr>() {
                let cfg = self.config_snapshot();
                let (preserved_key, desc) = preserved_key_for_switch_key(cfg.basic.switch_key);
                let desc: Vec<u16> = format!("{desc}\0").encode_utf16().collect();
                if unsafe {
                    kmgr.PreserveKey(saved_tid, &GUID_PRESERVED_SHIFT, &preserved_key, &desc)
                }
                .is_ok()
                {
                    self.lifecycle.record(Registration::PreservedKey(
                        GUID_PRESERVED_SHIFT,
                        preserved_key,
                    ));
                }
                use windows::Win32::UI::TextServices::{TF_MOD_CONTROL, TF_MOD_SHIFT};
                for (vkey, guid) in [
                    (0x57, crate::guids::GUID_WORD_W),
                    (0x7b, crate::guids::GUID_WORD_F12),
                ] {
                    let key = TF_PRESERVEDKEY {
                        uVKey: vkey,
                        uModifiers: TF_MOD_CONTROL | TF_MOD_SHIFT,
                    };
                    let name: Vec<u16> = if guid == crate::guids::GUID_WORD_F12
                        && cfg.hotkey.toggle_width == core_engine::config::WidthKey::CtrlShiftF12
                    {
                        "切换全半角"
                    } else {
                        "快速造词"
                    }
                    .encode_utf16()
                    .collect();
                    if unsafe { kmgr.PreserveKey(saved_tid, &guid, &key, &name) }.is_ok() {
                        self.lifecycle.record(Registration::PreservedKey(guid, key));
                    }
                }
            }
        }

        // 注册 ITfThreadFocusSink（线程焦点变化通知）
        if let Some(ref punk) = punk_self_later {
            if let Ok(source) = tm.cast::<ITfSource>() {
                let iid_thread_focus = <ITfThreadFocusSink as Interface>::IID;
                if let Ok(cookie) = unsafe { source.AdviseSink(&iid_thread_focus, punk) } {
                    self.lifecycle.record(Registration::ThreadFocus(cookie));
                    log::debug!("[TSF] ITfThreadFocusSink 注册成功");
                }
            }
        }

        self.bind_focused_edit_sink();

        let activated = self.lifecycle.finish_activation(remove_registration);
        if !matches!(activated, Ok(true)) {
            self.release_button_sinks();
            self.input.terminated();
            *self.ga_input.lock() = 0;
            *self.ga_converted.lock() = 0;
            activated?;
            return Ok(());
        }

        log::info!(
            "[TSF] TIP activated tid={tid} pid={} engine={} dll={:?}",
            std::process::id(),
            env!("CARGO_PKG_VERSION"),
            crate::get_this_dll_path().ok()
        );
        Ok(())
    }
}

impl ITfCompositionSink_Impl for TextService_Impl {
    fn OnCompositionTerminated(
        &self,
        _ecwrite: u32,
        _pcomp: Ref<'_, ITfComposition>,
    ) -> Result<()> {
        if self.ending_composition.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut current = self.composition.lock();
        if let (Some(comp), Some(terminated)) = (current.as_ref(), _pcomp.as_ref()) {
            if Interface::as_raw(comp) != Interface::as_raw(terminated) {
                return Ok(());
            }
        }
        let old = current.take();
        drop(current);
        drop(old);
        self.input.terminated();
        Ok(())
    }
}

impl ITfDisplayAttributeProvider_Impl for TextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        let enum_obj = DisplayAttributeInfoEnum {
            items: make_display_attr_infos(),
            index: Mutex::new(0),
        };
        Ok(windows::core::ComObject::new(enum_obj).to_interface())
    }

    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        if guid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let guid_safe = unsafe { &*guid };
        if *guid_safe == GUID_DISPLAY_ATTR_INPUT {
            Ok(make_display_attr_info(
                GUID_DISPLAY_ATTR_INPUT,
                "编码输入态",
                attr_input(),
            ))
        } else if *guid_safe == GUID_DISPLAY_ATTR_CONVERTED {
            Ok(make_display_attr_info(
                GUID_DISPLAY_ATTR_CONVERTED,
                "候选态",
                attr_converted(),
            ))
        } else {
            Err(E_INVALIDARG.into())
        }
    }
}

impl ITfThreadFocusSink_Impl for TextService_Impl {
    fn OnSetThreadFocus(&self) -> Result<()> {
        log::debug!("[TSF] 线程焦点获得");
        Ok(())
    }

    fn OnKillThreadFocus(&self) -> Result<()> {
        log::debug!("[TSF] 线程焦点丢失");
        self.lose_focus();
        Ok(())
    }
}

impl ITfTextEditSink_Impl for TextService_Impl {
    fn OnEndEdit(
        &self,
        _pic: Ref<'_, ITfContext>,
        _ecreadonly: u32,
        _peditrecord: Ref<'_, ITfEditRecord>,
    ) -> Result<()> {
        // Some TSF bridges expose the pre-commit selection during OnEndEdit.
        // Re-read on the apartment after the host has completed the transaction.
        let config = self.config_snapshot();
        if !self.writing_host.load(Ordering::Acquire)
            && (config.prediction.enabled
                || (config.personal.collect || config.frequency.record)
                || config.personal.predict)
        {
            self.queue_context_read();
        }
        // 如果 composition 被外部编辑破坏，ITfCompositionSink::OnCompositionTerminated
        // 会收到通知并清理状态。此处仅做日志监控。
        if self.composition.lock().is_some() {
            log::trace!("[TSF] OnEndEdit — composing 中检测到文本变更");
        }
        Ok(())
    }
}

// ── Phase 4: ITfFunction + ITfFnGetPreferredTouchKeyboardLayout ──

impl ITfFunction_Impl for TextService_Impl {
    fn GetDisplayName(&self) -> Result<windows::core::BSTR> {
        Ok(windows::core::BSTR::from("MyWubi"))
    }
}

impl ITfFnGetPreferredTouchKeyboardLayout_Impl for TextService_Impl {
    fn GetLayout(
        &self,
        ptkblayouttype: *mut TKBLayoutType,
        pwpreferredlayoutid: *const u16,
    ) -> Result<()> {
        unsafe {
            *ptkblayouttype = TKBLT_OPTIMIZED;
            *(pwpreferredlayoutid as *mut u16) = TKBL_OPT_SIMPLIFIED_CHINESE_PINYIN as u16;
        }
        Ok(())
    }
}

impl ITfFunctionProvider_Impl for TextService_Impl {
    fn GetType(&self) -> Result<GUID> {
        Ok(crate::guids::CLSID_TEXT_SERVICE)
    }

    fn GetDescription(&self) -> Result<windows::core::BSTR> {
        Ok(windows::core::BSTR::from("MyWubi 形码输入法"))
    }

    fn GetFunction(
        &self,
        rguid: *const windows_core::GUID,
        riid: *const windows_core::GUID,
    ) -> Result<windows_core::IUnknown> {
        let guid = unsafe { &*rguid };
        let iid = unsafe { &*riid };
        // 标准 TSF 中, 通过查询 IID_ITfFnGetPreferredTouchKeyboardLayout
        // 来返回触摸键盘布局接口。TextService 同时实现了该接口。
        if *guid == GUID::zeroed()
            && *iid == <ITfFnGetPreferredTouchKeyboardLayout as Interface>::IID
        {
            use windows::core::IUnknownImpl;
            let layout: ITfFnGetPreferredTouchKeyboardLayout = self.to_interface();
            return Ok(layout.into());
        }
        Err(HRESULT(-1).into())
    }
}

impl ITfCompartmentEventSink_Impl for TextService_Impl {
    fn OnChange(&self, rguid: *const GUID) -> Result<()> {
        if rguid.is_null() || unsafe { *rguid } != GUID_COMPARTMENT_KEYBOARD_OPENCLOSE {
            return Ok(());
        }
        match self.read_compartment_mode() {
            Ok(chinese) => self.apply_ime_mode(chinese),
            Err(error) => log::warn!("[TSF] 读取键盘开关 compartment 失败: {error}"),
        }
        Ok(())
    }
}

impl ITfThreadMgrEventSink_Impl for TextService_Impl {
    fn OnInitDocumentMgr(&self, _pdim: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnUninitDocumentMgr(&self, _pdim: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }

    fn OnSetFocus(
        &self,
        pdimfocus: Ref<'_, ITfDocumentMgr>,
        _pdimprevfocus: Ref<'_, ITfDocumentMgr>,
    ) -> Result<()> {
        if pdimfocus.as_ref() != _pdimprevfocus.as_ref() {
            self.lose_focus();
        }
        let top = pdimfocus
            .as_ref()
            .and_then(|dm| unsafe { dm.GetTop().ok() });
        self.bind_edit_sink(top.as_ref());
        let new_mgr = pdimfocus.as_ref().cloned();
        let old = std::mem::replace(&mut *self.focus_doc_mgr.lock(), new_mgr);
        drop(old);
        Ok(())
    }

    fn OnPushContext(&self, _pic: Ref<'_, ITfContext>) -> Result<()> {
        self.bind_focused_edit_sink();
        Ok(())
    }

    fn OnPopContext(&self, _pic: Ref<'_, ITfContext>) -> Result<()> {
        self.bind_focused_edit_sink();
        Ok(())
    }
}

impl ITfKeyEventSink_Impl for TextService_Impl {
    fn OnSetFocus(&self, fforeground: BOOL) -> Result<()> {
        log::debug!(
            "[TSF] KeyEventSink OnSetFocus foreground={:?}",
            fforeground.0
        );
        if !fforeground.as_bool() {
            self.lose_focus();
        }
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        _pic: Ref<'_, ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Result<BOOL> {
        if !self.prepare_key(_pic.as_ref(), wparam)? {
            return Ok(BOOL(0));
        }
        if self.quick_word_key(wparam.0) || self.width_key(wparam) {
            return Ok(BOOL(1));
        }
        let event = self.translated_key(wparam, lparam);
        if !key_filter::is_system_modifier_pressed()
            && self
                .input
                .palette_key(wparam.0 as u16, false, |_| Ok::<_, &str>(None))
        {
            return Ok(BOOL(1));
        }
        if !key_filter::is_system_modifier_pressed()
            && self
                .input
                .candidate_navigation(wparam.0 as u16, event.as_ref(), false)
        {
            return Ok(BOOL(1));
        }
        let handled = if let Some(event) = event {
            self.input.test_key(&event, false)
        } else {
            self.input.clear_prediction_context();
            false
        };
        // An editor may consume undo, delete or cursor movement without sending
        // OnEndEdit. Observe the result after dispatch, without consuming the key.
        if !handled
            && (self.config_snapshot().personal.collect || self.config_snapshot().frequency.record)
        {
            self.queue_context_read();
        }
        Ok(BOOL(handled as i32))
    }

    fn OnTestKeyUp(
        &self,
        _pic: Ref<'_, ITfContext>,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> Result<BOOL> {
        self.digit_punctuation.lock().key_up(_wparam.0 as u16);
        Ok(BOOL(0))
    }

    fn OnKeyDown(&self, pic: Ref<'_, ITfContext>, wparam: WPARAM, lparam: LPARAM) -> Result<BOOL> {
        if !self.prepare_key(pic.as_ref(), wparam)? {
            return Ok(BOOL(0));
        }
        if self.quick_word_key(wparam.0) {
            if lparam.0 & (1 << 30) == 0 {
                self.open_quick_word(pic.as_ref())?;
            }
            return Ok(BOOL(1));
        }
        if self.width_key(wparam) {
            if lparam.0 & (1 << 30) == 0 {
                self.width_button.toggle();
            }
            return Ok(BOOL(1));
        }
        if self.trace_next_key.swap(false, Ordering::Relaxed) {
            log::info!(
                "[TSF] first key dispatched pid={} engine={} dll={:?}",
                std::process::id(),
                env!("CARGO_PKG_VERSION"),
                crate::get_this_dll_path()
            );
        }
        let event = self.translated_key(wparam, lparam);
        if !key_filter::is_system_modifier_pressed()
            && self
                .input
                .palette_key(wparam.0 as u16, true, |op| self.run_edit(op, None))
        {
            return Ok(BOOL(1));
        }
        if !key_filter::is_system_modifier_pressed()
            && self
                .input
                .candidate_navigation(wparam.0 as u16, event.as_ref(), true)
        {
            return Ok(BOOL(1));
        }
        let Some(event) = event else {
            self.input.clear_prediction_context();
            return Ok(BOOL(0));
        };
        if !self.input.chinese() {
            // Direct English bypasses context capture, assistance and candidates.
            let handled = self.input.handle_in_context(
                pic.as_ref()
                    .map_or(0, |context| context.as_raw() as usize as u64),
                event,
                false,
                None,
                |op| self.run_edit(op, pic.as_ref()),
            );
            return Ok(BOOL(handled as i32));
        }
        let config = self.config_snapshot();
        if config.prediction.enabled
            || (config.personal.collect || config.frequency.record)
            || config.personal.predict
            || config.frequency.rank
            || config.expressions.emoji.needed()
            || config.expressions.kaomoji.needed()
        {
            if let Some(context) = pic.as_ref() {
                let editor = context
                    .cast::<IUnknown>()
                    .map(|u| u.as_raw() as usize as u64)
                    .unwrap_or(0);
                let prefix = crate::prediction_context::read(
                    context,
                    self.lifecycle.tid(),
                    (config.prediction.enabled
                        || (config.personal.collect || config.frequency.record)
                        || config.personal.predict)
                        && self.composition.lock().is_none(),
                );
                self.input.sync_prediction_context(editor, prefix);
            } else {
                self.input.clear_prediction_context();
            }
        }
        self.ensure_candidate_window(pic.as_ref());
        let theme = self.theme_snapshot();
        let anchor = pic
            .as_ref()
            .and_then(|context| {
                crate::screen_geometry::get_selection_position(context, self.lifecycle.tid())
            })
            .or_else(|| crate::screen_geometry::get_caret_position_win32(theme.font_size))
            .or_else(|| self.candidate_tx.load().anchor)
            .or_else(crate::screen_geometry::get_cursor_position);
        let editor = pic
            .as_ref()
            .and_then(|context| context.cast::<IUnknown>().ok())
            .map(|context| context.as_raw() as usize as u64)
            .unwrap_or(0);
        // A direct full-width digit or unmatched selection digit counts only
        // after the host accepts the corresponding edit.
        let suffix = match event {
            InputEvent::Char(c @ '0'..='9') if config.basic.ascii_punctuation_after_digit => {
                let view = self.candidate_tx.load();
                let slot = if c == '0' {
                    10
                } else {
                    c as usize - '0' as usize
                };
                let digit = if self.input.full_width()
                    && self.input.mode() == core_engine::InputMode::Main
                {
                    core_engine::config::CharacterWidth::Full.direct(c)
                } else {
                    c
                };
                if view.items.is_empty() && digit != c {
                    Some(digit.to_string())
                } else {
                    view.items
                        .first()
                        .filter(|_| slot > view.items.len())
                        .map(|first| format!("{}{digit}", first.text))
                }
            }
            _ => None,
        };
        let handled = self
            .input
            .handle_in_context(editor, event, false, anchor, |op| {
                let result = self.run_edit(op, pic.as_ref());
                if result.is_ok() && matches!(op, EditSessionOp::CommitAndReplace { text, .. } if Some(text) == suffix.as_ref()) {
                    self.digit_punctuation.lock().last_was_digit = true;
                }
                result
            });
        self.pump_prediction();
        Ok(BOOL(handled as i32))
    }

    fn OnKeyUp(&self, _pic: Ref<'_, ITfContext>, _wparam: WPARAM, _lparam: LPARAM) -> Result<BOOL> {
        self.digit_punctuation.lock().key_up(_wparam.0 as u16);
        Ok(BOOL(0))
    }

    #[expect(
        clippy::not_unsafe_ptr_arg_deref,
        reason = "TSF supplies a GUID through a safe windows-rs trait callback"
    )]
    fn OnPreservedKey(&self, _pic: Ref<'_, ITfContext>, rguid: *const GUID) -> Result<BOOL> {
        // SAFETY: TSF keeps this GUID valid for the duration of the callback.
        let guid = unsafe { rguid.as_ref() }.ok_or(E_INVALIDARG)?;
        if *guid == crate::guids::GUID_WORD_W || *guid == crate::guids::GUID_WORD_F12 {
            use core_engine::config::{QuickWordKey, WidthKey};
            self.sync_runtime_if_needed();
            let bindings = self.config_snapshot().hotkey;
            // Some TSF hosts dispatch the preserved chord without a KeyDown.
            self.shift_toggle_tracker.lock().on_key_down(
                if *guid == crate::guids::GUID_WORD_F12 {
                    0x7b
                } else {
                    0x57
                },
                true,
            );
            if *guid == crate::guids::GUID_WORD_F12
                && bindings.toggle_width == WidthKey::CtrlShiftF12
                && !bindings.width_conflicts_with_quick_word()
            {
                self.width_button.toggle();
                return Ok(BOOL(1));
            }
            let configured = bindings.quick_word;
            let enabled = matches!(configured, QuickWordKey::CtrlShiftW)
                && *guid == crate::guids::GUID_WORD_W
                || matches!(configured, QuickWordKey::CtrlShiftF12)
                    && *guid == crate::guids::GUID_WORD_F12;
            if enabled {
                self.open_quick_word(_pic.as_ref())?;
            }
            return Ok(BOOL::from(enabled));
        }
        if *guid == GUID_PRESERVED_SHIFT {
            let cfg = self.config_snapshot();
            if cfg.basic.switch_key != SwitchKey::Shift
                || self.shift_toggle_tracker.lock().consume_preserved_key()
            {
                self.toggle_ime_mode();
                Ok(BOOL(1))
            } else {
                Ok(BOOL(0))
            }
        } else {
            Ok(BOOL(0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn com_text_service() -> windows::core::ComObject<TextService> {
        let dict = Dictionary::from_entries(Vec::new(), None, Default::default()).unwrap();
        let candidate_tx = Arc::new(ArcSwap::from_pointee(CandidateData::hidden(
            ThemeSnapshot::default(),
        )));
        windows::core::ComObject::new(TextService::new(dict, 5, false, candidate_tx))
    }

    #[test]
    fn compartment_sink_starts_unregistered() {
        let service = com_text_service();

        assert!(service.lifecycle.manager().is_none());
    }

    #[test]
    fn same_com_service_can_activate_after_deactivation() {
        // TSF (including SearchApp) may retain the COM object across profile switches.
        std::thread::spawn(|| unsafe {
            use windows::Win32::System::Com::{
                CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
            };
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            {
                let thread_mgr_clsid = GUID::from_u128(0x529a9e6b_6587_4f23_ab9e_9c7d683e3c50);
                let manager: ITfThreadMgr =
                    CoCreateInstance(&thread_mgr_clsid, None, CLSCTX_INPROC_SERVER).unwrap();
                let tid = manager.Activate().unwrap();
                let service = com_text_service();
                let processor: ITfTextInputProcessorEx = service.to_interface();
                for _ in 0..2 {
                    processor.ActivateEx(&manager, tid, 0).unwrap();
                    assert!(service.lifecycle.manager().is_some());
                    processor.Deactivate().unwrap();
                    assert!(service.lifecycle.owner().is_none());
                }
                manager.Deactivate().unwrap();
            }
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn preserved_ctrl_shift_f12_respects_the_current_binding_and_shift_release() {
        use core_engine::config::{QuickWordKey, WidthKey};
        let mut cfg = Config::default();
        cfg.hotkey.quick_word = QuickWordKey::Disabled;
        cfg.hotkey.toggle_width = WidthKey::CtrlShiftF12;
        let service = windows::core::ComObject::new(TextService::from_config(
            Dictionary::empty(),
            &cfg,
            Arc::new(ArcSwap::from_pointee(CandidateData::hidden(
                ThemeSnapshot::default(),
            ))),
        ));
        let sink: ITfKeyEventSink = service.to_interface();
        unsafe {
            assert!(!sink
                .OnPreservedKey(None, &crate::guids::GUID_WORD_W)
                .unwrap()
                .as_bool());
            assert!(sink
                .OnPreservedKey(None, &crate::guids::GUID_WORD_F12)
                .unwrap()
                .as_bool());
            assert!(service.input.full_width());
            assert!(!sink
                .OnPreservedKey(None, &GUID_PRESERVED_SHIFT)
                .unwrap()
                .as_bool());
            assert!(service.input.chinese());
        }
    }

    #[test]
    fn width_button_changes_the_session_without_switching_language() {
        let service = com_text_service();
        let width: ITfLangBarItemButton = service.width_button.to_interface();
        let language: ITfLangBarItemButton = service.to_interface();
        let mut info = TF_LANGBARITEMINFO::default();
        unsafe {
            width.GetInfo(&mut info).unwrap();
            assert_ne!(info.guidItem, GUID_LBI_INPUTMODE);
            assert_eq!(width.GetText().unwrap().to_string(), "半");
            assert!(!service.input.test_key(&InputEvent::Space, false));
            width
                .OnClick(TF_LBI_CLK_LEFT, POINT::default(), ptr::null())
                .unwrap();
            assert_eq!(width.GetText().unwrap().to_string(), "全");
            assert!(service.input.test_key(&InputEvent::Space, false));
            assert_eq!(language.GetText().unwrap().to_string(), "中");
            width
                .OnClick(TF_LBI_CLK_LEFT, POINT::default(), ptr::null())
                .unwrap();
            assert_eq!(width.GetText().unwrap().to_string(), "半");
        }
    }

    #[test]
    fn language_bar_item_uses_sdk_input_mode_guid() {
        let service = com_text_service();
        let button: ITfLangBarItemButton = service.to_interface();
        let item: ITfLangBarItem = button.cast().unwrap();
        let mut info = TF_LANGBARITEMINFO::default();

        unsafe { item.GetInfo(&mut info) }.unwrap();

        assert_eq!(
            info.guidItem,
            windows::Win32::UI::TextServices::GUID_LBI_INPUTMODE
        );
    }

    #[test]
    fn advise_sink_rejects_wrong_iid_with_cannot_connect() {
        let service = com_text_service();
        let source: ITfSource = service.to_interface();
        let unknown: windows::core::IUnknown = service.to_interface();

        let error = unsafe { source.AdviseSink(&GUID::from_u128(0), &unknown) }.unwrap_err();

        assert_eq!(
            error.code(),
            windows::Win32::System::Ole::CONNECT_E_CANNOTCONNECT
        );
    }

    #[test]
    fn advise_sink_maps_sink_query_failure_to_cannot_connect() {
        let service = com_text_service();
        let source: ITfSource = service.to_interface();
        let unknown: windows::core::IUnknown = service.to_interface();

        let error = unsafe { source.AdviseSink(&<ITfLangBarItemSink as Interface>::IID, &unknown) }
            .unwrap_err();

        assert_eq!(
            error.code(),
            windows::Win32::System::Ole::CONNECT_E_CANNOTCONNECT
        );
    }

    #[test]
    fn composition_attributes_preserve_host_text_and_background_colors() {
        for attribute in [attr_input(), attr_converted()] {
            assert_eq!(attribute.crText.r#type, TF_CT_NONE);
            assert_eq!(attribute.crBk.r#type, TF_CT_NONE);
        }
        assert_eq!(attr_input().lsStyle, TF_LS_DOT);
        assert_eq!(attr_converted().lsStyle, TF_LS_SOLID);
    }

    #[test]
    fn theme_snapshot_comes_from_config_appearance() {
        let mut cfg = Config::default();
        cfg.appearance.font_size = 18;
        cfg.appearance.primary_color = 0xFF102030;
        cfg.appearance.background_color = 0xFFF0E0D0;
        cfg.appearance.highlight_color = 0xFFABCDEF;

        let theme = ThemeSnapshot::from_config(&cfg);

        assert_eq!(theme.font_size, 18);
        assert_eq!(theme.primary_color, 0xFF102030);
        assert_eq!(theme.background_color, 0xFFF0E0D0);
        assert_eq!(theme.highlight_color, 0xFFABCDEF);
    }

    #[test]
    fn chinese_mode_uses_chinese_language_bar_text() {
        assert_eq!(lang_bar_display(true), ("中", "中文模式"));
    }

    #[test]
    fn rendered_language_bar_glyphs_keep_opacity_on_both_taskbar_colors() {
        use windows::Win32::{
            Graphics::Gdi::GetBitmapBits,
            UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo},
        };
        for text in ["中", "英"] {
            for ink in [32, 250] {
                let icon = create_lang_bar_icon(text, [ink; 3], 16).unwrap();
                let mut info = ICONINFO::default();
                let mut pixels = [0u8; 1024];
                unsafe {
                    GetIconInfo(icon, &mut info).unwrap();
                    let read = GetBitmapBits(
                        info.hbmColor,
                        pixels.len() as i32,
                        pixels.as_mut_ptr().cast(),
                    );
                    let _ = DeleteObject(info.hbmColor.into());
                    let _ = DeleteObject(info.hbmMask.into());
                    DestroyIcon(icon).unwrap();
                    assert_eq!(read, 1024);
                }
                let (pixels, _) = pixels.as_chunks::<4>();
                assert!(pixels.iter().any(|p| p[3] >= 230));
                assert!(pixels
                    .iter()
                    .all(|p| p[0] == (u16::from(p[3]) * u16::from(ink) / 255) as u8
                        && p[1] == p[0]
                        && p[2] == p[0]));
            }
        }
    }

    #[test]
    fn english_mode_uses_english_language_bar_text() {
        assert_eq!(lang_bar_display(false), ("英", "英文模式"));
    }

    #[test]
    fn fixed_utf16_fills_description_and_keeps_trailing_nul() {
        let value = fixed_utf16::<8>("MyWubi");

        assert_eq!(value, [77, 121, 87, 117, 98, 105, 0, 0]);
    }

    #[test]
    fn ascii_punctuation_follows_a_typed_digit_only_once() {
        let mut state = DigitPunctuation::default();
        state.key_down((0x31, 1), true, false);
        state.key_up(0x31);
        let period = (0xbe, 2);
        assert!(state.key_down(period, false, true));
        assert!(state.key_down(period, false, true)); // TSF re-tests one message
        state.key_up(0xbe);
        assert!(!state.key_down(period, false, true)); // another press within the same tick
        state.key_down((0x31, 3), true, false);
        state.key_down((0x08, 4), false, false);
        assert!(!state.key_down((0xbe, 5), false, true));
    }

    #[test]
    fn shift_toggle_tracker_toggles_for_shift_alone() {
        let mut tracker = ShiftKeyToggleTracker::default();

        tracker.on_key_down(VK_SHIFT.0, false);

        assert!(tracker.consume_preserved_key());
    }

    #[test]
    fn shift_toggle_tracker_ignores_shift_letter_combo() {
        let mut tracker = ShiftKeyToggleTracker::default();

        tracker.on_key_down(VK_SHIFT.0, false);
        tracker.on_key_down(b'A' as u16, true);

        assert!(!tracker.consume_preserved_key());
    }

    #[test]
    fn shift_toggle_tracker_resets_after_combo() {
        let mut tracker = ShiftKeyToggleTracker::default();

        tracker.on_key_down(VK_SHIFT.0, false);
        tracker.on_key_down(b'A' as u16, true);
        assert!(!tracker.consume_preserved_key());

        tracker.on_key_down(VK_SHIFT.0, false);
        assert!(tracker.consume_preserved_key());
    }
}
