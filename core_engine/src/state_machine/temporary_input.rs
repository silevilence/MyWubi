//! 临时模式的独立事件路由，避免继承形码顶字或功能键行为。
use super::*;
use crate::temporary::InputMode;

impl StateMachine {
    pub(super) fn starts_english(&self, c: char, shifted: bool) -> bool {
        c.is_ascii_uppercase()
            && self.mode == InputMode::Main
            && self.spelling.is_empty()
            && self.groups.is_none()
            && self.temporary.english_error.is_none()
            && match self.uppercase_english {
                UppercaseEnglish::Off => false,
                UppercaseEnglish::Shift => shifted,
                UppercaseEnglish::All => true,
            }
    }

    pub(super) fn start_english(&mut self, first: char) -> Transition {
        self.mode = InputMode::English;
        self.handle_temporary(InputEvent::Char(first))
    }

    pub(super) fn handle_temporary(&mut self, event: InputEvent) -> Transition {
        if event == InputEvent::Esc || (event == InputEvent::Backspace && self.spelling.is_empty())
        {
            self.reset();
            return Transition::Cleared;
        }
        if self.mode == InputMode::Menu {
            match event {
                InputEvent::Char(c @ 'a'..='z')
                    if self.menu_pinyin && self.temporary.pinyin.is_some() =>
                {
                    self.mode = InputMode::Pinyin;
                    self.reset_candidates();
                    return self.handle_temporary(InputEvent::Char(c));
                }
                InputEvent::PageNext if self.page + 1 < self.total_pages() => {
                    self.page += 1;
                    return self.refresh_temporary();
                }
                InputEvent::PagePrev if self.page > 0 => {
                    self.page -= 1;
                    return self.refresh_temporary();
                }
                _ => {}
            }
            let index = match event {
                InputEvent::Select(index @ 1..=8) => index,
                InputEvent::Char(c @ '1'..='8') => c as usize - '0' as usize,
                _ => return Transition::None,
            };
            let index = self.page * 8 + index;
            match index {
                1 if self.temporary.pinyin.is_some() => self.mode = InputMode::Pinyin,
                2 if self.temporary.english_error.is_none() => self.mode = InputMode::English,
                3..=22 => {
                    let kind = crate::expressions::ExpressionKind::ALL[index - 3];
                    return self
                        .begin_expression(kind, None)
                        .unwrap_or(Transition::None);
                }
                _ => return Transition::None,
            }
            self.reset_candidates();
            return self.refresh_temporary();
        }
        match event {
            InputEvent::Backspace => {
                self.spelling.pop();
                self.page = 0;
            }
            InputEvent::Enter | InputEvent::Space => {
                if self.spelling.is_empty() {
                    return Transition::None;
                }
                let text = if event == InputEvent::Space {
                    self.candidates.first().unwrap_or(&self.spelling).clone()
                } else {
                    self.spelling.clone()
                };
                self.reset();
                return Transition::Commit(text);
            }
            InputEvent::Select(index) => return self.select_temporary(index),
            InputEvent::Char(c) if c.is_ascii_digit() => {
                return self.on_candidate_digit(c);
            }
            InputEvent::Char(c)
            | InputEvent::ShiftLetter(c)
            | InputEvent::Symbol(c)
            | InputEvent::Punctuation(c) => {
                if self.mode == InputMode::Pinyin {
                    if c == '\'' {
                        if self.spelling.is_empty() || self.spelling.ends_with('\'') {
                            return Transition::None;
                        }
                    } else if !c.is_ascii_lowercase() {
                        return Transition::None;
                    }
                    let max = self
                        .temporary
                        .pinyin
                        .as_ref()
                        .map_or(64, |d| d.table_config().max_code_len as usize);
                    if c != '\'' && self.spelling.bytes().filter(|b| *b != b'\'').count() >= max {
                        return Transition::None;
                    }
                } else if c.is_control() {
                    return Transition::None;
                }
                self.spelling.push(c);
                self.page = 0;
            }
            InputEvent::PageNext if self.page + 1 < self.total_pages() => self.page += 1,
            InputEvent::PagePrev if self.page > 0 => self.page -= 1,
            _ => return Transition::None,
        }
        self.refresh_temporary()
    }

    fn select_temporary(&mut self, index: usize) -> Transition {
        if let Some(word) = index
            .checked_sub(1)
            .and_then(|index| self.candidates.get(index))
            .cloned()
        {
            self.reset();
            Transition::Commit(word)
        } else {
            Transition::None
        }
    }

    pub(super) fn menu_candidates(&self) -> Vec<(String, String)> {
        let mut candidates = vec![
            "拼音".into(),
            "英文".into(),
            "Emoji".into(),
            "颜文字".into(),
        ];
        let mut code_hints = vec![
            self.temporary.pinyin_error.clone().unwrap_or_else(|| {
                if self.temporary.pinyin.is_none() {
                    "未配置拼音码表".into()
                } else {
                    String::new()
                }
            }),
            self.temporary.english_error.clone().unwrap_or_default(),
            self.expression_capability(crate::expressions::ExpressionKind::Emoji)
                .reason
                .unwrap_or_default(),
            self.expression_capability(crate::expressions::ExpressionKind::Kaomoji)
                .reason
                .unwrap_or_default(),
        ];
        for kind in crate::expressions::ExpressionKind::ALL.into_iter().skip(2) {
            candidates.push(kind.label().into());
            code_hints.push(self.expression_capability(kind).reason.unwrap_or_default());
        }
        candidates.into_iter().zip(code_hints).collect()
    }

    pub(super) fn refresh_temporary(&mut self) -> Transition {
        if self.mode == InputMode::Menu {
            self.appended = None;
            let all = self.menu_candidates();
            self.total_candidates = all.len();
            self.page = self.page.min(self.total_pages() - 1);
            let (candidates, hints) = all.into_iter().skip(self.page * 8).take(8).unzip();
            self.candidates = candidates;
            self.code_hints = hints;
            self.state = InputState::Selecting;
        } else if !self.reuse_appended_page() {
            let dict = match self.mode {
                InputMode::Pinyin => self.temporary.pinyin.as_ref(),
                InputMode::English => self.temporary.english.as_ref(),
                _ => None,
            };
            let all = dict
                .map(|dict| {
                    dict.search_literal(
                        &self.spelling,
                        SearchOptions {
                            prefer_exact: true,
                            limit: dict.len(),
                        },
                    )
                })
                .unwrap_or_default();
            self.appended = self.build_appended(&all).map(Arc::new);
            if self.appended.is_some() {
                self.apply_appended_page();
            } else {
                self.total_candidates = all.len();
                let start = (self.page * self.page_size).min(all.len());
                let end = (start + self.page_size).min(all.len());
                self.candidates = all[start..end]
                    .iter()
                    .map(|entry| entry.word.clone())
                    .collect();
                self.code_hints = self
                    .candidates
                    .iter()
                    .map(|word| {
                        if self.dict.table_config().temporary.reverse_lookup {
                            self.temporary
                                .reverse
                                .as_ref()
                                .map_or_else(String::new, |index| index.hint(word))
                        } else {
                            String::new()
                        }
                    })
                    .collect();
            }
            self.state = if self.candidates.is_empty() {
                InputState::Composing
            } else {
                InputState::Selecting
            };
        }
        Transition::Candidates {
            spelling: self.spelling.clone(),
            candidates: self.candidates.clone(),
            code_hints: self.code_hints.clone(),
            page: self.page,
            total_pages: self.total_pages(),
        }
    }
}
