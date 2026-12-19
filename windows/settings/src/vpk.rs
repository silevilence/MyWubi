//! Velopack 集成：生命周期钩子（TIP 自动注册/反注册）+ 按需更新检查。
//!
//! - `init_velopack()` 必须在 `main()` 最开始调用一次，处理安装/更新/卸载钩子参数。
//! - `UpdateWorker` 在后台线程执行更新检查/下载，通过 mpsc 通道回报进度。
//! - 便携版采用被动更新策略（重定向至发布页）；安装版调用 Velopack 静默增量更新。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
mod source;
use source::WindowsSource;
use velopack::sources::NoneSource;
use velopack::{UpdateCheck, UpdateManager, VelopackAsset};

#[derive(Debug, Clone)]
pub struct SelectedUpdate {
    pub tag: String,
    pub info: Box<velopack::UpdateInfo>,
}

impl SelectedUpdate {
    pub fn release_page(&self) -> String {
        format!("{RELEASES_PAGE_URL}/tag/{}", self.tag)
    }
}

/// 发布页 URL（便携版被动更新时打开）。
pub const RELEASES_PAGE_URL: &str = "https://github.com/silevilence/MyWubi/releases";

#[derive(Debug)]
pub struct SetupRequired {
    pub version: String,
    pub tag: Option<String>,
}

/// 后台更新检查线程向 UI 回报的事件。
#[derive(Debug)]
pub enum UpdateEvent {
    /// 当前已是最新版本。
    NoUpdate,
    /// 发现新版本（版本号、更新说明、是否便携模式）。
    Available {
        version: String,
        notes: String,
        portable: bool,
        selected: SelectedUpdate,
    },
    /// 下载进度（0–100）。
    DownloadProgress(i16),
    /// 下载完成，可应用并重启。
    DownloadDone {
        asset: VelopackAsset,
    },
    SetupRequired(SetupRequired),
    Activated(String),
    /// 当前并非 Velopack 安装（如开发期直接运行 target/ 下的 exe）。
    NotInstalled,
    /// 出错。
    Error(String),
}

/// 后台更新 worker 句柄（UI 侧持有 receiver 轮询）。
pub struct UpdateWorker {
    pub rx: Receiver<UpdateEvent>,
}

/// UI 侧的更新状态机。
#[derive(Debug)]
pub enum UpdateState {
    Idle,
    Checking,
    NoUpdate,
    NotInstalled,
    Available {
        version: String,
        notes: String,
        portable: bool,
        selected: SelectedUpdate,
    },
    Downloading {
        progress: i16,
    },
    Ready {
        asset: VelopackAsset,
    },
    Applying,
    SetupRequired(SetupRequired),
    Activated(String),
    Error(String),
}

/// 在 `main()` 最开始调用一次：运行 Velopack 启动逻辑。
///
/// Velopack 以特殊命令行参数触发本进程时，本函数处理其内部事务后可能直接退出。
/// 正常启动时本函数直接返回，继续执行后续 GUI 逻辑。
///
/// 安装/更新钩子准备 DLL 的读取权限并注册当前用户的皮肤打开方式。安装器在非提升上下文运行，
/// 而 TIP 注册需要管理员权限——若由安装器自动调用会触发提升冲突。TIP 注册
/// 改由用户安装完成后手动运行 settings.exe，在「输入法管理」面板完成。
pub fn init_velopack() {
    // Apply only from the update panel. A failed directory swap leaves the
    // downloaded package in place, including when Velopack restarts the old exe.
    let mut app = velopack::VelopackApp::build().set_auto_apply_on_startup(false);
    #[cfg(windows)]
    {
        app = app
            .on_after_install_fast_callback(|_| {
                prepare_tip_access_for_hook();
                if let Ok(shell) = std::env::current_exe() {
                    if let Err(error) = tip_manager::engine_startup::set_enabled(&shell, true) {
                        log::warn!("登录启动登记失败：{error}");
                    }
                }
            })
            .on_after_update_fast_callback(|_| prepare_tip_access_for_hook())
            .on_before_uninstall_fast_callback(|_| {
                crate::log::init();
                update_skin_association(false);
                if let Ok(shell) = std::env::current_exe() {
                    if let Err(error) = tip_manager::engine_startup::set_enabled(&shell, false) {
                        log::warn!("清除登录启动项失败：{error}");
                    }
                }
            });
    }
    app.run();
}

/// Reapply non-inheriting RX permissions after install/update or portable startup.
pub fn prepare_tip_access() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let directory = exe.parent().ok_or_else(|| "无法定位应用目录".to_string())?;
    tip_manager::app_container::prepare_tip(&directory.join("im_engine.dll"))?;
    let companion = directory.join(tip_manager::X86_DLL);
    if companion.exists() {
        tip_manager::app_container::prepare_tip(&companion)?;
    }
    Ok(())
}

#[cfg(windows)]
fn update_skin_association(enable: bool) {
    match UpdateManager::new(NoneSource {}, None, None) {
        Ok(manager) if !manager.get_is_portable() => {
            if let Err(error) = crate::skin_association::set_registered(false, enable) {
                log::error!("更新皮肤打开方式失败: {error}");
            }
        }
        Ok(_) => {}
        Err(error) => log::warn!("无法定位安装目录以更新皮肤打开方式: {error}"),
    }
}

#[cfg(windows)]
fn prepare_tip_access_for_hook() {
    crate::log::init();
    update_skin_association(true);
    if let Err(error) = prepare_tip_access() {
        log::error!("安装/更新后准备搜索输入权限失败: {error}");
    }
    if let Ok((path, _, _)) = crate::config_path::resolve_config_path() {
        match core_engine::Config::load(&path) {
            Ok(config) => {
                if let Err(error) = crate::app_container::prepare(&path, &config) {
                    log::warn!("安装/更新后准备搜索数据权限失败: {error}");
                }
            }
            Err(error) => log::warn!("安装/更新后读取搜索配置失败: {error}"),
        }
    }
}

/// 启动后台更新检查线程，返回 worker 句柄。
pub fn start_check() -> UpdateWorker {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let source = WindowsSource::default();
        let mgr = match UpdateManager::new(source.clone(), None, None) {
            Ok(m) => m,
            Err(e) => {
                log::info!("[vpk] UpdateManager 不可用（非 Velopack 安装）: {e}");
                let _ = tx.send(UpdateEvent::NotInstalled);
                return;
            }
        };

        let portable = mgr.get_is_portable();

        let check = match mgr.check_for_updates() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(UpdateEvent::Error(format!("检查更新失败: {e}")));
                return;
            }
        };

        match check {
            UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty => {
                let _ = tx.send(UpdateEvent::NoUpdate);
            }
            UpdateCheck::UpdateAvailable(info) => {
                let Some(tag) = source.tag.get().cloned() else {
                    let _ = tx.send(UpdateEvent::Error("缺少目标发布标签".into()));
                    return;
                };
                let asset = &info.TargetFullRelease;
                let version = asset.Version.clone();
                if !portable {
                    match tip_manager::runtime_package::machine_root()
                        .and_then(|root| publisher_path(&root).try_exists())
                    {
                        Ok(false) => {
                            let _ = tx.send(UpdateEvent::SetupRequired(SetupRequired {
                                version,
                                tag: Some(tag),
                            }));
                            return;
                        }
                        Err(error) => {
                            let _ = tx
                                .send(UpdateEvent::Error(format!("无法检查引擎更新组件：{error}")));
                            return;
                        }
                        Ok(true) => {}
                    }
                }
                let notes = asset.NotesMarkdown.clone();
                let _ = tx.send(UpdateEvent::Available {
                    version,
                    notes,
                    portable,
                    selected: SelectedUpdate { tag, info },
                });
            }
        }
    });
    UpdateWorker { rx }
}

/// 启动后台下载线程。`asset` 为检查阶段返回的目标资产。
pub fn start_download(selected: SelectedUpdate) -> UpdateWorker {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mgr = match UpdateManager::new(
            WindowsSource::default().package_source(&selected.tag),
            None,
            None,
        ) {
            Ok(m) => m,
            Err(e) => {
                let _ = tx.send(UpdateEvent::Error(format!("初始化更新管理器失败: {e}")));
                return;
            }
        };

        let (ptx, prx) = mpsc::channel::<i16>();
        // 转发进度到 UI
        let tx2 = tx.clone();
        let progress = thread::spawn(move || {
            while let Ok(p) = prx.recv() {
                let _ = tx2.send(UpdateEvent::DownloadProgress(p));
            }
        });

        let download = mgr.download_updates(&selected.info, Some(ptx));
        let _ = progress.join();
        if let Err(e) = download {
            let _ = tx.send(UpdateEvent::Error(format!("下载更新失败: {e}")));
            return;
        }
        let _ = tx.send(UpdateEvent::DownloadDone {
            asset: selected.info.TargetFullRelease,
        });
    });
    UpdateWorker { rx }
}

pub fn pending_update() -> Option<VelopackAsset> {
    let manager = UpdateManager::new(NoneSource {}, None, None).ok()?;
    if manager.get_is_portable() {
        return None;
    }
    manager.get_update_pending_restart()
}

fn installed_locator() -> Option<velopack::locator::VelopackLocator> {
    use velopack::locator::{auto_locate_app_manifest, LocationContext};
    auto_locate_app_manifest(LocationContext::FromCurrentExe)
        .ok()
        .filter(|l| !l.get_is_portable())
}

pub fn registration_dll() -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    if let Some(root) = exe
        .parent()
        .and_then(tip_manager::runtime_package::debug_root)
    {
        return Ok(root.join("entry").join(tip_manager::ENTRY_DLL));
    }
    if installed_locator().is_some() {
        return Ok(tip_manager::runtime_package::machine_root()?
            .join("entry")
            .join(tip_manager::ENTRY_DLL));
    }
    Ok(exe.with_file_name("im_engine.dll"))
}

pub fn engine_active(version: &str) -> bool {
    tip_manager::runtime_package::machine_root()
        .and_then(|r| tip_manager::runtime_package::active(&r))
        .is_ok_and(|v| v.to_string() == version)
}

fn publisher_path(root: &Path) -> PathBuf {
    root.join("entry").join("tip_publish.exe")
}

pub fn downloaded_state(asset: VelopackAsset) -> UpdateState {
    match tip_manager::runtime_package::machine_root() {
        Ok(root) => downloaded_state_at(asset, &root),
        Err(error) => UpdateState::Error(format!("无法定位引擎更新组件：{error}")),
    }
}

fn downloaded_state_at(asset: VelopackAsset, root: &Path) -> UpdateState {
    if tip_manager::runtime_package::active(root).is_ok_and(|v| v.to_string() == asset.Version) {
        UpdateState::Activated(asset.Version)
    } else {
        match publisher_path(root).try_exists() {
            Ok(true) => UpdateState::Ready { asset },
            Ok(false) => UpdateState::SetupRequired(SetupRequired {
                version: asset.Version,
                tag: None,
            }),
            Err(error) => UpdateState::Error(format!("无法检查引擎更新组件：{error}")),
        }
    }
}

pub fn start_apply(asset: VelopackAsset) -> UpdateWorker {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let apply = || -> Result<UpdateEvent, String> {
            let locator = installed_locator().ok_or("无法定位安装目录")?;
            let name = Path::new(&asset.FileName);
            if name.file_name() != Some(name.as_os_str()) {
                return Err("无效的更新包名称".into());
            }
            let root = tip_manager::runtime_package::machine_root().map_err(|e| e.to_string())?;
            apply_engine(&root, &locator.get_packages_dir().join(name), asset.Version)
        };
        let event = apply().unwrap_or_else(UpdateEvent::Error);
        let _ = tx.send(event);
    });
    UpdateWorker { rx }
}

fn apply_engine(root: &Path, package: &Path, version: String) -> Result<UpdateEvent, String> {
    use std::{io::ErrorKind, os::windows::process::CommandExt, process::Command};
    let output = Command::new(publisher_path(root))
        .creation_flags(0x08000000)
        .arg("--apply")
        .arg(package)
        .arg(&version)
        .output();
    match output {
        Ok(output) if output.status.success() => Ok(UpdateEvent::Activated(version)),
        Ok(output) => Err(format!(
            "未能启用更新。{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            Ok(UpdateEvent::SetupRequired(SetupRequired {
                version,
                tag: None,
            }))
        }
        Err(error) => Err(format!("无法启动签名校验：{error}")),
    }
}

/// Both editors may have unsaved work. Only the last closing editor requests
/// replacement, and only after the signed engine for this exact package is active.
pub fn finish_shell_update() {
    let Some(locator) = installed_locator() else {
        return;
    };
    let Some(asset) = pending_update() else {
        return;
    };
    if !engine_active(&asset.Version) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    for name in ["settings.exe", "skin_editor.exe"] {
        let peer = locator.get_current_bin_dir().join(name);
        if peer != exe && peer.exists() && std::fs::File::options().write(true).open(peer).is_err()
        {
            return;
        }
    }
    let result = UpdateManager::new(NoneSource {}, None, None).and_then(|manager| {
        manager.wait_exit_then_apply_updates(&asset, true, false, Vec::<String>::new())
    });
    if let Err(error) = result {
        log::warn!("设置程序更新将在下次退出时重试：{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_update_without_migrated_runtime_offers_installer() {
        let directory = tempfile::tempdir().unwrap();
        let asset = VelopackAsset {
            Version: "0.17.0".into(),
            ..Default::default()
        };
        let state = downloaded_state_at(asset, directory.path());
        assert!(
            matches!(state, UpdateState::SetupRequired(SetupRequired { version, tag: None }) if version == "0.17.0")
        );
    }

    #[test]
    fn migrated_runtime_offers_activation_until_target_is_active() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir(root.join("entry")).unwrap();
        std::fs::write(publisher_path(root), []).unwrap();
        let asset = VelopackAsset {
            Version: "0.17.0".into(),
            ..Default::default()
        };
        assert!(matches!(
            downloaded_state_at(asset.clone(), root),
            UpdateState::Ready { .. }
        ));
        std::fs::create_dir(root.join("versions")).unwrap();
        std::fs::write(root.join("versions/active-version"), "0.17.0").unwrap();
        assert!(
            matches!(downloaded_state_at(asset, root), UpdateState::Activated(v) if v == "0.17.0")
        );
    }

    #[test]
    fn publisher_missing_at_launch_offers_setup_but_invalid_executable_reports_error() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let package = root.join("pending.nupkg");
        assert!(matches!(
            apply_engine(root, &package, "0.17.0".into()),
            Ok(UpdateEvent::SetupRequired(_))
        ));
        std::fs::create_dir(root.join("entry")).unwrap();
        std::fs::write(publisher_path(root), b"invalid executable").unwrap();
        assert!(apply_engine(root, &package, "0.17.0".into()).is_err());
    }

    #[test]
    fn portable_download_link_keeps_the_selected_tag_including_case() {
        let update = SelectedUpdate {
            tag: "V1.3.0".into(),
            info: Box::default(),
        };
        assert_eq!(
            update.release_page(),
            "https://github.com/silevilence/MyWubi/releases/tag/V1.3.0"
        );
    }
}
