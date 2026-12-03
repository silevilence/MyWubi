//! TSF 文本服务的 `IClassFactory` 实现。
//!
//! 当系统通过 `regsvr32` 把本 DLL 当作进程内 COM 服务器加载并调用
//! `CoCreateInstance(CLSID_TEXT_SERVICE, ...)` 时，会先调用本 DLL 导出的
//! `DllGetClassObject`，由其中返回本工厂；随后系统调用
//! `IClassFactory::CreateInstance` 申请 `ITfTextInputProcessor` 实例。
//!

use std::sync::Arc;

use arc_swap::ArcSwap;
use windows::core::{implement, ComObject, Interface, Ref, Result, GUID, HRESULT};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};

use crate::candidate_data::CandidateData;
use crate::text_service::TextService;

/// 全局 COM 工厂。本类型实现 `IClassFactory`，由 `DllGetClassObject` 单例返回。
#[implement(IClassFactory)]
pub struct TextServiceFactory;

impl IClassFactory_Impl for TextServiceFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Ref<'_, windows::core::IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut core::ffi::c_void,
    ) -> Result<()> {
        // TSF TIP 不支持聚合：拒绝非空 punkOuter。
        if punkouter.as_ref().is_some() {
            return Err(HRESULT(CLASS_E_NOAGGREGATION.0).into());
        }

        // Directly registered portable DLLs have no tip_entry module lease. COM
        // can release its final module reference while our loader or GDI thread
        // is still returning. Keep the same process-lifetime lease as tip_entry.
        static RESIDENT: std::sync::OnceLock<Result<()>> = std::sync::OnceLock::new();
        RESIDENT
            .get_or_init(|| {
                use windows::core::PCWSTR;
                use windows::Win32::Foundation::HMODULE;
                use windows::Win32::System::LibraryLoader::{
                    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                    GET_MODULE_HANDLE_EX_FLAG_PIN,
                };
                let mut module = HMODULE::default();
                unsafe {
                    GetModuleHandleExW(
                        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN,
                        PCWSTR(crate::DllGetClassObject as *const () as *const u16),
                        &mut module,
                    )
                }
            })
            .clone()?;
        let helper = crate::dll_directory()
            .map(|dir| std::path::PathBuf::from(dir).join("settings.exe"))
            .ok_or_else(|| windows::core::Error::from(CLASS_E_CLASSNOTAVAILABLE))?;
        let candidates = Arc::new(ArcSwap::from_pointee(CandidateData::default()));
        let input = crate::shared_input::client::Adapter::shared(candidates.clone(), helper);
        let obj = ComObject::new(TextService::with_adapter(input, candidates));
        // 调用 `Interface::cast` 对请求的 riid 进行 QueryInterface；
        // 这种“按 IID 动态查询”契合 DllGetClassObject 流程。
        let iid = unsafe { &*riid };
        let unk_for_qi: windows::core::IUnknown = obj.to_interface();
        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { Interface::query(&unk_for_qi, iid, &mut raw) };
        if hr.is_ok() && !raw.is_null() {
            // QueryInterface 已 AddRef；调用方负责 Release。
            unsafe {
                *ppvobject = raw;
            }
            Ok(())
        } else {
            log::error!("[TSF] CreateInstance: QueryInterface({iid:?}) failed hr={hr:?}");
            unsafe {
                *ppvobject = std::ptr::null_mut();
            }

            Err(HRESULT(-1).into())
        }
    }

    fn LockServer(&self, flock: windows::core::BOOL) -> Result<()> {
        // TSF 进程内服务器由系统按引用计数自动管理；
        // 此处仅为兼容性占位，不做实际磁盘锁定。
        let _ = flock;
        Ok(())
    }
}
