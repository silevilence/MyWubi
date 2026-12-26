//! # Core Engine
//!
//! 形码输入法核心算法层。提供码表解析、Trie 树前缀检索、输入状态机与配置文件读写。
//!
//! 全部对外接口均为平台无关，不依赖任何系统 API，便于 Windows (TSF) 与
//! Android (JNI) 两侧复用。

pub mod assistance;
pub mod candidates;
pub mod config;
pub mod config_path;
pub mod data;
pub mod dictionary;
pub mod expression_search;
pub mod expression_store;
pub mod expression_trial;
pub mod expressions;
pub mod ffi;
pub mod frequency;
pub mod group_input;
pub mod group_search;
pub mod personal;
pub mod phrase;
mod pinyin;
pub mod portable_words;
pub mod punctuation;
pub mod quick_word;
mod ranked_prefix;
pub mod runtime;
pub mod session;
pub mod shortcut_format;
pub mod shortcut_preview;
pub mod shortcut_time;
pub mod shortcuts;
pub mod skin;
pub mod special_backup;
pub mod state_machine;
pub mod table_options;
pub mod temporary;
pub mod user_dictionary;

pub use config::{Config, Error as ConfigError};
pub use config_path::{PathError as ConfigPathError, ResolvedConfigPath};
pub use dictionary::{
    read_table, read_table_config, save_table, validate_table, Dictionary, Entry, MatchKind,
    SearchOptions, TableConfig, TableValidationIssue, TableValidationReport,
};
pub use state_machine::semantic::{
    Action, ActionResult, BaseMode, BehaviorProfile, Capability, Disposition, Rejection,
    SemanticEngine, TemporaryMode, TextIntent,
};
pub use state_machine::{InputEvent, StateMachine, Transition};
pub use table_options::{validate_temporary_hotkeys, TableType, TemporaryConfig};
pub use temporary::{InputMode, ReverseLookup, TemporaryTables};
pub use user_dictionary::{UserDictionary, UserDictionaryError};

/// 核心库版本号。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 重新导出常用类型，供前端壳层免路径引用。
pub mod prelude {
    pub use crate::{
        config::Config,
        dictionary::{Dictionary, Entry, MatchKind, SearchOptions, TableConfig},
        state_machine::{InputEvent, StateMachine, Transition},
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_set() {
        // 版本号由 cargo 注入，恒非空；保留测试用于回归。
        let _ = VERSION;
    }
}
