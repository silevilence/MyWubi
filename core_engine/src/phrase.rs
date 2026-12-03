//! 方案级造词规则。界面使用同一份试算结果显示全码、取码位置及歧义。
use crate::Entry;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Manual,
    Wubi,
    Custom,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Scheme {
    pub mode: Mode,
    pub rules: Vec<Rule>,
    /// Explicit character codes take precedence over main-table entries at the full length.
    pub full_codes: BTreeMap<char, Vec<String>>,
    /// Zero uses the longest single-character entries for each character (variable-length tables).
    pub full_length: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Rule {
    pub min: usize,
    /// Zero means unlimited.
    pub max: usize,
    pub segments: Vec<Segment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Segment {
    /// One-based character position, zero means the last character.
    pub character: usize,
    pub first: usize,
    pub last: usize,
}

pub fn wubi_rules() -> Vec<Rule> {
    let prefix = |character, last| Segment {
        character,
        first: 1,
        last,
    };
    vec![
        Rule {
            min: 2,
            max: 2,
            segments: vec![prefix(1, 2), prefix(2, 2)],
        },
        Rule {
            min: 3,
            max: 3,
            segments: vec![prefix(1, 1), prefix(2, 1), prefix(3, 2)],
        },
        Rule {
            min: 4,
            max: 0,
            segments: vec![prefix(1, 1), prefix(2, 1), prefix(3, 1), prefix(0, 1)],
        },
    ]
}

impl Scheme {
    pub fn validate(&self) -> Result<(), String> {
        let mut ranges: Vec<_> = self.rules.iter().collect();
        ranges.sort_by_key(|r| r.min);
        for (index, rule) in ranges.iter().enumerate() {
            if rule.min == 0 || (rule.max != 0 && rule.max < rule.min) {
                return Err("词长范围无效，请检查起止词长".into());
            }
            if index > 0 && (ranges[index - 1].max == 0 || ranges[index - 1].max >= rule.min) {
                return Err(format!("词长范围在 {} 字处重叠", rule.min));
            }
            if rule.segments.is_empty()
                || rule
                    .segments
                    .iter()
                    .any(|s| s.character > rule.min || s.first == 0 || s.last < s.first)
            {
                return Err(format!(
                    "{} 字规则缺少有效取码段，请检查字序和码位",
                    rule.min
                ));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct FullCodeIndex(HashMap<char, Vec<String>>);

impl FullCodeIndex {
    pub fn new(entries: &[Entry]) -> Self {
        let mut index = Self::default();
        for entry in entries {
            if let Ok(ch) = entry.word.parse::<char>() {
                index.0.entry(ch).or_default().push(entry.code.clone());
            }
        }
        for codes in index.0.values_mut() {
            codes.sort();
            codes.dedup();
        }
        index
    }

    pub fn preview(
        &self,
        scheme: &Scheme,
        max_len: u8,
        word: &str,
        choices: &BTreeMap<usize, String>,
    ) -> Preview {
        let mut result = Preview::default();
        if word.is_empty() {
            return result;
        }
        if scheme.mode == Mode::Manual {
            result.message = "此方案使用手填编码".into();
            return result;
        }
        if let Err(message) = scheme.validate() {
            result.message = message;
            return result;
        }
        let preset;
        let rules = if scheme.mode == Mode::Wubi {
            preset = wubi_rules();
            &preset
        } else {
            &scheme.rules
        };
        let chars: Vec<_> = word.chars().collect();
        let Some(rule) = rules
            .iter()
            .find(|r| chars.len() >= r.min && (r.max == 0 || chars.len() <= r.max))
        else {
            result.message = format!("没有适用于 {} 字词的规则，可手填编码", chars.len());
            return result;
        };
        for (i, &ch) in chars.iter().enumerate() {
            let spans: Vec<_> = rule
                .segments
                .iter()
                .filter(|s| s.character == i + 1 || (s.character == 0 && i + 1 == chars.len()))
                .map(|s| (s.first, s.last))
                .collect();
            let codes: Vec<_> = match scheme.full_codes.get(&ch) {
                Some(explicit) => explicit.clone(),
                None => {
                    let available = self.0.get(&ch).map(Vec::as_slice).unwrap_or_default();
                    let length = if scheme.full_length == 0 {
                        available
                            .iter()
                            .map(|c| c.chars().count())
                            .max()
                            .unwrap_or(0)
                    } else {
                        usize::from(scheme.full_length)
                    };
                    available
                        .iter()
                        .filter(|c| c.chars().count() == length)
                        .cloned()
                        .collect()
                }
            };
            let pieces = |code: &str| -> Option<Vec<String>> {
                let letters: Vec<_> = code.chars().collect();
                spans
                    .iter()
                    .map(|&(first, last)| Some(letters.get(first - 1..last)?.iter().collect()))
                    .collect()
            };
            let different = codes.windows(2).any(|p| pieces(&p[0]) != pieces(&p[1]));
            let chosen = choices
                .get(&(i + 1))
                .filter(|code| codes.contains(code))
                .or_else(|| (!different).then(|| codes.first()).flatten());
            if !spans.is_empty() && result.message.is_empty() {
                let reason = if codes.is_empty() {
                    "缺少全码"
                } else if chosen.is_none() {
                    "有多个全码，请选择"
                } else if chosen.and_then(|c| pieces(c)).is_none() {
                    "全码长度不足"
                } else {
                    ""
                };
                if !reason.is_empty() {
                    result.message = format!("第 {} 字「{ch}」{reason}，也可手填编码", i + 1);
                }
            }
            result.characters.push(Character {
                ch,
                code: chosen.cloned().unwrap_or_default(),
                options: if different { codes } else { vec![] },
                spans,
            });
        }
        if result.message.is_empty() {
            for segment in &rule.segments {
                let pos = if segment.character == 0 {
                    chars.len()
                } else {
                    segment.character
                };
                result.code.extend(
                    result.characters[pos - 1]
                        .code
                        .chars()
                        .skip(segment.first - 1)
                        .take(segment.last - segment.first + 1),
                );
            }
            if result.code.chars().count() > usize::from(max_len) {
                result.code.clear();
                result.message = format!("推荐编码超过码表最大码长 {max_len}，可手填编码");
            }
        }
        result
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Preview {
    pub code: String,
    pub message: String,
    pub characters: Vec<Character>,
}
#[derive(Debug, Serialize)]
pub struct Character {
    pub ch: char,
    pub code: String,
    pub options: Vec<String>,
    pub spans: Vec<(usize, usize)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn index() -> FullCodeIndex {
        FullCodeIndex::new(
            &[
                ("甲", "z"),
                ("甲", "abcd"),
                ("乙", "efgh"),
                ("丙", "ijkl"),
                ("丁", "mnop"),
                ("戊", "qrst"),
            ]
            .map(|(word, code)| Entry {
                word: word.into(),
                code: code.into(),
                weight: 1,
            }),
        )
    }

    #[test]
    fn wubi_lengths_and_abbreviations() {
        let scheme = Scheme {
            mode: Mode::Wubi,
            ..Default::default()
        };
        for (word, code) in [
            ("甲乙", "abef"),
            ("甲乙丙", "aeij"),
            ("甲乙丙丁", "aeim"),
            ("甲乙丙丁戊", "aeiq"),
        ] {
            assert_eq!(
                index().preview(&scheme, 4, word, &Default::default()).code,
                code
            );
        }
    }

    #[test]
    fn bundled_wubi_uses_stems_and_invalid_ranges_cannot_replace_a_table() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../tables/wubi86.dict");
        let (mut cfg, entries) = crate::read_table(path).unwrap();
        let index = FullCodeIndex::new(&entries);
        for (word, code) in [("中国", "khlg"), ("节日", "abjj")] {
            assert_eq!(
                index
                    .preview(&cfg.phrase, 4, word, &Default::default())
                    .code,
                code
            );
        }
        cfg.phrase.rules = wubi_rules();
        cfg.phrase.rules[0].max = 3;
        let target = tempfile::NamedTempFile::new().unwrap();
        assert!(crate::save_table(target.path(), &cfg, &[]).is_err());
        assert_eq!(std::fs::metadata(target.path()).unwrap().len(), 0);
    }

    #[test]
    fn custom_ambiguity_is_decided_by_extracted_positions() {
        let mut scheme = Scheme {
            mode: Mode::Custom,
            rules: wubi_rules(),
            ..Default::default()
        };
        scheme
            .full_codes
            .insert('甲', vec!["abcd".into(), "axcd".into()]);
        let calc = |word| index().preview(&scheme, 4, word, &Default::default());
        assert_eq!(calc("甲乙丙").code, "aeij");
        assert_eq!(calc("甲乙").characters[0].options.len(), 2);
        assert_eq!(
            index()
                .preview(&scheme, 4, "甲乙", &BTreeMap::from([(1, "axcd".into())]))
                .code,
            "axef"
        );
        assert!(calc("甲无").message.contains("甲"));
        assert!(calc("乙无").message.contains("无"));
        assert!(calc("甲").message.contains("1 字"));
        scheme.full_codes.insert('乙', vec!["x".into()]);
        assert!(index()
            .preview(&scheme, 4, "乙甲", &Default::default())
            .message
            .contains("长度不足"));
        scheme.rules[1].min = 2;
        assert!(scheme.validate().unwrap_err().contains("重叠"));
    }
}
