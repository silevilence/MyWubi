//! 常规设置面板。

use crate::state::AppState;
use core_engine::config::{
    CharacterWidth, CommitMode, PunctuationMode, SwitchKey, UppercaseEnglish, WidthKey,
};
use eframe::egui::{self, Ui};

const HOTKEY_OPTIONS: [(&str, &str); 11] = [
    ("comma", "逗号 (, )"),
    ("period", "句号 (.)"),
    ("semicolon", "分号 (;)"),
    ("quote", "单引号 (')"),
    ("minus", "减号 (-)"),
    ("equal", "等号 (=)"),
    ("space", "空格"),
    ("left", "Shift + ←"),
    ("right", "Shift + →"),
    ("page_down", "PageDown"),
    ("page_up", "PageUp"),
];

pub fn show(ui: &mut Ui, state: &mut AppState) {
    crate::ui_style::heading(ui, "常用输入", "按你的打字习惯调整候选、上屏方式和快捷键。");
    crate::ui_style::card(ui, "候选与上屏", |ui| {
        // 候选词个数
        ui.horizontal(|ui| {
            ui.label("候选词个数:");
            let mut count = state.config.basic.candidate_count;
            if ui
                .add(eframe::egui::Slider::new(&mut count, 1..=10))
                .changed()
            {
                state.config.basic.candidate_count = count;
                state.mark_dirty();
            }
        });

        // 上屏方式
        ui.horizontal(|ui| {
            ui.label("上屏方式:");
            let mut mode = state.config.basic.commit_mode;
            eframe::egui::ComboBox::from_id_source("commit_mode")
                .selected_text(commit_mode_label(mode))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut mode, CommitMode::SpaceFirst, "空格首选上屏");
                    ui.selectable_value(&mut mode, CommitMode::EnterCommit, "回车上屏");
                });
            if mode != state.config.basic.commit_mode {
                state.config.basic.commit_mode = mode;
                state.mark_dirty();
            }
        });

        // 中英文切换键
        ui.horizontal(|ui| {
            ui.label("中英文切换键:");
            let mut key = state.config.basic.switch_key;
            eframe::egui::ComboBox::from_id_source("switch_key")
                .selected_text(switch_key_label(key))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut key, SwitchKey::Shift, "Shift");
                    ui.selectable_value(&mut key, SwitchKey::CapsLock, "CapsLock");
                    ui.selectable_value(&mut key, SwitchKey::CtrlSpace, "Ctrl+Space");
                });
            if key != state.config.basic.switch_key {
                state.config.basic.switch_key = key;
                state.mark_dirty();
            }
        });

        // 四码唯一自动上屏
        ui.horizontal(|ui| {
            let mut auto = state.config.basic.auto_commit_unique;
            if ui.checkbox(&mut auto, "四码唯一时自动上屏").changed() {
                state.config.basic.auto_commit_unique = auto;
                state.mark_dirty();
            }
        });
        ui.horizontal(|ui| {
            let mut commit = state.config.basic.commit_on_max_code_overflow;
            if ui
                .checkbox(&mut commit, "超过最大码长时顶首选并开始下一码")
                .changed()
            {
                state.config.basic.commit_on_max_code_overflow = commit;
                state.mark_dirty();
            }
        });
        ui.horizontal(|ui| {
            let mut show = state.config.basic.show_code_hints;
            if ui
                .checkbox(&mut show, "候选编码不全时显示后续编码提示")
                .changed()
            {
                state.config.basic.show_code_hints = show;
                state.mark_dirty();
            }
        });

        ui.horizontal(|ui| {
            ui.label("当前码表万能键:");
            if let Some(error) = &state.tables.editor.load_error {
                ui.colored_label(crate::ui_style::ERROR, format!("读取失败：{error}"));
            } else if let Some(wildcard) = state.tables.editor.config.wildcard_key {
                ui.monospace(wildcard.to_string());
            } else {
                ui.label("未启用");
            }
        });
        ui.small("万能键由当前码表 YAML 头配置，请在“码表与词库”面板编辑。");
    });
    crate::ui_style::card(ui, "输入习惯", |ui| {
        if ui
            .checkbox(
                &mut state.config.basic.menu_pinyin,
                "模式菜单中输入小写字母直接进入拼音",
            )
            .changed()
        {
            state.mark_dirty();
        }
        ui.small("需配置拼音码表。仍可按数字选择其他模式。");
        ui.horizontal_wrapped(|ui| {
            ui.label("大写首字母开启临时英文");
            for (value, label) in [
                (UppercaseEnglish::Off, "关闭"),
                (UppercaseEnglish::Shift, "仅 Shift + 字母"),
                (UppercaseEnglish::All, "所有大写字母（含 CapsLock）"),
            ] {
                if ui
                    .radio_value(&mut state.config.basic.uppercase_english, value, label)
                    .changed()
                {
                    state.mark_dirty();
                }
            }
        });
        ui.small("只在没有编码时生效。回车提交原文后自动返回中文。");
        ui.horizontal_wrapped(|ui| {
            ui.label("初始字符宽度");
            for (width, label) in [
                (CharacterWidth::Half, "半角"),
                (CharacterWidth::Full, "全角"),
            ] {
                if ui
                    .radio_value(&mut state.config.basic.character_width, width, label)
                    .changed()
                {
                    state.mark_dirty();
                }
            }
            ui.separator();
            ui.label("全半角切换");
            let bindings = [
                (WidthKey::ShiftSpace, "Shift + Space"),
                (WidthKey::CtrlShiftSpace, "Ctrl + Shift + Space"),
                (WidthKey::ShiftF12, "Shift + F12"),
                (WidthKey::CtrlShiftF12, "Ctrl + Shift + F12"),
                (WidthKey::Disabled, "关闭快捷键"),
            ];
            let current = state.config.hotkey.toggle_width;
            egui::ComboBox::from_id_source("toggle_width")
                .selected_text(
                    bindings
                        .iter()
                        .find(|(key, _)| *key == current)
                        .map_or("", |b| b.1),
                )
                .show_ui(ui, |ui| {
                    for (key, label) in bindings {
                        if ui
                            .selectable_value(&mut state.config.hotkey.toggle_width, key, label)
                            .changed()
                        {
                            state.mark_dirty();
                        }
                    }
                });
        });
        if state.config.hotkey.toggle_width == WidthKey::CtrlShiftF12
            && state.config.hotkey.quick_word == core_engine::config::QuickWordKey::CtrlShiftF12
        {
            ui.colored_label(
                crate::ui_style::ERROR,
                "与快速造词快捷键冲突，请更换其中一个。",
            );
        }
        if ui
            .checkbox(
                &mut state.config.basic.ascii_punctuation_after_digit,
                "数字后使用英文标点",
            )
            .changed()
        {
            state.mark_dirty();
        }

        if ui.button("自定义标点…").clicked() {
            state.punctuation_editor = Some(state.config.basic.punctuation.rows());
        }

        // 标点输入
        ui.horizontal(|ui| {
            ui.label("标点输入:");
            let mut mode = state.config.basic.punctuation_mode;
            eframe::egui::ComboBox::from_id_source("punctuation_mode")
                .selected_text(punctuation_mode_label(mode))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut mode,
                        PunctuationMode::BufferedCommit,
                        "加入缓冲，最后一起上屏",
                    );
                    ui.selectable_value(
                        &mut mode,
                        PunctuationMode::DirectCommit,
                        "立即上屏，不进入编码",
                    );
                });
            if mode != state.config.basic.punctuation_mode {
                state.config.basic.punctuation_mode = mode;
                state.mark_dirty();
            }
        });
    });
    crate::ui_style::card(ui, "选词与翻页快捷键", |ui| {
        use core_engine::config::QuickWordKey::*;
        ui.horizontal_wrapped(|ui| {
            ui.label("快速造词");
            for (key, label) in [
                (CtrlShiftW, "Ctrl+Shift+W"),
                (CtrlShiftF12, "Ctrl+Shift+F12"),
                (Disabled, "关闭快捷键"),
            ] {
                if ui
                    .selectable_value(&mut state.config.hotkey.quick_word, key, label)
                    .changed()
                {
                    state.mark_dirty();
                }
            }
        });
        ui.label("↑ 或 ← 选上一项，↓ 或 → 选下一项。空格或回车上屏。");
        ui.small("按 F6 调整所选词的顺序，用方向键选位置，回车确认，Esc 取消。");
        ui.label("数字没有对应候选时");
        let ignored = &mut state.config.basic.ignore_unmatched_candidate_digit;
        let commit = ui.radio_value(ignored, false, "上屏本页首选，再输入数字");
        let ignore = ui.radio_value(ignored, true, "忽略数字，保留当前编码");
        if commit.changed() || ignore.changed() {
            state.mark_dirty();
        }
        ui.separator();
        ui.label("快速选词热键:");
        ui.small("候选列表显示时，可直接上屏第 2 项和第 3 项。");
        ui.horizontal(|ui| {
            ui.label("第二候选:");
            let mut select_second = state.config.hotkey.select_second.clone();
            hotkey_combo(ui, "select_second", &mut select_second);
            apply_hotkey_change(
                &mut state.config.hotkey.select_second,
                select_second,
                &mut state.dirty,
                &mut state.status_msg,
            );
        });
        ui.horizontal(|ui| {
            ui.label("第三候选:");
            let mut select_third = state.config.hotkey.select_third.clone();
            hotkey_combo(ui, "select_third", &mut select_third);
            apply_hotkey_change(
                &mut state.config.hotkey.select_third,
                select_third,
                &mut state.dirty,
                &mut state.status_msg,
            );
        });

        ui.separator();
        ui.label("翻页热键:");
        ui.horizontal(|ui| {
            ui.label("下一页:");
            let mut next = state.config.hotkey.page_next.clone();
            hotkey_combo(ui, "page_next", &mut next);
            apply_hotkey_change(
                &mut state.config.hotkey.page_next,
                next,
                &mut state.dirty,
                &mut state.status_msg,
            );
        });
        ui.horizontal(|ui| {
            ui.label("上一页:");
            let mut prev = state.config.hotkey.page_prev.clone();
            hotkey_combo(ui, "page_prev", &mut prev);
            apply_hotkey_change(
                &mut state.config.hotkey.page_prev,
                prev,
                &mut state.dirty,
                &mut state.status_msg,
            );
        });
    });
}

pub fn intelligence(ui: &mut Ui, state: &mut AppState) {
    crate::ui_style::heading(
        ui,
        "预测与学习",
        "按需启用本地学习和字词预测，管理模型与资源。",
    );
    crate::ui_style::card(ui, "个人学习", |ui| {
        if state
            .personal
            .show(ui, &state.config_path, &mut state.config.personal)
        {
            state.mark_dirty();
        }
    });
    crate::ui_style::card(ui, "字词预测", |ui| {
        let mut prediction = state.config.prediction.enabled;
        if ui
            .checkbox(&mut prediction, "通用预测（含词典，实验性）")
            .changed()
        {
            state.config.prediction.enabled = prediction;
            state.mark_dirty();
        }
        ui.small("个人预测把握高时直接显示，否则按需调用通用模型。没有合适候选时查本地词典。空格选第一项，数字键或点击选词，继续编码即忽略。默认关闭。");
        let mut count = state.config.prediction_limit() as u8;
        if ui
            .add(egui::Slider::new(&mut count, 1..=10).text("最多显示的预测词数"))
            .changed()
        {
            state.config.prediction.display_limit = count;
            state.mark_dirty();
        }
        if ui
            .add(
                egui::Slider::new(&mut state.config.prediction.min_confidence, 0..=100)
                    .text("最低置信度"),
            )
            .changed()
        {
            state.mark_dirty();
        }
        ui.small(
            "同词合并后按综合得分筛选，词典回退按匹配权重筛选。0 不额外筛选。分数不代表正确率。",
        );
        if prediction
            && state.config.prediction.model.is_some()
            && state.config.prediction.min_confidence > 0
        {
            ui.small("仅由通用模型推荐的词得分较低。想保留这些词，建议先设为 0。");
        }
        state
            .prediction_preview
            .show(ui, &state.config_path, &state.config);
        if state.models.show(ui, &state.config_path, &mut state.config) {
            state.mark_dirty();
        }
    });
}

fn commit_mode_label(m: CommitMode) -> &'static str {
    match m {
        CommitMode::SpaceFirst => "空格首选上屏",
        CommitMode::EnterCommit => "回车上屏",
    }
}

fn switch_key_label(k: SwitchKey) -> &'static str {
    match k {
        SwitchKey::Shift => "Shift",
        SwitchKey::CapsLock => "CapsLock",
        SwitchKey::CtrlSpace => "Ctrl+Space",
    }
}

fn punctuation_mode_label(m: PunctuationMode) -> &'static str {
    match m {
        PunctuationMode::BufferedCommit => "加入缓冲，最后一起上屏",
        PunctuationMode::DirectCommit => "立即上屏，不进入编码",
    }
}

fn hotkey_combo(ui: &mut Ui, id_source: &str, value: &mut String) {
    eframe::egui::ComboBox::from_id_source(id_source)
        .selected_text(hotkey_label(value))
        .show_ui(ui, |ui| {
            for (key, label) in HOTKEY_OPTIONS {
                ui.selectable_value(value, key.to_string(), label);
            }
        });
}

fn apply_hotkey_change(
    current: &mut String,
    pending: String,
    dirty: &mut bool,
    status_msg: &mut Option<String>,
) -> bool {
    if *current == pending {
        return false;
    }

    *current = pending;
    crate::state::set_dirty(dirty, status_msg);
    true
}

fn hotkey_label(k: &str) -> &'static str {
    match k {
        "comma" => "逗号 (,)",
        "period" => "句号 (.)",
        "semicolon" => "分号 (;)",
        "quote" => "单引号 (')",
        "minus" => "减号 (-)",
        "equal" => "等号 (=)",
        "space" => "空格",
        "left" => "Shift + ←",
        "right" => "Shift + →",
        "page_down" => "PageDown",
        "page_up" => "PageUp",
        _ => "未知",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_hotkey_change_updates_value_and_marks_dirty() {
        let mut current = "comma".to_string();
        let mut dirty = false;
        let mut status_msg = Some("已保存".to_string());

        let changed = apply_hotkey_change(
            &mut current,
            "period".to_string(),
            &mut dirty,
            &mut status_msg,
        );

        assert!(changed);
        assert_eq!(current, "period");
        assert!(dirty);
        assert_eq!(status_msg, None);
    }
}
