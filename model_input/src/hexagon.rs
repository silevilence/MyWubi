//! Private subprocess for Snapdragon GGUF inference. Only the APK's pinned
//! b11429 worker can register a backend; model packages contain data only.
use crate::package::{self, ValidatedPackage};
use core_engine::assistance::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    io::{BufRead, BufReader, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};

struct Runtime {
    lib: PathBuf,
    dsp: PathBuf,
    identity: String,
}
static RUNTIME: OnceLock<Runtime> = OnceLock::new();
pub fn configure(lib: String, dsp: String, identity: String) {
    let _ = RUNTIME.set(Runtime {
        lib: lib.into(),
        dsp: dsp.into(),
        identity,
    });
}
pub fn identity() -> Option<&'static str> {
    RUNTIME.get().map(|r| r.identity.as_str())
}

#[derive(Serialize, Deserialize)]
enum Op {
    Load(PathBuf, u8),
    Reset,
    Warmup,
    Score(ScoreRequest),
    Propose(ProposalRequest),
}
#[derive(Serialize, Deserialize)]
struct Reply {
    result: Result<Value, Unavailable>,
    batches: u64,
}

pub struct Worker {
    child: Child,
    pipe: BufReader<UnixStream>,
    caps: Capabilities,
    pub batches: Arc<AtomicU64>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Worker {
    pub fn load(package: &ValidatedPackage, threads: u8) -> Result<Self, String> {
        let runtime = RUNTIME.get().ok_or("GGUF_CPU_ONLY")?;
        let (parent, child) = UnixStream::pair().map_err(|_| "HEXAGON_LOAD")?;
        parent
            .set_read_timeout(Some(Duration::from_secs(15)))
            .map_err(|_| "HEXAGON_LOAD")?;
        let output = child.try_clone().map_err(|_| "HEXAGON_LOAD")?;
        let child = Command::new(runtime.lib.join("libmywubi_hexagon_worker.so"))
            // FastRPC's public AIDL service uses the system Binder client.
            // Loading the vendor Binder first sends the wrong transaction format.
            .env(
                "LD_LIBRARY_PATH",
                format!("{}:/system/lib64:/vendor/lib64", runtime.lib.display()),
            )
            .env("ADSP_LIBRARY_PATH", &runtime.dsp)
            .env("DSP_LIBRARY_PATH", &runtime.dsp)
            .env("GGML_HEXAGON_PROFILE", "1")
            .env("GGML_HEXAGON_ARCH", "81")
            .stdin(Stdio::from(OwnedFd::from(child)))
            .stdout(Stdio::from(OwnedFd::from(output)))
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "HEXAGON_LOAD")?;
        let mut worker = Self {
            child,
            pipe: BufReader::new(parent),
            caps: package.manifest.capabilities.clone(),
            batches: Arc::default(),
        };
        let mut status = String::new();
        worker
            .pipe
            .read_line(&mut status)
            .map_err(|_| "HEXAGON_LOAD")?;
        match status.trim_end() {
            "READY" => {}
            "HEXAGON_ACCESS" => return Err("HEXAGON_ACCESS".into()),
            _ => return Err("HEXAGON_LOAD".into()),
        }
        worker
            .exchange::<()>(
                Op::Load(package.root.clone(), threads),
                Duration::from_secs(45),
            )
            .map_err(|e| format!("HEXAGON_LOAD: {e}"))?;
        Ok(worker)
    }
    fn exchange<T: DeserializeOwned>(
        &mut self,
        op: Op,
        budget: Duration,
    ) -> Result<T, Unavailable> {
        if budget.is_zero() {
            return Err(Unavailable::Timeout);
        }
        let socket = self.pipe.get_ref();
        // An in-flight DSP batch cannot be interrupted. The scorer applies the
        // prediction deadline itself. Give it time to return its timeout and
        // profiling counters so a slow first batch doesn't kill the next trial.
        let timeout = Some(budget + Duration::from_secs(3));
        socket
            .set_read_timeout(timeout)
            .map_err(|_| Unavailable::Inference)?;
        socket
            .set_write_timeout(timeout)
            .map_err(|_| Unavailable::Inference)?;
        let mut writer = socket;
        let mut frame = serde_json::to_vec(&(op, budget.as_millis() as u64))
            .map_err(|_| Unavailable::Protocol)?;
        frame.push(b'\n');
        writer
            .write_all(&frame)
            .map_err(|_| Unavailable::Inference)?;
        let mut line = String::new();
        if !matches!(self.pipe.read_line(&mut line), Ok(n) if n > 0) {
            // A late response cannot be paired with a subsequent request.
            let _ = self.child.kill();
            return Err(Unavailable::Inference);
        }
        let reply: Reply = serde_json::from_str(&line).map_err(|_| Unavailable::Inference)?;
        self.batches.fetch_add(reply.batches, Ordering::Relaxed);
        serde_json::from_value(reply.result?).map_err(|_| Unavailable::Protocol)
    }
}

impl ModelBackend for Worker {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn reset(&mut self) {
        let _ = self.exchange::<()>(Op::Reset, Duration::from_secs(1));
    }
    fn warmup(&mut self, control: &ComputeControl) -> Result<(), Unavailable> {
        control.check()?;
        self.exchange(
            Op::Warmup,
            control.deadline.saturating_duration_since(Instant::now()),
        )
    }
    fn score(
        &mut self,
        request: &ScoreRequest,
        control: &ComputeControl,
    ) -> Result<ScoreResponse, Unavailable> {
        control.check()?;
        self.exchange(
            Op::Score(request.clone()),
            control.deadline.saturating_duration_since(Instant::now()),
        )
    }
    fn propose(
        &mut self,
        request: &ProposalRequest,
        control: &ComputeControl,
    ) -> Result<Vec<String>, Unavailable> {
        control.check()?;
        self.exchange(
            Op::Propose(request.clone()),
            control.deadline.saturating_duration_since(Instant::now()),
        )
    }
}

/// # Safety
/// The caller keeps the ABI-matched Hexagon registry and counter loaded for
/// the lifetime of this standalone, single-session process.
pub unsafe fn serve(reg: *mut c_void, count: extern "C" fn() -> u64) -> Result<(), Unavailable> {
    unsafe extern "C" {
        fn ggml_backend_register(reg: *mut c_void);
    }
    crate::llama::initialize()?;
    unsafe {
        ggml_backend_register(reg);
    }
    let index = llama_cpp_2::list_llama_ggml_backend_devices()
        .into_iter()
        .find(|d| d.backend == "HTP" && d.name.starts_with("HTP"))
        .ok_or(Unavailable::Capability)?
        .index;
    let mut model: Option<Box<dyn ModelBackend>> = None;
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let (op, ms): (Op, u64) = serde_json::from_str(&line.map_err(|_| Unavailable::Protocol)?)
            .map_err(|_| Unavailable::Protocol)?;
        let control = ComputeControl {
            deadline: Instant::now() + Duration::from_millis(ms.min(45000)),
            cancellation: Default::default(),
        };
        let before = count();
        let prediction = matches!(op, Op::Score(_) | Op::Propose(_));
        let result = (|| {
            if let Op::Load(root, threads) = op {
                let package = crate::compatibility::check(&root)
                    .map_err(|_| Unavailable::UnsupportedModel)?;
                model = Some(package::load_on_device(&package, threads, Some(index))?);
                return Ok(Value::Null);
            }
            let backend = model.as_mut().ok_or(Unavailable::Load)?;
            match op {
                Op::Warmup => backend.warmup(&control).map(|()| Value::Null),
                Op::Reset => {
                    backend.reset();
                    Ok(Value::Null)
                }
                Op::Score(r) => backend.score(&r, &control).map(|v| json!(v)),
                Op::Propose(r) => backend.propose(&r, &control).map(|v| json!(v)),
                Op::Load(..) => Err(Unavailable::Protocol),
            }
        })();
        let batches = count() - before;
        // A device selection alone does not prove that any of this prediction
        // executed on the DSP. Only accept candidates with completed DSP work.
        let result = if prediction && result.is_ok() && batches == 0 {
            Err(Unavailable::Inference)
        } else {
            result
        };
        serde_json::to_writer(&mut output, &Reply { result, batches })
            .map_err(|_| Unavailable::Protocol)?;
        output
            .write_all(b"\n")
            .and_then(|_| output.flush())
            .map_err(|_| Unavailable::Protocol)?;
    }
    Ok(())
}
