//! Learn weights from validation labels only. Never log sample text or test labels.
use super::{
    general_words, learning, Algorithm, IndexedModel, Lexicon, Network, Result, ScoreRequest,
    ScoringCandidate, Unavailable, Worker,
};
use personal_input::samples::Sample;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Positions(BTreeMap<String, Vec<[usize; 2]>>);
impl Positions {
    fn observe(&mut self, group: &str, words: &[String], target: &str) {
        let rows = self.0.entry(group.to_owned()).or_default();
        for (i, word) in words.iter().take(3).enumerate() {
            if rows.len() == i {
                rows.push([0, 0]);
            }
            rows[i][0] += usize::from(word == target);
            rows[i][1] += 1;
        }
    }
}

pub fn measure(
    train: &[Sample],
    validation: &[Sample],
    lexicon: &Lexicon,
    worker: Option<&Worker>,
    mut request: ScoreRequest,
    budget: u16,
) -> Result<Value> {
    let mut indexes = Vec::new();
    for algorithm in [
        Algorithm::ExactSuffix,
        Algorithm::Backoff,
        Algorithm::Interpolated,
        Algorithm::Recent,
    ] {
        if let Some(model) = learning::replay_model(train, algorithm)? {
            indexes.push((format!("{algorithm:?}"), IndexedModel::new(model)));
        }
    }
    let network = Network::validated(train);
    let mut counts = Positions::default();
    let mut timeouts = 0;
    for sample in validation {
        let dictionary = lexicon.recall(&sample.left, 16);
        let mut observe =
            |name: &str, words: &[String]| counts.observe(name, words, &sample.target);
        let neural = network
            .as_ref()
            .map(|net| net.ranked(&sample.left, &sample.right, 0))
            .unwrap_or_default();
        let peak = neural.first().map_or(0., |(_, p)| *p);
        let words: Vec<_> = neural.into_iter().map(|(text, _)| text).collect();
        observe(
            if peak >= 0.5 {
                "NeuralStrong"
            } else {
                "NeuralWeak"
            },
            &words,
        );
        for threshold in [50, 65, 80, 90, 95] {
            if peak * 100. >= threshold as f32 {
                observe(&format!("NeuralAtLeast{threshold}"), &words);
            }
        }
        for (name, index) in &indexes {
            let proposed = index.predict(&sample.left, &sample.right, 0);
            observe(name, &proposed);
            if proposed.is_empty() && peak >= 0.5 {
                observe(&format!("NeuralWithout{name}"), &words);
            }
            if proposed.len() > 1 {
                observe(&format!("{name}Multiple"), &proposed);
            }
        }
        if let Some(worker) = worker {
            request.key.request += 1;
            request.key.context += 1;
            request.prefix.clone_from(&sample.left);
            request.candidates = dictionary
                .into_iter()
                .map(|c| ScoringCandidate {
                    id: c.id,
                    text: c.text,
                })
                .collect();
            let deadline = Instant::now() + Duration::from_millis(budget.into());
            worker.submit(request.clone())?;
            match general_words(worker, &request, deadline) {
                Ok(words) => observe("General", &words),
                Err(Unavailable::Timeout) => timeouts += 1,
                Err(Unavailable::LowConfidence | Unavailable::Empty) => (),
                Err(err) => return Err(err.into()),
            }
        }
    }
    Ok(json!({"validation_hits_and_displays_by_rank":counts.0,"timeouts":timeouts}))
}
