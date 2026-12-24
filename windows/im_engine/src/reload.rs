use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_swap::ArcSwap;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

use crate::RuntimeSnapshot;

pub(crate) fn spawn(runtime: Arc<ArcSwap<RuntimeSnapshot>>) {
    std::thread::spawn(move || {
        if let Err(err) = watch_loop(runtime) {
            log::error!("[reload] watcher 退出: {err}");
        }
    });
}

fn paths(runtime: &RuntimeSnapshot) -> Vec<PathBuf> {
    let mut paths = runtime.dependencies();
    for kind in core_engine::expressions::ExpressionKind::ALL {
        let selection = runtime.config.expressions.selection(kind);
        if selection.needed() {
            let resource = selection.path(&runtime.config_path, kind);
            if !paths.contains(&resource) {
                paths.push(resource);
            }
        }
    }
    paths
}

fn personal_root(runtime: &RuntimeSnapshot) -> Option<PathBuf> {
    runtime
        .config
        .personal
        .predict
        .then(|| core_engine::config_path::personal_store_path(&runtime.config_path))?
}

// A portable configuration can keep its personal store outside the config
// directory. Watch that store too, without making journal writes reload tables.
fn watch_targets(runtime: &RuntimeSnapshot, targets: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = targets.to_vec();
    if let Some(root) = personal_root(runtime) {
        if root.is_dir() || root.parent().is_some_and(Path::is_dir) {
            all.push(root.join("prediction.rev"));
        }
    }
    all
}

fn revision_changed(event: &Event, root: &Path) -> bool {
    event_matches(event, &[root.join("prediction.rev")])
}

fn watch_loop(runtime: Arc<ArcSwap<RuntimeSnapshot>>) -> notify::Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let current = runtime.clone();
    let mut watcher: RecommendedWatcher =
        notify::recommended_watcher(move |result: notify::Result<Event>| {
            // Do this before the reload debounce: a general answer may arrive while
            // the settings process clears history or rolls back the personal model.
            if let Ok(event) = &result {
                if let Some(root) = personal_root(&current.load()) {
                    if revision_changed(event, &root) {
                        core_engine::assistance::fusion::revoke_personal(&root);
                    }
                }
            }
            let _ = tx.send(result);
        })?;
    let mut targets = paths(&runtime.load());
    let mut watched = BTreeSet::new();
    update_watches(
        &mut watcher,
        &mut watched,
        &watch_targets(&runtime.load(), &targets),
    );
    while let Ok(result) = rx.recv() {
        let event = match result {
            Ok(event) => event,
            Err(err) => {
                log::warn!("[reload] watcher 事件错误: {err}");
                continue;
            }
        };
        if !event_matches(&event, &targets) {
            continue;
        }
        let previous = runtime.load_full();
        // A single atomic save or resource copy produces several notifications.
        // Bound the collection window even if the directory is continuously busy.
        let mut config_only = config_only_event(&event, &previous.config_path, &targets);
        let until = std::time::Instant::now() + std::time::Duration::from_millis(120);
        while let Some(remaining) = until.checked_duration_since(std::time::Instant::now()) {
            match rx.recv_timeout(remaining) {
                Ok(Ok(event)) if event_matches(&event, &targets) => {
                    config_only &= config_only_event(&event, &previous.config_path, &targets);
                }
                Ok(Err(error)) => log::warn!("[reload] watcher 事件错误: {error}"),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        if config_only {
            let config = match core_engine::Config::load(&previous.config_path) {
                Ok(config) => config,
                Err(error) => {
                    // A write can briefly hold the file. Never retry through the full
                    // runtime builder: it could succeed and reset an appearance-only edit.
                    log::warn!("[reload] 配置尚不可读，保留旧快照：{error}");
                    continue;
                }
            };
            if core_engine::skin::runtime::same_input_configuration(&previous.config, &config) {
                runtime.rcu(|current| {
                    let mut updated = (**current).clone();
                    updated.config = config.clone();
                    Arc::new(updated)
                });
                continue;
            }
        }
        match crate::load_with_system(core_engine::runtime::LoadPolicy::Startup) {
            Ok((snapshot, _)) => {
                targets = publish_reload(&runtime, snapshot);
            }
            Err(err) => log::error!("[reload] 重载失败，继续保留旧快照: {err}"),
        }
        update_watches(
            &mut watcher,
            &mut watched,
            &watch_targets(&runtime.load(), &targets),
        );
    }
    Ok(())
}

fn publish_reload(runtime: &ArcSwap<RuntimeSnapshot>, snapshot: RuntimeSnapshot) -> Vec<PathBuf> {
    let attempted = paths(&snapshot);
    let errors: Vec<_> = snapshot
        .temporary
        .load_errors
        .iter()
        .map(String::as_str)
        .chain(snapshot.expressions.errors())
        .collect();
    if errors.is_empty() {
        let revision = snapshot.revision;
        runtime.store(Arc::new(snapshot));
        log::info!("[reload] 已发布新的运行时快照 revision={revision}");
        attempted
    } else {
        // 新引用尚不可用时也监听它；文件修复后无需再保存主配置。
        let mut targets = paths(&runtime.load());
        targets.extend(attempted);
        log::error!(
            "[reload] 辅助码表重载失败，保留旧快照: {}",
            errors.join("; ")
        );
        targets
    }
}

fn update_watches(
    watcher: &mut RecommendedWatcher,
    watched: &mut BTreeSet<PathBuf>,
    targets: &[PathBuf],
) {
    let desired: BTreeSet<_> = targets
        .iter()
        .filter_map(|target| {
            target
                .parent()?
                .ancestors()
                .find(|parent| parent.is_dir())
                .map(Path::to_path_buf)
        })
        .collect();
    for path in desired.difference(watched).cloned().collect::<Vec<_>>() {
        match watcher.watch(&path, RecursiveMode::Recursive) {
            Ok(()) => {
                watched.insert(path);
            }
            Err(error) => log::warn!("[reload] 无法监听 {}: {error}", path.display()),
        }
    }
    for path in watched.difference(&desired).cloned().collect::<Vec<_>>() {
        if let Err(error) = watcher.unwatch(&path) {
            log::warn!("[reload] 取消监听失败: {error}");
        }
        watched.remove(&path);
    }
}

fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                result.pop();
            }
            part => result.push(part.as_os_str()),
        }
    }
    PathBuf::from(result.to_string_lossy().to_lowercase())
}

fn config_only_event(event: &Event, config: &Path, targets: &[PathBuf]) -> bool {
    let config = normalized(config);
    event.paths.iter().any(|p| normalized(p) == config)
        && !event.paths.iter().any(|p| {
            let path = normalized(p);
            path != config && targets.iter().any(|t| normalized(t).starts_with(&path))
        })
}

fn event_matches(event: &Event, targets: &[PathBuf]) -> bool {
    if matches!(event.kind, notify::EventKind::Access(_)) {
        return false;
    }
    event.paths.iter().any(|path| {
        let path = normalized(path);
        targets
            .iter()
            .any(|target| normalized(target).starts_with(&path))
    })
}

#[cfg(test)]
fn event_requires_reload(event: &Event, runtime: &RuntimeSnapshot) -> bool {
    event_matches(event, &paths(runtime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::{Config, Dictionary};
    use std::path::PathBuf;

    #[test]
    fn a_profile_revision_cancels_answers_without_reloading_tables() {
        use notify::{event::ModifyKind, EventKind};
        let mut runtime = runtime_snapshot();
        runtime.config.personal.predict = true;
        let root = personal_root(&runtime).unwrap();
        let write =
            |name: &str| Event::new(EventKind::Modify(ModifyKind::Any)).add_path(root.join(name));
        let event = write("prediction.rev");
        assert!(revision_changed(&event, &root));
        assert!(!revision_changed(&write("journal.json"), &root));
        assert!(!revision_changed(&event, &root.with_file_name("other")));
        assert!(!event_requires_reload(&event, &runtime));
    }

    #[test]
    fn appearance_fast_path_normalizes_windows_paths_but_keeps_resource_changes() {
        use notify::{event::ModifyKind, EventKind};
        let config = PathBuf::from(r"C:\SkinApp\config.toml");
        let table = PathBuf::from(r"C:\SkinApp\main.dict");
        let targets = vec![config.clone(), table.clone()];
        let event = Event::new(EventKind::Modify(ModifyKind::Any))
            .add_path(PathBuf::from(r"c:\skinapp\config.toml"));
        assert!(config_only_event(&event, &config, &targets));
        assert!(!config_only_event(
            &event.clone().add_path(table),
            &config,
            &targets
        ));
        assert!(!config_only_event(
            &event.add_path(PathBuf::from(r"C:\SkinApp")),
            &config,
            &targets
        ));
    }

    fn runtime_snapshot() -> RuntimeSnapshot {
        RuntimeSnapshot {
            expressions: Arc::default(),
            temporary: Arc::default(),
            revision: 1,
            dict: Dictionary::from_entries(Vec::new(), None, Default::default()).unwrap(),
            config: Config::default(),
            config_path: PathBuf::from(r"C:\Users\test\AppData\Roaming\MyWubi\config.toml"),
            system_table_path: PathBuf::from(
                r"C:\Users\test\AppData\Roaming\MyWubi\tables\wubi86.dict",
            ),
            user_table_path: PathBuf::from(
                r"C:\Users\test\AppData\Roaming\MyWubi\tables\user.dict",
            ),
        }
    }

    #[test]
    fn config_file_event_triggers_reload() {
        let runtime = runtime_snapshot();
        let event = Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![runtime.config_path.clone()],
            attrs: Default::default(),
        };

        assert!(event_requires_reload(&event, &runtime));
    }

    #[test]
    fn active_table_event_triggers_reload() {
        let runtime = runtime_snapshot();
        let event = Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![runtime.system_table_path.clone()],
            attrs: Default::default(),
        };

        assert!(event_requires_reload(&event, &runtime));
    }

    #[test]
    fn user_table_event_triggers_reload() {
        let runtime = runtime_snapshot();
        let event = Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![runtime.user_table_path.clone()],
            attrs: Default::default(),
        };

        assert!(event_requires_reload(&event, &runtime));
    }

    #[test]
    fn unrelated_file_does_not_trigger_reload() {
        let runtime = runtime_snapshot();
        let event = Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![PathBuf::from(
                r"C:\Users\test\AppData\Roaming\MyWubi\debug.log",
            )],
            attrs: Default::default(),
        };

        assert!(!event_requires_reload(&event, &runtime));
    }

    #[test]
    fn auxiliary_rename_delete_and_parent_creation_trigger_reload() {
        let mut runtime = runtime_snapshot();
        runtime.temporary = Arc::new(core_engine::TemporaryTables {
            paths: vec![PathBuf::from(r"D:\bundle\new\pinyin.dict")],
            ..Default::default()
        });
        for path in [
            r"D:\bundle\new\pinyin.dict",
            r"D:\bundle\new",
            r"d:\BUNDLE\new\pinyin.dict",
        ] {
            let event = Event {
                kind: notify::EventKind::Remove(notify::event::RemoveKind::Any),
                paths: vec![path.into()],
                attrs: Default::default(),
            };
            assert!(event_requires_reload(&event, &runtime), "{path}");
        }
        let event = Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Name(
                notify::event::RenameMode::Both,
            )),
            paths: vec![
                r"D:\bundle\new\temp.dict".into(),
                r"D:\bundle\new\pinyin.dict".into(),
            ],
            attrs: Default::default(),
        };
        assert!(event_requires_reload(&event, &runtime));
    }

    #[test]
    fn failed_snapshot_keeps_old_revision_and_watches_new_reference_until_repaired() {
        let runtime = ArcSwap::from_pointee(runtime_snapshot());
        let mut failed = runtime_snapshot();
        failed.revision = 2;
        failed.temporary = Arc::new(core_engine::TemporaryTables {
            paths: vec![r"D:\new\pinyin.dict".into()],
            load_errors: vec!["missing".into()],
            ..Default::default()
        });
        let targets = publish_reload(&runtime, failed);
        assert_eq!(runtime.load().revision, 1);
        assert!(targets.contains(&PathBuf::from(r"D:\new\pinyin.dict")));
        let mut repaired = runtime_snapshot();
        repaired.revision = 3;
        repaired.temporary = Arc::new(core_engine::TemporaryTables {
            paths: vec![r"D:\new\pinyin.dict".into()],
            ..Default::default()
        });
        let targets = publish_reload(&runtime, repaired);
        assert_eq!(runtime.load().revision, 3);
        assert_eq!(targets, paths(&runtime.load()));
    }

    #[test]
    fn failed_expression_reload_keeps_old_snapshot_and_tracks_repair_path() {
        use core_engine::expressions::{ExpressionResource, ExpressionResources};
        let runtime = ArcSwap::from_pointee(runtime_snapshot());
        let mut failed = runtime_snapshot();
        failed.revision = 2;
        let path = PathBuf::from(r"D:\expressions\custom.mwe");
        failed.expressions = Arc::new(ExpressionResources {
            emoji: ExpressionResource {
                path: Some(path.clone()),
                error: Some("broken".into()),
                ..Default::default()
            },
            ..Default::default()
        });
        let targets = publish_reload(&runtime, failed);
        assert_eq!(runtime.load().revision, 1);
        assert!(targets.contains(&path));
        let mut repaired = runtime_snapshot();
        repaired.revision = 3;
        repaired.expressions = Arc::new(ExpressionResources {
            emoji: ExpressionResource {
                path: Some(path),
                ..Default::default()
            },
            ..Default::default()
        });
        publish_reload(&runtime, repaired);
        assert_eq!(runtime.load().revision, 3);
    }

    #[test]
    fn native_watcher_observes_missing_directory_creation_and_retargeting() {
        let root = std::env::temp_dir().join(format!(
            "mywubi-watch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("new").join("pinyin.dict");
        let (tx, rx) = std::sync::mpsc::channel();
        let mut watcher = notify::recommended_watcher(move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        let mut watched = BTreeSet::new();
        update_watches(&mut watcher, &mut watched, std::slice::from_ref(&target));
        assert!(watched.contains(&root));
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "ni\t你\n").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let event = rx
                .recv_timeout(remaining)
                .expect("native watcher should report creation")
                .unwrap();
            if event_matches(&event, std::slice::from_ref(&target)) {
                break;
            }
        }
        update_watches(&mut watcher, &mut watched, std::slice::from_ref(&target));
        assert_eq!(watched, BTreeSet::from([root.join("new")]));
        drop(watcher);
        std::fs::remove_dir_all(root).unwrap();
    }
}
