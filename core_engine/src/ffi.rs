//! Version 1 JSON facade shared by C and JNI. Handles are typed, never pointers.
use crate::{
    candidates::MAX_WINDOW, config::ValidationContext, data::*, runtime::*, session::*, *,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, LazyLock},
};

/// Maximum request size; text actions have the smaller semantic engine limit.
pub const MAX_REQUEST: usize = 16 * 1024 * 1024;
/// Wire version, independent of the application version.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: u32,
    request: Request,
}

/// Explicit operation tags. Serde rejects unknown variants and invalid scalar values.
#[derive(Deserialize)]
#[serde(tag = "op", deny_unknown_fields)]
enum Request {
    KeyboardCapabilities,
    PunctuationRows,
    BuildRuntime {
        path: PathBuf,
    },
    RefreshRankedPrefixes {
        runtime: u64,
    },
    CreateSession {
        runtime: u64,
        context: HostContext,
    },
    Destroy {
        handle: u64,
    },
    Prepare {
        session: u64,
        action: Action,
    },
    Ack {
        session: u64,
        token: EditToken,
        outcome: HostOutcome,
        owns_preedit: bool,
    },
    Recover {
        session: u64,
    },
    Close {
        session: u64,
    },
    State {
        session: u64,
    },
    ToggleWidth {
        session: u64,
    },
    Candidates {
        session: u64,
        offset: usize,
        count: usize,
    },
    CandidateRank {
        session: u64,
        query: candidates::QueryRevision,
        id: candidates::CandidateId,
        rank: Option<usize>,
    },
    IsCurrent {
        session: u64,
        token: EditToken,
    },
    SaveFrequency {
        path: PathBuf,
        confirm: Option<String>,
    },
    FrequencyContext {
        session: u64,
        context: personal::Context,
        #[serde(default)]
        report_change: bool,
    },
    PredictionContext {
        session: u64,
        editor: u64,
        epoch: u64,
        prefix: Option<String>,
        #[serde(default)]
        right: Option<String>,
        invalidate: bool,
    },
    PredictionWork {
        session: u64,
        #[serde(default)]
        routed: bool,
    },
    AdvancePrediction {
        session: u64,
        key: crate::assistance::RequestKey,
        answers: Vec<crate::assistance::fusion::Answer>,
        stop: Option<crate::assistance::Unavailable>,
        #[serde(default)]
        general_started: bool,
        #[serde(default)]
        diagnostics: bool,
    },
    FinishPrediction {
        session: u64,
        key: crate::assistance::RequestKey,
        response: Option<crate::assistance::PredictionResponse>,
        personal: bool,
    },
    PredictionPreview {
        path: PathBuf,
        config: Box<Config>,
        prefix: String,
        right: String,
    },
    PredictionResult {
        session: u64,
        key: crate::assistance::RequestKey,
        response: Option<crate::assistance::PredictionResponse>,
        #[serde(default)]
        report: bool,
    },
    Context {
        session: u64,
        context: HostContext,
        preserve_base: bool,
    },
    LoseFocus {
        session: u64,
    },
    ApplyRuntime {
        session: u64,
        runtime: u64,
    },
    ReadConfig {
        path: PathBuf,
    },
    ManageSkin {
        request: crate::skin::manage::Request,
    },
    ManageKeyboard {
        request: crate::skin::combination::Request,
    },
    ResolveSkin {
        path: PathBuf,
        config: Config,
        platform: String,
        dark: bool,
        high_contrast: bool,
    },
    SameInputConfiguration {
        previous: Config,
        current: Box<Config>,
    },
    ValidateConfig {
        config: Config,
    },
    ValidateKeyboardLayout {
        layout: crate::skin::keyboard::Layout,
        mapping: Option<crate::skin::keyboard::Mapping>,
    },
    InspectShortcuts {
        rules: Vec<crate::shortcuts::ShortcutRule>,
        table: TableConfig,
    },
    PreviewShortcuts {
        path: PathBuf,
        config: Config,
        code: String,
        time: crate::shortcut_time::LocalTime,
    },
    PreviewExpression {
        path: PathBuf,
        config: Config,
        kind: expressions::ExpressionKind,
        input: candidates::ExpressionInput,
        actions: Vec<expression_trial::TrialAction>,
    },
    ExportSpecialInput {
        path: PathBuf,
        config: Config,
        target: PathBuf,
    },
    RestoreSpecialInput {
        path: PathBuf,
        config: Config,
        source: PathBuf,
    },
    SaveConfig {
        path: PathBuf,
        config: Config,
        expected: u64,
    },
    OpenQuickWord {
        path: PathBuf,
    },
    QuickWordMatches {
        handle: u64,
        code: String,
    },
    SaveQuickWord {
        handle: u64,
        code: String,
        word: String,
        enable: bool,
    },
    OpenPhraseTable {
        path: PathBuf,
    },
    PreviewPhrase {
        handle: u64,
        scheme: crate::phrase::Scheme,
        max_len: u8,
        word: String,
        choices: std::collections::BTreeMap<usize, String>,
    },
    ReadTable {
        path: PathBuf,
    },
    ReadTableConfig {
        path: PathBuf,
    },
    ListExpressions {
        path: PathBuf,
        kind: expressions::ExpressionKind,
        selected: expressions::ExpressionSelection,
    },
    ImportExpression {
        path: PathBuf,
        kind: expressions::ExpressionKind,
        source: PathBuf,
    },
    ValidateTable {
        config: TableConfig,
        entries: Vec<Entry>,
    },
    SaveTable {
        original: PathBuf,
        target: PathBuf,
        config: TableConfig,
        entries: Vec<Entry>,
        expected: u64,
    },
    FileVersion {
        path: PathBuf,
    },
    ValidatePackage {
        root: PathBuf,
        main: PathBuf,
    },
    ReadUser {
        path: PathBuf,
        system: Option<PathBuf>,
    },
    EditUser {
        path: PathBuf,
        system: Option<PathBuf>,
        expected: u64,
        edit: UserOperation,
    },
    ExportUser {
        source: PathBuf,
        target: PathBuf,
        expected: u64,
    },
    SaveBundle {
        path: PathBuf,
        config: Config,
        expected: u64,
        table: Option<Box<TableWrite>>,
    },
}
#[derive(Deserialize)]
enum UserOperation {
    Add(Entry),
    Update(UserEntryId, Entry),
    Remove(UserEntryId),
    Import(PathBuf),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableWrite {
    original: PathBuf,
    target: PathBuf,
    config: TableConfig,
    entries: Vec<Entry>,
    expected: u64,
}

/// Stable error categories; details belong to this response, never global last_error.
#[derive(Debug, Serialize)]
pub struct ProtocolError {
    pub code: u32,
    pub message: String,
}
fn err(code: u32, message: impl Into<String>) -> ProtocolError {
    ProtocolError {
        code,
        message: message.into(),
    }
}
fn invalid() -> ProtocolError {
    err(3, "invalid, expired or wrong-kind handle")
}
fn data_error(e: DataError) -> ProtocolError {
    err(
        if matches!(e, DataError::Conflict(_)) {
            6
        } else {
            5
        },
        e.to_string(),
    )
}
fn session_error(e: SessionError) -> ProtocolError {
    err(
        if matches!(e, SessionError::Busy) {
            4
        } else {
            7
        },
        format!("{e:?}"),
    )
}

enum Object {
    Phrase(crate::phrase::FullCodeIndex),
    QuickWord(Arc<crate::quick_word::WordBook>),
    Runtime(Arc<RuntimeSnapshot>),
    Session(Box<Session>),
    Version(PathBuf, FileVersion),
}
// Both registries allocate independent generations. Only response buffers use kind 0.
const HANDLE_KIND_BITS: u32 = 3;

#[derive(Default)]
struct Registry {
    next: u64,
    objects: HashMap<u64, Object>,
}
impl Registry {
    fn insert(&mut self, value: Object) -> Result<u64, ProtocolError> {
        // Never reuse an incarnation, including after destruction.
        self.next = self
            .next
            .checked_add(1)
            .filter(|v| *v < (1 << 60))
            .ok_or_else(|| err(8, "handle space exhausted"))?;
        let kind = match &value {
            Object::Runtime(_) => 1,
            Object::Session(_) => 2,
            Object::Version(..) => 3,
            Object::Phrase(_) => 4,
            Object::QuickWord(_) => 5,
        };
        let id = (self.next << HANDLE_KIND_BITS) | kind;
        self.objects.insert(id, value);
        Ok(id)
    }
    fn runtime(&self, id: u64) -> Result<Arc<RuntimeSnapshot>, ProtocolError> {
        match self.objects.get(&id) {
            Some(Object::Runtime(v)) => Ok(v.clone()),
            _ => Err(invalid()),
        }
    }
    fn session(&mut self, id: u64) -> Result<&mut Session, ProtocolError> {
        match self.objects.get_mut(&id) {
            Some(Object::Session(v)) => Ok(v),
            _ => Err(invalid()),
        }
    }
    fn policy(&self, id: u64, path: &std::path::Path) -> Result<WritePolicy, ProtocolError> {
        match self.objects.get(&id) {
            Some(Object::Version(p, v)) if p == path => Ok(WritePolicy::Expected(v.clone())),
            _ => Err(invalid()),
        }
    }
    fn version(&mut self, path: PathBuf, version: FileVersion) -> Result<u64, ProtocolError> {
        self.insert(Object::Version(path, version))
    }
    fn execute(
        &mut self,
        request: Request,
        clock: Arc<dyn crate::shortcut_time::Clock>,
    ) -> Result<Value, ProtocolError> {
        Ok(match request {
            // Resource construction is dispatched before taking the registry lock.
            Request::BuildRuntime { .. }
            | Request::PredictionPreview { .. }
            | Request::RefreshRankedPrefixes { .. } => {
                return Err(err(8, "invalid build dispatch"))
            }
            Request::CreateSession { runtime, context } => {
                let runtime = self.runtime(runtime)?;
                json!({"handle":self.insert(Object::Session(Box::new(Session::new_with_clock(&runtime,BehaviorProfile::TouchV1,context,clock))))?})
            }
            Request::Destroy { handle } => {
                self.objects.remove(&handle).ok_or_else(invalid)?;
                json!(null)
            }
            Request::Prepare { session, action } => {
                if matches!(action, Action::Legacy(_)) {
                    return Err(err(2, "Legacy actions are not part of TouchV1"));
                }
                json!(self
                    .session(session)?
                    .prepare(action)
                    .map_err(session_error)?)
            }
            Request::Ack {
                session,
                token,
                outcome,
                owns_preedit,
            } => {
                let ack =
                    self.session(session)?
                        .acknowledge_with_ownership(token, outcome, owns_preedit);
                json!({"status":ack.status,"follow_up":ack.follow_up})
            }
            Request::Recover { session } => {
                json!(self.session(session)?.recover().map_err(session_error)?)
            }
            Request::Close { session } => {
                self.session(session)?.close();
                json!(null)
            }
            Request::ToggleWidth { session } => {
                json!(self
                    .session(session)?
                    .toggle_width()
                    .map_err(session_error)?)
            }
            Request::State { session } => {
                let s = self.session(session)?;
                json!({"status":s.status(),"groups":s.state_machine().group_sequence(),"group_search_status":s.state_machine().group_search_status(),"view":s.snapshot(),"base":s.base_mode(),"width":s.character_width(),"punctuation_labels":s.punctuation_labels(),"edited_punctuation":s.config().basic.punctuation.edited_keys(),"temporary":s.temporary_mode(),"revision":s.revision(),"pinyin":s.capability(TemporaryMode::Pinyin),"emoji":s.capability(TemporaryMode::Emoji),"kaomoji":s.capability(TemporaryMode::Kaomoji),"kana":s.capability(TemporaryMode::Kana),"math":s.capability(TemporaryMode::Math),"punctuation":s.capability(TemporaryMode::Punctuation),"symbols":s.capability(TemporaryMode::Symbols),"special_capabilities":crate::expressions::ExpressionKind::ALL.into_iter().map(|kind|(kind.slug(),s.capability(kind.temporary_mode()))).collect::<std::collections::BTreeMap<_,_>>(),"prediction_enabled":s.config().prediction.enabled,"personal_prediction_enabled":s.config().personal.predict,"prediction_waiting":s.waiting_for_prediction()})
            }
            Request::SaveFrequency { path, confirm } => {
                json!(frequency::materialize(&path, confirm.as_deref()).map_err(|e| err(5, e))?)
            }
            Request::FrequencyContext {
                session,
                context,
                report_change,
            } => {
                let changed = self.session(session)?.observe_frequency(context);
                if report_change {
                    Value::Bool(changed)
                } else {
                    Value::Null
                }
            }
            Request::PredictionContext {
                session,
                editor,
                epoch,
                prefix,
                right,
                invalidate,
            } => {
                if prefix.as_ref().is_some_and(|p| p.chars().count() > 512)
                    || right.as_ref().is_some_and(|p| p.chars().count() > 512)
                {
                    return Err(err(2, "context exceeds limit"));
                }
                let s = self.session(session)?;
                if s.context().editor == editor && s.context().epoch == epoch {
                    if invalidate {
                        s.clear_prediction_context();
                    }
                    s.observe_personal_right(right.as_deref());
                    s.observe_prefix(editor, epoch, prefix.as_deref());
                }
                json!(null)
            }
            Request::AdvancePrediction {
                session,
                key,
                answers,
                stop,
                general_started,
                diagnostics,
            } => {
                use crate::assistance::fusion::Progress;
                let s = self.session(session)?;
                if general_started {
                    s.mark_general_started(key);
                }
                match s.advance_prediction(key, answers, stop) {
                    Progress::Complete(report) if diagnostics => {
                        let mut data = json!(&report);
                        data["details"] = json!(report.explanation());
                        json!({"state":"Complete","report":data})
                    }
                    Progress::Complete(report) => json!({"state":"Complete","report":{
                        "source":report.source, "lanes":report.lanes, "wait_us":report.wait_us,
                        "general_skipped":report.general_skipped
                    }}),
                    other => json!(other),
                }
            }
            Request::FinishPrediction {
                session,
                key,
                response,
                personal,
            } => {
                let s = self.session(session)?;
                let expired = s.prediction_overdue();
                let source = s.finish_routed_prediction(key, response, personal);
                json!({"source":source,"expired":expired})
            }
            Request::PredictionWork { session, routed } => {
                let s = self.session(session)?;
                // Routed callers finish expired requests with dictionary recall.
                let expired = if routed {
                    s.prediction_overdue()
                } else {
                    s.expire_prediction()
                };
                json!({"expired":expired,"remaining_ms":s.prediction_remaining_ms(),"request":s.prediction_request(),"lanes":s.pending_lanes(),"config":s.config().prediction,"root":s.model_store_path(),"personal":s.config().personal,"personal_root":s.personal_store_path(),"right":s.personal_right()})
            }
            Request::PredictionResult {
                session,
                key,
                response,
                report,
            } => {
                let s = self.session(session)?;
                if report
                    && s.prediction_request()
                        .is_some_and(|request| request.key == key)
                    && s.expire_prediction()
                {
                    json!("Timeout")
                } else {
                    let completed = s.complete_model_prediction(
                        key,
                        response.ok_or(crate::assistance::Unavailable::Inference),
                    );
                    if report {
                        json!(if !completed {
                            "Stale"
                        } else if s.has_prediction() {
                            "Published"
                        } else {
                            "Empty"
                        })
                    } else {
                        json!(completed)
                    }
                }
            }
            Request::Candidates {
                session,
                offset,
                count,
            } => {
                if count > MAX_WINDOW {
                    return Err(err(2, "candidate window exceeds 256"));
                }
                let session = self.session(session)?;
                let window = session.candidate_window(offset, count);
                let mut value = json!(&window);
                if session.has_prediction() {
                    value["origins"] = json!((0..window.candidates.len())
                        .map(|i| session.prediction_origin(offset + i))
                        .collect::<Vec<_>>());
                }
                value
            }
            Request::CandidateRank {
                session,
                query,
                id,
                rank,
            } => {
                let session = self.session(session)?;
                if let Some(rank) = rank {
                    session
                        .move_candidate(query, id, rank)
                        .map_err(|e| err(5, e))?;
                }
                json!({"count": session.rank_count(query,id), "enabled": session.config().dictionary.enable_user_dict})
            }
            Request::IsCurrent { session, token } => {
                json!(self.session(session)?.is_current(token))
            }
            Request::Context {
                session,
                context,
                preserve_base,
            } => {
                let s = self.session(session)?;
                if s.status() == SessionStatus::Closed {
                    return Err(err(7, "Closed"));
                }
                s.invalidate_context(context, preserve_base);
                json!(null)
            }
            Request::LoseFocus { session } => {
                json!(self.session(session)?.lose_focus().map_err(session_error)?)
            }
            Request::ApplyRuntime { session, runtime } => {
                let r = self.runtime(runtime)?;
                json!(self
                    .session(session)?
                    .apply_runtime(r)
                    .map_err(session_error)?)
            }
            Request::FileVersion { path } => {
                let v = FileVersion::read(&path).map_err(data_error)?;
                json!({"version":self.version(path,v)?})
            }
            Request::ReadConfig { path } => {
                let before = FileVersion::read(&path).map_err(data_error)?;
                let config = Config::load(&path).map_err(|e| err(5, e.to_string()))?;
                if before != FileVersion::read(&path).map_err(data_error)? {
                    return Err(err(6, "file changed during read"));
                }
                json!({"config":config,"inactive":config.inactive_fields(),"version":self.version(path,before)?})
            }
            Request::PunctuationRows => {
                let rows = crate::punctuation::defaults()
                    .iter()
                    .map(|row| {
                        json!({"name":row.name(), "key":row.key, "second":row.second,
                        "half":row.half, "full":row.full, "paired":row.paired_quote()})
                    })
                    .collect::<Vec<_>>();
                json!({"rows":rows})
            }
            Request::KeyboardCapabilities => {
                json!({"protocol":1,"input_groups":1,"max_positions":crate::group_input::MAX_POSITIONS,"max_group":crate::group_input::MAX_GROUP,"layouts":1,"directions":8})
            }
            Request::ValidateKeyboardLayout { layout, mapping } => {
                use crate::skin::keyboard::KeyAction;
                if let Some(mapping) = &mapping {
                    mapping.validate().map_err(|e| err(5, e.to_string()))?;
                }
                layout
                    .validate_geometry(
                        mapping.as_ref(),
                        &[KeyAction::Space, KeyAction::Enter, KeyAction::Cancel],
                    )
                    .map_err(|e| err(5, e.to_string()))?;
                let bindings = |layout: &crate::skin::keyboard::Layout| -> Result<serde_json::Map<String,Value>, ProtocolError> {
                    layout.keys.iter().map(|key| {
                        let resolved=crate::skin::directions::resolve(&layout.directions,&key.directions,&key.disabled_directions)
                            .map_err(|e|err(5,e.to_string()))?;
                        Ok((key.id.clone(),json!(resolved)))
                    }).collect()
                };
                json!({"bindings":bindings(&layout)?,"landscape_bindings":layout.landscape.as_ref().map(|l|bindings(l)).transpose()?,"layout":layout,"mapping":mapping})
            }
            Request::ValidateConfig { config } => {
                config
                    .validate_for(ValidationContext::TouchSave)
                    .map_err(|e| err(5, e.to_string()))?;
                json!(null)
            }
            Request::InspectShortcuts { rules, table } => {
                let rules = crate::shortcuts::validate_structure(&rules)
                    .map_err(|e| err(5, e.to_string()))?;
                let states: Vec<_> = rules
                    .iter()
                    .map(|rule| crate::shortcuts::availability(rule, (&table).into()))
                    .collect();
                json!({"rules":rules,"states":states})
            }
            Request::PreviewShortcuts { .. }
            | Request::ResolveSkin { .. }
            | Request::ManageSkin { .. }
            | Request::ManageKeyboard { .. }
            | Request::SameInputConfiguration { .. }
            | Request::PreviewExpression { .. }
            | Request::ExportSpecialInput { .. }
            | Request::RestoreSpecialInput { .. } => {
                return Err(err(8, "settings I/O must run outside session registry"))
            }
            Request::SaveConfig {
                path,
                config,
                expected,
            } => {
                let config = config.canonicalized().map_err(|e| err(5, e.to_string()))?;
                let v = save_config(
                    &config,
                    &path,
                    ValidationContext::TouchSave,
                    self.policy(expected, &path)?,
                )
                .map_err(data_error)?;
                json!({"version":self.version(path,v)?,"config":config})
            }
            Request::QuickWordMatches { handle, code } => {
                let Some(Object::QuickWord(book)) = self.objects.get(&handle) else {
                    return Err(invalid());
                };
                json!({"words":book.matches(&code)})
            }
            Request::OpenQuickWord { .. }
            | Request::SaveQuickWord { .. }
            | Request::OpenPhraseTable { .. } => {
                return Err(err(8, "invalid phrase table dispatch"))
            }
            Request::PreviewPhrase {
                handle,
                scheme,
                max_len,
                word,
                choices,
            } => {
                let index = match self.objects.get(&handle) {
                    Some(Object::Phrase(index)) => index,
                    Some(Object::QuickWord(book)) => &book.index,
                    _ => return Err(invalid()),
                };
                json!(index.preview(&scheme, max_len, &word, &choices))
            }
            Request::ReadTableConfig { path } => {
                json!(crate::read_table_config(&path).map_err(|e| err(5, e.to_string()))?)
            }
            Request::ListExpressions {
                path,
                kind,
                selected,
            } => {
                json!(expression_store::list(&path, kind, &selected)
                    .map_err(|error| err(5, error))?)
            }
            Request::ImportExpression { path, kind, source } => {
                json!(expression_store::import(&path, kind, &source)
                    .map_err(|error| err(5, error))?)
            }
            Request::ReadTable { path } => {
                let before = FileVersion::read(&path).map_err(data_error)?;
                let (config, entries) = read_table(&path).map_err(|e| err(5, e.to_string()))?;
                if before != FileVersion::read(&path).map_err(data_error)? {
                    return Err(err(6, "file changed during read"));
                }
                json!({"config":config,"entries":entries,"version":self.version(path,before)?})
            }
            Request::ValidateTable { config, entries } => {
                json!(validate_table(&config, &entries, 256))
            }
            Request::SaveTable {
                original,
                target,
                config,
                entries,
                expected,
            } => {
                let (header, v) = crate::data::save_table(
                    &original,
                    &target,
                    &config,
                    &entries,
                    self.policy(expected, &target)?,
                )
                .map_err(data_error)?;
                json!({"config":header,"version":self.version(target,v)?})
            }
            Request::ValidatePackage { root, main } => {
                json!(validate_package(&root, &main).map_err(data_error)?)
            }
            Request::ReadUser { path, system } => {
                let before = FileVersion::read(&path).map_err(data_error)?;
                let user = UserDictionary::for_edit(&path, system.as_deref())
                    .map_err(|e| err(5, e.to_string()))?;
                if before != FileVersion::read(&path).map_err(data_error)? {
                    return Err(err(6, "file changed during read"));
                }
                json!({"entries":user.entries(),"version":self.version(path,before)?})
            }
            Request::EditUser {
                path,
                system,
                expected,
                edit,
            } => {
                let edit = match edit {
                    UserOperation::Add(e) => UserEdit::Add(e),
                    UserOperation::Update(id, e) => UserEdit::Update(id, e),
                    UserOperation::Remove(id) => UserEdit::Remove(id),
                    UserOperation::Import(p) => UserEdit::Import(p),
                };
                let result = edit_user_for_table(
                    &path,
                    self.policy(expected, &path)?,
                    edit,
                    system.as_deref(),
                )
                .map_err(data_error)?;
                json!({"added":result.added,"updated":result.updated,"version":self.version(path,result.version)?})
            }
            Request::ExportUser {
                source,
                target,
                expected,
            } => {
                let v = export_user(&source, &target, self.policy(expected, &target)?)
                    .map_err(data_error)?;
                json!({"version":self.version(target,v)?})
            }
            Request::SaveBundle {
                path,
                config,
                expected,
                table,
            } => {
                let policy = self.policy(expected, &path)?;
                let draft = table
                    .as_ref()
                    .map(|t| {
                        Ok(TableDraft {
                            original: &t.original,
                            target: &t.target,
                            config: &t.config,
                            entries: &t.entries,
                            policy: self.policy(t.expected, &t.target)?,
                        })
                    })
                    .transpose()?;
                let report =
                    save_bundle(&config, &path, ValidationContext::TouchSave, policy, draft);
                json!({"saved":report.saved,"failure":report.failure.map(|(p,e)|json!({"path":p,"error":data_error(e)}))})
            }
        })
    }
}
static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(|| Mutex::new(Registry::default()));

/// Process one bounded UTF-8 JSON request. Contains unwind panics, not abort/OOM.
/// Session calls are serialized; runtime construction and host editor callbacks
/// run outside the registry lock so background loading cannot stall active input.
pub fn call(bytes: &[u8]) -> Vec<u8> {
    call_with_clock(bytes, Arc::new(crate::shortcut_time::UnavailableClock))
}

/// Platform entry point: the provider is retained by new sessions and read only on full matches.
pub fn call_with_clock(bytes: &[u8], clock: Arc<dyn crate::shortcut_time::Clock>) -> Vec<u8> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if bytes.len() > MAX_REQUEST {
            return Err(err(2, "request too large"));
        }
        let envelope: Envelope =
            serde_json::from_slice(bytes).map_err(|e| err(2, e.to_string()))?;
        if envelope.version != PROTOCOL_VERSION {
            return Err(err(1, "unsupported protocol version"));
        }
        match envelope.request {
            Request::OpenQuickWord {path} => {
                let book=Arc::new(crate::quick_word::WordBook::open(&path).map_err(|e|err(5,e))?);
                let handle=REGISTRY.lock().insert(Object::QuickWord(book.clone()))?;
                let table=book.main.table_config();
                Ok(json!({"handle":handle,"scheme":table.phrase,"max_len":table.max_code_len,"charset":table.charset,"enabled":book.enabled}))
            }
            Request::SaveQuickWord {handle,code,word,enable}=>{
                let book=match REGISTRY.lock().objects.get(&handle) {
                    Some(Object::QuickWord(book))=>book.clone(), _=>return Err(invalid()),
                };
                book.save(&code,&word,enable).map_err(|e|err(5,e))?;
                Ok(json!({"saved":true}))
            }
            Request::OpenPhraseTable { path } => {
                let (config,entries) = read_table(path).map_err(|e| err(5,e.to_string()))?;
                let index=crate::phrase::FullCodeIndex::new(&entries);
                let handle=REGISTRY.lock().insert(Object::Phrase(index))?;
                Ok(json!({"handle":handle,"scheme":config.phrase,"max_len":config.max_code_len,"preset":crate::phrase::wubi_rules()}))
            }
            Request::RefreshRankedPrefixes { runtime } => {
                let snapshot = REGISTRY.lock().runtime(runtime)?;
                snapshot.refresh_ranked_prefixes().map_err(|error| err(5, error))?;
                Ok(Value::Null)
            }
            Request::PredictionPreview {path, config, prefix, right} => {
                if prefix.trim().is_empty() || prefix.chars().count() > 256 || right.chars().count() > 256 {
                    return Err(err(2, "invalid prediction sample"));
                }
                config.validate_for(ValidationContext::Read).map_err(|e| err(5,e.to_string()))?;
                let runtime = RuntimeBuilder::build(path, *config, BehaviorProfile::TouchV1, LoadPolicy::Reload)
                    .map_err(|e| err(5,e.message))?;
                let (sample,recall) = Session::prediction_preview(&runtime,BehaviorProfile::TouchV1,&prefix,&right);
                let recall_us = recall.as_micros();
                let handle = REGISTRY.lock().insert(Object::Session(Box::new(sample)))?;
                Ok(json!({"handle":handle,"recall_us":recall_us}))
            }
            Request::BuildRuntime { path } => {
                let config = Config::load(&path).map_err(|e| err(5, e.to_string()))?;
                let runtime = RuntimeBuilder::build(
                    path,
                    config,
                    BehaviorProfile::TouchV1,
                    LoadPolicy::Reload,
                )
                .map_err(|e| err(5, e.message))?;
                let handle = REGISTRY.lock().insert(Object::Runtime(Arc::new(runtime)))?;
                Ok(json!({"handle": handle}))
            }
            Request::ManageSkin {request} => crate::skin::manage::execute(request).map_err(|e|err(5,e.to_string())),
            Request::ManageKeyboard {request} => crate::skin::combination::execute(request).map_err(|e|err(5,e.to_string())),
            Request::ResolveSkin { path,config,platform,dark,high_contrast } => {
                let skin=crate::skin::runtime::load(&path,&config,&platform,dark,high_contrast).map_err(|e|err(5,e.to_string()))?;
                use base64::Engine;
                let mut images=serde_json::Map::new();
                if let Some(package)=&skin.package {
                    for (role,image) in &skin.images {
                        images.insert(role.clone(),json!({"style":image.style,"path":image.path,"width":image.width,"height":image.height,
                            "png":base64::engine::general_purpose::STANDARD.encode(&package.files[&image.path])}));
                    }
                }
                Ok(json!({"parameters":skin.parameters.as_ref(),"images":images,"warnings":skin.warnings,"legacy":skin.legacy}))
            }
            Request::SameInputConfiguration {previous,current} => Ok(json!({"same":crate::skin::runtime::same_input_configuration(&previous,&current)})),
            Request::PreviewShortcuts {
                path,
                config,
                code,
                time,
            } => Ok(json!(crate::shortcut_preview::build(
                path,
                config,
                &code,
                time,
                BehaviorProfile::TouchV1
            )
            .map_err(|e| err(5, e))?)),
            Request::PreviewExpression {
                path,
                config,
                kind,
                input,
                actions,
            } => Ok(json!(expression_trial::build(
                path, config, kind, input, &actions
            )
            .map_err(|e| err(5, e))?)),
            Request::ExportSpecialInput {path,config,target} => {
                special_backup::export(&path,&config,&target).map_err(|e|err(5,e))?;
                Ok(json!({"exported":true}))
            }
            Request::RestoreSpecialInput {path,config,source} => {
                Ok(json!({"config":special_backup::restore(&path,&config,&source).map_err(|e|err(5,e))?}))
            }
            request => REGISTRY.lock().execute(request, clock),
        }
    }))
    .unwrap_or_else(|_| Err(err(8, "internal panic")));
    match result {
        Ok(value) => json!({"version":PROTOCOL_VERSION,"ok":true,"value":value}),
        Err(error) => json!({"version":PROTOCOL_VERSION,"ok":false,"error":error}),
    }
    .to_string()
    .into_bytes()
}

/// Caller-owned descriptor; data remains valid until its allocation handle is freed.
#[repr(C)]
pub struct Buffer {
    pub data: *const u8,
    pub len: u64,
    pub allocation: u64,
}
#[derive(Default)]
struct Buffers {
    next: u64,
    values: HashMap<u64, Box<[u8]>>,
}
static BUFFERS: LazyLock<Mutex<Buffers>> = LazyLock::new(|| Mutex::new(Buffers::default()));

/// Returns the supported protocol version.
#[no_mangle]
pub extern "C" fn mywubi_v1_version() -> u32 {
    PROTOCOL_VERSION
}

/// Executes a request and returns an independently owned response, including errors.
/// Returns 0 on transport success, 2 for invalid pointers/length, 8 for panic.
/// # Safety
/// `input` must point to `len` readable bytes (null only for zero length).
/// `output` must point to writable, aligned Buffer storage and not alias input.
/// The caller must release any previous allocation before reusing output.
#[no_mangle]
pub unsafe extern "C" fn mywubi_v1_call(input: *const u8, len: u64, output: *mut Buffer) -> u32 {
    if output.is_null()
        || !(output as usize).is_multiple_of(std::mem::align_of::<Buffer>())
        || len > MAX_REQUEST as u64
        || (input.is_null() && len != 0)
    {
        return 2;
    }
    // SAFETY: output validity is the caller's contract; initialize it even on failure.
    unsafe {
        output.write(Buffer {
            data: std::ptr::null(),
            len: 0,
            allocation: 0,
        });
    }
    std::panic::catch_unwind(|| {
        // SAFETY: readable input is the caller's contract, length has been bounded.
        let bytes = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(input, len as usize) }
        };
        let response = call(bytes).into_boxed_slice();
        let mut buffers = BUFFERS.lock();
        let Some(generation) = buffers.next.checked_add(1).filter(|v| *v < (1 << 60)) else {
            return 8;
        };
        buffers.next = generation;
        // Kind 0 is reserved for response allocations, disjoint from registry objects.
        let id = generation << HANDLE_KIND_BITS;
        let descriptor = Buffer {
            data: response.as_ptr(),
            len: response.len() as u64,
            allocation: id,
        };
        buffers.values.insert(id, response);
        // SAFETY: ownership transfers to the caller through the valid output descriptor.
        unsafe {
            output.write(descriptor);
        }
        0
    })
    .unwrap_or(8)
}
/// Release a response allocation once; stale/unknown IDs return 3 without dereferencing.
#[no_mangle]
pub extern "C" fn mywubi_v1_buffer_free(allocation: u64) -> u32 {
    if BUFFERS.lock().values.remove(&allocation).is_some() {
        0
    } else {
        3
    }
}
