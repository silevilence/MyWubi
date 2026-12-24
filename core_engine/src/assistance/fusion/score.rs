//! Ranking support is bounded and word-free. Older workers may omit it.
use super::{fits_right, neural_admitted, Contribution, Lane};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Counts at the longest matching suffix of the first personal candidate.
/// These are weighted events, not a count of overlapping suffixes.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SuffixSupport {
    pub length: u8,
    pub weight: u32,
    pub total: u64,
    pub runner_up: u32,
}

impl SuffixSupport {
    /// Minimum lifetime support of a recent alternative, in weighted events.
    pub const MIN_RECENT_WEIGHT: u32 = 6;

    fn context(self, left: &str) -> usize {
        if self.length <= 1 {
            0
        } else if left.chars().take(9).count() == usize::from(self.length) {
            2
        } else {
            1
        }
    }

    fn adjust(self, prior: f32, position: usize) -> f32 {
        if self.length <= 1 {
            return prior * 0.5;
        }
        if self.weight < 4 {
            return prior * 0.75;
        }
        if position != 1 || self.total == 0 {
            return prior;
        }
        // A two-to-one lead has a margin of one third for two choices.
        // Interpolate towards the single-continuation prior, never above it.
        let margin = self.weight.saturating_sub(self.runner_up) as f32 / self.total as f32;
        prior + (UNIQUE - prior) * (3. * margin).min(1.)
    }
}

/// Validation wins when exactly one of two different personal first choices
/// was correct. Keep separate counts for one character, suffix and full match.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reliability {
    wins: [[u16; 2]; 3],
}

/// Fraction in [0, 1] removed from this lane's support on a disagreement.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Adjustment {
    pub lane: Lane,
    pub discount: f32,
}

impl Reliability {
    /// Record one independent validation win per distinct context where
    /// exactly one personal first choice matched the confirmed next word.
    pub fn observe(&mut self, left: &str, support: SuffixSupport, winner: Lane) {
        let column = match winner {
            Lane::Ngram => 0,
            Lane::Neural => 1,
            _ => return,
        };
        let n = &mut self.wins[support.context(left)][column];
        *n = n.saturating_add(1);
    }

    pub(super) fn adjust(
        self,
        left: &str,
        right: &str,
        support: SuffixSupport,
        merged: &mut BTreeMap<&str, Vec<Contribution>>,
    ) -> Option<Adjustment> {
        let [freq, net] = self.wins[support.context(left)];
        let n = u32::from(freq) + u32::from(net);
        if n < 4 || freq == net {
            return None;
        }
        let first = |lane| {
            merged.iter().find_map(|(&text, votes)| {
                votes
                    .iter()
                    .any(|v| v.lane == lane && v.position == 1 && v.score > 0.)
                    .then_some(text)
                    .filter(|w| fits_right(w, right))
            })
        };
        if first(Lane::Ngram)? == first(Lane::Neural)? {
            return None;
        }
        // Eight neutral observations shrink small samples towards equal trust.
        // Never let the preference alone silence either source.
        let discount = f32::from(freq.abs_diff(net)) / (n as f32 + 8.) / 3.;
        let lane = if freq > net {
            Lane::Neural
        } else {
            Lane::Ngram
        };
        for vote in merged.values_mut().flatten().filter(|v| v.lane == lane) {
            vote.score *= 1. - discount;
        }
        Some(Adjustment { lane, discount })
    }
}

/// Optional personal worker metadata. No context or training text crosses
/// the boundary with these values.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Evidence {
    pub suffix: Option<SuffixSupport>,
    /// One-based rank of a recently confirmed alternative at this suffix.
    pub recent_position: Option<usize>,
    pub neural_peak: Option<f32>,
    pub neural_next: Option<f32>,
    pub reliability: Reliability,
}

// Smoothed validation hit rates for each source and position. Beyond the
// last measured position, decay with rank rather than inventing a new prior.
const UNIQUE: f32 = 56. / 62.;
const CONTESTED: f32 = 11. / 17.;
impl Evidence {
    /// Neutralize a historical lead only if the admitted classifier agrees
    /// with a repeat manual choice at that very suffix. Both words still
    /// compete through the usual combination and display filters.
    pub(super) fn confirm_change(
        self,
        right: &str,
        merged: &mut BTreeMap<&str, Vec<Contribution>>,
    ) -> bool {
        let Some(position) = self.recent_position.filter(|&p| (2..=16).contains(&p)) else {
            return false;
        };
        if !self
            .suffix
            .is_some_and(|s| s.length >= 2 && s.runner_up >= SuffixSupport::MIN_RECENT_WEIGHT)
        {
            return false;
        }
        let agrees = merged.iter().any(|(word, votes)| {
            votes
                .iter()
                .any(|v| v.lane == Lane::Ngram && v.position == position)
                && votes
                    .iter()
                    .any(|v| v.lane == Lane::Neural && v.position == 1 && v.score > 0.)
                && fits_right(word, right)
        });
        if agrees {
            for vote in merged.values_mut().flatten() {
                if vote.lane == Lane::Ngram && (vote.position == 1 || vote.position == position) {
                    vote.score = CONTESTED;
                }
            }
        }
        agrees
    }

    pub(super) fn score(self, lane: Lane, count: usize, position: usize) -> f32 {
        match lane {
            Lane::Ngram => {
                let prior = match (count, position) {
                    (1, _) => UNIQUE,
                    (_, 1) => CONTESTED,
                    _ => (6. / 17.) * 2. / position as f32,
                };
                self.suffix.map_or(prior, |s| s.adjust(prior, position))
            }
            Lane::Neural => {
                let Some(peak) = self
                    .neural_peak
                    .filter(|_| neural_admitted(self.neural_peak))
                else {
                    return 0.;
                };
                // Without a second score, conservatively assign the entire
                // remaining probability to the strongest competitor.
                let next = self
                    .neural_next
                    .filter(|p| (0.0..=peak).contains(p))
                    .unwrap_or(1. - peak);
                if position == 1 {
                    (66. / 78.) * (peak - next).sqrt()
                } else {
                    (6. / 18.) * 2. / position as f32 * ((1. - peak) / 0.35).min(1.)
                }
            }
            Lane::General => (2. / 65.) / position as f32,
            Lane::Dictionary => 0.,
        }
    }
}

pub(super) fn combine(contributions: &[Contribution]) -> f32 {
    let mut ngram = 0.0_f32;
    let mut neural = 0.0_f32;
    let mut general = 0.0;
    for entry in contributions {
        match entry.lane {
            Lane::Ngram => ngram = entry.score,
            Lane::Neural => neural = entry.score,
            Lane::General => general = entry.score,
            Lane::Dictionary => return entry.score,
        }
    }
    // Both personal models learn from the same events. Discount their
    // overlapping evidence without suppressing agreement entirely.
    let best = ngram.max(neural);
    let personal = best + (1. - best) * ngram.min(neural) * 0.5;
    personal + (1. - personal) * general
}
