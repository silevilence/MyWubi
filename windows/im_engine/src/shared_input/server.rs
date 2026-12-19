use super::*;
use arc_swap::ArcSwap;
use model_ipc::session_pipe::Endpoint;
use std::{cell::Cell, sync::Arc, thread};

const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Peer {
    channel: Channel,
    snapshot: Arc<crate::RuntimeSnapshot>,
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
        let handled = cmd.apply(&self.input, &self.snapshot, |op| {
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
    #[cfg(test)]
    pub(super) fn serve(
        channel: Channel,
        runtime: Arc<ArcSwap<crate::RuntimeSnapshot>>,
    ) -> io::Result<()> {
        Self::serve_managed(channel, runtime, &parking_lot::Mutex::new(0))
    }
    fn serve_managed(
        channel: Channel,
        runtime: Arc<ArcSwap<crate::RuntimeSnapshot>>,
        restarts: &parking_lot::Mutex<u64>,
    ) -> io::Result<()> {
        // Sample the restart epoch and resource pointer together. Never hold the
        // lock during a file read, document edit or nested frontend callback.
        let current = || {
            let generation = restarts.lock();
            (*generation, runtime.load_full())
        };
        let (mut generation, snapshot) = current();
        let candidates = Arc::new(ArcSwap::from_pointee(CandidateData::default()));
        let input = InputSession::from_snapshot(&snapshot, candidates.clone());
        let mut peer = Self {
            channel,
            snapshot,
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
            let (next, snapshot) = current();
            if next == generation {
                peer.snapshot = snapshot;
            } else if peer.input.ready_for_upgrade() {
                let gate = peer.input.chinese();
                peer.snapshot = snapshot;
                peer.input = InputSession::from_snapshot(&peer.snapshot, peer.candidates.clone());
                peer.input.set_chinese(gate, |_| Ok::<_, &str>(None));
                peer.revision.set(None);
                generation = next;
            }
            // An active old-generation session, including nested Reload commands,
            // keeps its old resources until the host finishes the current word.
            peer.run(cmd, 0)?;
        }
    }
}

pub(super) fn start_runtime(host: crate::InputHost) -> Arc<ArcSwap<crate::RuntimeSnapshot>> {
    use core_engine::runtime::LoadPolicy;
    let started = Instant::now();
    let (main, system) = match crate::load_with_system(LoadPolicy::StartupMain, host) {
        Ok((main, system)) => (main, Some(system)),
        Err(err) => (crate::fallback_runtime_snapshot(err), None),
    };
    let runtime = Arc::new(ArcSwap::from_pointee(main));
    log::info!("[input service] main ready after {:?}", started.elapsed());
    let initial = runtime.load_full();
    crate::reload::spawn(runtime.clone(), host);
    let weak_runtime = Arc::downgrade(&runtime);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(30));
        let Some(current) = weak_runtime.upgrade() else {
            break;
        };
        let snapshot = current.load_full();
        if snapshot.config.frequency.rank {
            if let Err(error) = snapshot.refresh_ranked_prefixes() {
                log::warn!("刷新词频索引失败，继续使用当前排序：{error}");
            }
        }
    });
    if let Some(system) = system {
        let target = runtime.clone();
        thread::spawn(move || {
            if let Err(error) = initial.refresh_ranked_prefixes() {
                log::warn!("初次构建词频索引失败：{error}");
            }
            if let Some(dir) =
                crate::dll_directory().filter(|_| host == crate::InputHost::DesktopService)
            {
                let app =
                    tip_manager::runtime_package::application_directory(std::path::Path::new(&dir));
                if initial.config_path != app.join("config.toml") {
                    core_engine::config_path::prepare_expression_bundle(&initial.config_path, &app);
                }
            }
            let complete =
                initial.with_background_resources(&system, core_engine::BehaviorProfile::LegacyV1);
            target.rcu(|current| {
                if initial.revision != current.revision {
                    return current.clone();
                }
                let mut next = complete.clone();
                next.config = current.config.clone();
                Arc::new(next)
            });
            log::info!(
                "[input service] auxiliary loading finished after {:?}",
                started.elapsed()
            );
        });
    }
    runtime
}

fn reload_runtime(
    restart_sessions: bool,
    runtime: &ArcSwap<crate::RuntimeSnapshot>,
    restarts: &parking_lot::Mutex<u64>,
) -> Result<(), String> {
    loop {
        let old = runtime.load_full();
        // Resolving a fresh installation path can provision bundled resources and
        // wake the file watcher during our compare-and-swap. Reload the already
        // resolved configuration without writing to the watched directories.
        let path = old.config_path.clone();
        let config = core_engine::Config::load(&path).map_err(|error| error.to_string())?;
        let new = core_engine::runtime::RuntimeBuilder::build(
            path,
            config,
            core_engine::BehaviorProfile::LegacyV1,
            core_engine::runtime::LoadPolicy::Reload,
        )
        .map_err(|error| error.message)?;
        crate::config_path::prepare_search_access(&new);
        new.refresh_ranked_prefixes()?;
        // A settings save during the build takes priority. Read the new files before retrying.
        let mut generation = restarts.lock();
        if Arc::ptr_eq(&runtime.compare_and_swap(&old, Arc::new(new)), &old) {
            if restart_sessions {
                *generation += 1;
                log::info!("[input service] engine restarted");
            } else {
                log::info!("[input service] dictionary reloaded");
            }
            return Ok(());
        }
    }
}

/// Resident desktop mode of the versioned settings executable. The listener wins the
/// single-instance race before any dictionaries are read.
pub fn serve() -> io::Result<()> {
    let endpoint = Endpoint::new(&std::env::current_exe()?)?;
    let mut listener = endpoint.listen(true)?;
    let runtime = start_runtime(crate::InputHost::DesktopService);
    log::info!(
        "[input service] ready pid={} revision={}",
        std::process::id(),
        runtime.load().revision
    );
    let restarts = Arc::new(parking_lot::Mutex::new(0));
    let tray = super::tray::start()
        .map(|commands| {
            let runtime = runtime.clone();
            let restarts = restarts.clone();
            thread::Builder::new()
                .name("MyWubi engine restart".into())
                .spawn(move || {
                    while let Ok(event) = commands.recv() {
                        let (restart_sessions, reply) = match event {
                            super::tray::Event::Reload(reply) => (false, reply),
                            super::tray::Event::Restart(reply) => (true, reply),
                        };
                        let result = reload_runtime(restart_sessions, &runtime, &restarts);
                        if let Err(error) = &result {
                            log::warn!("[input service] restart failed: {error}");
                        }
                        let _ = reply.send(result);
                    }
                })
        })
        .transpose()?;
    let peers = Arc::new(());
    let mut last_active = Instant::now();
    loop {
        match listener.ready() {
            Ok(false) => {
                if Arc::strong_count(&peers) > 1 {
                    last_active = Instant::now();
                }
                if tray.as_ref().is_none_or(|worker| worker.is_finished())
                    && last_active.elapsed() >= Duration::from_secs(60)
                {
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
                let restarts = restarts.clone();
                let runtime = runtime.clone();
                last_active = Instant::now();
                thread::Builder::new()
                    .name("MyWubi input session".into())
                    .spawn(move || {
                        let _lease = lease;
                        let _ = Peer::serve_managed(channel, runtime, &restarts);
                    })?;
            }
        }
    }
}
