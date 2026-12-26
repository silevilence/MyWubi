//! 配置面板分发。

pub mod about;
pub mod appearance;
pub mod backup;
pub mod basic;
pub(crate) mod diagnostics;
pub mod dictionary;
pub mod expression_trial;
mod punctuation;
pub mod shortcuts;
mod special_backup;
pub mod special_input;
pub mod tip_manager;

use crate::state::{AppState, Panel};
use eframe::egui::Ui;

/// 渲染当前激活面板。
pub fn show_active(ui: &mut Ui, state: &mut AppState) {
    if state.punctuation_editor.is_some() {
        return punctuation::show(ui, state);
    }
    match state.active_panel {
        Panel::Basic => basic::show(ui, state),
        Panel::Intelligence => basic::intelligence(ui, state),
        Panel::Appearance => appearance::show(ui, state),
        Panel::Dictionary => dictionary::show(ui, state),
        Panel::SpecialInput => special_input::show(ui, state),
        Panel::TipManager => tip_manager::show(ui, state),
        Panel::Diagnostics => state.diagnostics.show(ui),
        Panel::Backup => backup::show(ui, state),
        Panel::About => about::show(ui, state),
    }
}
