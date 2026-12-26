//! Windows-only wire contract. The backend owns the input session and sends
//! typed edit operations to the TSF apartment that owns the document.
use crate::candidate_data::{CandidateData, ScreenPoint};
use crate::input_session::{EditFailure, EditSessionOp, InputSession, SessionEditError};
use crate::prediction_context::Prefix;
use core_engine::{Config, InputEvent, InputMode};
use model_ipc::session_pipe::Channel;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    io,
    time::{Duration, Instant},
};

mod appearance;
pub(crate) mod client;
pub(crate) mod server;
#[cfg(test)]
mod tests;
mod tray;

#[derive(Serialize, Deserialize)]
pub(super) enum Command {
    Test(InputEvent),
    WouldHandle(InputEvent),
    Key(u64, InputEvent, Option<ScreenPoint>),
    ModeChooser(Option<ScreenPoint>),
    Choose(u64, usize),
    Rank(u64, usize),
    Palette(u16, bool),
    Navigate(u16, bool),
    Context(u64, Prefix),
    ClearPrediction,
    AbandonPrediction,
    Pump,
    Recover,
    Gate(bool),
    ToggleWidth,
    LoseFocus,
    Terminate,
    Reload,
    WordAvailable(String, String),
}
#[derive(Serialize, Deserialize)]
enum Request {
    Command(Command),
    Edited(Result<Option<ScreenPoint>, bool>),
}
#[derive(Serialize, Deserialize)]
enum Response {
    Edit(EditSessionOp, State),
    Done {
        handled: bool,
        state: State,
        candidates: Option<Box<CandidateData>>,
        config: Option<Box<Config>>,
    },
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    chinese: bool,
    #[serde(default)]
    full_width: bool,
    selecting: bool,
    prediction: bool,
    mode: InputMode,
    trigger: Option<char>,
    between_words: bool,
    needs_cleanup: bool,
}
impl State {
    fn read(input: &InputSession) -> Self {
        Self {
            chinese: input.chinese(),
            full_width: input.full_width(),
            selecting: input.selecting(),
            prediction: input.has_prediction(),
            mode: input.mode(),
            trigger: input.temporary_trigger(),
            between_words: input.ready_for_upgrade(),
            needs_cleanup: input.needs_cleanup(),
        }
    }
}
fn send<T: Serialize>(pipe: &Channel, message: &T, timeout: Duration) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    pipe.send(&bytes, Instant::now() + timeout)
}
fn receive<T: DeserializeOwned>(pipe: &Channel, timeout: Duration) -> io::Result<T> {
    Ok(serde_json::from_slice(
        &pipe.receive(Instant::now() + timeout)?,
    )?)
}

impl Command {
    fn apply<E: EditFailure>(
        self,
        input: &InputSession,
        runtime: &crate::RuntimeSnapshot,
        edit: impl FnMut(&EditSessionOp) -> Result<Option<ScreenPoint>, E>,
    ) -> bool {
        match self {
            Self::Test(event) => return input.test_key(&event, false),
            Self::WouldHandle(event) => return input.would_handle_key(&event, false),
            Self::Key(editor, event, anchor) => {
                return input.handle_in_context(editor, event, false, anchor, edit)
            }
            Self::ModeChooser(anchor) => {
                return input.action(core_engine::Action::OpenModeChooser, anchor, edit)
            }
            Self::Choose(token, id) => input.choose_candidate(token, id, edit),
            Self::Rank(token, id) => return input.open_rank_menu(token, id, true),
            Self::Palette(key, apply) => return input.palette_key(key, apply, edit),
            Self::Navigate(key, apply) => return input.candidate_navigation(key, apply),
            Self::Context(editor, prefix) => input.sync_prediction_context(editor, prefix),
            Self::ClearPrediction => input.clear_prediction_context(),
            Self::AbandonPrediction => input.abandon_prediction(),
            Self::Pump => return input.pump_prediction(),
            Self::Recover => return input.recover(edit),
            Self::Gate(chinese) => input.set_chinese(chinese, edit),
            Self::ToggleWidth => return input.toggle_width(),
            Self::LoseFocus => input.lose_focus(edit),
            Self::Terminate => input.terminated(),
            Self::Reload => input.reload(runtime, edit),
            Self::WordAvailable(code, word) => {
                return runtime
                    .dict
                    .exact(&code)
                    .iter()
                    .any(|entry| entry.word == word);
            }
        }
        true
    }
}
