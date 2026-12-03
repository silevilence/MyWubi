//! Separate the independently selectable parts of the on-disk user dictionary.
use crate::{frequency::Counts, Dictionary, UserDictionary};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manual {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tie_order: Vec<String>,
    pub adjustment: i64,
    pub preference: i64,
    pub move_points: i64,
    pub move_microvotes: i64,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub points: i64,
    pub votes: u64,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Learned {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tie_order: Vec<String>,
    #[serde(default)]
    pub sources: BTreeMap<String, Score>,
    pub points: i64,
    pub votes: u64,
}

impl Learned {
    pub(crate) fn from_part(
        part: &crate::frequency::Contribution,
        consumed: &BTreeMap<String, Counts>,
        code: &str,
        word: &str,
    ) -> Self {
        let mut sources = part.sources.clone();
        if sources.is_empty() && (part.learned_points != 0 || part.learned_votes != 0) {
            let ids: Vec<_> = consumed
                .iter()
                .filter(|(_, rows)| rows.get(code).is_some_and(|r| r.contains_key(word)))
                .map(|(id, _)| id.clone())
                .collect();
            let id = if ids.len() == 1 {
                ids[0].clone()
            } else {
                String::new()
            };
            sources.insert(
                id,
                Score {
                    points: part.learned_points,
                    votes: part.learned_votes,
                },
            );
        }
        Self {
            tie_order: Vec::new(),
            points: part.learned_points,
            votes: part.learned_votes,
            sources,
        }
    }
}
pub type Rows<T> = BTreeMap<String, BTreeMap<String, T>>;

#[derive(Default)]
pub struct Parts {
    pub words: Vec<(String, String)>,
    pub manual: Rows<Manual>,
    pub learned: Rows<Learned>,
    pub consumed: BTreeMap<String, Counts>,
}

impl UserDictionary {
    /// Encode the combined parts without publishing anything to the live dictionary.
    pub fn encode_portable(&self, parts: &Parts) -> Result<Vec<u8>, String> {
        let mut weights = BTreeMap::new();
        let mut order = self.order.clone();
        for code in parts
            .consumed
            .values()
            .flat_map(|rows| rows.keys())
            .chain(parts.manual.keys())
        {
            order.remove(code);
        }
        for code in self
            .learned
            .values()
            .flat_map(|rows| rows.keys())
            .chain(self.contributions.keys())
        {
            order.remove(code);
        }
        let mut contributions = crate::frequency::Contributions::new();
        for key in &parts.words {
            weights.insert(key.clone(), 0_i64);
        }
        for (code, words) in &parts.manual {
            for (word, value) in words {
                weights.insert((code.clone(), word.clone()), value.adjustment);
                let row = contributions
                    .entry(code.clone())
                    .or_default()
                    .entry(word.clone())
                    .or_default();
                row.manual = value.preference;
                row.move_points = value.move_points;
                row.manual_order = !value.tie_order.is_empty();
                if row.manual_order {
                    order.insert(code.clone(), value.tie_order.clone());
                }
                row.move_microvotes = value.move_microvotes;
            }
        }
        for (code, words) in &parts.learned {
            for (word, value) in words {
                let weight = weights.entry((code.clone(), word.clone())).or_default();
                *weight = weight.checked_add(value.points).ok_or("词频超出范围")?;
                let row = contributions
                    .entry(code.clone())
                    .or_default()
                    .entry(word.clone())
                    .or_default();
                row.learned_points = value.points;
                row.learned_votes = value.votes;
                row.sources = value.sources.clone();
                if !value.tie_order.is_empty() && !order.contains_key(code) {
                    order.insert(code.clone(), value.tie_order.clone());
                }
            }
        }
        let entries = weights
            .into_iter()
            .map(|((code, word), weight)| crate::Entry { code, word, weight })
            .collect::<Vec<_>>();
        crate::user_dictionary::encode_entries(
            &entries,
            true,
            &order,
            &parts.consumed,
            &contributions,
        )
        .map_err(|e| e.to_string())
    }

    pub fn portable_parts(&self, system: &Dictionary) -> Result<Parts, String> {
        let mut result = Parts {
            consumed: self.learned.clone(),
            ..Default::default()
        };
        for entry in self.entries() {
            if !system
                .exact(&entry.code)
                .iter()
                .any(|row| row.word == entry.word)
            {
                result.words.push((entry.code.clone(), entry.word.clone()));
            }
            let part = self
                .contributions
                .get(&entry.code)
                .and_then(|r| r.get(&entry.word))
                .cloned()
                .unwrap_or_default();
            let adjustment = entry
                .weight
                .checked_sub(part.learned_points)
                .ok_or("词频调整值超出范围")?;
            if adjustment != 0
                || part.manual != 0
                || part.move_microvotes != 0
                || part.manual_order
                || part.move_points != 0
            {
                result.manual.entry(entry.code.clone()).or_default().insert(
                    entry.word.clone(),
                    Manual {
                        tie_order: if part.manual_order
                            || part.move_points != 0
                            || part.move_microvotes != 0
                            || (part.learned_points == 0 && part.learned_votes == 0)
                        {
                            self.order.get(&entry.code).cloned().unwrap_or_default()
                        } else {
                            Vec::new()
                        },
                        adjustment,
                        preference: part.manual,
                        move_points: part.move_points,
                        move_microvotes: part.move_microvotes,
                    },
                );
            }
            if part.learned_points != 0 || part.learned_votes != 0 {
                result
                    .learned
                    .entry(entry.code.clone())
                    .or_default()
                    .insert(entry.word.clone(), {
                        let mut learned =
                            Learned::from_part(&part, &self.learned, &entry.code, &entry.word);
                        if !part.manual_order {
                            learned.tie_order =
                                self.order.get(&entry.code).cloned().unwrap_or_default();
                        }
                        learned
                    });
            }
        }
        Ok(result)
    }
}
