//! Platform-independent character intent. Legacy events retain their exact routing.
use super::*;
use crate::candidates::*;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT_ENGINE: AtomicU64 = AtomicU64::new(1);

/// Persistent selection; a temporary capability never overwrites this choice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BaseMode {
    #[default]
    Main,
    English,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TemporaryMode {
    Pinyin,
    English,
    Emoji,
    Kaomoji,
    Kana,
    Math,
    Punctuation,
    Symbols,
    Greek,
    Cyrillic,
    Latin,
    Phonetic,
    Enclosed,
    Numbers,
    Arrows,
    Currency,
    Units,
    Shapes,
    BoxDrawing,
    Braille,
    Music,
    Diacritics,
}

impl TemporaryMode {
    fn expression_kind(self) -> Option<crate::expressions::ExpressionKind> {
        match self {
            Self::Emoji => Some(crate::expressions::ExpressionKind::Emoji),
            Self::Kaomoji => Some(crate::expressions::ExpressionKind::Kaomoji),
            Self::Kana => Some(crate::expressions::ExpressionKind::Kana),
            Self::Math => Some(crate::expressions::ExpressionKind::Math),
            Self::Punctuation => Some(crate::expressions::ExpressionKind::Punctuation),
            Self::Symbols => Some(crate::expressions::ExpressionKind::Symbols),
            Self::Greek => Some(crate::expressions::ExpressionKind::Greek),
            Self::Cyrillic => Some(crate::expressions::ExpressionKind::Cyrillic),
            Self::Latin => Some(crate::expressions::ExpressionKind::Latin),
            Self::Phonetic => Some(crate::expressions::ExpressionKind::Phonetic),
            Self::Enclosed => Some(crate::expressions::ExpressionKind::Enclosed),
            Self::Numbers => Some(crate::expressions::ExpressionKind::Numbers),
            Self::Arrows => Some(crate::expressions::ExpressionKind::Arrows),
            Self::Currency => Some(crate::expressions::ExpressionKind::Currency),
            Self::Units => Some(crate::expressions::ExpressionKind::Units),
            Self::Shapes => Some(crate::expressions::ExpressionKind::Shapes),
            Self::BoxDrawing => Some(crate::expressions::ExpressionKind::BoxDrawing),
            Self::Braille => Some(crate::expressions::ExpressionKind::Braille),
            Self::Music => Some(crate::expressions::ExpressionKind::Music),
            Self::Diacritics => Some(crate::expressions::ExpressionKind::Diacritics),

            _ => None,
        }
    }
}

/// Availability is independent of menu bindings and text completion availability.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Capability {
    pub available: bool,
    pub candidate_support: bool,
    pub reason: Option<String>,
}

/// Input policy, independent of the operating system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BehaviorProfile {
    LegacyV1,
    TouchV1,
}

/// Normal text is classified by the engine; literal text explicitly bypasses lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TextIntent {
    Normal,
    /// One-shot Shift, as distinct from a locked uppercase keyboard.
    Shifted,
    Literal,
}

/// Semantic actions do not contain platform key codes or display coordinates.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    BindMapping(
        crate::group_input::MappingIdentity,
        crate::group_input::Definition,
    ),
    InputGroup(crate::group_input::MappingIdentity, String),
    ResolveGroup(QueryRevision, usize, char),
    ResolveGroupCode(QueryRevision, String),
    ClearGroupResolution(QueryRevision, usize),
    UndoGroupResolution(QueryRevision),
    Legacy(InputEvent),
    InputCode(char),
    InputText(char, TextIntent),
    InputSymbol(char),
    InsertLiteral(String),
    CommitPreferred,
    CommitRaw,
    Space,
    Enter,
    Backspace,
    Cancel,
    MoveCandidatePage(bool),
    SetBaseMode(BaseMode),
    BeginTemporary(TemporaryMode),
    EndTemporary,
    OpenModeChooser,
    ChooseMode(TemporaryMode),
    CloseModeChooser,
    FindExpressions,
    BrowseExpressions,
    EditExpressionQuery,
    SetExpressionInput(crate::candidates::ExpressionInput),
    ClearExpressionQuery,
    SelectCandidate(QueryRevision, CandidateId),
}

impl From<InputEvent> for Action {
    fn from(event: InputEvent) -> Self {
        Self::Legacy(event)
    }
}

/// A rejection never doubles as a platform key passthrough.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Rejection {
    InvalidCode,
    TextTooLong,
    Unavailable(String),
    StaleCandidate,
}

/// Dispatch classification, kept separate from visible changes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Disposition {
    Handled,
    NotHandled,
    Rejected(Rejection),
}

/// A transition may leave the visible view unchanged while consuming an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionResult {
    pub disposition: Disposition,
    pub transition: Transition,
}

impl ActionResult {
    pub(super) fn from_transition(transition: Transition) -> Self {
        let disposition = if matches!(transition, Transition::Passthrough(_)) {
            Disposition::NotHandled
        } else {
            Disposition::Handled
        };
        Self {
            disposition,
            transition,
        }
    }
    pub(super) fn rejected(reason: Rejection) -> Self {
        Self {
            disposition: Disposition::Rejected(reason),
            transition: Transition::None,
        }
    }
}

/// Owns one input buffer and shares immutable dictionaries. No I/O in dispatch/query.
#[derive(Clone)]
pub struct SemanticEngine {
    pub(super) mapping: Option<Arc<crate::group_input::BoundMapping>>,
    pub(super) sm: StateMachine,
    pub profile: BehaviorProfile,
    base: BaseMode,
    temporary: Option<TemporaryMode>,
    digit_before_punctuation: bool,
    query_revision: QueryRevision,
    view_revision: u64,
}

impl SemanticEngine {
    pub fn new(sm: StateMachine, profile: BehaviorProfile) -> Self {
        Self {
            mapping: None,
            sm,
            profile,
            base: BaseMode::Main,
            temporary: None,
            digit_before_punctuation: false,
            query_revision: QueryRevision {
                engine: NEXT_ENGINE.fetch_add(1, Ordering::Relaxed),
                version: 0,
            },
            view_revision: 0,
        }
    }
    pub(crate) fn remember_commit(&mut self, text: &str) {
        self.sm.remember_commit(text);
    }

    pub fn state_machine(&self) -> &StateMachine {
        &self.sm
    }

    pub(crate) fn punctuation_label(&self, key: char) -> Option<&str> {
        if self.digit_before_punctuation
            || self.sm.mode != InputMode::Main
            || self.sm.dict.table_config().charset.contains(key)
        {
            return None;
        }
        self.sm.mapped_punctuation(key)
    }

    pub(crate) fn set_width(&mut self, width: CharacterWidth) {
        self.sm.width = width;
    }

    pub(crate) fn set_frequency(&mut self, ranking: Arc<crate::frequency::Ranking>) {
        self.sm.frequency = ranking;
    }

    /// Keep the input state when a settings reload has verified that all rows
    /// are identical. Future prefix indices refer to the new allocation.
    pub(crate) fn rebind_equivalent_dictionary(&mut self, dict: Arc<crate::Dictionary>) {
        self.sm.dict = dict;
    }

    pub(crate) fn refresh_ranked_dictionary(&mut self, dict: Arc<crate::Dictionary>) -> Transition {
        self.sm.dict = dict;
        self.sm.page = 0;
        self.sm.appended = None;
        self.sm.candidates_snapshot();
        self.invalidate_query();
        Transition::Candidates {
            spelling: self.sm.spelling.clone(),
            candidates: self.sm.candidates.clone(),
            code_hints: self.sm.code_hints.clone(),
            page: self.sm.page,
            total_pages: self.sm.total_pages(),
        }
    }

    /// Refresh auxiliary candidates when the host's privacy policy changes.
    pub(crate) fn set_expression_context(&mut self, allowed: bool) -> Option<Transition> {
        if self.sm.expressions_allowed == allowed {
            return None;
        }
        self.sm.expressions_allowed = allowed;
        if !allowed {
            self.sm.recent_commits = Arc::default();
        }
        if !allowed && self.sm.expression_query.is_some() {
            let previous = self
                .sm
                .expression_query
                .as_ref()
                .and_then(|q| q.return_temporary);
            let transition = self.sm.exit_expression();
            self.temporary = previous;
            self.invalidate_query();
            return Some(transition);
        }
        self.sm.appended = None;
        self.sm.page = 0;
        self.invalidate_query();
        if self.sm.mode == InputMode::Menu {
            return Some(self.sm.refresh_temporary());
        }
        if self.sm.spelling.is_empty() {
            return None;
        }
        match self.sm.mode {
            InputMode::Main if !self.sm.has_buffered_punctuation() => {
                self.sm.candidates_snapshot();
                Some(Transition::Candidates {
                    spelling: self.sm.spelling.clone(),
                    candidates: self.sm.candidates.clone(),
                    code_hints: self.sm.code_hints.clone(),
                    page: self.sm.page,
                    total_pages: self.sm.total_pages(),
                })
            }
            InputMode::Pinyin => Some(self.sm.refresh_temporary()),
            _ => None,
        }
    }

    /// Read-only window query. Full lookup is performed only on explicit queries,
    /// never duplicated on the Windows key path; only the bounded window is copied.
    pub fn candidate_window(&self, offset: usize, count: usize) -> CandidateWindow {
        if let Some(matches) = self
            .sm
            .group_matches
            .as_ref()
            .filter(|_| self.sm.appended.is_none())
        {
            let total = matches.matches.candidates.len();
            let offset = offset.min(total);
            return CandidateWindow {
                query_revision: self.query_revision,
                view_revision: self.view_revision,
                total,
                offset,
                candidates: (offset..(offset + count.min(MAX_WINDOW)).min(total))
                    .filter_map(|index| matches.candidate(index))
                    .collect(),
            };
        }
        if self.sm.mode == InputMode::Menu {
            let all = self.sm.menu_candidates();
            let offset = offset.min(all.len());
            return CandidateWindow {
                query_revision: self.query_revision,
                view_revision: self.view_revision,
                total: all.len(),
                offset,
                candidates: all
                    .into_iter()
                    .enumerate()
                    .skip(offset)
                    .take(count.min(MAX_WINDOW))
                    .map(|(i, (text, reason))| Candidate {
                        expression_kind: None,
                        id: CandidateId(i),
                        text,
                        exact: true,
                        hints: if reason.is_empty() {
                            vec![]
                        } else {
                            vec![CandidateHint::ExpressionMatch(reason)]
                        },
                    })
                    .collect(),
            };
        }
        if self.sm.expression_query.is_some() {
            let total = self.sm.total_candidates;
            let offset = offset.min(total);
            return CandidateWindow {
                query_revision: self.query_revision,
                view_revision: self.view_revision,
                total,
                offset,
                candidates: (offset..offset.saturating_add(count.min(MAX_WINDOW)).min(total))
                    .filter_map(|i| self.sm.expression_candidate(i))
                    .collect(),
            };
        }
        if self.sm.appended.is_some() {
            let total = self.sm.total_candidates;
            let offset = offset.min(total);
            let end = offset.saturating_add(count.min(MAX_WINDOW)).min(total);
            return CandidateWindow {
                query_revision: self.query_revision,
                view_revision: self.view_revision,
                total,
                offset,
                candidates: (offset..end)
                    .filter_map(|index| self.sm.appended_candidate(index))
                    .collect(),
            };
        }
        if self.sm.is_repeat_query() {
            let rows = self.sm.candidates();
            let offset = offset.min(rows.len());
            return CandidateWindow {
                query_revision: self.query_revision,
                view_revision: self.view_revision,
                total: rows.len(),
                offset,
                candidates: rows
                    .iter()
                    .enumerate()
                    .skip(offset)
                    .take(count.min(MAX_WINDOW))
                    .map(|(index, text)| Candidate {
                        id: CandidateId(index),
                        text: text.clone(),
                        exact: false,
                        expression_kind: None,
                        hints: Vec::new(),
                    })
                    .collect(),
            };
        }
        let dict = match self.sm.mode {
            InputMode::Main => Some(&self.sm.dict),
            InputMode::Pinyin => self.sm.temporary.pinyin.as_ref(),
            InputMode::English => self.sm.temporary.english.as_ref(),
            InputMode::Menu
            | InputMode::Emoji
            | InputMode::Kaomoji
            | InputMode::Kana
            | InputMode::Math
            | InputMode::Punctuation
            | InputMode::Symbols => None,
            InputMode::Greek => None,
            InputMode::Cyrillic => None,
            InputMode::Latin => None,
            InputMode::Phonetic => None,
            InputMode::Enclosed => None,
            InputMode::Numbers => None,
            InputMode::Arrows => None,
            InputMode::Currency => None,
            InputMode::Units => None,
            InputMode::Shapes => None,
            InputMode::BoxDrawing => None,
            InputMode::Braille => None,
            InputMode::Music => None,
            InputMode::Diacritics => None,
        };
        let count = count.min(MAX_WINDOW);
        let (total, page) = if let Some(dict) =
            dict.filter(|_| !self.sm.spelling.is_empty() && !self.sm.candidates.is_empty())
        {
            let options = SearchOptions {
                prefer_exact: true,
                limit: dict.len(),
            };
            if self.sm.mode == InputMode::Main {
                self.sm.main_window(self.sm.lookup_key(), offset, count)
            } else {
                let all = dict.search_literal(&self.sm.spelling, options);
                (
                    all.len(),
                    all.into_iter().skip(offset).take(count).collect(),
                )
            }
        } else {
            (0, Vec::new())
        };
        let offset = offset.min(total);
        let candidates = page
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let hints = if self.sm.mode == InputMode::Main {
                    entry
                        .code
                        .strip_prefix(self.sm.lookup_key())
                        .filter(|s| !s.is_empty())
                        .map(|s| vec![CandidateHint::CodeSuffix(s.to_owned())])
                        .unwrap_or_default()
                } else if self.sm.dict.table_config().temporary.reverse_lookup {
                    self.sm
                        .temporary
                        .reverse
                        .as_ref()
                        .map(|r| r.codes(&entry.word))
                        .filter(|codes| !codes.is_empty())
                        .map(|codes| vec![CandidateHint::ReverseCodes(codes.to_vec())])
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                Candidate {
                    expression_kind: None,
                    id: CandidateId(offset + index),
                    text: entry.word.clone(),
                    exact: entry.code == self.sm.spelling,
                    hints,
                }
            })
            .collect();
        CandidateWindow {
            query_revision: self.query_revision,
            view_revision: self.view_revision,
            total,
            offset,
            candidates,
        }
    }

    /// A context/runtime change invalidates even identical candidate texts.
    pub fn invalidate_query(&mut self) {
        self.query_revision.version += 1;
        self.view_revision += 1;
    }
    pub fn base_mode(&self) -> BaseMode {
        self.base
    }
    pub fn temporary_mode(&self) -> Option<TemporaryMode> {
        if self.profile == BehaviorProfile::LegacyV1 {
            match self.sm.mode {
                InputMode::Pinyin => Some(TemporaryMode::Pinyin),
                InputMode::English => Some(TemporaryMode::English),
                InputMode::Emoji => Some(TemporaryMode::Emoji),
                InputMode::Kaomoji => Some(TemporaryMode::Kaomoji),
                InputMode::Kana => Some(TemporaryMode::Kana),
                InputMode::Math => Some(TemporaryMode::Math),
                InputMode::Punctuation => Some(TemporaryMode::Punctuation),
                InputMode::Symbols => Some(TemporaryMode::Symbols),
                InputMode::Greek => Some(TemporaryMode::Greek),
                InputMode::Cyrillic => Some(TemporaryMode::Cyrillic),
                InputMode::Latin => Some(TemporaryMode::Latin),
                InputMode::Phonetic => Some(TemporaryMode::Phonetic),
                InputMode::Enclosed => Some(TemporaryMode::Enclosed),
                InputMode::Numbers => Some(TemporaryMode::Numbers),
                InputMode::Arrows => Some(TemporaryMode::Arrows),
                InputMode::Currency => Some(TemporaryMode::Currency),
                InputMode::Units => Some(TemporaryMode::Units),
                InputMode::Shapes => Some(TemporaryMode::Shapes),
                InputMode::BoxDrawing => Some(TemporaryMode::BoxDrawing),
                InputMode::Braille => Some(TemporaryMode::Braille),
                InputMode::Music => Some(TemporaryMode::Music),
                InputMode::Diacritics => Some(TemporaryMode::Diacritics),

                _ => None,
            }
        } else {
            self.temporary
        }
    }

    pub fn capability(&self, mode: TemporaryMode) -> Capability {
        let tables = &self.sm.temporary;
        match mode {
            TemporaryMode::Pinyin => Capability {
                available: tables.pinyin.is_some(),
                candidate_support: tables.pinyin.is_some(),
                reason: tables
                    .pinyin_error
                    .clone()
                    .or_else(|| tables.pinyin.is_none().then(|| "未配置拼音码表".into())),
            },
            TemporaryMode::English => Capability {
                available: self.profile == BehaviorProfile::TouchV1
                    || tables.english_error.is_none(),
                candidate_support: tables.english.is_some(),
                reason: tables.english_error.clone(),
            },
            TemporaryMode::Emoji => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Emoji),
            TemporaryMode::Kaomoji => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Kaomoji),
            TemporaryMode::Kana => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Kana),
            TemporaryMode::Math => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Math),
            TemporaryMode::Punctuation => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Punctuation),
            TemporaryMode::Symbols => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Symbols),
            TemporaryMode::Greek => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Greek),
            TemporaryMode::Cyrillic => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Cyrillic),
            TemporaryMode::Latin => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Latin),
            TemporaryMode::Phonetic => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Phonetic),
            TemporaryMode::Enclosed => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Enclosed),
            TemporaryMode::Numbers => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Numbers),
            TemporaryMode::Arrows => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Arrows),
            TemporaryMode::Currency => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Currency),
            TemporaryMode::Units => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Units),
            TemporaryMode::Shapes => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Shapes),
            TemporaryMode::BoxDrawing => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::BoxDrawing),
            TemporaryMode::Braille => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Braille),
            TemporaryMode::Music => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Music),
            TemporaryMode::Diacritics => self
                .sm
                .expression_capability(crate::expressions::ExpressionKind::Diacritics),
        }
    }

    /// End a round without changing the persistent mode; old StateMachine::reset stays unchanged.
    pub fn clear_composition(&mut self) {
        if self.sm.expression_query.is_some() {
            self.end_temporary();
            return;
        }
        let mode = self.sm.mode;
        self.sm.reset();
        self.sm.mode = mode;
        if mode != InputMode::Main {
            self.sm.refresh_temporary();
        }
        self.invalidate_query();
    }

    /// Cancel the temporary overlay and return to the persistent base mode.
    pub fn end_temporary(&mut self) {
        self.sm.reset();
        self.temporary = None;
        if self.base == BaseMode::English {
            self.sm.mode = InputMode::English;
        }
        self.invalidate_query();
    }

    pub fn reset_context(&mut self) {
        self.end_temporary();
        self.sm.clear_quotes();
        self.digit_before_punctuation = false;
    }

    pub(crate) fn reset_after_failure(&mut self, confirmed: &Self) {
        self.end_temporary();
        self.sm.quote_second = confirmed.sm.quote_second;
        self.digit_before_punctuation = false;
    }

    fn persistent_english(&self) -> bool {
        self.base == BaseMode::English && self.temporary.is_none()
    }

    fn change_mode(
        &mut self,
        base: Option<BaseMode>,
        temporary: Option<TemporaryMode>,
    ) -> ActionResult {
        if let Some(kind) = temporary.and_then(TemporaryMode::expression_kind) {
            if self.temporary_mode() == temporary {
                return ActionResult::from_transition(Transition::None);
            }
            return match self.sm.begin_expression(kind, self.temporary_mode()) {
                Ok(transition) => {
                    self.temporary = temporary;
                    ActionResult::from_transition(transition)
                }
                Err(reason) => ActionResult::rejected(Rejection::Unavailable(reason)),
            };
        }
        if self
            .sm
            .expression_view()
            .is_some_and(|q| !q.text.is_empty() || !self.sm.spelling.is_empty())
        {
            return ActionResult::rejected(Rejection::Unavailable(
                "请先取消当前表情查询再切换模式".into(),
            ));
        }
        if (base.is_some() && base == Some(self.base) && self.temporary.is_none())
            || (temporary.is_some() && self.temporary_mode() == temporary)
        {
            return ActionResult::from_transition(Transition::None);
        }
        let capability = temporary
            .or_else(|| (base == Some(BaseMode::English)).then_some(TemporaryMode::English));
        if let Some(mode) = capability {
            let capability = self.capability(mode);
            if !capability.available {
                return ActionResult::rejected(Rejection::Unavailable(
                    capability.reason.unwrap_or_default(),
                ));
            }
        }
        let raw = if self.temporary_mode().is_none() && self.sm.mode != InputMode::Menu {
            self.sm.spelling.clone()
        } else {
            String::new()
        };
        self.sm.reset();
        if let Some(base) = base {
            self.base = base;
        }
        self.temporary = temporary;
        self.sm.mode = match temporary {
            Some(TemporaryMode::Pinyin) => InputMode::Pinyin,
            Some(TemporaryMode::English) => InputMode::English,
            Some(TemporaryMode::Emoji) => InputMode::Emoji,
            Some(TemporaryMode::Kaomoji) => InputMode::Kaomoji,
            Some(TemporaryMode::Kana) => InputMode::Kana,
            Some(TemporaryMode::Math) => InputMode::Math,
            Some(TemporaryMode::Punctuation) => InputMode::Punctuation,
            Some(TemporaryMode::Symbols) => InputMode::Symbols,
            Some(TemporaryMode::Greek) => InputMode::Greek,
            Some(TemporaryMode::Cyrillic) => InputMode::Cyrillic,
            Some(TemporaryMode::Latin) => InputMode::Latin,
            Some(TemporaryMode::Phonetic) => InputMode::Phonetic,
            Some(TemporaryMode::Enclosed) => InputMode::Enclosed,
            Some(TemporaryMode::Numbers) => InputMode::Numbers,
            Some(TemporaryMode::Arrows) => InputMode::Arrows,
            Some(TemporaryMode::Currency) => InputMode::Currency,
            Some(TemporaryMode::Units) => InputMode::Units,
            Some(TemporaryMode::Shapes) => InputMode::Shapes,
            Some(TemporaryMode::BoxDrawing) => InputMode::BoxDrawing,
            Some(TemporaryMode::Braille) => InputMode::Braille,
            Some(TemporaryMode::Music) => InputMode::Music,
            Some(TemporaryMode::Diacritics) => InputMode::Diacritics,

            None if self.base == BaseMode::English => InputMode::English,
            None => InputMode::Main,
        };
        ActionResult::from_transition(if raw.is_empty() {
            Transition::Cleared
        } else {
            Transition::Commit(raw)
        })
    }

    /// Pure routing prediction: does not clone the state or execute a search.
    pub fn would_handle(&self, action: &Action) -> bool {
        match action {
            Action::BindMapping(..)
            | Action::InputGroup(..)
            | Action::ResolveGroup(..)
            | Action::ResolveGroupCode(..)
            | Action::ClearGroupResolution(..)
            | Action::UndoGroupResolution(..) => true,
            Action::SelectCandidate(revision, id) => {
                *revision == self.query_revision && id.0 < self.sm.total_candidates
            }
            Action::SetBaseMode(_)
            | Action::BeginTemporary(_)
            | Action::EndTemporary
            | Action::OpenModeChooser
            | Action::ChooseMode(_)
            | Action::CloseModeChooser
            | Action::FindExpressions
            | Action::BrowseExpressions
            | Action::EditExpressionQuery
            | Action::SetExpressionInput(_)
            | Action::ClearExpressionQuery => true,
            Action::Legacy(e) => self.sm.would_consume(e),
            Action::InputCode(c) if self.sm.expression_query.is_some() => {
                self.sm.expression_accepts_code(*c)
            }
            Action::InputCode(c) => match self.sm.mode {
                InputMode::Main
                | InputMode::Emoji
                | InputMode::Kaomoji
                | InputMode::Kana
                | InputMode::Math
                | InputMode::Punctuation
                | InputMode::Greek
                | InputMode::Cyrillic
                | InputMode::Latin
                | InputMode::Phonetic
                | InputMode::Enclosed
                | InputMode::Numbers
                | InputMode::Arrows
                | InputMode::Currency
                | InputMode::Units
                | InputMode::Shapes
                | InputMode::BoxDrawing
                | InputMode::Braille
                | InputMode::Music
                | InputMode::Diacritics
                | InputMode::Symbols => self.sm.accepts_code_char(*c),
                InputMode::Pinyin => c.is_ascii_lowercase() || *c == '\'',
                InputMode::English => !c.is_control(),
                InputMode::Menu => false,
            },
            Action::InsertLiteral(s) => !s.is_empty() && s.len() <= 65536,
            Action::InputText(..) | Action::InputSymbol(_) => true,
            Action::CommitPreferred | Action::CommitRaw => true,
            Action::Space => self.sm.would_consume(&InputEvent::Space),
            Action::Enter | Action::Backspace if self.persistent_english() => {
                !self.sm.spelling.is_empty()
            }
            Action::Enter => self.sm.would_consume(&InputEvent::Enter),
            Action::Backspace => self.sm.would_consume(&InputEvent::Backspace),
            Action::Cancel => self.sm.would_consume(&InputEvent::Esc),
            Action::MoveCandidatePage(_) => true,
        }
    }

    pub fn dispatch(&mut self, action: Action) -> ActionResult {
        let result = self.prepare_action(action);
        self.sm.remember_transition(&result.transition);
        result
    }

    fn prepare_action(&mut self, action: Action) -> ActionResult {
        self.sm.repeat_word_len = None;
        self.sm.shortcut_committed = false;
        let restores_entry_mode = !matches!(
            action,
            Action::SetBaseMode(_) | Action::BeginTemporary(_) | Action::ChooseMode(_)
        );
        let expression_before = self.sm.expression_view();
        let return_temporary = self
            .sm
            .expression_query
            .as_ref()
            .map(|q| q.return_temporary);
        let before = (
            self.sm.spelling.clone(),
            self.sm.mode,
            self.base,
            self.temporary,
        );
        let page = self.sm.page;
        let direct_digit = self.sm.ascii_punctuation_after_digit
            && self.sm.mode == InputMode::Main
            && matches!(action, Action::InputText(c, TextIntent::Normal) if c.is_ascii_digit()
                && !self.sm.dict.table_config().charset.contains(c) && !self.sm.has_shortcut_candidates());
        let result = self.dispatch_inner(action);
        self.digit_before_punctuation =
            direct_digit && matches!(result.transition, Transition::Commit(_));
        if let Some(previous) =
            return_temporary.filter(|_| restores_entry_mode && self.sm.expression_query.is_none())
        {
            self.temporary = previous;
        }
        let changed = before
            != (
                self.sm.spelling.clone(),
                self.sm.mode,
                self.base,
                self.temporary,
            );
        if changed
            || expression_before != self.sm.expression_view()
            || matches!(
                result.transition,
                Transition::Commit(_)
                    | Transition::Cleared
                    | Transition::CommitThenCandidates { .. }
                    | Transition::CommitThenSpelling { .. }
            )
        {
            self.invalidate_query();
        } else if page != self.sm.page
            && (self.sm.appended.is_some() || self.sm.expression_query.is_some())
        {
            // Mixed text/expression pages invalidate old clicks, while IDs continue
            // to address the same immutable sequence in the newly published query.
            self.invalidate_query();
        } else if page != self.sm.page {
            self.view_revision += 1;
        }
        result
    }

    /// Retry a definitely-unwritten full-match edit with its original calendar result.
    pub(crate) fn dispatch_with_time(
        &mut self,
        action: Action,
        time: Option<Result<crate::shortcut_time::LocalTime, String>>,
    ) -> ActionResult {
        let Some(time) = time else {
            return self.prepare_action(action);
        };
        let clock = Arc::clone(&self.sm.clock);
        self.sm.clock = Arc::new(crate::shortcut_time::ReplayClock(time));
        let result = self.prepare_action(action);
        self.sm.clock = clock;
        result
    }

    fn dispatch_inner(&mut self, action: Action) -> ActionResult {
        // Only the initial letter needs the Shift distinction. Other input,
        // including active group and symbol searches, retains normal routing.
        let action = match action {
            Action::InputText(c, intent @ (TextIntent::Normal | TextIntent::Shifted)) => {
                if self.sm.starts_english(c, intent == TextIntent::Shifted) {
                    self.temporary = Some(TemporaryMode::English);
                    return ActionResult::from_transition(self.sm.start_english(c));
                }
                Action::InputText(c, TextIntent::Normal)
            }
            other => other,
        };
        if let Some(result) = self.dispatch_expression_groups(&action) {
            return result;
        }
        if let Some(result) = self.dispatch_groups(&action) {
            return result;
        }
        if self.sm.expression_query.is_some() {
            if let Some(result) = self.dispatch_expression(&action) {
                return result;
            }
        }
        let legacy = matches!(action, Action::Legacy(_));
        let transition = match action {
            Action::BindMapping(..)
            | Action::InputGroup(..)
            | Action::ResolveGroup(..)
            | Action::ResolveGroupCode(..)
            | Action::ClearGroupResolution(..)
            | Action::UndoGroupResolution(..) => {
                return ActionResult::rejected(Rejection::InvalidCode)
            }
            Action::FindExpressions
            | Action::BrowseExpressions
            | Action::EditExpressionQuery
            | Action::SetExpressionInput(_)
            | Action::ClearExpressionQuery => Transition::None,
            Action::SelectCandidate(revision, id) => {
                if revision != self.query_revision {
                    return ActionResult::rejected(Rejection::StaleCandidate);
                }
                if self.sm.mode == InputMode::Menu {
                    let Some(mode) = [
                        TemporaryMode::Pinyin,
                        TemporaryMode::English,
                        TemporaryMode::Emoji,
                        TemporaryMode::Kaomoji,
                        TemporaryMode::Kana,
                        TemporaryMode::Math,
                        TemporaryMode::Punctuation,
                        TemporaryMode::Symbols,
                        TemporaryMode::Greek,
                        TemporaryMode::Cyrillic,
                        TemporaryMode::Latin,
                        TemporaryMode::Phonetic,
                        TemporaryMode::Enclosed,
                        TemporaryMode::Numbers,
                        TemporaryMode::Arrows,
                        TemporaryMode::Currency,
                        TemporaryMode::Units,
                        TemporaryMode::Shapes,
                        TemporaryMode::BoxDrawing,
                        TemporaryMode::Braille,
                        TemporaryMode::Music,
                        TemporaryMode::Diacritics,
                    ]
                    .get(id.0) else {
                        return ActionResult::rejected(Rejection::StaleCandidate);
                    };
                    return self.change_mode(None, Some(*mode));
                }
                let window = self.candidate_window(id.0, 1);
                let Some(candidate) = window.candidates.first() else {
                    return ActionResult::rejected(Rejection::StaleCandidate);
                };
                let text = candidate.text.clone();
                let dynamic = candidate
                    .hints
                    .iter()
                    .any(|hint| matches!(hint, CandidateHint::DateTime(_)));
                self.end_temporary();
                self.sm.shortcut_committed = dynamic;
                Transition::Commit(text)
            }
            Action::SetBaseMode(base) => return self.change_mode(Some(base), None),
            Action::BeginTemporary(mode) | Action::ChooseMode(mode) => {
                return self.change_mode(None, Some(mode))
            }
            Action::EndTemporary | Action::CloseModeChooser => {
                if self.temporary_mode().is_none() && self.sm.mode != InputMode::Menu {
                    return ActionResult::from_transition(Transition::None);
                }
                self.end_temporary();
                Transition::Cleared
            }
            Action::OpenModeChooser => {
                if !self.sm.spelling.is_empty() {
                    return ActionResult::rejected(Rejection::Unavailable("输入缓冲非空".into()));
                }
                if self.sm.mode != InputMode::Menu {
                    self.sm.menu_return = self.sm.mode;
                    self.sm.page = 0;
                }
                self.sm.mode = InputMode::Menu;
                self.sm.refresh_temporary()
            }
            Action::Legacy(event) => self.sm.handle_event(event),
            Action::InputCode(c) if self.sm.mode != InputMode::Main => match self.sm.mode {
                InputMode::Pinyin if c.is_ascii_lowercase() || c == '\'' => {
                    self.sm.handle_event(InputEvent::Char(c))
                }
                InputMode::English if !c.is_control() => {
                    self.sm.spelling.push(c);
                    self.sm.page = 0;
                    self.sm.refresh_temporary()
                }
                _ => return ActionResult::rejected(Rejection::InvalidCode),
            },
            Action::InputCode(c) => {
                if !self.sm.accepts_code_char(c) {
                    return ActionResult::rejected(Rejection::InvalidCode);
                }
                self.sm.on_code_char(c)
            }
            Action::InputText(c, TextIntent::Normal)
                if self.sm.has_shortcut_candidates() && ('1'..='9').contains(&c) =>
            {
                self.sm.on_select(c as usize - '0' as usize)
            }
            Action::InputText(c, TextIntent::Normal)
                if self.sm.mode == InputMode::Main
                    && (c.is_ascii_alphabetic()
                        || self.sm.dict.table_config().charset.contains(c)) =>
            {
                self.sm.on_code_char(c)
            }
            Action::InputText(c, TextIntent::Normal)
                if self.sm.mode == InputMode::Main
                    && c.is_ascii_punctuation()
                    && !self.digit_before_punctuation =>
            {
                let text = self
                    .sm
                    .mapped_punctuation(c)
                    .map(str::to_owned)
                    .unwrap_or_else(|| c.to_string());
                self.sm.advance_quote(c);
                self.insert_literal(&text)
            }
            Action::InputText(c, TextIntent::Normal)
                if self.sm.mode == InputMode::Main
                    || (self.persistent_english() && !c.is_alphabetic()) =>
            {
                self.insert_literal(&self.sm.width.direct(c).to_string())
            }
            Action::InputText(c, TextIntent::Normal)
                if self.sm.mode != InputMode::Main && c.is_ascii_digit() =>
            {
                self.insert_literal(&c.to_string())
            }
            Action::InputText(c, TextIntent::Normal) if self.sm.mode != InputMode::Main => {
                if self.sm.mode == InputMode::Pinyin && !c.is_ascii_lowercase() && c != '\'' {
                    self.insert_literal(&c.to_string())
                } else {
                    self.sm.handle_event(InputEvent::Char(c))
                }
            }
            Action::InputText(c, _) | Action::InputSymbol(c) => self.insert_literal(&c.to_string()),
            Action::InsertLiteral(text) => {
                if text.len() > 65536 {
                    return ActionResult::rejected(Rejection::TextTooLong);
                }
                self.insert_literal(&text)
            }
            Action::CommitPreferred | Action::CommitRaw if self.sm.spelling.is_empty() => {
                Transition::None
            }
            Action::CommitPreferred => Transition::Commit(self.take_text(false)),
            Action::CommitRaw => Transition::Commit(self.take_text(true)),
            Action::Space if self.persistent_english() => {
                let mut text = self.take_text(false);
                text.push(self.sm.width.direct(' '));
                Transition::Commit(text)
            }
            Action::Enter if self.persistent_english() && self.sm.spelling.is_empty() => {
                Transition::Passthrough(InputEvent::Enter)
            }
            Action::Enter if self.persistent_english() => Transition::Commit(self.take_text(true)),
            Action::Backspace if self.persistent_english() && self.sm.spelling.is_empty() => {
                Transition::Passthrough(InputEvent::Backspace)
            }
            Action::Space => self.sm.handle_event(InputEvent::Space),
            Action::Enter => self.sm.handle_event(InputEvent::Enter),
            Action::Backspace => self.sm.handle_event(InputEvent::Backspace),
            Action::Cancel => self.sm.handle_event(InputEvent::Esc),
            Action::MoveCandidatePage(next) => self.sm.handle_event(if next {
                InputEvent::PageNext
            } else {
                InputEvent::PagePrev
            }),
        };
        if !legacy && self.profile == BehaviorProfile::TouchV1 {
            match self.sm.mode {
                InputMode::Pinyin => self.temporary = Some(TemporaryMode::Pinyin),
                InputMode::Main => {
                    self.temporary = None;
                    if self.base == BaseMode::English {
                        self.sm.mode = InputMode::English;
                    }
                }
                _ => {}
            }
        }
        ActionResult::from_transition(transition)
    }

    fn take_text(&mut self, raw: bool) -> String {
        let convert = self.persistent_english()
            && self.sm.width == CharacterWidth::Full
            && (raw || self.sm.candidates.is_empty());
        let Some((text, _)) = self.sm.take_current(raw) else {
            return String::new();
        };
        if convert {
            text.chars().map(|c| self.sm.width.direct(c)).collect()
        } else {
            text
        }
    }

    fn insert_literal(&mut self, literal: &str) -> Transition {
        if literal.is_empty() {
            return Transition::None;
        }
        let text = self.take_text(self.sm.mode != InputMode::Main);
        self.sm.commit_with_literal(text, literal)
    }

    // The local builder shares the published mapping and revision so a stale
    // resolution cannot be applied to a different search draft.
    pub(super) fn expression_builder(&self, sm: StateMachine) -> Self {
        Self {
            sm,
            mapping: self.mapping.clone(),
            profile: self.profile,
            base: BaseMode::Main,
            temporary: None,
            digit_before_punctuation: false,
            query_revision: self.query_revision,
            view_revision: self.view_revision,
        }
    }

    fn dispatch_expression(&mut self, action: &Action) -> Option<ActionResult> {
        let transition = match action {
            Action::BindMapping(..)
            | Action::InputGroup(..)
            | Action::ResolveGroup(..)
            | Action::ResolveGroupCode(..)
            | Action::ClearGroupResolution(..)
            | Action::UndoGroupResolution(..) => {
                return Some(ActionResult::rejected(Rejection::InvalidCode))
            }
            Action::SetBaseMode(_) | Action::BeginTemporary(_) | Action::ChooseMode(_) => {
                return None
            }
            Action::OpenModeChooser => {
                return Some(ActionResult::rejected(Rejection::Unavailable(
                    "请先取消当前表情查询".into(),
                )))
            }
            Action::EndTemporary | Action::CloseModeChooser => self.sm.exit_expression(),
            Action::FindExpressions => self.sm.find_expressions(),
            Action::BrowseExpressions => self.sm.browse_expressions(),
            Action::EditExpressionQuery => self.sm.edit_expression(),
            Action::ClearExpressionQuery => self.sm.clear_expression_query(),
            Action::SetExpressionInput(input) => match self.sm.set_expression_input(*input) {
                Ok(transition) => transition,
                Err(reason) => return Some(ActionResult::rejected(Rejection::Unavailable(reason))),
            },
            Action::SelectCandidate(revision, id) => {
                if *revision != self.query_revision || id.0 >= self.sm.total_candidates {
                    return Some(ActionResult::rejected(Rejection::StaleCandidate));
                }
                self.sm.select_expression_candidate(id.0)
            }
            Action::InputCode(c) => self.sm.handle_expression_code(*c),
            Action::InputText(c, TextIntent::Normal | TextIntent::Shifted) => {
                self.sm.handle_expression(InputEvent::Char(*c))
            }
            Action::InputText(c, TextIntent::Literal) | Action::InputSymbol(c) => {
                if self
                    .sm
                    .expression_view()
                    .is_some_and(|view| view.input == crate::candidates::ExpressionInput::Literal)
                {
                    return Some(ActionResult::from_transition(
                        self.sm.handle_expression(InputEvent::Char(*c)),
                    ));
                }
                return Some(ActionResult::rejected(Rejection::Unavailable(
                    "查询模式请使用主码表选词；字面文本不会写入宿主".into(),
                )));
            }
            Action::InsertLiteral(text) => {
                let view = self.sm.expression_view()?;
                if view.input != crate::candidates::ExpressionInput::Literal
                    || view.phase != crate::candidates::ExpressionPhase::Editing
                    || text.chars().any(char::is_control)
                    || view.text.chars().count() + text.chars().count() > 512
                {
                    return Some(ActionResult::rejected(Rejection::Unavailable(
                        "请在字面别名编辑阶段输入不含控制字符、总长不超过 512 字符的查询。".into(),
                    )));
                }
                for c in text.chars() {
                    self.sm.handle_expression_code(c);
                }
                self.sm.refresh_expression()
            }
            Action::Legacy(event) => self.sm.handle_expression(event.clone()),
            Action::CommitPreferred | Action::Space => self.sm.handle_expression(InputEvent::Space),
            Action::CommitRaw | Action::Enter => self.sm.handle_expression(InputEvent::Enter),
            Action::Backspace => self.sm.handle_expression(InputEvent::Backspace),
            Action::Cancel => self.sm.handle_expression(InputEvent::Esc),
            Action::MoveCandidatePage(next) => self.sm.handle_expression(if *next {
                InputEvent::PageNext
            } else {
                InputEvent::PagePrev
            }),
        };
        Some(ActionResult::from_transition(transition))
    }
}
