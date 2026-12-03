use core_engine::Config;
use personal_input::backup::{execute, Request};
use serde_json::Value;
use std::{collections::BTreeSet, fs, io::Read, path::Path};

fn setup(root: &Path) -> std::path::PathBuf {
    fs::create_dir_all(root.join("tables")).unwrap();
    fs::write(root.join("tables/wubi86.dict"), "a\t甲\t10\n").unwrap();
    let path = root.join("config.toml");
    Config::default().save(&path).unwrap();
    path
}

fn selected(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

#[test]
fn words_only_package_excludes_adjustments_and_distinguishes_empty_from_absent() {
    let dir = tempfile::tempdir().unwrap();
    let path = setup(dir.path());
    let file = dir.path().join("test.mwb");
    let export = || {
        execute(
            &path,
            Request::Export {
                file: file.clone(),
                selected: selected(&["words"]),
            },
        )
        .unwrap()
    };
    let result = export();
    assert_eq!(result["items"][0]["count"], 0);
    fs::write(
        dir.path().join("tables/user.dict"),
        "# mywubi-user-dict version=2\na\t甲\t-5\nb\t新词\t123\n",
    )
    .unwrap();
    export();
    let read = execute(&path, Request::Inspect { file: file.clone() }).unwrap();
    assert_eq!(read["items"].as_array().unwrap().len(), 1);
    assert_eq!(read["items"][0]["count"], 1);
    let mut zip = zip::ZipArchive::new(fs::File::open(file).unwrap()).unwrap();
    assert_eq!(zip.len(), 2);
    let mut data = String::new();
    zip.by_name("data/0")
        .unwrap()
        .read_to_string(&mut data)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&data).unwrap(),
        serde_json::json!([["b", "新词"]])
    );
}
