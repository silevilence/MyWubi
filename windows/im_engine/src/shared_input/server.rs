use super::*;
use arc_swap::ArcSwap;
use model_ipc::session_pipe::Endpoint;
use std::{cell::Cell, sync::Arc, thread};

const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Peer {
    channel: Channel,
    runtime: Arc<ArcSwap<crate::RuntimeSnapshot>>,
    input: InputSession,
    candidates: Arc<ArcSwap<CandidateData>>,
    revision: Cell<Option<u64>>,
}
impl Peer {
    fn reply(&self, handled: bool, previous: Option<&Arc<CandidateData>>) -> io::Result<()> {
        let candidates = self.candidates.load_full();
        let config_revision = self.input.revision();
        let config = (self.revision.replace(Some(config_revision)) != Some(config_revision))
            .then(|| Box::new(self.input.config()));
        let view_changed = previous.is_none_or(|old| !Arc::ptr_eq(&candidates, old));
        send(
            &self.channel,
            &Response::Done {
                handled,
                state: State::read(&self.input),
                candidates: view_changed.then(|| Box::new((*candidates).clone())),
                config,
            },
            IO_TIMEOUT,
        )
    }
    fn run(&self, cmd: Command, depth: u8) -> io::Result<()> {
        if depth >= 12 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let before = self.candidates.load_full();
        let mut broken = false;
        let handled = cmd.apply(&self.input, &self.runtime.load(), |op| {
            let result = (|| -> io::Result<_> {
                send(
                    &self.channel,
                    &Response::Edit(op.clone(), State::read(&self.input)),
                    IO_TIMEOUT,
                )?;
                loop {
                    match receive(&self.channel, IO_TIMEOUT)? {
                        Request::Edited(answer) => return Ok(answer),
                        // Host edits may enter TSF synchronously on the same apartment.
                        Request::Command(nested) => self.run(nested, depth + 1)?,
                    }
                }
            })();
            match result {
                Ok(answer) => answer.map_err(|retry_safe| SessionEditError {
                    message: "宿主编辑未完成".into(),
                    text_committed: !retry_safe,
                }),
                Err(_) => {
                    broken = true;
                    Err(SessionEditError {
                        message: "宿主已断开".into(),
                        text_committed: true,
                    })
                }
            }
        });
        if broken {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.reply(handled, Some(&before))
    }
    pub(super) fn serve(
        channel: Channel,
        runtime: Arc<ArcSwap<crate::RuntimeSnapshot>>,
    ) -> io::Result<()> {
        let candidates = Arc::new(ArcSwap::from_pointee(CandidateData::default()));
        let input = InputSession::from_snapshot(&runtime.load(), candidates.clone());
        let peer = Self {
            channel,
            runtime,
            input,
            candidates,
            revision: Cell::new(None),
        };
        peer.reply(true, None)?;
        loop {
            let bytes = peer.channel.wait_for_request()?;
            let Request::Command(cmd) = serde_json::from_slice(&bytes)? else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            peer.run(cmd, 0)?;
        }
    }
}

pub(super) fn start_runtime() -> Arc<ArcSwap<crate::RuntimeSnapshot>> {
    use core_engine::runtime::LoadPolicy;
    let result = crate::load_with_policy(LoadPolicy::StartupMain);
    let stage_expressions = result.is_ok();
    let main = result.unwrap_or_else(crate::fallback_runtime_snapshot);
    let runtime = Arc::new(ArcSwap::from_pointee(main));
    crate::reload::spawn(runtime.clone());
    if stage_expressions {
        let initial = runtime.load_full();
        let target = runtime.clone();
        thread::spawn(move || {
            if let Some(dir) = crate::dll_directory() {
                let app =
                    tip_manager::runtime_package::application_directory(std::path::Path::new(&dir));
                if initial.config_path != app.join("config.toml") {
                    core_engine::config_path::prepare_expression_bundle(&initial.config_path, &app);
                }
            }
            let complete = initial.with_expression_resources();
            target.rcu(|current| {
                if initial.revision != current.revision {
                    return current.clone();
                }
                let mut next = complete.clone();
                next.config = current.config.clone();
                Arc::new(next)
            });
        });
    }
    runtime
}

/// Headless mode of the versioned settings executable. The listener wins the
/// single-instance race before any dictionaries are read.
pub fn serve() -> io::Result<()> {
    let endpoint = Endpoint::new(&std::env::current_exe()?)?;
    let mut listener = endpoint.listen(true)?;
    let runtime = start_runtime();
    log::info!(
        "[input service] ready pid={} revision={}",
        std::process::id(),
        runtime.load().revision
    );
    let peers = Arc::new(());
    let mut last_active = Instant::now();
    loop {
        match listener.ready() {
            Ok(false) => {
                if Arc::strong_count(&peers) > 1 {
                    last_active = Instant::now();
                }
                if last_active.elapsed() >= Duration::from_secs(60) {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
            ready => {
                let next = endpoint.listen(false)?;
                let incoming = std::mem::replace(&mut listener, next);
                if ready.is_err() || Arc::strong_count(&peers) > 128 {
                    continue;
                }
                let Ok(channel) = incoming.accept(&endpoint) else {
                    continue;
                };
                let lease = peers.clone();
                let runtime = runtime.clone();
                last_active = Instant::now();
                thread::Builder::new()
                    .name("MyWubi input session".into())
                    .spawn(move || {
                        let _lease = lease;
                        let _ = Peer::serve(channel, runtime);
                    })?;
            }
        }
    }
}
