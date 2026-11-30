//! Exercises the release archive through the installer, without installing a system TIP.
#[test]
#[ignore = "requires compiled release catalog, MI_COMPONENT_ARCHIVE, MI_GGUF_PACKAGE and MI_ONNX_PACKAGE"]
fn release_component_cache_install_and_both_native_backends_work_without_developer_path() {
    exercise_release(DownloadMode::Cached);
}

#[test]
#[ignore = "downloads published components and a 491MB model; requires release catalog and MI_ONNX_PACKAGE"]
fn published_components_and_model_download_into_an_empty_store() {
    exercise_release(DownloadMode::ComponentAndModel);
}

#[test]
#[ignore = "downloads published components; requires release catalog, MI_GGUF_PACKAGE and MI_ONNX_PACKAGE"]
fn published_component_download_and_both_native_backends_work_in_an_empty_store() {
    exercise_release(DownloadMode::Component);
}

enum DownloadMode {
    Cached,
    Component,
    ComponentAndModel,
}

fn exercise_release(mode: DownloadMode) {
    use std::{
        fs,
        io::Write,
        process::{Command, Stdio},
        sync::atomic::AtomicBool,
    };
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config.toml");
    core_engine::Config::default().save(&config).unwrap();
    let before = fs::read(&config).unwrap();
    let catalog = runtime_components::catalog().unwrap();
    let component = &catalog[0];
    let downloads = root.path().join("components/.downloads");
    if matches!(mode, DownloadMode::Cached) {
        fs::create_dir_all(&downloads).unwrap();
        fs::copy(
            std::env::var_os("MI_COMPONENT_ARCHIVE").unwrap(),
            downloads.join(format!(
                "{}-{}.part",
                component.key(),
                component.archive.sha256
            )),
        )
        .unwrap();
    } else {
        assert!(
            !downloads.exists(),
            "online acceptance must begin with no component cache"
        );
        eprintln!("component_source={}", component.source);
    }
    model_input::components::install(&config, "llama", &AtomicBool::new(false), |_| {}).unwrap();
    let downloaded = if matches!(mode, DownloadMode::ComponentAndModel) {
        let model = model_input::download::available_models()
            .into_iter()
            .next()
            .unwrap();
        let source = if std::env::var("MI_MODEL_SOURCE").as_deref() == Ok("hf_mirror") {
            model_input::download::Source::HfMirror
        } else {
            model_input::download::Source::HuggingFace
        };
        let store = core_engine::config_path::model_store_path(&config);
        assert!(
            !store.exists(),
            "online acceptance must begin with no model cache"
        );
        let mut reported = 0;
        Some(
            model_input::download::download(&model, source, &store, &AtomicBool::new(false), |p| {
                if p.completed >= reported + 64 * 1024 * 1024 || p.completed == p.total {
                    eprintln!(
                        "model_download: source={:?}; phase={}; bytes={}/{}",
                        p.source, p.phase, p.completed, p.total
                    );
                    reported = p.completed;
                }
            })
            .unwrap(),
        )
    } else {
        None
    };
    for (capability, variable) in [("llama", "MI_GGUF_PACKAGE"), ("onnx", "MI_ONNX_PACKAGE")] {
        let program = runtime_components::worker(&config, capability).unwrap();
        let mut command = Command::new(&program);
        command
            .arg("--trial")
            .current_dir(program.parent().unwrap())
            .env_clear()
            .env(
                "SystemRoot",
                std::env::var_os("SystemRoot").unwrap_or_default(),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().unwrap();
        let package = if capability == "llama" {
            downloaded
                .clone()
                .unwrap_or_else(|| std::env::var_os(variable).unwrap().into())
        } else {
            std::env::var_os(variable).unwrap().into()
        };
        let request =
            serde_json::json!({"package":package,"prefix":"北京","wait_ms":1000,"threads":2});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let start = std::time::Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > std::time::Duration::from_secs(60) {
                child.kill().unwrap();
                panic!("native trial timed out");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        eprintln!("{capability}: {result}");
        assert_eq!(result["ok"], true);
    }
    assert_eq!(fs::read(&config).unwrap(), before);
    eprintln!(
        "archive_sha256={}; prediction remains disabled",
        component.archive.sha256
    );
}

/// Install the exact Vulkan package from a previously downloaded verified cache.
#[test]
#[ignore = "requires a compiled Vulkan catalog and MYWUBI_VULKAN_ARCHIVE"]
fn cached_vulkan_component_installs_and_reports_its_backend() {
    use std::{fs, process::Command, sync::atomic::AtomicBool};
    let directory = tempfile::tempdir().unwrap();
    let config = directory.path().join("config.toml");
    let candidates = runtime_components::catalog().unwrap();
    let vulkan = candidates.iter().find(|c| c.id == "vulkan").unwrap();
    let cache = runtime_components::store(&config).join(".downloads");
    fs::create_dir_all(&cache).unwrap();
    fs::copy(
        std::env::var_os("MYWUBI_VULKAN_ARCHIVE").unwrap(),
        cache.join(format!("{}-{}.part", vulkan.key(), vulkan.archive.sha256)),
    )
    .unwrap();
    model_input::components::install(&config, "vulkan", &AtomicBool::new(false), |_| {}).unwrap();
    let worker = runtime_components::worker(&config, "vulkan").unwrap();
    assert_eq!(
        worker
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap(),
        vulkan.key()
    );
    let features = Command::new(&worker).arg("--features").output().unwrap();
    assert!(features.status.success());
    let available: serde_json::Value = serde_json::from_slice(&features.stdout).unwrap();
    assert_eq!(available["vulkan"], true);
}
