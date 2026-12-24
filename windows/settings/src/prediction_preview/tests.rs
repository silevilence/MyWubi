use super::*;

fn run(
    path: &Path,
    config: Config,
    prefix: &str,
    right: &str,
    cancel: &AtomicBool,
) -> Result<PreviewReport, String> {
    run_with(
        &mut PreviewWorkers::default(),
        path,
        config,
        prefix,
        right,
        cancel,
        Process::prepare,
    )
}

#[test]
fn changing_the_draft_discards_a_finished_but_unread_result() {
    let (tx, reply) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut panel = Panel {
        pending: Some(Pending {
            cancel: cancel.clone(),
            reply,
        }),
        result: Some(PreviewReport {
            summary: "上次测试".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    tx.send(Err("旧草稿".into())).unwrap();
    panel.invalidate();
    panel.poll();
    assert!(cancel.load(Ordering::Acquire));
    assert!(panel.result.is_none());
    assert!(panel.pending.is_none());
}

#[test]
fn panel_returns_fallback_while_a_cold_personal_store_is_locked() {
    // The profile must be private to this test even for portable paths.
    let root = tempfile::tempdir_in(dirs::data_local_dir().unwrap()).unwrap();
    let path = root.path().join("config.toml");
    let store = core_engine::config_path::personal_store_path(&path).unwrap();
    assert!(store.starts_with(root.path()));
    std::fs::create_dir(&store).unwrap();
    std::fs::write(store.join("model.json"), "{}").unwrap();
    let lock = std::fs::File::create(store.join("store.lock")).unwrap();
    lock.lock().unwrap();
    let mut config = Config::default();
    config.dictionary.system_table = "sample.dict".into();
    config.dictionary.enable_user_dict = false;
    std::fs::write(root.path().join("sample.dict"), "bjd\t北京大学\n").unwrap();
    config.prediction.enabled = true;
    config.prediction.wait_ms = 100;
    config.personal.predict = true;
    config.personal.prediction_mode = core_engine::personal::PredictionMode::Both;

    let mut panel = Panel::default();
    panel.start(egui::Context::default(), &path, &config);
    // Hold the lock through the receive. Checking report.wait_us would miss
    // synchronous shutdown that happens between measuring and publishing.
    let reply = panel
        .pending
        .as_ref()
        .unwrap()
        .reply
        .recv_timeout(Duration::from_secs(2));
    drop(lock);
    let report = reply.expect("preview blocked on cleanup").unwrap();
    assert!(
        report.details.contains("超时") && report.details.contains("回退词典"),
        "{report:?}"
    );
    assert!(report.summary.contains("大学"), "{report:?}");
}

#[test]
fn preview_respects_draft_filters_without_saving_or_requiring_components() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let mut config = Config::default();
    config.dictionary.system_table = "sample.dict".into();
    config.dictionary.enable_user_dict = false;
    std::fs::write(
        root.path().join("sample.dict"),
        "b\t北\nbj\t北京\nbjd\t北京大学\n",
    )
    .unwrap();
    config.save(&path).unwrap();
    let saved = std::fs::read(&path).unwrap();
    config.prediction.enabled = true;
    config.prediction.display_limit = 1;
    config.personal.predict = true;
    config.personal.prediction_mode = core_engine::personal::PredictionMode::Both;
    config.prediction.model = Some(core_engine::config::ModelSelection {
        id: "absent".into(),
        version: "v1".into(),
    });
    let cancel = AtomicBool::new(false);
    let report = run(&path, config.clone(), "北京", "", &cancel).unwrap();
    for text in ["通用模型未就绪", "等待结果", "总计"] {
        assert!(report.summary.contains(text), "{report:?}");
    }
    for text in [
        "回退词典",
        "第 1 名",
        "超过数量上限",
        "轻量网络",
        "个人词频",
    ] {
        assert!(report.details.contains(text), "{report:?}");
    }
    assert!(!report.details.contains("第 2 名"));
    config.prediction.min_confidence = 100;
    let strict = run(&path, config.clone(), "北京", "", &cancel).unwrap();
    assert!(
        strict.summary.starts_with("候选　无") && strict.details.contains("低于最低置信度"),
        "{strict:?}"
    );
    cancel.store(true, Ordering::Release);
    assert!(run(&path, config, "北京", "", &cancel).is_err());
    assert_eq!(std::fs::read(path).unwrap(), saved);
}

#[test]
fn slow_on_demand_setup_is_cancelled_at_the_shared_deadline() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let mut config = Config::default();
    config.dictionary.system_table = "sample.dict".into();
    config.dictionary.enable_user_dict = false;
    std::fs::write(root.path().join("sample.dict"), "bjd\t北京大学\n").unwrap();
    config.prediction.enabled = true;
    config.prediction.loading = ModelLoading::OnDemand;
    config.prediction.model = Some(core_engine::config::ModelSelection {
        id: "slow".into(),
        version: "v1".into(),
    });
    config.prediction.wait_ms = 100;
    let (done, stopped) = mpsc::channel();
    let report = run_with(
        &mut PreviewWorkers::default(),
        &path,
        config,
        "北京",
        "",
        &AtomicBool::new(false),
        move |_, _, cancel| {
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until && !cancel.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(2));
            }
            let _ = done.send(cancel.load(Ordering::Acquire));
            Err("慢启动".into())
        },
    )
    .unwrap();
    assert!(stopped.recv_timeout(Duration::from_secs(1)).unwrap());
    assert!(
        report.details.contains("超时") && report.details.contains("回退词典"),
        "{report:?}"
    );
    assert!(
        report.summary.contains("大学") && !report.summary.contains("慢启动"),
        "{report:?}"
    );
}

// Exercise the real panel and background job without opening a desktop window.
#[test]
fn preview_and_expand_the_comparison_in_light_and_compact_dark_layouts() {
    use egui::{Event, FullOutput, Pos2, RawInput, Rect, Shape};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let mut config = Config::default();
    config.dictionary.system_table = "sample.dict".into();
    config.dictionary.enable_user_dict = false;
    config.prediction.enabled = true;
    config.prediction.display_limit = 1;
    std::fs::write(root.path().join("sample.dict"), "bjd\t北京大学\n").unwrap();
    for (dark, width, scale) in [(false, 740., 1.), (true, 355., 1.35)] {
        let ctx = egui::Context::default();
        crate::fonts::load_chinese_fonts(&ctx);
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        ctx.style_mut(|style| {
            style.animation_time = 0.;
            for font in style.text_styles.values_mut() {
                font.size *= scale;
            }
        });
        let mut panel = Panel::default();
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 1900.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        panel.show(ui, &path, &config);
                    });
                },
            )
        };
        let find = |output: &FullOutput, label: &str| {
            output.shapes.iter().rev().find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.job.text.contains(label) => {
                    let rect = t.visual_bounding_rect();
                    assert!(rect.right() <= width, "{label} outside {width} at {rect:?}");
                    Some(rect.center())
                }
                _ => None,
            })
        };
        let click = |pos, pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Default::default(),
                },
            ]
        };
        for label in ["测试预测", "单路与融合对照"] {
            let deadline = Instant::now() + Duration::from_secs(5);
            let pos = loop {
                if let Some(pos) = find(&frame(vec![]), label) {
                    break pos;
                }
                assert!(Instant::now() < deadline, "missing {label}");
                std::thread::sleep(Duration::from_millis(10));
            };
            frame(click(pos, true));
            frame(click(pos, false));
        }
        let output = frame(vec![]);
        for label in ["候选　", "总计", "词典 ·", "第 1 名", "超过数量上限"] {
            assert!(find(&output, label).is_some(), "missing {label}");
        }
        assert!(!path.exists());
    }
}

/// Reuses the packaged and verified CPU worker. No download or daily profile.
#[cfg(windows)]
#[test]
#[ignore = "requires a dedicated preview configuration and local Qwen component"]
fn preview_using_packaged_worker() {
    let path = std::path::PathBuf::from(
        std::env::var_os("MYWUBI_PREDICTION_PREVIEW_CONFIG").expect("explicit fixture"),
    );
    let mut config = Config::load(&path).unwrap();
    config.personal.predict = false;
    config.prediction.loading = core_engine::config::ModelLoading::PreloadKeep;
    config.prediction.wait_ms = 1000;
    let saved = std::fs::read(&path).unwrap();
    let report = run(&path, config, "北京", "", &AtomicBool::new(false)).unwrap();
    assert!(
        report.details.contains("通用模型 ·") && report.details.contains("第 1 名　市"),
        "{report:?}"
    );
    assert!(!report.details.contains("回退词典"), "{report:?}");
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    println!("{}\n{}", report.summary, report.details);
}
