//! Release history for features that change how a skin is read or rendered.
use super::{keyboard, Capabilities, Error, Package};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

pub const LAST_RELEASE: &str = "0.15.5";

/// A single lower bound, never a wildcard or a guessed next patch release.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Minimum {
    version: Version,
    exclusive: bool,
}

impl TryFrom<String> for Minimum {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        let (version, exclusive) = if let Some(v) = text.strip_prefix(">=") {
            (v, false)
        } else if let Some(v) = text.strip_prefix('>') {
            (v, true)
        } else {
            return Err(format!("最低兼容版本需要 >= 或 >：{text}"));
        };
        let mut version = Version::parse(version.trim()).map_err(|e| e.to_string())?;
        // Build metadata does not change precedence.
        version.build = semver::BuildMetadata::EMPTY;
        Ok(Self { version, exclusive })
    }
}
impl fmt::Display for Minimum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}",
            if self.exclusive { ">" } else { ">=" },
            self.version
        )
    }
}
impl From<Minimum> for String {
    fn from(min: Minimum) -> Self {
        min.to_string()
    }
}
impl Minimum {
    fn beyond_last_release() -> Self {
        Self {
            version: Version::parse(LAST_RELEASE).unwrap(),
            exclusive: true,
        }
    }
    pub fn accepts(&self, version: &Version) -> bool {
        match version.cmp_precedence(&self.version) {
            std::cmp::Ordering::Equal => !self.exclusive,
            order => order.is_gt(),
        }
    }
}

#[derive(Serialize)]
pub struct Feature {
    pub id: &'static str,
    pub platform: &'static str,
    pub description: &'static str,
    pub minimum: &'static str,
}
impl Feature {
    const fn new(
        id: &'static str,
        platform: &'static str,
        description: &'static str,
        minimum: &'static str,
    ) -> Self {
        Self {
            id,
            platform,
            description,
            minimum,
        }
    }
    fn bound(&self) -> Minimum {
        Minimum::try_from(self.minimum.to_owned()).expect("valid feature registry version")
    }
    pub fn released(&self) -> bool {
        self.minimum.starts_with(">=")
    }
}

const BASE: &str = ">=0.10.0";
const SPACE: &str = "android.images.space";
const INSETS: &str = "windows.images.large_content_insets";
const PORTRAIT: &str = "windows.images.portrait";
pub const FEATURES: &[Feature] = &[
    Feature::new("container.zip/1", "all", "ZIP 皮肤包与分平台组件", BASE),
    Feature::new("windows.base/1", "windows", "Windows 候选外观", BASE),
    Feature::new("android.base/1", "android", "Android 外观与键盘", BASE),
    Feature::new(
        "appearance.parameters/1",
        "all",
        "外观参数与浅深色变体",
        BASE,
    ),
    Feature::new(
        super::images::CAPABILITY,
        "all",
        "静态 PNG、拉伸、平铺与九宫格",
        BASE,
    ),
    Feature::new(
        keyboard::LAYOUT_CAPABILITY,
        "android",
        "自定义键盘布局",
        BASE,
    ),
    Feature::new(keyboard::GROUP_CAPABILITY, "android", "字母分组映射", BASE),
    Feature::new(keyboard::GESTURE_CAPABILITY, "android", "八向手势", BASE),
    Feature::new(
        keyboard::MERGE_CAPABILITY,
        "android",
        "方向分组合并与继承",
        BASE,
    ),
    Feature::new(SPACE, "android", "空格键独立图片", ">=0.12.0"),
    Feature::new(INSETS, "windows", "候选背景内容留白超过 64 DIP", ">=0.12.0"),
    Feature::new(
        PORTRAIT,
        "windows",
        "按候选框高度缩放的独立人物图层",
        ">0.15.5",
    ),
];

pub fn catalog(version: Option<&str>) -> Result<Vec<&'static Feature>, String> {
    let version = version
        .map(Version::parse)
        .transpose()
        .map_err(|e| e.to_string())?;
    if version.as_ref().is_some_and(|v| {
        v.cmp_precedence(&Version::parse(LAST_RELEASE).unwrap())
            .is_gt()
    }) {
        return Err(format!(
            "最新已收录的正式版为 {LAST_RELEASE}，省略 version 可查询未发布功能"
        ));
    }
    Ok(FEATURES
        .iter()
        .filter(|f| {
            version
                .as_ref()
                .is_none_or(|v| f.released() && f.bound().accepts(v))
        })
        .collect())
}

#[derive(Serialize)]
pub struct PlatformReport {
    pub minimum: Minimum,
    pub features: BTreeSet<String>,
    pub unknown_required: BTreeSet<String>,
}
#[derive(Serialize)]
pub struct Report {
    pub minimum: Minimum,
    pub platforms: BTreeMap<String, PlatformReport>,
}

fn declarations(used: &mut BTreeSet<String>, required: &mut BTreeSet<String>, caps: &Capabilities) {
    required.extend(caps.required.iter().cloned());
    used.extend(caps.required.iter().chain(caps.optional.keys()).cloned());
}

// Look at the actual image roles in every variant, including non-default variants.
// Reading keys individually keeps unknown future image fields intact during export.
fn image_features(doc: &toml::Table, platform: &str, used: &mut BTreeSet<String>) {
    let Some(variants) = doc.get("images").and_then(toml::Value::as_table) else {
        return;
    };
    for roles in variants.values().filter_map(toml::Value::as_table) {
        if !roles.is_empty() {
            used.insert(super::images::CAPABILITY.into());
        }
        if platform == "android" && roles.contains_key("space") {
            used.insert(SPACE.into());
        }
        if platform == "windows" {
            if roles.contains_key("portrait") {
                used.insert(PORTRAIT.into());
            }
            if roles
                .get("background")
                .and_then(|v| v.get("content"))
                .and_then(toml::Value::as_array)
                .is_some_and(|a| a.iter().any(|n| n.as_integer().is_some_and(|v| v > 64)))
            {
                used.insert(INSETS.into());
            }
        }
    }
}

pub fn analyze(package: &Package) -> Result<Report, Error> {
    let mut platforms = BTreeMap::new();
    for (platform, desc) in &package.platforms {
        let mut used: BTreeSet<String> =
            ["container.zip/1".to_owned(), format!("{platform}.base/1")].into();
        let mut required = BTreeSet::new();
        declarations(&mut used, &mut required, &package.metadata.capabilities);
        declarations(&mut used, &mut required, &desc.capabilities);
        for component in &desc.components {
            declarations(&mut used, &mut required, &component.capabilities);
            if component.kind == "appearance" {
                used.insert("appearance.parameters/1".into());
                let doc: toml::Table =
                    super::parse(&package.files, &format!("{platform}/{}", component.path))?;
                image_features(&doc, platform, &mut used);
            } else {
                match component.kind.as_str() {
                    "layout" => {
                        used.insert(keyboard::LAYOUT_CAPABILITY.into());
                    }
                    "mapping" => {
                        used.insert(keyboard::GROUP_CAPABILITY.into());
                    }
                    other => {
                        required.insert(format!("component:{other}"));
                    }
                }
            }
        }
        let known: Vec<_> = FEATURES
            .iter()
            .filter(|f| (f.platform == "all" || f.platform == platform) && used.contains(f.id))
            .collect();
        for feature in &known {
            required.remove(feature.id);
        }
        let mut minimum = known
            .iter()
            .map(|f| f.bound())
            .max()
            .expect("container feature");
        if !required.is_empty() {
            // No catalogued release implements this requirement. An author of a newer
            // package may already have recorded a stronger lower bound.
            minimum = minimum.max(Minimum::beyond_last_release());
            if let Some(prior) = package.metadata.minimum_app_version.get(platform) {
                minimum = minimum.max(prior.clone());
            }
        }
        platforms.insert(
            platform.clone(),
            PlatformReport {
                minimum,
                features: used,
                unknown_required: required,
            },
        );
    }
    let minimum = platforms
        .values()
        .map(|p| &p.minimum)
        .max()
        .ok_or_else(|| Error::Invalid("皮肤没有平台".into()))?
        .clone();
    Ok(Report { minimum, platforms })
}

/// Refresh only derived metadata, leaving original resources and unrelated extensions intact.
pub(crate) fn declare(package: &mut Package) -> Result<(), Error> {
    package.metadata.minimum_app_version = analyze(package)?
        .platforms
        .into_iter()
        .map(|(name, p)| (name, p.minimum))
        .collect();
    Ok(())
}
