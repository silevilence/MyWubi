//! Local counts of confirmed dictionary selections, scoped to the active table.
use crate::personal::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrequencyConfig {
    pub record: bool,
    pub rank: bool,
    pub algorithm: Algorithm,
    pub speed: Speed,
    pub dictionary_mode: DictionaryMode,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    #[default]
    GapWeighted,
    Bayesian,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Slow,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DictionaryMode {
    #[default]
    Prior,
    Preference,
}

impl Speed {
    fn strength(self) -> i128 {
        match self {
            Self::Fast => 3,
            Self::Standard => 10,
            Self::Slow => 30,
        }
    }
}

/// Keep portable learned counts separate from dictionary points and manual preferences.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Contribution {
    pub manual: i64,
    pub manual_order: bool,
    pub learned_points: i64,
    pub learned_votes: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, crate::portable_words::Score>,
    pub move_points: i64,
    pub move_microvotes: i64,
}

const MICROVOTES: i128 = 1_000_000;

pub(crate) type Contributions = BTreeMap<String, BTreeMap<String, Contribution>>;

pub type Counts = BTreeMap<String, BTreeMap<String, u64>>;

pub fn store_path(config: &Path, table: &Path) -> Option<PathBuf> {
    let private = crate::config_path::personal_store_path(config)?;
    let table = table
        .canonicalize()
        .ok()
        .or_else(|| {
            // A restored table can still be staged when its frequency destination is planned.
            Some(
                table
                    .parent()?
                    .canonicalize()
                    .ok()?
                    .join(table.file_name()?),
            )
        })
        .unwrap_or_else(|| table.to_owned());
    let digest = Sha256::digest(table.as_os_str().as_encoded_bytes());
    Some(
        private
            .with_file_name("frequency")
            .join(format!("{digest:x}.json")),
    )
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    pub revision: u64,
    pub counts: Counts,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Statistics {
    // A store identity distinguishes independent devices when a user dictionary is imported.
    pub id: String,
    pub revision: u64,
    pub counts: Counts,
    pub scales: BTreeMap<String, i64>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, History>,
}

pub fn statistics(path: &Path) -> io::Result<Statistics> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Statistics::default()),
        Err(e) => Err(e),
    }
}

pub(crate) type Scores = BTreeMap<String, BTreeMap<String, i64>>;

impl Statistics {
    pub fn histories(&self) -> BTreeMap<String, History> {
        if self.sources.is_empty() && (!self.id.is_empty() || !self.counts.is_empty()) {
            return BTreeMap::from([(
                self.id.clone(),
                History {
                    revision: self.revision,
                    counts: self.counts.clone(),
                },
            )]);
        }
        self.sources.clone()
    }

    pub fn set_histories(&mut self, sources: BTreeMap<String, History>) -> Result<(), String> {
        let mut totals = Counts::new();
        for history in sources.values() {
            for (code, words) in &history.counts {
                for (word, n) in words {
                    let total = totals
                        .entry(code.clone())
                        .or_default()
                        .entry(word.clone())
                        .or_default();
                    *total = total.checked_add(*n).ok_or("学习次数超出范围")?;
                }
            }
        }
        self.counts = totals;
        self.sources = sources;
        Ok(())
    }

    fn consumed(&self, ledger: &BTreeMap<String, Counts>) -> Counts {
        if self.sources.is_empty() {
            return ledger.get(&self.id).cloned().unwrap_or_default();
        }
        let mut totals = Counts::new();
        for counts in self.sources.keys().filter_map(|id| ledger.get(id)) {
            for (code, words) in counts {
                for (word, n) in words {
                    let total = totals
                        .entry(code.clone())
                        .or_default()
                        .entry(word.clone())
                        .or_default();
                    *total = total.saturating_add(*n);
                }
            }
        }
        totals
    }
    pub(crate) fn scores(&self, saved: &Counts) -> Scores {
        let mut scores = Scores::new();
        for (code, words) in &self.counts {
            let scale = self.scales.get(code).copied().unwrap_or(1);
            for (word, count) in words {
                let saved = saved
                    .get(code)
                    .and_then(|row| row.get(word))
                    .copied()
                    .unwrap_or(0);
                let fresh = count.saturating_sub(saved);
                if fresh > 0 {
                    let score = i64::try_from(fresh)
                        .unwrap_or(i64::MAX)
                        .saturating_mul(scale);
                    scores
                        .entry(code.clone())
                        .or_default()
                        .insert(word.clone(), score);
                }
            }
        }
        scores
    }
}

#[derive(Default, Debug)]
pub(crate) struct Ranking {
    pub(crate) index: Option<crate::ranked_prefix::Index>,
    pub scores: Scores,
    pub ties: BTreeMap<String, Vec<String>>,
    config: FrequencyConfig,
    parts: Contributions,
    counts: Counts,
    consumed: Counts,
}
impl Ranking {
    pub(crate) fn same_weights(&self, other: &Self) -> bool {
        self.config == other.config
            && self.scores == other.scores
            && self.ties == other.ties
            && self.parts == other.parts
            && self.counts == other.counts
            && self.consumed == other.consumed
    }

    pub fn weight(&self, row: &crate::Entry) -> i64 {
        let extra = self
            .scores
            .get(&row.code)
            .and_then(|words| words.get(&row.word))
            .copied()
            .unwrap_or(0);
        row.weight.saturating_add(extra)
    }

    pub fn sort(&self, code: &str, rows: &mut [&crate::Entry]) {
        if self.config.algorithm == Algorithm::Bayesian {
            // Dictionary searches already put literal exact matches first. Explicitly
            // partition for callers supplying a mixed group, before any pagination.
            if !rows.is_sorted_by_key(|e| e.code != code) {
                rows.sort_by_key(|e| e.code != code);
            }
            if self.counts.is_empty() && self.parts.is_empty() {
                return;
            }
            let split = rows.partition_point(|row| row.code == code);
            self.sort_bayesian_group(&mut rows[..split], true);
            self.sort_bayesian_group(&mut rows[split..], false);
            return;
        }
        if self.scores.is_empty() {
            return;
        }
        rows.sort_by(|a, b| {
            (b.code == code)
                .cmp(&(a.code == code))
                .then_with(|| self.weight(b).cmp(&self.weight(a)))
                .then_with(|| a.code.cmp(&b.code))
                .then_with(|| {
                    let Some(ties) = self.ties.get(&a.code).filter(|_| a.code == b.code) else {
                        return std::cmp::Ordering::Equal;
                    };
                    let pos = |row: &crate::Entry| {
                        ties.iter()
                            .position(|w| *w == row.word)
                            .unwrap_or(usize::MAX)
                    };
                    pos(a).cmp(&pos(b))
                })
        });
    }

    pub fn bayesian(&self) -> bool {
        self.config.algorithm == Algorithm::Bayesian
    }

    fn components(&self, row: &crate::Entry) -> (i128, i128, i64) {
        let part = self.parts.get(&row.code).and_then(|r| r.get(&row.word));
        let default_part = Contribution::default();
        let part = part.unwrap_or(&default_part);
        let count = |table: &Counts| {
            i128::from(
                table
                    .get(&row.code)
                    .and_then(|r| r.get(&row.word))
                    .copied()
                    .unwrap_or(0),
            )
        };
        // A correction can arrive after a batch was written. Apply its signed delta.
        let evidence =
            (i128::from(part.learned_votes) + count(&self.counts) - count(&self.consumed)).max(0);
        let manual = if self.config.dictionary_mode == DictionaryMode::Preference {
            i128::from(part.manual)
        } else {
            0
        };
        let prior = i128::from(row.weight)
            - i128::from(part.learned_points)
            - i128::from(part.move_points)
            - manual;
        (prior, evidence + manual, part.move_microvotes)
    }

    pub(crate) fn bayesian_group<'a>(
        &self,
        rows: &[&'a crate::Entry],
    ) -> Vec<(&'a crate::Entry, i128)> {
        let inputs: Vec<_> = rows.iter().map(|row| self.components(row)).collect();
        let floor = inputs.iter().map(|v| v.0).min().unwrap_or(0).min(0);
        let total: i128 = inputs.iter().map(|v| v.0 - floor).sum();
        let strength = self.config.speed.strength() * MICROVOTES;
        rows.iter()
            .zip(inputs)
            .map(|(&row, (prior, evidence, bias))| {
                let (weight, denominator) = if total == 0 {
                    (1, rows.len() as i128)
                } else {
                    (prior - floor, total)
                };
                // The denominator of the posterior is common within a group.
                // Fixed-point prior votes also let a manual move reproduce an exact tie.
                let prior_votes = (weight * strength + denominator / 2) / denominator;
                let score = prior_votes + evidence * MICROVOTES + i128::from(bias);
                (row, score)
            })
            .collect()
    }

    fn sort_bayesian_group(&self, rows: &mut [&crate::Entry], exact: bool) {
        if rows.len() < 2 {
            return;
        }
        let mut scored = self.bayesian_group(rows);
        scored.sort_by_key(|(row, score)| {
            let tie = exact
                .then(|| self.ties.get(&row.code))
                .flatten()
                .and_then(|v| v.iter().position(|word| word == &row.word));
            (
                std::cmp::Reverse((*score).max(0)),
                tie.unwrap_or(usize::MAX),
            )
        });
        for (slot, (row, _)) in rows.iter_mut().zip(scored) {
            *slot = row;
        }
    }

    pub(crate) fn build(
        config: &FrequencyConfig,
        data: &Statistics,
        user: Option<&crate::UserDictionary>,
    ) -> Self {
        let saved = user.map(|u| data.consumed(&u.learned)).unwrap_or_default();
        let mut result = Self {
            scores: if config.algorithm == Algorithm::GapWeighted {
                data.scores(&saved)
            } else {
                Scores::new()
            },
            ties: user.map(|u| u.order.clone()).unwrap_or_default(),
            config: config.clone(),
            ..Default::default()
        };
        if config.algorithm == Algorithm::Bayesian {
            result.parts = user.map(|u| u.contributions.clone()).unwrap_or_default();
            result.counts = data.counts.clone();
            result.consumed = saved.clone();
        }
        result
    }

    pub fn load(runtime: &crate::runtime::RuntimeSnapshot) -> Result<Self, String> {
        let path =
            store_path(&runtime.config_path, &runtime.system_table_path).ok_or("词频目录不可用")?;
        let data = statistics(&path).map_err(|e| e.to_string())?;
        let user = runtime
            .config
            .dictionary
            .enable_user_dict
            .then(|| crate::UserDictionary::load(&runtime.user_table_path))
            .transpose()
            .map_err(|e| e.to_string())?;
        Ok(Self::build(&runtime.config.frequency, &data, user.as_ref()))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Preview {
    pub count: usize,
    pub examples: Vec<String>,
    pub version: String,
}

/// The user's adjustment and the consumed counts share one atomic file replacement.
pub fn materialize(config_path: &Path, confirm: Option<&str>) -> Result<Preview, String> {
    use crate::{config_path::resolve_resource_path, Config, Dictionary, Entry, UserDictionary};
    let config = Config::load(config_path).map_err(|e| e.to_string())?;
    if !config.dictionary.enable_user_dict {
        return Err("请先启用用户词库并保存设置".into());
    }
    let table = resolve_resource_path(config_path, &config.dictionary.system_table);
    let path = resolve_resource_path(config_path, &config.dictionary.user_table);
    let file = store_path(config_path, &table).ok_or("词频目录不可用")?;
    let _lock = if confirm.is_some() {
        Some(lock_file(&file).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let data = statistics(&file).map_err(|e| e.to_string())?;
    let mut user = UserDictionary::for_edit(&path, Some(&table)).map_err(|e| e.to_string())?;
    let system = Dictionary::load(&table).map_err(|e| e.to_string())?;
    let dict = crate::runtime::merge_dictionary(system, &path, &config)?;
    let ranking = Ranking::build(&config.frequency, &data, Some(&user));
    let mut parts = user.contributions.clone();
    let mut entries: BTreeMap<_, _> = user
        .entries()
        .iter()
        .map(|e| ((e.code.clone(), e.word.clone()), e.weight))
        .collect();
    let mut order = user.order.clone();
    let mut learned = user.learned.clone();
    let mut examples = Vec::new();
    let mut count = 0;
    let consumed = data.consumed(&user.learned);
    let histories = data.histories();
    let mut changes = data.scores(&consumed);
    if ranking.bayesian() {
        // Include post-save corrections even when the recorder removed the last count.
        for (code, words) in &ranking.consumed {
            for (word, consumed) in words {
                let observed = data
                    .counts
                    .get(code)
                    .and_then(|r| r.get(word))
                    .copied()
                    .unwrap_or(0);
                if observed < *consumed
                    && parts
                        .get(code)
                        .and_then(|r| r.get(word))
                        .is_some_and(|p| p.learned_votes > 0)
                {
                    changes
                        .entry(code.clone())
                        .or_default()
                        .insert(word.clone(), 0);
                }
            }
        }
    }
    for (code, words) in &changes {
        let mut rows = dict.exact(code);
        let mut seen = std::collections::HashSet::new();
        rows.retain(|e| seen.insert(e.word.as_str()));
        let before: BTreeMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, e)| (e.word.as_str(), i + 1))
            .collect();
        // Persist the exact visible order even when automatic ranking is later disabled.
        // Reusing existing weight slots preserves the range of this code's dictionary.
        let slots: Vec<_> = rows.iter().map(|row| row.weight).collect();
        ranking.sort(code, &mut rows);
        for (index, row) in rows.iter().enumerate() {
            let fresh_points = words.get(&row.word);
            let points = if ranking.bayesian() {
                slots[index]
                    .checked_sub(row.weight)
                    .ok_or("词频调整值超出范围")?
            } else {
                fresh_points.copied().unwrap_or(0)
            };
            if points == 0 && fresh_points.is_none() {
                continue;
            }
            let value = entries.entry((code.clone(), row.word.clone())).or_default();
            *value = value.checked_add(points).ok_or("词频调整值超出范围")?;
            let part = parts
                .entry(code.clone())
                .or_default()
                .entry(row.word.clone())
                .or_default();
            let old_score =
                crate::portable_words::Learned::from_part(part, &user.learned, code, &row.word);
            part.sources = old_score.sources;
            part.learned_points = part
                .learned_points
                .checked_add(points)
                .ok_or("词典学习分超出范围")?;
            let mut fresh = 0;
            if fresh_points.is_some() {
                let saved = consumed
                    .get(code)
                    .and_then(|r| r.get(&row.word))
                    .copied()
                    .unwrap_or(0);
                let total = data
                    .counts
                    .get(code)
                    .and_then(|r| r.get(&row.word))
                    .copied()
                    .unwrap_or(0);
                fresh = i128::from(total) - i128::from(saved);
                part.learned_votes = u64::try_from((i128::from(part.learned_votes) + fresh).max(0))
                    .map_err(|_| "词典选词次数超出范围")?;
                let mut remaining_points = points;
                let mut remaining_votes = fresh;
                for (source, history) in &histories {
                    let n = history
                        .counts
                        .get(code)
                        .and_then(|r| r.get(&row.word))
                        .copied()
                        .unwrap_or(0);
                    let prior = learned
                        .entry(source.clone())
                        .or_default()
                        .entry(code.clone())
                        .or_default()
                        .entry(row.word.clone())
                        .or_default();
                    let delta = i128::from(n) - i128::from(*prior);
                    *prior = n;
                    if delta == 0 {
                        continue;
                    }
                    let share = if remaining_votes == 0 {
                        0
                    } else {
                        i64::try_from(i128::from(remaining_points) * delta / remaining_votes)
                            .map_err(|_| "词典学习分超出范围")?
                    };
                    let score = part.sources.entry(source.clone()).or_default();
                    score.points = score
                        .points
                        .checked_add(share)
                        .ok_or("词典学习分超出范围")?;
                    score.votes = u64::try_from((i128::from(score.votes) + delta).max(0))
                        .map_err(|_| "词典选词次数超出范围")?;
                    remaining_points = remaining_points
                        .checked_sub(share)
                        .ok_or("词典学习分超出范围")?;
                    remaining_votes -= delta;
                }
                if remaining_points != 0 {
                    let score = part.sources.entry(data.id.clone()).or_default();
                    score.points = score
                        .points
                        .checked_add(remaining_points)
                        .ok_or("词典学习分超出范围")?;
                }
            } else {
                let score = part.sources.entry(data.id.clone()).or_default();
                score.points = score
                    .points
                    .checked_add(points)
                    .ok_or("词典学习分超出范围")?;
            }
            count += 1;
            if examples.len() < 5 {
                examples.push(format!(
                    "{code}  {}：第 {} 位 → 第 {} 位（选词次数 {fresh:+}）",
                    row.word,
                    before[row.word.as_str()],
                    index + 1
                ));
            }
        }
        if !rows.is_empty() {
            order.insert(
                code.clone(),
                rows.into_iter().map(|e| e.word.clone()).collect(),
            );
        }
    }
    let entries: Vec<_> = entries
        .into_iter()
        .map(|((code, word), weight)| Entry { code, word, weight })
        .collect();
    let preview_bytes = serde_json::to_vec(&(
        &path,
        &table,
        &config.frequency,
        &entries,
        &order,
        &learned,
        &parts,
        &examples,
    ))
    .map_err(|e| e.to_string())?;
    let preview = Preview {
        count,
        examples,
        version: format!("{:x}", Sha256::digest(preview_bytes)),
    };
    if let Some(expected) = confirm {
        if preview.count == 0 {
            return Ok(preview);
        }
        if expected != preview.version {
            return Err("词频或词典已变化，请重新预览后确认".into());
        }
        user.replace_all(entries, order, learned, parts)
            .map_err(|e| e.to_string())?;
    }
    Ok(preview)
}

pub fn lock_file(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))?;
    file.lock()?;
    Ok(file)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub code: String,
    pub word: String,
    pub scale: i64,
}

fn update(path: &Path, add: Option<&Choice>, remove: Option<&Choice>) -> io::Result<()> {
    if add == remove {
        return Ok(());
    }
    let _lock = lock_file(path)?;
    let mut data = statistics(path)?;
    if data.id.is_empty() {
        if data.sources.is_empty() && !data.counts.is_empty() {
            data.sources = data.histories();
        }
        use std::hash::{BuildHasher, RandomState};
        data.id = format!(
            "{:016x}{:016x}",
            RandomState::new().hash_one(0),
            RandomState::new().hash_one(1)
        );
    }
    if let Some(key) = add {
        data.scales.entry(key.code.clone()).or_insert(key.scale);
    }
    let increment = |rev: u64| {
        rev.checked_add(1)
            .ok_or_else(|| io::Error::other("来源版本超限"))
    };
    if data.sources.is_empty() {
        data.revision = increment(data.revision)?;
        adjust(&mut data.counts, add, remove);
    } else {
        let local = data.sources.entry(data.id.clone()).or_default();
        local.revision = increment(local.revision)?;
        let debit = remove.filter(|k| {
            local
                .counts
                .get(&k.code)
                .and_then(|r| r.get(&k.word))
                .copied()
                .unwrap_or(0)
                > 0
        });
        adjust(&mut local.counts, add, debit);
        adjust(&mut data.counts, add, debit);
    }
    crate::data::atomic_write(path, &serde_json::to_vec(&data)?)
}

fn adjust(totals: &mut Counts, add: Option<&Choice>, remove: Option<&Choice>) {
    if let Some(key) = remove {
        if let Some(words) = totals.get_mut(&key.code) {
            if let Some(count) = words.get_mut(&key.word) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    words.remove(&key.word);
                }
            }
            if words.is_empty() {
                totals.remove(&key.code);
            }
        }
    }
    if let Some(key) = add {
        let n = totals
            .entry(key.code.clone())
            .or_default()
            .entry(key.word.clone())
            .or_default();
        *n = n.saturating_add(1);
    }
}

#[derive(Clone)]
struct Selection {
    key: Choice,
    before: Context,
    remaining: String,
    selected: bool,
}

impl Selection {
    fn new(key: Choice, before: Context) -> Self {
        Self {
            remaining: key.word.clone(),
            key,
            before,
            selected: false,
        }
    }

    /// Both hosts expose bounded context. Compare the same suffix at the left edge.
    fn at(&self, next: &Context, inserted: &str) -> bool {
        let (Some(left), Some(actual)) = (&self.before.left, &next.left) else {
            return false;
        };
        if self.before.right.is_none() || self.before.right != next.right || next.discontinuity {
            return false;
        }
        let expected = format!("{left}{inserted}");
        if expected != *actual
            && !(next.truncated
                && actual.encode_utf16().count() >= 511
                && expected.ends_with(actual))
        {
            return false;
        }
        match (&self.before.selection, &next.selection) {
            (Some(before), Some(after))
                if before.absolute && after.absolute && before.unit == after.unit =>
            {
                let len = match before.unit {
                    crate::personal::CoordinateUnit::Utf16 => inserted.encode_utf16().count(),
                    crate::personal::CoordinateUnit::UnicodeScalar => inserted.chars().count(),
                };
                before.start.min(before.end) + len as i64 == after.start.min(after.end)
            }
            _ => true,
        }
    }
}

/// Context and the last edit live only in their editor session. Disk contains aggregate counts.
#[derive(Default)]
pub(crate) struct Tracker {
    context: Option<Context>,
    waiting: Option<Selection>,
    previous: Option<Selection>,
    pub changed: bool,
}

impl Tracker {
    pub fn committed(&mut self, key: Option<Choice>) {
        self.waiting = key
            .zip(self.context.clone())
            .map(|(key, before)| Selection::new(key, before));
    }

    pub fn observe(&mut self, path: &Path, next: Context) -> io::Result<()> {
        self.changed = false;
        let empty = next.selected.as_deref() == Some("");
        if next.discontinuity
            || next.left.is_none()
            || next.right.is_none()
            || next.selected.is_none()
        {
            *self = Self::default();
            return Ok(());
        }
        if let Some(new) = self.waiting.take() {
            if empty && new.at(&next, &new.key.word) {
                let replaced = self
                    .previous
                    .as_ref()
                    .filter(|old| old.selected && old.at(&new.before, ""));
                update(path, Some(&new.key), replaced.map(|old| &old.key))?;
                self.changed = true;
                self.previous = Some(new);
                self.context = Some(next);
                return Ok(());
            }
        }
        if let Some(mut old) = self.previous.take() {
            if next.selected.as_ref() == Some(&old.key.word) && old.at(&next, "") {
                old.selected = true;
                self.previous = Some(old);
            } else if empty && old.at(&next, &old.remaining) {
                old.selected = false;
                self.previous = Some(old);
            } else if empty && old.at(&next, "") {
                update(path, None, Some(&old.key))?;
                self.changed = true;
            } else if empty {
                // A sequence of backspaces may arrive separately or as one coalesced edit.
                let prefix = old
                    .remaining
                    .char_indices()
                    .skip(1)
                    .map(|(end, _)| &old.remaining[..end])
                    .find(|s| old.at(&next, s))
                    .map(str::to_owned);
                if let Some(prefix) = prefix {
                    old.remaining = prefix;
                    old.selected = false;
                    self.previous = Some(old);
                } else if old.selected
                    && old.before.right == next.right
                    && next
                        .left
                        .as_deref()
                        .zip(old.before.left.as_deref())
                        .is_some_and(|(left, before)| left.starts_with(before))
                {
                    update(path, None, Some(&old.key))?;
                    self.changed = true;
                }
            } else if next.selected == old.before.selected && old.at(&next, "") {
                update(path, None, Some(&old.key))?;
                self.changed = true;
            }
        }
        self.context = Some(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state(left: &str, selected: &str) -> Context {
        Context {
            left: Some(left.into()),
            right: Some("尾".into()),
            selected: Some(selected.into()),
            ..Default::default()
        }
    }
    fn key(word: &str) -> Choice {
        Choice {
            code: "ab".into(),
            word: word.into(),
            scale: 1,
        }
    }
    #[test]
    fn only_the_corrected_selection_is_withdrawn() {
        for correction in ["backspace", "undo", "replace"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("counts.json");
            let mut t = Tracker::default();
            t.observe(&path, state("前", "")).unwrap();
            for after in ["前以及", "前以及以及"] {
                t.committed(Some(key("以及")));
                t.observe(&path, state(after, "")).unwrap();
            }
            match correction {
                "backspace" => {
                    t.observe(&path, state("前以及以", "")).unwrap();
                    t.observe(&path, state("前以及", "")).unwrap();
                }
                "undo" => t.observe(&path, state("前以及", "")).unwrap(),
                _ => t.observe(&path, state("前以及", "以及")).unwrap(),
            }
            t.committed(Some(key("已经")));
            t.observe(&path, state("前以及已经", "")).unwrap();
            t.observe(&path, state("前以及已经", "")).unwrap();
            let data = statistics(&path).unwrap().counts;
            assert_eq!(data["ab"]["以及"], 1, "{correction}");
            assert_eq!(data["ab"]["已经"], 1, "{correction}");
        }
    }
    #[test]
    fn two_hosts_keep_independent_corrections_and_one_total() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.json");
        std::thread::scope(|scope| {
            for keep in [true, false] {
                let path = &path;
                scope.spawn(move || {
                    let mut t = Tracker::default();
                    t.observe(path, state("", "")).unwrap();
                    t.committed(Some(key("已经")));
                    t.observe(path, state("已经", "")).unwrap();
                    if !keep {
                        t.observe(path, state("", "")).unwrap();
                    }
                });
            }
        });
        assert_eq!(statistics(&path).unwrap().counts["ab"]["已经"], 1);
    }
}

#[cfg(test)]
mod ranking_tests {
    use super::*;
    fn order(ranking: &Ranking, dict: &crate::Dictionary) -> Vec<String> {
        let mut rows = dict.search(
            "ab",
            crate::SearchOptions {
                prefer_exact: true,
                limit: dict.len(),
            },
        );
        ranking.sort("ab", &mut rows);
        rows.iter().map(|r| r.word.clone()).collect()
    }

    #[test]
    fn bayesian_speed_and_scale_are_independent_of_dictionary_units() {
        let data = Statistics {
            counts: BTreeMap::from([
                ("ab".into(), BTreeMap::from([("乙".into(), 9)])),
                ("abc".into(), BTreeMap::from([("丙".into(), 1_000_000)])),
            ]),
            ..Default::default()
        };
        for units in [1, 1000] {
            let dict = crate::Dictionary::from_text(&format!(
                "ab\t甲\t{}\nab\t乙\t{}\nabc\t丙\t{}\n",
                9 * units,
                units,
                100 * units
            ))
            .unwrap();
            for (speed, first) in [
                (Speed::Fast, "乙"),
                (Speed::Standard, "乙"),
                (Speed::Slow, "甲"),
            ] {
                let config = FrequencyConfig {
                    algorithm: Algorithm::Bayesian,
                    speed,
                    ..Default::default()
                };
                let ranking = Ranking::build(&config, &data, None);
                let rows = order(&ranking, &dict);
                assert_eq!(rows[0], first);
                assert_eq!(rows[2], "丙");
            }
        }
        let zero = crate::Dictionary::from_text("ab\t甲\t0\nab\t乙\t0\n").unwrap();
        let config = FrequencyConfig {
            algorithm: Algorithm::Bayesian,
            ..Default::default()
        };
        assert_eq!(
            order(
                &Ranking::build(&config, &Statistics::default(), None),
                &zero
            ),
            ["甲", "乙"]
        );
        assert_eq!(
            order(&Ranking::build(&config, &data, None), &zero),
            ["乙", "甲"]
        );
        assert_eq!(
            serde_json::from_str::<FrequencyConfig>(r#"{"rank":true}"#)
                .unwrap()
                .algorithm,
            Algorithm::GapWeighted
        );
    }

    #[test]
    fn manual_preferences_are_portable_and_legacy_adjustments_remain_in_prior() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("user.dict");
        fs::write(&file, "# mywubi-user-dict version=2\nab\t旧\t6\n").unwrap();
        let mut user = crate::UserDictionary::load(&file).unwrap();
        user.add(crate::Entry {
            code: "ab".into(),
            word: "新".into(),
            weight: 12,
        })
        .unwrap();
        let export = root.path().join("export.dict");
        user.export(&export).unwrap();
        let mut imported = crate::UserDictionary::load(root.path().join("import.dict")).unwrap();
        imported.import(&export).unwrap();
        let dict = crate::Dictionary::from_text("ab\t甲\t90\nab\t旧\t16\nab\t新\t12\n").unwrap();
        for (mode, first) in [
            (DictionaryMode::Prior, "甲"),
            (DictionaryMode::Preference, "新"),
        ] {
            let config = FrequencyConfig {
                algorithm: Algorithm::Bayesian,
                dictionary_mode: mode,
                ..Default::default()
            };
            let ranking = Ranking::build(&config, &Statistics::default(), Some(&imported));
            assert_eq!(order(&ranking, &dict)[0], first);
            assert_eq!(ranking.components(dict.exact("ab")[1]), (16, 0, 0));
        }
    }

    #[test]
    fn recording_and_ranking_can_be_enabled_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frequency.json");
        let key = Choice {
            code: "ab".into(),
            word: "乙".into(),
            scale: 4,
        };
        for _ in 0..3 {
            update(&path, Some(&key), None).unwrap();
        }
        let counts = statistics(&path).unwrap();
        let ranking = Ranking {
            scores: counts.scores(&Counts::new()),
            ..Default::default()
        };
        let dictionary = crate::Dictionary::from_text("ab\t甲\t20\nab\t乙\t10\n").unwrap();
        let mut rows = dictionary.exact("ab");
        ranking.sort("ab", &mut rows);
        assert_eq!(rows[0].word, "乙");
        assert_eq!(dictionary.exact("ab")[0].word, "甲");
        update(&path, None, Some(&key)).unwrap();
        let ranking = Ranking {
            scores: statistics(&path).unwrap().scores(&Counts::new()),
            ..Default::default()
        };
        ranking.sort("ab", &mut rows);
        assert_eq!(rows[0].word, "甲");
    }
}

#[cfg(test)]
mod materialize_tests {
    use super::*;
    use crate::{Config, UserDictionary};

    #[test]
    fn bayesian_batch_preserves_visible_order_and_corrections_count_once() {
        let root = tempfile::tempdir_in(dirs::data_local_dir().unwrap()).unwrap();
        let path = root.path().join("config.toml");
        let table = root.path().join("main.dict");
        let user = root.path().join("user.dict");
        fs::write(&table, "ab\t甲\t9000\nab\t乙\t1000\n").unwrap();
        let mut config = Config::default();
        config.frequency.algorithm = Algorithm::Bayesian;
        config.dictionary.enable_user_dict = true;
        config.dictionary.system_table = table.clone();
        config.dictionary.user_table = user.clone();
        config.save(&path).unwrap();
        let file = store_path(&path, &table).unwrap();
        let choice = Choice {
            code: "ab".into(),
            word: "乙".into(),
            scale: 1,
        };
        for _ in 0..9 {
            update(&file, Some(&choice), None).unwrap();
        }
        let preview = materialize(&path, None).unwrap();
        materialize(&path, Some(&preview.version)).unwrap();
        assert_eq!(materialize(&path, None).unwrap().count, 0);
        let dict = crate::runtime::load_dictionary(&table, &user, &config).unwrap();
        assert_eq!(dict.exact("ab")[0].word, "乙");
        let saved = UserDictionary::load(&user).unwrap();
        for expected in [9, 8, 7] {
            let ranking =
                Ranking::build(&config.frequency, &statistics(&file).unwrap(), Some(&saved));
            let mut rows = dict.exact("ab");
            assert_eq!(ranking.components(rows[0]), (1000, expected, 0));
            ranking.sort("ab", &mut rows);
            assert_eq!(rows[0].word, if expected >= 8 { "乙" } else { "甲" });
            update(&file, None, Some(&choice)).unwrap();
        }
    }

    #[test]
    fn confirmed_batch_consumes_counts_atomically_and_rejects_changed_preview() {
        let private = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
        fs::create_dir_all(&private).unwrap();
        let root = tempfile::tempdir_in(private).unwrap();
        let config = root.path().join("config.toml");
        let table = root.path().join("main.dict");
        let user = root.path().join("user.dict");
        fs::write(&table, "ab\t甲\t20\nab\t乙\t10\n").unwrap();
        fs::write(&user, "# mywubi-user-dict version=2\nab\t乙\t5\n").unwrap();
        let mut c = Config::default();
        c.dictionary.enable_user_dict = true;
        c.dictionary.system_table = table.clone();
        c.dictionary.user_table = user.clone();
        c.save(&config).unwrap();
        let file = store_path(&config, &table).unwrap();
        let key = Choice {
            code: "ab".into(),
            word: "乙".into(),
            scale: 4,
        };
        update(&file, Some(&key), None).unwrap();
        let old = materialize(&config, None).unwrap();
        update(&file, Some(&key), None).unwrap();
        update(&file, Some(&key), None).unwrap();
        assert!(materialize(&config, Some(&old.version)).is_err());
        assert_eq!(UserDictionary::load(&user).unwrap().entries()[0].weight, 5);
        let preview = materialize(&config, None).unwrap();
        assert_eq!(preview.count, 1);
        let mut stale_editor = UserDictionary::for_edit(&user, Some(&table)).unwrap();
        assert_eq!(
            materialize(&config, Some(&preview.version)).unwrap().count,
            1
        );
        assert!(stale_editor.remove(0).is_err());
        assert_eq!(UserDictionary::load(&user).unwrap().entries()[0].weight, 17);
        assert_eq!(
            materialize(&config, Some(&preview.version)).unwrap().count,
            0
        );
        assert_eq!(materialize(&config, None).unwrap().count, 0);
        assert_eq!(
            fs::read_to_string(&table).unwrap(),
            "ab\t甲\t20\nab\t乙\t10\n"
        );
    }
}
