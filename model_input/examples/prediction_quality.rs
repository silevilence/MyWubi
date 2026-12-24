//! Local paired replay for post-commit predictions. Emits aggregates only.
#[path = "quality/corpus.rs"]
mod corpus;
#[path = "quality/metrics.rs"]
mod metrics;
#[path = "quality/parallel.rs"]
mod parallel;
use core_engine::{
    assistance::{
        prediction::{rank_personal, Lexicon},
        PredictionResponse, ScoreRequest, ScoringCandidate, Task, Unavailable,
    },
    config::{ModelLoading, ModelSelection, PredictionConfig},
    Dictionary,
};
use corpus::Corpus;
use metrics::Groups;
use model_input::worker::{Phase, Worker};
use personal_input::learning::{self, Algorithm, IndexedModel};
use personal_input::network::Network;
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn preload(path: &Path, wait_ms: u16) -> Result<Worker> {
    let path = path.canonicalize()?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("invalid model directory")?;
    let (id, version) = name.split_once("--").ok_or("expected ID--VERSION")?;
    let worker = Worker::new(
        path.parent().ok_or("missing store")?.into(),
        PredictionConfig {
            enabled: true,
            wait_ms,
            loading: ModelLoading::PreloadKeep,
            model: Some(ModelSelection {
                id: id.into(),
                version: version.into(),
            }),
            ..Default::default()
        },
    )?;
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        match worker.phase() {
            Phase::Ready => return Ok(worker),
            Phase::Failed(error) => return Err(error.into()),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    Err("model warmup timed out".into())
}

fn general_words(
    worker: &Worker,
    request: &ScoreRequest,
    deadline: Instant,
) -> std::result::Result<Vec<String>, Unavailable> {
    while Instant::now() < deadline {
        if let Some(result) = worker.take(request.key) {
            return match result? {
                PredictionResponse::Proposed(reply) => Ok(reply.words),
                PredictionResponse::Scored(mut reply) => {
                    reply.validate(request, request.key)?;
                    reply.scores.sort_by(|a, b| b.value.total_cmp(&a.value));
                    let ids = reply.prediction_accepted.ok_or(Unavailable::Uncalibrated)?;
                    Ok(reply
                        .scores
                        .iter()
                        .filter(|s| ids.contains(&s.id))
                        .filter_map(|s| {
                            request
                                .candidates
                                .iter()
                                .find(|c| c.id == s.id)
                                .map(|c| c.text.clone())
                        })
                        .collect())
                }
            };
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    worker.invalidate();
    Err(Unavailable::Timeout)
}

fn replay(
    data: &Corpus,
    lexicon: &Lexicon,
    worker: Option<&Worker>,
    method: &str,
    budget_ms: u16,
) -> Result<Value> {
    use core_engine::assistance::fusion::Lane;
    let plan = parallel::plan(method, budget_ms, worker.is_some());
    let selection = match plan.as_ref() {
        Some(c) if Lane::Ngram.enabled(c) => "ngram",
        Some(_) => "dictionary",
        None => method,
    };
    let algorithm = match selection {
        "dictionary" | "neural" => None,
        "exact" => Some(Algorithm::ExactSuffix),
        "backoff" => Some(Algorithm::Backoff),
        "interpolated" | "incremental" => Some(Algorithm::Interpolated),
        "recent" => Some(Algorithm::Recent),
        "baseline" | "ngram" | "calibrate" => {
            let mut train: Vec<_> = data
                .train
                .iter()
                .rev()
                .filter(|s| core_engine::assistance::prediction::valid_proposal(&s.left, &s.target))
                .take(learning::MAX_SAMPLES)
                .cloned()
                .collect();
            train.reverse();
            Some(if train.len() >= learning::MIN_SAMPLES {
                let comparison = learning::compare(
                    &train,
                    &AtomicBool::new(false),
                    Instant::now() + Duration::from_secs(learning::BATCH_SECONDS),
                )?;
                if method == "baseline" {
                    learning::select_algorithm(&comparison.exact, &comparison.backoff)
                } else {
                    comparison.selected
                }
            } else {
                Algorithm::ExactSuffix
            })
        }
        _ => return Err("unknown method".into()),
    };
    let mut request: ScoreRequest =
        serde_json::from_str(include_str!("../evaluation/request.json"))?;
    request.task = Task::Predict;
    request.code.clear();
    let mut report = json!({
        "method":method, "algorithm":algorithm, "budget_ms":budget_ms, "model":worker.is_some(),
        "split":[data.train.len(),data.validation.len(),data.test.len()]
    });
    let mut validation = Groups::new(&data.train);
    if method == "calibrate" {
        let index = algorithm
            .map(|a| learning::replay_model(&data.train, a))
            .transpose()?
            .flatten()
            .map(IndexedModel::new);
        let network = Network::validated(&data.train);
        let mut counts = std::collections::BTreeMap::<&str, [usize; 2]>::new();
        let mut timeouts = 0;
        for sample in &data.validation {
            let mut observe = |lane: &'static str, word: &str| {
                let pair = counts.entry(lane).or_default();
                pair[0] += usize::from(word == sample.target);
                pair[1] += 1;
            };
            if let Some(index) = &index {
                if let Some(first) = index.predict(&sample.left, &sample.right, 0).first() {
                    observe("Ngram", first);
                }
            }
            if let Some(net) = &network {
                if let Some((text, p)) = net.ranked(&sample.left, &sample.right, 0).first() {
                    observe(
                        if *p >= 0.5 {
                            "NeuralStrong"
                        } else {
                            "NeuralWeak"
                        },
                        text,
                    );
                }
            }
            if let Some(worker) = worker {
                request.key.request += 1;
                request.key.context += 1;
                request.prefix.clone_from(&sample.left);
                request.candidates = lexicon
                    .recall(&sample.left, 16)
                    .into_iter()
                    .map(|c| ScoringCandidate {
                        id: c.id,
                        text: c.text,
                    })
                    .collect();
                let deadline = Instant::now() + Duration::from_millis(budget_ms.into());
                worker.submit(request.clone())?;
                match general_words(worker, &request, deadline) {
                    Ok(words) => {
                        if let Some(first) = words.first() {
                            observe("General", first);
                        }
                    }
                    Err(Unavailable::Timeout) => timeouts += 1,
                    Err(Unavailable::LowConfidence | Unavailable::Empty) => (),
                    Err(err) => return Err(err.into()),
                }
            }
        }
        report["validation_hits_and_displays"] = json!(counts);
        report["timeouts"] = json!(timeouts);
        return Ok(report);
    }
    let mut test = Groups::new(&data.train);
    let mut neural_test = Groups::new(&data.train);
    for sparse in [false, true] {
        let train = if sparse {
            &data.train[data.train.len().saturating_sub(10)..]
        } else {
            &data.train
        };
        let previous = if method == "incremental" {
            learning::replay_model(&train[..train.len() * 4 / 5], Algorithm::Interpolated)?
        } else {
            None
        };
        let fit_start = Instant::now();
        let fitted = match (&previous, algorithm) {
            (Some(old), _) => learning::replay_update(old, train)?,
            (None, Some(a)) => learning::replay_model(train, a)?,
            _ => None,
        }
        .map(IndexedModel::new)
        .map(Arc::new);
        if !sparse {
            report["fit_us"] = json!(fit_start.elapsed().as_micros());
        }
        let fit_start = Instant::now();
        let network = (method == "neural"
            || plan.as_ref().is_some_and(|c| Lane::Neural.enabled(c)))
        .then(|| Network::validated(train))
        .flatten()
        .map(Arc::new);
        if let Some(net) = network.as_deref() {
            report["network"] = json!({"fit_us":fit_start.elapsed().as_micros(), "parameter_bytes":net.parameter_bytes(), "file_bytes":serde_json::to_vec(net)?.len()});
        }
        let runner = plan
            .as_ref()
            .map(|c| parallel::Replay::new(c, worker, lexicon, fitted.clone(), network.clone()));
        for (samples, groups, is_test) in [
            (&data.validation, &mut validation, false),
            (&data.test, &mut test, true),
        ] {
            for sample in samples {
                let start = Instant::now();
                let deadline = start + Duration::from_millis(budget_ms.into());
                request.key.request += 1;
                request.key.context += 1;
                let first = sample
                    .left
                    .char_indices()
                    .rev()
                    .nth(255)
                    .map_or(0, |(i, _)| i);
                request.prefix.clear();
                request.prefix.push_str(&sample.left[first..]);
                request.candidates = lexicon
                    .recall(&request.prefix, 16)
                    .into_iter()
                    .map(|c| ScoringCandidate {
                        id: c.id,
                        text: c.text,
                    })
                    .collect();
                if let Some(queues) = &runner {
                    let (words, timeout) = queues.run(&request, &sample.right)?;
                    groups.record(sample, &words, start.elapsed(), timeout, sparse);
                    continue;
                }
                if let Some(worker) = worker {
                    worker.submit(request.clone())?;
                }
                let mut words = fitted
                    .as_ref()
                    .map(|m| m.predict(&request.prefix, &sample.right, 0))
                    .unwrap_or_default();
                if let Some(net) = network.as_ref() {
                    let began = Instant::now();
                    words = net.predict(&request.prefix, &sample.right, 0);
                    if is_test {
                        neural_test.record(
                            sample,
                            &words,
                            began.elapsed(),
                            Instant::now() >= deadline,
                            sparse,
                        );
                    }
                }
                let mut timeout = false;
                if !words.is_empty() {
                    if network.is_none() {
                        rank_personal(&mut words, &request.candidates);
                    }
                    if let Some(worker) = worker {
                        worker.invalidate();
                    }
                } else if let Some(worker) = worker {
                    match general_words(worker, &request, deadline) {
                        Ok(found) => words = found,
                        Err(Unavailable::Timeout) => timeout = true,
                        Err(Unavailable::Empty | Unavailable::LowConfidence) => (),
                        Err(error) => return Err(error.into()),
                    }
                }
                if Instant::now() >= deadline {
                    words.clear();
                    timeout = true;
                }
                if words.is_empty() {
                    words = request
                        .candidates
                        .iter()
                        .take(3)
                        .map(|c| c.text.clone())
                        .collect();
                }
                groups.record(sample, &words, start.elapsed(), timeout, sparse);
            }
        }
    }
    report["validation"] = validation.report();
    report["test"] = test.report();
    if method == "neural" && report.get("network").is_some() {
        report["network"]["test_without_fallback"] = neural_test.report();
    }
    report["peak_bytes"] = json!(metrics::peak_bytes());
    Ok(report)
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [method, table, model, package, budget] = args.as_slice() else {
        return Err("prediction_quality METHOD TABLE MODEL_DIR|- PACKAGE|- WAIT_MS".into());
    };
    let budget = budget.parse()?;
    if !(1..=1000).contains(&budget) {
        return Err("expected 1..1000 ms".into());
    }
    let data = if package == "-" {
        Corpus::authored()?
    } else {
        Corpus::package(Path::new(package))?
    };
    let dictionary = Dictionary::load(table)?;
    let lexicon = dictionary.prediction_lexicon();
    let start = Instant::now();
    let worker = (model != "-"
        && method != "dictionary"
        && parallel::plan(method, budget, true).is_none_or(|c| c.prediction.model.is_some()))
    .then(|| preload(Path::new(model), budget))
    .transpose()?;
    let preload_ms = start.elapsed().as_millis();
    let mut report = replay(&data, lexicon, worker.as_ref(), method, budget)?;
    report["preload_ms"] = json!(preload_ms);
    report["authored"] = json!(package == "-");
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_display_does_not_count_as_a_wrong_suggestion_or_zero_latency() {
        let mut counts = metrics::Counts::default();
        counts.add("报告", &[], Duration::from_micros(500), true);
        counts.add("报告", &["汇报".into()], Duration::from_micros(30), false);
        counts.add(
            "报告",
            &["草稿".into(), "报告".into()],
            Duration::from_micros(10),
            false,
        );
        counts.add("报告", &["报告".into()], Duration::from_micros(20), false);
        assert_eq!(
            counts.report(),
            json!({
                "samples":4,"top1":0.25,"top3":0.5,"coverage":0.75,"false_positive":0.25,
                "timeout":0.25,"first_p50_us":20.0,"first_p95_us":30.0
            })
        );
    }

    #[test]
    fn same_samples_can_run_with_each_omitted_lane() {
        let data = Corpus::authored().unwrap();
        let lexicon = Lexicon::new(&[]);
        for method in [
            "fusion",
            "no-general",
            "no-ngram",
            "no-neural",
            "only-neural",
            "only-ngram",
            "general",
        ] {
            let report = replay(&data, &lexicon, None, method, 200).unwrap();
            assert_eq!(report["test"]["all"]["samples"], 100);
            assert_eq!(report["test"]["sparse"]["samples"], 100);
            assert_eq!(report["test"]["all"]["timeout"], 0.0);
            if matches!(method, "fusion" | "no-general") {
                assert!(report["test"]["repeated"]["top3"].as_f64().unwrap() >= 0.9);
            }
        }
    }

    #[test]
    fn same_future_inputs_are_measured_with_full_and_sparse_history() {
        let data = Corpus::authored().unwrap();
        let report = replay(&data, &Lexicon::new(&[]), None, "baseline", 200).unwrap();
        assert_eq!(report["split"], json!([300, 100, 100]));
        let test = &report["test"];
        assert_eq!(test["all"]["samples"], 100);
        assert_eq!(test["sparse"]["samples"], 100);
        assert!(test["repeated"]["top1"].as_f64().unwrap() > 0.8);
        assert!(test["new_context"]["samples"].as_u64().unwrap() > 0);
        assert!(test["all"]["first_p95_us"].is_number());
        assert!(!report.to_string().contains("图书馆"));
    }
}
