use crate::table_session::TableEditor;
use core_engine::phrase::{FullCodeIndex, Mode, Preview, Rule, Segment};
use eframe::egui::{self, Ui};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Trial {
    pub word: String,
    pub choices: BTreeMap<usize, String>,
    pub index: Option<FullCodeIndex>,
}

pub fn show_preview(ui: &mut Ui, result: &Preview, choices: &mut BTreeMap<usize, String>) {
    if !result.message.is_empty() {
        ui.label(&result.message);
    }
    for (i, row) in result.characters.iter().enumerate() {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("第 {} 字　{}", i + 1, row.ch));
            for (j, letter) in row.code.chars().enumerate() {
                let mut text = egui::RichText::new(letter.to_string()).monospace();
                if row
                    .spans
                    .iter()
                    .any(|&(first, last)| (first..=last).contains(&(j + 1)))
                {
                    text = text
                        .strong()
                        .underline()
                        .color(ui.visuals().hyperlink_color);
                }
                ui.label(text);
            }
            for code in &row.options {
                if ui.selectable_label(row.code == *code, code).clicked() {
                    choices.insert(i + 1, code.clone());
                }
            }
        });
    }
    if !result.code.is_empty() {
        ui.strong(format!("推荐编码　{}", result.code));
    }
}

fn integer(ui: &mut Ui, label: &str, value: &mut usize, min: usize) -> bool {
    ui.label(label);
    ui.add(egui::DragValue::new(value).clamp_range(min..=usize::MAX))
        .changed()
}

pub fn edit(ui: &mut Ui, editor: &mut TableEditor) -> bool {
    let scheme = &mut editor.config.phrase;
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        for (mode, label) in [
            (Mode::Manual, "手填编码"),
            (Mode::Wubi, "五笔常用规则"),
            (Mode::Custom, "自定义规则"),
        ] {
            if ui.selectable_value(&mut scheme.mode, mode, label).changed() {
                changed = true;
                if mode == Mode::Custom && scheme.rules.is_empty() {
                    scheme.rules = core_engine::phrase::wubi_rules();
                }
            }
        }
    });
    if scheme.mode == Mode::Manual {
        return changed;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("单字全码长度（0 按每字最长码）");
        changed |= ui
            .add(egui::DragValue::new(&mut scheme.full_length))
            .changed();
    });
    if scheme.mode == Mode::Custom {
        let mut remove_rule = None;
        for (i, rule) in scheme.rules.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    changed |= integer(ui, "词长从", &mut rule.min, 1);
                    changed |= integer(ui, "至（0 不限）", &mut rule.max, 0);
                    if ui.button("删除规则").clicked() {
                        remove_rule = Some(i);
                    }
                });
                let mut remove = None;
                for (j, segment) in rule.segments.iter_mut().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        let mut last = segment.character == 0;
                        if ui.checkbox(&mut last, "取末字").changed() {
                            segment.character = if last { 0 } else { 1 };
                            changed = true;
                        }
                        if !last {
                            changed |= integer(ui, "取第几个字", &mut segment.character, 1);
                        }
                        changed |= integer(ui, "第几码", &mut segment.first, 1);
                        changed |= integer(ui, "至", &mut segment.last, 1);
                        if ui.small_button("移除段").clicked() {
                            remove = Some(j);
                        }
                    });
                }
                if let Some(j) = remove {
                    rule.segments.remove(j);
                    changed = true;
                }
                if ui.button("添加取码段").clicked() {
                    rule.segments.push(Segment {
                        character: 0,
                        first: 1,
                        last: 1,
                    });
                    changed = true;
                }
            });
        }
        if let Some(i) = remove_rule {
            scheme.rules.remove(i);
            changed = true;
        }
        if ui.button("添加词长规则").clicked() {
            scheme.rules.push(Rule {
                min: 2,
                max: 2,
                segments: vec![Segment {
                    character: 1,
                    first: 1,
                    last: 1,
                }],
            });
            changed = true;
        }
    }
    ui.label("示例词");
    let trial = &mut editor.phrase_trial;
    if ui.text_edit_singleline(&mut trial.word).changed() {
        trial.choices.clear();
    }
    if !trial.word.is_empty() {
        let index = trial
            .index
            .get_or_insert_with(|| FullCodeIndex::new(&editor.entries));
        let result = index.preview(
            scheme,
            editor.config.max_code_len,
            &trial.word,
            &trial.choices,
        );
        show_preview(ui, &result, &mut trial.choices);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, FullOutput, Pos2, RawInput, Shape};

    fn frame(ctx: &egui::Context, editor: &mut TableEditor, events: Vec<Event>) -> FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1100.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    edit(ui, editor);
                });
            },
        )
    }
    fn locate(output: &FullOutput, text: &str) -> Pos2 {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.job.text == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {text}"))
    }
    #[test]
    fn editing_the_character_source_updates_the_trial_and_saved_table() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("table.dict");
        std::fs::write(&path,"---\nphrase:\n  mode: custom\n  rules:\n    - {min: 4, max: 0, segments: [{character: 4, first: 1, last: 2}]}\n---\naaaa\t甲\nbbbb\t乙\ncccc\t丙\ndddd\t丁\nefee\t戊\n").unwrap();
        let ctx = egui::Context::default();
        let mut editor = TableEditor::load(path.clone());
        editor.phrase_trial.word = "甲乙丙丁戊".into();
        let output = frame(&ctx, &mut editor, vec![]);
        locate(&output, "推荐编码　dd");
        let pos = locate(&output, "取末字");
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut editor,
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
        locate(&frame(&ctx, &mut editor, vec![]), "推荐编码　ef");
        editor.save_to(path.clone()).unwrap();
        let mut reopened = TableEditor::load(path);
        reopened.phrase_trial.word = "甲乙丙丁戊".into();
        locate(&frame(&ctx, &mut reopened, vec![]), "推荐编码　ef");
    }
}
