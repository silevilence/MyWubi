use core_engine::Config;
use settings::{
    automation::{self, Action, Application, Request},
    skin_editor::SkinEditor,
    state::AppState,
};
use std::path::{Path, PathBuf};

fn fixture(root: &Path) -> PathBuf {
    let table = root.join("test.dict");
    std::fs::write(&table, "---\ndisplay_name: Test\ntype: shape\ncharset: abcdefghijklmnopqrstuvwxyz\nmax_code_len: 4\n---\na\t工\t1\n").unwrap();
    let mut config = Config::default();
    config.dictionary.system_table = table;
    config.dictionary.user_table = root.join("user.dict");
    assert!(core_engine::read_table(&config.dictionary.system_table).is_ok());
    let path = root.join("config.toml");
    config.save(&path).unwrap();
    path
}

#[test]
fn settings_actions_save_reload_and_preserve_navigation() {
    let directory = tempfile::tempdir().unwrap();
    let config = fixture(directory.path());
    let report = automation::execute(
        Request {
            config: config.clone(),
            actions: vec![
                Action::Navigate {
                    page: "appearance".into(),
                },
                Action::Set {
                    field: "basic.candidate_count".into(),
                    value: 7.into(),
                },
                Action::Save,
                Action::Reload { discard: false },
            ],
        },
        Application::Settings,
    );
    assert!(report.ok, "{:?}", report.error);
    assert_eq!(Config::load(&config).unwrap().basic.candidate_count, 7);
    assert_eq!(report.results.last().unwrap()["page"], "Appearance");
    assert_eq!(report.results.last().unwrap()["dirty"], false);
}

#[test]
fn invalid_values_and_unknown_fields_do_not_mutate_a_session() {
    let directory = tempfile::tempdir().unwrap();
    let config = fixture(directory.path());
    let mut state = AppState::load_isolated(config.clone());
    let before = std::fs::read(config).unwrap();
    assert!(automation::set_field(&mut state, "basic.candidate_count", 0.into()).is_err());
    assert!(automation::set_field(&mut state, "basic.candidate_typo", 5.into()).is_err());
    assert!(!state.has_unsaved_changes());
    assert_eq!(std::fs::read(&state.config_path).unwrap(), before);
}

#[test]
fn dirty_reload_requires_explicit_discard_and_keeps_page() {
    let directory = tempfile::tempdir().unwrap();
    let mut state = AppState::load_isolated(fixture(directory.path()));
    state.active_panel = settings::state::Panel::Dictionary;
    automation::set_field(&mut state, "basic.candidate_count", 9.into()).unwrap();
    assert!(state.reload(false).is_err());
    assert_eq!(state.config.basic.candidate_count, 9);
    state.reload(true).unwrap();
    assert!(!state.has_unsaved_changes());
    assert_eq!(state.active_panel, settings::state::Panel::Dictionary);
}

#[test]
fn another_process_change_cannot_be_overwritten_by_settings() {
    let directory = tempfile::tempdir().unwrap();
    let config = fixture(directory.path());
    let mut state = AppState::load_isolated(config.clone());
    automation::set_field(&mut state, "basic.candidate_count", 9.into()).unwrap();
    let mut external = Config::load(&config).unwrap();
    external.appearance.font_size = 22;
    external.save(&config).unwrap();
    assert!(!settings::save::save(&mut state));
    assert!(state.status_msg.as_ref().unwrap().contains("其他窗口"));
    assert_eq!(Config::load(&config).unwrap().appearance.font_size, 22);
    assert!(state.has_unsaved_changes());
}

#[test]
fn skin_edit_export_reopen_and_apply_preserve_other_settings() {
    let directory = tempfile::tempdir().unwrap();
    let config = fixture(directory.path());
    let output = directory.path().join("new.mywubi-skin");
    let mut editor = SkinEditor::default();
    editor.create("jade").unwrap();
    editor
        .set_parameter("windows", "jade", false, "font_size", 22.into())
        .unwrap();
    editor.export_file(&output).unwrap();
    assert!(!editor.is_dirty());
    let mut latest = Config::load(&config).unwrap();
    latest.basic.candidate_count = 8;
    latest.save(&config).unwrap();
    editor.apply(&config).unwrap();
    let saved = Config::load(&config).unwrap();
    assert_eq!(saved.basic.candidate_count, 8);
    assert_eq!(saved.skins.windows.selection.unwrap().component, "jade");
    let draft = core_engine::skin::editor::Draft::open(&output).unwrap();
    let file = std::str::from_utf8(&draft.package.files["windows/appearance.toml"]).unwrap();
    let appearance: core_engine::skin::parameters::Appearance = toml::from_str(file).unwrap();
    assert_eq!(
        appearance.variants["light"]["font_size"].as_integer(),
        Some(22)
    );
}

#[test]
fn skin_dirty_replacement_and_overwrite_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("skin.mywubi-skin");
    let mut editor = SkinEditor::default();
    editor.create("plain").unwrap();
    assert!(editor.create("jade").is_err());
    assert!(editor
        .set_parameter("windows", "plain", false, "font_size", 500.into())
        .is_err());
    editor.export_file(&output).unwrap();
    let original = std::fs::read(&output).unwrap();
    editor
        .set_parameter("windows", "plain", false, "font_size", 24.into())
        .unwrap();
    assert!(editor.export_file(&output).is_err());
    assert_eq!(std::fs::read(output).unwrap(), original);
}

#[test]
fn both_executables_support_file_automation_without_a_window() {
    let directory = tempfile::tempdir().unwrap();
    let config = fixture(directory.path());
    for (index, exe, actions) in [
        (
            0,
            env!("CARGO_BIN_EXE_settings"),
            serde_json::json!([{"action":"set","field":"appearance.font_size","value":20},{"action":"save"}]),
        ),
        (
            1,
            env!("CARGO_BIN_EXE_skin_editor"),
            serde_json::json!([{"action":"skin_new","preset":"contrast"},{"action":"skin_export","path":directory.path().join("cli.mywubi-skin")}]),
        ),
    ] {
        let request = directory.path().join(format!("request-{index}.json"));
        let report = directory.path().join(format!("report-{index}.json"));
        std::fs::write(
            &request,
            serde_json::to_vec(&serde_json::json!({"config":config,"actions":actions})).unwrap(),
        )
        .unwrap();
        let status = std::process::Command::new(exe)
            .arg("--automation")
            .arg(&request)
            .arg("--output")
            .arg(&report)
            .status()
            .unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap();
        assert!(status.success(), "{report}");
        assert_eq!(report["ok"], true);
    }
}

#[test]
fn actual_commit_dropdown_writes_selection_and_marks_dirty() {
    use eframe::egui::{self, epaint::Shape};
    let directory = tempfile::tempdir().unwrap();
    let mut state = AppState::load_isolated(fixture(directory.path()));
    let ctx = egui::Context::default();
    settings::ui_style::install(&ctx);
    settings::fonts::load_chinese_fonts(&ctx);
    let mut render = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| settings::panels::basic::show(ui, &mut state));
            },
        )
    };
    fn text_position(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing visible control: {label}"))
    }
    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }
    let _ = render(vec![]);
    let output = render(vec![]);
    let _ = render(click(text_position(&output, "空格首选上屏")));
    let opened = render(vec![]);
    let _ = render(click(text_position(&opened, "回车上屏")));
    assert_eq!(
        state.config.basic.commit_mode,
        core_engine::config::CommitMode::EnterCommit
    );
    assert!(state.has_unsaved_changes());
}

#[test]
fn unfinished_text_survives_frames_and_external_changes_refresh_it() {
    use eframe::egui;
    let ctx = egui::Context::default();
    let mut text = String::new();
    let mut edit_id = egui::Id::NULL;
    let mut render = |events, current| {
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (value, response) = settings::ui_style::text_buffer(ui, "color", current);
                    text = value;
                    edit_id = response.id;
                    response.request_focus();
                });
            },
        );
        text.clone()
    };
    render(vec![], "#FFFFFF");
    let edited = render(
        vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    ctrl: true,
                    command: true,
                    ..Default::default()
                },
            },
            egui::Event::Text("#1".into()),
        ],
        "#FFFFFF",
    );
    assert_eq!(edited, "#1");
    assert_eq!(render(vec![], "#FFFFFF"), "#1");
    assert_eq!(render(vec![], "#123456"), "#123456");
}

#[test]
fn settings_controls_select_temporary_tables_and_toggle_categories_independently() {
    use core_engine::expressions::ExpressionKind;
    use eframe::egui;
    use settings::state::Panel;
    let directory = tempfile::tempdir().unwrap();
    let path = fixture(directory.path());
    std::fs::write(
        directory.path().join("py.dict"),
        include_str!("../../../core_engine/tests/fixtures/temporary/pinyin.dict"),
    )
    .unwrap();
    std::fs::write(
        directory.path().join("en.dict"),
        include_str!("../../../core_engine/tests/fixtures/temporary/english.dict"),
    )
    .unwrap();
    let mut state = AppState::load_isolated(path);
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.0);
    let click = |state: &mut AppState, label: &str| click_setting(&ctx, state, label);
    state.active_panel = Panel::Dictionary;
    state.tables.editor.open = true;
    click(&mut state, "一次性临时输入（作为主码表时生效）");
    click(&mut state, "未选择拼音码表");
    click(&mut state, "（py.dict）");
    click(&mut state, "只输入英文原文");
    click(&mut state, "（en.dict）");
    assert_eq!(state.tables.editor.config.temporary.pinyin_table, "py.dict");
    assert_eq!(
        state.tables.editor.config.temporary.english_table,
        "en.dict"
    );
    assert!(state.tables.editor.is_dirty());

    state.active_panel = Panel::SpecialInput;
    // The loading row above the checkboxes disappears when the catalog is ready.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while settings_frame(&ctx, &mut state, vec![]).shapes.iter().any(
        |shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.job.text == "正在检查词库…"),
    ) {
        assert!(std::time::Instant::now() < deadline, "词库检查未完成");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for kind in ExpressionKind::ALL {
        let s = state.config.expressions.selection_mut(kind);
        s.append = kind == ExpressionKind::Emoji;
        s.search = false;
    }
    for (label, append, search) in [
        ("普通输入时全部追加", true, false),
        ("全部开放专用模式", true, true),
        ("普通输入时全部追加", false, true),
        ("全部开放专用模式", false, false),
    ] {
        click(&mut state, label);
        for kind in ExpressionKind::ALL {
            let s = state.config.expressions.selection(kind);
            assert_eq!((s.append, s.search), (append, search), "{kind:?}");
        }
    }
    assert!(state.dirty);
}

#[test]
fn frequency_controls_save_bayesian_options_without_enabling_recording() {
    use core_engine::frequency::{Algorithm, DictionaryMode, Speed};
    let directory = tempfile::tempdir().unwrap();
    let path = fixture(directory.path());
    let mut state = AppState::load_isolated(path.clone());
    state.active_panel = settings::state::Panel::Dictionary;
    let ctx = eframe::egui::Context::default();
    if !state.config.dictionary.enable_user_dict {
        click_setting(&ctx, &mut state, "启用用户词库功能");
    }
    click_setting(&ctx, &mut state, "按使用习惯调整候选顺序");
    let visible = |state: &mut AppState, text: &str| {
        settings_frame(&ctx, state, vec![]).shapes.iter().any(|shape|
            matches!(&shape.shape, eframe::egui::Shape::Text(t) if t.galley.job.text.contains(text)))
    };
    assert!(visible(&mut state, "按同码候选的分差加分"));
    assert!(!visible(&mut state, "贝叶斯调频"));
    assert!(!visible(&mut state, "适应速度"));
    for label in [
        "按分差加权",
        "贝叶斯调频",
        "标准",
        "慢",
        "调整码表初始顺序",
        "计入个人使用偏好",
    ] {
        click_setting(&ctx, &mut state, label);
    }
    assert!(visible(&mut state, "起初参考码表顺序"));
    assert!(!visible(&mut state, "按同码候选的分差加分"));
    assert!(settings::save::save(&mut state));
    let frequency = AppState::load_isolated(path).config.frequency;
    assert_eq!(frequency.algorithm, Algorithm::Bayesian);
    assert_eq!(frequency.speed, Speed::Slow);
    assert_eq!(frequency.dictionary_mode, DictionaryMode::Preference);
    assert!(frequency.rank);
    assert!(!frequency.record);
}

fn settings_frame(
    ctx: &eframe::egui::Context,
    state: &mut AppState,
    events: Vec<eframe::egui::Event>,
) -> eframe::egui::FullOutput {
    use eframe::egui::{self, Pos2, RawInput};
    ctx.run(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(1500.0, 1200.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| settings::panels::show_active(ui, state));
        },
    )
}

fn click_setting(ctx: &eframe::egui::Context, state: &mut AppState, label: &str) {
    use eframe::egui::{self, Event};
    settings_frame(ctx, state, vec![]);
    let output = settings_frame(ctx, state, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text.contains(label) => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing control {label}"));
    for pressed in [true, false] {
        settings_frame(
            ctx,
            state,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Default::default(),
                },
            ],
        );
    }
}

#[test]
fn punctuation_editor_cancels_edits_and_persists_only_confirmed_rows() {
    use core_engine::config::CharacterWidth;
    let root = tempfile::tempdir().unwrap();
    let path = fixture(root.path());
    let mut state = AppState::load_isolated(path.clone());
    let ctx = eframe::egui::Context::default();
    let click = |state: &mut AppState, label| click_setting(&ctx, state, label);
    click(&mut state, "自定义标点");
    click(&mut state, "使用成对引号");
    click(&mut state, "取消");
    assert!(!state.has_unsaved_changes());
    click(&mut state, "自定义标点");
    click(&mut state, "使用成对引号");
    click(&mut state, "恢复本项");
    click(&mut state, "确定");
    assert!(!state.has_unsaved_changes());
    let saved = Config::load(&path).unwrap().basic.punctuation;
    assert_eq!(saved.output('\'', false, CharacterWidth::Half), Some("’"));
    assert_eq!(saved.output('"', false, CharacterWidth::Full), Some("“"));
    click(&mut state, "自定义标点");
    click(&mut state, "恢复全部默认");
    click(&mut state, "确定");
    assert!(!state.has_unsaved_changes());
    let reset = Config::load(path).unwrap().basic.punctuation;
    assert_eq!(reset.output('"', false, CharacterWidth::Full), Some("”"));
}

#[test]
fn punctuation_fields_remain_editable_at_minimum_window_size_and_high_dpi() {
    use core_engine::config::CharacterWidth;
    use eframe::egui::{self, Event, Key, Modifiers};
    let root = tempfile::tempdir().unwrap();
    let path = fixture(root.path());
    let mut state = AppState::load_isolated(path.clone());
    let ctx = egui::Context::default();
    click_setting(&ctx, &mut state, "自定义标点");
    settings::fonts::load_chinese_fonts(&ctx);
    settings::ui_style::install(&ctx);
    let mut render = |scale, events| {
        let mut input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(820.0, 620.0),
            )),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none().inner_margin(24.0))
                .show(ctx, |ui| settings::panels::show_active(ui, &mut state));
        })
    };
    let center = |frame: &egui::FullOutput, label: &str| {
        frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => {
                    let bounds = t.visual_bounding_rect();
                    assert!(
                        s.clip_rect.contains_rect(bounds),
                        "clipped {label} {bounds:?} {:?}",
                        s.clip_rect
                    );
                    Some(bounds.center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    for scale in [1.0, 1.5, 2.0] {
        render(scale, vec![]);
        let view = render(scale, vec![]);
        for label in [
            "名称",
            "按键",
            "中文半角",
            "中文全角",
            "恢复本项",
            "恢复全部默认",
            "使用成对引号",
            "取消",
            "确定并保存",
        ] {
            center(&view, label);
        }
    }
    for (column, replacement) in [("中文半角", "——"), ("中文全角", "『")] {
        let view = render(2.0, vec![]);
        let pos = egui::pos2(center(&view, column).x, center(&view, "' 第一次").y);
        for pressed in [true, false] {
            render(
                2.0,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        render(
            2.0,
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                },
                Event::Paste(replacement.to_owned()),
            ],
        );
    }
    click_setting(&ctx, &mut state, "确定并保存");
    let saved = Config::load(path).unwrap().basic.punctuation;
    assert_eq!(saved.output('\'', false, CharacterWidth::Half), Some("——"));
    assert_eq!(saved.output('\'', false, CharacterWidth::Full), Some("『"));
}

#[test]
fn backup_panel_keeps_private_data_unselected_until_checked() {
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::load_isolated(fixture(root.path()));
    state.active_panel = automation::panel("backup").unwrap();
    let ctx = eframe::egui::Context::default();
    click_setting(&ctx, &mut state, "选择本机备份项目");
    let visible = |state: &mut AppState, label: &str| {
        settings_frame(&ctx,state,vec![]).shapes.iter().any(|s|
            matches!(&s.shape,eframe::egui::Shape::Text(t) if t.galley.job.text.contains(label)))
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !visible(&mut state, "已选 0 项") {
        assert!(std::time::Instant::now() < deadline, "备份清单未就绪");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    click_setting(&ctx, &mut state, "自造词（");
    assert!(visible(&mut state, "已选 1 项"));
    click_setting(&ctx, &mut state, "自造词（");
    assert!(visible(&mut state, "已选 0 项"));
}

#[test]
fn appearance_deletes_only_the_confirmed_version_and_refreshes_the_list() {
    use core_engine::skin::{archive, parameters, preferences::Selection, runtime};
    use eframe::egui;
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(dir.path());
    let store = runtime::store_path(&path);
    let mut skin = parameters::builtin_package("jade").unwrap();
    skin.metadata.id = "test.workshop".into();
    skin.metadata.name = "测试工坊".into();
    skin.metadata.version = "1.1.3".into();
    let old = archive::install_package(&store, &skin).unwrap().path;
    skin.metadata.version = "1.1.4".into();
    let current = archive::install_package(&store, &skin).unwrap().path;
    let mut cfg = Config::load(&path).unwrap();
    cfg.skins.windows.selection = Some(Selection {
        id: skin.metadata.id,
        version: skin.metadata.version,
        component: "jade".into(),
    });
    cfg.save(&path).unwrap();
    let saved = std::fs::read(&path).unwrap();
    let mut state = AppState::load_isolated(path.clone());
    state.active_panel = settings::state::Panel::Appearance;
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.0);
    let click = |state: &mut AppState, label: &str| click_setting(&ctx, state, label);
    click(&mut state, "管理已安装皮肤");
    click(&mut state, "删除…");
    click(&mut state, "取消");
    assert!(old.is_file());
    // A pending choice must be protected, and the saved active skin is still protected by the core.
    state
        .config
        .skins
        .windows
        .selection
        .as_mut()
        .unwrap()
        .version = "1.1.3".into();
    click(&mut state, "删除…");
    click(&mut state, "确认删除");
    assert!(state.status_msg.as_deref().unwrap().contains("正在使用"));
    assert!(current.is_file() && old.is_file());
    state.config.skins.windows.selection = cfg.skins.windows.selection;
    click(&mut state, "删除…");
    click(&mut state, "确认删除");
    assert!(!old.exists() && current.is_file());
    assert_eq!(std::fs::read(path).unwrap(), saved);
    let frame = settings_frame(&ctx, &mut state, vec![]);
    let has_label = |label| {
        frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.job.text.contains(label)))
    };
    assert!(has_label("测试工坊 · 1.1.4") && has_label("已选用"));
    assert!(!has_label("测试工坊 · 1.1.3") && !has_label("删除…"));
}
