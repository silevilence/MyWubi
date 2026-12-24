//! Package operations and hashing stay off the egui thread.
use core_engine::config::ModelSelection;
use model_input::{catalog::Catalog, package::Manifest};
use std::{path::PathBuf, sync::mpsc};

/// Hand the saved path to an independent process before allowing settings to
/// exit. Loading and IPC retries belong to that process, never this UI thread.
pub fn prepare_saved_model(path: &std::path::Path) -> Result<(), String> {
    #[cfg(all(windows, not(test)))]
    {
        use std::os::windows::process::CommandExt;
        // No managed service can be started before any component is installed.
        // This cheap preflight avoids a helper process for ordinary dictionary-only saves.
        let root = runtime_components::store(path);
        if !runtime_components::catalog()
            .map_err(|e| e.to_string())?
            .iter()
            .any(|c| root.join(c.key()).join("model-worker.exe").is_file())
        {
            return Err("缺少推理组件；可在设置中准备，基础输入不受影响".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::process::Command::new(exe)
            .args([std::ffi::OsStr::new("--prepare-model"), path.as_os_str()])
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| format!("模型准备进程无法启动：{e}"))?;
    }
    #[cfg(any(not(windows), test))]
    let _ = path;
    Ok(())
}

pub(crate) fn selected_worker(
    path: &std::path::Path,
    config: &core_engine::Config,
) -> Result<PathBuf, String> {
    let name = config
        .prediction
        .model
        .as_ref()
        .and_then(|m| m.directory_name())
        .ok_or("模型选择无效")?;
    let capability = runtime_components::model_capability(
        &core_engine::config_path::model_store_path(path),
        &name,
    )
    .map_err(|e| e.to_string())?;
    let requested = match config.prediction.device {
        core_engine::config::ModelDevice::Vulkan | core_engine::config::ModelDevice::Auto
            if capability == "llama" =>
        {
            "vulkan"
        }
        core_engine::config::ModelDevice::Cuda => "cuda",
        _ => capability,
    };
    runtime_components::worker(path, requested)
        .or_else(|_| runtime_components::worker(path, capability))
        .map_err(|e| e.to_string())
}

/// Runs in a short-lived helper so saving and immediate UI exit do not interrupt preparation.
pub fn run_saved_model(path: &std::path::Path) -> Result<(), String> {
    let config = core_engine::Config::load(path).map_err(|e| e.to_string())?;
    let prepare = serde_json::json!({"op":"Prepare", "root":core_engine::config_path::model_store_path(path), "config":config.prediction.for_recall()});
    if !config.prediction.enabled || config.prediction.model.is_none() {
        #[cfg(windows)]
        let _ = request_worker(&prepare);
        return Ok(());
    }
    let program = selected_worker(path, &config)?;
    #[cfg(windows)]
    if let Some(status) = request_worker(&serde_json::json!({"op":"Status"})) {
        let current = status["executable"].as_str().map(std::path::Path::new);
        if current.is_some_and(|exe| exe != program) {
            if !request_worker(&serde_json::json!({"op":"RetireForComponentSwitch","process_id":status["process_id"]}))
                .is_some_and(|reply| reply["ok"] == true) {
                return Err("无法切换运行中的推理组件".into());
            }
        } else if request_worker(&prepare).is_some_and(|reply| reply["ok"] == true) {
            return Ok(());
        }
    }
    let mut command = std::process::Command::new(&program);
    command
        .current_dir(program.parent().ok_or("组件路径无效")?)
        .arg("--config")
        .arg(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command.spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(windows)]
fn request_worker(command: &serde_json::Value) -> Option<serde_json::Value> {
    let bytes = model_ipc::exchange(
        command.to_string().as_bytes(),
        std::time::Duration::from_millis(300),
    )
    .ok()?;
    serde_json::from_slice(&bytes).ok()
}

type BackendStatus = (
    String,
    Option<model_input::service::BackendAvailability>,
    Option<Vec<model_input::device::Device>>,
);

#[derive(Default)]
pub struct ModelCatalog {
    downloads: crate::model_downloads::ModelDownloads,
    components: crate::model_components::Components,
    download_refresh: bool,
    trial: crate::model_trial::ModelTrial,
    packages: Vec<Manifest>,
    worker: Option<mpsc::Receiver<Result<Vec<Manifest>, String>>>,
    message: String,
    initialized: bool,
    status_worker: Option<mpsc::Receiver<BackendStatus>>,
    devices: Vec<model_input::device::Device>,
    backends: Option<model_input::service::BackendAvailability>,
    last_status: Option<std::time::Instant>,
    status: String,
}
enum Operation {
    List,
    Import,
    Remove(ModelSelection),
}
impl ModelCatalog {
    fn refresh_status(&mut self, path: &std::path::Path, ctx: eframe::egui::Context) {
        if self.status_worker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.status_worker = Some(rx);
        self.last_status = Some(std::time::Instant::now());
        let probe = self.backends.is_none();
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            #[cfg(windows)]
            let status =
                model_ipc::exchange(br#"{"op":"Status"}"#, std::time::Duration::from_millis(300))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .map(|v| {
                        if v["ok"] != true {
                            "尚未配置模型工作线程".into()
                        } else {
                            match v["value"].as_str() {
                                Some("Loading") => "正在加载和预热".into(),
                                Some("Ready") => "已保存模型可预测".into(),
                                Some("Paused") => "已暂停，释放资源".into(),
                                Some("Idle") => "空闲，尚未加载".into(),
                                _ => format!("运行失败：{}", v["value"]),
                            }
                        }
                    })
                    .unwrap_or_else(|| "模型服务未运行；输入时按需启动".into());
            #[cfg(not(windows))]
            let status = String::from("此平台不支持 Windows 模型服务");
            #[cfg(windows)]
            let status = {
                let execution = model_ipc::exchange(
                    br#"{"op":"Execution"}"#,
                    std::time::Duration::from_millis(300),
                )
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                if let Some(v) = execution.filter(|v| v["ok"] == true) {
                    format!(
                        "{}；请求 {} {}；实际 {}；{}",
                        status,
                        v["value"]["requested"].as_str().unwrap_or("cpu"),
                        v["value"]["requested_name"].as_str().unwrap_or(""),
                        v["value"]["actual"].as_str().unwrap_or("尚未就绪"),
                        v["value"]["reason"].as_str().unwrap_or("")
                    )
                } else {
                    status
                }
            };
            let backends = if probe {
                Some(probe_backends(&path))
            } else {
                None
            };
            let devices = if probe {
                Some(probe_devices(&path))
            } else {
                None
            };
            let _ = tx.send((status, backends, devices));
            ctx.request_repaint();
        });
    }
    fn start(&mut self, path: PathBuf, operation: Operation, ctx: eframe::egui::Context) {
        if self.worker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        self.message = "正在校验模型包…".into();
        std::thread::spawn(move || {
            let catalog = Catalog::for_config(&path);
            let result = (|| {
                match operation {
                    Operation::List => {}
                    Operation::Import => {
                        if let Some(source) = rfd::FileDialog::new()
                            .set_title("选择包含 manifest.json 的模型包目录")
                            .pick_folder()
                        {
                            model_input::compatibility::check(&source)
                                .map_err(|e| e.to_string())?;
                            catalog.import(&source).map_err(|e| e.to_string())?;
                        }
                    }
                    Operation::Remove(selection) => catalog
                        .remove(&selection, &path)
                        .map_err(|e| e.to_string())?,
                }
                catalog.list().map_err(|e| e.to_string())
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    pub fn show(
        &mut self,
        ui: &mut eframe::egui::Ui,
        path: &std::path::Path,
        config: &mut core_engine::Config,
    ) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.start(path.into(), Operation::List, ui.ctx().clone());
        }
        if let Some(result) = self.worker.as_ref().and_then(|w| w.try_recv().ok()) {
            self.worker = None;
            match result {
                Ok(packages) => {
                    self.packages = packages;
                    self.message = "校验完成；选择后保存设置".into();
                }
                Err(error) => self.message = format!("模型包操作失败：{error}"),
            }
        }
        let before = config.prediction.clone();
        if let Some((status, backends, devices)) =
            self.status_worker.as_ref().and_then(|w| w.try_recv().ok())
        {
            self.status = status;
            if let Some(devices) = devices {
                self.devices = devices;
            }
            if backends.is_some() {
                self.backends = backends;
            }
            self.status_worker = None;
        }
        let backends = self.backends.unwrap_or_default();
        ui.collapsing("预测模型与资源（实验性）", |ui| {
            if self.components.show(ui, path, &self.packages) {
                self.backends = None; self.last_status = None;
                let _ = prepare_saved_model(path);
            }
            if self.downloads.show(ui, path, &self.packages, backends) { self.download_refresh = true; }
            if self.download_refresh && self.worker.is_none() {
                self.download_refresh = false;
                self.start(path.into(), Operation::List, ui.ctx().clone());
                let _ = prepare_saved_model(path);
            }
            self.trial.show(ui,path,&self.packages);
            ui.small("模型完全在本地运行。基础词典预测无需模型；只支持公开规范中的模型包。");
            if self.last_status.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2)) { self.refresh_status(path, ui.ctx().clone()); }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
            ui.label(format!("运行组件：GGUF {}；ONNX {}", if backends.llama {"可用"} else {"未包含"}, if backends.onnx {"可用"} else {"未包含或不兼容"}));
            if !backends.llama || !backends.onnx { ui.label("缺少组件时可先选择或下载模型，再从上方准备组件。"); }
            if self.packages.is_empty() { ui.label("尚无已安装模型：请导入本地模型包。不会自动下载或开启预测。"); }
            if config.prediction.model.as_ref().is_some_and(|m| !self.packages.iter().any(|p| p.id == m.id && p.version == m.version)) {
                ui.colored_label(crate::ui_style::WARNING, "已选模型缺失或校验失败：请重新导入同版本，或明确选择词典预测。原选择已保留。");
            }
            if ui.add_enabled(self.status_worker.is_none(),eframe::egui::Button::new("刷新运行状态")).clicked() {self.refresh_status(path, ui.ctx().clone());}
            ui.label(&self.status);
            ui.add_enabled_ui(self.worker.is_none(), |ui| {
                eframe::egui::ComboBox::from_id_source("prediction-model")
                    .selected_text(config.prediction.model.as_ref().map(|m| format!("{} @ {}",m.id,m.version)).unwrap_or_else(|| "仅词典预测".into()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut config.prediction.model, None, "仅词典预测");
                        for package in self.packages.iter().filter(|p| (p.prediction_policy.is_some() || p.generation_policy.is_some()) && p.capabilities.tasks.contains(&core_engine::assistance::Task::Predict)) {
                            ui.selectable_value(&mut config.prediction.model,
                                Some(ModelSelection {id:package.id.clone(),version:package.version.clone()}),
                                format!("{} @ {}",package.id,package.version));
                        }
                    });
                ui.horizontal(|ui| {
                    if ui.button("导入模型包目录").clicked() { self.start(path.into(),Operation::Import,ui.ctx().clone()); }
                    if ui.button("刷新列表").clicked() { self.start(path.into(),Operation::List,ui.ctx().clone()); }
                });
                let mut remove = None;
                for p in &self.packages {
                    ui.group(|ui| {
                        ui.label(format!("{} @ {} · {:?} · {:.1} MiB",p.id,p.version,p.backend,p.files.iter().map(|f|f.bytes).sum::<u64>() as f64 / 1048576.0));
                        ui.label(format!("许可：{}",p.license)); ui.label(format!("来源：{}",p.source));
                        ui.label(if p.prediction_policy.is_some() || p.generation_policy.is_some() { "已提供预测门槛；不代表效果已通过验收。" } else { "缺少预测门槛：可保留用于离线评测，暂不能用于字词预测。" });
                        ui.label(format!("能力：{:?}；前文 {} 字；最多 {} 候选",p.capabilities.tasks,p.capabilities.max_context_chars,p.capabilities.max_candidates));
                        let selection=ModelSelection{id:p.id.clone(),version:p.version.clone()};
                        if ui.add_enabled(config.prediction.model.as_ref()!=Some(&selection),eframe::egui::Button::new("移除未选模型")).clicked() { remove=Some(selection); }
                    });
                }
                if let Some(selection)=remove { self.start(path.into(),Operation::Remove(selection),ui.ctx().clone()); }
                eframe::egui::ComboBox::from_id_source("model-loading")
                    .selected_text(if config.prediction.loading == core_engine::config::ModelLoading::PreloadKeep { "提前加载并保持" } else { "按需加载" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut config.prediction.loading, core_engine::config::ModelLoading::OnDemand, "按需加载");
                        ui.selectable_value(&mut config.prediction.loading, core_engine::config::ModelLoading::PreloadKeep, "提前加载并保持");
                    });
                ui.add(eframe::egui::Slider::new(&mut config.prediction.wait_ms,50..=1000).text("最长等待（毫秒）"));
                ui.add(eframe::egui::Slider::new(&mut config.prediction.threads,1..=4).text("CPU 线程"));
                ui.add(eframe::egui::Slider::new(&mut config.prediction.max_candidates,1..=64).text("模型处理候选上限"));
                ui.add_enabled(config.prediction.loading == core_engine::config::ModelLoading::OnDemand, eframe::egui::Slider::new(&mut config.prediction.idle_seconds,10..=600).text("空闲卸载（秒）"));
                use core_engine::config::ModelDevice;
                eframe::egui::ComboBox::from_id_source("model-device")
                    .selected_text(if config.prediction.device == ModelDevice::Hexagon {
                        "骁龙 Hexagon（Windows 使用 CPU）".into()
                    } else { format!("{:?}", config.prediction.device) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut config.prediction.device, ModelDevice::Cpu, "CPU");
                        ui.selectable_value(&mut config.prediction.device, ModelDevice::Auto, "自动（无收益证据时使用 CPU）");
                        ui.add_enabled_ui(backends.vulkan, |ui| { ui.selectable_value(&mut config.prediction.device, ModelDevice::Vulkan, "Vulkan"); });
                        ui.add_enabled_ui(backends.cuda, |ui| { ui.selectable_value(&mut config.prediction.device, ModelDevice::Cuda, "CUDA"); });
                    });
                eframe::egui::ComboBox::from_id_source("model-device-name")
                    .selected_text(if config.prediction.device_name.is_empty() {"首个匹配设备"} else {&config.prediction.device_name})
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut config.prediction.device_name, String::new(), "首个匹配设备");
                        for device in &self.devices {
                            ui.selectable_value(&mut config.prediction.device_name, device.name.clone(), format!("{} · {}", device.name, device.description));
                        }
                    });
                ui.small("GPU 需要对应可选组件；实际执行设备与回退原因见运行状态。保持模式仍会在关闭或资源压力下释放。");
            });
            ui.small(&self.message);
            ui.small("保存配置不代表模型已加载；模型不可用或超时隐藏本轮预测。尚无通过质量验收的推荐模型。");
        });
        before != config.prediction
    }
}

/// Query the shipped worker; settings may have been built without inference features.
fn probe_backends(path: &std::path::Path) -> model_input::service::BackendAvailability {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let result = runtime_components::worker(path, "vulkan")
            .or_else(|_| runtime_components::worker(path, "cuda"))
            .or_else(|_| runtime_components::worker(path, "llama"))
            .or_else(|_| runtime_components::worker(path, "onnx"))
            .ok()
            .and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--features")
                    .creation_flags(0x08000000)
                    .output()
                    .ok()
            });
        if let Some(output) = result.filter(|o| o.status.success()) {
            return serde_json::from_slice(&output.stdout).unwrap_or_default();
        }
    }
    Default::default()
}

fn probe_devices(path: &std::path::Path) -> Vec<model_input::device::Device> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Some(output) = runtime_components::worker(path, "vulkan")
            .or_else(|_| runtime_components::worker(path, "cuda"))
            .or_else(|_| runtime_components::worker(path, "llama"))
            .ok()
            .and_then(|exe| {
                std::process::Command::new(exe)
                    .arg("--devices")
                    .creation_flags(0x08000000)
                    .output()
                    .ok()
            })
            .filter(|o| o.status.success())
        {
            return serde_json::from_slice(&output.stdout).unwrap_or_default();
        }
    }
    Vec::new()
}
