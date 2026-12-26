use core_engine::{config::Hotkey, Dictionary, TemporaryTables};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_BUNDLE: AtomicU64 = AtomicU64::new(0);

struct Bundle(PathBuf);

#[test]
fn menu_pinyin_respects_custom_trigger_settings_and_table_availability() {
    use core_engine::{runtime::RuntimeSnapshot, Config, InputEvent as Key, InputMode};
    let bundle = Bundle::new();
    bundle.write(
        "main.dict",
        "---\ntemporary:\n  key: '/'\n  pinyin_table: py.dict\n---\na\t主\n",
    );
    let open = |settings: &str| {
        let mut config = Config::from_str(settings).unwrap();
        config.dictionary.system_table = "main.dict".into();
        config.dictionary.enable_user_dict = false;
        let mut sm = RuntimeSnapshot::initial_from_config(bundle.0.join("config.toml"), config)
            .unwrap()
            .state_machine();
        sm.handle(Key::Char('/'));
        sm.handle(Key::Char('n'));
        sm
    };
    assert_eq!(open("").mode(), InputMode::Menu);
    bundle.write("py.dict", "---\ntype: pinyin\n---\nni\t你\n");
    assert_eq!(open("").candidates(), ["你"]);
    let mut sm = open("[basic]\nmenu_pinyin = false");
    assert_eq!(sm.mode(), InputMode::Menu);
    assert!(sm.spelling().is_empty());
    sm.handle(Key::Char('1'));
    sm.handle(Key::Char('n'));
    assert_eq!(sm.candidates(), ["你"]);
}

#[test]
fn capability_loading_does_not_require_desktop_entry_or_hotkeys() {
    let bundle = Bundle::new();
    bundle.write(
        "main.dict",
        "---\ntemporary:\n  pinyin_table: py.dict\n---\na\t主\n",
    );
    bundle.write("py.dict", "---\ntype: pinyin\n---\nni\t你\n");
    let path = bundle.0.join("main.dict");
    let main = Dictionary::load(&path).unwrap();
    assert!(TemporaryTables::load(&main, &path, &Hotkey::default())
        .pinyin
        .is_none());
    assert!(TemporaryTables::load_for_profile(
        &main,
        &path,
        &Hotkey::default(),
        core_engine::BehaviorProfile::TouchV1
    )
    .pinyin
    .is_some());
}
#[test]
fn staged_startup_serves_main_before_reading_auxiliary_tables() {
    use core_engine::{
        runtime::{LoadPolicy, RuntimeBuilder},
        BehaviorProfile, Config,
    };
    let bundle = Bundle::new();
    bundle.write("main.dict", "---\ntemporary:\n  key: '`'\n  pinyin_table: py.dict\n  reverse_lookup: true\n---\na\t主\n");
    let mut config = Config::default();
    config.dictionary.system_table = "main.dict".into();
    config.dictionary.enable_user_dict = false;
    config.prediction.enabled = true;
    let (base, system) = RuntimeBuilder::build_with_system(
        bundle.0.join("config.toml"),
        config,
        BehaviorProfile::LegacyV1,
        LoadPolicy::StartupMain,
    )
    .unwrap();
    assert!(base.temporary.pinyin.is_none() && base.temporary.reverse.is_none());
    assert!(base.temporary.load_errors.is_empty());
    assert!(base.dict.prediction_for_input().is_none());
    assert!(base.dependencies().contains(&bundle.0.join("py.dict")));
    bundle.write("py.dict", "---\ntype: pinyin\n---\nni\t你\n");
    let complete = base.with_background_resources(&system, BehaviorProfile::LegacyV1);
    assert!(std::sync::Arc::ptr_eq(&base.dict, &complete.dict));
    assert!(complete.temporary.pinyin.is_some() && complete.temporary.reverse.is_some());
    assert!(complete.revision > base.revision);
    assert!(complete.dict.prediction_for_input().is_some());
}

impl Bundle {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "mywubi-aux-{}-{}-{}",
            std::process::id(),
            NEXT_BUNDLE.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
    fn write(&self, name: &str, contents: &str) {
        std::fs::write(self.0.join(name), contents).unwrap();
    }
}
impl Drop for Bundle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn missing_corrupt_and_restored_auxiliary_tables_leave_main_usable() {
    let bundle = Bundle::new();
    bundle.write("main.dict", "---\ntemporary:\n  key: '`'\n  pinyin_table: py.dict\n  reverse_lookup: true\n---\na\t你好\n");
    let main_path = bundle.0.join("main.dict");
    let main = Dictionary::load(&main_path).unwrap();
    let load = || TemporaryTables::load(&main, &main_path, &Hotkey::default());
    let missing = load();
    assert_eq!(missing.paths, [bundle.0.join("py.dict")]);
    assert_eq!(missing.load_errors.len(), 1);
    assert!(missing.english_error.is_none());
    assert_eq!(main.exact("a")[0].word, "你好");
    bundle.write("py.dict", "bad file");
    assert!(!load().load_errors.is_empty());
    // The auxiliary points back to main; this must never recursively load.
    bundle.write("py.dict", "---\ntype: pinyin\nmax_code_len: 64\ntemporary:\n  key: '`'\n  pinyin_table: main.dict\n---\nni'hao\t你好\n");
    let valid = load();
    assert!(valid.load_errors.is_empty());
    assert!(valid.pinyin.is_some());
    assert_eq!(valid.reverse.unwrap().codes("你好"), ["a"]);
    std::fs::remove_file(bundle.0.join("py.dict")).unwrap();
    assert!(!load().load_errors.is_empty());
}

#[test]
fn absolute_english_reference_and_relocated_bundle_load_correctly() {
    let bundle = Bundle::new();
    let external = Bundle::new();
    external.write("en.dict", "brb\tbe right back\n");
    bundle.write("py.dict", "---\ntype: pinyin\n---\nni\t你\n");
    let main_text = format!(
        "---\ntemporary:\n  key: '`'\n  pinyin_table: py.dict\n  english_table: '{}'\n---\na\t主\n",
        external.0.join("en.dict").display()
    );
    bundle.write("main.dict", &main_text);
    let main = Dictionary::load(bundle.0.join("main.dict")).unwrap();
    let load = TemporaryTables::load(&main, &bundle.0.join("main.dict"), &Hotkey::default());
    assert!(load.load_errors.is_empty());
    assert_eq!(load.english.unwrap().exact("brb")[0].word, "be right back");
    let moved = Bundle::new();
    std::fs::copy(bundle.0.join("py.dict"), moved.0.join("py.dict")).unwrap();
    moved.write("main.dict", &main_text);
    let moved_main = Dictionary::load(moved.0.join("main.dict")).unwrap();
    assert!(
        TemporaryTables::load(&moved_main, &moved.0.join("main.dict"), &Hotkey::default())
            .load_errors
            .is_empty()
    );
}
