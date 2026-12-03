//! Separate the independently selectable parts of the on-disk user dictionary.
use crate::{frequency::Counts, Dictionary, UserDictionary};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Manual {
    pub adjustment: i64,
    pub preference: i64,
    pub move_points: i64,
    pub move_microvotes: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Learned {
    pub points: i64,
    pub votes: u64,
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
            }
        }
        let entries = weights
            .into_iter()
            .map(|((code, word), weight)| crate::Entry { code, word, weight })
            .collect::<Vec<_>>();
        crate::user_dictionary::encode_entries(
            &entries,
            true,
            &self.order,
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
                .copied()
                .unwrap_or_default();
            let adjustment = entry
                .weight
                .checked_sub(part.learned_points)
                .ok_or("词频调整值超出范围")?;
            if adjustment != 0
                || part.manual != 0
                || part.move_microvotes != 0
                || part.move_points != 0
            {
                result.manual.entry(entry.code.clone()).or_default().insert(
                    entry.word.clone(),
                    Manual {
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
                    .insert(
                        entry.word.clone(),
                        Learned {
                            points: part.learned_points,
                            votes: part.learned_votes,
                        },
                    );
            }
        }
        Ok(result)
    }
}
