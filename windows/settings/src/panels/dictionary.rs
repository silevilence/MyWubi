//! 码表与词库面板。

use crate::state::{AppState, FilePickTarget, PickRequest};
use core_engine::{Entry, UserDictionary};
use eframe::egui::{self, Ui};
use std::path::{Path, PathBuf};

fn frequency_choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    current: &mut T,
    choices: &[(T, &str)],
) {
    ui.horizontal_wrapped(|ui| {
        let caption = ui.label(label);
        let selected = choices.iter().find(|(value, _)| value == current);
        egui::ComboBox::from_id_source(label)
            .selected_text(selected.map_or("", |(_, name)| *name))
            .height(224.0)
            .show_ui(ui, |ui| {
                for &(value, name) in choices {
                    ui.selectable_value(current, value, name);
                }
            })
            .response
            .labelled_by(caption.id);
    });
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    crate::ui_style::heading(ui, "码表与词库", "选择输入码表，维护词条与自造词。");

    crate::ui_style::card(ui, "系统码表", |ui| {
        // ── 码表目录 ──
        ui.horizontal_wrapped(|ui| {
            ui.label("码表目录:");
            let current = state.tables.directory().display().to_string();
            let (text, response) = crate::ui_style::text_buffer(ui, "table-directory", &current);
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let directory = PathBuf::from(&text);
                if directory.is_dir() {
                    state.browse_tables(directory);
                } else {
                    state.status_msg = Some("[ERR] 目录不存在，请检查路径。".into());
                }
            }
            if ui.button("打开目录").clicked() {
                let directory = state.tables.directory();
                if directory.is_dir() {
                    if let Err(error) = std::process::Command::new("explorer.exe")
                        .arg(directory)
                        .spawn()
                    {
                        state.status_msg =
                            Some(format!("[ERR] 无法打开 {}：{error}", directory.display()));
                    }
                } else {
                    state.status_msg = Some(format!("[ERR] 目录不存在：{}", directory.display()));
                }
            }
            if !response.has_focus() && text == current {
                ui.ctx().data_mut(|d| {
                    d.remove::<(String, String)>(ui.make_persistent_id("table-directory"))
                });
            }
            if ui.button("浏览…").clicked() && state.pending_pick.is_none() {
                let (tx, rx) = std::sync::mpsc::channel();
                let start_dir = if state.tables.directory().exists() {
                    state.tables.directory().to_path_buf()
                } else {
                    state
                        .config_path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .to_path_buf()
                };
                std::thread::spawn(move || {
                    let _ = tx.send(
                        rfd::FileDialog::new()
                            .set_directory(&start_dir)
                            .pick_folder(),
                    );
                });
                state.pending_pick = Some(PickRequest {
                    target: FilePickTarget::SystemTableDir,
                    rx,
                });
            }
        });

        // ── 码表文件选择 ──
        if !state.tables.tables().is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("使用码表:");
                let current = state.tables.editor.path();
                let current_idx = state.tables.tables().iter().position(|name| {
                    state.tables.directory().join(name) == current
                        && state.tables.editor.load_error.is_none()
                });
                let mut selected = None;
                egui::ComboBox::from_id_source("table_select")
                    .selected_text(
                        current_idx
                            .map(|i| state.tables.label(&state.tables.tables()[i]))
                            .unwrap_or("请选择码表"),
                    )
                    .show_ui(ui, |ui| {
                        for (i, name) in state.tables.tables().iter().enumerate() {
                            if ui
                                .selectable_label(current_idx == Some(i), state.tables.label(name))
                                .on_hover_text(name)
                                .clicked()
                            {
                                selected = Some(state.tables.directory().join(name));
                            }
                        }
                    });
                if let Some(path) = selected {
                    state.select_table(path);
                }
            });
        } else {
            ui.label("（目录下未找到 .dict 码表文件）");
            ui.add_space(4.0);
        }

        // ── 初始化码表：从 exe 同目录 tables/ 复制模板 ──
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(state.pending_pick.is_none(), egui::Button::new("导入码表…"))
                .clicked()
            {
                let path = state.tables.editor.path().to_owned();
                start_dictionary_pick(state, FilePickTarget::SystemTableImport, &path);
            }
            if ui.button("补全内置码表").clicked() {
                init_tables(state);
            }
            ui.label("添加缺少的内置码表，保留已有文件");
        });

        ui.horizontal_wrapped(|ui| {
            if ui.button("管理当前码表…").clicked() {
                state.tables.editor.open = true;
            }
            ui.label(format!(
                "当前码表共 {} 条",
                state.tables.editor.entries.len()
            ));
        });

        ui.separator();
    });
    crate::ui_style::card(ui, "用户词库", |ui| {
        // ── 用户词库路径 ──
        let base_dir = state
            .config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        path_row(ui, state, &base_dir);

        ui.separator();

        ui.horizontal_wrapped(|ui| {
            let mut exact = state.config.dictionary.enable_exact_match;
            if ui.checkbox(&mut exact, "启用精确匹配优先").changed() {
                state.config.dictionary.enable_exact_match = exact;
                state.mark_dirty();
            }
        });

        ui.horizontal_wrapped(|ui| {
            let mut fuzzy = state.config.dictionary.enable_fuzzy;
            if ui.checkbox(&mut fuzzy, "启用模糊音").changed() {
                state.config.dictionary.enable_fuzzy = fuzzy;
                state.mark_dirty();
            }
        });

        ui.separator();

        ui.horizontal_wrapped(|ui| {
            let mut user_dict = state.config.dictionary.enable_user_dict;
            if ui.checkbox(&mut user_dict, "启用用户词库功能").changed() {
                state.config.dictionary.enable_user_dict = user_dict;
                state.mark_dirty();
            }
        });

        if ui
            .checkbox(&mut state.config.frequency.record, "记录有效选词次数")
            .changed()
        {
            state.mark_dirty();
        }
        if ui
            .checkbox(&mut state.config.frequency.rank, "按使用习惯调整候选顺序")
            .changed()
        {
            state.mark_dirty();
        }

        if state.config.frequency.rank {
            use core_engine::frequency::{Algorithm, DictionaryMode, Speed};
            let freq = &mut state.config.frequency;
            let previous = freq.clone();
            frequency_choice(
                ui,
                "词频算法",
                &mut freq.algorithm,
                &[
                    (Algorithm::GapWeighted, "按分差加权"),
                    (Algorithm::Bayesian, "贝叶斯调频"),
                ],
            );
            ui.small(match freq.algorithm {
                Algorithm::GapWeighted => "按同码候选的分差加分，每选一次加分相同。",
                Algorithm::Bayesian => "起初参考码表顺序，选词记录越多，越贴近你的习惯。",
            });
            if !freq.record {
                ui.small("正在使用已有选词记录。");
            }
            if freq.algorithm == Algorithm::Bayesian {
                frequency_choice(
                    ui,
                    "适应速度",
                    &mut freq.speed,
                    &[
                        (Speed::Fast, "快"),
                        (Speed::Standard, "标准"),
                        (Speed::Slow, "慢"),
                    ],
                );
                ui.small("速度越快，常选的词越容易靠前。");
                ui.add_enabled_ui(state.config.dictionary.enable_user_dict, |ui| {
                    frequency_choice(
                        ui,
                        "用户词典如何参与",
                        &mut freq.dictionary_mode,
                        &[
                            (DictionaryMode::Prior, "调整码表初始顺序"),
                            (DictionaryMode::Preference, "计入个人使用偏好"),
                        ],
                    );
                });
                ui.small(if state.config.dictionary.enable_user_dict {
                    "有来源的手工调整可作为偏好票，旧词典的调整用于初始顺序。"
                } else {
                    "启用用户词库后可设置。"
                });
            }
            if *freq != previous {
                state.mark_dirty();
            }
        }

        if ui
            .add_enabled(
                !state.dirty && state.config.dictionary.enable_user_dict,
                egui::Button::new("预览学习结果…"),
            )
            .clicked()
        {
            match core_engine::frequency::materialize(&state.config_path, None) {
                Ok(preview) => state.frequency_preview = Some(preview),
                Err(error) => state.status_msg = Some(error),
            }
        }
        if state.dirty {
            ui.small("保存设置后可预览当前码表的学习结果。");
        }
        if let Some(preview) = &state.frequency_preview {
            ui.label(format!("本次将调整 {} 条词条", preview.count));
            for line in &preview.examples {
                ui.label(line);
            }
            ui.label("保存后，即使关闭自动调频，这些调整也会保留。");
            let confirm = ui
                .add_enabled(
                    preview.count > 0 && !state.dirty,
                    egui::Button::new("确认写入用户词典"),
                )
                .clicked();
            if confirm {
                let result =
                    core_engine::frequency::materialize(&state.config_path, Some(&preview.version));
                state.status_msg = Some(match result {
                    Ok(done) => format!("已写入 {} 条调整", done.count),
                    Err(error) => error,
                });
                state.frequency_preview = None;
            } else if ui.button("取消").clicked() {
                state.frequency_preview = None;
            }
        }

        if ui.button("管理自造词…").clicked() {
            open_user_dictionary(state);
        }
    });
    show_table_editor_window(ui.ctx(), state);
    show_user_dictionary_window(ui.ctx(), state);
}

fn show_table_editor_window(ctx: &egui::Context, state: &mut AppState) {
    if !state.tables.editor.open {
        return;
    }

    let mut open = true;
    egui::Window::new("管理当前码表")
        .open(&mut open)
        .default_width(900.0)
        .default_height(650.0)
        .min_height(420.0)
        .resizable(true)
        .vscroll(true)
        .show(ctx, |ui| show_table_editor(ui, state));
    state.tables.editor.open = open;
}

fn show_table_editor(ui: &mut Ui, state: &mut AppState) {
    if let Some(error) = &state.tables.editor.load_error {
        ui.colored_label(crate::ui_style::ERROR, format!("码表读取失败：{error}"));
        return;
    }

    let mut selected = None;
    let mut update_entry = false;
    let mut save_as = false;
    let mut save_now = false;
    let mut validate_now = false;
    let table_options: Vec<_> = state
        .tables
        .tables()
        .iter()
        .map(|name| {
            (
                state.tables.directory().join(name),
                state.tables.label(name).to_owned(),
                state.tables.table_type(name),
            )
        })
        .collect();
    let mut changed = false;
    {
        let editor = &mut state.tables.editor;
        if let Some((pinyin, rx)) = &editor.reference_picker {
            match rx.try_recv() {
                Ok(Some(path)) => {
                    let directory = editor.path().parent().unwrap_or(Path::new("."));
                    let value = path
                        .strip_prefix(directory)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .into_owned();
                    if *pinyin {
                        editor.config.temporary.pinyin_table = value;
                    } else {
                        editor.config.temporary.english_table = value;
                    }
                    editor.reference_picker = None;
                    changed = true;
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    editor.reference_picker = None
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ui
                    .ctx()
                    .request_repaint_after(std::time::Duration::from_millis(150)),
            }
        }

        ui.label(format!(
            "{}（{} 条）",
            editor.path().display(),
            editor.entries.len()
        ));

        ui.horizontal_wrapped(|ui| {
            ui.label("显示名称:");
            changed |= ui
                .text_edit_singleline(&mut editor.config.display_name)
                .changed();
            ui.label("留空使用文件名");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("码表类型:");
            let mut kind = editor.config.table_type;
            egui::ComboBox::from_id_source("table_type")
                .selected_text(if kind == core_engine::TableType::Pinyin {
                    "全拼码表"
                } else {
                    "普通码表"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut kind, core_engine::TableType::Shape, "普通码表");
                    ui.selectable_value(&mut kind, core_engine::TableType::Pinyin, "全拼码表");
                });
            if kind != editor.config.table_type {
                editor.set_table_type(kind);
                changed = true;
            }
            ui.label("切换为全拼会固定字符集并关闭万能键和重复键");
        });
        let pinyin = editor.config.table_type == core_engine::TableType::Pinyin;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!pinyin, |ui| {
                ui.label("万能键:");
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut editor.wildcard_key)
                            .desired_width(48.0)
                            .hint_text("留空禁用"),
                    )
                    .changed();
                ui.label("重复键:");
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut editor.repeat_key)
                            .desired_width(48.0)
                            .hint_text("留空禁用"),
                    )
                    .changed();
                ui.label("编码字符集:");
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut editor.config.charset).desired_width(260.0),
                    )
                    .changed();
            });
            ui.label("最大码长:");
            changed |= ui
                .add(egui::DragValue::new(&mut editor.config.max_code_len).clamp_range(1..=255))
                .changed();
            validate_now = ui.button("验证码表").clicked();
        });
        if !pinyin {
            ui.small("单输重复键可选最近上屏的内容。与万能键共用时，输入两码及以上才按万能键匹配。两键都须选用字符集中未用于词条编码的字符。");
        }
        if pinyin {
            ui.label("全拼固定 a～z，无万能键；码长只计字母，不计单引号。");
            ui.label("词组需完整分隔，例如 zhong'guo'ren；输入可省略任意分隔符，例如 zhong'guoren。暂不支持简拼。");
            if editor.config.charset != "abcdefghijklmnopqrstuvwxyz"
                || !editor.wildcard_key.is_empty()
                || !editor.repeat_key.is_empty()
            {
                ui.colored_label(crate::ui_style::ERROR, "已加载的拼音头配置不合法。");
                if ui.button("修正拼音字符集与按键配置").clicked() {
                    editor.set_table_type(core_engine::TableType::Pinyin);
                    changed = true;
                }
            }
        }
        ui.collapsing("一次性临时输入（作为主码表时生效）", |ui| {
            egui::Grid::new("temporary_table_options")
                .num_columns(2)
                .spacing([16.0, 8.0])
                .show(ui, |ui| {
                    ui.label("入口键");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut editor.config.temporary.key)
                                .desired_width(80.0)
                                .hint_text("留空关闭"),
                        )
                        .changed();
                    ui.end_row();
                    let directory = editor.path().parent().unwrap_or(Path::new(".")).to_owned();
                    for (id, label, empty, value) in [
                        (
                            "temporary_pinyin",
                            "临时拼音码表",
                            "未选择拼音码表",
                            &mut editor.config.temporary.pinyin_table,
                        ),
                        (
                            "temporary_english",
                            "临时英文码表",
                            "只输入英文原文",
                            &mut editor.config.temporary.english_table,
                        ),
                    ] {
                        ui.label(label);
                        let current = directory.join(&*value);
                        let selected = table_options
                            .iter()
                            .find(|(p, _, _)| *p == current)
                            .map(|(_, name, _)| name.as_str())
                            .unwrap_or(if value.is_empty() {
                                empty
                            } else {
                                value.as_str()
                            });
                        egui::ComboBox::from_id_source(id)
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                changed |=
                                    ui.selectable_value(value, String::new(), empty).changed();
                                for (path, name, kind) in &table_options {
                                    if id == "temporary_pinyin"
                                        && *kind != Some(core_engine::TableType::Pinyin)
                                    {
                                        continue;
                                    }
                                    let relative = path.strip_prefix(&directory).unwrap_or(path);
                                    changed |= ui
                                        .selectable_value(
                                            value,
                                            relative.to_string_lossy().into_owned(),
                                            format!("{name}（{}）", relative.display()),
                                        )
                                        .changed();
                                }
                                if ui
                                    .add_enabled(
                                        editor.reference_picker.is_none(),
                                        egui::Button::new("浏览其他码表…"),
                                    )
                                    .clicked()
                                {
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    let directory = directory.clone();
                                    let ctx = ui.ctx().clone();
                                    std::thread::spawn(move || {
                                        let _ = tx.send(
                                            rfd::FileDialog::new()
                                                .set_directory(directory)
                                                .add_filter("码表", &["dict"])
                                                .pick_file(),
                                        );
                                        ctx.request_repaint();
                                    });
                                    editor.reference_picker = Some((id == "temporary_pinyin", rx));
                                    ui.close_menu();
                                }
                            });
                        ui.end_row();
                    }
                    ui.label("候选提示");
                    changed |= ui
                        .checkbox(
                            &mut editor.config.temporary.reverse_lookup,
                            "反查主码表编码",
                        )
                        .changed();
                    ui.end_row();
                });
            ui.label("入口键不能属于编码字符集；相对路径基于当前码表所在目录。");
            ui.label(
                "空格选首选（无候选则提交原文），数字选词，回车提交原文；一次上屏后返回主模式。",
            );
            ui.label("临时拼音的单引号用于分隔；临时英文的标点按原文输入，不触发标点选词快捷键。");
        });
        ui.collapsing("造词规则与试算", |ui| {
            changed |= crate::phrase_ui::edit(ui, editor);
        });
        ui.collapsing("YAML 头预览", |ui| {
            match editor
                .draft_config()
                .and_then(|config| config.yaml_header().map_err(|e| e.to_string()))
            {
                Ok(header) => {
                    ui.monospace(format!("---\n{header}---"));
                }
                Err(error) => {
                    ui.colored_label(crate::ui_style::ERROR, error);
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label("搜索:");
            let response = ui.add(
                egui::TextEdit::singleline(&mut editor.search)
                    .desired_width(260.0)
                    .hint_text("输入字词或编码"),
            );
            // ponytail: 百万词条只在提交时线性扫描；实测不够快再加索引。
            if ui.button("搜索").clicked()
                || (response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
            {
                editor.refresh_filter();
            }
            if ui.button("清除").clicked() {
                editor.search.clear();
                editor.refresh_filter();
            }
            ui.label(format!("显示 {} 条", editor.visible_len()));
        });

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.strong("编码");
            ui.add_space(116.0);
            ui.strong("字词");
            ui.add_space(166.0);
            ui.strong("权重");
        });
        let row_height = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let list_height = (ui.available_height() - 125.0).max(180.0);
        egui::ScrollArea::vertical()
            .max_height(list_height)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .show_rows(ui, row_height, editor.visible_len(), |ui, rows| {
                for row in rows {
                    let index = editor.visible_entry_index(row);
                    let entry = &editor.entries[index];
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_sized(
                                [150.0, row_height],
                                egui::SelectableLabel::new(
                                    editor.selected == Some(index),
                                    &entry.code,
                                ),
                            )
                            .clicked()
                        {
                            selected = Some(index);
                        }
                        ui.add_sized([200.0, row_height], egui::Label::new(&entry.word));
                        ui.label(entry.weight.to_string());
                    });
                }
            });

        if let Some(index) = selected {
            editor.select(index);
        }

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label("编码");
            ui.add(egui::TextEdit::singleline(&mut editor.code).desired_width(100.0));
            ui.label("字词");
            ui.add(egui::TextEdit::singleline(&mut editor.word).desired_width(140.0));
            ui.label("权重");
            ui.add(egui::DragValue::new(&mut editor.weight));
            update_entry = ui
                .add_enabled(editor.selected.is_some(), egui::Button::new("更新词条"))
                .clicked();
        });

        ui.horizontal_wrapped(|ui| {
            ui.label("另存为:");
            ui.add(
                egui::TextEdit::singleline(&mut editor.save_as_name)
                    .desired_width(180.0)
                    .hint_text("自定义码表名称"),
            );
            save_as = ui.button("保存到码表目录").clicked();
            save_now = ui
                .add_enabled(editor.is_dirty(), egui::Button::new("保存当前码表"))
                .clicked();
        });
    }

    if changed {
        state.tables.editor.mark_changed();
        state.status_msg = None;
    }
    if validate_now {
        state.tables.editor.refresh_validation();
        state.status_msg = Some(
            if let Err(error) = state.tables.editor.validate_context(&state.config.hotkey) {
                format!("[ERR] {error}")
            } else if state.tables.editor.validation.is_valid() {
                "[OK] 码表校验通过".into()
            } else {
                format!(
                    "[ERR] 发现 {} 个码表违规项",
                    state.tables.editor.validation.issue_count
                )
            },
        );
    }
    if update_entry {
        match state.tables.editor.update_selected() {
            Ok(()) => {
                state.status_msg = Some("[OK] 已更新词条，等待保存".into());
            }
            Err(error) => state.status_msg = Some(format!("[ERR] {error}")),
        }
    }
    if save_as {
        save_table_as(state);
    }
    if save_now {
        crate::save::save(state);
    }

    if let Err(error) = state.tables.editor.draft_config() {
        ui.colored_label(crate::ui_style::ERROR, error);
    } else if state.tables.editor.validation_stale() {
        ui.colored_label(crate::ui_style::WARNING, "配置已修改，请点击“验证码表”");
    } else {
        show_validation_report(ui, &state.tables.editor.validation);
    }
}

fn show_validation_report(ui: &mut Ui, report: &core_engine::TableValidationReport) {
    if report.is_valid() {
        ui.colored_label(egui::Color32::LIGHT_GREEN, "校验通过");
        return;
    }

    ui.colored_label(
        crate::ui_style::ERROR,
        format!("发现 {} 个违规项", report.issue_count),
    );
    egui::ScrollArea::vertical()
        .max_height(100.0)
        .show(ui, |ui| {
            for issue in &report.issues {
                let location = issue
                    .entry_index
                    .map_or_else(|| "YAML 头".into(), |index| format!("词条 {}", index + 1));
                ui.label(format!("{location}: {}", issue.message));
            }
            if report.issue_count > report.issues.len() {
                ui.label(format!(
                    "另有 {} 项未显示",
                    report.issue_count - report.issues.len()
                ));
            }
        });
}

fn save_table_as(state: &mut AppState) {
    let name = state.tables.editor.save_as_name.clone();
    match state.tables.save_as(&name, &mut state.config) {
        Ok(path) => {
            state.mark_dirty();
            state.status_msg = Some(format!("[OK] 已另存为 {}", path.display()));
        }
        Err(error) => state.status_msg = Some(format!("[ERR] 另存失败: {error}")),
    }
}

pub fn open_user_dictionary(state: &mut AppState) {
    let path = crate::config_path::resolve_resource_path(
        &state.config_path,
        &state.config.dictionary.user_table,
    );
    let system = crate::config_path::resolve_resource_path(
        &state.config_path,
        &state.config.dictionary.system_table,
    );
    match UserDictionary::for_edit(&path, Some(&system)) {
        Ok(dictionary) => {
            state.user_dictionary_editor.dictionary = Some(dictionary);
            state.user_dictionary_editor.clear_form();
            state.user_dictionary_editor.open = true;
            state.user_dictionary_editor.focus_code = true;
            state.status_msg = Some(format!("[OK] 已打开用户词库 {}", path.display()));
        }
        Err(error) => state.status_msg = Some(format!("[ERR] {error}")),
    }
}

fn show_user_dictionary_window(ctx: &egui::Context, state: &mut AppState) {
    if !state.user_dictionary_editor.open {
        return;
    }

    let mut open = true;
    let mut requested_pick = None;
    let mut action = None;
    egui::Window::new("管理自造词")
        .open(&mut open)
        .default_width(560.0)
        .show(ctx, |ui| {
            let editor = &mut state.user_dictionary_editor;
            let Some(dictionary) = editor.dictionary.as_mut() else {
                ui.label("用户词库未加载");
                return;
            };

            ui.label("新增、更新、删除和导入会立即保存，无需点击主窗口的保存按钮。");
            if let Some(message) = &state.status_msg {
                ui.label(message);
            }
            ui.label(format!(
                "{}（{} 条）",
                dictionary.path().display(),
                dictionary.entries().len()
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button("导入…").clicked() && state.pending_pick.is_none() {
                    requested_pick = Some((
                        FilePickTarget::UserDictionaryImport,
                        dictionary.path().to_path_buf(),
                    ));
                }
                if ui.button("导出…").clicked() && state.pending_pick.is_none() {
                    requested_pick = Some((
                        FilePickTarget::UserDictionaryExport,
                        dictionary.path().to_path_buf(),
                    ));
                }
            });
            ui.separator();

            let mut selected = None;
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .show(ui, |ui| {
                    egui::Grid::new("user_dictionary_entries")
                        .striped(true)
                        .show(ui, |ui| {
                            ui.strong("编码");
                            ui.strong("词条");
                            ui.strong("词频调整值");
                            ui.end_row();
                            for (index, entry) in dictionary.entries().iter().enumerate() {
                                if ui
                                    .selectable_label(editor.selected == Some(index), &entry.code)
                                    .clicked()
                                {
                                    selected = Some(index);
                                }
                                ui.label(&entry.word);
                                ui.label(entry.weight.to_string());
                                ui.end_row();
                            }
                        });
                });

            if let Some(index) = selected {
                let entry = &dictionary.entries()[index];
                editor.code.clone_from(&entry.code);
                editor.word.clone_from(&entry.word);
                editor.weight = entry.weight;
                editor.selected = Some(index);
                editor.remove_confirm = false;
            }

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("编码");
                let code = ui.text_edit_singleline(&mut editor.code);
                if std::mem::take(&mut editor.focus_code) {
                    code.request_focus();
                }
                ui.label("词条");
                ui.text_edit_singleline(&mut editor.word);
                ui.label("词频调整值");
                ui.add(egui::DragValue::new(&mut editor.weight));
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("新增").clicked() {
                    action = Some(UserDictionaryAction::Add(Entry {
                        code: editor.code.trim().to_string(),
                        word: editor.word.trim().to_string(),
                        weight: editor.weight,
                    }));
                }
                if ui
                    .add_enabled(editor.selected.is_some(), egui::Button::new("更新"))
                    .clicked()
                {
                    action = Some(UserDictionaryAction::Update(
                        editor.selected.unwrap_or_default(),
                        Entry {
                            code: editor.code.trim().to_string(),
                            word: editor.word.trim().to_string(),
                            weight: editor.weight,
                        },
                    ));
                }
                if ui
                    .add_enabled(editor.selected.is_some(), egui::Button::new("删除"))
                    .clicked()
                {
                    editor.remove_confirm = true;
                }
                if ui.button("清空表单").clicked() {
                    editor.clear_form();
                }
            });
            if editor.remove_confirm {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("确定删除“{}”？此操作立即生效。", editor.word));
                    if ui.button("确认删除词条").clicked() {
                        action = Some(UserDictionaryAction::Remove(
                            editor.selected.unwrap_or_default(),
                        ));
                    }
                    if ui.button("取消删除").clicked() {
                        editor.remove_confirm = false;
                    }
                });
            }
        });
    state.user_dictionary_editor.open = open;
    if let Some(action) = action {
        apply_user_dictionary_action(state, action);
    }
    if let Some((target, path)) = requested_pick {
        start_dictionary_pick(state, target, &path);
    }
}

enum UserDictionaryAction {
    Add(Entry),
    Update(usize, Entry),
    Remove(usize),
}

fn apply_user_dictionary_action(state: &mut AppState, action: UserDictionaryAction) {
    let editor = &mut state.user_dictionary_editor;
    let Some(dictionary) = editor.dictionary.as_mut() else {
        state.status_msg = Some("[ERR] 用户词库尚未打开".into());
        return;
    };
    let (result, success) = match action {
        UserDictionaryAction::Add(entry) => (dictionary.add(entry), "已新增词条"),
        UserDictionaryAction::Update(index, entry) => {
            (dictionary.update(index, entry), "已更新词条")
        }
        UserDictionaryAction::Remove(index) => (dictionary.remove(index).map(|_| ()), "已删除词条"),
    };
    match result {
        Ok(()) => {
            editor.clear_form();
            state.status_msg = Some(format!("[OK] {success}，输入法将自动热重载"));
            state.prepare_app_container_access();
        }
        Err(error) => state.status_msg = Some(format!("[ERR] {error}")),
    }
}

fn start_dictionary_pick(state: &mut AppState, target: FilePickTarget, path: &Path) {
    let (tx, rx) = std::sync::mpsc::channel();
    let directory = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    std::thread::spawn(move || {
        let dialog = rfd::FileDialog::new()
            .set_directory(directory)
            .add_filter("MyWubi 码表与词库", &["dict"]);
        let result = match target {
            FilePickTarget::UserDictionaryExport => dialog.set_file_name("user.dict").save_file(),
            _ => dialog.pick_file(),
        };
        let _ = tx.send(result);
    });
    state.pending_pick = Some(PickRequest { target, rx });
}

/// 从 exe 同目录 `tables/` 复制所有 .dict 文件到当前 table_dir。
fn init_tables(state: &mut AppState) {
    if state.tables.is_dirty() {
        state.status_msg = Some("请先保存当前码表改动".into());
        return;
    }
    let src = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("tables")))
        .filter(|p| p.is_dir());

    let src = match src {
        Some(d) => d,
        None => {
            state.status_msg = Some("❌ 未找到程序目录下的 tables/ 模板文件夹".into());
            return;
        }
    };

    if let Err(e) = std::fs::create_dir_all(state.tables.directory()) {
        state.status_msg = Some(format!("❌ 无法创建码表目录: {e}"));
        return;
    }

    let mut copied = 0usize;
    if let Ok(entries) = std::fs::read_dir(&src) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "dict") {
                let dest = state.tables.directory().join(path.file_name().unwrap());
                if dest.exists() {
                    continue;
                }
                match std::fs::copy(&path, &dest) {
                    Ok(_) => copied += 1,
                    Err(e) => log::warn!("复制码表失败 {}: {e}", path.display()),
                }
            }
        }
    }

    if let Err(error) = state.tables.reload_directory(&mut state.config) {
        state.mark_dirty();
        state.status_msg = Some(format!("已复制 {copied} 个码表，但加载失败：{error}"));
        return;
    }
    if copied > 0 {
        state.mark_dirty();
        state.status_msg = Some(format!("✅ 已初始化 {} 个码表文件", copied));
    } else {
        state.status_msg = Some("⚠ tables/ 目录下未找到 .dict 文件".into());
    }
}

fn path_row(ui: &mut Ui, app: &mut AppState, base_dir: &Path) {
    ui.horizontal_wrapped(|ui| {
        ui.label("用户词库路径:");
        let mut text = app.config.dictionary.user_table.display().to_string();
        if ui.text_edit_singleline(&mut text).changed() {
            app.config.dictionary.user_table = PathBuf::from(text);
            app.mark_dirty();
        }
        if ui.button("浏览…").clicked() && app.pending_pick.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let start_dir = app
                .config
                .dictionary
                .user_table
                .parent()
                .filter(|p| p.exists())
                .unwrap_or(base_dir)
                .to_path_buf();
            std::thread::spawn(move || {
                let result = rfd::FileDialog::new()
                    .set_directory(start_dir)
                    .set_file_name("user.dict")
                    .save_file();
                let _ = tx.send(result);
            });
            app.pending_pick = Some(PickRequest {
                target: FilePickTarget::UserTable,
                rx,
            });
        }
    });
}
