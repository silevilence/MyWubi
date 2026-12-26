//! Shared keyboard punctuation. Configuration stores only edited rows.
use crate::config::{CharacterWidth, Error};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mapping {
    pub key: char,
    #[serde(default)]
    pub second: bool,
    pub half: String,
    pub full: String,
}

// These are labels for the conventional keyboard layout. Lookup always uses
// the printable key from the active layout, never the label or a virtual key.
const PLAIN: &str = "',-./;=[\\]`";
const SHIFTED: &str = "\"<_>?:+{|}~)!@#$%^&*(";
const BASES: &str = "',-./;=[\\]`0123456789";

impl Mapping {
    pub fn name(&self) -> String {
        let key = self.key;
        let mut label = if let Some(i) = SHIFTED.find(key) {
            format!("Shift + {}", BASES.as_bytes()[i] as char)
        } else {
            key.to_string()
        };
        if matches!(key, '\'' | '"') {
            label.push_str(if self.second {
                " 第二次"
            } else {
                " 第一次"
            });
        }
        label
    }

    pub fn paired_quote(&self) -> Option<&'static str> {
        match (self.key, self.second) {
            ('\'', false) => Some("‘"),
            ('\'', true) => Some("’"),
            ('"', false) => Some("“"),
            ('"', true) => Some("”"),
            _ => None,
        }
    }

    fn builtin(key: char, second: bool) -> Self {
        let chinese = match key {
            ',' => "，",
            '.' => "。",
            '?' => "？",
            '!' => "！",
            ';' => "；",
            ':' => "：",
            '\'' => "’",
            '"' => "”",
            '(' => "（",
            ')' => "）",
            '[' => "【",
            ']' => "】",
            '<' => "《",
            '>' => "》",
            '/' | '\\' => "、",
            _ => crate::state_machine::shifted_chinese_symbol(key).unwrap_or(""),
        };
        let (half, full) = if chinese.is_empty() {
            (
                key.to_string(),
                char::from_u32(key as u32 + 0xfee0).unwrap().to_string(),
            )
        } else {
            (chinese.to_owned(), chinese.to_owned())
        };
        Self {
            key,
            second,
            half,
            full,
        }
    }
}

pub fn defaults() -> &'static [Mapping] {
    static ROWS: LazyLock<Vec<Mapping>> = LazyLock::new(|| {
        let mut rows = Vec::new();
        for key in PLAIN.chars().chain(SHIFTED.chars()) {
            rows.push(Mapping::builtin(key, false));
            if matches!(key, '\'' | '"') {
                rows.push(Mapping::builtin(key, true));
            }
        }
        rows
    });
    &ROWS
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Punctuation(Arc<Vec<Mapping>>);

impl Punctuation {
    pub fn from_rows(mut rows: Vec<Mapping>) -> Result<Self, Error> {
        Self::validate_rows(&rows)?;
        rows.retain(|row| !defaults().contains(row));
        Ok(Self(Arc::new(rows)))
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        Self::validate_rows(&self.0)
    }

    fn validate_rows(rows: &[Mapping]) -> Result<(), Error> {
        let mut seen = std::collections::BTreeSet::new();
        for (i, row) in rows.iter().enumerate() {
            let error =
                |reason: &str| Error::Invalid(format!("basic.punctuation[{i}]"), reason.to_owned());
            if !row.key.is_ascii_punctuation() || (row.second && row.paired_quote().is_none()) {
                return Err(error("请选择标点键，仅单双引号可以设置第二次输出"));
            }
            if !seen.insert((row.key, row.second)) {
                return Err(error("同一按键的输出重复设置"));
            }
            for output in [&row.half, &row.full] {
                if output.is_empty() || output.chars().any(char::is_control) {
                    return Err(error("标点不能为空或包含控制字符，原样输出请填按键本身"));
                }
            }
        }
        Ok(())
    }

    fn override_for(&self, key: char, second: bool) -> Option<&Mapping> {
        self.0
            .iter()
            .find(|row| row.key == key && row.second == second)
    }

    pub(crate) fn edited_keys(&self) -> String {
        self.0.iter().map(|row| row.key).collect()
    }

    pub fn rows(&self) -> Vec<Mapping> {
        defaults()
            .iter()
            .map(|row| {
                self.override_for(row.key, row.second)
                    .unwrap_or(row)
                    .clone()
            })
            .collect()
    }

    pub fn output(&self, key: char, second: bool, width: CharacterWidth) -> Option<&str> {
        let row = self.override_for(key, second).or_else(|| {
            defaults()
                .iter()
                .find(|row| row.key == key && row.second == second)
        })?;
        Some(match width {
            CharacterWidth::Half => &row.half,
            CharacterWidth::Full => &row.full,
        })
    }
}

#[test]
fn every_printable_ascii_symbol_has_a_row_and_only_quotes_have_two() {
    let rows = defaults();
    assert_eq!(rows.len(), 34);
    for key in (0..=127u8)
        .map(char::from)
        .filter(char::is_ascii_punctuation)
    {
        assert!(
            rows.iter().any(|row| row.key == key && !row.second),
            "{key}"
        );
    }
    assert!(Punctuation::from_rows(rows.to_owned())
        .unwrap()
        .0
        .is_empty());
    assert_eq!(
        rows.iter().find(|row| row.key == '^').unwrap().name(),
        "Shift + 6"
    );
    assert_eq!(
        rows.iter().find(|row| row.key == '?').unwrap().name(),
        "Shift + /"
    );
}
