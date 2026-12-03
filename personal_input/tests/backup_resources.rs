use core_engine::Config;
use personal_input::backup::{execute, Options, Request};
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path};

fn setup(root: &Path, word: &str) -> std::path::PathBuf {
    fs::create_dir_all(root.join("tables")).unwrap();
    fs::write(root.join("tables/wubi86.dict"), format!("a\t{word}\t10\n")).unwrap();
    let path = root.join("config.toml");
    Config::default().save(&path).unwrap();
    path
}
fn ids(list: &Value, kinds: &[&str]) -> BTreeSet<String> {
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| kinds.contains(&i["kind"].as_str().unwrap()))
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn damaged_selected_payload_is_rejected_before_any_target_changes() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let src = setup(a.path(), "甲");
    let dst = setup(b.path(), "乙");
    fs::write(
        a.path().join("tables/user.dict"),
        "# mywubi-user-dict version=2\nb\tnew-word\t12\n",
    )
    .unwrap();
    let file = a.path().join("corrupt.mwb");
    let selected = ids(&execute(&src, Request::List).unwrap(), &["table", "words"]);
    execute(
        &src,
        Request::Export {
            file: file.clone(),
            selected: selected.clone(),
        },
    )
    .unwrap();
    let mut raw = fs::read(&file).unwrap();
    let offset = raw.windows(8).position(|s| s == b"new-word").unwrap();
    raw[offset] = b'X';
    fs::write(&file, raw).unwrap();
    let old = fs::read(&dst).unwrap();
    assert!(execute(
        &dst,
        Request::Restore {
            file,
            options: Options {
                selected,
                ..Default::default()
            },
            revision: None
        }
    )
    .is_err());
    assert_eq!(fs::read(dst).unwrap(), old);
    assert_eq!(fs::read_dir(b.path().join("tables")).unwrap().count(), 1);
}

#[test]
fn importing_only_words_keeps_local_weight_configuration_and_layout() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let src = setup(a.path(), "甲");
    let dst = setup(b.path(), "甲");
    fs::write(
        a.path().join("tables/user.dict"),
        "# mywubi-user-dict version=2\nb\t造词\t99\n",
    )
    .unwrap();
    fs::write(
        b.path().join("tables/user.dict"),
        "# mywubi-user-dict version=2\na\t甲\t-3\n",
    )
    .unwrap();
    let config = fs::read(&dst).unwrap();
    let file = a.path().join("backup.mwb");
    let selected = BTreeSet::from(["words".into(), "layout".into()]);
    execute(
        &src,
        Request::Export {
            file: file.clone(),
            selected: selected.clone(),
        },
    )
    .unwrap();
    let options = Options {
        selected,
        ..Default::default()
    };
    let preview = execute(
        &dst,
        Request::Restore {
            file: file.clone(),
            options: options.clone(),
            revision: None,
        },
    )
    .unwrap();
    assert!(preview["lines"].to_string().contains("新增 1"));
    assert!(preview["lines"].to_string().contains("仅适用于 Android"));
    execute(
        &dst,
        Request::Restore {
            file,
            options,
            revision: Some(preview["revision"].as_str().unwrap().into()),
        },
    )
    .unwrap();
    let user = core_engine::UserDictionary::load(b.path().join("tables/user.dict")).unwrap();
    assert_eq!(
        user.entries()
            .iter()
            .map(|e| (&*e.word, e.weight))
            .collect::<Vec<_>>(),
        [("甲", -3), ("造词", 0)]
    );
    assert_eq!(fs::read(dst).unwrap(), config);
}
#[test]
fn copy_conflict_preview_activation_and_missing_reference() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let src = setup(a.path(), "甲");
    let dst = setup(b.path(), "乙");
    let all = execute(&src, Request::List).unwrap();
    let tables = ids(&all, &["table"]);
    let key = tables.first().unwrap().clone();
    let settings = "settings-dictionary".to_owned();
    let mut selected = tables.clone();
    selected.insert(settings.clone());
    let file = a.path().join("test.mwb");
    execute(
        &src,
        Request::Export {
            file: file.clone(),
            selected,
        },
    )
    .unwrap();
    let restore = |options: Options, revision: Option<String>| {
        execute(
            &dst,
            Request::Restore {
                file: file.clone(),
                options,
                revision,
            },
        )
        .unwrap()
    };
    let opts = Options {
        selected: [settings].into(),
        ..Default::default()
    };
    assert!(restore(opts, None)["lines"]
        .to_string()
        .contains("保留本机主表"));
    let opts = Options {
        selected: tables.clone(),
        ..Default::default()
    };
    let preview = restore(opts.clone(), None);
    let applied = restore(opts, Some(preview["revision"].as_str().unwrap().into()));
    assert_eq!(preview, applied);
    assert_eq!(
        Config::load(&dst).unwrap().dictionary.system_table,
        Path::new("tables/wubi86.dict")
    );
    assert_eq!(
        fs::read_to_string(b.path().join("tables/wubi86.dict")).unwrap(),
        "a\t乙\t10\n"
    );
    let opts = Options {
        selected: tables,
        activate: Some(key),
        ..Default::default()
    };
    let preview = restore(opts.clone(), None);
    assert!(preview["lines"].to_string().contains("复用"));
    restore(opts, Some(preview["revision"].as_str().unwrap().into()));
    let active = Config::load(&dst).unwrap().dictionary.system_table;
    assert_eq!(
        fs::read_to_string(b.path().join(active)).unwrap(),
        "a\t甲\t10\n"
    );
}
