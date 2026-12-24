//! Cross-platform contract for a single post-commit prediction round.
use core_engine::{
    assistance::{fusion::*, prediction::Lexicon, *},
    config::ModelSelection,
    personal::PredictionMode,
    Config,
};

fn config() -> Config {
    let mut c = Config::default();
    c.personal.predict = true;
    c.personal.prediction_mode = PredictionMode::Both;
    c.prediction.enabled = true;
    c.prediction.model = Some(ModelSelection {
        id: "fixture".into(),
        version: "v1".into(),
    });
    c.prediction.wait_ms = 1000;
    c
}
fn request() -> ScoreRequest {
    serde_json::from_value(serde_json::json!({
        "protocol":1,"task":"Predict","language":"zh","prefix":"明天去","code":"",
        "candidates":[{"id":5,"text":"图书馆"},{"id":8,"text":"学校"}],
        "key":{"edit":{"session":1,"generation":1,"editor":1,"epoch":1,"runtime":1},
            "query":{"engine":1,"version":1},"view":1,"context":1,"model":1,"config":1,"request":1}
    }))
    .unwrap()
}
fn proposed(lane: Lane, words: &[&str]) -> Answer {
    Answer {
        lane,
        result: Ok(PredictionResponse::Proposed(ProposalResponse {
            protocol: PROTOCOL_VERSION,
            key: request().key,
            words: words.iter().map(|s| s.to_string()).collect(),
        })),
        evidence: Evidence {
            neural_peak: (lane == Lane::Neural).then_some(0.8),
            ..Default::default()
        },
    }
}
fn finish(
    c: &Config,
    answers: Vec<Answer>,
    right: Option<&str>,
    lexicon: Option<&Lexicon>,
) -> Report {
    let mut r = Round::new(c);
    assert!(r.collect(answers, None));
    r.finish(&request(), c, right, lexicon)
}

#[test]
fn ranking_is_order_independent_merges_before_threshold_and_caps_after_filtering() {
    let mut c = config();
    // Neither personal vote clears 75 on its own. Correlated evidence
    // should clear that bar together without being counted twice in full.
    c.prediction.min_confidence = 75;
    c.prediction.display_limit = 1;
    for reverse in [false, true] {
        let mut answers = vec![
            proposed(Lane::Ngram, &["学校", "图书馆"]),
            proposed(Lane::Neural, &["学校"]),
            proposed(Lane::General, &["图书馆", "医院"]),
        ];
        if reverse {
            answers.reverse();
        }
        let report = finish(&c, answers, Some(""), None);
        assert_eq!(
            report.visible().map(|i| &i.text).collect::<Vec<_>>(),
            ["学校"]
        );
        assert_eq!(report.ranking[0].contributions.len(), 2);
        assert!((0.75..0.8).contains(&report.ranking[0].score));
        assert!(matches!(
            report.ranking[1].filtered,
            Some(Filter::Confidence)
        ));
        let text = report.explanation();
        for label in [
            "个人词频",
            "轻量网络",
            "通用模型",
            "学校",
            "图书馆",
            "第 1 名",
            "低于最低置信度",
            "等待结果",
        ] {
            assert!(text.contains(label), "{text}");
        }
    }
    c.prediction.min_confidence = 0;
    let report = finish(
        &c,
        vec![
            proposed(Lane::Ngram, &["学校", "医院"]),
            proposed(Lane::Neural, &["学校"]),
            proposed(Lane::General, &["图书馆"]),
        ],
        Some("学校旁边"),
        None,
    );
    assert_eq!(report.visible().next().unwrap().text, "医院");
    assert!(matches!(
        report.ranking[0].filtered,
        Some(Filter::RightContext)
    ));
    assert!(matches!(report.ranking[2].filtered, Some(Filter::Count)));
}

#[test]
fn weak_network_and_missing_or_invalid_replies_leave_dictionary_fallback_available() {
    let mut c = config();
    let dictionary = core_engine::Dictionary::from_text("x\t明天去学校\n").unwrap();
    let lexicon = dictionary.prediction_lexicon();
    for fallback in [true, false] {
        c.prediction.enabled = fallback;
        let repeated = lexicon.recall("明天去", 1)[0].text.clone();
        let mut weak = proposed(Lane::Neural, &["海洋博物馆", &repeated]);
        weak.evidence.neural_peak = Some(0.2);
        let report = finish(
            &c,
            vec![
                weak,
                proposed(Lane::Ngram, &["错误", "错误"]),
                Answer::failed(Lane::General, Unavailable::MissingModel),
            ],
            Some(""),
            Some(lexicon),
        );
        assert!(matches!(
            report.ranking[0].filtered,
            Some(Filter::WeakNeural)
        ));
        assert_eq!(report.lanes[0].error, Some(Unavailable::Proposals));
        assert_eq!(report.lanes[1].error, Some(Unavailable::LowConfidence));
        let matching: Vec<_> = report
            .ranking
            .iter()
            .filter(|item| item.text == repeated)
            .collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].contributions.len(), 1 + usize::from(fallback));
        let expected = if fallback {
            lexicon
                .recall("明天去", c.prediction_limit())
                .into_iter()
                .map(|c| c.text)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        assert_eq!(!expected.is_empty(), fallback);
        let details = report.explanation();
        assert_eq!(details.contains("回退词典"), fallback);
        assert!(details.contains("轻量网络把握不足"));
        assert_eq!(
            report
                .visible()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn scoring_needs_accepted_identities_and_personal_needs_context() {
    for valid in [true, false] {
        let req = request();
        let mut ids = req.candidates.iter().map(|c| c.id);
        let first = ids.next().unwrap();
        let second = ids.next().unwrap();
        let scores = vec![
            CandidateScore {
                id: first,
                value: 100.,
            },
            CandidateScore {
                id: second,
                value: 1.,
            },
        ];
        let report = finish(
            &config(),
            vec![
                proposed(Lane::Ngram, &["医院"]),
                proposed(Lane::Neural, &["医院"]),
                Answer {
                    lane: Lane::General,
                    evidence: Evidence::default(),
                    result: Ok(PredictionResponse::Scored(ScoreResponse {
                        protocol: PROTOCOL_VERSION,
                        key: req.key,
                        scores,
                        prediction_accepted: valid.then_some(vec![second]),
                    })),
                },
            ],
            None,
            None,
        );
        assert_eq!(
            report.visible().map(|i| i.text.as_str()).next(),
            valid.then_some("学校")
        );
        assert_eq!(report.lanes[0].error, Some(Unavailable::Capability));
        if !valid {
            assert_eq!(report.lanes[2].error, Some(Unavailable::Uncalibrated));
        }
    }
}

#[test]
fn barely_admitted_network_cannot_displace_a_personal_first_as_easily_as_a_clear_one() {
    for (peak, expected) in [(0.66, "学校"), (0.96, "书店")] {
        let mut neural = proposed(Lane::Neural, &["书店", "学校"]);
        neural.evidence.neural_peak = Some(peak);
        let report = finish(
            &config(),
            vec![
                proposed(Lane::Ngram, &["学校", "书店"]),
                neural,
                Answer::failed(Lane::General, Unavailable::MissingModel),
            ],
            Some(""),
            None,
        );
        assert_eq!(report.visible().next().unwrap().text, expected, "{peak}");
    }
}

#[test]
fn learned_preference_applies_only_to_disagreements_in_the_matching_context() {
    let mut reliability = Reliability::default();
    let support = SuffixSupport {
        length: 3,
        weight: 10,
        total: 20,
        runner_up: 10,
    };
    for _ in 0..16 {
        reliability.observe("明天去", support, Lane::Ngram);
    }
    for (length, expected) in [(3, "学校"), (2, "书店")] {
        let mut freq = proposed(Lane::Ngram, &["学校", "书店"]);
        freq.evidence.suffix = Some(SuffixSupport { length, ..support });
        let mut neural = proposed(Lane::Neural, &["书店", "学校"]);
        neural.evidence.reliability = reliability;
        let report = finish(
            &config(),
            vec![
                freq,
                neural,
                Answer::failed(Lane::General, Unavailable::MissingModel),
            ],
            Some(""),
            None,
        );
        assert_eq!(report.visible().next().unwrap().text, expected);
        assert_eq!(report.explanation().contains("个人验证"), length == 3);
    }
}

#[test]
fn sustained_change_needs_a_matching_network_vote_to_break_an_old_majority() {
    for (recent, network, peak, right, expected) in [
        (None, "书店", 0.93, "", "学校"),
        (Some(2), "书店", 0.93, "", "书店"),
        (Some(2), "书店", 0.64, "", "学校"),
        (Some(2), "书店", 0.93, "书店", "学校"),
        (Some(2), "公园", 0.93, "", "学校"),
        (Some(2), "学校", 0.93, "", "学校"),
        (Some(9), "书店", 0.93, "", "学校"),
    ] {
        let mut freq = proposed(Lane::Ngram, &["学校", "书店"]);
        freq.evidence = serde_json::from_value(serde_json::json!({
            "suffix":{"length":3, "weight":72, "total":100, "runner_up":28},
            "recent_position":recent
        }))
        .unwrap();
        let mut neural = proposed(Lane::Neural, &[network]);
        neural.evidence.neural_peak = Some(peak);
        let report = finish(
            &config(),
            vec![
                freq,
                neural,
                Answer::failed(Lane::General, Unavailable::MissingModel),
            ],
            Some(right),
            None,
        );
        assert_eq!(report.visible().next().unwrap().text, expected);
        assert_eq!(
            report.explanation().contains("近期连续"),
            expected == "书店"
        );
    }
}

#[test]
fn a_recent_mark_cannot_override_insufficient_suffix_weight() {
    for (runner_up, changed) in [(5, false), (6, true)] {
        let mut freq = proposed(Lane::Ngram, &["学校", "书店"]);
        freq.evidence.suffix = Some(SuffixSupport {
            length: 3,
            weight: 72,
            total: 72 + u64::from(runner_up),
            runner_up,
        });
        freq.evidence.recent_position = Some(2);
        let mut c = config();
        c.prediction.model = None;
        let report = finish(
            &c,
            vec![freq, proposed(Lane::Neural, &["书店"])],
            Some(""),
            None,
        );
        assert_eq!(report.recent_agreement, changed);
    }
}

#[test]
fn repeated_specific_majority_beats_a_confident_network_but_a_single_character_does_not() {
    for (length, expected) in [(4, "学校"), (1, "书店")] {
        let mut freq = proposed(Lane::Ngram, &["学校", "书店"]);
        freq.evidence.suffix = Some(SuffixSupport {
            length,
            weight: 18,
            total: 24,
            runner_up: 6,
        });
        let mut neural = proposed(Lane::Neural, &["书店", "学校"]);
        neural.evidence.neural_peak = Some(0.95);
        neural.evidence.neural_next = Some(0.04);
        let report = finish(
            &config(),
            vec![
                freq,
                neural,
                Answer::failed(Lane::General, Unavailable::Timeout),
            ],
            Some(""),
            None,
        );
        assert_eq!(report.visible().next().unwrap().text, expected);
    }
}

#[test]
fn network_can_break_a_close_personal_tie_but_not_override_clear_support() {
    for (words, expected) in [(vec!["学校", "图书馆"], "图书馆"), (vec!["学校"], "学校")]
    {
        let report = finish(
            &config(),
            vec![
                proposed(Lane::Ngram, &words),
                proposed(Lane::Neural, &["图书馆", "学校"]),
                Answer::failed(Lane::General, Unavailable::Timeout),
            ],
            Some(""),
            None,
        );
        assert_eq!(report.visible().next().unwrap().text, expected);
    }
    let mut answer = proposed(Lane::Neural, &["学校"]);
    answer.evidence.neural_peak = Some(0.6);
    let report = finish(
        &config(),
        vec![
            answer,
            Answer::failed(Lane::Ngram, Unavailable::Empty),
            proposed(Lane::General, &["图书馆"]),
        ],
        Some(""),
        None,
    );
    assert_eq!(report.visible().next().unwrap().text, "图书馆");
    assert_eq!(report.visible().count(), 1);
}

#[test]
fn crossing_the_grace_period_does_not_imply_general_was_submitted() {
    let c = config();
    let mut round = Round::new(&c);
    std::thread::sleep(std::time::Duration::from_millis(75));
    let report = round
        .advance(
            vec![
                proposed(Lane::Ngram, &["学校"]),
                proposed(Lane::Neural, &["学校"]),
            ],
            None,
            &request(),
            &c,
            Some(""),
            None,
        )
        .unwrap();
    assert!(report.general_skipped);
    assert!(report.lanes.iter().all(|b| b.lane != Lane::General));
}

#[test]
fn late_personal_consensus_cancels_speculation_instead_of_waiting_out_the_deadline() {
    let c = config();
    let mut round = Round::new(&c);
    assert_eq!(round.pending(), [Lane::Ngram, Lane::Neural]);
    std::thread::sleep(std::time::Duration::from_millis(75));
    assert!(round.pending().contains(&Lane::General));
    round.mark_general_started();
    let report = round
        .advance(
            vec![
                proposed(Lane::Ngram, &["学校"]),
                proposed(Lane::Neural, &["学校"]),
            ],
            None,
            &request(),
            &c,
            Some(""),
            None,
        )
        .expect("a slow general job must not delay a decisive result");
    assert!(!report.general_skipped);
    assert_eq!(
        report.lanes.last().unwrap().error,
        Some(Unavailable::Cancelled)
    );
    assert_eq!(report.visible().next().unwrap().text, "学校");
}

#[test]
fn filters_and_near_ties_consult_the_model_even_if_the_display_cap_is_one() {
    for case in ["right", "threshold", "near tie", "bad reply", "no context"] {
        let mut c = config();
        c.prediction.display_limit = 1;
        c.prediction.min_confidence = if case == "threshold" { 100 } else { 0 };
        let right = match case {
            "right" => Some("学校门口"),
            "no context" => None,
            _ => Some(""),
        };
        let mut round = Round::new(&c);
        let mut ngram = proposed(Lane::Ngram, &["学校"]);
        if case == "bad reply" {
            ngram = proposed(Lane::Ngram, &["学校", "学校"]);
        }
        let neural = if case == "near tie" {
            let mut answer = proposed(Lane::Neural, &["书店"]);
            answer.evidence.neural_peak = Some(0.99);
            answer
        } else {
            Answer::failed(Lane::Neural, Unavailable::Empty)
        };
        assert!(
            round
                .advance(vec![ngram, neural], None, &request(), &c, right, None)
                .is_none(),
            "{case}"
        );
        assert_eq!(round.pending(), [Lane::General], "{case}");
        let report = round
            .advance(
                vec![proposed(Lane::General, &["医院"])],
                None,
                &request(),
                &c,
                right,
                None,
            )
            .unwrap();
        assert!(!report.general_skipped);
        let expected = match case {
            "threshold" => None,
            "near tie" => Some("学校"),
            _ => Some("医院"),
        };
        assert_eq!(
            report.visible().next().map(|w| w.text.as_str()),
            expected,
            "{case}"
        );
    }
}

#[test]
fn disabled_lanes_and_duplicate_answers_cannot_contribute() {
    let mut c = config();
    c.personal.prediction_mode = PredictionMode::Neural;
    let mut round = Round::new(&c);
    assert_eq!(round.pending(), [Lane::Neural]);
    assert!(!round.collect(
        vec![
            proposed(Lane::Ngram, &["医院"]),
            proposed(Lane::General, &["学校"])
        ],
        None
    ));
    assert!(!round.collect(vec![proposed(Lane::General, &["医院"])], None));
    assert!(round.collect(Vec::new(), Some(Unavailable::Timeout)));
    let report = round.finish(&request(), &c, Some(""), None);
    assert_eq!(report.ranking.len(), 1);
    assert_eq!(report.ranking[0].text, "学校");
    assert_eq!(report.lanes[0].error, Some(Unavailable::Timeout));
    c.personal.predict = false;
    assert_eq!(Round::new(&c).pending(), [Lane::General]);
}
