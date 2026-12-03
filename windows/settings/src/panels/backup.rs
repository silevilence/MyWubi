use crate::state::AppState;
use eframe::egui;
use personal_input::backup::{self, Item, Request};
use std::{collections::BTreeSet, path::PathBuf, sync::mpsc};

#[derive(Default)]
pub struct BackupUi {
    items: Vec<Item>,
    selected: BTreeSet<String>,
    source: Option<PathBuf>,
    worker: Option<mpsc::Receiver<Result<Event, String>>>,
    message: String,
}
enum Event {
    List(Vec<Item>, Option<PathBuf>),
    Exported,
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
    fn export(&mut self, path: PathBuf) {
        let selected = self.selected.clone();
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
                        panel.message.clear();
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
                if checked {
                    panel.selected.insert(item.id.clone());
                } else {
                    panel.selected.remove(&item.id);
                }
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
                        panel.export(state.config_path.clone());
                    }
                    if state.has_unsaved_changes()
                        && ui.button("先保存再导出").clicked()
                        && crate::save::save(state)
                    {
                        panel.export(state.config_path.clone());
                    }
                });
            }
        }
    });
    if panel.worker.is_some() {
        ui.spinner();
    }
    ui.label(&panel.message);
    state.backup = panel;
}
