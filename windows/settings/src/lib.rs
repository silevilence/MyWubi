//! # settings
//!
//! MyWubi 配置程序库层（便于单元测试）。

mod android_skin_preview;
pub mod app;
pub mod color_picker;
pub mod config_path;
pub mod elevation;
pub mod expression_catalog;
mod expression_preview;
pub mod fonts;
mod keyboard_editor;
mod keyboard_gestures;
pub mod log;
pub mod model_catalog;
mod model_components;
mod model_downloads;
pub mod panels;
pub mod personal_panel;
pub mod phrase_ui;
mod prediction_preview;
pub mod quick_word;
pub mod save;
#[cfg(windows)]
pub mod skin_association;
pub mod skin_editor;
pub mod skin_file;
mod skin_image_editor;
pub mod skin_mcp;
pub mod state;
pub mod vpk;

pub mod table_session;

pub mod model_trial;

pub mod automation;
pub mod skin_app;
pub mod ui_style;

#[cfg(windows)]
pub mod tray_activation;
pub mod ui_capture;
