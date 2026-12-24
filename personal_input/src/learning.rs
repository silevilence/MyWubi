//! Bounded suffix/phrase baseline, experimental until real temporal evaluation.
use crate::{
    network::Network,
    samples::{self, Sample},
    store::{digest, Store},
    Error, Result,
};
use core_engine::assistance::fusion::{Evidence, SuffixSupport};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
pub const MAX_SAMPLES: usize = 20_000;
pub const MAX_MODEL_BYTES: usize = 8 * 1024 * 1024;
pub const MIN_SAMPLES: usize = 20;
pub const BATCH_SECONDS: u64 = 2;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Algorithm {
    ExactSuffix,
    Backoff,
    Interpolated,
    Recent,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Phrase {
    pub left: String,
    pub right: String,
    pub text: String,
    pub count: u32,
    /// Recomputed from manual confirmations at each publication.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirmed_recently: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Model {
    pub trained_events: std::collections::BTreeSet<String>,
    pub format: u32,
    pub version: String,
    pub created_ms: u64,
    pub data_epoch: u64,
    pub data_hash: String,
    pub sample_count: usize,
    pub algorithm: Algorithm,
    pub tokenizer: String,
    pub entries: Vec<Phrase>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::network::optional"
    )]
    pub network: Option<Network>,
    #[serde(default)]
    pub network_evaluated: bool,
    pub evaluation: Metrics,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Metrics {
    pub samples: usize,
    pub top1: usize,
    pub top3: usize,
    pub covered: usize,
    pub wrong: usize,
    /// Historical model JSON name; this counts characters and is only a proxy.
    #[serde(rename = "saved_keys")]
    pub hit_characters_minus_one: usize,
    /// Historical model JSON name; membership in a dictionary is not tested here.
    #[serde(rename = "new_phrases")]
    pub multi_character_hits: usize,
    pub latency_us_p50: u64,
    pub latency_us_p95: u64,
    pub latency_us_p99: u64,
}

impl Metrics {
    /// Compare on the same validation events. F0.5 favors precision among
    /// displays while rewarding hits across the entire window, including skips.
    pub fn can_replace(&self, previous: &Self) -> bool {
        if self.samples != previous.samples
            || self.top1 < previous.top1
            || self.top3 < previous.top3
        {
            return false;
        }
        if self.top3 == previous.top3 {
            return self.covered <= previous.covered;
        }
        // F0.5 = 5 * top3 / (samples + 4 * covered). Compare without rounding.
        let denominator = |m: &Self| m.samples as u128 + 4 * m.covered as u128;
        self.top3 as u128 * denominator(previous) >= previous.top3 as u128 * denominator(self)
    }
}

pub fn select_algorithm(exact: &Metrics, backoff: &Metrics) -> Algorithm {
    if backoff.top3 > exact.top3 && backoff.can_replace(exact) {
        Algorithm::Backoff
    } else {
        Algorithm::ExactSuffix
    }
}

/// Visit each training order only once. A short full prefix stands in for
/// every order longer than it, even when it ends in a multibyte character.
fn suffixes(text: &str, algorithm: Algorithm) -> impl Iterator<Item = (usize, &str)> {
    text.char_indices()
        .rev()
        .take(8)
        .enumerate()
        .filter_map(move |(offset, (start, _))| {
            let n = offset + 1;
            let backoff = algorithm != Algorithm::ExactSuffix && matches!(n, 1 | 2 | 4);
            (backoff || n == 8 || start == 0).then_some((n, &text[start..]))
        })
}
fn right_prefix(text: &str) -> &str {
    text.char_indices()
        .nth(8)
        .map_or(text, |(end, _)| &text[..end])
}
pub use core_engine::assistance::prediction::fits_right;
impl Model {
    pub fn predict(&self, left: &str, right: &str, limit: usize) -> Vec<String> {
        self.predict_filtered(left, right, limit, 0)
    }
    pub fn predict_filtered(
        &self,
        left: &str,
        right: &str,
        limit: usize,
        minimum: u8,
    ) -> Vec<String> {
        if left.is_empty() {
            return Vec::new();
        }
        rank(
            &self.entries,
            self.algorithm,
            left,
            right_prefix(right),
            limit,
            minimum,
        )
        .0
    }
}
fn rank<'a>(
    phrases: impl IntoIterator<Item = &'a Phrase>,
    algorithm: Algorithm,
    left: &str,
    right: &str,
    limit: usize,
    minimum: u8,
) -> (Vec<String>, Evidence) {
    let mut support = [(0u64, 0u64); 9];
    let mut matches = Vec::new();
    for phrase in phrases {
        if !left.ends_with(&phrase.left)
            || phrase.left.is_empty()
            || phrase.right != right
            || !core_engine::assistance::prediction::valid_proposal(left, &phrase.text)
            || !fits_right(&phrase.text, right)
        {
            continue;
        }
        let n = phrase.left.chars().count();
        // A single manual commit has weight two. Don't generalize that
        // observation to unrelated phrases sharing just their final character.
        if n == 1 && left != phrase.left && phrase.count <= 2 {
            continue;
        }
        let Some((total, best)) = support.get_mut(n) else {
            continue;
        };
        let weight = u64::from(phrase.count);
        *total += weight;
        *best = (*best).max(weight);
        matches.push((phrase, n));
    }
    // A repeated majority at a more specific suffix supersedes shorter
    // fallbacks. Keep alternatives at that length and all longer matches.
    let cutoff = (2..support.len())
        .rev()
        .find(|&n| {
            let (total, best) = support[n];
            best >= 4 && 3 * best >= 2 * total
        })
        .unwrap_or(1);
    let interpolate = matches!(algorithm, Algorithm::Interpolated | Algorithm::Recent);
    let mut scored: BTreeMap<&str, u64> = BTreeMap::new();
    for &(phrase, n) in &matches {
        if !interpolate && n < cutoff {
            continue;
        }
        let score = u64::from(phrase.count) * (n * n) as u64;
        let value = scored.entry(&phrase.text).or_default();
        if interpolate {
            // Normalize each order independently so a common single character
            // cannot swamp evidence from longer, more specific contexts.
            *value += score * 1_000_000 / support[n].0;
        } else {
            *value = (*value).max(score);
        }
    }
    if minimum > 0 {
        let total: u128 = scored.values().copied().map(u128::from).sum();
        scored.retain(|_, score| u128::from(*score) * 100 >= total * u128::from(minimum));
    }
    let mut scored: Vec<_> = scored.into_iter().collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let words: Vec<_> = scored
        .into_iter()
        .take(limit.min(16))
        .map(|(s, _)| s.to_owned())
        .collect();
    // Measure one suffix order, even if interpolation used several. Each
    // training event contributes to this order at most once.
    let suffix = words.first().and_then(|first| {
        let &(phrase, n) = matches
            .iter()
            .filter(|(p, len)| p.text == *first && (interpolate || *len >= cutoff))
            .max_by_key(|(_, len)| *len)?;
        let runner_up = matches
            .iter()
            .filter(|(p, len)| *len == n && p.text != *first)
            .map(|(p, _)| p.count)
            .max()
            .unwrap_or_default();
        Some(SuffixSupport {
            length: n as u8,
            weight: phrase.count,
            total: support[n].0,
            runner_up,
        })
    });
    let recent_position = suffix.and_then(|support| {
        let (recent, _) = matches
            .iter()
            .find(|(phrase, n)| *n == usize::from(support.length) && phrase.confirmed_recently)?;
        words
            .iter()
            .position(|w| *w == recent.text)
            .filter(|&i| i != 0)
            .map(|i| i + 1)
    });
    (
        words,
        Evidence {
            suffix,
            recent_position,
            ..Default::default()
        },
    )
}

/// Entries form a compact sorted index. Only matching (left suffix, right
/// prefix) ranges enter ranking. The on-disk model stays backward compatible.
pub struct IndexedModel(Model);
impl IndexedModel {
    pub(crate) fn version(&self) -> &str {
        &self.0.version
    }
    pub(crate) fn network(&self) -> Option<&crate::network::Network> {
        self.0.network.as_ref()
    }

    pub fn new(mut model: Model) -> Self {
        model
            .entries
            .sort_unstable_by(|a, b| (&a.left, &a.right).cmp(&(&b.left, &b.right)));
        Self(model)
    }
    pub fn predict(&self, left: &str, right: &str, minimum: u8) -> Vec<String> {
        self.predict_with_evidence(left, right, minimum).0
    }
    /// Return at most 16 words above the percentage floor, plus weighted
    /// counts for the first word at its longest matching suffix only.
    pub fn predict_with_evidence(
        &self,
        left: &str,
        right: &str,
        minimum: u8,
    ) -> (Vec<String>, Evidence) {
        predict_sorted(&self.0, left, right, 16, minimum)
    }
}

fn predict_sorted(
    model: &Model,
    left: &str,
    right: &str,
    limit: usize,
    minimum: u8,
) -> (Vec<String>, Evidence) {
    let entries = &model.entries;
    let right = right_prefix(right);
    let matches = left.char_indices().rev().take(8).flat_map(|(i, _)| {
        let key = (&left[i..], right);
        let first = entries.partition_point(|p| (p.left.as_str(), p.right.as_str()) < key);
        entries[first..]
            .iter()
            .take_while(move |p| (p.left.as_str(), p.right.as_str()) == key)
    });
    rank(matches, model.algorithm, left, right, limit, minimum)
}

impl Model {
    pub fn valid(&self) -> bool {
        self.format == 1
            && self.tokenizer == "unicode-scalar-v1"
            && self.sample_count >= MIN_SAMPLES
            && !self.entries.is_empty()
            && self.entries.len() <= MAX_SAMPLES * 4
            && self.entries.iter().all(|p| {
                p.count > 0
                    && !p.text.is_empty()
                    && p.text.chars().count() <= 64
                    && p.left.chars().count() <= 8
                    && p.right.chars().count() <= 8
            })
    }
}
// The recent index gives four votes to an event in its last quarter. The
// extra three affect order only, never the evidence for an actual habit.
const RECENT_EXTRA: u32 = 3;

fn boost_start(algorithm: Algorithm, samples: usize) -> usize {
    if algorithm == Algorithm::Recent {
        samples * 3 / 4
    } else {
        samples
    }
}

pub(crate) fn fit(
    samples: &[Sample],
    algorithm: Algorithm,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Model> {
    let mut counts = BTreeMap::<(&str, &str, &str), u32>::new();
    let boost = boost_start(algorithm, samples.len());
    for (index, sample) in samples.iter().enumerate() {
        if index % 32 == 0 && (cancel.load(Ordering::Acquire) || Instant::now() >= deadline) {
            return Err(Error::Invalid("学习已暂停或达到批次预算"));
        }
        let right = right_prefix(&sample.right);
        for (n, left) in suffixes(&sample.left, algorithm) {
            let key = (left, right, sample.target.as_str());
            // Keep the single-character evidence floor independent of age.
            let recent = index >= boost && n > 1;
            *counts.entry(key).or_default() +=
                sample.weight * if recent { 1 + RECENT_EXTRA } else { 1 };
        }
    }
    Ok(Model {
        trained_events: samples.iter().map(|s| s.event.clone()).collect(),
        format: 1,
        version: crate::identity()?,
        created_ms: crate::now_ms(),
        data_epoch: 0,
        data_hash: String::new(),
        sample_count: samples.len(),
        algorithm,
        network: None,
        network_evaluated: false,
        tokenizer: "unicode-scalar-v1".into(),
        entries: counts
            .into_iter()
            .map(|((left, right, text), count)| Phrase {
                left: left.to_owned(),
                right: right.to_owned(),
                text: text.to_owned(),
                count,
                confirmed_recently: false,
            })
            .collect(),
        evaluation: Metrics::default(),
    })
}
fn fit_or_update(
    previous: Option<&Model>,
    samples: &[Sample],
    algorithm: Algorithm,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Model> {
    let mut model = build_counts(previous, samples, algorithm, cancel, deadline)?;
    confirm_recent(&mut model, samples, cancel, deadline)?;
    Ok(model)
}

#[derive(Default)]
struct RecentRun<'a> {
    word: &'a str,
    manual: usize,
    ended: bool,
    extra_weight: u32,
}

/// Keep only the final run at a given suffix and right context. Selecting
/// our own proposal cannot manufacture additional manual confirmations.
fn confirm_recent(
    model: &mut Model,
    samples: &[Sample],
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<()> {
    let mut runs = BTreeMap::new();
    let confirmation = samples.len() * 4 / 5;
    let boost = boost_start(model.algorithm, samples.len());
    // Read backwards to identify the latest word once. For the recent
    // index we also need its full bonus, even before the final run began.
    for (index, sample) in samples
        .iter()
        .enumerate()
        .skip(confirmation.min(boost))
        .rev()
    {
        if index % 32 == 0 && (cancel.load(Ordering::Acquire) || Instant::now() >= deadline) {
            return Err(Error::Invalid("学习已暂停或达到批次预算"));
        }
        let right = right_prefix(&sample.right);
        let target = sample.target.as_str();
        for (n, left) in suffixes(&sample.left, model.algorithm) {
            if n == 1 {
                continue;
            }
            let run = runs.entry((left, right)).or_insert_with(|| RecentRun {
                word: target,
                ..Default::default()
            });
            if run.word != target {
                run.ended = true;
                continue;
            }
            if index >= boost {
                run.extra_weight += sample.weight * RECENT_EXTRA;
            }
            if !run.ended
                && index >= confirmation
                && matches!(sample.source, crate::Source::Code | crate::Source::Literal)
            {
                run.manual += 1;
            }
        }
    }
    // Both a full fit and the incremental merge sort by (left, right, text).
    // Recompute even the false values so old marks expire on an update.
    for group in model
        .entries
        .chunk_by_mut(|a, b| a.left == b.left && a.right == b.right)
    {
        let ambiguous = group.len() > 1;
        for phrase in group {
            phrase.confirmed_recently = ambiguous
                && runs
                    .get(&(phrase.left.as_str(), phrase.right.as_str()))
                    .is_some_and(|run| {
                        run.manual >= 2
                            && run.word == phrase.text
                            && phrase.count.saturating_sub(run.extra_weight)
                                >= SuffixSupport::MIN_RECENT_WEIGHT
                    });
        }
    }
    Ok(())
}

/// Only immutable, append-only event prefixes can reuse counts. A moving
/// recency window changes old weights and must always be rebuilt.
fn build_counts(
    previous: Option<&Model>,
    samples: &[Sample],
    algorithm: Algorithm,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Model> {
    let Some(old) = previous.filter(|old| {
        old.algorithm == algorithm
            && algorithm != Algorithm::Recent
            && old.sample_count == old.trained_events.len()
            && samples.len() > old.sample_count
            && samples[..old.sample_count]
                .iter()
                .all(|s| old.trained_events.contains(&s.event))
    }) else {
        return fit(samples, algorithm, cancel, deadline);
    };
    let mut model = fit(&samples[old.sample_count..], algorithm, cancel, deadline)?;
    model.sample_count = samples.len();
    model
        .trained_events
        .extend(old.trained_events.iter().cloned());
    model.entries.extend_from_slice(&old.entries);
    model
        .entries
        .sort_by(|a, b| (&a.left, &a.right, &a.text).cmp(&(&b.left, &b.right, &b.text)));
    model.entries.dedup_by(|a, b| {
        if (a.left.as_str(), a.right.as_str(), a.text.as_str())
            != (b.left.as_str(), b.right.as_str(), b.text.as_str())
        {
            return false;
        }
        b.count = b.count.saturating_add(a.count);
        true
    });
    Ok(model)
}

/// Replay an update using the same immutable event identities as the store.
pub fn replay_update(previous: &Model, samples: &[Sample]) -> Result<Option<Model>> {
    replay(Some(previous), samples, previous.algorithm)
}

/// Fit an in-memory model under the production sample, time and size budgets.
pub fn replay_model(samples: &[Sample], algorithm: Algorithm) -> Result<Option<Model>> {
    replay(None, samples, algorithm)
}
fn replay(
    previous: Option<&Model>,
    samples: &[Sample],
    algorithm: Algorithm,
) -> Result<Option<Model>> {
    let supported = training_window(samples);
    if supported.len() < MIN_SAMPLES {
        return Ok(None);
    }
    let model = fit_or_update(
        previous,
        &supported,
        algorithm,
        &AtomicBool::new(false),
        Instant::now() + Duration::from_secs(BATCH_SECONDS),
    )?;
    if !model.valid() || serde_json::to_vec(&model)?.len() > MAX_MODEL_BYTES {
        return Err(Error::Invalid("评测模型超过发布预算"));
    }
    Ok(Some(model))
}

/// Keep the most recent eligible events in chronological order, before
/// splitting train and validation data for either personal model.
pub fn training_window(samples: &[Sample]) -> Vec<Sample> {
    let mut supported: Vec<_> = samples
        .iter()
        .rev()
        .filter(|s| core_engine::assistance::prediction::valid_proposal(&s.left, &s.target))
        .take(MAX_SAMPLES)
        .cloned()
        .collect();
    supported.reverse();
    supported
}
pub fn evaluate(model: &Model, samples: &[Sample]) -> Metrics {
    evaluate_checked(
        model,
        samples,
        &AtomicBool::new(false),
        Instant::now() + Duration::from_secs(300),
    )
    .unwrap_or_default()
}
fn evaluate_checked(
    model: &Model,
    samples: &[Sample],
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Metrics> {
    let mut result = Metrics {
        samples: samples.len(),
        ..Default::default()
    };
    let mut latencies = Vec::new();
    // fit emits BTreeMap order. Older or hand-built models may be unsorted.
    let sorted = model
        .entries
        .is_sorted_by(|a, b| (&a.left, &a.right) <= (&b.left, &b.right));
    for sample in samples {
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(Error::Invalid("评测已暂停或达到批次预算"));
        }
        let start = Instant::now();
        let candidates = if sorted {
            predict_sorted(model, &sample.left, &sample.right, 3, 0).0
        } else {
            model.predict(&sample.left, &sample.right, 3)
        };
        latencies.push(start.elapsed().as_micros() as u64);
        result.covered += usize::from(!candidates.is_empty());
        result.top1 += usize::from(candidates.first() == Some(&sample.target));
        if candidates.contains(&sample.target) {
            result.top3 += 1;
            result.hit_characters_minus_one += sample.target.chars().count().saturating_sub(1);
            result.multi_character_hits += usize::from(sample.target.chars().count() > 1);
        } else if !candidates.is_empty() {
            result.wrong += 1;
        }
    }
    latencies.sort_unstable();
    let p = |n: usize| {
        latencies
            .get(latencies.len().saturating_sub(1) * n / 100)
            .copied()
            .unwrap_or(0)
    };
    result.latency_us_p50 = p(50);
    result.latency_us_p95 = p(95);
    result.latency_us_p99 = p(99);
    Ok(result)
}
#[derive(Serialize, Deserialize)]
pub struct Comparison {
    pub exact: Metrics,
    pub backoff: Metrics,
    pub interpolated: Metrics,
    pub recent: Metrics,
    pub selected: Algorithm,
    pub training: usize,
    pub validation: usize,
    pub quality_accepted: bool,
}
impl Comparison {
    fn metrics(&self, algorithm: Algorithm) -> &Metrics {
        match algorithm {
            Algorithm::ExactSuffix => &self.exact,
            Algorithm::Backoff => &self.backoff,
            Algorithm::Interpolated => &self.interpolated,
            Algorithm::Recent => &self.recent,
        }
    }
}
pub fn compare(samples: &[Sample], cancel: &AtomicBool, deadline: Instant) -> Result<Comparison> {
    let split = samples.len() * 4 / 5;
    let (train, validation) = samples.split_at(split);
    let exact = evaluate_checked(
        &fit(train, Algorithm::ExactSuffix, cancel, deadline)?,
        validation,
        cancel,
        deadline,
    )?;
    let mut orders = fit(train, Algorithm::Backoff, cancel, deadline)?;
    let backoff = evaluate_checked(&orders, validation, cancel, deadline)?;
    orders.algorithm = Algorithm::Interpolated;
    let interpolated = evaluate_checked(&orders, validation, cancel, deadline)?;
    drop(orders);
    let recent = evaluate_checked(
        &fit(train, Algorithm::Recent, cancel, deadline)?,
        validation,
        cancel,
        deadline,
    )?;
    // When the local validation slice cannot distinguish two useful models,
    // the multi-order index can also handle a previously unseen prefix.
    // Keep select_algorithm unchanged for the historical baseline replay.
    let selected = if backoff.top3 > 0 && backoff.can_replace(&exact) {
        Algorithm::Backoff
    } else {
        Algorithm::ExactSuffix
    };
    let mut result = Comparison {
        exact,
        backoff,
        interpolated,
        recent,
        selected,
        training: train.len(),
        validation: validation.len(),
        quality_accepted: false,
    };
    for algorithm in [Algorithm::Interpolated, Algorithm::Recent] {
        let candidate = result.metrics(algorithm);
        let best = result.metrics(result.selected);
        if (candidate.top1 > best.top1 || candidate.top3 > best.top3) && candidate.can_replace(best)
        {
            result.selected = algorithm;
        }
    }
    Ok(result)
}
fn validated_model(path: &std::path::Path, state: &crate::store::Snapshot) -> Result<Model> {
    validate(read_model(path)?, state)
}
pub(crate) fn read_model(path: &std::path::Path) -> Result<Model> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_MODEL_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_MODEL_BYTES {
        return Err(Error::Invalid("个人模型超过资源上限"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}
pub(crate) fn withdrawal(event: &crate::Event) -> Option<&String> {
    match &event.change {
        crate::Change::Edit {
            related: Some(id),
            operation: crate::EditKind::Delete | crate::EditKind::Replace | crate::EditKind::Undo,
        } if event.evidence == crate::Evidence::Observed => Some(id),
        _ => None,
    }
}
pub(crate) fn validate(model: Model, state: &crate::store::Snapshot) -> Result<Model> {
    let withdrawn = state
        .events
        .values()
        .filter_map(withdrawal)
        .any(|id| model.trained_events.contains(id));
    if !model.valid() || model.data_epoch != state.data_epoch || withdrawn {
        return Err(Error::Invalid("个人模型失效，需要重新训练"));
    }
    Ok(model)
}
pub fn load(store: &Store) -> Result<Model> {
    let _lock = store.lock()?;
    let path = store.root.join("model.json");
    if !path.is_file() {
        return Err(Error::Invalid("个人模型尚未就绪"));
    }
    validated_model(&path, &store.load_locked()?)
}
pub fn train(store: &Store, cancel: &AtomicBool) -> Result<Model> {
    train_checked(store, cancel, || Ok(true))
}
pub(crate) fn train_configured(
    store: &Store,
    cancel: &AtomicBool,
    config: &std::path::Path,
) -> Result<Model> {
    train_checked(store, cancel, || {
        let settings = core_engine::Config::load(config)
            .map_err(|_| Error::Invalid("配置读取失败"))?
            .personal;
        if !settings.learn {
            return Err(Error::Invalid("后台学习已暂停，请开启并保存后更新"));
        }
        Ok(settings.prediction_mode != core_engine::personal::PredictionMode::Ngram)
    })
}
fn train_checked(
    store: &Store,
    cancel: &AtomicBool,
    permission: impl Fn() -> Result<bool>,
) -> Result<Model> {
    let evaluate_network = permission()?;
    let _training = {
        use fs2::FileExt;
        std::fs::create_dir_all(&store.root)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(store.root.join("training.lock"))?;
        file.try_lock_exclusive()
            .map_err(|_| Error::Invalid("已有个人学习任务"))?;
        file
    };
    let deadline = Instant::now() + Duration::from_secs(BATCH_SECONDS);
    // Validate against the same snapshot; rereading the entire journal can
    // consume the learning budget before the first sample is evaluated.
    let (state, old) = {
        let _lock = store.lock()?;
        let state = store.load_locked()?;
        let old = validated_model(&store.root.join("model.json"), &state).ok();
        (state, old)
    };
    let hash = digest(&serde_json::to_vec(&state.events)?);
    if let Some(model) = &old {
        if model.data_hash == hash && (!evaluate_network || model.network_evaluated) {
            return Ok(model.clone());
        }
    }
    let mut samples = samples::build(state.events.into_values());
    samples.kept.retain(|sample| {
        let supported = !sample.left.is_empty()
            && core_engine::assistance::prediction::valid_proposal(&sample.left, &sample.target);
        if !supported {
            samples.excluded.push(samples::Excluded {
                event: sample.event.clone(),
                reason: "unsupported_personal_prediction".into(),
            });
        }
        supported
    });
    if samples.kept.len() < MIN_SAMPLES {
        return Err(Error::Invalid(
            "待积累：至少需要 20 条已确认且上下文完整的输入",
        ));
    }
    if samples.kept.len() > MAX_SAMPLES {
        samples.kept.drain(..samples.kept.len() - MAX_SAMPLES);
    }
    let comparison = compare(&samples.kept, cancel, deadline)?;
    let metrics = comparison.metrics(comparison.selected).clone();
    // Enabling the optional network on an unchanged store has no fresh
    // events. Keep the validated suffix index untouched in that case.
    let unchanged = old.as_ref().filter(|model| model.data_hash == hash);
    if let Some(old) = old.as_ref().filter(|_| unchanged.is_none()) {
        let (training, validation) = samples.kept.split_at(comparison.training);
        let fresh: Vec<_> = validation
            .iter()
            .filter(|s| !old.trained_events.contains(&s.event))
            .cloned()
            .collect();
        if fresh.len() < 4 {
            return Err(Error::Invalid("待积累：需要至少 4 条未训练的新验证样本"));
        }
        let current = if fresh.len() == validation.len() {
            metrics.clone()
        } else {
            let candidate = fit(training, comparison.selected, cancel, deadline)?;
            evaluate_checked(&candidate, &fresh, cancel, deadline)?
        };
        let previous = evaluate_checked(old, &fresh, cancel, deadline)?;
        if !current.can_replace(&previous) {
            return Err(Error::Invalid("新模型未通过防退化检查，保留原模型"));
        }
    }
    let mut model = if let Some(previous) = unchanged {
        let mut current = previous.clone();
        current.version = crate::identity()?;
        current
    } else {
        let mut current = fit_or_update(
            old.as_ref(),
            &samples.kept,
            comparison.selected,
            cancel,
            deadline,
        )?;
        current.data_hash = hash;
        current.data_epoch = state.data_epoch;
        current.evaluation = metrics;
        current
    };
    // The optional classifier shares the same event identities, retirement
    // epoch and rollback file. It cannot extend the batch or model budgets.
    let net_deadline = deadline - Duration::from_millis(150);
    model.network_evaluated = evaluate_network;
    if evaluate_network {
        model.network = Network::candidate(
            &samples.kept,
            model.algorithm,
            old.as_ref(),
            cancel,
            net_deadline,
        )
        .or_else(|| Network::reuse(old.as_ref()?, &model));
    }
    let mut bytes = serde_json::to_vec(&model)?;
    if bytes.len() > MAX_MODEL_BYTES && model.network.take().is_some() {
        bytes = serde_json::to_vec(&model)?;
    }
    if bytes.len() > MAX_MODEL_BYTES || !model.valid() {
        return Err(Error::Invalid("个人模型未通过结构或资源检查"));
    }
    let _lock = store.lock()?;
    let current = store.load_locked()?;
    if current.data_epoch != model.data_epoch
        || current.generation != state.generation
        || current
            .events
            .values()
            .filter_map(withdrawal)
            .any(|id| model.trained_events.contains(id))
        || cancel.load(Ordering::Acquire)
        || Instant::now() >= deadline
    {
        return Err(Error::Invalid("训练期间数据已替换或任务已暂停"));
    }
    if permission()? != evaluate_network {
        return Err(Error::Invalid("训练期间预测设置已变更，保留原模型"));
    }
    if let Some(old) = old {
        core_engine::data::atomic_write(
            &store.root.join("previous-model.json"),
            &serde_json::to_vec(&old)?,
        )?;
    }
    core_engine::data::atomic_write(
        &store.root.join("training.json"),
        &serde_json::to_vec(&samples)?,
    )?;
    store.invalidate_predictions()?;
    core_engine::data::atomic_write(&store.root.join("model.json"), &bytes)?;
    Ok(model)
}
pub fn rollback(store: &Store) -> Result<()> {
    let _lock = store.lock()?;
    let model = validated_model(
        &store.root.join("previous-model.json"),
        &store.load_locked()?,
    )?;
    store.invalidate_predictions()?;
    core_engine::data::atomic_write(&store.root.join("model.json"), &serde_json::to_vec(&model)?)?;
    Ok(())
}

#[cfg(test)]
mod index_tests {
    use super::*;

    #[test]
    fn repeated_specific_context_outweighs_common_short_suffix() {
        let phrase = |left: &str, text: &str, count| Phrase {
            left: left.into(),
            right: String::new(),
            text: text.into(),
            count,
            confirmed_recently: false,
        };
        let entries = [
            phrase("去", "学校", 60),
            phrase("周末去", "公园", 4),
            phrase("周末去", "郊游", 2),
        ];
        assert_eq!(
            rank(&entries, Algorithm::Backoff, "周末去", "", 3, 0).0,
            ["公园", "郊游"]
        );
        assert_eq!(
            rank(&entries, Algorithm::Backoff, "明天去", "", 3, 0).0,
            ["学校"]
        );
        assert!(rank(&entries, Algorithm::Backoff, "周末去", "学校", 3, 0)
            .0
            .is_empty());
    }

    #[test]
    fn isolated_last_character_is_not_a_preference_for_a_longer_context() {
        let entries = [Phrase {
            left: "去".into(),
            right: String::new(),
            text: "学校".into(),
            count: 2,
            confirmed_recently: false,
        }];
        assert_eq!(
            rank(&entries, Algorithm::Backoff, "去", "", 3, 0).0,
            ["学校"]
        );
        assert!(rank(&entries, Algorithm::Backoff, "周末去", "", 3, 0)
            .0
            .is_empty());
    }

    #[test]
    fn sorted_index_matches_full_scan_for_suffixes_right_context_and_thresholds() {
        let mut entries = Vec::new();
        for (left, right, text, count) in [
            ("北京", "", "大学", 2),
            ("京", "", "市", 18),
            ("北京", "", "市", 9),
            ("在北京", "开会", "工作", 8),
            ("北京", "开会", "开会", 5),
            ("😀在北京", "", "天气", 3),
            ("重庆", "", "市", 8),
            ("甲乙丙丁戊己庚辛", "明天还有很多重要", "事", 4),
        ] {
            entries.push(Phrase {
                left: left.into(),
                right: right.into(),
                text: text.into(),
                count,
                confirmed_recently: false,
            });
        }
        let model = Model {
            trained_events: Default::default(),
            format: 1,
            version: "test".into(),
            created_ms: 0,
            data_epoch: 0,
            data_hash: String::new(),
            sample_count: 20,
            algorithm: Algorithm::Backoff,
            network: None,
            network_evaluated: false,
            tokenizer: "unicode-scalar-v1".into(),
            entries,
            evaluation: Default::default(),
        };
        let index = IndexedModel::new(model.clone());
        for left in [
            "",
            "京",
            "北京",
            "人在北京",
            "😀在北京",
            "重庆",
            "去甲乙丙丁戊己庚辛",
        ] {
            for right in ["", "开会", "明天还有很多重要内容"] {
                for minimum in [0, 1, 10, 50, 100] {
                    assert_eq!(
                        index.predict(left, right, minimum),
                        model.predict_filtered(left, right, 16, minimum)
                    );
                }
            }
        }
    }

    #[test]
    fn model_selection_rewards_useful_coverage_and_protects_first_choice() {
        let metrics = |top1, top3, covered| Metrics {
            samples: 100,
            top1,
            top3,
            covered,
            wrong: covered - top3,
            ..Default::default()
        };
        let old = metrics(3, 4, 10);
        let improved = metrics(5, 9, 20);
        assert!(improved.can_replace(&old));
        assert_eq!(select_algorithm(&old, &improved), Algorithm::Backoff);
        for worse in [
            metrics(2, 9, 10),  // more hits, fewer first choices
            metrics(3, 3, 3),   // perfect precision by skipping useful predictions
            metrics(3, 4, 11),  // unchanged hits, more noise
            metrics(4, 5, 100), // one extra hit by always guessing
        ] {
            assert!(!worse.can_replace(&old));
            assert_eq!(select_algorithm(&old, &worse), Algorithm::ExactSuffix);
        }
        assert!(old.can_replace(&old));
        assert!(!metrics(0, 0, 1).can_replace(&metrics(0, 0, 0)));
    }
}
