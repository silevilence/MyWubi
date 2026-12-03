use crate::state::AppState;
use eframe::egui;
use personal_input::backup::{self, Item, Mode, Options, Request};
use serde_json::Value;
use std::{collections::BTreeSet, path::PathBuf, sync::mpsc};

#[derive(Default)]
pub struct BackupUi {
    items: Vec<Item>,
    selected: BTreeSet<String>,
    source: Option<PathBuf>,
    worker: Option<mpsc::Receiver<Result<Event, String>>>,
    message: String,
    options: Options,
    preview: Option<Value>,
    choices_changed: bool,
}
enum Event {
    List(Vec<Item>, Option<PathBuf>),
    Exported,
    Preview(Value),
    Applied(Value),
    Cancelled,
}

impl BackupUi {
    fn run(&mut self, task: impl FnOnce() -> Result<Event, String> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(task());
        });
    }
    fn load(&mut self, path: PathBuf, import: bool) {
        self.run(move || {
            let source = if import {
                let Some(file) = dialog().pick_file() else {
                    return Ok(Event::Cancelled);
                };
                Some(file)
            } else {
                None
            };
            let req = source
                .as_ref()
                .map_or(Request::List, |file| Request::Inspect {
                    file: file.clone(),
                });
            let value = backup::execute(&path, req).map_err(|e| format!("{e:#}"))?;
            Ok(Event::List(
                serde_json::from_value(value["items"].clone()).map_err(|e| e.to_string())?,
                source,
            ))
        });
    }
    fn restore(&mut self, path: PathBuf, revision: Option<String>) {
        let Some(file) = self.source.clone() else {
            return;
        };
        self.options.selected = self.selected.clone();
        let options = self.options.clone();
        self.run(move || {
            let apply = revision.is_some();
            let result = backup::execute(
                &path,
                Request::Restore {
                    file,
                    options,
                    revision,
                },
            )
            .map_err(|e| format!("{e:#}"))?;
            Ok(if apply {
                Event::Applied(result)
            } else {
                Event::Preview(result)
            })
        });
    }
    fn export(&mut self, path: PathBuf, selected: BTreeSet<String>) {
        self.run(move || {
            let Some(file) = dialog().set_file_name("MyWubi.mwb").save_file() else {
                return Ok(Event::Cancelled);
            };
            backup::execute(&path, Request::Export { file, selected })
                .map_err(|e| format!("{e:#}"))?;
            Ok(Event::Exported)
        });
    }
}
fn lines(value: &Value) -> String {
    value["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}
fn dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("MyWubi 备份", &["mwb"])
}
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    ui.heading("备份与恢复");
    let mut panel = std::mem::take(&mut state.backup);
    if let Some(rx) = &panel.worker {
        match rx.try_recv() {
            Ok(result) => {
                panel.worker = None;
                match result {
                    Ok(Event::List(items, source)) => {
                        panel.items = items;
                        panel.source = source;
                        panel.selected.clear();
                        panel.options = Options::default();
                        panel.preview = None;
                        panel.message.clear();
                    }
                    Ok(Event::Preview(value)) => {
                        panel.preview = Some(value);
                        panel.choices_changed = false;
                    }
                    Ok(Event::Applied(value)) => {
                        panel.preview = None;
                        panel.message = format!("恢复完成\n{}", lines(&value));
                        if let Err(e) = state.reload(false) {
                            panel.message.push_str(&format!("\n{e}"));
                        }
                    }
                    Ok(Event::Exported) => panel.message = "备份已导出".into(),
                    Ok(Event::Cancelled) => {}
                    Err(e) => panel.message = e,
                }
            }
            Err(mpsc::TryRecvError::Empty) => ui
                .ctx()
                .request_repaint_after(std::time::Duration::from_millis(80)),
            Err(mpsc::TryRecvError::Disconnected) => {
                panel.worker = None;
                panel.message = "备份工作线程已退出".into();
            }
        }
    }
    ui.add_enabled_ui(panel.worker.is_none(), |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.button("选择本机备份项目").clicked() {
                panel.load(state.config_path.clone(), false);
            }
            if ui.button("打开备份包").clicked() {
                panel.load(state.config_path.clone(), true);
            }
        });
        if let Some(file) = &panel.source {
            ui.label(format!("备份包 · {}", file.display()));
        }
        for item in &panel.items {
            let mut checked = panel.selected.contains(&item.id);
            if ui
                .checkbox(
                    &mut checked,
                    format!(
                        "{}（{} 项，{} 字节） · {}",
                        item.label, item.count, item.bytes, item.platform
                    ),
                )
                .changed()
            {
                panel.preview = None;
                if checked {
                    panel.selected.insert(item.id.clone());
                } else {
                    panel.selected.remove(&item.id);
                    panel.options.replace_tables.remove(&item.id);
                    if panel.options.activate.as_ref() == Some(&item.id) {
                        panel.options.activate = None;
                    }
                }
            }
            if checked
                && panel.source.is_some()
                && ["manual", "learning", "prediction"].contains(&item.kind.as_str())
            {
                ui.horizontal_wrapped(|ui| {
                    let m = panel.options.modes.entry(item.id.clone()).or_default();
                    for (mode, label) in [
                        (Mode::Skip, "不导入"),
                        (Mode::Merge, "融合"),
                        (Mode::Replace, "覆盖"),
                    ] {
                        if ui.selectable_value(m, mode, label).changed() {
                            panel.preview = None;
                        }
                    }
                });
            }
            if checked && panel.source.is_some() && item.kind == "table" {
                ui.indent(&item.id, |ui| {
                    let mut enable = panel.options.activate.as_ref() == Some(&item.id);
                    if ui.checkbox(&mut enable, "导入后启用这张码表").changed() {
                        panel.options.activate = enable.then(|| item.id.clone());
                        panel.preview = None;
                    }
                    let mut replace = panel.options.replace_tables.contains(&item.id);
                    if ui
                        .checkbox(&mut replace, "允许替换本机同名码表（默认另存）")
                        .changed()
                    {
                        if replace {
                            panel.options.replace_tables.insert(item.id.clone());
                        } else {
                            panel.options.replace_tables.remove(&item.id);
                        }
                        panel.preview = None;
                    }
                });
            }
        }
        if !panel.items.is_empty() {
            let bytes: u64 = panel
                .items
                .iter()
                .filter(|i| panel.selected.contains(&i.id))
                .map(|i| i.bytes)
                .sum();
            ui.label(format!(
                "已选 {} 项，预计 {} 字节",
                panel.selected.len(),
                bytes
            ));
            if panel.source.is_none() {
                ui.add_enabled_ui(!panel.selected.is_empty(), |ui| {
                    if ui.button("导出已保存版本").clicked() {
                        panel.export(state.config_path.clone(), panel.selected.clone());
                    }
                    if state.has_unsaved_changes()
                        && ui.button("先保存再导出").clicked()
                        && crate::save::save(state)
                    {
                        panel.export(state.config_path.clone(), panel.selected.clone());
                    }
                });
            } else {
                if ui
                    .add_enabled(!panel.selected.is_empty(), egui::Button::new("预览恢复"))
                    .clicked()
                {
                    panel.restore(state.config_path.clone(), None);
                }
                if let Some(value) = panel.preview.clone() {
                    ui.label(lines(&value));
                    let mut ready = true;
                    for conflict in value["conflicts"].as_array().into_iter().flatten() {
                        let key = conflict["key"].as_str().unwrap_or_default();
                        let chosen = panel
                            .options
                            .choices
                            .get(key)
                            .copied()
                            .or_else(|| (conflict["required"] != true).then_some(false));
                        ready &= chosen.is_some();
                        ui.label(conflict["label"].as_str().unwrap_or_default());
                        ui.horizontal_wrapped(|ui| {
                            for (remote, field, label) in
                                [(false, "local", "本机"), (true, "remote", "备份")]
                            {
                                let text = format!(
                                    "{label} {}",
                                    conflict[field].as_str().unwrap_or_default()
                                );
                                if ui.selectable_label(chosen == Some(remote), text).clicked() {
                                    panel.options.choices.insert(key.into(), remote);
                                    panel.choices_changed = true;
                                }
                            }
                        });
                    }
                    if panel.choices_changed && ui.button("更新冲突预览").clicked() {
                        panel.restore(state.config_path.clone(), None);
                    }
                    let affected: BTreeSet<_> = value["warnings"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|w| w["id"].as_str().map(str::to_owned))
                        .collect();
                    if !affected.is_empty() && ui.button("先备份本机数据").clicked() {
                        panel.export(state.config_path.clone(), affected);
                    }
                    if state.has_unsaved_changes() {
                        ui.label("请先保存设置草稿，再应用恢复。");
                    }
                    if ui
                        .add_enabled(
                            ready
                                && !panel.choices_changed
                                && panel.preview.is_some()
                                && !state.has_unsaved_changes(),
                            egui::Button::new(
                                value["confirmation"].as_str().unwrap_or("确认恢复所选项目"),
                            ),
                        )
                        .clicked()
                    {
                        panel.restore(
                            state.config_path.clone(),
                            value["revision"].as_str().map(str::to_owned),
                        );
                    }
                    if ui.button("取消").clicked() {
                        panel.preview = None;
                    }
                }
            }
        }
    });
    if panel.worker.is_some() {
        ui.spinner();
    }
    ui.label(&panel.message);
    state.backup = panel;
}
