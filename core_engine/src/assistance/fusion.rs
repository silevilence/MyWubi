//! One post-commit round. Adapters enqueue work, the session admits each
//! response once and publishes an immutable order when the round closes.
mod diagnostics;
mod revision;
mod score;
use super::{
    prediction::{fits_right, Lexicon},
    PredictionResponse, ProposalRequest, ScoreRequest, Unavailable,
};
use crate::{personal::PredictionMode, session::PredictionSource, Config};
pub use revision::revoke_personal;
pub use score::{Adjustment, Evidence, Reliability, SuffixSupport};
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

    fn source(self) -> PredictionSource {
        match self {
            Self::General => PredictionSource::Model,
            Self::Dictionary => PredictionSource::Dictionary,
            _ => PredictionSource::Personal,
        }
    }
}

/// One worker reply. The flat metadata keeps older neural_peak replies readable.
#[derive(Deserialize)]
pub struct Answer {
    pub lane: Lane,
    pub result: Result<PredictionResponse, Unavailable>,
    #[serde(flatten)]
    pub evidence: Evidence,
}

impl Answer {
    /// Mark a lane as finished without a usable response.
    pub fn failed(lane: Lane, error: Unavailable) -> Self {
        Self {
            lane,
            result: Err(error),
            evidence: Evidence::default(),
        }
    }
    fn words<'a>(
        &'a self,
        request: &'a ScoreRequest,
        config: &Config,
    ) -> Result<Vec<&'a str>, Unavailable> {
        match self.result.as_ref().map_err(|e| *e)? {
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
                Ok(reply.words.iter().map(String::as_str).collect())
            }
            PredictionResponse::Scored(reply) if self.lane == Lane::General => {
                reply.validate(request, request.key)?;
                let accepted = reply
                    .prediction_accepted
                    .as_ref()
                    .ok_or(Unavailable::Uncalibrated)?;
                if accepted.is_empty() {
                    return Err(Unavailable::LowConfidence);
                }
                let mut scores: Vec<_> = reply.scores.iter().collect();
                scores.sort_by(|a, b| b.value.total_cmp(&a.value).then(a.id.0.cmp(&b.id.0)));
                Ok(scores
                    .into_iter()
                    .filter(|s| accepted.contains(&s.id))
                    .filter_map(|s| {
                        request
                            .candidates
                            .iter()
                            .find(|c| c.id == s.id)
                            .map(|c| c.text.as_str())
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
    /// A reliable personal result closed the round before general dispatch.
    pub general_skipped: bool,
    pub recent_agreement: bool,
    pub adjustment: Option<Adjustment>,
}
impl Report {
    /// Visible words in final selection order.
    pub fn visible(&self) -> impl Iterator<Item = &Ranked> {
        self.ranking.iter().filter(|item| item.rank.is_some())
    }
    fn decisive(&self) -> bool {
        // The display cap must not turn two close alternatives into a clear winner.
        let mut eligible = self
            .ranking
            .iter()
            .filter(|w| matches!(w.filtered, None | Some(Filter::Count)));
        eligible.next().is_some_and(|best| {
            best.score >= 0.75
                && eligible
                    .next()
                    .is_none_or(|other| best.score - other.score >= 0.1)
        })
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
    defer_general_until: Option<Instant>,
    general_started: bool,
    received: BTreeMap<Lane, (Answer, u64)>,
    revoked: Option<Arc<AtomicBool>>,
}

impl Round {
    /// Start the configured clock before dispatching any work.
    pub fn new(config: &Config) -> Self {
        let started = Instant::now();
        let budget = Duration::from_millis(config.prediction.wait_ms.into());
        // Reserve most of the original deadline for the general model if a
        // personal worker stalls on a cold profile or a contended store.
        let defer_general_until = (config.personal.predict && Lane::General.enabled(config))
            .then(|| started + (budget / 3).min(Duration::from_millis(60)));
        Self {
            started,
            deadline: started + budget,
            defer_general_until,
            general_started: false,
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

    /// Outstanding lanes that can be dispatched now. Adapters refresh this
    /// slice on each tick, including when no worker has replied yet.
    pub fn pending(&self) -> &[Lane] {
        if self
            .defer_general_until
            .is_some_and(|until| Instant::now() < until)
        {
            return self
                .pending
                .strip_suffix(&[Lane::General])
                .unwrap_or(&self.pending);
        }
        &self.pending
    }

    /// Record an actual dispatch, not just a poll that crossed the grace period.
    pub fn mark_general_started(&mut self) {
        self.general_started = true;
    }

    /// Use the exact visible order and filters to decide whether to dispatch
    /// the general model. Never publish the provisional list on a weak result.
    pub fn advance(
        &mut self,
        answers: Vec<Answer>,
        stop: Option<Unavailable>,
        request: &ScoreRequest,
        config: &Config,
        right: Option<&str>,
        lexicon: Option<&Lexicon>,
    ) -> Option<Report> {
        if self.collect(answers, stop) {
            return Some(self.finish(request, config, right, lexicon));
        }
        if self.pending != [Lane::General] {
            return None;
        }
        self.defer_general_until.take()?;
        let mut report = self.finish(request, config, right, None);
        if !report.decisive() {
            return None;
        }
        if self.general_started {
            report.lanes.push(Branch {
                lane: Lane::General,
                elapsed_us: report.wait_us,
                error: Some(Unavailable::Cancelled),
            });
        } else {
            report.general_skipped = true;
        }
        self.pending.clear();
        Some(report)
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

    /// Rank current replies without consuming them. A weak personal result
    /// may still be revoked while waiting for the general model.
    pub fn finish(
        &self,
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
        let mut merged = BTreeMap::<&str, Vec<Contribution>>::new();
        let revoked = self
            .revoked
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire));
        for (&lane, (answer, elapsed_us)) in &self.received {
            let evidence = answer.evidence;
            let words = if revoked && matches!(lane, Lane::Ngram | Lane::Neural) {
                Err(Unavailable::Cancelled)
            } else if lane != Lane::General && right.is_none() {
                Err(Unavailable::Capability)
            } else {
                answer.words(request, config)
            };
            lanes.push(Branch {
                lane,
                elapsed_us: *elapsed_us,
                error: words.as_ref().err().copied(),
            });
            let words = words.unwrap_or_default();
            let count = words.len();
            for (i, text) in words.into_iter().enumerate() {
                merged.entry(text).or_default().push(Contribution {
                    lane,
                    position: i + 1,
                    score: evidence.score(lane, count, i + 1),
                });
            }
        }
        let ngram = self.received.get(&Lane::Ngram).map(|(a, _)| a.evidence);
        let recent_agreement = ngram
            .zip(right)
            .is_some_and(|(evidence, right)| evidence.confirm_change(right, &mut merged));
        let adjustment = ngram
            .filter(|_| !recent_agreement)
            .and_then(|e| e.suffix)
            .and_then(|support| {
                self.received
                    .get(&Lane::Neural)?
                    .0
                    .evidence
                    .reliability
                    .adjust(&request.prefix, right?, support, &mut merged)
            });
        let mut ranking: Vec<_> = merged
            .into_iter()
            .map(|(text, contributions)| {
                let score = score::combine(&contributions);
                Ranked {
                    text: text.to_owned(),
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
            general_skipped: false,
            recent_agreement,
            adjustment,
        }
    }
}
