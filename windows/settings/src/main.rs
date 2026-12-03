//! # settings
//!
//! MyWubi 配置程序入口。

#![cfg_attr(windows, windows_subsystem = "windows")]

use settings::{app::SettingsApp, config_path, log as log_mod, state::AppState};

/// The signed update bundle already leases this executable and the matching
/// architecture-specific engine together. Resolve the entry only in that bundle.
#[cfg(windows)]
fn run_input_engine() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{s, PCWSTR};
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    let path = std::env::current_exe()?.with_file_name("im_engine.dll");
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // The library must stay mapped until process exit, including its watcher threads.
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(wide.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?
    };
    let entry = unsafe { GetProcAddress(module, s!("MyWubiServeInputV1")) }
        .ok_or("此版本缺少输入引擎服务")?;
    let serve: unsafe extern "system" fn() -> i32 = unsafe { std::mem::transmute(entry) };
    if unsafe { serve() } != 0 {
        return Err("输入引擎服务未启动".into());
    }
    Ok(())
}

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--compose-word")) {
        use std::io::Read;
        if let Some(path) = std::env::args_os().nth(2) {
            let mut word = String::new();
            if std::io::stdin().read_to_string(&mut word).is_ok() {
                if let Err(error) = settings::quick_word::run(std::path::Path::new(&path), word) {
                    let _ = log_mod::init();
                    log::error!("快速造词窗口启动失败：{error}");
                }
            }
        }
        return;
    }
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--start-input-engine")])
    {
        let result = std::env::current_exe().and_then(|exe| {
            let helper = tip_manager::engine_startup::selected_helper(
                exe.parent().ok_or(std::io::ErrorKind::NotFound)?,
            )?;
            std::process::Command::new(helper)
                .arg("--input-engine")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
        });
        if result.is_err() {
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--input-engine")])
    {
        if run_input_engine().is_err() {
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    if let Some(flag) = std::env::args_os().nth(1) {
        if (flag == "--new-word" || flag == "--show-settings")
            && settings::tray_activation::activate(flag == "--new-word")
        {
            return;
        }
    }
    if let Some(code) = settings::automation::run_cli(settings::automation::Application::Settings) {
        std::process::exit(code);
    }
    let personal_args: Vec<_> = std::env::args_os().skip(1).collect();
    if personal_args.len() == 2 && personal_args[0] == "--personal-worker" {
        settings::personal_panel::run_background(std::path::Path::new(&personal_args[1]));
        return;
    }
    if personal_args.iter().any(|arg| arg == "--component-catalog") {
        use std::io::Write;
        if let Ok(catalog) = runtime_components::catalog() {
            if let Ok(bytes) = serde_json::to_vec(&catalog) {
                let _ = std::io::stdout().write_all(&bytes);
            }
        }
        return;
    }
    // VelopackApp 必须最先运行：处理安装/更新/卸载钩子参数时可能直接退出进程。
    // 正常启动时本调用直接返回，继续执行后续逻辑。
    let isolated = personal_args.iter().any(|arg| arg == "--config");
    if !isolated {
        settings::vpk::init_velopack();
    }

    log_mod::init();

    let args = personal_args;
    let skin = match args.as_slice() {
        [flag, path] if flag == "--import-skin" => Some(std::path::Path::new(path)),
        [path] => Some(std::path::Path::new(path)).filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mywubi-skin"))
        }),
        _ => None,
    };
    if let Some(path) = skin {
        settings::skin_file::open(path);
        return;
    }
    if args.len() == 2 && args[0] == "--prepare-model" {
        if let Err(error) = settings::model_catalog::run_saved_model(std::path::Path::new(&args[1]))
        {
            log::warn!("模型准备失败：{error}");
        }
        return;
    }

    let tip_access_error = if isolated {
        None
    } else {
        settings::vpk::prepare_tip_access().err()
    };
    if let Some(error) = &tip_access_error {
        log::warn!("{error}");
    }

    #[cfg(windows)]
    {
        // COM 初始化（tip_manager 的 ITfInputProcessorProfileMgr 调用需要）。
        // 不再强制管理员权限——非管理员也能查看/修改配置；仅「输入法管理」
        // 面板的 TIP 注册/卸载操作需要管理员，由该面板按需触发提升重启。
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
    }

    let capture = match settings::ui_capture::directory(&args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let explicit = args
        .windows(2)
        .find(|a| a[0] == "--config")
        .map(|a| std::path::PathBuf::from(&a[1]));
    let resolved = explicit
        .map(|p| Ok((p, false, None)))
        .unwrap_or_else(config_path::resolve_config_path);
    let (config_path, portable, fallback_msg) = match resolved {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[ERR] 无法定位配置文件路径: {e}");
            std::process::exit(1);
        }
    };
    log::info!("配置文件路径: {}", config_path.display());

    let mut state = if isolated {
        AppState::load_isolated(config_path)
    } else {
        AppState::load(config_path, portable)
    };
    if args.iter().any(|arg| arg == "--new-word") {
        state.active_panel = settings::state::Panel::Dictionary;
        settings::panels::dictionary::open_user_dictionary(&mut state);
    }
    if !isolated {
        if let Some(asset) = settings::vpk::pending_update() {
            state.update_state = settings::vpk::downloaded_state(asset);
            state.status_msg = match &state.update_state {
                settings::vpk::UpdateState::Activated(_) => None,
                settings::vpk::UpdateState::SetupRequired(setup) => Some(format!(
                    "更新到 {} 需要 Windows 安装包，请打开「关于与更新」。",
                    setup.version
                )),
                settings::vpk::UpdateState::Ready { asset } => Some(format!(
                    "{} 已下载，可在「关于与更新」中继续安装。",
                    asset.Version
                )),
                _ => Some("请在「关于与更新」中查看更新状态。".into()),
            };
        }
        if let Some(expected) = args.windows(2).find(|a| a[0] == "--updated-to") {
            let expected = expected[1].to_string_lossy();
            let current = env!("CARGO_PKG_VERSION");
            if expected == current {
                state.status_msg = Some(format!("已更新到 {current}。"));
            } else {
                state.update_state = settings::vpk::UpdateState::Error(format!(
                    r"设置程序仍为 {current}，目标版本是 {expected}。请在「关于与更新」中查看状态。更新日志位于 %LOCALAPPDATA%\velopack\velopack_MyWubi.log。"
                ));
            }
        }
    }
    if let Some(page) = args.windows(2).find(|a| a[0] == "--page") {
        match settings::automation::panel(&page[1].to_string_lossy()) {
            Ok(panel) => state.active_panel = panel,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
    }
    if let Some(msg) = fallback_msg {
        state.status_msg = Some(msg);
    }
    if let Some(error) = tip_access_error {
        state.status_msg = Some(format!("[!] {error}"));
    }
    if !isolated && !portable && settings::elevation::is_admin() && state.status_msg.is_none() {
        state.status_msg = Some(format!(
            "正在编辑当前管理员账户的配置文件：{}",
            state.config_path.display()
        ));
    }

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("MyWubi 设置")
        .with_inner_size([1080.0, 780.0])
        .with_min_inner_size([820.0, 620.0]);
    match eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../assets/branding/mywubi-256.png"
    )) {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(error) => log::warn!("无法加载应用图标: {error}"),
    }
    let opts = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            supported_backends: wgpu::Backends::DX12,
            ..Default::default()
        },
        ..Default::default()
    };

    if let Err(e) = eframe::run_native(
        "MyWubi 设置",
        opts,
        Box::new(move |cc| {
            #[cfg(windows)]
            if !isolated && capture.is_none() {
                settings::tray_activation::register(cc);
            }
            let app = SettingsApp::new(cc, state);
            if let Some(directory) = capture {
                Box::new(settings::ui_capture::CaptureApp::new(app, directory))
            } else {
                Box::new(app)
            }
        }),
    ) {
        eprintln!("[ERR] 启动失败: {e}");
        std::process::exit(2);
    }
    if !isolated {
        settings::vpk::finish_shell_update();
    }
}
