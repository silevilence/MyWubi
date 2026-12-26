//! Two-phase host editing. Legacy processing advances before callbacks; touch waits for ack.
use crate::assistance::fusion;
use crate::{candidates::*, runtime::RuntimeSnapshot, *};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub use crate::candidates::PreeditKind as DisplayAttrKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum PredictionSource {
    Personal,
    Model,
    Dictionary,
    Empty,
}

/// One operation remains one synchronous TSF edit session, including overflow.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EditSessionOp {
    CompositionUpdate {
        spelling: String,
        attr: DisplayAttrKind,
    },
    CommitAndReplace {
        text: String,
        replace_len: usize,
    },
    CommitThenUpdate {
        text: String,
        replace_len: usize,
        spelling: String,
        attr: DisplayAttrKind,
    },
    EndComposition {
        delete_text: bool,
    },
    NoOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EditTarget {
    OwnedComposition,
    CurrentSelection,
    LegacyRangeFallback,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InputPurpose {
    Text,
    Direct,
    Password,
}

/// Empty Enter is handed to the host with this already-normalized action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HostAction {
    Newline,
    Send,
    Search,
    Next,
    Done,
}

/// Platform supplies stable editor identity and explicit capabilities, not OS enums.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HostContext {
    /// Platform privacy policy may disable assistance without changing normal input.
    #[serde(default = "assistance_allowed_by_default")]
    pub allows_assistance: bool,
    pub editor: u64,
    pub epoch: u64,
    pub supports_preedit: bool,
    pub supports_insert: bool,
    pub owns_preedit: bool,
    pub purpose: InputPurpose,
    pub selection_available: bool,
    pub surrounding_available: bool,
    pub enter_action: HostAction,
}
fn assistance_allowed_by_default() -> bool {
    true
}
impl Default for HostContext {
    fn default() -> Self {
        Self {
            allows_assistance: true,
            editor: 0,
            epoch: 0,
            supports_preedit: true,
            supports_insert: true,
            owns_preedit: false,
            purpose: InputPurpose::Text,
            selection_available: true,
            surrounding_available: false,
            enter_action: HostAction::Newline,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EditToken {
    pub session: u64,
    pub generation: u64,
    pub editor: u64,
    pub epoch: u64,
    pub runtime: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PreparedEdit {
    /// Dynamic outputs must not enter personal learning or candidate statistics.
    pub learnable: bool,
    pub token: EditToken,
    pub op: EditSessionOp,
    pub target: EditTarget,
    /// Preview only: callers must not publish this until acknowledgement succeeds.
    pub preview: ViewUpdate,
    pub disposition: Disposition,
}
impl PreparedEdit {
    pub fn consumed(&self) -> bool {
        self.disposition == Disposition::Handled
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HostOutcome {
    Applied,
    RejectedBeforeWrite,
    /// Step count is retained for diagnostics; committed text is never replayed.
    PartiallyApplied {
        completed_steps: usize,
    },
    OutcomeUnknown,
    StaleContext,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SessionStatus {
    Ready,
    AwaitingAck,
    NeedsCleanup,
    Closed,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SessionError {
    Busy,
    Closed,
    NeedsCleanup,
    Rejected(Rejection),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AckStatus {
    Published,
    Retained,
    NeedsCleanup,
    Stale,
}

pub struct Acknowledged {
    pub status: AckStatus,
    pub follow_up: Option<PreparedEdit>,
}

struct Pending {
    frequency_choice: Option<frequency::Choice>,
    shortcut_attempt: Option<(Action, Result<crate::shortcut_time::LocalTime, String>)>,
    local_query: bool,
    owned_preedit_before: bool,
    previous_prediction: Option<crate::assistance::prediction::Prediction>,
    predict_after: bool,
    plan: PreparedEdit,
    next: SemanticEngine,
    rollback: Option<SemanticEngine>,
    cleanup: bool,
}
struct RetryTime {
    token: EditToken,
    query: QueryRevision,
    context: HostContext,
    action: Action,
    value: Result<crate::shortcut_time::LocalTime, String>,
}
struct PlanParts {
    op: EditSessionOp,
    view: SessionView,
    consumed: bool,
    unchanged: bool,
    reset_view: bool,
}

/// A caller serializes access, releases its lock for host calls, then acknowledges.
/// Legacy permits nested prepares; only the newest generation may publish.
pub struct Session {
    frequency_tracker: frequency::Tracker,
    ranked_locally: bool,
    retry_time: Option<RetryTime>,
    clock: Arc<dyn crate::shortcut_time::Clock>,
    personal_right: Option<String>,
    prediction_wait: Option<(crate::assistance::ScoreRequest, fusion::Round)>,
    resources: Arc<RuntimeSnapshot>,
    prediction_dict: Arc<Dictionary>,
    prediction: Option<crate::assistance::prediction::Prediction>,
    prefix: crate::assistance::context::ContextBuffer,
    id: u64,
    engine: SemanticEngine,
    published_engine: SemanticEngine,
    config: Config,
    revision: u64,
    generation: u64,
    gate: bool,
    context: HostContext,
    view: SessionView,
    pending: Option<Pending>,
    cleanup: Option<bool>,
    closed: bool,
    deferred_runtime: Option<Arc<RuntimeSnapshot>>,
    last_outcome: Option<HostOutcome>,
}

impl Session {
    pub fn new(runtime: &RuntimeSnapshot, profile: BehaviorProfile, context: HostContext) -> Self {
        Self::new_with_clock(
            runtime,
            profile,
            context,
            Arc::new(crate::shortcut_time::UnavailableClock),
        )
    }
    pub fn new_with_clock(
        runtime: &RuntimeSnapshot,
        profile: BehaviorProfile,
        context: HostContext,
        clock: Arc<dyn crate::shortcut_time::Clock>,
    ) -> Self {
        let mut sm = runtime.state_machine();
        sm.set_clock(Arc::clone(&clock));
        let mut engine = SemanticEngine::new(sm, profile);
        let _ = engine.set_expression_context(
            context.purpose == InputPurpose::Text && context.allows_assistance,
        );
        let mut prefix = crate::assistance::context::ContextBuffer::new(256);
        prefix.bind(
            context.editor,
            context.epoch,
            (runtime.config.prediction.enabled || runtime.config.personal.predict)
                && context.purpose == InputPurpose::Text
                && context.allows_assistance,
        );
        let mut session = Self {
            frequency_tracker: Default::default(),
            ranked_locally: false,
            retry_time: None,
            clock,
            prediction_wait: None,
            personal_right: None,
            resources: Arc::new(runtime.clone()),
            prediction_dict: Arc::clone(&runtime.dict),
            prediction: None,
            prefix,
            id: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            published_engine: engine.clone(),
            engine,
            config: runtime.config.clone(),
            revision: runtime.revision,
            generation: 0,
            gate: true,
            context,
            view: SessionView::default(),
            pending: None,
            cleanup: None,
            closed: false,
            deferred_runtime: None,
            last_outcome: None,
        };
        if session.config.frequency.rank {
            session.load_frequency();
        }
        session
    }
    pub fn state_machine(&self) -> &StateMachine {
        self.engine.state_machine()
    }
    pub fn base_mode(&self) -> BaseMode {
        self.engine.base_mode()
    }
    pub fn temporary_mode(&self) -> Option<TemporaryMode> {
        self.engine.temporary_mode()
    }
    pub fn capability(&self, mode: TemporaryMode) -> Capability {
        self.engine.capability(mode)
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn input_gate(&self) -> bool {
        self.gate
    }
    pub fn character_width(&self) -> config::CharacterWidth {
        self.state_machine().width
    }

    pub(crate) fn punctuation_labels(&self) -> std::collections::BTreeMap<char, &str> {
        crate::punctuation::defaults()
            .iter()
            .filter(|row| !row.second)
            .filter_map(|row| Some((row.key, self.engine.punctuation_label(row.key)?)))
            .collect()
    }

    /// No edit, query revision or candidate position changes on a width switch.
    pub fn toggle_width(&mut self) -> Result<config::CharacterWidth, SessionError> {
        use config::CharacterWidth::{Full, Half};
        if self.closed {
            return Err(SessionError::Closed);
        }
        if self.pending.is_some() {
            return Err(SessionError::Busy);
        }
        let width = match self.character_width() {
            Half => Full,
            Full => Half,
        };
        self.engine.set_width(width);
        self.published_engine.set_width(width);
        Ok(width)
    }

    fn loaded_machine(&self, runtime: &RuntimeSnapshot) -> StateMachine {
        let mut sm = runtime.state_machine();
        sm.set_clock(Arc::clone(&self.clock));
        if self.config.basic.character_width == runtime.config.basic.character_width {
            sm.width = self.character_width();
        }
        sm
    }

    // With the Windows gate closed, only explicitly requested full-width
    // alphanumerics and spaces need an edit. System shortcuts bypass this path.
    fn direct_english(&self, action: &Action) -> Option<char> {
        if !self.legacy()
            || self.context.purpose != InputPurpose::Text
            || self.character_width() != config::CharacterWidth::Full
        {
            return None;
        }
        let c = match action {
            Action::Legacy(InputEvent::Char(c) | InputEvent::ShiftLetter(c))
                if c.is_ascii_alphanumeric() =>
            {
                *c
            }
            Action::Legacy(InputEvent::Space) => ' ',
            _ => return None,
        };
        Some(self.character_width().direct(c))
    }
    pub fn context(&self) -> HostContext {
        self.context
    }
    pub fn snapshot(&self) -> &SessionView {
        &self.view
    }
    pub fn last_outcome(&self) -> Option<HostOutcome> {
        self.last_outcome
    }
    /// Resolve the displayed identity again after a menu closes or focus changes.
    fn rank_candidate(&self, query: QueryRevision, id: CandidateId) -> Option<Candidate> {
        if self.closed
            || self.pending.is_some()
            || self.has_prediction()
            || self.context.purpose != InputPurpose::Text
            || self.state_machine().mode() != InputMode::Main
            || self.state_machine().group_sequence().is_some()
        {
            return None;
        }
        let window = self.candidate_window(id.0, 1);
        let candidate = window.candidates.into_iter().next()?;
        (window.query_revision == query
            && candidate.id == id
            && candidate.exact
            && candidate.expression_kind.is_none()
            && !candidate
                .hints
                .iter()
                .any(|hint| matches!(hint, CandidateHint::DateTime(_)))
            && self
                .resources
                .dict
                .exact(self.state_machine().spelling())
                .iter()
                .any(|e| e.word == candidate.text))
        .then_some(candidate)
    }

    fn records_frequency(&self) -> bool {
        !self.closed
            && self.config.frequency.record
            && self.context.purpose == InputPurpose::Text
            && self.context.allows_assistance
    }

    fn frequency_choice(&self, action: &Action, op: &EditSessionOp) -> Option<frequency::Choice> {
        if self.has_prediction()
            || self.base_mode() != BaseMode::Main
            || self.state_machine().mode() != InputMode::Main
        {
            return None;
        }
        let text = match op {
            EditSessionOp::CommitThenUpdate { text, .. }
            | EditSessionOp::CommitAndReplace { text, .. } => text,
            _ => return None,
        };
        let mut code = self.state_machine().spelling().to_string();
        match action {
            Action::SelectCandidate(_, _)
            | Action::Space
            | Action::CommitPreferred
            | Action::Legacy(InputEvent::Space | InputEvent::Select(_)) => {}
            Action::InputText(c, TextIntent::Normal | TextIntent::Shifted)
            | Action::InputCode(c)
            | Action::Legacy(InputEvent::Char(c) | InputEvent::ShiftLetter(c)) => {
                if !matches!(op, EditSessionOp::CommitThenUpdate { .. }) && !c.is_ascii_digit() {
                    code.push(*c);
                }
            }
            _ => return None,
        }
        let dict = &self.resources.dict;
        let row = if let Some(ids) = self
            .state_machine()
            .frequency
            .index
            .as_ref()
            .and_then(|i| i.lookup(dict, &code))
        {
            ids.iter()
                .map(|&id| &dict.entries()[id as usize])
                .find(|row| row.word == *text)
        } else {
            dict.search(
                &code,
                SearchOptions {
                    prefer_exact: true,
                    limit: self.resources.dict.len(),
                },
            )
            .into_iter()
            .find(|row| row.word == *text)
        }?;
        Some(frequency::Choice {
            code: row.code.clone(),
            word: row.word.clone(),
            scale: {
                let rows = self.resources.dict.exact(&row.code);
                let gap = rows
                    .windows(2)
                    .map(|p| p[0].weight.saturating_sub(p[1].weight))
                    .filter(|n| *n > 0)
                    .min()
                    .unwrap_or(1);
                (gap / 3).saturating_add(1)
            },
        })
    }

    fn adopt_cached_ranking(&mut self) -> bool {
        if self.context.purpose != InputPurpose::Text || !self.context.allows_assistance {
            return false;
        }
        if let Some(rank) = self.resources.cached_ranking() {
            self.engine.set_frequency(rank);
            return true;
        }
        false
    }

    fn load_frequency(&mut self) {
        if !self.config.frequency.rank
            || self.context.purpose != InputPurpose::Text
            || !self.context.allows_assistance
        {
            self.engine.set_frequency(Arc::default());
            return;
        }
        if self.adopt_cached_ranking() {
            return;
        }
        match frequency::Ranking::load(&self.resources) {
            Ok(ranking) => self.engine.set_frequency(Arc::new(ranking)),
            Err(error) => log::warn!("载入词频失败: {error}"),
        }
    }

    pub fn observe_frequency(&mut self, context: personal::Context) -> bool {
        if self.records_frequency() {
            if let Some(path) = frequency::store_path(
                &self.resources.config_path,
                &self.resources.system_table_path,
            ) {
                if let Err(error) = self.frequency_tracker.observe(&path, context) {
                    log::warn!("词频统计写入失败: {error}");
                } else if self.frequency_tracker.changed && self.config.frequency.rank {
                    if self.state_machine().spelling().is_empty() {
                        self.load_frequency();
                    }
                    return true;
                }
            }
        }
        false
    }

    pub fn rank_count(&self, query: QueryRevision, id: CandidateId) -> usize {
        if self.rank_candidate(query, id).is_none() {
            return 0;
        }
        self.resources
            .dict
            .exact(self.state_machine().spelling())
            .iter()
            .map(|e| &e.word)
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    pub fn move_candidate(
        &mut self,
        query: QueryRevision,
        id: CandidateId,
        rank: usize,
    ) -> Result<(), String> {
        let candidate = self.rank_candidate(query, id).ok_or("候选已更新")?;
        if !self.config.dictionary.enable_user_dict {
            return Err("请在设置中启用用户词库".into());
        }
        let code = self.state_machine().spelling().to_owned();
        let mut user = UserDictionary::for_edit(
            &self.resources.user_table_path,
            Some(&self.resources.system_table_path),
        )
        .map_err(|e| e.to_string())?;
        // Another editor may have saved adjustments while this menu was open.
        let current = &self.resources.dict;
        let visible = if current.user_baseline == user.baseline {
            Arc::clone(current)
        } else {
            let system =
                Dictionary::load(&self.resources.system_table_path).map_err(|e| e.to_string())?;
            runtime::merge_loaded(system, &user)
        };
        // The prefix index deliberately lags behind learning. Use one fresh set of
        // counts for both the adjustment and its preview, bypassing the old index.
        let cached = self.resources.cached_ranking();
        let stats = if self.config.frequency.rank && self.context.allows_assistance {
            let path = frequency::store_path(
                &self.resources.config_path,
                &self.resources.system_table_path,
            )
            .ok_or("词频目录不可用")?;
            Some(frequency::statistics(&path).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let ranking = |user: &UserDictionary| {
            stats
                .as_ref()
                .map_or_else(frequency::Ranking::default, |data| {
                    frequency::Ranking::build(&self.config.frequency, data, Some(user))
                })
        };
        let before = ranking(&user);
        let weight = user
            .move_ranked(&visible, &code, &candidate.text, rank, &before)
            .map_err(|e| e.to_string())?;
        let (dict, after) = match weight {
            Some(weight) => (
                visible.with_moved_word(&user, &code, &candidate.text, weight),
                ranking(&user),
            ),
            None => {
                // Learning already put the word there. No save will trigger a reload,
                // so don't re-adopt a stale index on the next keystroke.
                if let Some(old) =
                    cached.filter(|old| stats.is_some() && !old.same_weights(&before))
                {
                    current.ranked.compare_and_swap(&Some(old), None);
                }
                (visible, before)
            }
        };
        Arc::make_mut(&mut self.resources).dict = dict.clone();
        self.prediction_dict = dict.clone();
        self.engine.set_frequency(Arc::new(after));
        let transition = self.engine.refresh_ranked_dictionary(dict);
        self.view = plan(
            self.engine.state_machine(),
            self.config.basic.show_code_hints,
            transition,
            &self.view,
        )
        .view;
        self.published_engine = self.engine.clone();
        self.ranked_locally = true;
        Ok(())
    }

    pub fn candidate_window(&self, offset: usize, count: usize) -> CandidateWindow {
        if let Some(prediction) = &self
            .prediction
            .as_ref()
            .filter(|_| self.prediction_wait.is_none())
        {
            return prediction.window(offset, count);
        }
        self.published_engine.candidate_window(offset, count)
    }
    /// IDs for the exact currently published desktop page, including mixed continuations.
    pub fn visible_candidate_window(&self) -> CandidateWindow {
        let offset = if self.has_prediction() {
            0
        } else {
            self.published_engine.state_machine().candidate_offset()
        };
        self.candidate_window(offset, self.view.items.len())
    }
    pub fn has_prediction(&self) -> bool {
        self.prediction.is_some() && self.prediction_wait.is_none()
    }
    pub fn waiting_for_prediction(&self) -> bool {
        self.prediction_wait.is_some()
    }
    pub fn set_assistance_allowed(&mut self, allowed: bool) {
        if self.context.allows_assistance != allowed {
            self.clear_prediction_context();
            self.context.allows_assistance = allowed;
            if self.config.frequency.rank {
                self.load_frequency();
            }
            if !allowed {
                self.frequency_tracker = Default::default();
            }
            let expressions_allowed = allowed && self.context.purpose == InputPurpose::Text;
            let _ = self.engine.set_expression_context(expressions_allowed);
            if let Some(transition) = self
                .published_engine
                .set_expression_context(expressions_allowed)
            {
                self.view = plan(
                    self.published_engine.state_machine(),
                    self.config.basic.show_code_hints,
                    transition,
                    &self.view,
                )
                .view;
            }
            // A privacy notification can arrive while a host edit awaits confirmation.
            // Refresh each snapshot separately; never publish its unconfirmed input.
            if let Some(pending) = &mut self.pending {
                if let Some(transition) = pending.next.set_expression_context(expressions_allowed) {
                    pending.plan.preview = ViewUpdate::Replace(
                        plan(
                            pending.next.state_machine(),
                            self.config.basic.show_code_hints,
                            transition,
                            &self.view,
                        )
                        .view,
                    );
                }
                if let Some(rollback) = &mut pending.rollback {
                    let _ = rollback.set_expression_context(expressions_allowed);
                }
            }
            self.prefix.bind(
                self.context.editor,
                self.context.epoch,
                (self.config.prediction.enabled || self.config.personal.predict)
                    && allowed
                    && self.context.purpose == InputPurpose::Text,
            );
        }
    }
    /// Call for external edits, cursor movement or keys handled outside this session.
    pub fn clear_prediction_context(&mut self) {
        self.personal_right = None;
        self.prediction_wait = None;
        self.prefix.invalidate();
        self.prediction = None;
        if self.view.prediction {
            self.view = SessionView::default();
        }
    }
    /// Only authoritative text before the caret, excluding preedit, is accepted.
    pub fn observe_prefix(&mut self, editor: u64, epoch: u64, text: Option<&str>) {
        if (self.config.prediction.enabled || self.config.personal.predict)
            && self.context.purpose == InputPurpose::Text
            && self.context.allows_assistance
        {
            let previous = self.prefix.prefix().to_owned();
            self.prefix.observe(editor, epoch, text);
            if self.prediction.is_some() && previous != self.prefix.prefix() {
                self.prediction_wait = None;
                self.prediction = None;
                self.view = SessionView::default();
            }
        }
    }
    /// Build a detached session for an explicit test sample. Force dictionary-
    /// only samples through the same report path without creating an edit.
    pub fn prediction_preview(
        runtime: &RuntimeSnapshot,
        profile: BehaviorProfile,
        prefix: &str,
        right: &str,
    ) -> (Self, std::time::Duration) {
        let mut sample = Self::new(runtime, profile, HostContext::default());
        sample.observe_personal_right(Some(right));
        sample.observe_prefix(0, 0, Some(prefix));
        let started = std::time::Instant::now();
        sample.publish_predictions(true);
        (sample, started.elapsed())
    }
    fn publish_predictions(&mut self, preview: bool) {
        if !(self.config.prediction.enabled || self.config.personal.predict)
            || !self.gate
            || self.context.purpose != InputPurpose::Text
            || !self.context.allows_assistance
            || self.engine.base_mode() != BaseMode::Main
            || self.engine.temporary_mode().is_some()
            || self.state_machine().mode() != InputMode::Main
            || !self.state_machine().spelling().is_empty()
        {
            return;
        }
        let lexicon = self.prediction_dict.prediction_for_input();
        let settings = &self.config.prediction;
        let asynchronous =
            preview || fusion::Lane::General.enabled(&self.config) || self.config.personal.predict;
        let items = if asynchronous {
            // A still-warming lexicon must not prevent an independent proposal.
            lexicon
                .map(|index| {
                    index.recall(self.prefix.prefix(), usize::from(settings.max_candidates))
                })
                .unwrap_or_default()
        } else if let Some(lexicon) = lexicon {
            lexicon.recall_for_context(
                self.prefix.prefix(),
                self.personal_right.as_deref(),
                self.config.prediction_limit(),
                settings.min_confidence,
            )
        } else {
            return;
        };
        if !items.is_empty() || (asynchronous && !self.prefix.prefix().trim().is_empty()) {
            let prediction = crate::assistance::prediction::Prediction::new(items);
            if asynchronous {
                use crate::assistance::*;
                let request = ScoreRequest {
                    protocol: PROTOCOL_VERSION,
                    key: RequestKey {
                        edit: self.token(),
                        query: prediction.query,
                        view: prediction.query.version,
                        context: self.prefix.generation(),
                        model: self.revision,
                        config: self.revision,
                        request: prediction.query.version,
                    },
                    task: Task::Predict,
                    language: "zh".into(),
                    prefix: self.prefix.prefix().into(),
                    code: String::new(),
                    candidates: prediction
                        .items
                        .iter()
                        .map(|c| ScoringCandidate {
                            id: c.id,
                            text: c.text.clone(),
                        })
                        .collect(),
                };
                let mut round = fusion::Round::new(&self.config);
                if self.config.personal.predict {
                    if let Some(profile) = self.personal_store_path() {
                        round.watch_profile(profile);
                    }
                }
                self.prediction_wait = Some((request, round));
                self.view = SessionView::default();
            } else {
                self.view = prediction.view();
            }
            self.prediction = Some(prediction);
        }
    }
    /// Borrow the current work for inexpensive repeated polling on the input path.
    pub fn pending_prediction_request(&self) -> Option<&assistance::ScoreRequest> {
        self.prediction_wait.as_ref().map(|(request, _)| request)
    }
    /// An owned snapshot for adapters that move the request off the input path.
    pub fn prediction_request(&self) -> Option<crate::assistance::ScoreRequest> {
        self.pending_prediction_request().cloned()
    }
    pub fn model_store_path(&self) -> std::path::PathBuf {
        crate::config_path::model_store_path(&self.resources.config_path)
    }
    pub fn personal_store_path(&self) -> Option<std::path::PathBuf> {
        crate::config_path::personal_store_path(&self.resources.config_path)
    }
    pub fn personal_right(&self) -> Option<&str> {
        self.personal_right.as_deref()
    }
    pub fn observe_personal_right(&mut self, right: Option<&str>) {
        if (self.config.personal.predict || self.config.prediction.enabled)
            && self.personal_right.as_deref() != right
        {
            self.clear_prediction_context();
        }
        self.personal_right = right.map(str::to_owned);
    }
    pub fn prediction_remaining_ms(&self) -> Option<u64> {
        self.prediction_wait.as_ref().map(|(_, round)| {
            round
                .deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_millis() as u64
        })
    }
    pub fn prediction_overdue(&self) -> bool {
        self.prediction_wait
            .as_ref()
            .is_some_and(|(_, round)| std::time::Instant::now() >= round.deadline)
    }
    /// Sources ready for dispatch or polling on the acknowledged commit.
    pub fn pending_lanes(&self) -> &[fusion::Lane] {
        self.prediction_wait
            .as_ref()
            .map_or(&[], |(_, round)| round.pending())
    }

    /// Mark a submitted general job so early completion reports cancellation
    /// only for work that actually started on the current request.
    pub fn mark_general_started(&mut self, key: assistance::RequestKey) {
        if let Some((request, round)) = &mut self.prediction_wait {
            if request.key == key {
                round.mark_general_started();
            }
        }
    }

    /// Collect only answers belonging to this acknowledged edit. The order is
    /// invisible until the final result, and selection IDs never change afterwards.
    pub fn advance_prediction(
        &mut self,
        key: assistance::RequestKey,
        answers: Vec<fusion::Answer>,
        stop: Option<assistance::Unavailable>,
    ) -> fusion::Progress {
        use fusion::Progress;
        if key.edit != self.token() || key.context != self.prefix.generation() {
            return Progress::Stale;
        }
        let Some((request, round)) = self.prediction_wait.as_mut() else {
            return Progress::Stale;
        };
        if request.key != key {
            return Progress::Stale;
        }
        let Some(report) = round.advance(
            answers,
            stop,
            request,
            &self.config,
            self.personal_right.as_deref(),
            self.prediction_dict.prediction_for_input(),
        ) else {
            return Progress::Pending;
        };
        self.prediction_wait = None;
        let Some(prediction) = self.prediction.as_mut().filter(|p| p.query == key.query) else {
            return Progress::Stale;
        };
        prediction.origins = report.visible().map(|item| item.source()).collect();
        prediction.items = report
            .visible()
            .enumerate()
            .map(|(id, item)| Candidate {
                expression_kind: None,
                id: CandidateId(id),
                text: item.text.clone(),
                exact: true,
                hints: Vec::new(),
            })
            .collect();
        if prediction.items.is_empty() {
            self.prediction = None;
            self.view = SessionView::default();
        } else {
            self.view = prediction.view();
        }
        Progress::Complete(report)
    }

    /// Attribute a visible prediction by its zero-based selection index.
    pub fn prediction_origin(&self, index: usize) -> Option<PredictionSource> {
        self.prediction
            .as_ref()
            .filter(|_| self.has_prediction())
            .and_then(|p| {
                p.items.get(index)?;
                Some(
                    p.origins
                        .get(index)
                        .copied()
                        .unwrap_or(PredictionSource::Dictionary),
                )
            })
    }

    pub fn expire_prediction(&mut self) -> bool {
        if self.prediction_overdue() {
            let key = self.prediction_wait.as_ref().unwrap().0.key;
            self.complete_prediction(key, Err(crate::assistance::Unavailable::Timeout))
        } else {
            false
        }
    }
    /// Publish exactly once before interaction starts. A late score never reorders
    /// an already displayed prediction; selection retains immutable candidate IDs.
    pub fn complete_prediction(
        &mut self,
        key: crate::assistance::RequestKey,
        result: Result<crate::assistance::ScoreResponse, crate::assistance::Unavailable>,
    ) -> bool {
        self.complete_model_prediction(
            key,
            result.map(crate::assistance::PredictionResponse::Scored),
        )
    }
    pub fn complete_model_prediction(
        &mut self,
        key: crate::assistance::RequestKey,
        result: Result<crate::assistance::PredictionResponse, crate::assistance::Unavailable>,
    ) -> bool {
        self.resolve_prediction(key, result, false, false).is_some()
    }

    /// A routed request may use the original dictionary recall when all
    /// higher-priority sources miss. None means stale, never retry or publish.
    pub fn finish_routed_prediction(
        &mut self,
        key: assistance::RequestKey,
        response: Option<assistance::PredictionResponse>,
        personal: bool,
    ) -> Option<PredictionSource> {
        self.resolve_prediction(
            key,
            response.ok_or(assistance::Unavailable::Empty),
            true,
            personal,
        )
    }

    fn resolve_prediction(
        &mut self,
        key: assistance::RequestKey,
        result: Result<assistance::PredictionResponse, assistance::Unavailable>,
        routed: bool,
        personal: bool,
    ) -> Option<PredictionSource> {
        if self
            .prediction_wait
            .as_ref()
            .is_none_or(|(r, _)| r.key != key)
        {
            return None;
        }
        let (mut request, round) = self.prediction_wait.take()?;
        let deadline = round.deadline;
        if self.token() != request.key.edit || self.prefix.generation() != request.key.context {
            self.prediction = None;
            return None;
        }
        let prediction = self.prediction.as_mut()?;
        if prediction.query != request.key.query {
            return None;
        }
        // Generated words enter only this post-commit view, never the code
        // dictionary. The entire result is checked before replacing any items.
        let limit = usize::from(self.config.prediction.max_candidates);
        let response = result.and_then(|response| {
            if routed
                && (if personal {
                    !self.config.personal.predict
                } else {
                    !self.config.prediction.enabled || self.config.prediction.model.is_none()
                })
            {
                return Err(assistance::Unavailable::Capability);
            }
            use crate::assistance::*;
            match response {
                PredictionResponse::Scored(response) => Ok(response),
                PredictionResponse::Proposed(mut response) => {
                    response.validate(
                        &ProposalRequest {
                            key: request.key,
                            prefix: request.prefix.clone(),
                            language: request.language.clone(),
                            limit: if personal { 16 } else { limit },
                            min_confidence: self.config.prediction.min_confidence,
                        },
                        request.key,
                    )?;
                    if personal {
                        if self.config.prediction.enabled {
                            prediction::rank_personal(&mut response.words, &request.candidates);
                        }
                        response.words.truncate(self.config.prediction_limit());
                    }
                    prediction.items = response
                        .words
                        .into_iter()
                        .enumerate()
                        .map(|(i, text)| crate::candidates::Candidate {
                            expression_kind: None,
                            id: crate::candidates::CandidateId(i),
                            text,
                            exact: true,
                            hints: vec![],
                        })
                        .collect();
                    request.candidates = prediction
                        .items
                        .iter()
                        .map(|c| ScoringCandidate {
                            id: c.id,
                            text: c.text.clone(),
                        })
                        .collect();
                    Ok(ScoreResponse {
                        protocol: PROTOCOL_VERSION,
                        key: request.key,
                        scores: request
                            .candidates
                            .iter()
                            .enumerate()
                            .map(|(i, c)| CandidateScore {
                                id: c.id,
                                value: -(i as f32),
                            })
                            .collect(),
                        prediction_accepted: Some(
                            request.candidates.iter().map(|c| c.id).collect(),
                        ),
                    })
                }
            }
        });
        let response = response.ok().filter(|response| {
            std::time::Instant::now() < deadline
                && response.validate(&request, request.key).is_ok()
                && response
                    .prediction_accepted
                    .as_ref()
                    .is_some_and(|ids| !ids.is_empty())
        });
        let Some(response) = response else {
            if routed && self.config.prediction.enabled {
                // Re-query the immutable lexicon, never the expired proposal.
                // The model's inference budget is independent of the display limit.
                prediction.items = self
                    .prediction_dict
                    .prediction_for_input()
                    .map(|lexicon| {
                        lexicon.recall_for_context(
                            &request.prefix,
                            self.personal_right.as_deref(),
                            self.config.prediction_limit(),
                            self.config.prediction.min_confidence,
                        )
                    })
                    .unwrap_or_default();
                if !prediction.items.is_empty() {
                    self.view = prediction.view();
                    return Some(PredictionSource::Dictionary);
                }
            }
            self.prediction = None;
            self.view = SessionView::default();
            return Some(PredictionSource::Empty);
        };
        prediction.items.retain(|candidate| {
            response
                .prediction_accepted
                .as_ref()
                .is_some_and(|ids| ids.contains(&candidate.id))
        });
        prediction.items.sort_by(|a, b| {
            let score = |id| {
                response
                    .scores
                    .iter()
                    .find(|s| s.id == id)
                    .map_or(f32::NEG_INFINITY, |s| s.value)
            };
            score(b.id).total_cmp(&score(a.id))
        });
        prediction.items.truncate(self.config.prediction_limit());
        self.view = prediction.view();
        Some(if personal {
            PredictionSource::Personal
        } else {
            PredictionSource::Model
        })
    }
    pub fn status(&self) -> SessionStatus {
        if self.closed {
            SessionStatus::Closed
        } else if self.cleanup.is_some() {
            SessionStatus::NeedsCleanup
        } else if self.pending.is_some() {
            SessionStatus::AwaitingAck
        } else {
            SessionStatus::Ready
        }
    }
    fn legacy(&self) -> bool {
        self.engine.profile == BehaviorProfile::LegacyV1
    }
    /// Explicit selection keys refer to the currently published prediction list.
    /// Hidden model work must never turn an ordinary key into a selection.
    fn prediction_key_index(&self, action: &Action) -> Option<usize> {
        if !self.has_prediction() {
            return None;
        }
        let index = match action {
            Action::Space | Action::CommitPreferred | Action::Legacy(InputEvent::Space) => 0,
            Action::Legacy(InputEvent::Select(index)) => index.checked_sub(1)?,
            // Touch keyboards send text for digit keys, even while predictions are visible.
            Action::InputText(_, _) if !self.legacy() => return None,
            Action::InputCode(c)
            | Action::InputText(c, TextIntent::Normal)
            | Action::Legacy(InputEvent::Char(c))
                if ('1'..='9').contains(c) =>
            {
                (*c as usize) - ('1' as usize)
            }
            _ => return None,
        };
        self.prediction.as_ref()?.items.get(index).map(|_| index)
    }
    pub fn would_handle(&self, action: &Action) -> bool {
        if self.has_prediction()
            && self.gate
            && !self.closed
            && (self.prediction_key_index(action).is_some()
                || matches!(
                    action,
                    Action::SelectCandidate(..)
                        | Action::Cancel
                        | Action::Legacy(InputEvent::Select(_) | InputEvent::Esc)
                ))
        {
            return true;
        }
        if !self.legacy() && self.context.purpose != InputPurpose::Text {
            return !self.closed
                && self.cleanup.is_none()
                && self.gate
                && self.context.supports_insert
                && match action {
                    Action::InputText(..)
                    | Action::InputCode(_)
                    | Action::InputSymbol(_)
                    | Action::Legacy(
                        InputEvent::Char(_)
                        | InputEvent::ShiftLetter(_)
                        | InputEvent::Symbol(_)
                        | InputEvent::Punctuation(_),
                    ) => true,
                    Action::InsertLiteral(text) => !text.is_empty() && text.len() <= 65536,
                    _ => false,
                };
        }
        !self.closed
            && self.cleanup.is_none()
            && if self.gate {
                self.engine.would_handle(action)
            } else {
                self.direct_english(action).is_some()
            }
    }
    pub fn would_handle_legacy(&self, event: &InputEvent, system_modifier: bool) -> bool {
        if !system_modifier
            && self.has_prediction()
            && (self
                .prediction_key_index(&Action::Legacy(event.clone()))
                .is_some()
                || matches!(event, InputEvent::Select(_) | InputEvent::Esc))
        {
            return true;
        }
        if system_modifier || !self.would_handle(&Action::Legacy(event.clone())) {
            return false;
        }
        let sm = self.state_machine();
        if sm.mode() != InputMode::Main
            || matches!(event, InputEvent::Char(c) | InputEvent::Symbol(c) | InputEvent::Punctuation(c) if sm.is_temporary_trigger(*c))
        {
            return true;
        }
        match event {
            InputEvent::Char(c)
            | InputEvent::ShiftLetter(c)
            | InputEvent::Symbol(c)
            | InputEvent::Punctuation(c)
                if sm.accepts_code_char(*c) =>
            {
                true
            }
            InputEvent::Symbol(_) | InputEvent::Punctuation(_) | InputEvent::Space => true,
            _ => !sm.spelling().is_empty(),
        }
    }
    fn token(&self) -> EditToken {
        EditToken {
            session: self.id,
            generation: self.generation,
            editor: self.context.editor,
            epoch: self.context.epoch,
            runtime: self.revision,
        }
    }
    /// Check immediately before executing host writes, as well as before publishing their result.
    pub fn is_current(&self, token: EditToken) -> bool {
        !self.closed
            && token == self.token()
            && self.pending.as_ref().is_some_and(|p| p.plan.token == token)
    }

    pub fn prepare(&mut self, action: Action) -> Result<PreparedEdit, SessionError> {
        // Input always wins over unshown model suggestions, including number/space keys.
        if self.prediction_wait.take().is_some() {
            self.prediction = None;
        }
        if self.closed {
            return Err(SessionError::Closed);
        }
        if self.cleanup.is_some() {
            return Err(SessionError::NeedsCleanup);
        }
        if !self.legacy() && self.pending.is_some() {
            return Err(SessionError::Busy);
        }
        if self.pending.is_none()
            && self.state_machine().state() == crate::state_machine::InputState::Idle
            && self.state_machine().spelling().is_empty()
            && self.engine.temporary_mode().is_none()
        {
            self.adopt_cached_ranking();
        }
        let predict_after = self.engine.base_mode() == BaseMode::Main
            && self.engine.temporary_mode().is_none()
            && self.state_machine().mode() == InputMode::Main;
        let dismiss = self.prediction.is_some()
            && matches!(action, Action::Cancel | Action::Legacy(InputEvent::Esc));
        let action = if let Some(prediction) = &self.prediction {
            let selected = match &action {
                Action::SelectCandidate(query, id) => {
                    if *query != prediction.query {
                        return Err(SessionError::Rejected(Rejection::StaleCandidate));
                    }
                    Some(
                        prediction
                            .items
                            .iter()
                            .position(|item| item.id == *id)
                            .ok_or(SessionError::Rejected(Rejection::StaleCandidate))?,
                    )
                }
                Action::Legacy(InputEvent::Select(index)) => Some(
                    index
                        .checked_sub(1)
                        .ok_or(SessionError::Rejected(Rejection::StaleCandidate))?,
                ),
                _ => self.prediction_key_index(&action),
            };
            if let Some(index) = selected {
                let candidate = prediction
                    .items
                    .get(index)
                    .ok_or(SessionError::Rejected(Rejection::StaleCandidate))?;
                Action::InsertLiteral(candidate.text.clone())
            } else {
                action
            }
        } else {
            action
        };
        if matches!(
            action,
            Action::Backspace
                | Action::Space
                | Action::Enter
                | Action::SetBaseMode(_)
                | Action::BeginTemporary(_)
                | Action::Legacy(InputEvent::Backspace | InputEvent::Space | InputEvent::Enter)
        ) && self.state_machine().spelling().is_empty()
        {
            self.prefix.invalidate();
        }
        let mut next = self.engine.clone();
        let rollback = (self.legacy()
            && (matches!(action, Action::Legacy(_) | Action::SelectCandidate(_, _))
                || self.state_machine().mode().expression_kind().is_some())
            && (self.state_machine().mode() != InputMode::Main
                || matches!(action, Action::Legacy(InputEvent::Punctuation(_)))
                || self.state_machine().has_mapped_suffix()))
        .then(|| self.engine.clone());
        let action = if !self.legacy() && self.context.purpose != InputPurpose::Text {
            match action {
                Action::InputText(c, _)
                | Action::InputCode(c)
                | Action::InputSymbol(c)
                | Action::Legacy(
                    InputEvent::Char(c)
                    | InputEvent::ShiftLetter(c)
                    | InputEvent::Symbol(c)
                    | InputEvent::Punctuation(c),
                ) => Action::InsertLiteral(c.to_string()),
                Action::InsertLiteral(text) => Action::InsertLiteral(text),
                Action::Space
                | Action::Enter
                | Action::Backspace
                | Action::Cancel
                | Action::CommitPreferred
                | Action::CommitRaw
                | Action::Legacy(
                    InputEvent::Space | InputEvent::Enter | InputEvent::Backspace | InputEvent::Esc,
                ) => {
                    return self.stage(
                        next,
                        None,
                        PlanParts {
                            op: EditSessionOp::NoOp,
                            view: self.view.clone(),
                            consumed: false,
                            unchanged: true,
                            reset_view: false,
                        },
                        false,
                    );
                }
                _ => {
                    return Err(SessionError::Rejected(Rejection::Unavailable(
                        "当前输入框只接受字面文本".into(),
                    )))
                }
            }
        } else {
            action
        };
        let time = self
            .retry_time
            .take()
            .filter(|retry| {
                retry.token == self.token()
                    && retry.context == self.context
                    && retry.action == action
                    && retry.query == self.engine.candidate_window(0, 0).query_revision
            })
            .map(|retry| retry.value);
        let retry_action = action.clone();
        let result = if self.gate {
            next.dispatch_with_time(action, time)
        } else if let Some(c) = self.direct_english(&action) {
            ActionResult {
                disposition: Disposition::Handled,
                transition: Transition::Commit(c.to_string()),
            }
        } else {
            ActionResult {
                disposition: Disposition::NotHandled,
                transition: Transition::None,
            }
        };
        if let Disposition::Rejected(reason) = result.disposition {
            return Err(SessionError::Rejected(reason));
        }
        let current_view = if self.prediction.is_some() {
            SessionView::default()
        } else {
            self.view.clone()
        };
        let mut parts = plan(
            next.state_machine(),
            self.config.basic.show_code_hints,
            result.transition,
            &current_view,
        );
        parts.consumed = dismiss || result.disposition == Disposition::Handled;
        if self.prediction.is_some() {
            parts.unchanged = false;
        }
        let choice = if self.records_frequency() && !next.state_machine().committed_shortcut() {
            self.frequency_choice(&retry_action, &parts.op)
        } else {
            None
        };
        let prepared = self.stage(next, rollback, parts, false)?;
        if let Some(pending) = &mut self.pending {
            pending.frequency_choice = choice;
            pending.predict_after = predict_after && pending.plan.learnable;
            pending.shortcut_attempt = pending
                .next
                .state_machine()
                .shortcut_attempt()
                .map(|value| (retry_action, value));
        }
        Ok(prepared)
    }

    fn stage(
        &mut self,
        next: SemanticEngine,
        rollback: Option<SemanticEngine>,
        mut parts: PlanParts,
        cleanup: bool,
    ) -> Result<PreparedEdit, SessionError> {
        let local_query = self.state_machine().mode().expression_kind().is_some()
            || next.state_machine().mode().expression_kind().is_some()
            || self.state_machine().group_sequence().is_some()
            || next.state_machine().group_sequence().is_some();
        // Group hints are keyboard presentation only, including fully resolved histories.
        if next.state_machine().group_sequence().is_some() {
            parts.op = match parts.op {
                EditSessionOp::CommitThenUpdate {
                    text, replace_len, ..
                } => EditSessionOp::CommitAndReplace { text, replace_len },
                EditSessionOp::CompositionUpdate { .. } if self.context.owns_preedit => {
                    EditSessionOp::EndComposition { delete_text: true }
                }
                EditSessionOp::CompositionUpdate { .. } => EditSessionOp::NoOp,
                other => other,
            };
        }
        if self.closed {
            return Err(SessionError::Closed);
        }
        let target = if self.state_machine().mode().expression_kind().is_some() {
            EditTarget::CurrentSelection
        } else if self.legacy() {
            EditTarget::LegacyRangeFallback
        } else if self.context.owns_preedit {
            EditTarget::OwnedComposition
        } else {
            EditTarget::CurrentSelection
        };
        if !self.legacy() {
            if !self.context.supports_insert
                && matches!(
                    parts.op,
                    EditSessionOp::CommitAndReplace { .. }
                        | EditSessionOp::CommitThenUpdate { .. }
                        | EditSessionOp::CompositionUpdate { .. }
                )
            {
                return Err(SessionError::Rejected(Rejection::Unavailable(
                    "宿主不支持文本编辑".into(),
                )));
            }
            if let EditSessionOp::CommitAndReplace { replace_len, .. }
            | EditSessionOp::CommitThenUpdate { replace_len, .. } = &mut parts.op
            {
                *replace_len = 0;
            }
            if !self.context.supports_preedit {
                parts.op = match parts.op {
                    EditSessionOp::CompositionUpdate { .. }
                    | EditSessionOp::EndComposition { .. } => EditSessionOp::NoOp,
                    EditSessionOp::CommitThenUpdate { text, .. } => {
                        EditSessionOp::CommitAndReplace {
                            text,
                            replace_len: 0,
                        }
                    }
                    other => other,
                };
            }
            if !self.context.owns_preedit
                && matches!(parts.op, EditSessionOp::EndComposition { .. })
            {
                parts.op = EditSessionOp::NoOp;
            }
            if self.context.purpose == InputPurpose::Password {
                parts.view = SessionView::default();
            }
        }
        self.generation += 1;
        if self.legacy() {
            self.engine = next.clone();
        }
        let plan = PreparedEdit {
            learnable: self.gate
                && !next.state_machine().committed_shortcut()
                && !parts
                    .view
                    .expression
                    .as_ref()
                    .is_some_and(|query| query.browsing),
            token: self.token(),
            op: parts.op,
            target,
            preview: if parts.reset_view {
                ViewUpdate::Reset(parts.view)
            } else if parts.unchanged {
                ViewUpdate::Unchanged
            } else {
                ViewUpdate::Replace(parts.view)
            },
            disposition: if parts.consumed {
                Disposition::Handled
            } else {
                Disposition::NotHandled
            },
        };
        self.pending = Some(Pending {
            frequency_choice: None,
            shortcut_attempt: None,
            local_query,
            owned_preedit_before: self.context.owns_preedit,
            previous_prediction: self.prediction.take(),
            predict_after: false,
            plan: plan.clone(),
            next,
            rollback,
            cleanup,
        });
        Ok(plan)
    }

    pub fn acknowledge(&mut self, token: EditToken, outcome: HostOutcome) -> Acknowledged {
        let owns_preedit = self.context.owns_preedit
            && !matches!(
                outcome,
                HostOutcome::OutcomeUnknown
                    | HostOutcome::PartiallyApplied { .. }
                    | HostOutcome::StaleContext
            );
        self.acknowledge_with_ownership(token, outcome, owns_preedit)
    }

    /// Touch adapters must reconfirm ownership of the same range after uncertain
    /// host effects. The default acknowledge conservatively relinquishes it.
    pub fn acknowledge_with_ownership(
        &mut self,
        token: EditToken,
        outcome: HostOutcome,
        owns_preedit: bool,
    ) -> Acknowledged {
        if !self.is_current(token) {
            return Acknowledged {
                status: AckStatus::Stale,
                follow_up: None,
            };
        }
        if !self.legacy() {
            self.context.owns_preedit = owns_preedit;
        }
        let Some(pending) = self.pending.take() else {
            return Acknowledged {
                status: AckStatus::Stale,
                follow_up: None,
            };
        };
        if self.records_frequency()
            && outcome == HostOutcome::Applied
            && matches!(
                pending.plan.op,
                EditSessionOp::CommitThenUpdate { .. } | EditSessionOp::CommitAndReplace { .. }
            )
        {
            self.frequency_tracker.committed(pending.frequency_choice);
        }
        self.last_outcome = Some(outcome);
        let mut confirmed = pending.plan.op.clone();
        if pending.owned_preedit_before {
            // Replacing our preedit does not delete already confirmed context.
            match &mut confirmed {
                EditSessionOp::CommitAndReplace { replace_len, .. }
                | EditSessionOp::CommitThenUpdate { replace_len, .. } => *replace_len = 0,
                _ => {}
            }
        }
        if pending.plan.learnable {
            self.prefix.acknowledged(token, &confirmed, outcome);
        } else if outcome != HostOutcome::RejectedBeforeWrite {
            self.prefix.invalidate();
        }
        let committed = pending.predict_after
            && matches!(&pending.plan.op, EditSessionOp::CommitAndReplace { text, .. } | EditSessionOp::CommitThenUpdate { text, .. } if !text.is_empty());
        let status = match outcome {
            HostOutcome::Applied => {
                self.engine = pending.next;
                if let EditSessionOp::CommitAndReplace { text, .. }
                | EditSessionOp::CommitThenUpdate { text, .. } = &pending.plan.op
                {
                    self.engine.remember_commit(text);
                }
                self.published_engine = self.engine.clone();
                if let ViewUpdate::Replace(view) | ViewUpdate::Reset(view) = pending.plan.preview {
                    self.view = view;
                }
                self.cleanup = None;
                match pending.plan.op {
                    EditSessionOp::CompositionUpdate { .. }
                    | EditSessionOp::CommitThenUpdate { .. } => {
                        self.context.owns_preedit = self.context.supports_preedit
                    }
                    EditSessionOp::EndComposition { .. }
                    | EditSessionOp::CommitAndReplace { .. } => self.context.owns_preedit = false,
                    _ => {}
                }
                if committed {
                    self.publish_predictions(false);
                }
                AckStatus::Published
            }
            HostOutcome::RejectedBeforeWrite
                if !pending.cleanup
                    && (!self.legacy()
                        || pending.rollback.is_some()
                        || pending.previous_prediction.is_some()) =>
            {
                if let Some(previous) = pending.rollback {
                    self.engine = previous;
                }
                self.retry_time = pending.shortcut_attempt.map(|(action, value)| RetryTime {
                    token,
                    query: self.engine.candidate_window(0, 0).query_revision,
                    context: self.context,
                    action,
                    value,
                });
                self.prediction = pending.previous_prediction;
                AckStatus::Retained
            }
            HostOutcome::StaleContext => {
                self.invalidate_context(self.context, false);
                AckStatus::Stale
            }
            _ => {
                // Only advance the quote side if the host confirmed a write.
                let source = if matches!(
                    outcome,
                    HostOutcome::PartiallyApplied {
                        completed_steps: 1..
                    }
                ) {
                    &pending.next
                } else {
                    &self.published_engine
                };
                self.engine.reset_after_failure(source);
                self.engine.invalidate_query();
                self.published_engine = self.engine.clone();
                self.view = SessionView::default();
                let delete = self.cleanup.unwrap_or(matches!(
                    pending.plan.op,
                    EditSessionOp::EndComposition { delete_text: true }
                ));
                self.cleanup = ((self.legacy() && !pending.local_query)
                    || self.context.owns_preedit)
                    .then_some(delete);
                if self.cleanup.is_some() {
                    AckStatus::NeedsCleanup
                } else {
                    AckStatus::Retained
                }
            }
        };
        let follow_up = self
            .deferred_runtime
            .take()
            .and_then(|runtime| self.apply_runtime(runtime).ok().flatten());
        Acknowledged { status, follow_up }
    }

    fn cleared(
        &mut self,
        next: SemanticEngine,
        op: EditSessionOp,
        cleanup: bool,
    ) -> Result<PreparedEdit, SessionError> {
        self.stage(
            next,
            None,
            PlanParts {
                op,
                view: SessionView::default(),
                consumed: true,
                unchanged: false,
                reset_view: true,
            },
            cleanup,
        )
    }
    pub fn recover(&mut self) -> Result<Option<PreparedEdit>, SessionError> {
        if self.closed {
            return Err(SessionError::Closed);
        }
        let Some(delete_text) = self.cleanup else {
            return Ok(None);
        };
        self.cleared(
            self.engine.clone(),
            EditSessionOp::EndComposition { delete_text },
            true,
        )
        .map(Some)
    }
    /// Gate is the Windows OS bypass switch, distinct from persistent English lookup.
    pub fn set_input_gate(&mut self, enabled: bool) -> Result<Option<PreparedEdit>, SessionError> {
        if self.closed {
            return Err(SessionError::Closed);
        }
        if self.gate == enabled {
            return Ok(None);
        }
        self.gate = enabled;
        self.clear_prediction_context();
        if enabled {
            return Ok(None);
        }
        let mut next = self.engine.clone();
        let temporary =
            next.temporary_mode().is_some() || next.state_machine().mode() == InputMode::Menu;
        let op = if next.state_machine().mode().expression_kind().is_some() {
            EditSessionOp::NoOp
        } else if temporary {
            EditSessionOp::EndComposition { delete_text: true }
        } else if !next.state_machine().spelling().is_empty() {
            EditSessionOp::CommitAndReplace {
                text: next.state_machine().spelling().to_owned(),
                replace_len: next.state_machine().spelling().chars().count(),
            }
        } else {
            EditSessionOp::EndComposition { delete_text: false }
        };
        next.reset_context();
        next.invalidate_query();
        self.cleared(next, op, false).map(Some)
    }
    pub fn lose_focus(&mut self) -> Result<PreparedEdit, SessionError> {
        self.frequency_tracker = Default::default();
        self.clear_prediction_context();
        let temporary = self.engine.temporary_mode().is_some()
            || self.state_machine().mode() == InputMode::Menu;
        let op = self.finish_operation(temporary);
        let mut next = self.engine.clone();
        next.reset_context();
        next.invalidate_query();
        self.cleared(next, op, false)
    }

    fn finish_operation(&self, temporary: bool) -> EditSessionOp {
        if self.state_machine().mode().expression_kind().is_some()
            || self.state_machine().group_sequence().is_some()
        {
            return EditSessionOp::NoOp;
        }
        // Local preedit has no host range to finish: preserve a base round by
        // inserting its raw text while the old connection is still valid.
        if !self.legacy()
            && !self.context.supports_preedit
            && !temporary
            && !self.state_machine().spelling().is_empty()
        {
            EditSessionOp::CommitAndReplace {
                text: self.state_machine().spelling().to_owned(),
                replace_len: 0,
            }
        } else {
            EditSessionOp::EndComposition {
                delete_text: temporary,
            }
        }
    }
    /// A dead connection/terminated composition cannot be cleaned through the new selection.
    pub fn invalidate_context(&mut self, context: HostContext, preserve_base: bool) {
        self.frequency_tracker = Default::default();
        self.clear_prediction_context();
        self.prefix.bind(
            context.editor,
            context.epoch,
            (self.config.prediction.enabled || self.config.personal.predict)
                && context.purpose == InputPurpose::Text
                && context.allows_assistance,
        );
        self.generation += 1;
        self.pending = None;
        self.cleanup = None;
        self.context = context;
        if self.config.frequency.rank {
            self.load_frequency();
        }
        if preserve_base {
            self.engine.reset_context();
        } else {
            let mut sm = self.state_machine().clone();
            sm.reset();
            sm.clear_quotes();
            self.engine = SemanticEngine::new(sm, self.engine.profile);
        }
        self.engine.invalidate_query();
        if let Some(runtime) = self.deferred_runtime.take() {
            let base = self.engine.base_mode();
            self.engine = SemanticEngine::new(self.loaded_machine(&runtime), self.engine.profile);
            if preserve_base && base == BaseMode::English {
                self.engine.dispatch(Action::SetBaseMode(BaseMode::English));
            }
            self.config = runtime.config.clone();
            self.resources = Arc::clone(&runtime);
            self.prediction_dict = Arc::clone(&runtime.dict);
            self.revision = runtime.revision;
        }
        let _ = self.engine.set_expression_context(
            context.purpose == InputPurpose::Text && context.allows_assistance,
        );
        self.published_engine = self.engine.clone();
        self.view = SessionView::default();
        self.prefix.bind(
            context.editor,
            context.epoch,
            (self.config.prediction.enabled || self.config.personal.predict)
                && context.purpose == InputPurpose::Text
                && context.allows_assistance,
        );
    }
    pub fn host_terminated(&mut self) {
        self.frequency_tracker = Default::default();
        let mut context = self.context;
        context.owns_preedit = false;
        context.epoch += 1;
        self.invalidate_context(context, !self.legacy());
    }
    pub fn close(&mut self) {
        self.host_terminated();
        self.closed = true;
        self.deferred_runtime = None;
    }

    pub fn apply_runtime(
        &mut self,
        runtime: Arc<RuntimeSnapshot>,
    ) -> Result<Option<PreparedEdit>, SessionError> {
        if self.closed {
            return Err(SessionError::Closed);
        }
        if !runtime.config.frequency.record
            || runtime.system_table_path != self.resources.system_table_path
        {
            self.frequency_tracker = Default::default();
        }
        if runtime.revision == self.revision {
            return Ok(None);
        }
        if !self.legacy()
            && (runtime.revision < self.revision
                || self
                    .deferred_runtime
                    .as_ref()
                    .is_some_and(|r| r.revision > runtime.revision))
        {
            return Ok(None);
        }
        if !self.legacy()
            && (self.pending.is_some()
                || (self.state_machine().group_sequence().is_some()
                    && self.config.shortcuts == runtime.config.shortcuts))
        {
            self.deferred_runtime = Some(runtime);
            return Ok(None);
        }
        // Ordinary composition may survive a prediction-only switch. A completed
        // date lookup (including a failed or retryable one) belongs to its runtime
        // version and must follow the normal reload cleanup instead.
        if self.pending.is_none()
            && self.state_machine().shortcut_attempt().is_none()
            && self.retry_time.is_none()
            && self.only_prediction_changed(&runtime)
        {
            self.ranked_locally = false;
            self.engine
                .rebind_equivalent_dictionary(Arc::clone(&runtime.dict));
            self.config = runtime.config.clone();
            self.revision = runtime.revision;
            self.resources = Arc::clone(&runtime);
            self.prediction_dict = Arc::clone(&runtime.dict);
            self.clear_prediction_context();
            self.prefix.bind(
                self.context.editor,
                self.context.epoch,
                (self.config.prediction.enabled || self.config.personal.predict)
                    && self.context.allows_assistance
                    && self.context.purpose == InputPurpose::Text,
            );
            self.generation += 1;
            self.engine.invalidate_query();
            self.published_engine = self.engine.clone();
            return Ok(None);
        }
        let temporary = self.engine.temporary_mode().is_some()
            || self.state_machine().mode() == InputMode::Menu;
        let op = self.finish_operation(temporary);
        let mut next = SemanticEngine::new(self.loaded_machine(&runtime), self.engine.profile);
        let _ = next.set_expression_context(
            self.context.purpose == InputPurpose::Text && self.context.allows_assistance,
        );
        if !self.legacy() && self.engine.base_mode() == BaseMode::English {
            next.dispatch(Action::SetBaseMode(BaseMode::English));
        }
        self.config = runtime.config.clone();
        self.resources = Arc::clone(&runtime);
        self.prediction_dict = Arc::clone(&runtime.dict);
        self.clear_prediction_context();
        self.prefix.bind(
            self.context.editor,
            self.context.epoch,
            (self.config.prediction.enabled || self.config.personal.predict)
                && self.context.purpose == InputPurpose::Text
                && self.context.allows_assistance,
        );
        self.revision = runtime.revision;
        // Runtime adoption is a control fact: cleanup failure never restores an older resource set.
        self.engine = next.clone();
        if self.config.frequency.rank {
            self.load_frequency();
            next = self.engine.clone();
        }
        self.cleared(next, op, false).map(Some)
    }
    fn only_prediction_changed(&self, runtime: &RuntimeSnapshot) -> bool {
        if !self.ranked_locally
            && self.config.prediction == runtime.config.prediction
            && self.config.personal == runtime.config.personal
        {
            return false;
        }
        let mut previous = self.config.clone();
        previous.prediction = runtime.config.prediction.clone();
        previous.personal = runtime.config.personal.clone();
        let dictionaries_equal = |a: &Option<Arc<Dictionary>>, b: &Option<Arc<Dictionary>>| {
            a.as_ref().map(|d| (d.entries(), d.table_config()))
                == b.as_ref().map(|d| (d.entries(), d.table_config()))
        };
        serde_json::to_value(&previous).ok() == serde_json::to_value(&runtime.config).ok()
            && self.resources.dict.entries() == runtime.dict.entries()
            && self.resources.dict.table_config() == runtime.dict.table_config()
            && dictionaries_equal(&self.resources.temporary.pinyin, &runtime.temporary.pinyin)
            && dictionaries_equal(
                &self.resources.temporary.english,
                &runtime.temporary.english,
            )
            && self.resources.temporary.load_errors == runtime.temporary.load_errors
            && expression_resources_equal(&self.resources.expressions, &runtime.expressions)
    }
}

fn expression_resources_equal(
    previous: &crate::expressions::ExpressionResources,
    next: &crate::expressions::ExpressionResources,
) -> bool {
    crate::expressions::ExpressionKind::ALL
        .into_iter()
        .all(|kind| {
            let a = previous.resource(kind);
            let b = next.resource(kind);
            a.path == b.path
                && a.error == b.error
                && a.library.as_ref().map(|library| library.document())
                    == b.library.as_ref().map(|library| library.document())
        })
}
fn plan(
    sm: &StateMachine,
    show_hints: bool,
    transition: Transition,
    current: &SessionView,
) -> PlanParts {
    let mut view = SessionView {
        shortcut_error: sm.shortcut_error().map(str::to_owned),
        ..SessionView::default()
    };
    let mut unchanged = false;
    let mut consumed = true;
    let mut op = match transition {
        Transition::None => {
            unchanged = true;
            view = current.clone();
            EditSessionOp::NoOp
        }
        Transition::Commit(text) => EditSessionOp::CommitAndReplace {
            text,
            replace_len: 0,
        },
        Transition::Candidates {
            spelling,
            candidates,
            code_hints,
            page,
            total_pages,
        } => {
            if sm.mode() != InputMode::Main {
                set_candidates(
                    &mut view,
                    &spelling,
                    candidates,
                    code_hints,
                    page,
                    total_pages,
                    true,
                );
                if spelling.is_empty() {
                    EditSessionOp::EndComposition { delete_text: true }
                } else {
                    EditSessionOp::CompositionUpdate {
                        spelling,
                        attr: DisplayAttrKind::Input,
                    }
                }
            } else {
                if spelling.is_empty() {
                    EditSessionOp::EndComposition { delete_text: true }
                } else {
                    set_candidates(
                        &mut view,
                        &spelling,
                        candidates,
                        code_hints,
                        page,
                        total_pages,
                        show_hints,
                    );
                    EditSessionOp::CompositionUpdate {
                        spelling,
                        attr: DisplayAttrKind::Converted,
                    }
                }
            }
        }
        Transition::CommitThenCandidates {
            text,
            replace_len,
            spelling,
            candidates,
            code_hints,
            page,
            total_pages,
        } => {
            set_candidates(
                &mut view,
                &spelling,
                candidates,
                code_hints,
                page,
                total_pages,
                show_hints,
            );
            EditSessionOp::CommitThenUpdate {
                text,
                replace_len,
                spelling,
                attr: DisplayAttrKind::Converted,
            }
        }
        Transition::SpellingUpdated(spelling) => {
            view.visible = !spelling.is_empty();
            view.spelling = spelling.clone();
            if spelling.is_empty() {
                EditSessionOp::EndComposition { delete_text: true }
            } else {
                EditSessionOp::CompositionUpdate {
                    spelling,
                    attr: DisplayAttrKind::Input,
                }
            }
        }
        Transition::CommitThenSpelling {
            text,
            replace_len,
            spelling,
        } => {
            view.visible = !spelling.is_empty();
            view.spelling = spelling.clone();
            EditSessionOp::CommitThenUpdate {
                text,
                replace_len,
                spelling,
                attr: DisplayAttrKind::Input,
            }
        }
        Transition::Cleared => EditSessionOp::EndComposition { delete_text: true },
        Transition::Passthrough(_) => {
            unchanged = true;
            view = current.clone();
            consumed = false;
            EditSessionOp::NoOp
        }
    };
    if sm.mode() != InputMode::Main {
        view.visible = true;
        view.spelling = sm.spelling().to_owned();
    }
    view.mode = sm.mode();
    for (index, item) in view.items.iter_mut().enumerate() {
        if sm.is_shortcut_candidate(sm.candidate_offset() + index) {
            item.hint = "日期时间".into();
        }
    }
    view.expression = sm.expression_view();
    if view.expression.is_some()
        || (current.expression.is_some()
            && matches!(
                op,
                EditSessionOp::EndComposition { .. } | EditSessionOp::CompositionUpdate { .. }
            ))
    {
        // Query words and codes are local UI state. Never start, update or finish
        // host composition for this round, including cancellation and empty results.
        // A browsing palette remains open after selection; only its explicit
        // candidate commit may cross the host boundary while the query survives.
        if !(view.expression.as_ref().is_some_and(|query| query.browsing)
            && matches!(op, EditSessionOp::CommitAndReplace { .. }))
        {
            op = EditSessionOp::NoOp;
        }
        view.preedit_kind = None;
    }
    view.preedit_kind = match &op {
        EditSessionOp::CompositionUpdate { attr, .. }
        | EditSessionOp::CommitThenUpdate { attr, .. } => Some(*attr),
        _ => view.preedit_kind,
    };
    PlanParts {
        reset_view: false,
        unchanged,
        op,
        view,
        consumed,
    }
}

fn set_candidates(
    view: &mut SessionView,
    spelling: &str,
    candidates: Vec<String>,
    hints: Vec<String>,
    page: usize,
    total_pages: usize,
    show_hints: bool,
) {
    view.visible = true;
    view.spelling = spelling.to_string();
    view.page = page;
    view.total_pages = total_pages;
    view.items = candidates
        .into_iter()
        .enumerate()
        .map(|(i, text)| PresentationItem {
            text,
            hint: if show_hints {
                hints.get(i).cloned().unwrap_or_default()
            } else {
                String::new()
            },
        })
        .collect();
}
