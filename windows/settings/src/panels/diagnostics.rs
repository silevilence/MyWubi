use eframe::egui;
use std::{
    cmp::Reverse,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

const SOURCES: [&str; 3] = ["全部来源", "输入引擎", "设置程序"];
const LEVELS: [&str; 7] = [
    "全部级别",
    "警告及错误",
    "ERROR",
    "WARN",
    "INFO",
    "DEBUG",
    "TRACE",
];
const PERIODS: [&str; 3] = ["全部时间", "最近一小时", "最近一天"];
const PAGE: usize = 50;

struct Entry {
    stamp: Option<i128>,
    level: String,
    source: usize,
    text: String,
    searchable: String,
}

fn parse(bytes: &[u8], source: usize) -> Vec<Entry> {
    let mut entries = Vec::<Entry>::new();
    for line in String::from_utf8_lossy(bytes).lines() {
        let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
        let stamp = if let Some(epoch) = first.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            epoch.split_once('.').and_then(|(sec, frac)| {
                let sec = sec.parse::<i64>().ok()?;
                let millis = frac.parse::<u16>().ok()?;
                (frac.len() == 3).then_some(i128::from(sec) * 1000 + i128::from(millis))
            })
        } else {
            OffsetDateTime::parse(first, &Rfc3339)
                .ok()
                .map(|t| t.unix_timestamp_nanos() / 1_000_000)
        };
        if stamp.is_none() {
            if let Some(previous) = entries.last_mut() {
                previous.text.push('\n');
                previous.text.push_str(line);
                previous.searchable.push('\n');
                previous.searchable.push_str(&line.to_lowercase());
                continue;
            }
        }
        let date = stamp
            .and_then(|s| OffsetDateTime::from_unix_timestamp_nanos(s * 1_000_000).ok())
            .and_then(|d| {
                let offset = time::UtcOffset::local_offset_at(d).unwrap_or(time::UtcOffset::UTC);
                d.to_offset(offset).format(time::macros::format_description!(
                    "[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:3] [offset_hour sign:mandatory]:[offset_minute]"
                ))
                .ok()
            });
        let level = rest
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(['[', ']'])
            .to_owned();
        let text = match date {
            Some(date) => format!("{date} · {} · {rest}", SOURCES[source]),
            None => format!("{} · {line}", SOURCES[source]),
        };
        entries.push(Entry {
            stamp,
            level,
            source,
            searchable: text.to_lowercase(),
            text,
        });
    }
    entries
}

#[derive(Default)]
struct Snapshot {
    entries: Vec<Entry>,
    errors: Vec<String>,
}

fn read_snapshot() -> Snapshot {
    let mut result = Snapshot::default();
    let Some(dir) = crate::log::directory() else {
        result.errors.push("无法定位日志目录".into());
        return result;
    };
    let mut files = vec![
        (1, dir.join("im_engine.log")),
        (2, dir.join("settings.log")),
    ];
    // Velopack releases previously put settings.log inside current/log. Some
    // installations also have the protected engine in a separate runtime root.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin) = exe.parent() {
            let legacy = bin.join("log/settings.log");
            if legacy != files[1].1 {
                files.push((2, legacy));
            }
            if bin.join("sq.version").is_file() {
                if let Some(local) = dirs::data_local_dir() {
                    let engine = local.join("MyWubi/log/im_engine.log");
                    if engine != files[0].1 {
                        files.push((1, engine));
                    }
                }
            }
        }
    }
    for (source, path) in files {
        if path
            .metadata()
            .is_ok_and(|m| m.len() > tip_manager::diagnostic_log::SEGMENT_BYTES)
        {
            result.errors.push(format!(
                "{}的旧版日志超过容量，仅载入末尾 512 KiB。",
                SOURCES[source]
            ));
        }
        match tip_manager::diagnostic_log::snapshot(&path) {
            Ok(bytes) => result.entries.extend(parse(&bytes, source)),
            Err(e) => result
                .errors
                .push(format!("无法读取 {}：{e}", path.display())),
        }
    }
    result.entries.reverse();
    result.entries.sort_by_key(|e| Reverse(e.stamp));
    result
}

#[derive(Default)]
struct Filter {
    query: String,
    period: usize,
    level: usize,
    source: usize,
}

impl Filter {
    fn select(&self, entries: &[Entry], now: i128) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        let since = match self.period {
            1 => Some(now - 3_600_000),
            2 => Some(now - 86_400_000),
            _ => None,
        };
        entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                (self.source == 0 || self.source == e.source)
                    && (self.level == 0
                        || if self.level == 1 {
                            matches!(e.level.as_str(), "WARN" | "ERROR")
                        } else {
                            e.level == LEVELS[self.level]
                        })
                    && since.is_none_or(|min| e.stamp.is_some_and(|s| s >= min && s <= now))
                    && e.searchable.contains(&query)
            })
            .map(|(index, _)| index)
            .collect()
    }
}

fn export<'a>(path: &Path, entries: impl Iterator<Item = &'a Entry>) -> io::Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    for entry in entries {
        writeln!(file, "{}", entry.text)?;
    }
    file.persist(path)?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct LogPanel {
    snapshot: Option<Snapshot>,
    loading: Option<mpsc::Receiver<Snapshot>>,
    filter: Filter,
    matches: Vec<usize>,
    page: usize,
    status: String,
}

impl LogPanel {
    pub(crate) fn refresh(&mut self) {
        if self.loading.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.loading = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(read_snapshot());
        });
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui) {
        self.show_with_picker(ui, || {
            rfd::FileDialog::new()
                .add_filter("文本", &["txt"])
                .set_file_name("MyWubi-诊断日志.txt")
                .save_file()
        });
    }

    fn show_with_picker(&mut self, ui: &mut egui::Ui, mut pick: impl FnMut() -> Option<PathBuf>) {
        ui.heading("诊断日志");
        if self.snapshot.is_none() && self.loading.is_none() {
            self.refresh();
        }
        let mut changed = false;
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(snapshot) => {
                    self.snapshot = Some(snapshot);
                    self.loading = None;
                    self.status.clear();
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => ui
                    .ctx()
                    .request_repaint_after(std::time::Duration::from_millis(40)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.loading = None;
                    self.snapshot = Some(Snapshot::default());
                    self.status = "日志读取中断，请刷新重试".into();
                    changed = true;
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("搜索");
            changed |= ui.text_edit_singleline(&mut self.filter.query).changed();
            if ui
                .add_enabled(self.loading.is_none(), egui::Button::new("刷新"))
                .clicked()
            {
                self.refresh();
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (name, index, labels) in [
                ("时间", &mut self.filter.period, PERIODS.as_slice()),
                ("级别", &mut self.filter.level, LEVELS.as_slice()),
                ("来源", &mut self.filter.source, SOURCES.as_slice()),
            ] {
                egui::ComboBox::from_id_source(name)
                    .width(108.0)
                    .selected_text(labels[*index])
                    .show_ui(ui, |ui| {
                        for (i, label) in labels.iter().enumerate() {
                            changed |= ui.selectable_value(index, i, *label).changed();
                        }
                    });
            }
        });
        let Some(snapshot) = &self.snapshot else {
            ui.label("正在读取日志…");
            return;
        };
        if changed {
            self.page = 0;
            self.matches = self.filter.select(
                &snapshot.entries,
                OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000,
            );
        }
        for error in &snapshot.errors {
            ui.colored_label(crate::ui_style::ERROR, error);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "匹配 {} / {} 条",
                self.matches.len(),
                snapshot.entries.len()
            ));
            for (all, label, enabled) in [
                (false, "导出当前结果", !self.matches.is_empty()),
                (true, "导出全部日志", !snapshot.entries.is_empty()),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    if let Some(path) = pick() {
                        let result = if all {
                            export(&path, snapshot.entries.iter())
                        } else {
                            export(&path, self.matches.iter().map(|&i| &snapshot.entries[i]))
                        };
                        self.status = match result {
                            Ok(()) => format!("已导出到 {}", path.display()),
                            Err(e) => format!("导出失败：{e}"),
                        };
                    }
                }
            }
        });
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
        if snapshot.entries.is_empty() {
            ui.label("暂无日志，使用输入法后可刷新查看。");
            return;
        }
        if self.matches.is_empty() {
            ui.label("没有匹配的记录，请调整搜索词或筛选条件。");
            return;
        }
        let pages = self.matches.len().div_ceil(PAGE);
        if pages > 1 {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.page > 0, egui::Button::new("上一页"))
                    .clicked()
                {
                    self.page -= 1;
                }
                ui.label(format!("第 {} / {pages} 页", self.page + 1));
                if ui
                    .add_enabled(self.page + 1 < pages, egui::Button::new("下一页"))
                    .clicked()
                {
                    self.page += 1;
                }
            });
        }
        for &index in self.matches.iter().skip(self.page * PAGE).take(PAGE) {
            ui.separator();
            ui.add(
                egui::Label::new(&snapshot.entries[index].text)
                    .wrap(true)
                    .selectable(true),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Render a real egui panel and drive its widgets without taking desktop focus.
    #[test]
    fn search_and_filter_widgets_update_visible_rows() {
        use egui::{Event, Modifiers, PointerButton, Pos2};
        let ctx = egui::Context::default();
        let mut panel = LogPanel::default();
        let (tx, rx) = mpsc::channel();
        let bytes =
            b"[1704067200.123] [WARN] [reload] Alpha\n[1704067201.123] [INFO] [reload] Beta\n";
        tx.send(Snapshot {
            entries: parse(bytes, 1),
            errors: vec![],
        })
        .unwrap();
        panel.loading = Some(rx);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("export.txt");
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(660., 610.),
                )),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| panel.show_with_picker(ui, || Some(path.clone())));
            })
            .shapes
            .into_iter()
            .filter_map(|shape| {
                if let egui::Shape::Text(t) = shape.shape {
                    Some((t.galley.job.text.clone(), t.visual_bounding_rect().center()))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
        };
        let find = |labels: &Vec<(String, Pos2)>, name: &str| {
            labels
                .iter()
                .find(|(s, _)| s == name)
                .unwrap_or_else(|| panic!("missing {name}: {labels:?}"))
                .1
        };
        let click = |pos| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        let initial = frame(vec![]);
        find(&initial, "匹配 2 / 2 条");
        let menu = find(&initial, "全部级别");
        frame(click(menu));
        let options = frame(vec![]);
        frame(click(find(&options, "警告及错误")));
        let filtered = frame(vec![]);
        find(&filtered, "匹配 1 / 2 条");
        assert!(filtered.iter().any(|(s, _)| s.contains("Alpha")));
        assert!(!filtered.iter().any(|(s, _)| s.contains("Beta")));
        frame(click(find(&filtered, "搜索") + egui::vec2(48., 0.)));
        let empty = frame(vec![Event::Text("missing".into())]);
        find(&empty, "没有匹配的记录，请调整搜索词或筛选条件。");
        frame(vec![Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
        let recovered = frame(vec![Event::Text("alpha".into())]);
        find(&recovered, "匹配 1 / 2 条");
        frame(click(find(&recovered, "导出当前结果")));
        let filtered_text = std::fs::read_to_string(&path).unwrap();
        assert!(filtered_text.contains("Alpha"));
        assert!(!filtered_text.contains("Beta"));
        let labels = frame(vec![]);
        frame(click(find(&labels, "导出全部日志")));
        let all_text = std::fs::read_to_string(&path).unwrap();
        assert!(all_text.contains("Alpha") && all_text.contains("Beta"));
    }

    #[test]
    fn filters_both_log_formats_and_exports_exact_matches() {
        let mut rows = parse(
            "[1704067200.123] [WARN] [reload] 码表 missing\n".as_bytes(),
            1,
        );
        rows.extend(parse(
            b"2024-01-01T00:00:00Z [ERROR] Missing file\ncontinued\n",
            2,
        ));
        let filter = Filter {
            query: "MISS".into(),
            period: 1,
            level: 1,
            source: 2,
        };
        assert_eq!(filter.select(&rows, 1704067200123), vec![1]);
        assert!(filter.select(&rows, 1704070800001).is_empty());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.txt");
        export(&path, [&rows[1]].into_iter()).unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            format!("{}\n", rows[1].text)
        );
        assert!(rows[1].text.ends_with("continued"));
    }
}
