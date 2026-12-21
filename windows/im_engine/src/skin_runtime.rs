//! Dedicated appearance watcher. All package reads happen here, never on key dispatch.
use core_engine::{
    skin::{parameters::Parameters, runtime},
    Config,
};
use notify::Watcher;
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use windows::{
    core::w,
    Win32::{
        System::Registry::*,
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
};

pub struct Snapshot {
    pub parameters: Arc<Parameters>,
    pub legacy: bool,
    pub images: Arc<text_render::skin_images::Cache>,
}

fn load(
    path: &std::path::Path,
    config: &Config,
    dark: bool,
    contrast: bool,
) -> Result<Snapshot, core_engine::skin::Error> {
    let appearance = runtime::load(path, config, "windows", dark, contrast)?;
    let images = match &appearance.package {
        Some(package) => text_render::skin_images::decode(package, &appearance.images)?,
        None => Default::default(),
    };
    if let (Some(package), Some(selection)) = (&appearance.package, &config.skins.windows.selection)
    {
        log::info!(
            "[skin] loaded pid={} package={}@{} component={}",
            std::process::id(),
            package.metadata.id,
            package.metadata.version,
            selection.component
        );
    }
    Ok(Snapshot {
        parameters: appearance.parameters,
        legacy: appearance.legacy,
        images: Arc::new(images),
    })
}

static SKIN: arc_swap::ArcSwapOption<Snapshot> = arc_swap::ArcSwapOption::const_empty();
static CHANGE: parking_lot::Condvar = parking_lot::Condvar::new();
static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

pub fn current() -> Option<Arc<Snapshot>> {
    SKIN.load_full()
}

pub(crate) fn publish(snapshot: Snapshot) {
    let _guard = LOCK.lock();
    SKIN.store(Some(Arc::new(snapshot)));
    CHANGE.notify_all();
}

/// Hold no old pixels while sleeping or sending to another client.
pub(crate) fn wait_for_change(previous: &Weak<Snapshot>) -> Option<Arc<Snapshot>> {
    let mut guard = LOCK.lock();
    let changed = || current().filter(|next| Arc::as_ptr(next) != previous.as_ptr());
    if let Some(next) = changed() {
        return Some(next);
    }
    CHANGE.wait_for(&mut guard, Duration::from_secs(5));
    changed()
}

pub fn start(path: PathBuf, config: &Config) {
    if current().is_some() {
        return;
    }
    // Arm the watcher before decoding the first image. A save during startup
    // must be queued even when the main engine already read the configuration.
    let (tx, rx) = std::sync::mpsc::channel();
    let watcher = notify::recommended_watcher(move |event| {
        let _ = tx.send(event);
    })
    .and_then(|mut watcher| {
        if let Some(parent) = path.parent() {
            watcher.watch(parent, notify::RecursiveMode::Recursive)?;
        }
        Ok(watcher)
    });
    let config = Config::load(&path).unwrap_or_else(|_| config.clone());
    let (dark, contrast) = system_state();
    let initial = load(&path, &config, dark, contrast).or_else(|error| {
        log::error!("[skin] 初始皮肤加载失败，保留旧外观：{error}");
        let mut fallback = config.clone();
        fallback.skins.windows = Default::default();
        load(&path, &fallback, dark, contrast)
    });
    let initial = match initial {
        Ok(value) => value,
        Err(error) => {
            log::error!("[skin] {error}");
            return;
        }
    };
    publish(initial);
    let watcher = match watcher {
        Ok(watcher) => watcher,
        Err(error) => {
            log::error!("[skin] {error}");
            return;
        }
    };
    if let Err(error) = std::thread::Builder::new()
        .name("MyWubiSkinLoader".into())
        .spawn(move || {
            let _watcher = watcher;
            let mut last_system = (dark, contrast);
            loop {
                let event = rx.recv_timeout(Duration::from_secs(1));
                let next_system = system_state();
                let changed = match event {
                    Ok(Ok(event)) => {
                        !matches!(event.kind, notify::EventKind::Access(_))
                            && event
                                .paths
                                .iter()
                                .any(|p| p == &path || p.starts_with(runtime::store_path(&path)))
                    }
                    Ok(Err(error)) => {
                        log::warn!("[skin] 监听失败：{error}");
                        false
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => false,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                };
                if !changed && next_system == last_system {
                    continue;
                }
                last_system = next_system;
                match Config::load(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|config| {
                        load(&path, &config, next_system.0, next_system.1)
                            .map_err(|e| e.to_string())
                    }) {
                    Ok(next) => {
                        let code = next.parameters.color("code");
                        publish(next);
                        log::info!(
                            "[skin] 已发布完整外观快照 pid={} code={code:08X}",
                            std::process::id()
                        );
                    }
                    Err(error) => log::error!("[skin] 保留上次可用皮肤：{error}"),
                }
            }
        })
    {
        log::error!("[skin] 加载线程启动失败：{error}");
    }
}

fn light_theme(setting: windows::core::PCWSTR) -> bool {
    let mut light = 1u32;
    let mut size = 4u32;
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            setting,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut light as *mut u32).cast()),
            Some(&mut size),
        );
    }
    light != 0
}

fn high_contrast() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
}

pub(crate) fn taskbar_ink() -> [u8; 3] {
    if high_contrast() {
        use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_BTNTEXT};
        let [r, g, b, _] = unsafe { GetSysColor(COLOR_BTNTEXT) }.to_le_bytes();
        [b, g, r]
    } else if light_theme(w!("SystemUsesLightTheme")) {
        [32; 3]
    } else {
        [250; 3]
    }
}

fn system_state() -> (bool, bool) {
    (!light_theme(w!("AppsUseLightTheme")), high_contrast())
}
