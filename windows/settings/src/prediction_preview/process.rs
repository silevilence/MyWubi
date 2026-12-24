//! A disposable model-worker connected only to the settings background task.
use core_engine::{
    assistance::{PredictionResponse, RequestKey, ScoreRequest, Unavailable},
    config::ModelLoading,
    Config,
};
use model_input::service::Command;
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdin, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(super) struct Process {
    child: Child,
    input: Option<ChildStdin>,
    replies: mpsc::Receiver<Value>,
}
impl Process {
    pub fn prepare(path: &Path, config: &Config, cancel: &AtomicBool) -> Result<Self, String> {
        let executable = crate::model_catalog::selected_worker(path, config)?;
        let mut command = std::process::Command::new(&executable);
        command
            .current_dir(executable.parent().ok_or("组件路径无效")?)
            .args(["--trial", "--prediction-preview"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let mut child = command.spawn().map_err(|_| "无法启动模型测试进程")?;
        let (tx, replies) = mpsc::channel();
        let input = child.stdin.take();
        let mut process = Self {
            child,
            input,
            replies,
        };
        let output = process.child.stdout.take().ok_or("测试进程没有输出通道")?;
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(reply) = serde_json::from_str(&line) else {
                    break;
                };
                if tx.send(reply).is_err() {
                    break;
                }
            }
        });
        process.setup(
            Command::Configure {
                root: core_engine::config_path::model_store_path(path),
                config: config.prediction.for_recall(),
            },
            cancel,
        )?;
        if config.prediction.loading == ModelLoading::PreloadKeep {
            let until = Instant::now() + Duration::from_secs(60);
            loop {
                let phase = process.setup(Command::Status, cancel)?;
                if phase == "Ready" {
                    break;
                }
                if phase.is_object() || phase == "Paused" {
                    return Err("模型预热失败".into());
                }
                if Instant::now() >= until {
                    return Err("模型预热超时".into());
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        }
        Ok(process)
    }

    fn send(&mut self, command: Command) -> Result<(), Unavailable> {
        let input = self.input.as_mut().ok_or(Unavailable::Load)?;
        let mut data = serde_json::to_vec(&command).map_err(|_| Unavailable::Protocol)?;
        data.push(b'\n');
        input
            .write_all(&data)
            .and_then(|_| input.flush())
            .map_err(|_| Unavailable::Load)
    }

    fn setup(&mut self, command: Command, cancel: &AtomicBool) -> Result<Value, String> {
        self.send(command).map_err(|_| "无法配置测试进程")?;
        let until = Instant::now() + Duration::from_secs(4);
        while Instant::now() < until && !cancel.load(Ordering::Acquire) {
            match self.replies.recv_timeout(Duration::from_millis(50)) {
                Ok(mut reply) if reply["ok"] == true => return Ok(reply["value"].take()),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                _ => break,
            }
        }
        Err("测试进程未就绪，请检查推理组件版本".into())
    }

    pub fn submit(&mut self, request: ScoreRequest) -> Result<(), Unavailable> {
        self.send(Command::Submit { request })
    }

    // The first null reply acknowledges submission. Subsequent null replies
    // mean inference is still running. Never block delivery from another lane.
    pub fn poll(&mut self, key: RequestKey) -> Option<Result<PredictionResponse, Unavailable>> {
        let mut reply = match self.replies.try_recv() {
            Ok(reply) if reply["ok"] == true => reply,
            Err(mpsc::TryRecvError::Empty) => return None,
            _ => return Some(Err(Unavailable::Inference)),
        };
        if reply["value"].is_null() {
            return self.send(Command::Poll { key }).err().map(Err);
        }
        Some(serde_json::from_value(reply["value"].take()).unwrap_or(Err(Unavailable::Protocol)))
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.input.take();
        let until = Instant::now() + Duration::from_millis(150);
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // A cancelled cold model load can still be running. Only reap our child.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
