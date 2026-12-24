use personal_input::{
    exchange::{self, ImportMode},
    store::Store,
    *,
};
use std::sync::atomic::AtomicBool;

// The keyboard and preview deliberately retain only one profile per process.
static PROFILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn event(n: u64) -> Event {
    let source = "0123456789abcdef0123456789abcdef".to_owned();
    Event {
        format: FORMAT,
        id: format!("{source}:{n}"),
        source,
        session: "editor-a".into(),
        sequence: n,
        time_ms: now_ms() + n,
        mode: "main".into(),
        evidence: Evidence::Observed,
        before: Context {
            left: Some("明天去".into()),
            right: Some("".into()),
            selected: Some("".into()),
            ..Default::default()
        },
        after: None,
        change: Change::Commit {
            text: "图书馆".into(),
            source: Source::Code,
            method: "space".into(),
            outcome: Outcome::Confirmed,
            request: None,
            candidate: None,
        },
        extensions: Default::default(),
    }
}
fn config() -> PersonalConfig {
    PersonalConfig {
        collect: true,
        ..Default::default()
    }
}
fn fill(store: &Store, count: u64) {
    store
        .append((1..=count).map(event).collect(), 0, &config())
        .unwrap();
}

#[test]
fn exchange_roundtrips_encrypted_and_plaintext_without_changing_identity() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let a = Store::new(a.path());
    let b = Store::new(b.path());
    fill(&a, 30);
    for password in [None, Some("离线交换密码")] {
        let bytes = exchange::export(&a, password).unwrap();
        let events = exchange::decode(&bytes, password).unwrap();
        let preview = exchange::preview(&b, &events, ImportMode::Merge).unwrap();
        exchange::import(&b, events, ImportMode::Merge, &preview.revision, 64).unwrap();
        assert_eq!(a.snapshot().unwrap().events, b.snapshot().unwrap().events);
    }
    let back = exchange::decode(&exchange::export(&b, None).unwrap(), None).unwrap();
    let preview = exchange::preview(&a, &back, ImportMode::Merge).unwrap();
    assert_eq!(
        (preview.added, preview.duplicates, preview.conflicts),
        (0, 30, 0)
    );
}
#[test]
fn offline_replay_uses_only_corrections_known_at_each_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("data"));
    let mut events: Vec<_> = (1..=101).map(event).collect();
    events[70].change = Change::Edit {
        operation: EditKind::Undo,
        related: Some(events[0].id.clone()),
    };
    store.append(events, 0, &config()).unwrap();
    let package = dir.path().join("history.bin");
    let table = dir.path().join("test.dict");
    std::fs::write(&package, exchange::export(&store, Some("fixture")).unwrap()).unwrap();
    std::fs::write(&table, "g\t图书馆\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_personal_check"))
        .arg("evaluate")
        .arg(package)
        .arg(table)
        .env("MYWUBI_EVAL_PASSWORD", "fixture")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let stages = report["stages"].as_array().unwrap();
    assert_eq!(stages[0]["trainable"], 40);
    assert_eq!(stages[1]["trainable"], 60);
    assert_eq!(stages[2]["trainable"], 79);
    assert_eq!(
        stages[2]["personal"]["by_past_context"]["repeated_target"]["top1"],
        20
    );
    assert!(report["observed_net_keys_saved"].is_null());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("图书馆"));
}
#[test]
fn export_preserves_edit_identity_after_referenced_record_is_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mut old = event(1);
    old.time_ms = 1;
    let mut correction = event(2);
    correction.change = Change::Edit {
        operation: EditKind::Delete,
        related: Some(old.id.clone()),
    };
    store
        .append(vec![old, correction.clone()], 0, &config())
        .unwrap();
    let events = exchange::decode(&exchange::export(&store, None).unwrap(), None).unwrap();
    assert_eq!(events, vec![correction]);
}
#[test]
fn corrupt_wrong_password_and_future_version_packages_do_not_mutate_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 2);
    let bytes = exchange::export(&store, Some("correct")).unwrap();
    assert!(exchange::decode(&bytes, Some("wrong")).is_err());
    assert!(exchange::decode(&bytes[..bytes.len() - 1], Some("correct")).is_err());
    let mut future = bytes.clone();
    future[7] = b'2';
    assert!(exchange::decode(&future, None).is_err());
    assert_eq!(store.stats().unwrap().records, 2);
}
#[test]
fn conflicts_and_stale_previews_preserve_new_input() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 2);
    let mut conflict = store
        .snapshot()
        .unwrap()
        .events
        .values()
        .next()
        .unwrap()
        .clone();
    conflict.mode = "different".into();
    let preview = exchange::preview(&store, &[conflict.clone()], ImportMode::Merge).unwrap();
    assert_eq!(preview.conflicts, 1);
    assert!(exchange::import(
        &store,
        vec![conflict],
        ImportMode::Merge,
        &preview.revision,
        64
    )
    .is_err());
    let incoming = vec![event(10)];
    let preview = exchange::preview(&store, &incoming, ImportMode::Replace).unwrap();
    store.append(vec![event(3)], 0, &config()).unwrap();
    assert!(
        exchange::import(&store, incoming, ImportMode::Replace, &preview.revision, 64).is_err()
    );
    assert_eq!(store.stats().unwrap().records, 3);
}
#[test]
fn concurrent_writers_and_truncated_tail_recover_with_a_gap() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    std::thread::scope(|scope| {
        for n in 1..=8 {
            let store = store.clone();
            scope.spawn(move || store.append(vec![event(n)], 0, &config()).unwrap());
        }
    });
    std::fs::OpenOptions::new()
        .append(true)
        .open(dir.path().join("journal-0.jsonl"))
        .unwrap()
        .write_all(b"{partial")
        .unwrap();
    assert_eq!(store.stats().unwrap().gaps, 1);
    store.append(vec![event(9)], 0, &config()).unwrap();
    let snapshot = Store::new(dir.path()).snapshot().unwrap();
    assert_eq!(snapshot.events.len(), 9);
    assert_eq!(snapshot.gaps, 1);
}
#[test]
fn retention_keeps_bounded_identity_tombstones() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let mut old = event(1);
    old.time_ms = 1;
    store.append(vec![old.clone()], 0, &config()).unwrap();
    assert_eq!(store.stats().unwrap().records, 0);
    let preview = exchange::preview(&store, &[old.clone()], ImportMode::Merge).unwrap();
    assert_eq!(preview.duplicates, 1);
    exchange::import(&store, vec![old], ImportMode::Merge, &preview.revision, 64).unwrap();
    assert_eq!(store.stats().unwrap().records, 0);
}
#[test]
fn samples_keep_original_context_and_exclude_failed_unselected_and_corrected_commits() {
    let one = event(1);
    let mut two = event(2);
    two.before.right = Some("出差".into());
    two.before.selected = Some("旧词".into());
    let mut failed = event(3);
    if let Change::Commit { outcome, .. } = &mut failed.change {
        *outcome = Outcome::CommandAccepted;
    }
    let mut correction = event(4);
    correction.change = Change::Edit {
        operation: EditKind::Delete,
        related: Some(one.id.clone()),
    };
    let mut unknown = event(5);
    unknown.before.left = None;
    let samples = samples::build(vec![two.clone(), failed, correction, one, unknown]);
    assert_eq!(samples.kept.len(), 1);
    assert_eq!(samples.kept[0].event, two.id);
    assert_eq!(samples.kept[0].left, "明天去");
    assert_eq!(samples.kept[0].right, "出差");
    assert_eq!(samples.kept[0].edit, "replace");
    assert_eq!(samples.excluded.len(), 3);
}
#[test]
fn incremental_learning_matches_rebuild_after_an_append_and_an_undo() {
    use learning::{Algorithm, IndexedModel};
    let mut events: Vec<_> = (1..=32).map(event).collect();
    for e in &mut events[24..] {
        e.before.left = Some("周末去".into());
        if let Change::Commit { text, .. } = &mut e.change {
            *text = "公园".into();
        }
    }
    let samples = samples::build(events.clone()).kept;
    let first = learning::replay_model(&samples[..24], Algorithm::Interpolated)
        .unwrap()
        .unwrap();
    let updated = learning::replay_update(&first, &samples).unwrap().unwrap();
    assert_eq!(updated.sample_count, 32);
    let rebuilt = learning::replay_model(&samples, Algorithm::Interpolated)
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(&updated.entries).unwrap(),
        serde_json::to_value(rebuilt.entries).unwrap()
    );
    assert_eq!(
        IndexedModel::new(updated.clone()).predict("周末去", "", 0),
        ["公园", "图书馆"]
    );
    for n in 25..=32 {
        let mut undo = event(n + 8);
        undo.change = Change::Edit {
            operation: EditKind::Undo,
            related: Some(event(n).id),
        };
        events.push(undo);
    }
    let kept = samples::build(events).kept;
    let corrected = learning::replay_update(&updated, &kept).unwrap().unwrap();
    assert_eq!(corrected.predict("周末去", "", 3), ["图书馆"]);
}

#[test]
fn learning_permission_gates_publication_of_the_classifier() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = core_engine::Config::default();
    cfg.save(&path).unwrap();
    let store = Store::beside_config(&path).unwrap();
    let events = (1..=80)
        .map(|n| {
            let mut e = event(n);
            if n % 2 == 0 {
                e.before.left = Some("下班回".into());
                if let Change::Commit { text, .. } = &mut e.change {
                    *text = "实验室".into();
                }
            }
            e
        })
        .collect();
    store.append(events, 0, &config()).unwrap();
    assert!(api::execute(&path, api::Command::Train).is_err());
    assert!(api::execute(&path, api::Command::Status).unwrap()["model"].is_null());
    cfg.personal.learn = true;
    cfg.save(&path).unwrap();
    api::execute(&path, api::Command::Train).unwrap();
    assert_eq!(
        api::execute(&path, api::Command::Status).unwrap()["model"]["network_ready"],
        false
    );
    cfg.personal.prediction_mode = core_engine::personal::PredictionMode::Both;
    cfg.save(&path).unwrap();
    api::execute(&path, api::Command::Train).unwrap();
    let status = api::execute(&path, api::Command::Status).unwrap();
    assert_eq!(status["model"]["network_ready"], true);
    assert!(!status.to_string().contains("实验室"));
}

#[test]
fn an_unreadable_optional_network_leaves_the_suffix_index_usable() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 40);
    let model = learning::train(&store, &AtomicBool::new(false)).unwrap();
    assert!(model.network.is_none());
    let mut damaged = serde_json::to_value(model).unwrap();
    damaged["network"] = serde_json::json!({"words":["错误"],"output":[[1.0]]});
    std::fs::write(
        store.root.join("model.json"),
        serde_json::to_vec(&damaged).unwrap(),
    )
    .unwrap();
    let active = learning::load(&store).unwrap();
    assert!(active.network.is_none());
    assert_eq!(active.predict("明天去", "", 3), ["图书馆"]);
}

#[test]
fn validation_learns_from_conflicting_first_choices_and_old_models_remain_neutral() {
    use core_engine::assistance::fusion::{Lane, Reliability, SuffixSupport};
    // The last four characters are identical, but the suffix index also
    // sees the warehouse name. Only the final twenty events are validation.
    let history = samples::build((1..=100).map(|n| {
        let mut sample = event(n);
        let north = if n <= 80 { n % 5 != 1 } else { n % 2 == 0 };
        sample.before.left = Some(
            if north {
                "北区仓库领取"
            } else {
                "南区仓库领取"
            }
            .into(),
        );
        if let Change::Commit { text, .. } = &mut sample.change {
            *text = if north { "手套" } else { "工具" }.into();
        }
        sample
    }))
    .kept;
    let network = network::Network::validated(&history).unwrap();
    let evidence = network.predict_with_evidence("南区仓库领取", "", 0).1;
    // Even below the display floor, the other eligible class competes with the winner.
    assert!((evidence.neural_peak.unwrap() + evidence.neural_next.unwrap() - 1.).abs() < 1e-5);
    // Ten misses in one repeated context count as one independent vote.
    let mut expected = Reliability::default();
    expected.observe(
        "南区仓库领取",
        SuffixSupport {
            length: 6,
            weight: 32,
            total: 32,
            runner_up: 0,
        },
        Lane::Ngram,
    );
    assert_eq!(evidence.reliability, expected);
    let mut legacy = serde_json::to_value(network).unwrap();
    legacy.as_object_mut().unwrap().remove("reliability");
    let restored: network::Network = serde_json::from_value(legacy).unwrap();
    let old = restored.predict_with_evidence("南区仓库领取", "", 0).1;
    assert_eq!(old.reliability, Reliability::default());
    assert_eq!(old.neural_peak, evidence.neural_peak);
}

#[test]
fn network_ignores_unseen_characters_even_when_the_old_buckets_collide() {
    let mut history = samples::build((1..=120).map(|n| {
        let mut sample = event(n);
        if n % 2 == 0 {
            sample.before.left = Some("请检查".into());
            if let Change::Commit { text, .. } = &mut sample.change {
                *text = "邮件".into();
            }
        }
        sample
    }))
    .kept;
    let net = network::Network::validated(&history).unwrap();
    assert_eq!(net.predict("麻烦请检查", "", 0).first().unwrap(), "邮件");
    // 日 and 查 have the same code point modulo 256. None of the four
    // position/character pairs in the new phrase occurs in this history.
    assert!(net.predict("他们生日", "", 0).is_empty());
    // Unsupported events must not shift the validation window.
    let mut invalid = history.last().unwrap().clone();
    invalid.left.clear();
    invalid.target = "。".into();
    history.extend(std::iter::repeat_n(invalid, 60));
    let filtered = network::Network::validated(&history).unwrap();
    assert_eq!(
        filtered.ranked("请检查", "", 0),
        net.ranked("请检查", "", 0)
    );
}

#[test]
fn learned_network_handles_an_unseen_prefix_and_ignores_unconfirmed_labels() {
    use core_engine::assistance::{fusion::Lane, PredictionResponse};
    let _profile = PROFILE.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let events = (1..=120)
        .map(|n| {
            let mut e = event(n);
            if let Change::Commit { text, outcome, .. } = &mut e.change {
                if n % 3 == 0 {
                    *text = "错误".into();
                    *outcome = Outcome::CommandAccepted;
                } else if n % 3 == 1 {
                    e.before.left = Some("下班回".into());
                    *text = "实验室".into();
                }
            }
            e
        })
        .collect();
    store.append(events, 0, &config()).unwrap();
    let cancel = AtomicBool::new(false);
    learning::train(&store, &cancel).unwrap();
    let model = learning::load(&store).unwrap();
    let network = model.network.as_ref().unwrap();
    assert_eq!(model.sample_count, 80);
    let words = network.predict("我们明天去", "", 0);
    assert_eq!(words.first().map(String::as_str), Some("图书馆"));
    assert!(!words.contains(&"错误".into()));
    for end in ['。', '！', '？', '\n'] {
        assert!(network
            .predict(&format!("我们明天去{end}"), "", 0)
            .is_empty());
    }
    assert!(!network
        .predict("我们明天去", "图书馆", 0)
        .contains(&"图书馆".into()));
    let queues = predictor::Queues::default();
    let request = personal_request(1);
    for lane in [Lane::Ngram, Lane::Neural] {
        queues
            .get(lane)
            .unwrap()
            .submit(store.root.clone(), request.clone(), Some(String::new()));
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    for lane in [Lane::Ngram, Lane::Neural] {
        let worker = queues.get(lane).unwrap();
        let done = loop {
            if let Some(done) = worker.take_timed(request.key) {
                break done;
            }
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(done.evidence.neural_peak.is_some(), lane == Lane::Neural);
        if lane == Lane::Ngram {
            let suffix = done.evidence.suffix.unwrap();
            assert_eq!((suffix.length, suffix.total, suffix.runner_up), (3, 80, 0));
        } else {
            assert!(done.evidence.neural_next < done.evidence.neural_peak);
        }
        assert!(matches!(done.result,Ok(PredictionResponse::Proposed(p)) if p.words[0]=="图书馆"));
        assert_eq!(worker.version().as_deref(), Some(model.version.as_str()));
    }
    queues.invalidate();
    assert!(queues.version(request.key.query).is_none());
}

#[test]
fn suffix_orders_and_right_context_count_each_unicode_event_once() {
    use personal_input::learning::{replay_model, Algorithm};
    for (left, suffixes) in [
        ("去", vec!["去"]),
        ("去🏠拿", vec!["拿", "🏠拿", "去🏠拿"]),
        (
            "甲乙丙丁戊己庚辛壬",
            vec!["壬", "辛壬", "己庚辛壬", "乙丙丁戊己庚辛壬"],
        ),
    ] {
        let history = samples::build((1..=20).map(|n| {
            let mut input = event(n);
            input.before.left = Some(left.into());
            input.before.right = Some("甲乙丙丁戊己庚🙂壬".into());
            input
        }))
        .kept;
        for algorithm in [
            Algorithm::ExactSuffix,
            Algorithm::Backoff,
            Algorithm::Recent,
        ] {
            let model = replay_model(&history, algorithm).unwrap().unwrap();
            let orders = if algorithm == Algorithm::ExactSuffix {
                &suffixes[suffixes.len() - 1..]
            } else {
                &suffixes[..]
            };
            assert_eq!(model.entries.len(), orders.len());
            for entry in model.entries {
                assert_eq!(entry.right, "甲乙丙丁戊己庚🙂");
                assert!(orders.contains(&entry.left.as_str()));
                let recent = algorithm == Algorithm::Recent && entry.left.chars().count() > 1;
                assert_eq!(entry.count, if recent { 70 } else { 40 });
            }
        }
    }
}

#[test]
fn recent_support_requires_repeated_manual_confirmation_and_expires_on_update() {
    use personal_input::learning::{replay_model, replay_update, Algorithm, IndexedModel};
    let make = |changed: u64, source: Source| {
        samples::build((1..=50).map(|n| {
            let mut e = event(n);
            e.before.left = Some("请把包裹交给".into());
            if let Change::Commit {
                text,
                source: origin,
                ..
            } = &mut e.change
            {
                if n > 50 - changed {
                    *text = "前台".into();
                    *origin = source.clone();
                } else {
                    *text = "门房".into();
                }
            }
            e
        }))
        .kept
    };
    let lookup = |model, left: &str| {
        let index = IndexedModel::new(model);
        let (words, evidence) = index.predict_with_evidence(left, "", 0);
        assert_eq!(words, ["门房", "前台"]);
        evidence.recent_position
    };
    let mut history = make(14, Source::Code);
    let model = replay_model(&history, Algorithm::Backoff).unwrap().unwrap();
    assert_eq!(lookup(model.clone(), "请把包裹交给"), Some(2));
    assert_eq!(lookup(model.clone(), "明早请把包裹交给"), Some(2));
    assert_eq!(lookup(model.clone(), "快给"), None);
    let minimum = replay_model(&make(3, Source::Literal), Algorithm::Backoff)
        .unwrap()
        .unwrap();
    assert_eq!(lookup(minimum, "请把包裹交给"), Some(2));
    let from_disk = serde_json::from_slice(&serde_json::to_vec(&model).unwrap()).unwrap();
    assert_eq!(lookup(from_disk, "请把包裹交给"), Some(2));
    let mut legacy = serde_json::to_value(&model).unwrap();
    for phrase in legacy["entries"].as_array_mut().unwrap() {
        phrase.as_object_mut().unwrap().remove("confirmed_recently");
    }
    assert_eq!(
        lookup(serde_json::from_value(legacy).unwrap(), "请把包裹交给"),
        None
    );
    for data in [
        make(1, Source::Code),
        make(2, Source::Code),
        make(14, Source::PersonalPrediction),
        make(14, Source::ModelPrediction),
        make(14, Source::DictionaryPrediction),
    ] {
        let unchanged = replay_model(&data, Algorithm::Backoff).unwrap().unwrap();
        assert_eq!(lookup(unchanged, "请把包裹交给"), None);
    }
    let mut correction = history[0].clone();
    correction.event = "new".into();
    history.push(correction);
    let updated = replay_update(&model, &history).unwrap().unwrap();
    assert_eq!(lookup(updated, "请把包裹交给"), None);
}

#[test]
fn recent_ranking_multiplier_does_not_count_as_manual_confirmations() {
    use personal_input::learning::{replay_model, replay_update, Algorithm, IndexedModel};
    let changed = |indices: &[u64]| {
        samples::build((1..=50).map(|n| {
            let mut e = event(n);
            e.before.left = Some("发票交到".into());
            if let Change::Commit { text, .. } = &mut e.change {
                *text = if indices.contains(&n) {
                    "财务室"
                } else {
                    "办公室"
                }
                .into();
            }
            e
        }))
        .kept
    };
    let check = |model, expected| {
        let index = IndexedModel::new(model);
        let (words, evidence) = index.predict_with_evidence("发票交到", "", 0);
        assert_eq!(words, ["办公室", "财务室"]);
        assert_eq!(evidence.recent_position, expected);
    };
    for (indices, expected) in [
        (vec![49, 50], None),
        (vec![48, 49, 50], Some(2)),
        (vec![39, 49, 50], Some(2)),
        (vec![2, 49, 50], Some(2)),
        (vec![2, 45, 50], None),
    ] {
        let mut history = changed(&indices);
        let model = replay_model(&history, Algorithm::Recent).unwrap().unwrap();
        let mut correction = history[0].clone();
        correction.event = "correction".into();
        correction.sequence = 51;
        history.push(correction);
        let updated = replay_update(&model, &history).unwrap().unwrap();
        check(model, expected);
        check(updated, None);
    }
    // The last quarter starts at event 38. Confirmations only start at
    // event 41. Interleaved edits with another right context do not break
    // the run, and accepting a suggestion is not a manual confirmation.
    for algorithm in [
        Algorithm::ExactSuffix,
        Algorithm::Backoff,
        Algorithm::Interpolated,
        Algorithm::Recent,
    ] {
        for (start, expected) in [(40, None), (41, Some(2))] {
            let mut history = changed(&[2, start, 50]);
            for sample in &mut history[start as usize..49] {
                sample.right = "另一个地址".into();
            }
            check(
                replay_model(&history, algorithm).unwrap().unwrap(),
                expected,
            );
            history[49].source = Source::DictionaryPrediction;
            check(replay_model(&history, algorithm).unwrap().unwrap(), None);
        }
    }
}

#[test]
fn a_trained_classifier_and_recent_manual_inputs_can_displace_the_old_leader() {
    use personal_input::learning::Algorithm;
    check_changed_habit(Algorithm::Backoff, 112);
    check_changed_habit(Algorithm::Recent, 136);
}

fn check_changed_habit(algorithm: learning::Algorithm, switch_at: u64) {
    use core_engine::assistance::{
        fusion::{Answer, Lane, Round},
        PredictionResponse, ProposalResponse, PROTOCOL_VERSION,
    };
    use personal_input::learning::{replay_model, IndexedModel};
    let history = samples::build((0..160).map(|n| {
        let mut e = event(n + 1);
        let (left, word) = match n % 4 {
            0 => ("柜台请找", if n < switch_at { "店长" } else { "主管" }),
            1 => ("取件请出示", "证件"),
            2 => ("出发时间定在", "中午"),
            _ => ("合同放进", "抽屉"),
        };
        e.before.left = Some(left.to_owned());
        if let Change::Commit { text, .. } = &mut e.change {
            *text = word.to_owned();
        }
        e
    }))
    .kept;
    let model = replay_model(&history, algorithm).unwrap().unwrap();
    let index = IndexedModel::new(model);
    let net = network::Network::validated_for(&history, algorithm).unwrap();
    let mut req = personal_request(1);
    req.prefix = "柜台请找".into();
    let freq = index.predict_with_evidence(&req.prefix, "", 0);
    let neural = net.predict_with_evidence(&req.prefix, "", 0);
    assert_eq!(freq.0, ["店长", "主管"]);
    assert_eq!(neural.0[0], "主管");
    let answers = [(Lane::Ngram, freq), (Lane::Neural, neural)]
        .into_iter()
        .map(|(lane, (words, evidence))| Answer {
            lane,
            evidence,
            result: Ok(PredictionResponse::Proposed(ProposalResponse {
                protocol: PROTOCOL_VERSION,
                key: req.key,
                words,
            })),
        })
        .collect();
    let mut cfg = core_engine::Config::default();
    cfg.prediction.wait_ms = 1000;
    cfg.personal.predict = true;
    cfg.personal.prediction_mode = core_engine::personal::PredictionMode::Both;
    let report = Round::new(&cfg)
        .advance(answers, None, &req, &cfg, Some(""), None)
        .unwrap();
    assert!(report.recent_agreement);
    assert_eq!(report.visible().next().unwrap().text, "主管");
}

#[test]
fn training_follows_a_new_habit_only_after_it_predicts_later_commits() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let events = (1..=40)
        .map(|n| {
            let mut e = event(n);
            if let Change::Commit { text, .. } = &mut e.change {
                if n >= 24 {
                    *text = "公园".into();
                }
            }
            e
        })
        .collect();
    store.append(events, 0, &config()).unwrap();
    let model = learning::train(&store, &AtomicBool::new(false)).unwrap();
    assert_eq!(model.predict("明天去", "", 2), ["公园", "图书馆"]);
}

#[test]
fn repeated_context_can_expand_coverage_without_losing_precision() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let cancel = AtomicBool::new(false);
    fill(&store, 20);
    let old = learning::train(&store, &cancel).unwrap();
    let mut events = Vec::new();
    for n in 21..=50 {
        let mut e = event(n);
        if n <= 40 || n >= 44 {
            e.before.left = Some("周末去".into());
        }
        if let Change::Commit { text, .. } = &mut e.change {
            *text = match n {
                21..=40 | 44..=47 => "公园",
                41 => "图书馆",
                _ => "车站",
            }
            .into();
        }
        events.push(e);
    }
    store.append(events, 0, &config()).unwrap();
    // The old model gets 1 of 3 displays right, the new one 5 of 10.
    let next = learning::train(&store, &cancel).unwrap();
    assert_ne!(next.version, old.version);
    assert_eq!(next.predict("周末去", "", 1), ["公园"]);
    assert_eq!((next.evaluation.top3, next.evaluation.covered), (5, 10));
    learning::rollback(&store).unwrap();
    assert_eq!(learning::load(&store).unwrap().version, old.version);
}

#[test]
fn replacing_prediction_backup_retires_the_resident_model_before_retraining() {
    let _profile = PROFILE.lock().unwrap();
    use backup::{execute, Mode, Options, Request};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let table = dir.path().join("tables");
    std::fs::create_dir_all(&table).unwrap();
    std::fs::write(table.join("wubi86.dict"), "a\t工\t10\n").unwrap();
    core_engine::Config::default().save(&path).unwrap();
    let store = Store::beside_config(&path).unwrap();
    let file = dir.path().join("empty.mwb");
    let options = Options {
        selected: ["prediction".to_owned()].into(),
        modes: [("prediction".to_owned(), Mode::Replace)].into(),
        ..Default::default()
    };
    execute(
        &path,
        Request::Export {
            file: file.clone(),
            selected: options.selected.clone(),
        },
    )
    .unwrap();
    fill(&store, 40);
    learning::train(&store, &AtomicBool::new(false)).unwrap();
    predictor::warm(store.root.clone()).unwrap();
    let restore = |revision| {
        execute(
            &path,
            Request::Restore {
                file: file.clone(),
                options: options.clone(),
                revision,
            },
        )
        .unwrap()
    };
    let preview = restore(None);
    restore(Some(preview["revision"].as_str().unwrap().into()));
    assert!(predictor::warm(store.root.clone()).is_err());
    assert_eq!(store.stats().unwrap().records, 0);
}

#[test]
fn first_train_repeat_import_update_rollback_and_clear_are_traceable() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 40);
    let cancel = AtomicBool::new(false);
    let first = learning::train(&store, &cancel).unwrap();
    assert_eq!(first.predict("明天去", "", 3), vec!["图书馆"]);
    assert!(first.predict("明天去", "图书馆", 3).is_empty());
    let same = learning::train(&store, &cancel).unwrap();
    assert_eq!(same.version, first.version);
    store
        .append((41..=60).map(event).collect(), 0, &config())
        .unwrap();
    let next = learning::train(&store, &cancel).unwrap();
    assert_eq!(next.sample_count, 60);
    assert_ne!(next.version, first.version);
    learning::rollback(&store).unwrap();
    assert_eq!(learning::load(&store).unwrap().version, first.version);
    store.clear(false).unwrap();
    assert!(store.root.join("model.json").exists());
    assert!(learning::load(&store).is_err());
    assert!(learning::rollback(&store).is_err());
    assert!(predictor::warm(store.root.clone()).is_err());
    store.clear(true).unwrap();
    assert!(learning::load(&store).is_err());
}
#[test]
fn replacement_correction_and_cancel_cannot_publish_or_reuse_stale_knowledge() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 40);
    let cancel = AtomicBool::new(false);
    let first = learning::train(&store, &cancel).unwrap();
    store
        .append((41..=60).map(event).collect(), 0, &config())
        .unwrap();
    assert!(learning::train(&store, &AtomicBool::new(true)).is_err());
    assert_eq!(learning::load(&store).unwrap().version, first.version);
    let mut corrected = event(61);
    corrected.change = Change::Edit {
        operation: EditKind::Replace,
        related: Some(event(1).id),
    };
    store.append(vec![corrected], 0, &config()).unwrap();
    assert!(learning::load(&store).is_err());
    let incoming = vec![event(100)];
    let preview = exchange::preview(&store, &incoming, ImportMode::Replace).unwrap();
    exchange::import(&store, incoming, ImportMode::Replace, &preview.revision, 64).unwrap();
    assert!(learning::load(&store).is_err());
    assert!(learning::train(&store, &cancel).is_err());
}
#[test]
fn disabled_sensitive_and_revoked_queue_never_write_text() {
    use fs2::FileExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = core_engine::Config::default();
    cfg.personal.collect = true;
    cfg.save(&path).unwrap();
    let store = Store::beside_config(&path).unwrap();
    std::fs::create_dir_all(&store.root).unwrap();
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(store.root.join("store.lock"))
        .unwrap();
    lock.lock_exclusive().unwrap();
    let mut recorder = recorder::Recorder::new(path).unwrap();
    let record = |r: &mut recorder::Recorder| {
        r.record(
            "main",
            Context::default(),
            None,
            Change::Preedit {
                text: "private-marker".into(),
            },
            Evidence::Observed,
        )
    };
    assert!(record(&mut recorder).is_none());
    recorder.configure(&cfg.personal, false, "password");
    assert!(record(&mut recorder).is_none());
    recorder.configure(&cfg.personal, true, "normal");
    assert!(record(&mut recorder).is_some());
    recorder.configure(&cfg.personal, false, "disabled");
    recorder.configure(&cfg.personal, true, "new-session");
    FileExt::unlock(&lock).unwrap();
    drop(recorder);
    assert_eq!(store.stats().unwrap().records, 0);
}
#[test]
fn every_switch_combination_roundtrips_without_implicit_consent() {
    for bits in 0..8 {
        let config = core_engine::Config {
            personal: PersonalConfig {
                collect: bits & 1 != 0,
                learn: bits & 2 != 0,
                predict: bits & 4 != 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let json = serde_json::to_vec(&config).unwrap();
        let saved: core_engine::Config = serde_json::from_slice(&json).unwrap();
        assert_eq!(saved.personal, config.personal);
    }
    let old: core_engine::Config = serde_json::from_str("{}").unwrap();
    assert_eq!(old.personal, PersonalConfig::default());
}

#[test]
fn normal_shutdown_drains_authorized_events() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut cfg = core_engine::Config::default();
    cfg.personal.collect = true;
    cfg.save(&path).unwrap();
    let mut recorder = recorder::Recorder::new(path.clone()).unwrap();
    recorder.configure(&cfg.personal, true, "normal");
    let e = event(1);
    recorder.record("main", e.before, None, e.change, Evidence::Observed);
    drop(recorder);
    assert_eq!(
        Store::beside_config(&path)
            .unwrap()
            .stats()
            .unwrap()
            .records,
        1
    );
}
#[test]
fn records_without_usable_prefix_do_not_publish_a_ready_model() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let events = (1..=30)
        .map(|n| {
            let mut e = event(n);
            e.before.left = Some(String::new());
            e
        })
        .collect();
    store.append(events, 0, &config()).unwrap();
    assert!(learning::train(&store, &AtomicBool::new(false)).is_err());
    assert!(!store.root.join("model.json").exists());
}

#[test]
fn capacity_eviction_keeps_snapshot_within_budget_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let config = PersonalConfig {
        max_mb: 1,
        ..config()
    };
    let records = (1..=3100)
        .map(|n| {
            let mut e = event(n);
            e.before.right = Some("文".repeat(128));
            e
        })
        .collect();
    store.append(records, 0, &config).unwrap();
    let stats = Store::new(dir.path()).stats().unwrap();
    assert!(stats.records > 0 && stats.records < 3100);
    assert!(stats.bytes <= 1024 * 1024);
    let snapshot = store.snapshot().unwrap();
    assert!(snapshot.events.contains_key(&event(3100).id));
    assert!(snapshot.retired.len() <= 1024);
}

#[test]
fn later_correction_does_not_leak_into_earlier_training_window() {
    let mut later = event(3);
    later.time_ms = 1;
    later.change = Change::Edit {
        operation: EditKind::Undo,
        related: Some(event(1).id),
    };
    let events = samples::chronological(vec![later, event(2), event(1)]);
    assert_eq!(
        events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(samples::build(events[..2].iter().cloned()).kept.len(), 2);
    assert_eq!(samples::build(events).kept.len(), 1);
}

#[test]
fn observed_reversal_withdraws_only_the_immediately_preceding_confirmed_insert() {
    use core_engine::session::EditSessionOp;
    for interrupted in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = core_engine::Config {
            personal: config(),
            ..Default::default()
        };
        cfg.save(&path).unwrap();
        let mut capture = capture::Capture::new(path.clone()).unwrap();
        capture.configure(&cfg.personal, true, "editor");
        let before = event(1).before;
        capture.context(before.clone(), false);
        let mut after = before.clone();
        after.left = Some("明天去图书馆".into());
        capture.operation(
            "main",
            &EditSessionOp::CommitAndReplace {
                text: "图书馆".into(),
                replace_len: 0,
            },
            Outcome::Confirmed,
            Some(after),
            "space",
        );
        if interrupted {
            capture.context(Context::default(), true);
        }
        capture.context(before, true);
        drop(capture);
        let store = Store::beside_config(&path).unwrap();
        let observed = store.snapshot().unwrap();
        assert_eq!(
            observed.events.values().any(|e| matches!(
                &e.change,
                Change::Edit {
                    operation: EditKind::Delete,
                    related: Some(_)
                }
            )),
            !interrupted
        );
    }
}

#[cfg(windows)]
#[test]
fn portable_store_is_account_local_and_stable_for_windows_path_spellings() {
    let a = Store::beside_config(std::path::Path::new(r"C:\MI-Shared\config.toml")).unwrap();
    let b = Store::beside_config(std::path::Path::new(r"\\?\c:\mi-shared\config.toml")).unwrap();
    assert_eq!(a.root, b.root);
    assert!(a
        .root
        .starts_with(std::env::var_os("LOCALAPPDATA").unwrap()));
    let other = Store::beside_config(std::path::Path::new(r"C:\MI-Other\config.toml")).unwrap();
    assert_ne!(a.root, other.root);
}

#[test]
fn rollback_rejects_a_model_containing_a_withdrawn_sample() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 40);
    let cancel = AtomicBool::new(false);
    learning::train(&store, &cancel).unwrap();
    store
        .append((41..=60).map(event).collect(), 0, &config())
        .unwrap();
    learning::train(&store, &cancel).unwrap();
    let current = std::fs::read(store.root.join("model.json")).unwrap();
    let mut correction = event(61);
    correction.change = Change::Edit {
        operation: EditKind::Undo,
        related: Some(event(1).id),
    };
    store.append(vec![correction], 0, &config()).unwrap();
    assert!(learning::rollback(&store).is_err());
    assert_eq!(
        std::fs::read(store.root.join("model.json")).unwrap(),
        current
    );
}

#[test]
#[ignore = "allocates a full 128 MiB synthetic store"]
fn maximum_store_capacity_recovers_and_accepts_new_input_after_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let cfg = PersonalConfig {
        max_mb: 128,
        ..config()
    };
    // Large bounded observations exercise the byte cap without depending on
    // the machine's filesystem capacity. The full-volume case runs separately.
    for batch in 0..16 {
        let events = (1..=3000)
            .map(|n| {
                let mut e = event(batch * 3000 + n);
                e.before.left = Some("前".repeat(512));
                e.before.right = Some("后".repeat(512));
                e
            })
            .collect();
        store.append(events, 0, &cfg).unwrap();
    }
    let reopened = Store::new(dir.path());
    reopened.append(vec![event(48001)], 0, &cfg).unwrap();
    let state = reopened.snapshot().unwrap();
    assert!(state.events.len() < 48001 && state.events.contains_key(&event(48001).id));
    assert!(!state.retired.is_empty());
    assert!(serde_json::to_vec(&state).unwrap().len() <= 128 * 1024 * 1024);
}

#[test]
fn middle_insert_rejects_partial_duplication_of_the_existing_right_context() {
    assert!(!learning::fits_right("北京大学", "大学生"));
    assert!(!learning::fits_right("资料", "资料"));
    assert!(learning::fits_right("图书馆", "出发"));
    assert!(learning::fits_right("图书馆", ""));
}

#[test]
fn personal_confidence_precedes_truncation_and_requires_matching_right_context() {
    use learning::*;
    let model = Model {
        trained_events: Default::default(),
        format: 1,
        version: "test".into(),
        created_ms: 0,
        data_epoch: 0,
        data_hash: String::new(),
        sample_count: 20,
        algorithm: Algorithm::ExactSuffix,
        network: None,
        network_evaluated: false,
        tokenizer: "unicode-scalar-v1".into(),
        evaluation: Default::default(),
        entries: [("市", 15), ("大学", 5)]
            .into_iter()
            .map(|(text, count)| Phrase {
                left: "北京".into(),
                right: String::new(),
                text: text.into(),
                count,
                confirmed_recently: false,
            })
            .collect(),
    };
    assert_eq!(model.predict_filtered("北京", "", 2, 25), ["市", "大学"]);
    assert_eq!(model.predict_filtered("北京", "", 2, 75), ["市"]);
    assert!(model.predict_filtered("北京", "", 1, 76).is_empty());
    assert!(model.predict_filtered("北京", "东", 1, 0).is_empty());
}

#[test]
fn revocation_discards_personal_words_already_waiting_for_a_general_answer() {
    use core_engine::{
        assistance::{fusion::*, *},
        runtime::RuntimeSnapshot,
        session::Session,
        BehaviorProfile,
    };
    for change in ["clear", "rollback", "other-profile"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let store = Store::beside_config(&path).unwrap();
        fill(&store, 40);
        let cancel = AtomicBool::new(false);
        learning::train(&store, &cancel).unwrap();
        store
            .append((41..=60).map(event).collect(), 0, &config())
            .unwrap();
        learning::train(&store, &cancel).unwrap();
        let mut config = core_engine::Config::default();
        config.personal.predict = true;
        config.personal.prediction_mode = core_engine::personal::PredictionMode::Both;
        config.prediction.enabled = true;
        config.prediction.wait_ms = 1000;
        config.prediction.model = Some(core_engine::config::ModelSelection {
            id: "fixture".into(),
            version: "v1".into(),
        });
        let r = RuntimeSnapshot {
            dict: core_engine::Dictionary::from_text("b\t北\n").unwrap(),
            config,
            revision: 1,
            expressions: Default::default(),
            temporary: Default::default(),
            config_path: path,
            system_table_path: "s".into(),
            user_table_path: "u".into(),
        };
        let (mut session, _) =
            Session::prediction_preview(&r, BehaviorProfile::TouchV1, "明天去", "");
        let key = session.prediction_request().unwrap().key;
        let answer = |lane, text: &str| Answer {
            lane,
            evidence: Evidence {
                // Weak agreement on a one-character match must still wait.
                suffix: Some(SuffixSupport {
                    length: 1,
                    weight: 4,
                    total: 4,
                    runner_up: 0,
                }),
                neural_peak: Some(0.66),
                ..Default::default()
            },
            result: Ok(PredictionResponse::Proposed(ProposalResponse {
                key,
                protocol: PROTOCOL_VERSION,
                words: vec![text.into()],
            })),
        };
        assert!(matches!(
            session.advance_prediction(
                key,
                vec![
                    answer(Lane::Ngram, "图书馆"),
                    answer(Lane::Neural, "图书馆")
                ],
                None
            ),
            Progress::Pending
        ));
        match change {
            "clear" => store.clear(false).unwrap(),
            "rollback" => learning::rollback(&store).unwrap(),
            _ => Store::new(dir.path().join("other")).clear(false).unwrap(),
        }
        let Progress::Complete(report) =
            session.advance_prediction(key, vec![answer(Lane::General, "公园")], None)
        else {
            panic!("missing answer")
        };
        let words = report
            .visible()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>();
        if change == "other-profile" {
            assert_eq!(words, ["图书馆", "公园"]);
        } else {
            assert_eq!(words, ["公园"], "{change}");
            assert!(!report.explanation().contains("图书馆"));
            assert!(report
                .lanes
                .iter()
                .take(2)
                .all(|b| b.error == Some(Unavailable::Cancelled)));
        }
    }
}
#[test]
fn weak_network_hits_cannot_pass_the_promotion_gate() {
    let mut training = samples::build((1..=25).map(|n| {
        let mut e = event(n);
        if n % 2 == 0 {
            if let Change::Commit { text, .. } = &mut e.change {
                *text = "实验室".into();
            }
        }
        e
    }))
    .kept;
    let trial = network::Network::train(&training[..20]).unwrap();
    let words = trial.ranked("明天去", "", 0);
    assert!((0.5..0.65).contains(&words[0].1));
    for sample in &mut training[20..] {
        // Every validation label matches the raw guess, but none can be displayed.
        sample.target.clone_from(&words[0].0);
    }
    assert!(network::Network::validated(&training).is_none());
}
fn personal_request(id: u64) -> core_engine::assistance::ScoreRequest {
    serde_json::from_value(serde_json::json!({
        "protocol":1,"task":"Predict","language":"zh","prefix":"明天去","code":"","candidates":[],
        "key":{"edit":{"session":1,"generation":1,"editor":1,"epoch":1,"runtime":1},
            "query":{"engine":1,"version":1},"view":1,"context":1,"model":1,"config":1,"request":id}
    }))
    .unwrap()
}
#[test]
fn resident_index_reuses_ordinary_commits_and_revalidates_knowledge_changes() {
    let _profile = PROFILE.lock().unwrap();
    use core_engine::assistance::PredictionResponse;
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    fill(&store, 40);
    let cancel = AtomicBool::new(false);
    let first = learning::train(&store, &cancel).unwrap();
    let keyboard = predictor::Predictor::new().unwrap();
    let preview = predictor::Predictor::new().unwrap();
    let predict = |worker: &predictor::Predictor, id: u64, right: &str| {
        let request = personal_request(id);
        let key = request.key;
        worker.submit(store.root.clone(), request, Some(right.into()));
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(done) = worker.take_timed(key) {
                break done;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let cold = predict(&keyboard, 1, "");
    assert!(!cold.timing.cached);
    assert!(matches!(cold.result,Ok(PredictionResponse::Proposed(p)) if p.words == ["图书馆"]));
    store
        .append((41..=60).map(event).collect(), 0, &config())
        .unwrap();
    // The hot path can run even when a normal recorder holds the store lock.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(store.root.join("store.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&file).unwrap();
    let warm = predict(&preview, 2, "出差");
    assert!(warm.timing.cached);
    assert_eq!(
        warm.timing.load_us + warm.timing.validate_us + warm.timing.index_us,
        0
    );
    assert!(matches!(warm.result, Ok(PredictionResponse::Proposed(p)) if p.words.is_empty()));
    drop(file);
    let second = learning::train(&store, &cancel).unwrap();
    assert!(!predict(&keyboard, 3, "").timing.cached);
    assert_eq!(keyboard.version(), Some(second.version));
    learning::rollback(&store).unwrap();
    predictor::warm(store.root.clone()).unwrap();
    assert!(predict(&preview, 4, "").timing.cached);
    assert_eq!(preview.version(), Some(first.version));
    let mut edit = event(61);
    edit.change = Change::Edit {
        operation: EditKind::Undo,
        related: Some(event(1).id),
    };
    store.append(vec![edit], 0, &config()).unwrap();
    assert!(predict(&keyboard, 5, "").result.is_err());
    store.clear(true).unwrap();
    assert!(predict(&preview, 6, "").result.is_err());
}
