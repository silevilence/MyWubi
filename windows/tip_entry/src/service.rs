use super::{factory, selected_directory, Exports};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    path::PathBuf,
};
use windows::core::{
    implement, ComObject, IUnknown, IUnknownImpl, Interface, Ref, Result, BOOL, BSTR, GUID, HRESULT,
};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, LPARAM, WPARAM,
};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::Win32::UI::TextServices::*;

#[implement(IClassFactory)]
struct Factory(PathBuf);

pub(super) unsafe fn class_object(root: PathBuf, iid: &GUID, out: *mut *mut c_void) -> HRESULT {
    let factory: IClassFactory = ComObject::new(Factory(root)).to_interface();
    factory.query(iid, out)
}

#[derive(Clone)]
struct Engine {
    directory: PathBuf,
    service: ITfTextInputProcessorEx,
    keys: ITfKeyEventSink,
    exports: Exports,
}

impl Engine {
    fn open(directory: PathBuf) -> Result<Self> {
        let exports = factory(&directory).ok_or(CLASS_E_CLASSNOTAVAILABLE)?;
        unsafe {
            let mut raw = std::ptr::null_mut();
            (exports.class)(
                &tip_manager::guids::CLSID_TEXT_SERVICE,
                &IClassFactory::IID,
                &mut raw,
            )
            .ok()?;
            let class = IClassFactory::from_raw(raw);
            let service: ITfTextInputProcessorEx = class.CreateInstance(None)?;
            let keys = service.cast()?;
            Ok(Self {
                directory,
                service,
                keys,
                exports,
            })
        }
    }
    fn activate(&self, primary: bool, manager: &ITfThreadMgr, id: u32, flags: u32) -> Result<()> {
        unsafe {
            (self.exports.route)(self.service.as_raw(), i32::from(primary)).ok()?;
            self.service.ActivateEx(manager, id, flags)
        }
    }
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if iid.is_null() || out.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *out = std::ptr::null_mut();
        }
        if outer.as_ref().is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let preferred = selected_directory(&self.0);
        let engine = preferred
            .and_then(|path| Engine::open(path).ok())
            .or_else(|| super::baseline_directory(&self.0).and_then(|p| Engine::open(p).ok()));
        #[cfg(test)]
        let engine = engine.or_else(|| Engine::open(self.0.clone()).ok());
        let engine = engine.ok_or(CLASS_E_CLASSNOTAVAILABLE)?;
        let entry: IUnknown = ComObject::new(Service {
            original: self.0.clone(),
            engine: RefCell::new(engine),
            pending: RefCell::new(None),
            activation: RefCell::new(None),
            subscription: RefCell::new(None),
            tested: Cell::new(None),
            switching: Cell::new(false),
        })
        .to_interface();
        unsafe { entry.query(iid, out).ok() }
    }
    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

#[implement(
    ITfTextInputProcessor,
    ITfTextInputProcessorEx,
    ITfKeyEventSink,
    ITfDisplayAttributeProvider,
    ITfFunctionProvider,
    ITfFunction,
    ITfFnGetPreferredTouchKeyboardLayout
)]
struct Service {
    original: PathBuf,
    engine: RefCell<Engine>,
    pending: RefCell<Option<Engine>>,
    activation: RefCell<Option<(ITfThreadMgr, u32, u32)>>,
    switching: Cell<bool>,
    subscription: RefCell<Option<Subscription>>,
    tested: Cell<Option<KeyMessage>>,
}

enum Subscription {
    Primary(ITfKeystrokeMgr, u32),
    Source(ITfSource, u32),
}
impl Subscription {
    fn new(manager: &ITfThreadMgr, id: u32, sink: &ITfKeyEventSink) -> Result<Self> {
        unsafe {
            if let Ok(keys) = manager.cast::<ITfKeystrokeMgr>() {
                if keys.AdviseKeyEventSink(id, sink, true).is_ok() {
                    return Ok(Self::Primary(keys, id));
                }
            }
            let source: ITfSource = manager.cast()?;
            let cookie = source.AdviseSink(&ITfKeyEventSink::IID, sink)?;
            Ok(Self::Source(source, cookie))
        }
    }
    fn remove(&self) -> Result<()> {
        unsafe {
            match self {
                Self::Primary(keys, id) => keys.UnadviseKeyEventSink(*id),
                Self::Source(source, cookie) => source.UnadviseSink(*cookie),
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct KeyMessage {
    context: usize,
    key: usize,
    flags: isize,
    time: i32,
}
impl KeyMessage {
    fn new(ctx: Option<&ITfContext>, key: WPARAM, flags: LPARAM) -> Self {
        Self {
            context: ctx.map_or(0, |c| c.as_raw() as usize),
            key: key.0,
            flags: flags.0,
            time: unsafe { windows::Win32::UI::WindowsAndMessaging::GetMessageTime() },
        }
    }
}

impl Service_Impl {
    // Never hold a RefCell borrow across an external COM call: TSF can
    // synchronously reenter the original object during unadvise/activate.
    fn current(&self) -> Engine {
        self.engine.borrow().clone()
    }
    fn try_switch(&self) {
        self.try_switch_with(|| selected_directory(&self.original))
    }
    fn try_switch_with(&self, selected: impl FnOnce() -> Option<PathBuf>) {
        if self.switching.replace(true) {
            return;
        }
        struct Restore<'a>(&'a Cell<bool>);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _restore = Restore(&self.switching);
        let old = self.current();
        if unsafe { (old.exports.ready)(old.service.as_raw()) } == 0 {
            return;
        }
        let Some(path) = selected() else {
            return;
        };
        if path == old.directory {
            self.pending.take();
            return;
        }
        let Some((manager, id, flags)) = self.activation.borrow().clone() else {
            return;
        };
        let staged = self.pending.take();
        let Some(next) = staged
            .filter(|engine| engine.directory == path)
            .or_else(|| Engine::open(path).ok())
        else {
            return;
        };
        // A cold backend is connecting off the host thread. Keep routing keys to
        // the active engine until its replacement can actually accept a word.
        if unsafe { (next.exports.ready)(next.service.as_raw()) } == 0 {
            self.pending.replace(Some(next));
            return;
        }
        let primary = matches!(
            self.subscription.borrow().as_ref(),
            Some(Subscription::Primary(..))
        );
        if unsafe { old.service.Deactivate() }.is_err() || self.activation.borrow().is_none() {
            return;
        }
        self.engine.replace(next.clone());
        if next.activate(primary, &manager, id, flags).is_err() {
            let _ = unsafe { next.service.Deactivate() };
            self.engine.replace(old.clone());
            if self.activation.borrow().is_some() {
                let _ = old.activate(primary, &manager, id, flags);
            }
        }
    }
}

impl ITfTextInputProcessor_Impl for Service_Impl {
    fn Activate(&self, manager: Ref<'_, ITfThreadMgr>, id: u32) -> Result<()> {
        self.ActivateEx(manager, id, 0)
    }
    fn Deactivate(&self) -> Result<()> {
        self.tested.set(None);
        self.pending.take();
        self.activation.replace(None);
        let result = unsafe { self.current().service.Deactivate() };
        if let Some(sub) = self.subscription.take() {
            if let Err(err) = sub.remove() {
                self.subscription.replace(Some(sub));
                return Err(err);
            }
        }
        result
    }
}
impl ITfTextInputProcessorEx_Impl for Service_Impl {
    fn ActivateEx(&self, manager: Ref<'_, ITfThreadMgr>, id: u32, flags: u32) -> Result<()> {
        let manager = manager.as_ref().ok_or(E_POINTER)?;
        if self.activation.borrow().is_some() {
            return Ok(());
        }
        let keys: ITfKeyEventSink = self.to_interface();
        let sub = Subscription::new(manager, id, &keys)?;
        let primary = matches!(sub, Subscription::Primary(..));
        self.subscription.replace(Some(sub));
        self.activation.replace(Some((manager.clone(), id, flags)));
        let current = self.current();
        if let Err(error) = current.activate(primary, manager, id, flags) {
            let _ = unsafe { current.service.Deactivate() };
            if let Some(fallback) = super::baseline_directory(&self.original)
                .filter(|p| *p != current.directory)
                .and_then(|p| Engine::open(p).ok())
            {
                self.engine.replace(fallback.clone());
                if fallback.activate(primary, manager, id, flags).is_ok() {
                    return Ok(());
                }
            }
            self.Deactivate()?;
            return Err(error);
        }
        Ok(())
    }
}
impl ITfKeyEventSink_Impl for Service_Impl {
    fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
        unsafe { self.current().keys.OnSetFocus(foreground.as_bool()) }
    }
    fn OnTestKeyDown(&self, ctx: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        let message = KeyMessage::new(ctx.as_ref(), w, l);
        if self.tested.replace(Some(message)) != Some(message) {
            self.try_switch();
        }
        unsafe { self.current().keys.OnTestKeyDown(ctx.as_ref(), w, l) }
    }
    fn OnKeyDown(&self, ctx: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        if self.tested.take() != Some(KeyMessage::new(ctx.as_ref(), w, l)) {
            self.try_switch();
        }
        unsafe { self.current().keys.OnKeyDown(ctx.as_ref(), w, l) }
    }
    fn OnTestKeyUp(&self, ctx: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        unsafe { self.current().keys.OnTestKeyUp(ctx.as_ref(), w, l) }
    }
    fn OnKeyUp(&self, ctx: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        unsafe { self.current().keys.OnKeyUp(ctx.as_ref(), w, l) }
    }
    fn OnPreservedKey(&self, ctx: Ref<'_, ITfContext>, guid: *const GUID) -> Result<BOOL> {
        unsafe { self.current().keys.OnPreservedKey(ctx.as_ref(), guid) }
    }
}
impl ITfDisplayAttributeProvider_Impl for Service_Impl {
    fn EnumDisplayAttributeInfo(&self) -> Result<IEnumTfDisplayAttributeInfo> {
        unsafe {
            self.current()
                .service
                .cast::<ITfDisplayAttributeProvider>()?
                .EnumDisplayAttributeInfo()
        }
    }
    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> Result<ITfDisplayAttributeInfo> {
        unsafe {
            self.current()
                .service
                .cast::<ITfDisplayAttributeProvider>()?
                .GetDisplayAttributeInfo(guid)
        }
    }
}
impl ITfFunctionProvider_Impl for Service_Impl {
    fn GetDescription(&self) -> Result<BSTR> {
        unsafe {
            self.current()
                .service
                .cast::<ITfFunctionProvider>()?
                .GetDescription()
        }
    }
    fn GetType(&self) -> Result<GUID> {
        Ok(tip_manager::guids::CLSID_TEXT_SERVICE)
    }
    fn GetFunction(&self, guid: *const GUID, iid: *const GUID) -> Result<IUnknown> {
        unsafe {
            self.current()
                .service
                .cast::<ITfFunctionProvider>()?
                .GetFunction(guid, iid)
        }
    }
}
impl ITfFunction_Impl for Service_Impl {
    fn GetDisplayName(&self) -> Result<BSTR> {
        unsafe {
            self.current()
                .service
                .cast::<ITfFunction>()?
                .GetDisplayName()
        }
    }
}
impl ITfFnGetPreferredTouchKeyboardLayout_Impl for Service_Impl {
    fn GetLayout(&self, kind: *mut TKBLayoutType, layout: *const u16) -> Result<()> {
        unsafe {
            self.current()
                .service
                .cast::<ITfFnGetPreferredTouchKeyboardLayout>()?
                .GetLayout(kind, layout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, HWND};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

    // An isolated apartment does not own a registered OS TIP client id.
    // Exercise TSF's ITfSource subscription path without touching live profiles.
    #[implement(ITfThreadMgr, ITfSource)]
    struct Host {
        key_sink: RefCell<Option<ITfKeyEventSink>>,
    }

    impl ITfSource_Impl for Host_Impl {
        fn AdviseSink(&self, iid: *const GUID, object: Ref<'_, IUnknown>) -> Result<u32> {
            if unsafe { iid.as_ref() } != Some(&ITfKeyEventSink::IID) {
                return Err(E_NOTIMPL.into());
            }
            if self.key_sink.borrow().is_some() {
                return Err(E_INVALIDARG.into());
            }
            self.key_sink
                .replace(Some(object.as_ref().ok_or(E_POINTER)?.cast()?));
            Ok(1)
        }
        fn UnadviseSink(&self, cookie: u32) -> Result<()> {
            if cookie != 1 || self.key_sink.take().is_none() {
                return Err(E_INVALIDARG.into());
            }
            Ok(())
        }
    }
    impl ITfThreadMgr_Impl for Host_Impl {
        fn Activate(&self) -> Result<u32> {
            Ok(1)
        }
        fn Deactivate(&self) -> Result<()> {
            Ok(())
        }
        fn CreateDocumentMgr(&self) -> Result<ITfDocumentMgr> {
            Err(E_NOTIMPL.into())
        }
        fn EnumDocumentMgrs(&self) -> Result<IEnumTfDocumentMgrs> {
            Err(E_NOTIMPL.into())
        }
        fn GetFocus(&self) -> Result<ITfDocumentMgr> {
            Err(E_NOTIMPL.into())
        }
        fn SetFocus(&self, _: Ref<'_, ITfDocumentMgr>) -> Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn AssociateFocus(&self, _: HWND, _: Ref<'_, ITfDocumentMgr>) -> Result<ITfDocumentMgr> {
            Err(E_NOTIMPL.into())
        }
        fn IsThreadFocus(&self) -> Result<BOOL> {
            Ok(BOOL(0))
        }
        fn GetFunctionProvider(&self, _: *const GUID) -> Result<ITfFunctionProvider> {
            Err(E_NOTIMPL.into())
        }
        fn EnumFunctionProviders(&self) -> Result<IEnumTfFunctionProviders> {
            Err(E_NOTIMPL.into())
        }
        fn GetGlobalCompartment(&self) -> Result<ITfCompartmentMgr> {
            Err(E_NOTIMPL.into())
        }
    }

    #[test]
    #[ignore = "requires two isolated directories with built Windows engines and disposable portable configs"]
    fn active_entry_switches_real_com_services_in_one_apartment() {
        let fixture = PathBuf::from(std::env::var_os("MYWUBI_ENTRY_TEST_ROOT").unwrap());
        let old = fixture.join("old");
        let new = fixture.join("new");
        assert!(old.join("config.toml").is_file() && new.join("config.toml").is_file());
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            {
                let host = ComObject::new(Host {
                    key_sink: RefCell::new(None),
                });
                let manager: ITfThreadMgr = host.to_interface();
                let id = manager.Activate().unwrap();
                let factory = ComObject::new(Factory(old.clone()));
                let class: IClassFactory = factory.to_interface();
                let processor: ITfTextInputProcessorEx = class.CreateInstance(None).unwrap();
                processor.ActivateEx(&manager, id, 0).unwrap();
                let entry = processor.cast_object_ref::<Service>().unwrap();
                let initial_sink = host.key_sink.borrow().as_ref().unwrap().clone();
                assert_eq!(initial_sink, processor.cast::<ITfKeyEventSink>().unwrap());
                assert_eq!(entry.current().directory, old);
                entry.try_switch_with(|| Some(fixture.join("missing")));
                assert_eq!(entry.current().directory, old);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while entry.current().directory != new {
                    assert!(
                        std::time::Instant::now() < until,
                        "replacement did not become ready"
                    );
                    assert_eq!(host.key_sink.borrow().as_ref(), Some(&initial_sink));
                    entry.try_switch_with(|| Some(new.clone()));
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert_eq!(host.key_sink.borrow().as_ref(), Some(&initial_sink));
                let attributes: ITfDisplayAttributeProvider = processor.cast().unwrap();
                attributes.EnumDisplayAttributeInfo().unwrap();
                processor.Deactivate().unwrap();
                assert!(host.key_sink.borrow().is_none());
                manager.Deactivate().unwrap();
            }
            CoUninitialize();
        }
    }
}
