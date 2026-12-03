use core_engine::{frequency, Config, UserDictionary};
use personal_input::backup::{execute, Mode, Options, Request};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

fn setup(root: &Path, id: &str, n: u64, manual: i64) -> (PathBuf, PathBuf) {
    fs::create_dir_all(root.join("tables")).unwrap();
    let main = root.join("tables/wubi86.dict");
    fs::write(&main, "a\t甲\t10\na\t乙\t8\n").unwrap();
    fs::write(
        root.join("tables/user.dict"),
        format!("# mywubi-user-dict version=2\na\t甲\t{manual}\n"),
    )
    .unwrap();
    let path = root.join("config.toml");
    let mut cfg = Config::default();
    cfg.dictionary.enable_user_dict = true;
    cfg.frequency.rank = true;
    cfg.save(&path).unwrap();
    let freq = frequency::store_path(&path, &main).unwrap();
    fs::create_dir_all(freq.parent().unwrap()).unwrap();
    fs::write(
        &freq,
        json!({"id":id,"counts":{"a":{"乙":n}},"scales":{"a":2}}).to_string(),
    )
    .unwrap();
    (path, freq)
}
fn export(path: &Path, file: &Path, selected: &BTreeSet<String>) {
    execute(
        path,
        Request::Export {
            file: file.into(),
            selected: selected.clone(),
        },
    )
    .unwrap();
}
fn restore(
    path: &Path,
    file: &Path,
    options: &Options,
    revision: Option<String>,
) -> anyhow::Result<Value> {
    execute(
        path,
        Request::Restore {
            file: file.into(),
            options: options.clone(),
            revision,
        },
    )
}
fn apply(path: &Path, file: &Path, opts: &Options) -> Value {
    let preview = restore(path, file, opts, None).unwrap();
    restore(
        path,
        file,
        opts,
        Some(preview["revision"].as_str().unwrap().into()),
    )
    .unwrap()
}
fn materialize(path: &Path) {
    let preview = frequency::materialize(path, None).unwrap();
    frequency::materialize(path, Some(&preview.version)).unwrap();
}

#[test]
fn moving_equal_weight_candidates_round_trips_the_tie_order() {
    use core_engine::{
        runtime::{LoadPolicy, RuntimeBuilder},
        session::{HostContext, HostOutcome, Session},
        Action, BehaviorProfile, Dictionary,
    };
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (src, _) = setup(a.path(), "a", 0, 0);
    let (dst, _) = setup(b.path(), "b", 0, 0);
    for dir in [a.path(), b.path()] {
        fs::write(dir.join("tables/wubi86.dict"), "a\t甲\t8\na\t乙\t8\n").unwrap();
    }
    let main = a.path().join("tables/wubi86.dict");
    let dict = Dictionary::load(&main).unwrap();
    let rows = dict.exact("a");
    let first = rows[1].word.clone();
    let mut user =
        UserDictionary::for_edit(&a.path().join("tables/user.dict"), Some(&main)).unwrap();
    user.move_to_rank(&dict, "a", &first, 1).unwrap();
    let opts = Options {
        selected: ["manual".into()].into(),
        ..Default::default()
    };
    let file = b.path().join("rank.mwb");
    export(&src, &file, &opts.selected);
    apply(&dst, &file, &opts);
    let runtime = RuntimeBuilder::build(
        dst.clone(),
        Config::load(&dst).unwrap(),
        BehaviorProfile::TouchV1,
        LoadPolicy::Reload,
    )
    .unwrap();
    let mut session = Session::new(&runtime, BehaviorProfile::TouchV1, HostContext::default());
    let edit = session.prepare(Action::InputCode('a')).unwrap();
    session.acknowledge(edit.token, HostOutcome::Applied);
    assert_eq!(session.candidate_window(0, 3).candidates[0].text, first);
}

#[test]
fn three_confirmed_pc_selections_after_import_return_to_phone_once() {
    use core_engine::{
        runtime::{LoadPolicy, RuntimeBuilder},
        session::{HostContext, HostOutcome, Session},
        Action, BehaviorProfile,
    };
    let phone = tempfile::tempdir().unwrap();
    let pc = tempfile::tempdir().unwrap();
    let (src, phone_stats) = setup(phone.path(), "phone", 10, 0);
    let (dst, pc_stats) = setup(pc.path(), "pc", 0, 0);
    fs::remove_file(&pc_stats).unwrap();
    let mut cfg = Config::load(&dst).unwrap();
    cfg.frequency.record = true;
    cfg.basic.auto_commit_unique = false;
    cfg.save(&dst).unwrap();
    materialize(&src);
    let file = phone.path().join("roundtrip.mwb");
    let opts = Options {
        selected: ["learning".into()].into(),
        ..Default::default()
    };
    export(&src, &file, &opts.selected);
    apply(&dst, &file, &opts);
    let runtime = RuntimeBuilder::build(
        dst.clone(),
        cfg,
        BehaviorProfile::TouchV1,
        LoadPolicy::Reload,
    )
    .unwrap();
    let mut session = Session::new(&runtime, BehaviorProfile::TouchV1, HostContext::default());
    let observe = |left: &str| core_engine::personal::Context {
        left: Some(left.into()),
        right: Some("尾".into()),
        selected: Some(String::new()),
        ..Default::default()
    };
    session.observe_frequency(observe(""));
    let mut text = String::new();
    for _ in 0..3 {
        let edit = session.prepare(Action::InputCode('a')).unwrap();
        session.acknowledge(edit.token, HostOutcome::Applied);
        let window = session.candidate_window(0, 4);
        assert_eq!(
            window
                .candidates
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>(),
            ["乙", "甲"]
        );
        let edit = session
            .prepare(Action::SelectCandidate(
                window.query_revision,
                window.candidates[0].id,
            ))
            .unwrap();
        session.acknowledge(edit.token, HostOutcome::Applied);
        text.push('乙');
        session.observe_frequency(observe(&text));
    }
    assert_eq!(
        frequency::statistics(&pc_stats).unwrap().counts["a"]["乙"],
        13
    );
    materialize(&dst);
    export(&dst, &file, &opts.selected);
    apply(&src, &file, &opts);
    apply(&src, &file, &opts);
    assert_eq!(
        frequency::statistics(&phone_stats).unwrap().counts["a"]["乙"],
        13
    );
    assert_eq!(frequency::materialize(&src, None).unwrap().count, 0);
}

#[test]
fn independent_counts_and_materialized_points_survive_round_trip() {
    let phone = tempfile::tempdir().unwrap();
    let pc = tempfile::tempdir().unwrap();
    let (a, fa) = setup(phone.path(), "phone", 10, -7);
    let (b, fb) = setup(pc.path(), "pc", 3, 5);
    materialize(&a);
    materialize(&b);
    let selected = BTreeSet::from(["manual".into(), "learning".into()]);
    let mut opts = Options {
        selected: selected.clone(),
        ..Default::default()
    };
    let file = pc.path().join("backup.mwb");
    export(&a, &file, &selected);
    let preview = restore(&b, &file, &opts, None).unwrap();
    assert_eq!(
        preview["conflicts"][0]["local"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .next(),
        Some("+5")
    );
    assert_eq!(
        preview["conflicts"][0]["remote"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .next(),
        Some("-7")
    );
    apply(&b, &file, &opts);
    assert_eq!(frequency::statistics(&fb).unwrap().counts["a"]["乙"], 13);
    let weights = |dir: &Path| {
        UserDictionary::load(dir.join("tables/user.dict"))
            .unwrap()
            .entries()
            .iter()
            .map(|r| (r.word.clone(), r.weight))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(weights(pc.path())["乙"], 26);
    assert_eq!(weights(pc.path())["甲"], 5);
    opts.choices.insert(
        preview["conflicts"][0]["key"].as_str().unwrap().into(),
        true,
    );
    apply(&b, &file, &opts);
    assert_eq!(weights(pc.path())["甲"], -7);
    export(&b, &file, &selected);
    opts.modes.insert("manual".into(), Mode::Skip);
    for _ in 0..2 {
        apply(&a, &file, &opts);
        assert_eq!(frequency::statistics(&fa).unwrap().counts["a"]["乙"], 13);
        assert_eq!(weights(phone.path())["乙"], 26);
        assert_eq!(frequency::materialize(&a, None).unwrap().count, 0);
    }
}

#[test]
fn overlapping_legacy_totals_require_an_explicit_choice() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (src, _) = setup(a.path(), "", 9, 0);
    let (dst, freq) = setup(b.path(), "local", 4, 0);
    let mut opts = Options {
        selected: ["learning".into()].into(),
        ..Default::default()
    };
    let file = b.path().join("legacy.mwb");
    export(&src, &file, &opts.selected);
    let preview = restore(&dst, &file, &opts, None).unwrap();
    assert_eq!(preview["conflicts"][0]["required"], true);
    assert!(restore(
        &dst,
        &file,
        &opts,
        Some(preview["revision"].as_str().unwrap().into())
    )
    .is_err());
    opts.choices.insert(
        preview["conflicts"][0]["key"].as_str().unwrap().into(),
        true,
    );
    apply(&dst, &file, &opts);
    assert_eq!(frequency::statistics(&freq).unwrap().counts["a"]["乙"], 9);
}

#[test]
fn explicit_empty_only_clears_confirmed_category_and_rejects_stale_preview() {
    let phone = tempfile::tempdir().unwrap();
    let pc = tempfile::tempdir().unwrap();
    let (src, _) = setup(phone.path(), "a", 1, 0);
    let (dst, freq) = setup(pc.path(), "b", 4, -3);
    let selected = BTreeSet::from(["manual".into()]);
    let file = pc.path().join("empty.mwb");
    export(&src, &file, &selected);
    let opts = Options {
        selected,
        modes: [("manual".into(), Mode::Replace)].into(),
        ..Default::default()
    };
    let old = fs::read(pc.path().join("tables/user.dict")).unwrap();
    let counts = fs::read(&freq).unwrap();
    let preview = restore(&dst, &file, &opts, None).unwrap();
    assert_eq!(preview["confirmation"], "确认清空本机手工调频");
    assert_eq!(preview["warnings"][0]["removed"], 1);
    assert_eq!(old, fs::read(pc.path().join("tables/user.dict")).unwrap());
    fs::write(
        pc.path().join("tables/user.dict"),
        "# mywubi-user-dict version=2\na\t甲\t-4\n",
    )
    .unwrap();
    assert!(restore(
        &dst,
        &file,
        &opts,
        Some(preview["revision"].as_str().unwrap().into())
    )
    .is_err());
    apply(&dst, &file, &opts);
    assert!(UserDictionary::load(pc.path().join("tables/user.dict"))
        .unwrap()
        .entries()
        .is_empty());
    assert_eq!(counts, fs::read(freq).unwrap());
    let absent = Options {
        selected: ["learning".into()].into(),
        modes: [("learning".into(), Mode::Replace)].into(),
        ..Default::default()
    };
    assert!(restore(&dst, &file, &absent, None).is_err());
}
