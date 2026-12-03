use core_engine::quick_word::WordBook;
use eframe::egui::{self, ViewportCommand};
use std::{collections::BTreeMap, path::Path};

pub fn run(path: &Path, word: String) -> eframe::Result<()> {
    let path = path.to_owned();
    let opts = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            supported_backends: wgpu::Backends::DX12,
            ..Default::default()
        },
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([490.0, 450.0])
            .with_active(true),
        ..Default::default()
    };
    eframe::run_native(
        "快速造词",
        opts,
        Box::new(move |cc| {
            crate::fonts::load_chinese_fonts(&cc.egui_ctx);
            Box::new(Panel {
                book: WordBook::open(&path),
                word,
                code: String::new(),
                first: true,
                choices: Default::default(),
                recommendation: None,
                error: String::new(),
                pending: None,
            })
        }),
    )
}

struct Panel {
    book: Result<WordBook, String>,
    word: String,
    code: String,
    first: bool,
    choices: BTreeMap<usize, String>,
    recommendation: Option<String>,
    error: String,
    pending: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
}

#[cfg(windows)]
fn wait_for_candidates(code: &str, word: &str) -> std::io::Result<()> {
    use model_ipc::session_pipe::Endpoint;
    use std::{
        io,
        time::{Duration, Instant},
    };
    let endpoint = Endpoint::new(&std::env::current_exe()?)?;
    let channel = match endpoint.connect() {
        Ok(channel) => channel,
        // A newly launched engine reads the saved word during initialization.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    channel.receive(deadline)?;
    let request =
        serde_json::to_vec(&serde_json::json!({"Command":{"WordAvailable":[code,word]}}))?;
    loop {
        channel.send(&request, deadline)?;
        let reply: serde_json::Value = serde_json::from_slice(&channel.receive(deadline)?)?;
        if reply["Done"]["handled"].as_bool() == Some(true) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
}

impl eframe::App for Panel {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("快速造词");
            if let Some(pending) = &self.pending {
                match pending.try_recv() {
                    Ok(Ok(())) => {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        return;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        ui.label("已保存，正在更新候选…");
                        return;
                    }
                    Ok(Err(error)) => self.error = format!("已保存，候选尚未更新，可重试。{error}"),
                    Err(_) => self.error = "候选更新中断，可重试".into(),
                }
                self.pending = None;
            }
            let book = match &self.book {
                Ok(book) => book,
                Err(error) => {
                    ui.label(error);
                    return;
                }
            };
            ui.label("词语");
            let word = ui.text_edit_singleline(&mut self.word);
            if word.changed() {
                self.choices.clear();
                self.recommendation = None;
                self.error.clear();
            }
            if self.first && self.word.is_empty() {
                word.request_focus();
            }
            let table = book.main.table_config();
            let preview =
                book.index
                    .preview(&table.phrase, table.max_code_len, &self.word, &self.choices);
            if self.recommendation.as_ref() != Some(&preview.code) {
                self.code = preview.code.clone();
                self.recommendation = Some(preview.code.clone());
            }
            ui.label("编码（可修改）");
            let code = ui.text_edit_singleline(&mut self.code);
            if self.first && !self.word.is_empty() {
                code.request_focus();
            }
            self.first = false;
            if code.changed() {
                self.error.clear();
            }
            if !self.code.is_empty() {
                let existing = book.matches(&self.code).into_iter().collect::<Vec<_>>();
                if !existing.is_empty() {
                    ui.label(format!("同码候选　{}", existing.join("、")));
                }
            }
            if !self.error.is_empty() {
                ui.colored_label(crate::ui_style::ERROR, &self.error);
            }
            let mut save = false;
            ui.horizontal(|ui| {
                let ready = !self.word.trim().is_empty() && !self.code.trim().is_empty();
                let label = if book.enabled {
                    "保存（回车）"
                } else {
                    "启用用户词库并保存（回车）"
                };
                save = ui.add_enabled(ready, egui::Button::new(label)).clicked()
                    || (ready
                        && (code.lost_focus() || word.lost_focus())
                        && ctx.input(|i| i.key_pressed(egui::Key::Enter)));
                if ui.button("取消（Esc）").clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            });
            if save {
                match book.save(&self.code, &self.word, !book.enabled) {
                    Ok(()) => {
                        #[cfg(windows)]
                        {
                            let (tx, rx) = std::sync::mpsc::channel();
                            self.pending = Some(rx);
                            let code = self.code.trim().to_owned();
                            let word = self.word.trim().to_owned();
                            let ctx = ctx.clone();
                            std::thread::spawn(move || {
                                let _ = tx.send(
                                    wait_for_candidates(&code, &word).map_err(|e| e.to_string()),
                                );
                                ctx.request_repaint();
                            });
                        }
                        #[cfg(not(windows))]
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                    Err(error) => {
                        self.error = error;
                        code.request_focus();
                    }
                }
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                crate::phrase_ui::show_preview(ui, &preview, &mut self.choices)
            });
            // The composing panel owns literal code keystrokes while its code field has focus.
            #[cfg(windows)]
            use windows::{
                core::w,
                Win32::{
                    Foundation::HANDLE,
                    UI::{
                        Input::KeyboardAndMouse::GetActiveWindow,
                        WindowsAndMessaging::{RemovePropW, SetPropW},
                    },
                },
            };
            #[cfg(windows)]
            unsafe {
                let hwnd = GetActiveWindow();
                if !hwnd.is_invalid() {
                    if code.has_focus() {
                        let _ = SetPropW(
                            hwnd,
                            w!("MyWubi.LiteralPhraseCode"),
                            Some(HANDLE(std::ptr::dangling_mut())),
                        );
                    } else {
                        let _ = RemovePropW(hwnd, w!("MyWubi.LiteralPhraseCode"));
                    }
                }
            }
        });
    }
}
