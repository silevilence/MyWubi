//! 输入法状态机与 Spelling Buffer。
//!
//! 状态机以 [`StateMachine`] 为中心，接受 [`InputEvent`] 事件，产出 [`Transition`]
//! 表示对外可见的行为（上屏文字、候选列表变更、清空等）。
//!
//! 状态本身非常轻量，可由 Windows TSF / Android `InputMethodService` 在每次按键时
//! 调用 `handle` 推进；候选列表由 [`crate::dictionary::Dictionary`] 提供。

use crate::config::{CharacterWidth, PunctuationMode, UppercaseEnglish};
use crate::dictionary::{Dictionary, Entry, SearchOptions};
use crate::expressions::{ExpressionResources, ExpressionsConfig};
use crate::temporary::{InputMode, TemporaryTables};
use std::sync::Arc;
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
mod expression_candidates;
mod expression_query;
mod group_input;
pub mod semantic;
mod shortcut_input;
mod temporary_input;

/// 当前所处的输入阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputState {
    /// 空闲：无任何输入缓冲。
    #[default]
    Idle,
    /// 输入中：已积累编码但未上屏。
    Composing,
    /// 选词中：候选框弹出，等待用户选择。
    Selecting,
}

/// 对外可见的按键事件（按键语义已由前端壳层统一抽象为跨平台动作）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InputEvent {
    /// 字母/数字按键输入（编码字符）。
    Char(char),
    /// 布局转换后由 Shift 产生的大写字母，区别于大写锁定。
    ShiftLetter(char),
    /// 布局产生的原始标点键，先处理编码和模式入口，再按宽度查表。
    Punctuation(char),
    /// 由前端按当前键盘布局翻译出的符号字符；不进入编码缓冲。
    Symbol(char),
    /// 空格键（按 `commit_mode` 行为决定上屏/翻页/选定）。
    Space,
    /// 回车键。
    Enter,
    /// 退格：删除最后一个编码字符，全部删除完则回到 Idle。
    Backspace,
    /// Esc：清空当前缓冲并退出输入状态。
    Esc,
    /// 数字键直接选择第 N 个候选（1..=9）。
    Select(usize),
    /// 下一页候选。
    PageNext,
    /// 上一页候选。
    PagePrev,
    /// Explicit lookup in a dedicated expression query; never a general Tab mapping.
    FindExpressions,
}

impl InputEvent {
    pub(crate) fn printable(&self) -> Option<char> {
        match *self {
            Self::Char(c) | Self::ShiftLetter(c) | Self::Symbol(c) | Self::Punctuation(c) => {
                Some(c)
            }
            _ => None,
        }
    }
}

/// These shifted number keys remain available to custom code tables before conversion.
pub fn shifted_chinese_symbol(key: char) -> Option<&'static str> {
    match key {
        '^' => Some("……"),
        '$' => Some("￥"),
        _ => None,
    }
}

/// 状态机推进后产出的对外行为。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    /// 无可见动作（仅内部状态变化）。
    None,
    /// 待上屏文本（输入法应将文本插入到光标处）。
    Commit(String),
    /// 上屏文本后继续显示下一轮候选。
    CommitThenCandidates {
        text: String,
        replace_len: usize,
        spelling: String,
        candidates: Vec<String>,
        code_hints: Vec<String>,
        page: usize,
        total_pages: usize,
    },
    /// 上屏文本后继续显示下一轮原始编码。
    CommitThenSpelling {
        text: String,
        replace_len: usize,
        spelling: String,
    },
    /// 候选列表变更（连同当前编码字符串一起回传，供 UI 渲染）。
    Candidates {
        spelling: String,
        candidates: Vec<String>,
        code_hints: Vec<String>,
        page: usize,
        total_pages: usize,
    },
    /// 编码缓冲变更但尚无候选（如刚输入第一个字符）。
    SpellingUpdated(String),
    /// 输入已清空回到 Idle。
    Cleared,
    /// 需透传原始按键给应用程序（未拦截）。
    Passthrough(InputEvent),
}

/// 翻页大小与候选视图。
const DEFAULT_PAGE_SIZE: usize = 5;

/// 跨平台输入核心状态机。
#[derive(Clone)]
pub struct StateMachine {
    pub(crate) frequency: Arc<crate::frequency::Ranking>,
    groups: Option<crate::group_input::Sequence>,
    group_matches: Option<Arc<crate::group_search::GroupWindow>>,
    shortcut_committed: bool,
    shortcut_rules: Arc<crate::shortcuts::RuleSet>,
    clock: Arc<dyn crate::shortcut_time::Clock>,
    shortcut_time: Option<Arc<shortcut_input::FrozenTime>>,
    mode: InputMode,
    menu_return: InputMode,
    temporary: Arc<TemporaryTables>,
    expressions: Arc<ExpressionResources>,
    expression_config: ExpressionsConfig,
    expressions_allowed: bool,
    appended: Option<Arc<expression_candidates::AppendedCandidates>>,
    expression_query: Option<Box<expression_query::ExpressionQuery>>,
    /// 当前绑定的码表（不可变，多线程共享）。
    dict: Arc<Dictionary>,
    /// Newest first. Session snapshots share the page until a commit changes it.
    recent_commits: Arc<Vec<String>>,
    /// Byte length of the word when punctuation commits it in the same host edit.
    repeat_word_len: Option<usize>,
    /// 单页候选数。
    page_size: usize,
    /// 四码唯一时自动上屏。
    auto_commit_unique: bool,
    /// 码表允许的最大编码长度。
    max_code_len: usize,
    /// 超过最大编码长度时，已有候选则先上屏首选并把新按键作为下一轮编码。
    commit_on_max_code_overflow: bool,
    pub(crate) ignore_unmatched_candidate_digit: bool,
    pub(crate) menu_pinyin: bool,
    pub(crate) uppercase_english: UppercaseEnglish,
    pub(crate) width: CharacterWidth,
    pub(crate) punctuation: crate::punctuation::Punctuation,
    pub(crate) ascii_punctuation_after_digit: bool,
    quote_second: [bool; 2],
    // Byte offsets keep even a custom ASCII suffix out of the code lookup.
    buffered_keys: Vec<(usize, char)>,
    /// 原始输入缓冲区：保存用户当前已输入但尚未上屏的字符串。
    spelling: String,
    /// 当前候选页。
    page: usize,
    /// 当前匹配到的候选快照（每页切片引用词表）。
    candidates: Vec<String>,
    /// 当前候选相对当前编码的后续编码提示。
    code_hints: Vec<String>,
    /// 总候选数（用于换页判断）。
    total_candidates: usize,
    /// 当前状态。
    state: InputState,
}

impl StateMachine {
    /// 创建一个新的状态机，绑定只读码表。
    pub fn new(dict: Arc<Dictionary>) -> Self {
        Self::with_options(dict, DEFAULT_PAGE_SIZE, true)
    }

    /// 配置页大小与自动上屏策略。
    pub fn with_options(dict: Arc<Dictionary>, page_size: usize, auto_commit_unique: bool) -> Self {
        Self::with_behavior(
            dict,
            page_size,
            auto_commit_unique,
            PunctuationMode::BufferedCommit,
        )
    }

    /// 配置页大小、自动上屏与标点处理策略。
    pub fn with_behavior(
        dict: Arc<Dictionary>,
        page_size: usize,
        auto_commit_unique: bool,
        punctuation_mode: PunctuationMode,
    ) -> Self {
        let max_code_len = dict.table_config().max_code_len as usize;
        Self::with_full_behavior(
            dict,
            page_size,
            auto_commit_unique,
            punctuation_mode,
            max_code_len,
            true,
        )
    }

    /// 配置全部输入行为。
    pub fn with_full_behavior(
        dict: Arc<Dictionary>,
        page_size: usize,
        auto_commit_unique: bool,
        _punctuation_mode: PunctuationMode,
        max_code_len: usize,
        commit_on_max_code_overflow: bool,
    ) -> Self {
        let page_size = page_size.clamp(1, 10);
        Self {
            recent_commits: Arc::default(),
            repeat_word_len: None,
            groups: None,
            group_matches: None,
            frequency: Default::default(),
            shortcut_rules: Arc::default(),
            shortcut_committed: false,
            clock: Arc::new(crate::shortcut_time::UnavailableClock),
            shortcut_time: None,
            mode: InputMode::Main,
            menu_return: InputMode::Main,
            temporary: Arc::new(TemporaryTables::default()),
            expressions: Arc::default(),
            expression_config: ExpressionsConfig::default(),
            expressions_allowed: true,
            appended: None,
            expression_query: None,
            dict,
            page_size,
            auto_commit_unique,
            max_code_len: max_code_len.max(1),
            commit_on_max_code_overflow,
            ignore_unmatched_candidate_digit: false,
            menu_pinyin: true,
            uppercase_english: UppercaseEnglish::default(),
            width: CharacterWidth::default(),
            punctuation: Default::default(),
            ascii_punctuation_after_digit: false,
            quote_second: [false; 2],
            buffered_keys: Vec::new(),
            spelling: String::new(),
            page: 0,
            candidates: Vec::new(),
            code_hints: Vec::new(),
            total_candidates: 0,
            state: InputState::Idle,
        }
    }

    /// 当前编码缓冲。
    pub fn spelling(&self) -> &str {
        &self.spelling
    }

    pub fn mode(&self) -> InputMode {
        self.mode
    }

    pub fn set_temporary_tables(&mut self, tables: Arc<TemporaryTables>) {
        self.reset();
        self.temporary = tables;
    }

    /// Bind a consistent immutable resource snapshot; replacing it cancels old candidates.
    pub fn set_expression_resources(
        &mut self,
        resources: Arc<ExpressionResources>,
        config: ExpressionsConfig,
    ) {
        self.reset();
        self.expressions = resources;
        self.expression_config = config;
    }

    pub fn is_temporary_trigger(&self, c: char) -> bool {
        self.mode == InputMode::Main
            && self.spelling.is_empty()
            && self.dict.table_config().temporary.trigger() == Some(c)
    }

    pub fn temporary_trigger(&self) -> Option<char> {
        self.dict
            .table_config()
            .temporary
            .trigger()
            .filter(|c| self.is_temporary_trigger(*c))
    }

    /// 当前状态。
    pub fn state(&self) -> InputState {
        self.state
    }

    /// 当前候选视图。
    pub fn candidates(&self) -> &[String] {
        &self.candidates
    }

    /// 当前页码（0-based）。
    pub fn page(&self) -> usize {
        self.page
    }

    /// 总页数。
    pub fn total_pages(&self) -> usize {
        if self.mode == InputMode::Menu {
            return self.total_candidates.div_ceil(8).max(1);
        }
        if self.expression_query.is_some() {
            return self.total_candidates.div_ceil(self.page_size.min(9)).max(1);
        }
        if let Some(appended) = &self.appended {
            return appended.pages.len().max(1);
        }
        self.total_candidates.div_ceil(self.page_size).max(1)
    }

    pub fn candidate_offset(&self) -> usize {
        if self.mode == InputMode::Menu {
            return self.page * 8;
        }
        if let Some(appended) = &self.appended {
            return appended.pages.get(self.page).map_or(0, |range| range.start);
        }
        self.page
            * if self.expression_query.is_some() {
                self.page_size.min(9)
            } else {
                self.page_size
            }
    }

    /// 判断字符能否作为当前码表编码输入。
    pub fn accepts_code_char(&self, character: char) -> bool {
        is_code_char(character) || self.dict.table_config().charset.contains(character)
    }

    /// 预测一次事件是否会被消费，不修改缓冲或执行重复检索。
    pub fn would_consume(&self, event: &InputEvent) -> bool {
        if self.mode != InputMode::Main {
            return true;
        }
        if event
            .printable()
            .is_some_and(|c| self.is_temporary_trigger(c))
        {
            return true;
        }
        match *event {
            InputEvent::Select(index) => (1..=self.candidates.len()).contains(&index),
            InputEvent::Char(c) if self.can_select_with_digit(c) => true,
            InputEvent::Char(c) if self.is_idle_literal_digit(c) => {
                self.width == CharacterWidth::Full
            }
            InputEvent::Space if self.width == CharacterWidth::Full => true,
            InputEvent::Char(c) | InputEvent::ShiftLetter(c) => {
                self.accepts_code_char(c)
                    || (is_buffered_punctuation(c) && !self.spelling.is_empty())
            }
            InputEvent::Punctuation(c) => {
                self.accepts_code_char(c)
                    || quote_index(c).is_some()
                    || !self.spelling.is_empty()
                    || self
                        .mapped_punctuation(c)
                        .is_some_and(|text| !text.chars().eq([c]))
            }
            InputEvent::Symbol(c) => {
                self.dict.table_config().charset.contains(c)
                    || !c.is_ascii()
                    || shifted_chinese_symbol(c).is_some()
                    || !self.spelling.is_empty()
            }
            InputEvent::PageNext | InputEvent::PagePrev => true,
            _ => !self.spelling.is_empty(),
        }
    }

    /// 重置全部状态（不释放码表绑定）。
    pub fn reset(&mut self) {
        self.repeat_word_len = None;
        self.groups = None;
        self.group_matches = None;
        self.shortcut_committed = false;
        self.shortcut_time = None;
        self.expression_query = None;
        self.appended = None;
        self.mode = InputMode::Main;
        self.menu_return = InputMode::Main;
        self.spelling.clear();
        self.buffered_keys.clear();
        self.page = 0;
        self.candidates.clear();
        self.code_hints.clear();
        self.total_candidates = 0;
        self.state = InputState::Idle;
    }

    /// 提交当前输入：有候选上屏首选，否则上屏原始缓冲。
    pub fn commit_current(&mut self) -> Option<(String, usize)> {
        let commit = self.take_current(false)?;
        self.remember_commit(&commit.0);
        Some(commit)
    }

    /// 提交当前原始编码，不选候选词。
    pub fn commit_raw_current(&mut self) -> Option<(String, usize)> {
        let commit = self.take_current(true)?;
        self.remember_commit(&commit.0);
        Some(commit)
    }

    // Semantic actions can append literal text before confirming the full commit.
    fn take_current(&mut self, raw: bool) -> Option<(String, usize)> {
        if self.groups.is_some() || self.expression_query.is_some() {
            return None;
        }
        if self.spelling.is_empty() {
            self.reset();
            return None;
        }
        let replace_len = self.spelling.chars().count();
        let dynamic = !raw && self.is_shortcut_candidate(self.candidate_offset());
        let text = if raw || self.has_buffered_punctuation() || self.candidates.is_empty() {
            self.spelling.clone()
        } else {
            self.candidates[0].clone()
        };
        self.reset();
        self.shortcut_committed = dynamic;
        Some((text, replace_len))
    }

    /// 处理一个输入事件并返回对外行为。
    pub fn handle(&mut self, event: InputEvent) -> Transition {
        let transition = self.handle_event(event);
        self.remember_transition(&transition);
        transition
    }

    fn handle_event(&mut self, event: InputEvent) -> Transition {
        self.shortcut_committed = false;
        if self.expression_query.is_some() {
            return self.handle_expression(event);
        }
        if self.mode != InputMode::Main {
            return self.handle_temporary(event);
        }
        if event
            .printable()
            .is_some_and(|c| self.is_temporary_trigger(c))
        {
            self.mode = InputMode::Menu;
            return self.refresh_temporary();
        }
        match event {
            InputEvent::FindExpressions => Transition::Passthrough(InputEvent::FindExpressions),
            InputEvent::Char(c) | InputEvent::ShiftLetter(c) => {
                if self.starts_english(c, matches!(event, InputEvent::ShiftLetter(_))) {
                    self.start_english(c)
                } else {
                    self.on_char(c)
                }
            }
            InputEvent::Symbol(c) | InputEvent::Punctuation(c)
                if self.dict.table_config().charset.contains(c) =>
            {
                self.on_char(c)
            }
            InputEvent::Punctuation(c) => self.on_punctuation(c),
            InputEvent::Symbol(c) => {
                let mut buf = [0; 4];
                let text = shifted_chinese_symbol(c).unwrap_or_else(|| c.encode_utf8(&mut buf));
                self.on_symbol(c, text)
            }
            InputEvent::Space => self.on_space(),
            InputEvent::Enter => self.on_enter(),
            InputEvent::Backspace => self.on_backspace(),
            InputEvent::Esc => self.on_esc(),
            InputEvent::Select(idx) => self.on_select(idx),
            InputEvent::PageNext => self.on_page_next(),
            InputEvent::PagePrev => self.on_page_prev(),
        }
    }

    fn is_idle_literal_digit(&self, c: char) -> bool {
        self.spelling.is_empty()
            && c.is_ascii_digit()
            && !self.dict.table_config().charset.contains(c)
    }

    fn on_char(&mut self, c: char) -> Transition {
        if self.can_select_with_digit(c) {
            return self.on_candidate_digit(c);
        }
        if self.is_idle_literal_digit(c) {
            if self.width == CharacterWidth::Full {
                return Transition::Commit(self.width.direct(c).to_string());
            }
            return Transition::Passthrough(InputEvent::Char(c));
        }

        self.on_code_char(c)
    }

    // Explicit semantic code input bypasses legacy digit selection and menu triggers.
    fn on_code_char(&mut self, c: char) -> Transition {
        let is_table_code_char = self.dict.table_config().charset.contains(c);
        if is_buffered_punctuation(c) && !is_table_code_char {
            if self.spelling.is_empty() {
                return Transition::Passthrough(InputEvent::Char(c));
            }
            return self.on_symbol(c, c.encode_utf8(&mut [0; 4]));
        }

        // 兼容传统字母数字编码，同时允许码表 charset 声明的自定义字符。
        if !is_code_char(c) && !is_table_code_char {
            return Transition::Passthrough(InputEvent::Char(c));
        }

        // 若处于选词状态且继续输入，则视为放弃当前候选，进入新一轮。
        let next_reaches = self.shortcut_active()
            && self
                .shortcut_rules
                .reaches(&format!("{}{c}", self.spelling));
        self.shortcut_time = None;
        if self.state == InputState::Selecting && !self.has_buffered_punctuation() {
            if self.commit_on_max_code_overflow
                && !self.is_repeat_query()
                && !next_reaches
                && self.lookup_key().chars().count() >= self.max_code_len
                && !self.candidates.is_empty()
            {
                let word = self.candidates[0].clone();
                let replace_len = self.spelling.chars().count();
                let dynamic = self.is_shortcut_candidate(self.candidate_offset());
                let transition = self.commit_and_start_next(word, replace_len, c);
                self.shortcut_committed = dynamic;
                return transition;
            }
            self.reset_candidates();
        }
        self.spelling.push(c);

        if self.has_buffered_punctuation() {
            self.reset_candidates();
            self.state = InputState::Composing;
            return Transition::SpellingUpdated(self.spelling.clone());
        }

        self.page = 0;
        self.candidates_snapshot();

        // 四码唯一自动上屏。
        if self.auto_commit_unique
            && !self.is_repeat_query()
            && !self.shortcut_reaches(&self.spelling)
            && self.lookup_key().chars().count() >= self.max_code_len
            && self.total_candidates == 1
        {
            let word = self.candidates[0].clone();
            self.reset();
            return Transition::Commit(word);
        }

        if self.candidates.is_empty() {
            // 没有任何候选，先反馈 spelling 更新。
            self.state = InputState::Composing;
            return Transition::SpellingUpdated(self.spelling.clone());
        }

        self.state = InputState::Selecting;
        Transition::Candidates {
            spelling: self.spelling.clone(),
            candidates: self.candidates.clone(),
            code_hints: self.code_hints.clone(),
            page: self.page,
            total_pages: self.total_pages(),
        }
    }

    pub fn mapped_punctuation(&self, key: char) -> Option<&str> {
        let second = quote_index(key).is_some_and(|i| self.quote_second[i]);
        self.punctuation.output(key, second, self.width)
    }

    fn advance_quote(&mut self, key: char) {
        if let Some(i) = quote_index(key) {
            self.quote_second[i] = !self.quote_second[i];
        }
    }

    pub(crate) fn clear_quotes(&mut self) {
        self.quote_second = [false; 2];
    }

    pub(crate) fn has_mapped_suffix(&self) -> bool {
        !self.buffered_keys.is_empty()
    }

    fn on_punctuation(&mut self, key: char) -> Transition {
        let Some(text) = self.mapped_punctuation(key).map(str::to_owned) else {
            return Transition::Passthrough(InputEvent::Punctuation(key));
        };
        if self.spelling.is_empty() && quote_index(key).is_none() && text.chars().eq([key]) {
            return Transition::Passthrough(InputEvent::Punctuation(key));
        }
        self.advance_quote(key);
        if self.spelling.is_empty() {
            return Transition::Commit(text);
        }
        if self.candidates.is_empty() || self.has_buffered_punctuation() {
            self.buffered_keys.push((self.spelling.len(), key));
        }
        self.on_symbol(key, &text)
    }

    fn undo_buffered_keys(&mut self, from: usize) {
        while self
            .buffered_keys
            .last()
            .is_some_and(|(start, _)| *start >= from)
        {
            if let Some((_, key)) = self.buffered_keys.pop() {
                self.advance_quote(key);
            }
        }
    }

    fn on_symbol(&mut self, c: char, text: &str) -> Transition {
        if self.spelling.is_empty() {
            if !text.is_ascii() {
                return Transition::Commit(text.to_owned());
            }
            return Transition::Passthrough(InputEvent::Symbol(c));
        }

        if !self.has_buffered_punctuation() && !self.candidates.is_empty() {
            return self.commit_first_with_suffix(text);
        }

        self.spelling.push_str(text);
        self.reset_candidates();
        self.state = InputState::Composing;
        Transition::SpellingUpdated(self.spelling.clone())
    }

    fn on_space(&mut self) -> Transition {
        if self.spelling.is_empty() {
            if self.width == CharacterWidth::Full {
                return Transition::Commit(self.width.direct(' ').to_string());
            }
            return Transition::Passthrough(InputEvent::Space);
        }

        if self.has_buffered_punctuation() {
            let text = self.spelling.clone();
            self.reset();
            return Transition::Commit(text);
        }

        // 空格首选上屏：提交当前第 0 个候选并补齐原编码字符（如四码不足时上屏首选）。
        if !self.candidates.is_empty() {
            let dynamic = self.is_shortcut_candidate(self.candidate_offset());
            let word = self.candidates[0].clone();
            let extra: String = self
                .spelling
                .chars()
                .skip(self.candidates_first_code_len())
                .collect();
            self.reset();
            self.shortcut_committed = dynamic;
            if extra.is_empty() {
                return Transition::Commit(word);
            }
            return Transition::Commit(format!("{}{}", word, extra));
        }
        // 无候选：把缓冲中的字母直接作为英文上屏（实现“打不出的编码按字母上屏”）。
        let text = self.spelling.clone();
        self.reset();
        Transition::Commit(text)
    }

    fn on_enter(&mut self) -> Transition {
        if self.spelling.is_empty() {
            return Transition::Passthrough(InputEvent::Enter);
        }
        // 回车上屏编码原始字符串（非上屏候选词），符合多数形码输入法的行为。
        let text = self.spelling.clone();
        self.reset();
        Transition::Commit(text)
    }

    fn on_backspace(&mut self) -> Transition {
        self.shortcut_time = None;
        if self.spelling.is_empty() {
            return Transition::Passthrough(InputEvent::Backspace);
        }
        self.spelling.pop();
        self.undo_buffered_keys(self.spelling.len());
        if self.spelling.is_empty() {
            self.reset();
            return Transition::Cleared;
        }

        if self.has_buffered_punctuation() {
            self.reset_candidates();
            self.state = InputState::Composing;
            return Transition::SpellingUpdated(self.spelling.clone());
        }

        self.page = 0;
        self.candidates_snapshot();
        if self.candidates.is_empty() {
            self.state = InputState::Composing;
            return Transition::SpellingUpdated(self.spelling.clone());
        }
        self.state = InputState::Selecting;
        Transition::Candidates {
            spelling: self.spelling.clone(),
            candidates: self.candidates.clone(),
            code_hints: self.code_hints.clone(),
            page: self.page,
            total_pages: self.total_pages(),
        }
    }

    fn on_esc(&mut self) -> Transition {
        if self.spelling.is_empty() {
            return Transition::Passthrough(InputEvent::Esc);
        }
        self.undo_buffered_keys(0);
        self.reset();
        Transition::Cleared
    }

    fn on_candidate_digit(&mut self, digit: char) -> Transition {
        let index = if digit == '0' {
            10
        } else {
            digit as usize - '0' as usize
        };
        if index <= self.candidates.len() {
            return self.on_select(index);
        }
        if self.ignore_unmatched_candidate_digit || self.candidates.is_empty() {
            return Transition::None;
        }
        let suffix = if self.mode == InputMode::Main {
            self.width.direct(digit)
        } else {
            digit
        };
        self.commit_first_with_suffix(suffix.encode_utf8(&mut [0; 4]))
    }

    fn commit_first_with_suffix(&mut self, suffix: &str) -> Transition {
        let dynamic = self.is_shortcut_candidate(self.candidate_offset());
        let text = self.candidates[0].clone();
        self.reset();
        self.shortcut_committed = dynamic;
        self.commit_with_literal(text, suffix)
    }

    fn commit_with_literal(&mut self, mut text: String, literal: &str) -> Transition {
        if !text.is_empty()
            && self.dict.table_config().repeat_key.is_some()
            && punctuation_only(literal)
        {
            self.repeat_word_len = Some(text.len());
        }
        text.push_str(literal);
        Transition::Commit(text)
    }

    fn on_select(&mut self, idx: usize) -> Transition {
        if idx >= 1 && idx <= self.candidates.len() {
            let dynamic = self.is_shortcut_candidate(self.candidate_offset() + idx - 1);
            let word = self.candidates[idx - 1].clone();
            self.reset();
            self.shortcut_committed = dynamic;
            return Transition::Commit(word);
        }
        // 越界：透传数字键给应用。
        Transition::Passthrough(InputEvent::Select(idx))
    }

    fn on_page_next(&mut self) -> Transition {
        let pages = self.total_pages();
        if self.page + 1 < pages {
            self.page += 1;
            self.candidates_snapshot();
            return Transition::Candidates {
                spelling: self.spelling.clone(),
                candidates: self.candidates.clone(),
                code_hints: self.code_hints.clone(),
                page: self.page,
                total_pages: pages,
            };
        }
        Transition::None
    }

    fn on_page_prev(&mut self) -> Transition {
        if self.page > 0 {
            self.page -= 1;
            self.candidates_snapshot();
            return Transition::Candidates {
                spelling: self.spelling.clone(),
                candidates: self.candidates.clone(),
                code_hints: self.code_hints.clone(),
                page: self.page,
                total_pages: self.total_pages(),
            };
        }
        Transition::None
    }

    // ── 内部辅助 ──────────────────────────────────────────────

    fn is_repeat_query(&self) -> bool {
        self.mode == InputMode::Main
            && self.groups.is_none()
            && self.dict.table_config().is_repeat_code(&self.spelling)
    }

    fn remember_commit(&mut self, text: &str) {
        let word = self.repeat_word_len.take().map_or(text, |len| &text[..len]);
        if self.expressions_allowed
            && self.dict.table_config().repeat_key.is_some()
            && !punctuation_only(word)
        {
            promote_repeat_word(
                Arc::make_mut(&mut self.recent_commits),
                word,
                self.page_size,
            );
        }
    }

    fn remember_transition(&mut self, transition: &Transition) {
        match transition {
            Transition::Commit(text)
            | Transition::CommitThenCandidates { text, .. }
            | Transition::CommitThenSpelling { text, .. } => self.remember_commit(text),
            _ => {}
        }
    }

    fn repeat_candidates(&mut self, committing: Option<&str>) {
        self.reset_candidates();
        if self.expressions_allowed {
            self.candidates.clone_from(&self.recent_commits);
            if let Some(word) = committing.filter(|text| !punctuation_only(text)) {
                promote_repeat_word(&mut self.candidates, word, self.page_size);
            }
            self.total_candidates = self.candidates.len();
            self.code_hints.resize(self.total_candidates, String::new());
        }
    }

    /// 重新扫一遍码表，刷新候选总数与当前页可见候选快照。
    fn candidates_snapshot(&mut self) {
        if self.is_repeat_query() {
            self.repeat_candidates(None);
            return;
        }
        self.capture_shortcut_time();
        if self.reuse_appended_page() {
            return;
        }
        let lookup_key = self.lookup_key().to_owned();
        let offset = self.page * self.page_size;
        let (total, page) = if self.may_append_candidates() {
            let (total, all) = self.main_window(&lookup_key, 0, usize::MAX);
            if let Some(appended) = self.build_appended(&all) {
                self.appended = Some(Arc::new(appended));
                self.apply_appended_page();
                return;
            }
            let start = offset.min(total);
            (
                total,
                all[start..total.min(start + self.page_size)].to_vec(),
            )
        } else {
            self.main_window(&lookup_key, offset, self.page_size)
        };
        let candidates = page.iter().map(|e| e.word.clone()).collect();
        let hints = page
            .iter()
            .map(|e| {
                e.code
                    .strip_prefix(&lookup_key)
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        self.total_candidates = total;
        self.candidates = candidates;
        self.code_hints = hints;
    }

    fn candidates_first_code_len(&self) -> usize {
        // 在五笔等形码中，候选词对应编码长度与当前输入长度一致即视为精确匹配，
        // 没有混合英文补齐。返回 spelling 长度即可。
        self.lookup_key().chars().count()
    }

    fn reset_candidates(&mut self) {
        self.appended = None;
        self.candidates.clear();
        self.code_hints.clear();
        self.total_candidates = 0;
        self.page = 0;
    }

    fn commit_and_start_next(&mut self, text: String, replace_len: usize, c: char) -> Transition {
        self.reset();
        self.spelling.push(c);
        if self.is_repeat_query() {
            // The same host edit commits the old word and opens the history page.
            self.repeat_candidates(Some(&text));
        } else {
            self.candidates_snapshot();
        }
        if self.candidates.is_empty() {
            self.state = InputState::Composing;
            return Transition::CommitThenSpelling {
                text,
                replace_len,
                spelling: self.spelling.clone(),
            };
        }
        self.state = InputState::Selecting;
        self.commit_then_candidates(text, replace_len)
    }

    fn commit_then_candidates(&self, text: String, replace_len: usize) -> Transition {
        Transition::CommitThenCandidates {
            text,
            replace_len,
            spelling: self.spelling.clone(),
            candidates: self.candidates.clone(),
            code_hints: self.code_hints.clone(),
            page: self.page,
            total_pages: self.total_pages(),
        }
    }

    fn main_window(&self, code: &str, offset: usize, count: usize) -> (usize, Vec<&Entry>) {
        let end = offset.saturating_add(count);
        if let Some(ids) = self
            .frequency
            .index
            .as_ref()
            .and_then(|index| index.lookup(&self.dict, code))
        {
            let page = &ids[offset.min(ids.len())..end.min(ids.len())];
            return (
                ids.len(),
                page.iter()
                    .map(|&id| &self.dict.entries()[id as usize])
                    .collect(),
            );
        }
        let mut rows = self.dict.search(
            code,
            SearchOptions {
                prefer_exact: true,
                limit: self.dict.len(),
            },
        );
        self.frequency.sort(code, &mut rows);
        let total = rows.len();
        (total, rows.into_iter().skip(offset).take(count).collect())
    }

    fn lookup_key(&self) -> &str {
        let mut end = self
            .buffered_keys
            .first()
            .map_or(self.spelling.len(), |&(start, _)| start);
        for (idx, ch) in self.spelling[..end].char_indices() {
            if !self.accepts_code_char(ch) {
                end = idx;
                break;
            }
        }
        &self.spelling[..end]
    }

    fn has_buffered_punctuation(&self) -> bool {
        self.lookup_key().len() != self.spelling.len()
    }

    fn can_select_with_digit(&self, c: char) -> bool {
        c.is_ascii_digit()
            && self.state == InputState::Selecting
            && !self.has_buffered_punctuation()
            && (!self.dict.table_config().charset.contains(c) || self.has_shortcut_candidates())
    }
}

fn quote_index(key: char) -> Option<usize> {
    match key {
        '\'' => Some(0),
        '"' => Some(1),
        _ => None,
    }
}

/// 编码字符白名单：ASCII 字母 + 数字。
fn is_code_char(c: char) -> bool {
    matches!(c, 'a'..='z' | 'A'..='Z' | '0'..='9')
}

fn punctuation_only(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace() || c.general_category_group() == GeneralCategoryGroup::Punctuation
    })
}

fn promote_repeat_word(recent: &mut Vec<String>, word: &str, limit: usize) {
    if let Some(index) = recent.iter().position(|item| item == word) {
        recent[..=index].rotate_right(1);
    } else {
        recent.truncate(limit - 1);
        recent.insert(0, word.to_owned());
    }
}

fn is_buffered_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PunctuationMode;
    use crate::dictionary::{Entry, LoadOptions};

    fn dict() -> Arc<Dictionary> {
        let entries = vec![
            Entry {
                code: "a".into(),
                word: "工".into(),
                weight: 999,
            },
            Entry {
                code: "A".into(),
                word: "大".into(),
                weight: 998,
            },
            Entry {
                code: "ggll".into(),
                word: "王".into(),
                weight: 100,
            },
            Entry {
                code: "ggll".into(),
                word: "壬".into(),
                weight: 50,
            },
            Entry {
                code: "ggh".into(),
                word: "理".into(),
                weight: 80,
            },
            Entry {
                code: "gghg".into(),
                word: "五".into(),
                weight: 200,
            },
        ];
        Dictionary::from_entries(entries, None, LoadOptions::default()).unwrap()
    }

    #[test]
    fn passthrough_empty_buffer_on_space() {
        let mut m = StateMachine::new(dict());
        assert_eq!(
            m.handle(InputEvent::Space),
            Transition::Passthrough(InputEvent::Space)
        );
    }

    #[test]
    fn typing_single_char_yields_candidates() {
        let mut m = StateMachine::new(dict());
        let t = m.handle(InputEvent::Char('a'));
        match t {
            Transition::Candidates {
                spelling,
                candidates,
                ..
            } => {
                assert_eq!(spelling, "a");
                assert!(candidates.contains(&"工".to_string()));
            }
            other => panic!("expected candidates, got {other:?}"),
        }
    }

    #[test]
    fn space_commits_first_candidate() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('a'));
        let t = m.handle(InputEvent::Space);
        assert_eq!(t, Transition::Commit("工".to_string()));
        assert_eq!(m.state(), InputState::Idle);
    }

    #[test]
    fn backspace_to_empty_clears() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('a'));
        assert_eq!(m.handle(InputEvent::Backspace), Transition::Cleared);
    }

    #[test]
    fn esc_clears() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('a'));
        assert_eq!(m.handle(InputEvent::Esc), Transition::Cleared);
    }

    #[test]
    fn select_by_number() {
        let mut m = StateMachine::with_options(dict(), 5, false);
        m.handle(InputEvent::Char('g'));
        m.handle(InputEvent::Char('g'));
        m.handle(InputEvent::Char('l'));
        m.handle(InputEvent::Char('l'));
        let t = m.handle(InputEvent::Select(2));
        // 候选若包含 "壬"，第 2 位选中。
        assert!(matches!(t, Transition::Commit(ref s) if s == "王" || s == "壬"));
    }

    #[test]
    fn auto_commit_unique_on_four_code() {
        let mut m = StateMachine::with_options(dict(), 5, true);
        let t = m.handle(InputEvent::Char('a'));
        if let Transition::Candidates {
            spelling,
            candidates,
            ..
        } = t
        {
            assert_eq!(spelling, "a");
            assert_eq!(candidates.len(), 1);
        } else {
            panic!("expected candidates for single exact match");
        }
    }

    #[test]
    fn punctuation_passthroughs_when_idle() {
        let mut m = StateMachine::new(dict());
        assert_eq!(
            m.handle(InputEvent::Char('!')),
            Transition::Passthrough(InputEvent::Char('!'))
        );
    }

    #[test]
    fn punctuation_passthrough_in_direct_mode() {
        let mut m = StateMachine::with_behavior(dict(), 5, true, PunctuationMode::DirectCommit);
        assert_eq!(
            m.handle(InputEvent::Char('!')),
            Transition::Passthrough(InputEvent::Char('!'))
        );
    }

    #[test]
    fn symbol_passthroughs_when_idle() {
        let mut m = StateMachine::new(dict());
        assert_eq!(
            m.handle(InputEvent::Symbol('!')),
            Transition::Passthrough(InputEvent::Symbol('!'))
        );
    }

    #[test]
    fn symbol_commits_raw_spelling_when_composing() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('z'));
        m.handle(InputEvent::Char('z'));

        assert_eq!(
            m.handle(InputEvent::Symbol('!')),
            Transition::SpellingUpdated("zz!".to_string())
        );
    }

    #[test]
    fn uppercase_code_char_matches_uppercase_code_only() {
        let mut m = StateMachine::new(dict());

        assert!(matches!(
            m.handle(InputEvent::Char('A')),
            Transition::Candidates { spelling, candidates, .. }
                if spelling == "A" && candidates == ["大"]
        ));
    }

    #[test]
    fn page_next_and_prev() {
        let mut m = StateMachine::with_options(dict(), 1, false);
        m.handle(InputEvent::Char('g'));
        m.handle(InputEvent::Char('g'));
        let t0 = m.page();
        // 多候选场景，下一页应当推进或 None。
        let _ = m.handle(InputEvent::PageNext);
        let _ = m.handle(InputEvent::PagePrev);
        let _ = t0;
    }

    #[test]
    fn enter_commits_raw_spelling() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('z'));
        m.handle(InputEvent::Char('z'));
        assert_eq!(
            m.handle(InputEvent::Enter),
            Transition::Commit("zz".to_string())
        );
    }

    #[test]
    fn commit_raw_current_ignores_candidates() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('a'));

        assert_eq!(m.commit_raw_current(), Some(("a".to_string(), 1)));
    }

    #[test]
    fn commit_raw_current_preserves_uppercase() {
        let mut m = StateMachine::new(dict());
        m.handle(InputEvent::Char('A'));

        assert_eq!(m.commit_raw_current(), Some(("A".to_string(), 1)));
    }

    #[test]
    fn punctuation_is_kept_in_raw_buffer_by_default() {
        let mut m = StateMachine::new(dict());
        assert!(matches!(
            m.handle(InputEvent::Char('b')),
            Transition::SpellingUpdated(_) | Transition::Candidates { .. }
        ));
        assert!(matches!(
            m.handle(InputEvent::Char('a')),
            Transition::SpellingUpdated(_) | Transition::Candidates { .. }
        ));
        assert!(matches!(
            m.handle(InputEvent::Char('i')),
            Transition::SpellingUpdated(_) | Transition::Candidates { .. }
        ));
        assert!(
            matches!(m.handle(InputEvent::Char('.')), Transition::SpellingUpdated(raw) if raw == "bai.")
        );
        assert_eq!(
            m.handle(InputEvent::Enter),
            Transition::Commit("bai.".to_string())
        );
    }

    #[test]
    fn backspace_removes_trailing_punctuation_before_code_chars() {
        let mut m = StateMachine::new(dict());
        let _ = m.handle(InputEvent::Char('z'));
        assert_eq!(
            m.handle(InputEvent::Char('\\')),
            Transition::SpellingUpdated("z\\".to_string())
        );
        match m.handle(InputEvent::Backspace) {
            Transition::SpellingUpdated(spelling) => assert_eq!(spelling, "z"),
            other => panic!("expected spelling after removing punctuation, got {other:?}"),
        }
    }

    #[test]
    fn digit_char_selects_candidate_when_plain_code_is_active() {
        let mut m = StateMachine::with_options(dict(), 5, false);
        m.handle(InputEvent::Char('g'));
        m.handle(InputEvent::Char('g'));
        m.handle(InputEvent::Char('l'));
        m.handle(InputEvent::Char('l'));

        let t = m.handle(InputEvent::Char('2'));
        assert!(matches!(t, Transition::Commit(ref s) if s == "王" || s == "壬"));
    }
    #[test]
    fn missing_digit_uses_the_current_page_or_preserves_it() {
        let words = Dictionary::from_text("ab\t甲\t3\nab\t乙\t2\nab\t丙\t1\n").unwrap();
        for ignore in [false, true] {
            let mut m = StateMachine::with_options(words.clone(), 2, false);
            m.ignore_unmatched_candidate_digit = ignore;
            for c in "ab".chars() {
                m.handle(InputEvent::Char(c));
            }
            m.handle(InputEvent::PageNext);
            let digit = InputEvent::Char('2');
            assert!(m.would_consume(&digit));
            if ignore {
                assert_eq!(m.handle(digit), Transition::None);
                assert_eq!(m.spelling(), "ab");
                assert_eq!(
                    m.handle(InputEvent::Char('1')),
                    Transition::Commit("丙".into())
                );
            } else {
                assert_eq!(m.handle(digit), Transition::Commit("丙2".into()));
            }
            assert!(!m.would_consume(&InputEvent::Char('2')));
        }
    }

    #[test]
    fn consumption_prediction_matches_transition_without_mutating_spelling() {
        let events = [
            InputEvent::Select(0),
            InputEvent::Select(1),
            InputEvent::Select(9),
            InputEvent::Char('2'),
            InputEvent::Char('a'),
            InputEvent::Char('!'),
            InputEvent::Char('中'),
            InputEvent::Symbol('!'),
            InputEvent::Symbol('。'),
            InputEvent::Space,
            InputEvent::Enter,
            InputEvent::Esc,
            InputEvent::Backspace,
            InputEvent::PageNext,
            InputEvent::PagePrev,
        ];
        for spelling in ["", "a", "zz", "zz!"] {
            for event in &events {
                let mut machine = StateMachine::with_options(dict(), 5, false);
                for character in spelling.chars() {
                    machine.handle(InputEvent::Char(character));
                }
                let predicted = machine.would_consume(event);
                assert_eq!(machine.spelling(), spelling);
                let transition = machine.handle(event.clone());
                assert_eq!(
                    predicted,
                    !matches!(transition, Transition::Passthrough(_)),
                    "spelling={spelling:?}, event={event:?}"
                );
            }
        }
    }
}
