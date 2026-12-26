//! An isolated draft. The normal settings save owns validation and disk writes.
use crate::{state::AppState, ui_style};
use core_engine::punctuation::{defaults, Mapping, Punctuation};
use eframe::egui::{self, RichText, Ui};

pub(crate) fn show(ui: &mut Ui, state: &mut AppState) {
    let other_changes = state.has_unsaved_changes();
    let Some(rows) = &mut state.punctuation_editor else {
        return;
    };
    ui_style::heading(
        ui,
        "自定义标点",
        "可输入多个字符，如 …… 或 ——。要原样输出，请填入按键本身。",
    );
    let mut cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let mut confirm = false;
    let width = ui.available_width();
    let columns = [width * 0.23, width * 0.09, width * 0.21, width * 0.21];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (w, label) in columns
            .into_iter()
            .zip(["名称", "按键", "中文半角", "中文全角"])
        {
            ui.add_sized([w, 28.0], egui::Label::new(RichText::new(label).strong()));
        }
    });
    ui.separator();
    egui::ScrollArea::vertical()
        .id_source("punctuation-draft")
        .max_height((ui.available_height() - 92.0).max(120.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
            for (i, (row, original)) in rows.iter_mut().zip(defaults()).enumerate() {
                ui.push_id(i, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_sized([columns[0], 32.0], egui::Label::new(row.name()));
                        ui.add_sized(
                            [columns[1], 32.0],
                            egui::Label::new(RichText::new(row.key.to_string()).size(18.0)),
                        );
                        for (w, value) in [(columns[2], &mut row.half), (columns[3], &mut row.full)]
                        {
                            ui.add_sized(
                                [w, 32.0],
                                egui::TextEdit::singleline(value)
                                    .desired_width(w)
                                    .hint_text("请填写输出"),
                            );
                        }
                        if ui
                            .add_enabled(row != original, egui::Button::new("恢复本项"))
                            .clicked()
                        {
                            *row = original.clone();
                        }
                    });
                });
            }
        });
    ui.separator();
    let validation = Punctuation::from_rows(rows.clone());
    if let Err(err) = &validation {
        ui.colored_label(ui_style::ERROR, err.to_string());
    }
    ui.horizontal(|ui| {
        if ui.button("恢复全部默认").clicked() {
            rows.clone_from_slice(defaults());
        }
        if ui.button("使用成对引号").clicked() {
            paired_quotes(rows);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if other_changes {
                "确定并保存全部更改"
            } else {
                "确定并保存"
            };
            confirm = ui_style::primary(ui, label, validation.is_ok()).clicked();
            cancel |= ui.button("取消").clicked();
        });
    });
    if cancel {
        state.punctuation_editor = None;
    } else if confirm {
        if let Ok(mapping) = validation {
            if *rows != state.config.basic.punctuation.rows() {
                state.config.basic.punctuation = mapping;
                state.mark_dirty();
            }
            state.punctuation_editor = None;
            if state.has_unsaved_changes() {
                crate::save::save(state);
            }
        }
    }
}

fn paired_quotes(rows: &mut [Mapping]) {
    for row in rows {
        if let Some(text) = row.paired_quote() {
            row.half = text.to_owned();
            row.full = text.to_owned();
        }
    }
}
