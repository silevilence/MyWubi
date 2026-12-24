//! Explicit, unsaved sample. Never reads a host editor or sends a capture event.
mod process;
use core_engine::{
    assistance::{
        fusion::{Answer, Lane, Progress},
        Unavailable,
    },
    config::{ModelLoading, ValidationContext},
    runtime::{LoadPolicy, RuntimeBuilder},
    session::Session,
    BehaviorProfile, Config,
};
use eframe::egui;
use personal_input::predictor::Queues;
use process::Process;
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[derive(Debug, Default)]
struct PreviewReport {
    summary: String,
    details: String,
}

struct Pending<T> {
    cancel: Arc<AtomicBool>,
    reply: mpsc::Receiver<Result<T, String>>,
}
impl<T: Send + 'static> Pending<T> {
    fn start(
        task: impl FnOnce(&AtomicBool, mpsc::Sender<Result<T, String>>) + Send + 'static,
    ) -> Self {
        let (tx, reply) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || task(&flag, tx));
        Self { reply, cancel }
    }

    fn poll(&self) -> Option<Result<T, String>> {
        match self.reply.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("测试已中断".into())),
        }
    }
}
impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(crate) struct Panel {
    prefix: String,
    right: String,
    pending: Option<Pending<PreviewReport>>,
    result: Option<PreviewReport>,
}
impl Default for Panel {
    fn default() -> Self {
        Self {
            prefix: "北京".into(),
            right: String::new(),
            pending: None,
            result: None,
        }
    }
}
impl Panel {
    pub fn invalidate(&mut self) {
        self.result = None;
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Release);
        }
    }
    fn poll(&mut self) {
        let Some(pending) = &self.pending else {
            return;
        };
        let Some(report) = pending.poll() else { return };
        if !pending.cancel.load(Ordering::Acquire) {
            self.result = Some(report.unwrap_or_else(|summary| PreviewReport {
                summary,
                ..Default::default()
            }));
        }
        self.pending = None;
    }
    fn start(&mut self, ctx: egui::Context, path: &Path, config: &Config) {
        self.result = None;
        let (prefix, right) = (self.prefix.clone(), self.right.clone());
        let (path, config) = (path.to_owned(), config.clone());
        self.pending = Some(Pending::start(move |cancel, reply| {
            let mut workers = PreviewWorkers::default();
            let result = run_with(
                &mut workers,
                &path,
                config,
                &prefix,
                &right,
                cancel,
                Process::prepare,
            );
            // Publish before a locked store or a slow child exit can delay the UI.
            let _ = reply.send(result);
            ctx.request_repaint();
            workers.personal.close_async();
            // Drop the owned process here. An unfinished preparation receives
            // cancellation and winds down on its own thread.
        }));
    }
    pub fn show(&mut self, ui: &mut egui::Ui, path: &Path, config: &Config) {
        self.poll();
        ui.separator();
        ui.strong("测试预测");
        ui.small("按当前草稿测试，不会保存、上屏或用于学习。可切换上方个人预测方式后再测。");
        let lanes = [Lane::Ngram, Lane::Neural]
            .into_iter()
            .filter(|lane| lane.enabled(config))
            .map(Lane::label)
            .collect::<Vec<_>>();
        let enabled = !lanes.is_empty() || config.prediction.enabled;
        let mut path_label = lanes.join(" + ");
        if Lane::General.enabled(config) {
            if path_label.is_empty() {
                path_label.push_str(Lane::General.label());
            } else {
                path_label.push_str(" → 按需调用通用模型");
            }
        }
        if config.prediction.enabled {
            if !path_label.is_empty() {
                path_label.push_str(" → ");
            }
            path_label.push_str("词典");
        }
        ui.label(if enabled {
            path_label.as_str()
        } else {
            "预测已关闭"
        });
        let mut edited = false;
        for (label, text) in [
            ("光标前的文字", &mut self.prefix),
            ("光标后的文字", &mut self.right),
        ] {
            ui.label(label);
            let response = ui.add(
                egui::TextEdit::singleline(text)
                    .char_limit(256)
                    .desired_width(f32::INFINITY),
            );
            edited |= response.changed();
        }
        if edited {
            self.invalidate();
        }
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("正在测试…");
                if ui.button("取消测试").clicked() {
                    self.invalidate();
                }
            });
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        } else if ui
            .add_enabled(
                enabled && !self.prefix.trim().is_empty(),
                egui::Button::new("测试预测"),
            )
            .clicked()
        {
            self.start(ui.ctx().clone(), path, config);
        }
        if let Some(report) = &self.result {
            ui.label(&report.summary);
            if !report.details.is_empty() {
                ui.collapsing("单路与融合对照", |ui| {
                    ui.small("每路按原名次列出，分数为该路对合并结果的贡献。");
                    for line in report.details.lines() {
                        ui.label(line);
                    }
                });
            }
        }
    }
}

#[derive(Default)]
struct PreviewWorkers {
    personal: Queues,
    preparing: Option<Pending<Process>>,
    general: Option<Process>,
}

fn run_with(
    workers: &mut PreviewWorkers,
    path: &Path,
    config: Config,
    prefix: &str,
    right: &str,
    cancel: &AtomicBool,
    prepare: impl FnOnce(&Path, &Config, &AtomicBool) -> Result<Process, String> + Send + 'static,
) -> Result<PreviewReport, String> {
    let started = Instant::now();
    config
        .validate_for(ValidationContext::Read)
        .map_err(|e| e.to_string())?;
    let runtime = RuntimeBuilder::build(
        path.to_owned(),
        config,
        BehaviorProfile::LegacyV1,
        LoadPolicy::Reload,
    )
    .map_err(|err| err.message)?;
    let setup = started.elapsed();
    let config = &runtime.config;
    let mut note = String::new();
    let PreviewWorkers {
        personal,
        preparing,
        general,
    } = workers;
    let preload =
        Lane::General.enabled(config) && config.prediction.loading == ModelLoading::PreloadKeep;
    let prepared = |result: Result<Process, String>, note: &mut String| {
        result
            .map_err(|error| *note = format!("\n通用模型未就绪 · {error}"))
            .ok()
    };
    let mut deferred = if preload && !cancel.load(Ordering::Acquire) {
        *general = prepared(prepare(path, config, cancel), &mut note);
        None
    } else {
        Some(prepare)
    };
    if cancel.load(Ordering::Acquire) {
        return Err("已取消测试".into());
    }
    let start = Instant::now();
    let (mut session, recall) =
        Session::prediction_preview(&runtime, BehaviorProfile::LegacyV1, prefix, right);
    let request = session.prediction_request().ok_or("没有可用的预测请求")?;
    let key = request.key;
    let mut answers = personal.submit_pending(&session, &request);
    let mut unsent = Some(request);
    let report = loop {
        if cancel.load(Ordering::Acquire) {
            return Err("已取消测试".into());
        }
        answers.extend(personal.ready(&session, key));
        if unsent.is_none()
            && !session.prediction_overdue()
            && session.pending_lanes().contains(&Lane::General)
        {
            if let Some(result) = general.as_mut().and_then(|p| p.poll(key)) {
                answers.push(Answer {
                    lane: Lane::General,
                    result,
                    evidence: Default::default(),
                });
            }
        }
        match session.advance_prediction(key, std::mem::take(&mut answers), None) {
            Progress::Complete(report) => break report,
            Progress::Stale => return Err("测试请求已失效".into()),
            Progress::Pending => (),
        }
        // Admit personal results before preparing a component. Cold process
        // startup and configuration must not block the shared deadline.
        if !session.prediction_overdue() && session.pending_lanes().contains(&Lane::General) {
            if let Some(prepare) = deferred.take() {
                let (path, config) = (path.to_owned(), config.clone());
                *preparing = Some(Pending::start(move |flag, reply| {
                    let _ = reply.send(prepare(&path, &config, flag));
                }));
            }
            if let Some(result) = preparing.as_ref().and_then(Pending::poll) {
                *preparing = None;
                *general = prepared(result, &mut note);
            }
            if preparing.is_none() {
                if let Some(request) = unsent.take() {
                    match general
                        .as_mut()
                        .ok_or(Unavailable::MissingModel)
                        .and_then(|p| p.submit(request))
                    {
                        Ok(()) => session.mark_general_started(key),
                        Err(error) => answers.push(Answer::failed(Lane::General, error)),
                    }
                    continue;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let words = report
        .visible()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join("、");
    let elapsed = start.elapsed();
    let total = started.elapsed();
    let ms = |duration: Duration| duration.as_secs_f64() * 1000.;
    let general_setup = if preload {
        format!(
            "　模型准备与预热 {:.2} ms",
            ms(start.duration_since(started).saturating_sub(setup))
        )
    } else if report.lanes.iter().any(|b| b.lane == Lane::General) {
        "　按需加载计入等待时间".to_owned()
    } else {
        String::new()
    };
    let ranking_time = elapsed.saturating_sub(recall + Duration::from_micros(report.wait_us));
    let words = if words.is_empty() { "无" } else { &words };
    Ok(PreviewReport {
        summary: format!(
            "候选　{words}{note}\n等待结果 {:.2} ms　预测 {:.2} ms　总计 {:.2} ms\n准备环境 {:.2} ms{general_setup}\n词典初次召回 {:.2} ms　结果校验与回退 {:.2} ms",
            report.wait_us as f64/1000.,ms(elapsed),ms(total),ms(setup),
            ms(recall),ms(ranking_time)
        ),
        details: report.explanation(),
    })
}

#[cfg(test)]
mod tests;
