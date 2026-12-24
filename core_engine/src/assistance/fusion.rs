//! One post-commit round. Adapters enqueue work, the session admits each
//! response once and publishes an immutable order when the round closes.
mod diagnostics;
mod revision;
use super::{
    prediction::{fits_right, Lexicon},
    PredictionResponse, ProposalRequest, ScoreRequest, Unavailable,
};
use crate::{personal::PredictionMode, session::PredictionSource, Config};
pub use revision::revoke_personal;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

/// Reject diffuse classifier output equally in model validation and live fusion.
pub fn neural_admitted(peak: Option<f32>) -> bool {
    peak.is_some_and(|p| (0.65..=1.).contains(&p))
}

/// One source of post-commit suggestions. The dictionary is fallback-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Lane {
    Ngram,
    Neural,
    General,
    Dictionary,
}

impl Lane {
    /// Whether configuration allows this source, regardless of model availability.
    pub fn enabled(self, config: &Config) -> bool {
        let personal = &config.personal;
        match self {
            Self::Ngram => personal.predict && personal.prediction_mode != PredictionMode::Neural,
            Self::Neural => personal.predict && personal.prediction_mode != PredictionMode::Ngram,
            Self::General => config.prediction.enabled && config.prediction.model.is_some(),
            Self::Dictionary => config.prediction.enabled,
        }
    }

    // Validation hits/displays for the corresponding rank, Laplace-smoothed.
    // An ambiguous suffix carries less evidence than a single continuation.
    // Unobserved tail positions decay from the last calibrated rank.
    fn confidence(self, peak: Option<f32>, count: usize, position: usize) -> f32 {
        let (hits, displays, rank) = match self {
            Self::Ngram if count == 1 => (55, 60, 1),
            Self::Ngram if position == 1 => (10, 15, 1),
            Self::Ngram => (5, 15, 2),
            Self::Neural if !neural_admitted(peak) => return 0.,
            Self::Neural if position == 1 => (65, 76, 1),
            Self::Neural => (5, 16, 2),
            Self::General => (1, 63, 1),
            Self::Dictionary => return 0.,
        };
        (hits + 1) as f32 / (displays + 2) as f32 * rank as f32 / position as f32
    }
    fn source(self) -> PredictionSource {
        match self {
            Self::General => PredictionSource::Model,
            Self::Dictionary => PredictionSource::Dictionary,
            _ => PredictionSource::Personal,
        }
    }
}

/// One worker reply. Only the neural lane supplies a peak probability in [0, 1].
#[derive(Deserialize)]
pub struct Answer {
    pub lane: Lane,
    pub result: Result<PredictionResponse, Unavailable>,
    #[serde(default)]
    pub neural_peak: Option<f32>,
}

impl Answer {
    /// Mark a lane as finished without a usable response.
    pub fn failed(lane: Lane, error: Unavailable) -> Self {
        Self {
            lane,
            result: Err(error),
            neural_peak: None,
        }
    }
    fn words(self, request: &ScoreRequest, config: &Config) -> Result<Vec<String>, Unavailable> {
        match self.result? {
            PredictionResponse::Proposed(reply) => {
                reply.validate(
                    &ProposalRequest {
                        key: request.key,
                        language: request.language.clone(),
                        prefix: request.prefix.clone(),
                        limit: if self.lane == Lane::General {
                            config.prediction.max_candidates.into()
                        } else {
                            16
                        },
                        min_confidence: 0,
                    },
                    request.key,
                )?;
                Ok(reply.words)
            }
            PredictionResponse::Scored(mut reply) if self.lane == Lane::General => {
                reply.validate(request, request.key)?;
                let accepted = reply.prediction_accepted.ok_or(Unavailable::Uncalibrated)?;
                if accepted.is_empty() {
                    return Err(Unavailable::LowConfidence);
                }
                reply
                    .scores
                    .sort_by(|a, b| b.value.total_cmp(&a.value).then(a.id.0.cmp(&b.id.0)));
                Ok(reply
                    .scores
                    .into_iter()
                    .filter(|s| accepted.contains(&s.id))
                    .filter_map(|s| {
                        request
                            .candidates
                            .iter()
                            .find(|c| c.id == s.id)
                            .map(|c| c.text.clone())
                    })
                    .collect())
            }
            _ => Err(Unavailable::Capability),
        }
    }
}

/// Outcome and time in microseconds from round start to collection.
#[derive(Serialize)]
pub struct Branch {
    pub lane: Lane,
    pub elapsed_us: u64,
    pub error: Option<Unavailable>,
}
/// A source's one-based position and calibrated support in [0, 1].
#[derive(Serialize)]
pub struct Contribution {
    pub lane: Lane,
    pub position: usize,
    pub score: f32,
}
/// A merged word with combined support in [0, 1]. Only visible words have
/// a one-based rank. Filtered words retain their original contributions.
#[derive(Serialize)]
pub struct Ranked {
    pub text: String,
    pub score: f32,
    pub contributions: Vec<Contribution>,
    pub rank: Option<usize>,
    pub filtered: Option<Filter>,
}
/// Why a proposed word was excluded from the displayed list.
#[derive(Serialize)]
pub enum Filter {
    WeakNeural,
    Confidence,
    Count,
    RightContext,
}

impl Ranked {
    /// Winning source used to attribute acceptance of this specific word.
    pub fn source(&self) -> PredictionSource {
        self.contributions
            .iter()
            .max_by(|a, b| a.score.total_cmp(&b.score))
            .map_or(PredictionSource::Dictionary, |entry| entry.lane.source())
    }
}

/// Immutable outcome. Parallel wait is measured in microseconds up to the
/// last collected answer, excluding fusion and any dictionary fallback.
#[derive(Serialize)]
pub struct Report {
    pub source: PredictionSource,
    pub lanes: Vec<Branch>,
    pub ranking: Vec<Ranked>,
    pub wait_us: u64,
}
impl Report {
    /// Visible words in final selection order.
    pub fn visible(&self) -> impl Iterator<Item = &Ranked> {
        self.ranking.iter().filter(|item| item.rank.is_some())
    }
}
/// Polling result. Stale requests cannot change a newer view.
#[derive(Serialize)]
#[serde(tag = "state", content = "report")]
pub enum Progress {
    Pending,
    Stale,
    Complete(Report),
}

/// Collects one reply per active lane under a shared deadline.
pub struct Round {
    started: Instant,
    pub(crate) deadline: Instant,
    pending: Vec<Lane>,
    received: BTreeMap<Lane, (Answer, u64)>,
    revoked: Option<Arc<AtomicBool>>,
}

impl Round {
    /// Start the configured clock before dispatching any work.
    pub fn new(config: &Config) -> Self {
        let started = Instant::now();
        Self {
            started,
            deadline: started + Duration::from_millis(config.prediction.wait_ms.into()),
            pending: [Lane::Ngram, Lane::Neural, Lane::General]
                .into_iter()
                .filter(|l| l.enabled(config))
                .collect(),
            received: BTreeMap::new(),
            revoked: None,
        }
    }

    pub(crate) fn watch_profile(&mut self, profile: std::path::PathBuf) {
        self.revoked = Some(revision::subscribe(profile));
    }

    /// Lanes still awaiting their first on-time reply.
    pub fn pending(&self) -> &[Lane] {
        &self.pending
    }

    /// Answers received before the deadline survive a slower sibling. A late
    /// polling tick can close the round but cannot admit a late answer.
    pub fn collect(&mut self, answers: Vec<Answer>, stop: Option<Unavailable>) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.started).as_micros() as u64;
        let stop = if now >= self.deadline {
            Some(Unavailable::Timeout)
        } else {
            stop
        };
        if stop.is_none() {
            for answer in answers {
                if let Some(i) = self.pending.iter().position(|l| *l == answer.lane) {
                    self.pending.remove(i);
                    self.received.insert(answer.lane, (answer, elapsed));
                }
            }
        }
        if let Some(error) = stop {
            for lane in self.pending.drain(..) {
                self.received
                    .insert(lane, (Answer::failed(lane, error), elapsed));
            }
        }
        self.pending.is_empty()
    }

    /// Consume a closed round and apply validation, fusion and display limits once.
    pub fn finish(
        self,
        request: &ScoreRequest,
        config: &Config,
        right: Option<&str>,
        lexicon: Option<&Lexicon>,
    ) -> Report {
        let wait_us = self
            .received
            .values()
            .map(|(_, time)| *time)
            .max()
            .unwrap_or(0);
        let mut lanes = Vec::new();
        let mut merged = BTreeMap::<String, Vec<Contribution>>::new();
        let revoked = self
            .revoked
            .is_some_and(|flag| flag.load(Ordering::Acquire));
        for (lane, (answer, elapsed_us)) in self.received {
            let peak = answer.neural_peak;
            let words = if revoked && matches!(lane, Lane::Ngram | Lane::Neural) {
                Err(Unavailable::Cancelled)
            } else if lane != Lane::General && right.is_none() {
                Err(Unavailable::Capability)
            } else {
                answer.words(request, config)
            };
            lanes.push(Branch {
                lane,
                elapsed_us,
                error: words.as_ref().err().copied(),
            });
            let words = words.unwrap_or_default();
            let count = words.len();
            for (i, text) in words.into_iter().enumerate() {
                merged.entry(text).or_default().push(Contribution {
                    lane,
                    position: i + 1,
                    score: lane.confidence(peak, count, i + 1),
                });
            }
        }
        let mut ranking: Vec<_> = merged
            .into_iter()
            .map(|(text, contributions)| {
                let score = 1. - contributions.iter().map(|c| 1. - c.score).product::<f32>();
                Ranked {
                    text,
                    contributions,
                    score,
                    rank: None,
                    filtered: None,
                }
            })
            .collect();
        // BTreeMap traversal supplies the final text tie-break, independent of arrival.
        ranking.sort_by(|a, b| {
            b.score.total_cmp(&a.score).then(
                a.contributions[0]
                    .position
                    .cmp(&b.contributions[0].position),
            )
        });
        let mut visible = 0;
        let minimum = config.prediction.min_confidence;
        let limit = config.prediction_limit();
        let select = |item: &mut Ranked, count: &mut usize| {
            if item.score == 0. && item.contributions[0].lane == Lane::Neural {
                item.filtered = Some(Filter::WeakNeural);
            } else if !fits_right(&item.text, right.unwrap_or("")) {
                item.filtered = Some(Filter::RightContext);
            } else if item.score * 100. < f32::from(minimum) {
                item.filtered = Some(Filter::Confidence);
            } else if *count >= limit {
                item.filtered = Some(Filter::Count);
            } else {
                *count += 1;
                item.rank = Some(*count);
            }
        };
        for item in &mut ranking {
            select(item, &mut visible);
        }
        for branch in &mut lanes {
            if branch.error.is_some() {
                continue;
            }
            let mut words = ranking.iter().filter(|item| {
                item.contributions
                    .iter()
                    .any(|c| c.lane == branch.lane && c.score > 0.)
            });
            if !words
                .any(|item| item.rank.is_some() || matches!(item.filtered, Some(Filter::Count)))
            {
                branch.error = Some(Unavailable::LowConfidence);
            }
        }
        if visible == 0 && config.prediction.enabled {
            let start = Instant::now();
            let words = lexicon
                .map(|l| l.recall_scored(&request.prefix, 64, 0))
                .unwrap_or_default();
            for (i, (word, score)) in words.into_iter().enumerate() {
                // The same word may have fallen below the combined threshold.
                // Keep its earlier contributions but use only dictionary support
                // for the fallback and preserve the lexicon's order.
                let mut contributions = ranking
                    .iter()
                    .position(|item| item.text == word.text)
                    .map(|index| ranking.remove(index).contributions)
                    .unwrap_or_default();
                contributions.push(Contribution {
                    lane: Lane::Dictionary,
                    position: i + 1,
                    score,
                });
                let mut item = Ranked {
                    text: word.text,
                    score,
                    contributions,
                    rank: None,
                    filtered: None,
                };
                select(&mut item, &mut visible);
                ranking.push(item);
            }
            lanes.push(Branch {
                lane: Lane::Dictionary,
                elapsed_us: start.elapsed().as_micros() as u64,
                error: if visible > 0 {
                    None
                } else if lexicon.is_none() {
                    Some(Unavailable::Load)
                } else {
                    Some(Unavailable::Empty)
                },
            });
        }
        let source = ranking
            .iter()
            .find(|w| w.rank.is_some())
            .map_or(PredictionSource::Empty, Ranked::source);
        Report {
            source,
            lanes,
            ranking,
            wait_us,
        }
    }
}
