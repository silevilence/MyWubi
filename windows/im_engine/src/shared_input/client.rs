use super::*;
use crate::candidate_data::ThemeSnapshot;
use arc_swap::{ArcSwap, ArcSwapOption};
use model_ipc::session_pipe::Endpoint;
use parking_lot::{Mutex, ReentrantMutex};
use std::sync::atomic::AtomicUsize;
use std::{
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Once,
    },
    thread,
};

const KEY_TIMEOUT: Duration = Duration::from_millis(120);
const RANK_SAVE_TIMEOUT: Duration = Duration::from_secs(5);

fn response_timeout(cmd: &Command, view: &CandidateData) -> Duration {
    use crate::candidate_data::{rank_confirmation_control, RANK_PAGE_SIZE, RANK_SLOT};
    let Some(menu) = view.rank_menu else {
        return KEY_TIMEOUT;
    };
    let control = match *cmd {
        Command::Choose(_, id) => Some(id),
        Command::Palette(vk, true) => rank_confirmation_control(menu, vk),
        _ => None,
    };
    // Confirming a rank writes the user dictionary and rebuilds the active table.
    if control.is_some_and(|id| {
        (RANK_SLOT..RANK_SLOT + RANK_PAGE_SIZE).contains(&id)
            && view.controls.iter().any(|control| control.id == id)
    }) {
        RANK_SAVE_TIMEOUT
    } else {
        KEY_TIMEOUT
    }
}

#[cfg(test)]
#[test]
fn only_confirming_a_displayed_rank_waits_for_dictionary_io() {
    use crate::candidate_data::{CandidateControl, RankMenu, CANCEL_RANK, RANK_SLOT};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let mut view = CandidateData {
        rank_menu: Some(RankMenu {
            candidate: 0,
            count: 1,
            rank: 1,
        }),
        controls: vec![CandidateControl {
            id: RANK_SLOT,
            label: "移到第 1 位".into(),
        }],
        ..Default::default()
    };
    for cmd in [
        Command::Choose(1, RANK_SLOT),
        Command::Palette(VK_RETURN.0, true),
        Command::Palette(VK_SPACE.0, true),
        Command::Palette(VK_1.0, true),
    ] {
        assert!(response_timeout(&cmd, &view) > KEY_TIMEOUT);
    }
    for cmd in [
        Command::Choose(1, CANCEL_RANK),
        Command::Palette(VK_SPACE.0, false),
        Command::Palette(VK_ESCAPE.0, true),
        Command::Palette(VK_DOWN.0, true),
        Command::Palette(VK_2.0, true),
        Command::Key(1, InputEvent::Backspace, None),
    ] {
        assert_eq!(response_timeout(&cmd, &view), KEY_TIMEOUT);
    }
    view.rank_menu = None;
    assert_eq!(
        response_timeout(&Command::Palette(VK_SPACE.0, true), &view),
        KEY_TIMEOUT
    );
}

type View = Arc<ArcSwap<CandidateData>>;
struct Connection {
    channel: Channel,
    // A nested COM callback may use this session while executing an edit.
    // Other threads must never interleave bytes on its connection.
    turn: ReentrantMutex<()>,
}
struct Connected {
    link: Arc<Connection>,
    first: Response,
}
#[derive(Default)]
struct SelectionTokens(Option<(u64, usize)>);

impl SelectionTokens {
    // Win32 sends the displayed token through WPARAM, even with a 64-bit engine.
    fn publish(&mut self, server: Option<u64>) -> Option<u64> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        self.0 = server.map(|token| {
            self.0
                .filter(|(old, _)| *old == token)
                .unwrap_or_else(|| (token, NEXT.fetch_add(1, Ordering::Relaxed)))
        });
        self.0.map(|(_, displayed)| displayed as u64)
    }
    fn resolve(&self, displayed: u64) -> Option<u64> {
        self.0
            .filter(|(_, local)| *local as u64 == displayed)
            .map(|(server, _)| server)
    }
}

#[cfg(test)]
#[test]
fn a_queued_click_cannot_select_from_a_restarted_engine() {
    let mut tokens = SelectionTokens::default();
    let stale = tokens.publish(Some(1)).unwrap();
    assert_eq!(tokens.publish(Some(1)), Some(stale));
    tokens.publish(None);
    let current = tokens.publish(Some(1)).unwrap();
    assert_eq!(tokens.resolve(stale), None);
    assert_eq!(tokens.resolve(current), Some(1));
}

struct Remote {
    tokens: Mutex<SelectionTokens>,
    link: ArcSwapOption<Connection>,
    pending: Mutex<Option<std::sync::mpsc::Receiver<io::Result<Connected>>>>,
    next_attempt: Mutex<Instant>,
    state: Mutex<State>,
    config: Mutex<Config>,
    cleanup: AtomicBool,
    candidates: View,
    helper: PathBuf,
}
fn launch(helper: &std::path::Path) -> io::Result<()> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CreateProcessW, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let app: Vec<u16> = helper.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut args: Vec<u16> = "\"settings.exe\" --input-engine\0".encode_utf16().collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // A long-lived service must not inherit any host handles, including redirected
    // pipes that an unrelated parent is waiting to reach EOF.
    unsafe {
        CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(args.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            None,
            &startup,
            &mut process,
        )?;
        let _ = CloseHandle(process.hThread);
        let _ = CloseHandle(process.hProcess);
    }
    Ok(())
}

fn connect(helper: PathBuf) -> io::Result<Connected> {
    let endpoint = Endpoint::new(&helper)?;
    let channel = match endpoint.connect() {
        Ok(pipe) => pipe,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound) || e.raw_os_error() == Some(231) => {
            if e.kind() == io::ErrorKind::NotFound {
                launch(&helper)?;
            }
            let until = Instant::now() + Duration::from_secs(15);
            loop {
                match endpoint.connect() {
                    Ok(pipe) => break pipe,
                    Err(e)
                        if Instant::now() < until
                            && (e.kind() == io::ErrorKind::NotFound
                                || e.raw_os_error() == Some(231)) =>
                    {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Err(e) => return Err(e),
    };
    let first = receive(&channel, Duration::from_secs(30))?;
    if !matches!(
        first,
        Response::Done {
            config: Some(_),
            ..
        }
    ) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Connected {
        link: Arc::new(Connection {
            channel,
            turn: ReentrantMutex::new(()),
        }),
        first,
    })
}
impl Remote {
    fn new(candidates: View, helper: PathBuf) -> Self {
        let this = Self {
            link: Default::default(),
            pending: Default::default(),
            tokens: Default::default(),
            next_attempt: Mutex::new(Instant::now()),
            state: Mutex::new(State {
                chinese: true,
                ..Default::default()
            }),
            config: Default::default(),
            cleanup: Default::default(),
            candidates,
            helper,
        };
        this.poll();
        this
    }
    fn apply(&self, response: Response) -> io::Result<bool> {
        let Response::Done {
            handled,
            state,
            candidates,
            config,
        } = response
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        *self.state.lock() = state;
        if let Some(config) = config {
            *self.config.lock() = *config;
        }
        if let Some(mut data) = candidates {
            data.selection_token = self.tokens.lock().publish(data.selection_token);
            data.theme = ThemeSnapshot::from_config(&self.config.lock());
            self.candidates.store(Arc::from(data));
        }
        Ok(handled)
    }
    fn poll(&self) {
        use std::sync::mpsc::{channel, TryRecvError};
        if self.link.load().is_some() {
            return;
        }
        let mut pending = self.pending.lock();
        if let Some(rx) = pending.as_ref() {
            match rx.try_recv() {
                Ok(Ok(done)) => {
                    let _ = self.apply(done.first);
                    self.link.store(Some(done.link));
                    *pending = None;
                    return;
                }
                Err(TryRecvError::Empty) => return,
                error => {
                    if let Ok(Err(failure)) = error {
                        log::debug!("[input service] connect: {failure}");
                    }
                    *pending = None;
                    *self.next_attempt.lock() = Instant::now() + Duration::from_secs(1);
                }
            }
        }
        if Instant::now() < *self.next_attempt.lock() {
            return;
        }
        let (tx, rx) = channel();
        let helper = self.helper.clone();
        if thread::Builder::new()
            .name("MyWubi input connection".into())
            .spawn(move || {
                let _ = tx.send(connect(helper));
            })
            .is_ok()
        {
            *pending = Some(rx);
        }
    }
    fn request<E: EditFailure>(
        &self,
        cmd: Command,
        mut edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        self.poll();
        let Some(link) = self.link.load_full() else {
            return false;
        };
        let Some(_turn) = link.turn.try_lock() else {
            return false;
        };
        let cmd = match cmd {
            Command::Choose(token, id) => match self.tokens.lock().resolve(token) {
                Some(server) => Command::Choose(server, id),
                None => return false,
            },
            Command::Rank(token, id) => match self.tokens.lock().resolve(token) {
                Some(server) => Command::Rank(server, id),
                None => return false,
            },
            other => other,
        };
        let mut edited = false;
        let timeout = response_timeout(&cmd, &self.candidates.load());
        let result = (|| {
            send(&link.channel, &Request::Command(cmd), KEY_TIMEOUT)?;
            loop {
                match receive(&link.channel, timeout)? {
                    Response::Edit(op, state) => {
                        *self.state.lock() = state;
                        // An unknown outcome must never cause a consumed key to be replayed.
                        edited = true;
                        let result = edit(&op).map_err(|e| e.retry_safe());
                        send(&link.channel, &Request::Edited(result), KEY_TIMEOUT)?;
                    }
                    done => return self.apply(done),
                }
            }
        })();
        match result {
            Ok(handled) => handled,
            Err(error) => {
                log::warn!("[input service] session disconnected: {error}");
                self.link.store(None);
                self.tokens.lock().publish(None);
                self.cleanup.store(true, Ordering::Release);
                *self.state.lock() = State::default();
                self.candidates
                    .store(Arc::new(CandidateData::hidden(ThemeSnapshot::from_config(
                        &self.config.lock(),
                    ))));
                edited
            }
        }
    }
}
type Local = (InputSession, Arc<ArcSwap<crate::RuntimeSnapshot>>);
enum Backend {
    Local(Arc<std::sync::OnceLock<Local>>),
    Remote(Box<Remote>),
}

#[cfg(test)]
pub(super) fn check_connection_failure(endpoint: &Endpoint, deliver_edit: bool) {
    let listener = endpoint.listen(true).unwrap();
    let channel = endpoint.connect().unwrap();
    assert!(listener.ready().unwrap());
    let peer = listener.accept(endpoint).unwrap();
    let server = thread::spawn(move || {
        let request: Request = receive(&peer, Duration::from_secs(3)).unwrap();
        assert!(matches!(request, Request::Command(Command::Key(..))));
        if deliver_edit {
            let op = EditSessionOp::CommitAndReplace {
                text: "甲".into(),
                replace_len: 0,
            };
            send(&peer, &Response::Edit(op, State::default()), KEY_TIMEOUT).unwrap();
            assert!(matches!(
                receive(&peer, Duration::from_secs(3)).unwrap(),
                Request::Edited(Ok(None))
            ));
            // Break the connection after the document changed, before sending Done.
        } else {
            thread::sleep(KEY_TIMEOUT * 2);
        }
    });
    let remote = Remote {
        link: ArcSwapOption::from(Some(Arc::new(Connection {
            channel,
            turn: ReentrantMutex::new(()),
        }))),
        pending: Default::default(),
        next_attempt: Mutex::new(Instant::now()),
        state: Default::default(),
        config: Default::default(),
        cleanup: Default::default(),
        candidates: Arc::new(ArcSwap::from_pointee(CandidateData::default())),
        helper: PathBuf::new(),
        tokens: Default::default(),
    };
    let mut commits = 0;
    let eaten = remote.request(Command::Key(1, InputEvent::Space, None), |_| {
        commits += 1;
        Ok::<_, &str>(None)
    });
    assert_eq!(eaten, deliver_edit);
    assert_eq!(commits, usize::from(deliver_edit));
    assert!(remote.cleanup.load(Ordering::Acquire));
    assert!(!remote.candidates.load().visible);
    assert!(remote.link.load().is_none());
    server.join().unwrap();
}

pub(crate) struct Adapter {
    backend: Backend,
    gate: Mutex<Option<bool>>,
    candidates: View,
    last_reload: Mutex<Option<Instant>>,
}
impl Adapter {
    pub fn local(runtime: Arc<ArcSwap<crate::RuntimeSnapshot>>, candidates: View) -> Self {
        let input = InputSession::from_snapshot(&runtime.load(), candidates.clone());
        Self {
            backend: Backend::Local(Arc::new(std::sync::OnceLock::from((input, runtime)))),
            gate: Default::default(),
            candidates,
            last_reload: Default::default(),
        }
    }
    pub fn shared(candidates: View, helper: PathBuf) -> Self {
        static SKIN: Once = Once::new();
        let directory = helper.parent().map(|p| p.to_owned());
        SKIN.call_once(move || {
            let _ = thread::Builder::new()
                .name("MyWubi frontend appearance".into())
                .spawn(move || {
                    if let Some(dir) = directory {
                        if let Ok(path) = crate::config_path::frontend_path(
                            &tip_manager::runtime_package::application_directory(&dir),
                        ) {
                            let config = Config::load(&path).unwrap_or_default();
                            crate::skin_runtime::start(path, &config);
                        }
                    }
                });
        });
        let backend = if model_ipc::session_pipe::is_app_container().unwrap_or(true) {
            // SearchHost has a restricted package token. Keep its dictionary reads and
            // session inside that token, and keep all loading off its activation thread.
            static RUNTIME: std::sync::OnceLock<Arc<ArcSwap<crate::RuntimeSnapshot>>> =
                std::sync::OnceLock::new();
            let slot = Arc::new(std::sync::OnceLock::new());
            let target = slot.clone();
            let view = candidates.clone();
            let result = thread::Builder::new()
                .name("MyWubi restricted input".into())
                .spawn(move || {
                    let runtime = RUNTIME
                        .get_or_init(|| super::server::start_runtime(crate::InputHost::Restricted));
                    let session = InputSession::from_snapshot(&runtime.load(), view);
                    let _ = target.set((session, runtime.clone()));
                });
            if let Err(error) = result {
                log::warn!("[input service] restricted session: {error}");
            }
            Backend::Local(slot)
        } else {
            Backend::Remote(Box::new(Remote::new(candidates.clone(), helper)))
        };
        Self {
            backend,
            gate: Default::default(),
            candidates,
            last_reload: Default::default(),
        }
    }
    fn run<E: EditFailure>(
        &self,
        cmd: Command,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        match &self.backend {
            Backend::Local(slot) => slot
                .get()
                .is_some_and(|(input, runtime)| cmd.apply(input, &runtime.load(), edit)),
            Backend::Remote(remote) => remote.request(cmd, edit),
        }
    }
    fn simple(&self, cmd: Command) -> bool {
        self.run(cmd, |_| Err::<Option<ScreenPoint>, _>("此查询不能编辑文档"))
    }
    fn state<T>(
        &self,
        local: impl FnOnce(&InputSession) -> T,
        remote: impl FnOnce(&State) -> T,
    ) -> T {
        match &self.backend {
            Backend::Local(slot) => match slot.get() {
                Some((input, _)) => local(input),
                None => remote(&State {
                    chinese: true,
                    ..Default::default()
                }),
            },
            Backend::Remote(input) => {
                input.poll();
                remote(&input.state.lock())
            }
        }
    }
    pub fn config(&self) -> Config {
        match &self.backend {
            Backend::Local(slot) => slot
                .get()
                .map(|(input, _)| input.config())
                .unwrap_or_default(),
            Backend::Remote(r) => r.config.lock().clone(),
        }
    }
    pub fn theme(&self) -> ThemeSnapshot {
        ThemeSnapshot::from_config(&self.config())
    }
    pub fn ready_for_upgrade(&self) -> bool {
        self.state(InputSession::ready_for_upgrade, |s| s.between_words)
    }
    pub fn chinese(&self) -> bool {
        if let Some(gate) = *self.gate.lock() {
            return gate;
        }
        self.state(InputSession::chinese, |s| s.chinese)
    }
    pub fn selecting(&self) -> bool {
        self.state(InputSession::selecting, |s| s.selecting)
    }
    pub fn has_prediction(&self) -> bool {
        self.state(InputSession::has_prediction, |s| s.prediction)
    }
    pub fn mode(&self) -> InputMode {
        self.state(InputSession::mode, |s| s.mode)
    }
    pub fn temporary_trigger(&self) -> Option<char> {
        self.state(InputSession::temporary_trigger, |s| s.trigger)
    }
    pub fn would_handle_key(&self, e: &InputEvent, modifier: bool) -> bool {
        !modifier && self.simple(Command::WouldHandle(e.clone()))
    }
    pub fn test_key(&self, e: &InputEvent, modifier: bool) -> bool {
        !modifier && self.simple(Command::Test(e.clone()))
    }
    pub fn clear_prediction_context(&self) {
        self.simple(Command::ClearPrediction);
    }
    pub fn abandon_prediction(&self) {
        self.simple(Command::AbandonPrediction);
    }
    pub fn pump_prediction(&self) -> bool {
        let config = self.config();
        (config.prediction.enabled || config.personal.predict || self.has_prediction())
            && self.simple(Command::Pump)
    }
    pub fn sync_prediction_context(&self, editor: u64, prefix: Prefix) {
        self.simple(Command::Context(
            editor,
            if prefix.allowed {
                prefix
            } else {
                Prefix::default()
            },
        ));
    }
    pub fn open_rank_menu(&self, token: u64, id: usize) {
        self.simple(Command::Rank(token, id));
    }
    pub fn candidate_navigation(&self, vk: u16, event: Option<&InputEvent>, apply: bool) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let view = self.candidates.load();
        let ordinary_arrow = matches!(VIRTUAL_KEY(vk), VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN)
            && event.is_none()
            && !crate::key_filter::is_shift_pressed()
            && view.selection_token.is_some();
        (view.browser.is_some() || ordinary_arrow) && self.simple(Command::Navigate(vk, apply))
    }
    pub fn terminated(&self) {
        self.simple(Command::Terminate);
    }
    pub fn recover<E: EditFailure>(
        &self,
        mut edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        if let Backend::Remote(remote) = &self.backend {
            remote.poll();
            if remote.cleanup.swap(false, Ordering::AcqRel)
                && edit(&EditSessionOp::EndComposition { delete_text: true }).is_err()
            {
                remote.cleanup.store(true, Ordering::Release);
                return false;
            }
            if remote.link.load().is_none() {
                return false;
            }
        }
        let requested = *self.gate.lock();
        if let Some(gate) =
            requested.filter(|gate| *gate != self.state(InputSession::chinese, |s| s.chinese))
        {
            if !self.run(Command::Gate(gate), &mut edit) {
                return false;
            }
        }
        if let Backend::Remote(remote) = &self.backend {
            if !remote.state.lock().needs_cleanup {
                return true;
            }
        }
        self.run(Command::Recover, edit)
    }
    pub fn reload<E: EditFailure>(
        &self,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) {
        if matches!(self.backend, Backend::Remote(_)) {
            let mut last = self.last_reload.lock();
            if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
                return;
            }
            *last = Some(Instant::now());
        }
        self.run(Command::Reload, edit);
    }
    pub fn set_chinese<E: EditFailure>(
        &self,
        chinese: bool,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) {
        *self.gate.lock() = Some(chinese);
        self.run(Command::Gate(chinese), edit);
    }
    pub fn lose_focus<E: EditFailure>(
        &self,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) {
        self.run(Command::LoseFocus, edit);
    }
    pub fn choose_candidate<E: EditFailure>(
        &self,
        token: u64,
        id: usize,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) {
        self.run(Command::Choose(token, id), edit);
    }
    pub fn mode_chooser<E: EditFailure>(
        &self,
        anchor: Option<ScreenPoint>,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        self.run(Command::ModeChooser(anchor), edit)
    }
    pub fn handle_in_context<E: EditFailure>(
        &self,
        editor: u64,
        event: InputEvent,
        modifier: bool,
        anchor: Option<ScreenPoint>,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        !modifier && self.run(Command::Key(editor, event, anchor), edit)
    }
    pub fn palette_key<E: EditFailure>(
        &self,
        vk: u16,
        apply: bool,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        let view = self.candidates.load();
        let rank_shortcut = vk == windows::Win32::UI::Input::KeyboardAndMouse::VK_F6.0
            && !crate::key_filter::is_shift_pressed()
            && view.selection_token.is_some();
        (view.rank_menu.is_some() || view.expression.is_some() || rank_shortcut)
            && self.run(Command::Palette(vk, apply), edit)
    }
}
