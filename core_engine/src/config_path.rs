use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfigPath {
    pub path: PathBuf,
    pub portable: bool,
    pub fallback_message: Option<String>,
}

#[derive(Debug, Error)]
pub enum PathError {
    #[error("无法获取 exe 路径: {0}")]
    ExePath(String),
    #[error("无法获取 AppData 路径")]
    AppData,
    #[error("无法创建配置目录 {0}: {1}")]
    CreateDir(PathBuf, String),
    #[error("无法写入默认配置 {0}: {1}")]
    WriteConfig(PathBuf, String),
}

/// Frontends discover directories; the shared resolver owns all relative paths.
pub enum StorageContext<'a> {
    Desktop {
        application_dir: &'a Path,
        config_dir: &'a Path,
    },
    /// Android supplies filesDir. Assets are prepared by the caller, never inferred.
    Private { files_dir: &'a Path },
}

/// Resolve the one engine config. Mobile UI preferences belong in android-ui.toml.
pub fn resolve_storage(context: StorageContext<'_>) -> Result<ResolvedConfigPath, PathError> {
    match context {
        StorageContext::Desktop {
            application_dir,
            config_dir,
        } => resolve_config_path_from(application_dir, config_dir),
        StorageContext::Private { files_dir } => {
            let path = files_dir.join("config.toml");
            ensure_default_config(&path)?;
            Ok(ResolvedConfigPath {
                path,
                portable: false,
                fallback_message: None,
            })
        }
    }
}

pub fn resolve_config_path() -> Result<ResolvedConfigPath, PathError> {
    let exe_dir = std::env::current_exe()
        .map_err(|e| PathError::ExePath(e.to_string()))?
        .parent()
        .ok_or_else(|| PathError::ExePath("exe 无父目录".into()))?
        .to_path_buf();
    let app_dir = dirs::config_dir().ok_or(PathError::AppData)?.join("MyWubi");
    resolve_config_path_from(&exe_dir, &app_dir)
}

pub fn resolve_config_path_from(
    exe_dir: &Path,
    app_config_dir: &Path,
) -> Result<ResolvedConfigPath, PathError> {
    let resolved = resolve_main_config_from(exe_dir, app_config_dir)?;
    if !resolved.portable {
        prepare_expression_bundle(&resolved.path, exe_dir);
    }
    Ok(resolved)
}

/// Locate or create the configuration and ordinary input tables before optional libraries.
pub fn resolve_main_config_from(
    exe_dir: &Path,
    app_config_dir: &Path,
) -> Result<ResolvedConfigPath, PathError> {
    let portable_path = exe_dir.join("config.toml");
    if portable_path.exists() {
        return Ok(ResolvedConfigPath {
            path: portable_path,
            portable: true,
            fallback_message: None,
        });
    }

    if let Err(err) = std::fs::create_dir_all(app_config_dir) {
        ensure_default_config(&portable_path)?;
        log::warn!(
            "无法创建 AppData 目录 ({}), 回退到便携配置 {}",
            err,
            portable_path.display()
        );
        return Ok(ResolvedConfigPath {
            path: portable_path,
            portable: true,
            fallback_message: Some("[!] 已切换便携模式（AppData 不可用）".into()),
        });
    }

    let config_path = app_config_dir.join("config.toml");
    let created = ensure_default_config(&config_path)?;
    if created {
        copy_default_tables(exe_dir, app_config_dir)?;
    }
    Ok(ResolvedConfigPath {
        path: config_path,
        portable: false,
        fallback_message: None,
    })
}

/// Synchronize shipped expression files after ordinary input is ready.
pub fn prepare_expression_bundle(config_path: &Path, exe_dir: &Path) {
    let bundle = exe_dir.join("expressions");
    if bundle.is_dir() {
        for kind in crate::expressions::ExpressionKind::ALL {
            if let Err(error) = crate::expression_store::prepare_builtin(config_path, &bundle, kind)
            {
                log::warn!("内置表情词库准备失败（主输入仍可用）: {error}");
            }
        }
    }
}

pub fn resolve_resource_path(config_path: &Path, resource_path: &Path) -> PathBuf {
    if resource_path.is_absolute() {
        return resource_path.to_path_buf();
    }

    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(resource_path)
}

pub fn is_portable_mode(exe_dir: &Path) -> bool {
    exe_dir.join("config.toml").exists()
}

/// Keep personal history per account even if several users share a portable config.
pub fn personal_store_path(config: &Path) -> Option<PathBuf> {
    let parent = config.parent().unwrap_or_else(|| Path::new("."));
    #[cfg(windows)]
    {
        use sha2::{Digest, Sha256};
        use std::sync::LazyLock;
        static LOCAL: LazyLock<Option<PathBuf>> = LazyLock::new(dirs::data_local_dir);
        static ROAMING: LazyLock<Option<PathBuf>> = LazyLock::new(dirs::config_dir);
        fn key(path: &Path) -> Vec<u16> {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<_> = path
                .as_os_str()
                .encode_wide()
                .map(|c| match c {
                    65..=90 => c + 32,
                    47 => 92,
                    _ => c,
                })
                .collect();
            let extended: Vec<_> = r"\\?\".encode_utf16().collect();
            let unc: Vec<_> = r"\\?\unc\".encode_utf16().collect();
            if let Some(tail) = wide.strip_prefix(unc.as_slice()) {
                return [92, 92].into_iter().chain(tail.iter().copied()).collect();
            }
            wide.strip_prefix(extended.as_slice())
                .unwrap_or(&wide)
                .to_vec()
        }
        let absolute = std::path::absolute(config).ok()?;
        let normalized = key(&absolute);
        if ![LOCAL.as_deref(), ROAMING.as_deref()]
            .into_iter()
            .flatten()
            .any(|private| {
                let mut prefix = key(private);
                prefix.push(92);
                normalized.starts_with(&prefix)
                    && !absolute
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
            })
        {
            let mut hash = Sha256::new();
            for unit in normalized {
                hash.update(unit.to_le_bytes());
            }
            return Some(
                LOCAL
                    .as_ref()?
                    .join("MyWubi")
                    .join("portable")
                    .join(format!("{:x}", hash.finalize()))
                    .join("personal"),
            );
        }
    }
    Some(parent.join("personal"))
}

/// Optional packages stay with user configuration, outside versioned binaries.
pub fn model_store_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("models")
}

fn ensure_default_config(config_path: &Path) -> Result<bool, PathError> {
    if config_path.exists() {
        return Ok(false);
    }

    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| PathError::CreateDir(parent.to_path_buf(), e.to_string()))?;
    }

    crate::Config::default()
        .save(config_path)
        .map_err(|e| PathError::WriteConfig(config_path.to_path_buf(), e.to_string()))?;
    Ok(true)
}

fn copy_default_tables(exe_dir: &Path, app_config_dir: &Path) -> Result<(), PathError> {
    let src_dir = exe_dir.join("tables");
    if !src_dir.is_dir() {
        return Ok(());
    }

    let dst_dir = app_config_dir.join("tables");
    std::fs::create_dir_all(&dst_dir)
        .map_err(|e| PathError::CreateDir(dst_dir.clone(), e.to_string()))?;

    let entries = std::fs::read_dir(&src_dir)
        .map_err(|e| PathError::CreateDir(src_dir.clone(), e.to_string()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "dict") {
            let Some(file_name) = path.file_name() else {
                continue;
            };
            let _ = std::fs::copy(&path, dst_dir.join(file_name));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("mywubi-{name}-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn portable_mode_wins_when_exe_dir_has_config() {
        let root = unique_temp_dir("portable");
        let exe_dir = root.join("portable-bin");
        let app_dir = root.join("appdata").join("MyWubi");
        std::fs::create_dir_all(&exe_dir).unwrap();
        Config::default().save(exe_dir.join("config.toml")).unwrap();

        let resolved = resolve_config_path_from(&exe_dir, &app_dir).unwrap();

        assert_eq!(resolved.path, exe_dir.join("config.toml"));
        assert!(resolved.portable);
        assert!(resolved.fallback_message.is_none());
    }

    #[test]
    fn appdata_mode_creates_default_config_when_portable_missing() {
        let root = unique_temp_dir("appdata");
        let exe_dir = root.join("bin");
        let app_dir = root.join("appdata").join("MyWubi");
        std::fs::create_dir_all(&exe_dir).unwrap();

        let resolved = resolve_config_path_from(&exe_dir, &app_dir).unwrap();

        assert_eq!(resolved.path, app_dir.join("config.toml"));
        assert!(!resolved.portable);
        assert!(resolved.path.exists());

        let loaded = Config::load(&resolved.path).unwrap();
        assert_eq!(
            loaded.basic.candidate_count,
            Config::default().basic.candidate_count
        );
    }

    #[test]
    fn relative_resource_paths_are_resolved_from_config_parent() {
        let config_dir = std::env::temp_dir().join("mywubi-resource-path");
        let config_path = config_dir.join("config.toml");
        let resolved = resolve_resource_path(&config_path, Path::new("tables/wubi86.dict"));

        assert_eq!(resolved, config_dir.join("tables").join("wubi86.dict"));
    }
}
