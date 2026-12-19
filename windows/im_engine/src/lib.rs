//! # im_engine
//!
//! Windows TSF 输入法本体 DLL。本模块对应 ROADMAP“TSF 接口对接与 COM 注册”
//! 子任务，导出标准 COM 服务器入口：
//!
//! * `DllMain` —— 初始化日志、记录模块 handle；
//! * `DllGetClassObject(rclsid, riid, ppv)` —— 系统请求工厂；
//! * `DllCanUnloadNow()` —— 系统查询是否可卸载；
//! * `DllRegisterServer()` / `DllUnregisterServer()` —— 与 `regsvr32` 配合。
//!
//! 所有的 COM 接口实现细节见 [`text_service`] 模块。

#![cfg_attr(not(windows), allow(unused))]

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use std::sync::{Arc, Once, OnceLock};

use arc_swap::ArcSwap;
use core_engine::{Config, Dictionary};

use windows::core::Interface;
use windows::core::{ComObject, GUID, HRESULT};
use windows::Win32::Foundation::CLASS_E_CLASSNOTAVAILABLE;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

mod candidate_accessibility;
pub mod candidate_data;
mod candidate_dispatch;
mod candidate_layout;
mod candidate_renderer;
pub mod candidate_window;
mod config_path;
pub mod factory;
pub mod file_log;
pub mod guids;
mod input_session;
pub mod key_filter;
#[cfg(test)]
#[path = "../tests/support/legacy_input_session.rs"]
mod legacy_baseline;
mod lifecycle;
mod model_client;
mod prediction_context;
pub mod reload;
pub mod screen_geometry;
mod shared_input;
mod shortcut_clock;
/// Headless input engine entry for the matching version of settings.exe.
#[no_mangle]
pub extern "system" fn MyWubiServeInputV1() -> i32 {
    file_log::init();
    match catch_unwind(AssertUnwindSafe(shared_input::server::serve)) {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => {
            log::debug!("[input service] {error}");
            1
        }
        Err(_) => 1,
    }
}
mod skin_runtime;
pub mod text_service;

static ENGINE: OnceLock<Arc<ArcSwap<RuntimeSnapshot>>> = OnceLock::new();
pub(crate) use core_engine::runtime::RuntimeSnapshot;
#[cfg(test)]
use core_engine::{runtime::load_dictionary, UserDictionary};

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputHost {
    DesktopService,
    Restricted,
    Standalone,
}

fn load_with_system(
    policy: core_engine::runtime::LoadPolicy,
    host: InputHost,
) -> Result<(RuntimeSnapshot, Arc<Dictionary>), String> {
    let exe_dir = dll_directory()
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位 DLL 目录".to_string())?;
    let app = tip_manager::runtime_package::application_directory(&exe_dir);
    let path = if host == InputHost::Restricted {
        // The desktop owns provisioning. A package token must never try to
        // create a second configuration when the real one is not yet readable.
        config_path::frontend_path(&app)?
    } else if policy == core_engine::runtime::LoadPolicy::StartupMain {
        config_path::resolve_main(&app)?
    } else {
        config_path::resolve(&app)?
    };
    let config =
        Config::load(&path).map_err(|e| format!("加载配置失败 ({}): {e}", path.display()))?;
    build_input(path, config, policy, host)
}

fn build_input(
    path: PathBuf,
    mut config: Config,
    policy: core_engine::runtime::LoadPolicy,
    host: InputHost,
) -> Result<(RuntimeSnapshot, Arc<Dictionary>), String> {
    // SearchHost reads its own tables. During an atomic replacement the new
    // user file can be private until the desktop watcher restores read access.
    if host == InputHost::Restricted && config.dictionary.enable_user_dict {
        let user =
            core_engine::config_path::resolve_resource_path(&path, &config.dictionary.user_table);
        if std::fs::File::open(&user)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
        {
            log::warn!("搜索宿主暂时无法读取用户词库，继续使用系统码表");
            config.dictionary.enable_user_dict = false;
        }
    }
    let (snapshot, system) = core_engine::runtime::RuntimeBuilder::build_with_system(
        path,
        config,
        core_engine::BehaviorProfile::LegacyV1,
        policy,
    )
    .map_err(|err| err.message)?;
    if host == InputHost::DesktopService {
        config_path::prepare_search_access(&snapshot);
    }
    if policy != core_engine::runtime::LoadPolicy::StartupMain {
        if let Err(error) = snapshot.refresh_ranked_prefixes() {
            if host != InputHost::Restricted {
                return Err(error);
            }
            log::warn!("搜索宿主无法读取词频，保留基础输入: {error}");
        }
    }
    Ok((snapshot, system))
}

fn fallback_runtime_snapshot(err: String) -> RuntimeSnapshot {
    log::error!("{err}");
    let exe_dir = dll_directory().map(PathBuf::from);
    let resolved_path = exe_dir
        .as_ref()
        .and_then(|exe_dir| {
            config_path::frontend_path(&tip_manager::runtime_package::application_directory(
                exe_dir,
            ))
            .ok()
        })
        .unwrap_or_else(|| PathBuf::from("config.toml"));

    let config = Config::load(&resolved_path).unwrap_or_default();
    core_engine::runtime::RuntimeBuilder::legacy_fallback(resolved_path, config)
}

/// 初始化引擎：加载配置与码表，构建状态机。返回 0 表示成功。
///
/// 此函数对应 JNI/TSF 桥接层的 `init` 入口（保留给后台进程或 Velopack
/// 安装 Hook 主动初始化时调用）。
#[no_mangle]
pub extern "C" fn im_engine_init() -> i32 {
    // 惰性初始化文件日志
    file_log::init();

    // 惰性设置 panic hook（首次调用时），避免在 DllMain loader lock 下分配内存
    static PANIC_HOOK_SET: Once = Once::new();
    PANIC_HOOK_SET.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "unknown panic".to_string()
            };
            let loc = info
                .location()
                .map(|l| format!("{}:{}", l.file(), l.line()))
                .unwrap_or_default();
            log::error!("[PANIC] {msg} at {loc}");
        }));
    });

    ENGINE.get_or_init(|| {
        let snapshot = load_with_system(
            core_engine::runtime::LoadPolicy::Startup,
            InputHost::Standalone,
        )
        .map(|(snapshot, _)| snapshot)
        .unwrap_or_else(fallback_runtime_snapshot);
        skin_runtime::start(snapshot.config_path.clone(), &snapshot.config);
        let runtime = Arc::new(ArcSwap::from_pointee(snapshot));
        reload::spawn(runtime.clone(), InputHost::Standalone);
        runtime
    });
    0
}

/// 处理一个按键的占位实现（保留 C-ABI），返回上屏文本长度（0 表示无上屏）。
#[no_mangle]
pub extern "C" fn im_engine_on_key(_code: i32) -> i32 {
    if ENGINE.get().is_none() {
        return -1;
    }
    0
}

/// 释放引擎资源（由 OS 回收，OnceLock 不可显式 take）。
#[no_mangle]
pub extern "C" fn im_engine_destroy() {}

/// Query one service on its owning TSF apartment, before dispatching a key.
/// A false result leaves the entire current input transaction with this engine.
///
/// # Safety
/// `service` must be null or a live COM interface created by this engine.
#[no_mangle]
pub unsafe extern "system" fn MyWubiCanSwitchEngineV1(service: *mut core::ffi::c_void) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        windows::core::IUnknown::from_raw_borrowed(&service)
            .and_then(|unknown| unknown.cast_object_ref::<text_service::TextService>().ok())
            .is_some_and(|service| service.ready_for_upgrade()) as i32
    }))
    .unwrap_or(0)
}

/// Route key callbacks through the stable entry while other TSF callbacks and
/// registrations stay with their owning generation.
///
/// # Safety
/// The service must be a live COM interface on this apartment and
/// must have been created by this engine.
#[no_mangle]
pub unsafe extern "system" fn MyWubiSetKeyRoutingV1(
    service: *mut core::ffi::c_void,
    keystroke_manager: i32,
) -> HRESULT {
    use windows::core::IUnknown;
    let set = || -> windows::core::Result<()> {
        let object =
            IUnknown::from_raw_borrowed(&service).ok_or(windows::Win32::Foundation::E_POINTER)?;
        object
            .cast_object_ref::<text_service::TextService>()?
            .set_entry_keys(keystroke_manager != 0);
        Ok(())
    };
    catch_unwind(AssertUnwindSafe(set))
        .map(HRESULT::from)
        .unwrap_or(windows::Win32::Foundation::E_FAIL)
}

// ── COM 服务器导出 ────────────────────────────────────────────────

#[no_mangle]
pub extern "system" fn DllMain(
    h_instance: HMODULE,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> bool {
    if reason == DLL_PROCESS_ATTACH {
        set_module_handle(h_instance.0 as usize);
        // panic hook 移到 im_engine_init 中惰性设置，避免在 loader lock 下分配内存
    }
    true
}

/// 系统在 `CoGetClassObject` 时调用本函数请求 COM 类对象（即 ClassFactory）。
#[no_mangle]
pub extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut core::ffi::c_void,
) -> HRESULT {
    // 惰性初始化文件日志（安全：不在 loader lock 下）
    file_log::init();

    let result = catch_unwind(AssertUnwindSafe(|| {
        dll_get_class_object_impl(rclsid, riid, ppv)
    }));
    match result {
        Ok(hr) => hr,
        Err(e) => {
            log::error!("[TSF] DllGetClassObject panic: {:?}", e);
            CLASS_E_CLASSNOTAVAILABLE
        }
    }
}

fn dll_get_class_object_impl(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut core::ffi::c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    unsafe {
        *ppv = std::ptr::null_mut();
    }

    let clsid = unsafe { &*rclsid };
    if *clsid != guids::CLSID_TEXT_SERVICE {
        log::warn!("[TSF] DllGetClassObject: 未知 CLSID {clsid:?}");
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    // 每次调用创建一个新的 ClassFactory（工厂状态无副作用），调用方持有时
    // 活可，释放后 ComObject 被自动回收。工厂中创建的 TextService 通过同一
    // ComObject 管理。
    let factory_obj = ComObject::new(factory::TextServiceFactory);
    let unk: windows::core::IUnknown = factory_obj.to_interface();
    let iid = unsafe { &*riid };
    let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
    let hr = unsafe { Interface::query(&unk, iid, &mut raw) };
    if hr.is_ok() && !raw.is_null() {
        unsafe {
            *ppv = raw;
        }
        HRESULT(0)
    } else {
        log::error!("[TSF] DllGetClassObject: QueryInterface({iid:?}) => {hr:?}");
        CLASS_E_CLASSNOTAVAILABLE
    }
}

/// 是否允许从进程卸载 DLL。若 `FACTORY` 与活动文本服务已无引用，则可卸载。
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    // 始终返回 S_FALSE：本 TIP 通常常驻 ctfmon，且工厂自身生命周期由 OnceLock
    // 持有，不能释放。
    // TODO(silev): 使用 windows::Win32::Foundation::S_FALSE 常量替代魔法数字
    HRESULT(1)
}

/// `regsvr32 im_engine.dll` 调用，写入 CLSID / TIP 注册表节点。
#[no_mangle]
pub extern "system" fn DllRegisterServer() -> HRESULT {
    let dll_path = match get_this_dll_path() {
        Ok(p) => p,
        Err(_) => return windows::core::HRESULT(-1),
    };
    // A standalone DLL registers its own architecture. Packaged builds carry both.
    let sibling = std::path::Path::new(&dll_path).with_file_name(::tip_manager::X86_DLL);
    let result = if cfg!(target_arch = "x86_64") && sibling.is_file() {
        ::tip_manager::install_bundle(&dll_path)
    } else {
        ::tip_manager::install(&dll_path)
    };
    match result {
        Ok(()) => windows::core::HRESULT(0),
        Err(e) => {
            log::error!("DllRegisterServer 失败: {e}");
            windows::core::HRESULT(-1)
        }
    }
}

/// `regsvr32 /u im_engine.dll` 调用，从注册表移除 CLSID / TIP 节点。
#[no_mangle]
pub extern "system" fn DllUnregisterServer() -> HRESULT {
    let Ok(dll_path) = get_this_dll_path() else {
        return windows::core::HRESULT(-1);
    };
    match ::tip_manager::uninstall_bundle(std::path::Path::new(&dll_path)) {
        Ok(()) => windows::core::HRESULT(0),
        Err(e) => {
            log::error!("DllUnregisterServer 失败: {e}");
            windows::core::HRESULT(-1)
        }
    }
}

// ── 模块句柄管理 ────────────────────────────────────────────────

/// 我们的 DLL module handle（在 DllMain 中存储），供候选窗口创建等需要 HINSTANCE 的 API 使用。
static MODULE_HANDLE: parking_lot::Mutex<usize> = parking_lot::Mutex::new(0);

/// 由 DllMain 调用，缓存 `hInstance`。
fn set_module_handle(handle: usize) {
    *MODULE_HANDLE.lock() = handle;
}

/// 获取缓存的 DLL module handle。
pub(crate) fn module_handle() -> usize {
    *MODULE_HANDLE.lock()
}

/// Directory containing this engine's verified executable helpers.
pub(crate) fn dll_directory() -> Option<String> {
    let dll_path = get_this_dll_path().ok()?;
    let parent = std::path::Path::new(&dll_path).parent()?;
    Some(parent.to_str()?.to_owned())
}

/// 获取当前 DLL 文件绝对路径。
fn get_this_dll_path() -> Result<String, windows::core::Error> {
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut buf = vec![0u16; 260];
    let handle = module_handle();
    let hmod = if handle != 0 {
        Some(HMODULE(handle as *mut _))
    } else {
        None
    };
    let len = unsafe { GetModuleFileNameW(hmod, &mut buf) as usize };
    if len == 0 {
        return Err(windows::core::Error::from_thread());
    }
    Ok(String::from_utf16_lossy(&buf[..len]))
}

#[cfg(test)]
mod runtime_tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use core_engine::Entry;

    use super::*;

    #[test]
    fn search_keeps_system_words_when_user_dictionary_access_is_denied() {
        use core_engine::runtime::LoadPolicy;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut config = Config::default();
        config.dictionary.system_table = "main.dict".into();
        config.dictionary.enable_user_dict = true;
        config.dictionary.user_table = "user.dict".into();
        std::fs::write(dir.path().join("main.dict"), "ab\t系统词\t1\n").unwrap();
        // On Windows opening a directory as a data file yields ERROR_ACCESS_DENIED.
        let user = dir.path().join("user.dict");
        std::fs::create_dir(&user).unwrap();
        assert_eq!(
            std::fs::File::open(&user).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert!(build_input(
            path.clone(),
            config.clone(),
            LoadPolicy::StartupMain,
            InputHost::DesktopService
        )
        .is_err());
        for policy in [LoadPolicy::StartupMain, LoadPolicy::Startup] {
            let (snapshot, _) =
                build_input(path.clone(), config.clone(), policy, InputHost::Restricted).unwrap();
            assert_eq!(snapshot.dict.exact("ab")[0].word, "系统词");
            assert!(!snapshot.config.dictionary.enable_user_dict);
            assert_eq!(snapshot.user_table_path, user);
        }
    }

    #[test]
    fn user_dictionary_is_merged_without_duplicate_candidates() {
        let root = std::env::temp_dir().join(format!(
            "mywubi-runtime-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let system_path = root.join("system.dict");
        let user_path = root.join("user.dict");
        std::fs::write(
            &system_path,
            "---\nwildcard_key: z\ncharset: abcdefghijklmnopqrstuvwxyz\n---\nabcd\t系统词\t1\nabcd\t覆盖词\t1\n",
        )
        .unwrap();
        let mut user = UserDictionary::load(&user_path).unwrap();
        user.add(Entry {
            code: "abcd".into(),
            word: "覆盖词".into(),
            weight: 100,
        })
        .unwrap();
        let mut config = Config::default();
        config.dictionary.enable_user_dict = true;

        let dictionary = load_dictionary(&system_path, &user_path, &config).unwrap();

        assert_eq!(
            dictionary
                .exact("abcd")
                .iter()
                .map(|entry| entry.word.as_str())
                .collect::<Vec<_>>(),
            ["覆盖词", "系统词"]
        );
        assert_eq!(dictionary.table_config().wildcard_key, Some('z'));
        let _ = std::fs::remove_dir_all(root);
    }
}
