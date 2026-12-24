//! A bounded local classifier over confirmed personal phrases.
use crate::{learning, samples::Sample};
use core_engine::assistance::fusion::{neural_admitted, Evidence, Lane, Reliability};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const FEATURES: usize = 256;
const HIDDEN: usize = 16;
const CLASSES: usize = 128;
const MAX_TRAIN: usize = 2048;

/// Small CPU classifier whose output labels are confirmed personal phrases.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Network {
    // Old readers should omit a new optional classifier instead of indexing
    // its compact feature rows with the previous modulo hash.
    #[serde(rename = "vectors", alias = "embeddings")]
    embeddings: Vec<[f32; HIDDEN]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    symbols: Vec<u32>,
    output: Vec<[f32; HIDDEN]>,
    words: Vec<String>,
    #[serde(default)]
    reliability: Reliability,
}

impl std::fmt::Debug for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Network")
            .field("classes", &self.words.len())
            .finish_non_exhaustive()
    }
}

/// The classifier is optional. A broken classifier must not take a valid
/// suffix table out of service, including when reading a rollback file.
pub(crate) fn optional<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Network>, D::Error> {
    use serde::Deserialize;
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value::<Network>(value)
        .ok()
        .filter(Network::valid))
}

fn positions<'a>(left: &'a str, right: &'a str) -> impl Iterator<Item = (usize, char)> + 'a {
    left.chars()
        .rev()
        .take(4)
        .enumerate()
        .chain(right.chars().take(2).enumerate().map(|(i, c)| (4 + i, c)))
}

// Encode a single Unicode scalar and its position. Positions 0..4 precede
// the caret, 4..6 follow it. Never map an unseen symbol onto a learned row.
fn symbol((position, c): (usize, char)) -> u32 {
    (u32::from(c) << 3) | position as u32
}

impl Network {
    fn features(&self, left: &str, right: &str) -> Vec<usize> {
        positions(left, right)
            .filter_map(|(position, c)| {
                if self.symbols.is_empty() {
                    // Existing models were trained with exactly these buckets.
                    Some(((c as usize).wrapping_mul(31) + 43 * position) % FEATURES)
                } else {
                    self.symbols.binary_search(&symbol((position, c))).ok()
                }
            })
            .collect()
    }

    pub(crate) fn reuse(old: &learning::Model, current: &learning::Model) -> Option<Self> {
        if !old.trained_events.is_subset(&current.trained_events) {
            return None;
        }
        let mut net = old.network.clone()?;
        if old.algorithm != current.algorithm {
            net.reliability = Reliability::default();
        }
        Some(net)
    }

    /// Train the same time-validated candidate used by local learning.
    pub fn validated(history: &[Sample]) -> Option<Self> {
        Self::validated_for(history, learning::Algorithm::Backoff)
    }

    /// Replay with the same suffix model as the personal predictor.
    pub fn validated_for(history: &[Sample], algorithm: learning::Algorithm) -> Option<Self> {
        Self::candidate(
            &learning::training_window(history),
            algorithm,
            None,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(learning::BATCH_SECONDS),
        )
    }

    pub(crate) fn candidate(
        history: &[Sample],
        algorithm: learning::Algorithm,
        old: Option<&learning::Model>,
        cancel: &AtomicBool,
        deadline: Instant,
    ) -> Option<Self> {
        let (train, validation) = history.split_at(history.len() * 4 / 5);
        let trial = Self::fit(train, cancel, deadline)?;
        let index =
            learning::IndexedModel::new(learning::fit(train, algorithm, cancel, deadline).ok()?);
        let mut conflicts = BTreeMap::new();
        let previous = old.filter(|m| m.network.is_some());
        let mut current = learning::Metrics::default();
        let mut prior = learning::Metrics::default();
        for sample in validation {
            if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
                return None;
            }
            // The trial and index have never seen this validation window.
            // Only fresh events can also compare the trial with the old network.
            let fresh = !previous.is_some_and(|m| m.trained_events.contains(&sample.event));
            let observe = |net: &Self, metrics: &mut learning::Metrics| {
                let (words, peak) = net.proposals(&sample.left, &sample.right, 0);
                metrics.samples += usize::from(fresh);
                if !neural_admitted(peak) {
                    return None;
                }
                let correct = words.first() == Some(&sample.target);
                if fresh {
                    metrics.top1 += usize::from(correct);
                    metrics.top3 += usize::from(words.contains(&sample.target));
                    metrics.covered += usize::from(!words.is_empty());
                }
                Some(correct)
            };
            if let Some(neural_hit) = observe(&trial, &mut current) {
                let (freq, evidence) = index.predict_with_evidence(&sample.left, &sample.right, 0);
                let freq_hit = freq.first() == Some(&sample.target);
                if let Some(support) = evidence.suffix.filter(|_| neural_hit != freq_hit) {
                    let (_, balance) = conflicts
                        .entry((sample.left.as_str(), sample.right.as_str()))
                        .or_insert((support, 0_i32));
                    *balance += if freq_hit { 1 } else { -1 };
                }
            }
            if let Some(net) = previous.filter(|_| fresh).and_then(|m| m.network.as_ref()) {
                observe(net, &mut prior);
            }
        }
        if current.samples < 4
            || current.top1 == 0
            || (previous.is_some() && !current.can_replace(&prior))
        {
            return None;
        }
        let mut model = Self::fit(history, cancel, deadline)?;
        // A recurring disagreement on one expression gets just one vote.
        for ((left, _), (support, balance)) in conflicts {
            if balance != 0 {
                let winner = if balance > 0 {
                    Lane::Ngram
                } else {
                    Lane::Neural
                };
                model.reliability.observe(left, support, winner);
            }
        }
        Some(model)
    }

    /// Fit a raw classifier for evaluation. Use validated training for deployment.
    pub fn train(history: &[Sample]) -> Option<Self> {
        Self::fit(
            history,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(learning::BATCH_SECONDS),
        )
    }
    pub(crate) fn fit(history: &[Sample], cancel: &AtomicBool, deadline: Instant) -> Option<Self> {
        let mut supported: Vec<_> = history
            .iter()
            .rev()
            .filter(|s| core_engine::assistance::prediction::valid_proposal(&s.left, &s.target))
            .take(MAX_TRAIN)
            .collect();
        if supported.len() < learning::MIN_SAMPLES {
            return None;
        }
        supported.reverse();
        let mut counts = BTreeMap::new();
        for s in &supported {
            *counts.entry(s.target.as_str()).or_insert(0u64) += u64::from(s.weight);
        }
        let mut vocab: Vec<_> = counts.into_iter().collect();
        vocab.sort_by(|(a, an), (b, bn)| bn.cmp(an).then(a.cmp(b)));
        let words: Vec<_> = vocab
            .into_iter()
            .take(CLASSES)
            .map(|(w, _)| w.to_owned())
            .collect();
        if words.len() < 2 {
            return None;
        }
        let indices: BTreeMap<_, _> = words
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, w)| (w, i))
            .collect();
        let mut frequencies = BTreeMap::new();
        for sample in supported.iter().filter(|s| indices.contains_key(&s.target)) {
            for key in positions(&sample.left, &sample.right).map(symbol) {
                *frequencies.entry(key).or_insert(0_u64) += u64::from(sample.weight);
            }
        }
        let mut symbols: Vec<_> = frequencies.into_iter().collect();
        symbols.sort_unstable_by_key(|&(key, count)| (std::cmp::Reverse(count), key));
        let mut symbols: Vec<_> = symbols.into_iter().take(FEATURES).map(|(k, _)| k).collect();
        symbols.sort_unstable();
        let mut seed = 7u32;
        let mut row = || {
            std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.2
            })
        };
        let mut net = Self {
            embeddings: (0..symbols.len()).map(|_| row()).collect(),
            symbols,
            output: (0..words.len()).map(|_| row()).collect(),
            words,
            reliability: Reliability::default(),
        };
        for _ in 0..4 {
            for s in &supported {
                if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
                    return None;
                }
                let Some(&target) = indices.get(&s.target) else {
                    continue;
                };
                let input = net.features(&s.left, &s.right);
                if input.is_empty() {
                    continue;
                }
                let hidden = net.hidden(&input);
                let scores = net.probabilities(&hidden);
                let mut grad = [0.; HIDDEN];
                let rate = 0.05 * s.weight as f32;
                for (i, (weights, p)) in net.output.iter_mut().zip(scores).enumerate() {
                    let delta = p - if i == target { 1. } else { 0. };
                    for ((g, w), h) in grad.iter_mut().zip(weights).zip(hidden) {
                        *g += delta * *w * (1. - h * h);
                        *w -= rate * delta * h;
                    }
                }
                for feature in input {
                    for (w, g) in net.embeddings[feature].iter_mut().zip(grad) {
                        *w -= rate * g;
                    }
                }
            }
        }
        (Instant::now() < deadline).then_some(net)
    }
    fn hidden(&self, input: &[usize]) -> [f32; HIDDEN] {
        std::array::from_fn(|j| {
            input
                .iter()
                .map(|&i| self.embeddings[i][j])
                .sum::<f32>()
                .tanh()
        })
    }
    fn probabilities(&self, hidden: &[f32; HIDDEN]) -> Vec<f32> {
        let logits: Vec<_> = self
            .output
            .iter()
            .map(|row| row.iter().zip(hidden).map(|(w, h)| w * h).sum::<f32>())
            .collect();
        let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut p: Vec<_> = logits.iter().map(|v| (v - max).exp()).collect();
        let sum = p.iter().sum::<f32>();
        for value in &mut p {
            *value /= sum;
        }
        p
    }
    pub(crate) fn valid(&self) -> bool {
        let valid_rows = if self.symbols.is_empty() {
            self.embeddings.len() == FEATURES
        } else {
            self.symbols.len() <= FEATURES
                && self.symbols.len() == self.embeddings.len()
                && self.symbols.windows(2).all(|pair| pair[0] < pair[1])
                && self
                    .symbols
                    .iter()
                    .all(|s| s & 7 < 6 && char::from_u32(s >> 3).is_some())
        };
        valid_rows
            && self.output.len() == self.words.len()
            && (2..=CLASSES).contains(&self.words.len())
            && self
                .words
                .iter()
                .all(|w| (1..=16).contains(&w.chars().count()))
            && self
                .embeddings
                .iter()
                .chain(&self.output)
                .flatten()
                .all(|x| x.is_finite())
    }
    /// Raw top words at the given percentage floor, without the fusion gate.
    pub fn predict(&self, left: &str, right: &str, minimum: u8) -> Vec<String> {
        self.proposals(left, right, minimum).0
    }
    /// Return words and the strongest eligible probability in a single inference.
    pub fn proposals(&self, left: &str, right: &str, minimum: u8) -> (Vec<String>, Option<f32>) {
        let (words, evidence) = self.predict_with_evidence(left, right, minimum);
        (words, evidence.neural_peak)
    }
    /// Return words passing the percentage floor and the two strongest
    /// eligible probabilities in [0, 1], before hiding a weak runner-up.
    pub fn predict_with_evidence(
        &self,
        left: &str,
        right: &str,
        minimum: u8,
    ) -> (Vec<String>, Evidence) {
        let (ranked, next) = self.rank(left, right, minimum);
        let evidence = Evidence {
            neural_peak: ranked.first().map(|(_, p)| *p),
            neural_next: ranked.first().map(|_| next),
            reliability: self.reliability,
            ..Default::default()
        };
        (ranked.into_iter().map(|(text, _)| text).collect(), evidence)
    }
    /// Up to three raw words and probabilities in [0, 1], above chance and
    /// at or above the requested percentage floor.
    pub fn ranked(&self, left: &str, right: &str, minimum: u8) -> Vec<(String, f32)> {
        self.rank(left, right, minimum).0
    }
    fn rank(&self, left: &str, right: &str, minimum: u8) -> (Vec<(String, f32)>, f32) {
        if core_engine::assistance::prediction::ends_sentence(left) {
            return (Vec::new(), 0.);
        }
        let input = self.features(left, right);
        if input.is_empty() {
            return (Vec::new(), 0.);
        }
        let scores = self.probabilities(&self.hidden(&input));
        let mut ranked: Vec<_> = self
            .words
            .iter()
            .zip(scores)
            .filter(|(w, _)| {
                core_engine::assistance::prediction::valid_proposal(left, w)
                    && learning::fits_right(w, right)
            })
            .collect();
        ranked.sort_by(|(a, p), (b, q)| q.total_cmp(p).then(a.cmp(b)));
        let next = ranked.get(1).map_or(0., |(_, p)| *p);
        let shown = ranked
            .into_iter()
            .take_while(|(_, p)| {
                *p > 1.0 / self.words.len() as f32 && *p * 100.0 >= f32::from(minimum)
            })
            .take(3)
            .map(|(word, probability)| (word.clone(), probability))
            .collect();
        (shown, next)
    }
    /// In-memory weight bytes, excluding labels and serialization overhead.
    pub fn parameter_bytes(&self) -> usize {
        (self.embeddings.len() + self.output.len()) * HIDDEN * std::mem::size_of::<f32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_engine::assistance::fusion::SuffixSupport;
    use learning::Algorithm;

    #[test]
    fn legacy_rows_keep_their_mapping_but_votes_require_the_same_suffix_algorithm() {
        let mut rows = vec![[0_f32; HIDDEN]; FEATURES];
        rows['去' as usize * 31 % FEATURES] = [1.; HIDDEN];
        let mut net: Network = serde_json::from_value(serde_json::json!({
            "embeddings": rows, "words": ["车站", "车间"],
            "output": vec![[1.; HIDDEN], [-1.; HIDDEN]]
        }))
        .unwrap();
        assert!(net.valid());
        assert_eq!(net.predict("准备去", "", 0), ["车站"]);
        assert_eq!(net.reliability, Reliability::default());
        net.reliability.observe(
            "准备去",
            SuffixSupport {
                length: 2,
                weight: 4,
                total: 4,
                runner_up: 0,
            },
            Lane::Ngram,
        );
        let mut old = learning::fit(
            &[],
            Algorithm::Backoff,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap();
        old.network = Some(net.clone());
        let mut current = old.clone();
        assert_eq!(
            Network::reuse(&old, &current).unwrap().reliability,
            net.reliability
        );
        current.algorithm = Algorithm::Recent;
        let reused = Network::reuse(&old, &current).unwrap();
        assert_eq!(reused.reliability, Reliability::default());
        assert_eq!(reused.predict("准备去", "", 0), ["车站"]);
        old.trained_events.insert("withdrawn".into());
        assert!(Network::reuse(&old, &current).is_none());
    }
}
