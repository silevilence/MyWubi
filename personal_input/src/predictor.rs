//! Replaceable one-slot prediction queue, shared by the two platform adapters.
use crate::{learning, store::Store};
use core_engine::assistance::{
    fusion::{Answer, Lane},
    PredictionResponse, ProposalResponse, RequestKey, ScoreRequest, Unavailable, PROTOCOL_VERSION,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    time::{Instant, SystemTime},
};
#[derive(Default, Clone, serde::Serialize)]
pub struct Timing {
    pub cached: bool,
    pub queue_us: u64,
    pub check_us: u64,
    pub lock_us: u64,
    pub load_us: u64,
    pub validate_us: u64,
    pub index_us: u64,
    pub lookup_us: u64,
}

fn micros(start: Instant) -> u64 {
    start.elapsed().as_micros() as u64
}

#[derive(PartialEq, Eq)]
struct Stamp {
    model: (SystemTime, u64),
    snapshot: Option<(SystemTime, u64)>,
    revision: Option<[u8; 32]>,
}
impl Stamp {
    fn read(root: &Path) -> std::io::Result<Self> {
        use std::io::{ErrorKind, Read};
        let metadata = |name: &str| -> std::io::Result<_> {
            let meta = root.join(name).metadata()?;
            Ok((meta.modified()?, meta.len()))
        };
        let model = metadata("model.json")?;
        let snapshot = match metadata("snapshot.json") {
            Ok(s) => Some(s),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let revision = match std::fs::File::open(root.join("prediction.rev")) {
            Ok(mut file) => {
                let mut bytes = [0; 32];
                file.read_exact(&mut bytes)?;
                Some(bytes)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(Self {
            model,
            snapshot,
            revision,
        })
    }
}
struct Resident {
    retired: AtomicBool,
    root: PathBuf,
    stamp: Stamp,
    index: learning::IndexedModel,
}
/// Preview and keyboard share immutable knowledge, never requests or results.
/// Only one profile is retained. No filesystem work runs under this mutex.
static RESIDENT: Mutex<Option<Arc<Resident>>> = Mutex::new(None);
pub(crate) fn evict(root: &Path) {
    if let Ok(mut slot) = RESIDENT.lock() {
        if let Some(model) = slot.as_ref().filter(|m| m.root == root) {
            model.retired.store(true, Ordering::Release);
            *slot = None;
        }
    }
}
fn cached(root: &Path, stamp: &Stamp) -> Option<Arc<Resident>> {
    RESIDENT
        .lock()
        .ok()?
        .as_ref()
        .filter(|m| m.root == root && m.stamp == *stamp)
        .cloned()
}

fn resident(store: &Store, timing: &mut Timing) -> crate::Result<Arc<Resident>> {
    let start = Instant::now();
    let probe = Stamp::read(&store.root);
    timing.check_us = micros(start);
    let stamp = probe.inspect_err(|_| evict(&store.root))?;
    if let Some(model) = cached(&store.root, &stamp) {
        timing.cached = true;
        return Ok(model);
    }
    let start = Instant::now();
    let _guard = store.lock()?;
    timing.lock_us = micros(start);
    // A concurrent warmup, training run or rollback may have finished while waiting.
    let stamp = Stamp::read(&store.root)?;
    if let Some(model) = cached(&store.root, &stamp) {
        timing.cached = true;
        return Ok(model);
    }
    evict(&store.root);
    let start = Instant::now();
    let loaded = learning::read_model(&store.root.join("model.json"));
    timing.load_us = micros(start);
    let model = loaded?;
    let start = Instant::now();
    let validated = store
        .load_locked()
        .and_then(|snapshot| learning::validate(model, &snapshot));
    timing.validate_us = micros(start);
    let model = validated?;
    let start = Instant::now();
    let index = learning::IndexedModel::new(model);
    timing.index_us = micros(start);
    let value = Arc::new(Resident {
        retired: AtomicBool::new(false),
        root: store.root.clone(),
        stamp,
        index,
    });
    *RESIDENT
        .lock()
        .map_err(|_| crate::Error::Invalid("个人模型缓存不可用"))? = Some(value.clone());
    Ok(value)
}

pub fn warm(root: PathBuf) -> crate::Result<()> {
    resident(&Store::new(root), &mut Timing::default()).map(drop)
}

struct Job {
    submitted: Instant,
    root: PathBuf,
    request: ScoreRequest,
    right: Option<String>,
    minimum: u8,
}
pub struct Completed {
    key: RequestKey,
    model: Option<std::sync::Weak<Resident>>,
    pub result: Result<PredictionResponse, Unavailable>,
    pub neural_peak: Option<f32>,
    pub timing: Timing,
}
#[derive(Default)]
struct State {
    job: Option<Job>,
    key: Option<RequestKey>,
    result: Option<Completed>,
    closed: bool,
    version: Option<String>,
}
pub struct Predictor {
    shared: Arc<(Mutex<State>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Each consumer owns two independent latest-request slots. The underlying
/// immutable index (including the network) is shared across consumers.
#[derive(Default)]
pub struct Queues {
    ngram: OnceLock<Option<Predictor>>,
    neural: OnceLock<Option<Predictor>>,
}
impl Queues {
    /// Enqueue the outstanding personal lanes. Each slot deduplicates timer ticks by request key.
    pub fn submit_pending(
        &self,
        session: &core_engine::session::Session,
        request: &ScoreRequest,
    ) -> Vec<Answer> {
        let mut failed = Vec::new();
        for &lane in session
            .pending_lanes()
            .iter()
            .filter(|lane| matches!(lane, Lane::Ngram | Lane::Neural))
        {
            let Some(worker) = self.get(lane) else {
                failed.push(Answer::failed(lane, Unavailable::Load));
                continue;
            };
            if worker.has_request(request.key) {
                continue;
            }
            if let Some(root) = session.personal_store_path() {
                worker.submit(
                    root,
                    request.clone(),
                    session.personal_right().map(str::to_owned),
                );
            } else {
                failed.push(Answer::failed(lane, Unavailable::Load));
            }
        }
        failed
    }
    /// Drain completed answers for this request only, without waiting on a worker.
    pub fn ready(&self, session: &core_engine::session::Session, key: RequestKey) -> Vec<Answer> {
        session
            .pending_lanes()
            .iter()
            .filter_map(|&lane| {
                let done = self.get(lane)?.take_timed(key)?;
                Some(Answer {
                    lane,
                    result: done.result,
                    neural_peak: done.neural_peak,
                })
            })
            .collect()
    }

    /// Start a personal lane on first use. Other sources have no local worker.
    pub fn get(&self, lane: Lane) -> Option<&Predictor> {
        let slot = match lane {
            Lane::Ngram => &self.ngram,
            Lane::Neural => &self.neural,
            _ => return None,
        };
        slot.get_or_init(|| Predictor::spawn(lane).ok()).as_ref()
    }
    /// Cancel queued work without releasing the worker threads.
    pub fn invalidate(&self) {
        for slot in [&self.ngram, &self.neural] {
            if let Some(Some(worker)) = slot.get() {
                worker.invalidate();
            }
        }
    }
    /// The personal model version attached to this particular visible query.
    pub fn version(&self, query: core_engine::candidates::QueryRevision) -> Option<String> {
        [&self.ngram, &self.neural]
            .into_iter()
            .find_map(|slot| slot.get()?.as_ref()?.version_for(query))
    }

    /// Signal shutdown immediately on Android's UI thread. An in-progress
    /// store read can finish off-thread but cannot publish to a new owner.
    pub fn close_async(self) {
        for slot in [self.ngram, self.neural] {
            if let Some(mut worker) = slot.into_inner().flatten() {
                // Drop still closes the queue and wakes the worker, without joining.
                drop(worker.thread.take());
            }
        }
    }
}
impl Predictor {
    fn has_request(&self, key: RequestKey) -> bool {
        self.shared
            .0
            .lock()
            .is_ok_and(|state| state.key == Some(key))
    }

    fn version_for(&self, query: core_engine::candidates::QueryRevision) -> Option<String> {
        let state = self.shared.0.lock().ok()?;
        (state.key?.query == query)
            .then(|| state.version.clone())
            .flatten()
    }

    pub fn new() -> std::io::Result<Self> {
        Self::spawn(Lane::Ngram)
    }
    fn spawn(lane: Lane) -> std::io::Result<Self> {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name(format!("personal-{lane:?}"))
            .spawn(move || loop {
                let job = {
                    let Ok(mut s) = worker.0.lock() else { return };
                    while s.job.is_none() && !s.closed {
                        let Ok(next) = worker.1.wait(s) else { return };
                        s = next;
                    }
                    if s.closed {
                        return;
                    }
                    s.job.take()
                };
                let Some(job) = job else { continue };
                let mut timing = Timing {
                    queue_us: micros(job.submitted),
                    ..Timing::default()
                };
                let mut current = None;
                let mut neural_peak = None;
                let result = (|| {
                    let right = job.right.ok_or(Unavailable::Capability)?;
                    let model = resident(&Store::new(job.root), &mut timing)
                        .map_err(|_| Unavailable::MissingModel)?;
                    current = Some(Arc::downgrade(&model));
                    let start = Instant::now();
                    let words = if lane == Lane::Neural {
                        let network = model.index.network().ok_or(Unavailable::MissingModel)?;
                        let (words, peak) =
                            network.proposals(&job.request.prefix, &right, job.minimum);
                        neural_peak = peak;
                        words
                    } else {
                        model
                            .index
                            .predict(&job.request.prefix, &right, job.minimum)
                    };
                    timing.lookup_us = micros(start);
                    Ok(PredictionResponse::Proposed(ProposalResponse {
                        protocol: PROTOCOL_VERSION,
                        key: job.request.key,
                        words,
                    }))
                })();
                if let Ok(mut s) = worker.0.lock() {
                    if s.key == Some(job.request.key) {
                        s.result = Some(Completed {
                            key: job.request.key,
                            result,
                            neural_peak,
                            timing,
                            model: current,
                        });
                    }
                }
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }
    pub fn submit(&self, root: PathBuf, request: ScoreRequest, right: Option<String>) {
        self.submit_filtered(root, request, right, 0);
    }
    pub fn submit_filtered(
        &self,
        root: PathBuf,
        request: ScoreRequest,
        right: Option<String>,
        minimum: u8,
    ) {
        if let Ok(mut s) = self.shared.0.lock() {
            if s.key == Some(request.key) {
                return;
            }
            s.key = Some(request.key);
            s.result = None;
            s.version = None;
            s.job = Some(Job {
                submitted: Instant::now(),
                root,
                request,
                right,
                minimum,
            });
            self.shared.1.notify_one();
        }
    }
    pub fn take(&self, key: RequestKey) -> Option<Result<PredictionResponse, Unavailable>> {
        self.take_timed(key).map(|done| done.result)
    }
    pub fn take_timed(&self, key: RequestKey) -> Option<Completed> {
        let mut s = self.shared.0.lock().ok()?;
        if s.result.as_ref()?.key != key {
            return None;
        }
        let mut done = s.result.take()?;
        if let Some(model) = done.model.as_ref() {
            if let Some(active) = model
                .upgrade()
                .filter(|m| !m.retired.load(Ordering::Acquire))
            {
                s.version = Some(active.index.version().to_owned());
            } else {
                done.result = Err(Unavailable::Cancelled);
            }
        }
        Some(done)
    }
    pub fn invalidate(&self) {
        if let Ok(mut s) = self.shared.0.lock() {
            s.key = None;
            s.job = None;
            s.result = None;
        }
    }
    pub fn version(&self) -> Option<String> {
        self.shared.0.lock().ok()?.version.clone()
    }
}
impl Drop for Predictor {
    fn drop(&mut self) {
        if let Ok(mut s) = self.shared.0.lock() {
            s.closed = true;
            s.job = None;
        }
        self.shared.1.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
