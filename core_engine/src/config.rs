//! `config.toml` 配置文件解析与序列化。
//!
//! 采用 `serde` + `toml` 双端统一格式，Windows settings.exe 与 Android
//! Compose 配置界面均读写同一份结构。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// 配置读取/写入过程中可能出现的错误。
#[derive(Debug, Error)]
pub enum Error {
    #[error("无法读取配置文件 {0}: {1}")]
    Io(PathBuf, String),
    #[error("配置文件格式错误: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("配置项 `{0}` 非法: {1}")]
    Invalid(String, String),
}

/// 全局配置根。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub basic: Basic,
    #[serde(default)]
    pub appearance: Appearance,
    #[serde(default)]
    pub skins: crate::skin::preferences::SkinConfig,
    #[serde(default)]
    pub dictionary: DictionaryCfg,
    #[serde(default)]
    pub hotkey: Hotkey,
    #[serde(default)]
    pub prediction: PredictionConfig,
    #[serde(default)]
    pub expressions: crate::expressions::ExpressionsConfig,
    #[serde(default)]
    pub shortcuts: crate::shortcuts::ShortcutConfig,
    #[serde(default)]
    pub personal: crate::personal::PersonalConfig,
    #[serde(default)]
    pub frequency: crate::frequency::FrequencyConfig,
}

/// Word predictions are independent of code-candidate sorting and disabled by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PredictionConfig {
    pub enabled: bool,
    /// Portable package identity, never a device-local absolute model path.
    pub model: Option<ModelSelection>,
    pub wait_ms: u16,
    pub threads: u8,
    pub max_candidates: u8,
    /// Zero follows the ordinary candidate count for older configurations.
    pub display_limit: u8,
    /// Minimum final score after merging identical proposals, in hundredths.
    pub min_confidence: u8,
    pub idle_seconds: u16,
    pub loading: ModelLoading,
    pub device: ModelDevice,
    /// Backend-local device name (for example Vulkan0), never a library path.
    pub device_name: String,
}
impl PredictionConfig {
    /// Package-specific safety/acceptance policy is still enforced by the
    /// backend. The user threshold is applied once to the combined score.
    pub fn for_recall(&self) -> Self {
        Self {
            min_confidence: 0,
            ..self.clone()
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelDevice {
    #[default]
    Cpu,
    Auto,
    Hexagon,
    Vulkan,
    Cuda,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelLoading {
    #[default]
    OnDemand,
    PreloadKeep,
}
impl Default for PredictionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model: None,
            wait_ms: 200,
            threads: 2,
            max_candidates: 16,
            display_limit: 0,
            min_confidence: 0,
            idle_seconds: 60,
            loading: ModelLoading::OnDemand,
            device: ModelDevice::Cpu,
            device_name: String::new(),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSelection {
    pub id: String,
    pub version: String,
}
impl ModelSelection {
    pub fn valid(&self) -> bool {
        [&self.id, &self.version].into_iter().all(|s| {
            !s.is_empty()
                && s.len() <= 64
                && !s.contains("--")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
    }
    pub fn directory_name(&self) -> Option<String> {
        self.valid()
            .then(|| format!("{}--{}", self.id, self.version))
    }
}

/// Effective engine settings. No parallel on-disk schema is introduced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineOptions {
    pub auto_commit_unique: bool,
    pub commit_on_max_code_overflow: bool,
    pub show_code_hints: bool,
    pub system_table: PathBuf,
    pub user_table: PathBuf,
    pub enable_user_dict: bool,
}

/// Windows presentation/key options projected from the original file.
#[derive(Debug, Clone)]
pub struct DesktopOptions {
    pub candidate_count: u8,
    pub appearance: Appearance,
    pub hotkey: Hotkey,
    pub switch_key: SwitchKey,
}

/// Active resource validation is performed by the runtime builder separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ValidationContext {
    Read,
    DesktopSave,
    TouchSave,
    ActiveResources,
}

/// 基础行为配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Basic {
    /// 候选词显示个数 (1..=10)。
    #[serde(default = "default_candidate_count")]
    pub candidate_count: u8,
    /// 上屏方式。
    #[serde(default)]
    pub commit_mode: CommitMode,
    /// 中英文切换键。
    #[serde(default = "default_switch_key")]
    pub switch_key: SwitchKey,
    /// 四码唯一时自动上屏。
    #[serde(default = "default_true")]
    pub auto_commit_unique: bool,
    /// 超过码表最大码长时，已有候选则自动上屏首选并开始下一轮编码。
    #[serde(default = "default_true")]
    pub commit_on_max_code_overflow: bool,
    /// 候选编码不全时显示后续编码提示。
    #[serde(default = "default_true")]
    pub show_code_hints: bool,
    /// 模式菜单中用第一个小写字母开始临时拼音。
    #[serde(default = "default_true")]
    pub menu_pinyin: bool,
    /// 中文主模式无码时，哪些大写字母可以开始临时英文。
    #[serde(default)]
    pub uppercase_english: UppercaseEnglish,
    /// 每次启动时的字符宽度，运行中切换不写回配置。
    #[serde(default)]
    pub character_width: CharacterWidth,
    /// 中文标点的自定义行，未设置的键沿用内置输出。
    #[serde(default)]
    pub punctuation: crate::punctuation::Punctuation,
    /// 标点输入处理策略。
    #[serde(default)]
    pub punctuation_mode: PunctuationMode,
    /// Type ASCII punctuation immediately after a digit key that inserted text.
    #[serde(default)]
    pub ascii_punctuation_after_digit: bool,
    /// Ignore an unassigned candidate number during keyboard selection.
    #[serde(default)]
    pub ignore_unmatched_candidate_digit: bool,
}

/// 上屏方式。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum CommitMode {
    /// 空格首选上屏。
    #[default]
    #[serde(rename = "space_first")]
    SpaceFirst,
    /// 回车上屏。
    #[serde(rename = "enter_commit")]
    EnterCommit,
}

/// 中英文切换键。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SwitchKey {
    #[default]
    #[serde(rename = "shift")]
    Shift,
    #[serde(rename = "caps_lock")]
    CapsLock,
    #[serde(rename = "ctrl_space")]
    CtrlSpace,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UppercaseEnglish {
    Off,
    #[default]
    Shift,
    All,
}

/// 只用于直接输入的字符。候选文本、编码和临时英文不做整串转换。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CharacterWidth {
    #[default]
    Half,
    Full,
}

impl CharacterWidth {
    pub fn direct(self, c: char) -> char {
        match (self, c) {
            (Self::Full, ' ') => '\u{3000}',
            (Self::Full, 'a'..='z' | 'A'..='Z' | '0'..='9') => {
                char::from_u32(c as u32 + 0xfee0).unwrap_or(c)
            }
            _ => c,
        }
    }
}

/// 标点输入处理策略。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum PunctuationMode {
    /// 标点先加入原始输入缓冲，最后与编码一起按原样上屏。
    #[default]
    #[serde(rename = "buffered_commit")]
    BufferedCommit,
    /// 标点立即透传给应用，不加入当前编码缓冲。
    #[serde(rename = "direct_commit")]
    DirectCommit,
}

/// 外观样式。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Appearance {
    /// 候选框字体大小 (pt)。
    #[serde(default = "default_font_size")]
    pub font_size: u16,
    /// 主色 (ARGB)。
    #[serde(default = "default_primary")]
    pub primary_color: u32,
    /// 背景色 (ARGB)。
    #[serde(default = "default_background")]
    pub background_color: u32,
    /// 候选项高亮色 (ARGB)。
    #[serde(default = "default_highlight")]
    pub highlight_color: u32,
}

/// 码表/词库配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictionaryCfg {
    /// 系统码表文件路径（相对配置文件或绝对路径）。
    #[serde(default = "default_system_table")]
    pub system_table: PathBuf,
    /// 用户词库文件路径（可读写）。
    #[serde(default = "default_user_table")]
    pub user_table: PathBuf,
    /// 启用精确匹配优先。
    #[serde(default = "default_true")]
    pub enable_exact_match: bool,
    /// 启用模糊音（预留给音码输入法）。
    #[serde(default)]
    pub enable_fuzzy: bool,
    /// 启用用户词库功能（词库数据在 config 外单独保存）。
    #[serde(default)]
    pub enable_user_dict: bool,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickWordKey {
    #[default]
    CtrlShiftW,
    CtrlShiftF12,
    Disabled,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidthKey {
    #[default]
    ShiftSpace,
    CtrlShiftSpace,
    ShiftF12,
    CtrlShiftF12,
    Disabled,
}

/// 快捷键配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hotkey {
    #[serde(default)]
    pub toggle_width: WidthKey,
    #[serde(default)]
    pub quick_word: QuickWordKey,
    /// 下一页键。
    #[serde(default = "default_page_next")]
    pub page_next: String,
    /// 上一页键。
    #[serde(default = "default_page_prev")]
    pub page_prev: String,
    /// 快速选择第二候选。
    #[serde(default = "default_select_second")]
    pub select_second: String,
    /// 快速选择第三候选。
    #[serde(default = "default_select_third")]
    pub select_third: String,
    /// 二三级简码切换。
    #[serde(default = "default_toggle_simplify")]
    pub toggle_simplify: String,
}

impl Default for Basic {
    fn default() -> Self {
        Self {
            candidate_count: default_candidate_count(),
            commit_mode: CommitMode::SpaceFirst,
            switch_key: default_switch_key(),
            auto_commit_unique: true,
            commit_on_max_code_overflow: true,
            show_code_hints: true,
            menu_pinyin: true,
            uppercase_english: UppercaseEnglish::default(),
            character_width: CharacterWidth::default(),
            punctuation: Default::default(),
            punctuation_mode: PunctuationMode::BufferedCommit,
            ascii_punctuation_after_digit: false,
            ignore_unmatched_candidate_digit: false,
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            font_size: default_font_size(),
            primary_color: default_primary(),
            background_color: default_background(),
            highlight_color: default_highlight(),
        }
    }
}

impl Default for DictionaryCfg {
    fn default() -> Self {
        Self {
            system_table: default_system_table(),
            user_table: default_user_table(),
            enable_exact_match: true,
            enable_fuzzy: false,
            enable_user_dict: false,
        }
    }
}

impl Hotkey {
    pub fn width_conflicts_with_quick_word(&self) -> bool {
        self.toggle_width == WidthKey::CtrlShiftF12 && self.quick_word == QuickWordKey::CtrlShiftF12
    }
}

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            toggle_width: WidthKey::default(),
            quick_word: Default::default(),
            page_next: default_page_next(),
            page_prev: default_page_prev(),
            select_second: default_select_second(),
            select_third: default_select_third(),
            toggle_simplify: default_toggle_simplify(),
        }
    }
}

fn default_candidate_count() -> u8 {
    5
}
fn default_true() -> bool {
    true
}
fn default_switch_key() -> SwitchKey {
    SwitchKey::Shift
}
fn default_font_size() -> u16 {
    14
}
fn default_primary() -> u32 {
    0xFF1E88E5
}
fn default_background() -> u32 {
    0xFFFFFFFF
}
fn default_highlight() -> u32 {
    0xFFFFD54F
}
fn default_system_table() -> PathBuf {
    PathBuf::from("tables/wubi86.dict")
}
fn default_user_table() -> PathBuf {
    PathBuf::from("tables/user.dict")
}
fn default_page_next() -> String {
    "comma".into()
}
fn default_page_prev() -> String {
    "period".into()
}
fn default_select_second() -> String {
    "semicolon".into()
}
fn default_select_third() -> String {
    "quote".into()
}
fn default_toggle_simplify() -> String {
    "ctrl_shift_s".into()
}

impl Config {
    /// Project effective shared behavior without activating retained legacy fields.
    pub fn engine_options(&self) -> EngineOptions {
        EngineOptions {
            auto_commit_unique: self.basic.auto_commit_unique,
            commit_on_max_code_overflow: self.basic.commit_on_max_code_overflow,
            show_code_hints: self.basic.show_code_hints,
            system_table: self.dictionary.system_table.clone(),
            user_table: self.dictionary.user_table.clone(),
            enable_user_dict: self.dictionary.enable_user_dict,
        }
    }

    /// Desktop-only presentation and physical key bindings retain their defaults.
    pub fn desktop_options(&self) -> DesktopOptions {
        DesktopOptions {
            candidate_count: self.basic.candidate_count,
            appearance: self.appearance.clone(),
            hotkey: self.hotkey.clone(),
            switch_key: self.basic.switch_key,
        }
    }

    pub fn prediction_limit(&self) -> usize {
        match self.prediction.display_limit {
            0 => usize::from(self.basic.candidate_count),
            limit => usize::from(limit),
        }
    }

    /// Validation depends on the operation, not the calling operating system.
    pub fn validate_for(&self, context: ValidationContext) -> Result<(), Error> {
        self.validate()?;
        if context == ValidationContext::DesktopSave {
            self.validate_hotkey_conflicts()?;
        }
        Ok(())
    }

    /// Retained values are serialized unchanged; these names are diagnostics only.
    pub fn inactive_fields(&self) -> &'static [&'static str] {
        &[
            "basic.commit_mode",
            "basic.punctuation_mode",
            "dictionary.enable_exact_match",
            "dictionary.enable_fuzzy",
            "hotkey.toggle_simplify",
        ]
    }

    /// 从 TOML 字符串解析。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(text: &str) -> Result<Self, Error> {
        let cfg = toml::from_str::<Config>(text)?.canonicalized()?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// 从文件加载。
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self, Error> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Io(path.to_path_buf(), e.to_string()))?;
        Self::from_str(&text)
    }

    /// 序列化为 TOML 字符串。
    pub fn to_string_toml(&self) -> Result<String, Error> {
        toml::to_string_pretty(&self.canonicalized()?)
            .map_err(|e| Error::Invalid("serialize".into(), e.to_string()))
    }

    /// Shared normalization for disk and JSON clients; never mutates a failing draft.
    pub fn canonicalized(&self) -> Result<Self, Error> {
        let mut normalized = self.clone();
        normalized.shortcuts.rules = self.validated_shortcuts()?;
        Ok(normalized)
    }

    fn validated_shortcuts(&self) -> Result<Vec<crate::shortcuts::ShortcutRule>, Error> {
        crate::shortcuts::validate_structure(&self.shortcuts.rules).map_err(|error| {
            let field = match error.rule {
                Some(index) => format!("shortcuts.rules[{index}].{}", error.field),
                None => "shortcuts.rules".into(),
            };
            Error::Invalid(field, error.message)
        })
    }

    /// 安全写入：先写入临时文件再原子性改名，避免写入中断损坏原配置。
    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<(), Error> {
        self.save_for(path, ValidationContext::DesktopSave)
    }

    /// Explicit save context for clients that do not use desktop shortcuts.
    pub fn save_for<P: AsRef<Path>>(
        &self,
        path: P,
        context: ValidationContext,
    ) -> Result<(), Error> {
        let path = path.as_ref();
        self.validate_for(context)?;
        self.validate_resource_selection(path)?;
        let text = self.to_string_toml()?;
        crate::data::atomic_write(path, text.as_bytes())
            .map_err(|e| Error::Io(path.to_path_buf(), e.to_string()))?;
        Ok(())
    }

    /// Validate resource choices before writing any member of a configuration bundle.
    /// Disabled expression resources are deliberately not opened.
    pub fn validate_resource_selection(&self, path: &Path) -> Result<(), Error> {
        let main = crate::config_path::resolve_resource_path(path, &self.dictionary.system_table);
        // Preserve first-run missing-resource behavior, but never save an expression as main.
        if let Err(crate::dictionary::DictError::ExpressionResource) =
            crate::read_table_config(&main)
        {
            return Err(Error::Invalid(
                "dictionary.system_table".into(),
                crate::dictionary::DictError::ExpressionResource.to_string(),
            ));
        }
        let resources = crate::expressions::ExpressionResources::load(path, &self.expressions);
        if let Some(error) = resources.errors().next() {
            return Err(Error::Invalid("expressions".into(), error.to_owned()));
        }
        Ok(())
    }

    /// 写入前的完整校验；允许多个文件的保存协调者先完成预检。
    pub fn validate_for_save(&self) -> Result<(), Error> {
        self.validate_for(ValidationContext::DesktopSave)
    }

    /// 语义校验。
    fn validate(&self) -> Result<(), Error> {
        self.basic.punctuation.validate()?;
        for preference in [&self.skins.windows, &self.skins.android] {
            preference
                .validate()
                .map_err(|e| Error::Invalid("skins".into(), e.to_string()))?;
        }
        self.validated_shortcuts()?;
        if !(1..=128).contains(&self.personal.max_mb)
            || !(1..=3650).contains(&self.personal.retention_days)
        {
            return Err(Error::Invalid(
                "personal".into(),
                "容量应为 1～128 MB，保留期限应为 1～3650 天".into(),
            ));
        }
        let p = &self.prediction;
        if !(50..=1000).contains(&p.wait_ms)
            || !(1..=4).contains(&p.threads)
            || !(1..=64).contains(&p.max_candidates)
            || p.display_limit > 10
            || p.min_confidence > 100
            || !(10..=600).contains(&p.idle_seconds)
            || p.device_name.len() > 64
            || !p
                .device_name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            || p.model.as_ref().is_some_and(|m| !m.valid())
        {
            return Err(Error::Invalid(
                "prediction".into(),
                "模型标识或等待/资源预算超出范围".into(),
            ));
        }
        if self.basic.candidate_count == 0 || self.basic.candidate_count > 10 {
            return Err(Error::Invalid(
                "basic.candidate_count".into(),
                "应位于 1..=10".into(),
            ));
        }
        if self.appearance.font_size == 0 {
            return Err(Error::Invalid(
                "appearance.font_size".into(),
                "不能为 0".into(),
            ));
        }
        Ok(())
    }

    fn validate_hotkey_conflicts(&self) -> Result<(), Error> {
        if self.hotkey.width_conflicts_with_quick_word() {
            return Err(Error::Invalid(
                "hotkey.toggle_width".into(),
                "全半角切换与快速造词都使用 Ctrl + Shift + F12，请更换其中一个快捷键".into(),
            ));
        }
        let bindings = [
            ("hotkey.page_next", self.hotkey.page_next.as_str()),
            ("hotkey.page_prev", self.hotkey.page_prev.as_str()),
            ("hotkey.select_second", self.hotkey.select_second.as_str()),
            ("hotkey.select_third", self.hotkey.select_third.as_str()),
        ];

        for (index, (field, key)) in bindings.iter().enumerate() {
            for (other_field, other_key) in bindings.iter().skip(index + 1) {
                if key == other_key {
                    return Err(Error::Invalid(
                        (*other_field).into(),
                        format!("与 `{field}` 冲突：都绑定到 `{key}`"),
                    ));
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[basic]
candidate_count = 7
commit_mode = "enter_commit"
switch_key = "ctrl_space"
auto_commit_unique = false
commit_on_max_code_overflow = false
show_code_hints = false
punctuation_mode = "direct_commit"

[appearance]
font_size = 16
primary_color = 0xFF000000
background_color = 0xFFFFFFFF
highlight_color = 0xFFFFD54F

[dictionary]
system_table = "tables/wubi86.dict"
user_table = "tables/user.dict"
enable_exact_match = true
enable_fuzzy = true
enable_user_dict = true

[hotkey]
page_next = "comma"
page_prev = "period"
select_second = "semicolon"
select_third = "quote"
toggle_simplify = "ctrl_shift_s"
"#;

    #[test]
    fn parse_full_config() {
        let cfg = Config::from_str(SAMPLE).unwrap();
        assert_eq!(cfg.basic.candidate_count, 7);
        assert_eq!(cfg.basic.commit_mode, CommitMode::EnterCommit);
        assert_eq!(cfg.basic.switch_key, SwitchKey::CtrlSpace);
        assert!(!cfg.basic.auto_commit_unique);
        assert!(!cfg.basic.commit_on_max_code_overflow);
        assert!(!cfg.basic.show_code_hints);
        assert_eq!(cfg.basic.punctuation_mode, PunctuationMode::DirectCommit);
        assert_eq!(cfg.appearance.font_size, 16);
        assert!(cfg.dictionary.enable_fuzzy);
        assert!(cfg.dictionary.enable_user_dict);
    }

    #[test]
    fn parse_with_defaults() {
        let cfg = Config::from_str("[basic]\ncandidate_count = 3\n").unwrap();
        assert_eq!(cfg.basic.candidate_count, 3);
        assert_eq!(cfg.basic.commit_mode, CommitMode::SpaceFirst);
        assert!(cfg.basic.commit_on_max_code_overflow);
        assert!(cfg.basic.show_code_hints);
        assert_eq!(cfg.basic.punctuation_mode, PunctuationMode::BufferedCommit);
        assert_eq!(cfg.appearance.font_size, 14);
        assert!(!cfg.dictionary.enable_user_dict);
    }

    #[test]
    fn rejects_invalid_candidate_count() {
        let err = Config::from_str("[basic]\ncandidate_count = 0\n").unwrap_err();
        assert!(matches!(err, Error::Invalid(k, _) if k == "basic.candidate_count"));
    }

    #[test]
    fn roundtrip_toml() {
        let cfg = Config::from_str(SAMPLE).unwrap();
        let s = cfg.to_string_toml().unwrap();
        let cfg2 = Config::from_str(&s).unwrap();
        assert_eq!(cfg2.basic.candidate_count, 7);
        assert_eq!(cfg2.basic.commit_mode, CommitMode::EnterCommit);
    }

    #[test]
    fn quick_select_hotkeys_roundtrip_and_default() {
        let cfg = Config::from_str(SAMPLE).unwrap();
        let serialized = cfg.to_string_toml().unwrap();
        assert!(serialized.contains("select_second = \"semicolon\""));
        assert!(serialized.contains("select_third = \"quote\""));

        let defaulted = Config::from_str("[basic]\ncandidate_count = 3\n").unwrap();
        let default_text = defaulted.to_string_toml().unwrap();
        assert!(default_text.contains("select_second = \"semicolon\""));
        assert!(default_text.contains("select_third = \"quote\""));
    }
}

#[cfg(test)]
mod prediction_config_tests {
    #[test]
    fn personal_mode_is_opt_in_and_older_configs_keep_suffix_prediction() {
        use crate::personal::PredictionMode;
        let old = Config::from_str("[personal]\npredict=true").unwrap();
        assert_eq!(old.personal.prediction_mode, PredictionMode::Ngram);
        for mode in ["ngram", "neural", "both"] {
            let cfg = Config::from_str(&format!("[personal]\nprediction_mode='{mode}'")).unwrap();
            assert!(!cfg.personal.predict);
            assert_eq!(
                Config::from_str(&cfg.to_string_toml().unwrap())
                    .unwrap()
                    .personal,
                cfg.personal
            );
        }
    }
    use super::*;
    #[test]
    fn defaults_and_package_identity_are_portable_and_resource_bounded() {
        assert_eq!(
            Config::from_str("").unwrap().prediction,
            PredictionConfig::default()
        );
        let preload = Config::from_str("[prediction]\nloading='preload_keep'\n").unwrap();
        assert_eq!(preload.prediction.loading, ModelLoading::PreloadKeep);
        assert_eq!(
            Config::from_str(&preload.to_string_toml().unwrap())
                .unwrap()
                .prediction,
            preload.prediction
        );
        for fragment in [
            "wait_ms=0",
            "threads=255",
            "max_candidates=65",
            "display_limit=11",
            "min_confidence=101",
            "idle_seconds=0",
            "device='directml'",
            "device_name='../plugin'",
        ] {
            assert!(Config::from_str(&format!("[prediction]\n{fragment}")).is_err());
        }
        for id in ["../weights", "C:/weights", "bad--path", ""] {
            let mut cfg = Config::default();
            cfg.prediction.model = Some(ModelSelection {
                id: id.into(),
                version: "v1".into(),
            });
            assert!(cfg.validate_for(ValidationContext::Read).is_err());
        }
    }

    #[test]
    fn gpu_selection_roundtrips_without_enabling_prediction() {
        let config =
            Config::from_str("[prediction]\ndevice='vulkan'\ndevice_name='Vulkan0'").unwrap();
        assert!(!config.prediction.enabled);
        assert_eq!(config.prediction.device, ModelDevice::Vulkan);
        assert_eq!(
            Config::from_str(&config.to_string_toml().unwrap())
                .unwrap()
                .prediction,
            config.prediction
        );
    }
}
