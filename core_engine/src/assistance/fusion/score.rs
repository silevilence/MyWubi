//! Ranking support is bounded and word-free. Older workers may omit it.
use super::{neural_admitted, Contribution, Lane};
use serde::{Deserialize, Serialize};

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

/// Optional personal worker metadata. No context or training text crosses
/// the boundary with these values.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Evidence {
    pub suffix: Option<SuffixSupport>,
    pub neural_peak: Option<f32>,
    pub neural_next: Option<f32>,
}

// Smoothed validation hit rates for each source and position. Beyond the
// last measured position, decay with rank rather than inventing a new prior.
const UNIQUE: f32 = 56. / 62.;
impl Evidence {
    pub(super) fn score(self, lane: Lane, count: usize, position: usize) -> f32 {
        match lane {
            Lane::Ngram => {
                let prior = match (count, position) {
                    (1, _) => UNIQUE,
                    (_, 1) => 11. / 17.,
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
