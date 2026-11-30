//! Shared settings-side resource inspection and durable imports. No input-path I/O.
use crate::expressions::{
    ExpressionKind, ExpressionLibrary, ExpressionSelection, ExpressionSource,
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, Serialize)]
pub struct ResourceInfo {
    pub path: PathBuf,
    pub builtin: bool,
    pub name: String,
    pub version: String,
    pub entries: usize,
    pub sources: Vec<ExpressionSource>,
    pub error: Option<String>,
}

fn slug(kind: ExpressionKind) -> &'static str {
    kind.slug()
}

pub fn inspect(path: &Path, kind: ExpressionKind, builtin: bool) -> ResourceInfo {
    let mut info = ResourceInfo {
        path: path.to_owned(),
        builtin,
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        version: String::new(),
        entries: 0,
        sources: Vec::new(),
        error: None,
    };
    match ExpressionLibrary::load(path, kind) {
        Ok(library) => {
            let document = library.document();
            info.name.clone_from(&document.name);
            info.version.clone_from(&document.version);
            info.entries = document.entries.len();
            info.sources.clone_from(&document.sources);
        }
        Err(error) => info.error = Some(error.to_string()),
    }
    info
}

/// List bundled, imported and explicitly selected files, including broken selections.
pub fn list(
    config: &Path,
    kind: ExpressionKind,
    selected: &ExpressionSelection,
) -> Result<Vec<ResourceInfo>, String> {
    let builtin = crate::config_path::resolve_resource_path(config, &kind.default_path());
    let mut paths = BTreeSet::from([builtin.clone(), selected.path(config, kind)]);
    let expanded = crate::config_path::resolve_resource_path(
        config,
        Path::new(&format!("expressions/{}-unicode18.mwe", slug(kind))),
    );
    // Fresh installs already use the same bytes. Only offer the alternate for an
    // older/edited default (or when explicitly selected above).
    if expanded.is_file() && std::fs::read(&builtin).ok() != std::fs::read(&expanded).ok() {
        paths.insert(expanded.clone());
    }
    let imports =
        crate::config_path::resolve_resource_path(config, Path::new("expressions/imports"));
    match std::fs::read_dir(&imports) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|error| error.to_string())?;
                if entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{}-", slug(kind)))
                    && entry
                        .file_type()
                        .map_err(|error| error.to_string())?
                        .is_dir()
                {
                    let path = entry.path().join("library.mwe");
                    if path.is_file() {
                        paths.insert(path);
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("无法读取词库目录 {}: {error}", imports.display())),
    }
    let mut result: Vec<_> = paths
        .into_iter()
        .map(|path| inspect(&path, kind, path == builtin))
        .collect();
    result.sort_by(|a, b| {
        b.builtin
            .cmp(&a.builtin)
            .then(a.name.cmp(&b.name))
            .then(a.path.cmp(&b.path))
    });
    Ok(result)
}

/// Copy a validated document into a new private generation. Never overwrite a selected
/// resource or change configuration: the caller separately saves the user's selection.
pub fn import(config: &Path, kind: ExpressionKind, source: &Path) -> Result<ResourceInfo, String> {
    let library = ExpressionLibrary::load(source, kind).map_err(|error| error.to_string())?;
    import_library(config, kind, &library)
}

pub(crate) fn import_library(
    config: &Path,
    kind: ExpressionKind,
    library: &ExpressionLibrary,
) -> Result<ResourceInfo, String> {
    let encoded = library.encode().map_err(|error| error.to_string())?;
    let root = crate::config_path::resolve_resource_path(config, Path::new("expressions/imports"));
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let directory = loop {
        let directory = root.join(format!(
            "{}-{stamp}-{}-{}",
            slug(kind),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&directory) {
            Ok(()) => break directory,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    };
    let path = directory.join("library.mwe");
    if let Err(error) = crate::data::atomic_write(&path, encoded.as_bytes()) {
        let _ = std::fs::remove_dir(&directory);
        return Err(error.to_string());
    }
    let document = library.document();
    Ok(ResourceInfo {
        path,
        builtin: false,
        name: document.name.clone(),
        version: document.version.clone(),
        entries: document.entries.len(),
        sources: document.sources.clone(),
        error: None,
    })
}

/// Match only byte-identical stock tables from before standalone emoji were separated.
/// Both the shipped and settings-serialized encodings were used by existing installations.
fn legacy_builtin(path: &Path, kind: ExpressionKind) -> bool {
    use sha2::{Digest, Sha256};
    let Ok(meta) = path.metadata() else {
        return false;
    };
    let expected = match (kind, meta.len()) {
        (ExpressionKind::Kaomoji, 6948341) => {
            "b0b4f8f9fd1772d81896df85cce5b1197caae162cdbae81d6178029d65bd7814"
        }
        (ExpressionKind::Kaomoji, 6204459) => {
            "0a330aa4901031d4c745f56bbf3ca113a216dbf7de2b90f6b8ae18d210e6a68e"
        }
        (ExpressionKind::Symbols, 1204650) => {
            "46cd4e3a8c30edb5742b1097b4e628a633322291fd31fd1d45bb07554fe3e1cd"
        }
        (ExpressionKind::Symbols, 1108587) => {
            "a2be9c1fa6a6d522cdfcbe7d79e072b011695d40d8605355175c7e72bd37d2e5"
        }
        (ExpressionKind::Arrows, 233901) => {
            "f9d550dcaeeec87d6902d9309b3265f6203bbed442ea441d071e6f1d013d7f65"
        }
        (ExpressionKind::Arrows, 214389) => {
            "dcfcb5facb55379788d045d8d37121c8278498fdfa5d5eb8991a599c032d3bf3"
        }
        (ExpressionKind::Enclosed, 216359) => {
            "10215f287428c502d494797855791daaaeec9ce79305ebfab60ebc4b176d2305"
        }
        (ExpressionKind::Enclosed, 200455) => {
            "3e4881ac95024dfa7dd0339ec01f25ea8bdec4e408308c1a11dda024197fe049"
        }
        (ExpressionKind::Shapes, 67499) => {
            "32c3d3ab00b72f62fb3119c89db1c84d7179da62422113d50bac950fdb261ff9"
        }
        (ExpressionKind::Shapes, 62372) => {
            "4d183a89160ccb2157f28b5b1c095230f68bb89aa3845f9e7f6c140c5085be8f"
        }
        _ => return false,
    };
    std::fs::read(path).is_ok_and(|bytes| format!("{:x}", Sha256::digest(bytes)) == expected)
}

/// Prepare a missing bundled file. Existing data, including user edits, is preserved.
pub fn prepare_builtin(config: &Path, bundle: &Path, kind: ExpressionKind) -> Result<(), String> {
    let expanded_name = format!("{}-unicode18.mwe", slug(kind));
    let expanded_source = bundle.join(&expanded_name);
    let expanded_target = crate::config_path::resolve_resource_path(
        config,
        &Path::new("expressions").join(expanded_name),
    );
    if expanded_source.is_file()
        && (!expanded_target.exists() || legacy_builtin(&expanded_target, kind))
    {
        let library = ExpressionLibrary::load(&expanded_source, kind).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(expanded_target.parent().ok_or("词库路径没有父目录")?)
            .map_err(|e| e.to_string())?;
        crate::data::atomic_write(
            &expanded_target,
            library.encode().map_err(|e| e.to_string())?.as_bytes(),
        )
        .map_err(|e| e.to_string())?;
    }
    let destination = crate::config_path::resolve_resource_path(config, &kind.default_path());
    if destination.exists() && !legacy_builtin(&destination, kind) {
        return Ok(());
    }
    let source = bundle.join(format!("{}.mwe", slug(kind)));
    let library = ExpressionLibrary::load(&source, kind).map_err(|error| error.to_string())?;
    let parent = destination.parent().ok_or("词库路径没有父目录")?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    crate::data::atomic_write(
        &destination,
        library
            .encode()
            .map_err(|error| error.to_string())?
            .as_bytes(),
    )
    .map_err(|error| error.to_string())
}
