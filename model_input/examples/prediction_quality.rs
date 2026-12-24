//! Local replay. Paired fixtures also emit the rank of each target, never its text.
#[path = "quality/calibration.rs"]
mod calibration;
#[path = "quality/corpus.rs"]
mod corpus;
#[path = "quality/holdout.rs"]
mod holdout;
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

enum Workload {
    Standard(usize),
    Paired { sparse: bool },
}

fn replay(
    data: &Corpus,
    lexicon: &Lexicon,
    worker: Option<&Worker>,
    method: &str,
    budget_ms: u16,
    workload: Workload,
) -> Result<Value> {
    use core_engine::assistance::fusion::Lane;
    let paired = matches!(workload, Workload::Paired { .. });
    let (test_passes, cohorts): (usize, &[bool]) = match workload {
        Workload::Standard(passes) => (passes, &[false, true]),
        Workload::Paired { sparse: false } => (1, &[false]),
        Workload::Paired { sparse: true } => (1, &[true]),
    };
    if !(1..=1000).contains(&test_passes)
        || (test_passes != 1
            && !matches!(
                method,
                "dictionary" | "only-ngram" | "only-neural" | "no-general"
            ))
    {
        return Err(
            "extra passes are for dictionary and personal resource measurements only".into(),
        );
    }
    let plan = parallel::plan(method, budget_ms, worker.is_some());
    if paired && plan.is_none() {
        return Err("paired evaluation requires a fusion or ablation method".into());
    }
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
            let train = learning::training_window(&data.train);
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
        "split":[data.train.len(),data.validation.len(),data.test.len()], "test_passes": test_passes
    });
    let mut validation = Groups::new(&data.train);
    if method == "calibrate" {
        let counts = calibration::measure(
            &data.train,
            &data.validation,
            lexicon,
            worker,
            request,
            budget_ms,
        )?;
        report["calibration"] = counts;
        return Ok(report);
    }
    let mut test = Groups::new(&data.train);
    let mut neural_test = Groups::new(&data.train);
    for &sparse in cohorts {
        let train = if sparse && !paired {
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
        .then(|| Network::validated_for(train, algorithm.unwrap_or(Algorithm::Backoff)))
        .flatten()
        .map(Arc::new);
        if let Some(net) = network.as_deref() {
            report["network"] = json!({"fit_us":fit_start.elapsed().as_micros(), "parameter_bytes":net.parameter_bytes(), "file_bytes":serde_json::to_vec(net)?.len()});
        }
        let runner = plan
            .as_ref()
            .map(|c| parallel::Replay::new(c, worker, lexicon, fitted.clone(), network.clone()));
        let mut ranks = String::with_capacity(if paired { data.test.len() } else { 0 });
        let mut submissions = 0;
        let cpu_start = paired.then(metrics::cpu_us).flatten();
        let began = Instant::now();
        for (samples, groups, is_test) in [
            (&data.validation, &mut validation, false),
            (&data.test, &mut test, true),
        ] {
            // Extend the measured interval for cheap in-memory routes. Reuse
            // the same fitted model, index and workers without copying the corpus.
            let passes = if is_test && !sparse { test_passes } else { 1 };
            for sample in samples.iter().cycle().take(samples.len() * passes) {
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
                    let trial = queues.run(&request, &sample.right)?;
                    groups.record(sample, &trial.words, start.elapsed(), trial.timeout, sparse);
                    if paired {
                        submissions += usize::from(trial.submitted);
                        ranks.push(match trial.words.iter().position(|s| *s == sample.target) {
                            Some(0) => '1',
                            Some(1) => '2',
                            Some(2) => '3',
                            _ if trial.words.is_empty() => '-',
                            _ => '0',
                        });
                    }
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
        if paired {
            let elapsed_us = began.elapsed().as_micros();
            let cpu_us = cpu_start.and_then(|base| metrics::cpu_us()?.checked_sub(base));
            report["paired"] = json!({
                "sparse":sparse, "ranks":ranks, "general_submissions":submissions,
                "elapsed_us":elapsed_us, "cpu_us":cpu_us,
            });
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
    let [method, table, model, package, budget, optional @ ..] = args.as_slice() else {
        return Err(
            "prediction_quality METHOD TABLE MODEL_DIR|- PACKAGE|-|--transfer|--holdout|--paired|--sparse WAIT_MS [TEST_PASSES|FIXTURE.tsv]"
                .into(),
        );
    };
    let budget = budget.parse()?;
    let paired = matches!(package.as_str(), "--paired" | "--sparse");
    let workload = match optional {
        [_] if paired => Workload::Paired {
            sparse: package == "--sparse",
        },
        _ if paired => return Err("paired replay requires one TSV fixture".into()),
        [] if !paired => Workload::Standard(1),
        [passes] if package == "-" => Workload::Standard(passes.parse()?),
        _ => return Err("repeat only the original synthetic fixture".into()),
    };
    if !(1..=1000).contains(&budget) {
        return Err("expected 1..1000 ms".into());
    }
    let data = match package.as_str() {
        "--paired" | "--sparse" => Corpus::paired(
            &std::fs::read_to_string(&optional[0])?,
            package == "--sparse",
        )?,
        "-" => Corpus::authored()?,
        "--transfer" | "--holdout" if method == "calibrate" => {
            return Err("holdout cannot be used for calibration".into())
        }
        "--transfer" => Corpus::transfer()?,
        "--holdout" => Corpus::holdout()?,
        _ => Corpus::package(Path::new(package))?,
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
    let mut report = replay(&data, lexicon, worker.as_ref(), method, budget, workload)?;
    report["preload_ms"] = json!(preload_ms);
    report["authored"] = json!(matches!(package.as_str(), "-" | "--holdout"));
    report["holdout"] = json!(package == "--holdout" || paired);
    if package == "--transfer" {
        report["external_holdout"] = json!("generation-holdout.json");
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "run model_input/tools/prepare_adaptive_replay.py first"]
    fn adaptive_replay_uses_disjoint_futures_and_separate_confirmation_history() -> Result<()> {
        use std::collections::BTreeSet;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/adaptive-replay");
        let mut previous = BTreeSet::new();
        for original in [Corpus::authored()?, Corpus::holdout()?, Corpus::transfer()?] {
            previous.extend(
                original
                    .train
                    .into_iter()
                    .chain(original.validation)
                    .chain(original.test)
                    .map(|s| s.left),
            );
        }
        let mut shared = None;
        for (name, expected) in [
            ("daily", [120, 40, 160]),
            ("transfer", [0, 0, 320]),
            ("fresh", [81, 47, 192]),
            ("replica-1", [94, 34, 192]),
            ("replica-2", [90, 38, 192]),
            ("replica-3", [102, 26, 192]),
            ("replica-4", [90, 38, 192]),
        ] {
            let rows = std::fs::read_to_string(root.join(format!("{name}.tsv")))?;
            let data = Corpus::paired(&rows, false)?;
            let few = Corpus::paired(&rows, true)?;
            assert_eq!((data.train.len(), data.test.len()), (1280, 320));
            assert_eq!(learning::training_window(&data.train).len(), 1280);
            assert_eq!(
                serde_json::to_vec(&data.test)?,
                serde_json::to_vec(&few.test)?
            );
            assert_eq!(
                serde_json::to_vec(&data.train[1270..])?,
                serde_json::to_vec(&few.train)?
            );
            if name == "transfer" {
                assert_eq!(shared.as_ref(), Some(&serde_json::to_vec(&data.train)?));
            } else {
                assert!(data.train.iter().all(|s| !previous.contains(&s.left)));
            }
            assert!(data.test.iter().all(|s| !previous.contains(&s.left)));
            if name == "daily" {
                shared = Some(serde_json::to_vec(&data.train)?);
            }
            let replica = name.starts_with("replica-");
            if name == "fresh" || replica {
                assert_eq!(learning::training_window(&data.test).len(), 320);
                for item in data.train.iter().chain(&data.test) {
                    assert!(core_engine::assistance::prediction::valid_proposal(
                        &item.left,
                        &item.target
                    ));
                }
            }
            let mut groups = Groups::new(&data.train);
            for sample in &data.test {
                groups.record(sample, &[], Duration::ZERO, false, false);
            }
            let report = groups.report();
            for (key, n) in ["repeated", "changed", "new_context"]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(report[key]["samples"], n);
            }
            // Replicas share templates with one another but never with older fixtures.
            if !replica {
                previous.extend(data.train.into_iter().chain(data.test).map(|s| s.left));
            }
        }
        Ok(())
    }

    #[test]
    fn paired_replay_measures_only_the_future_window_and_never_lists_words() {
        let fixture = "见面去\t学校\n".repeat(20) + &"见面去\t学校\n".repeat(5);
        let data = Corpus::paired(&fixture, false).unwrap();
        let report = replay(
            &data,
            &Lexicon::new(&[]),
            None,
            "no-general",
            200,
            Workload::Paired { sparse: false },
        )
        .unwrap();
        assert_eq!(report["split"], json!([20, 0, 5]));
        assert_eq!(report["test"]["all"]["samples"], 5);
        assert_eq!(report["test"]["sparse"]["samples"], 0);
        assert_eq!(report["paired"]["general_submissions"], 0);
        assert_eq!(report["paired"]["ranks"], "11111");
        assert!(report["paired"]["elapsed_us"].is_number());
        assert!(!report.to_string().contains("学校"));
        let sparse = Corpus::paired(&fixture, true).unwrap();
        assert_eq!(sparse.train.len(), 10);
        assert_eq!(sparse.test.len(), data.test.len());
        let report = replay(
            &sparse,
            &Lexicon::new(&[]),
            None,
            "only-ngram",
            200,
            Workload::Paired { sparse: true },
        )
        .unwrap();
        assert_eq!(report["test"]["all"]["samples"], 0);
        assert_eq!(report["test"]["sparse"]["samples"], 5);
    }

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
    fn frozen_timeline_is_separate_and_has_fifty_unique_unseen_contexts() {
        use std::collections::BTreeSet;
        let history = Corpus::authored().unwrap();
        let previous: BTreeSet<_> = history
            .train
            .iter()
            .chain(&history.validation)
            .chain(&history.test)
            .map(|s| &s.left)
            .collect();
        let data = Corpus::holdout().unwrap();
        assert_eq!(
            [data.train.len(), data.validation.len(), data.test.len()],
            [300, 100, 100]
        );
        assert!(data
            .train
            .iter()
            .chain(&data.validation)
            .chain(&data.test)
            .all(|s| !previous.contains(&s.left)));
        let known: BTreeSet<_> = data
            .train
            .iter()
            .chain(&data.validation)
            .map(|s| &s.left)
            .collect();
        let unseen: BTreeSet<_> = data
            .test
            .iter()
            .filter(|s| !known.contains(&s.left))
            .map(|s| &s.left)
            .collect();
        assert_eq!(unseen.len(), 50);
        let mut groups = Groups::new(&data.train);
        for sample in &data.test {
            groups.record(sample, &[], Duration::ZERO, false, false);
        }
        let report = groups.report();
        for (key, count) in [("repeated", 40), ("changed", 10), ("new_context", 50)] {
            assert_eq!(report[key]["samples"], count);
        }
    }

    #[test]
    fn repeated_resource_workload_reuses_the_same_fitted_history() {
        let data = Corpus::authored().unwrap();
        let lexicon = Lexicon::new(&[]);
        let one = replay(
            &data,
            &lexicon,
            None,
            "no-general",
            200,
            Workload::Standard(1),
        )
        .unwrap();
        let many = replay(
            &data,
            &lexicon,
            None,
            "no-general",
            200,
            Workload::Standard(3),
        )
        .unwrap();
        assert_eq!(many["split"], one["split"]);
        assert_eq!(many["test"]["all"]["samples"], 300);
        assert_eq!(many["test"]["sparse"]["samples"], 100);
        assert_eq!(many["validation"]["all"]["samples"], 100);
        assert_eq!(many["test"]["all"]["top1"], one["test"]["all"]["top1"]);
        assert!(replay(&data, &lexicon, None, "fusion", 200, Workload::Standard(2)).is_err());
    }

    #[test]
    fn external_transfer_never_calibrates_or_counts_stops_as_missing_words() {
        let data = Corpus::transfer().unwrap();
        assert!(data.validation.is_empty());
        let report = replay(
            &data,
            &Lexicon::new(&[]),
            None,
            "only-ngram",
            200,
            Workload::Standard(1),
        )
        .unwrap();
        assert_eq!(report["test"]["all"]["samples"], 24);
        assert_eq!(report["test"]["stops"]["samples"], 9);
        let personal = replay(
            &data,
            &Lexicon::new(&[]),
            None,
            "no-general",
            200,
            Workload::Standard(1),
        )
        .unwrap();
        assert_eq!(personal["test"]["stops"]["false_positive"], 0.0);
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
            let report = replay(&data, &lexicon, None, method, 200, Workload::Standard(1)).unwrap();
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
        let report = replay(
            &data,
            &Lexicon::new(&[]),
            None,
            "baseline",
            200,
            Workload::Standard(1),
        )
        .unwrap();
        assert_eq!(report["split"], json!([300, 100, 100]));
        // A tie on this training slice must not silently upgrade the historical reference.
        assert_eq!(report["algorithm"], "ExactSuffix");
        let current = replay(
            &data,
            &Lexicon::new(&[]),
            None,
            "only-ngram",
            200,
            Workload::Standard(1),
        )
        .unwrap();
        assert_eq!(current["algorithm"], "Backoff");
        assert_eq!(
            current["test"]["repeated"]["top1"],
            report["test"]["repeated"]["top1"]
        );
        assert!(
            current["test"]["new_context"]["top1"].as_f64().unwrap()
                > report["test"]["new_context"]["top1"].as_f64().unwrap()
        );
        let test = &report["test"];
        assert_eq!(test["all"]["samples"], 100);
        assert_eq!(test["sparse"]["samples"], 100);
        assert!(test["repeated"]["top1"].as_f64().unwrap() > 0.8);
        assert!(test["new_context"]["samples"].as_u64().unwrap() > 0);
        assert!(test["all"]["first_p95_us"].is_number());
        assert!(!report.to_string().contains("图书馆"));
    }
}
