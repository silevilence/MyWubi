//! Selective, versioned backup shared by both settings applications.
//! Payloads are addressed by manifest position, never by archive-supplied filesystem paths.
use crate::store::{digest, Store};
use anyhow::{ensure, Context, Result};
use core_engine::{
    config_path::resolve_resource_path, expressions::ExpressionKind, Config, Dictionary,
    UserDictionary,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

mod restore;
pub use restore::{Mode, Options};

const LIMIT: u64 = 512 * 1024 * 1024;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action")]
pub enum Request {
    List,
    Restore {
        file: PathBuf,
        options: Options,
        revision: Option<String>,
    },
    Export {
        file: PathBuf,
        selected: BTreeSet<String>,
    },
    Inspect {
        file: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub name: String,
    pub count: usize,
    pub bytes: u64,
    pub platform: String,
    #[serde(default)]
    pub references: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    items: Vec<Item>,
}

enum Source {
    File(PathBuf),
    Bytes(Vec<u8>),
}
impl Source {
    fn bytes(&self) -> Result<Vec<u8>> {
        match self {
            Self::File(path) => {
                let mut data = Vec::new();
                fs::File::open(path)?
                    .take(LIMIT + 1)
                    .read_to_end(&mut data)?;
                ensure!(data.len() as u64 <= LIMIT, "资源超过 512 MiB");
                Ok(data)
            }
            Self::Bytes(data) => Ok(data.clone()),
        }
    }
}
#[derive(Default)]
struct Catalog(Vec<(Item, Source)>);
impl Catalog {
    fn add(
        &mut self,
        kind: &str,
        id: &str,
        label: &str,
        name: &str,
        count: usize,
        source: Source,
    ) -> Result<&mut Item> {
        let bytes = match &source {
            Source::File(path) => fs::metadata(path)?.len(),
            Source::Bytes(b) => b.len() as u64,
        };
        self.0.push((
            Item {
                id: id.into(),
                kind: kind.into(),
                label: label.into(),
                name: name.into(),
                count,
                bytes,
                platform: if kind == "layout" {
                    "Android"
                } else if id == "settings-hotkey" {
                    "Windows"
                } else {
                    "通用"
                }
                .into(),
                references: Default::default(),
                sha256: String::new(),
            },
            source,
        ));
        Ok(&mut self.0.last_mut().context("清单为空")?.0)
    }
    fn json(
        &mut self,
        kind: &str,
        id: &str,
        label: &str,
        count: usize,
        value: &impl Serialize,
    ) -> Result<&mut Item> {
        self.add(
            kind,
            id,
            label,
            "",
            count,
            Source::Bytes(serde_json::to_vec(value)?),
        )
    }
}

fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut paths = entries
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}
fn table_id(path: &Path) -> String {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    format!("table-{}", digest(path.as_os_str().as_encoded_bytes()))
}
fn filename(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|v| v.to_str())
        .context("资源名称无效")
}
fn catalog(path: &Path, selected: Option<&BTreeSet<String>>) -> Result<Catalog> {
    let wants = |id: &str| selected.is_none_or(|ids| ids.contains(id));
    let root = path.parent().context("配置目录不存在")?;
    let config = Config::load(path)?;
    let main = resolve_resource_path(path, &config.dictionary.system_table);
    let user = resolve_resource_path(path, &config.dictionary.user_table);
    let mut paths = files(&root.join("tables"))?;
    for dir in files(&root.join("packages"))? {
        if dir.is_dir()
            && (dir.join("catalog.json").is_file() || dir.join("activation.toml").is_file())
        {
            paths.extend(files(&dir)?);
        }
    }
    if let Some(parent) = main.parent() {
        paths.extend(files(parent)?);
    }
    paths.push(main.clone());
    let mut tables = BTreeMap::new();
    let mut auxiliary = BTreeSet::new();
    let user_id = table_id(&user);
    while let Some(file) = paths.pop() {
        let id = table_id(&file);
        if id == user_id
            || tables.contains_key(&id)
            || !file.is_file()
            || file.extension().is_none_or(|v| v != "dict")
        {
            continue;
        }
        let header = core_engine::read_table_config(&file)?;
        let mut refs = BTreeMap::new();
        for (role, name) in [
            ("pinyin", &header.temporary.pinyin_table),
            ("english", &header.temporary.english_table),
        ] {
            if let Some(target) = core_engine::TemporaryConfig::resolve_path(&file, name) {
                refs.insert(role.to_string(), table_id(&target));
                if wants(&id) && target.is_file() {
                    refs.insert(format!("{role}_hash"), digest(&fs::read(&target)?));
                }
                auxiliary.insert(table_id(&target));
                paths.push(target);
            }
        }
        tables.insert(id, (file, header, refs));
    }
    let mut cat = Catalog::default();
    for (id, (file, header, refs)) in tables {
        let name = filename(&file)?;
        let label = format!(
            "{} · {}",
            if auxiliary.contains(&id) || name == "pinyin.dict" || name == "english.dict" {
                "辅助码表"
            } else {
                "主码表"
            },
            header.display_label(name)
        );
        cat.add("table", &id, &label, name, 1, Source::File(file.clone()))?
            .references = refs;
    }
    if wants("words") || wants("manual") || wants("learning") {
        let system = Dictionary::load(&main)?;
        let parts = UserDictionary::for_edit(&user, Some(&main))?
            .portable_parts(&system)
            .map_err(anyhow::Error::msg)?;
        cat.json("words", "words", "自造词", parts.words.len(), &parts.words)?;
        cat.json(
            "manual",
            "manual",
            "手工调频",
            parts.manual.values().map(|r| r.len()).sum(),
            &parts.manual,
        )?;
        if wants("learning") {
            let frequency =
                core_engine::frequency::store_path(path, &main).context("词频目录不可用")?;
            let stats = core_engine::frequency::statistics(&frequency)?;
            let keys: BTreeSet<_> = stats
                .counts
                .iter()
                .flat_map(|(c, r)| r.keys().map(move |w| (c, w)))
                .chain(
                    parts
                        .learned
                        .iter()
                        .flat_map(|(c, r)| r.keys().map(move |w| (c, w))),
                )
                .collect();
            cat.json(
                "learning",
                "learning",
                "选词学习记录",
                keys.len(),
                &json!({"statistics":stats,"learned":parts.learned,"consumed":parts.consumed}),
            )?;
        }
    }
    if wants("prediction") {
        let personal = Store::beside_config(path)?.snapshot()?;
        cat.json(
            "prediction",
            "prediction",
            "个人预测记录",
            personal.events.len(),
            &personal.events,
        )?;
    }
    let mut cfg = serde_json::to_value(&config)?;
    for (key, label) in [
        ("basic", "输入习惯"),
        ("dictionary", "码表设置"),
        ("frequency", "词频设置"),
        ("personal", "个人学习设置"),
        ("prediction", "预测设置"),
        ("appearance", "候选外观"),
        ("skins", "皮肤偏好"),
        ("hotkey", "Windows 快捷键"),
        ("shortcuts", "特殊输入规则"),
    ] {
        if !wants(&format!("settings-{key}")) {
            continue;
        }
        if key == "dictionary" {
            cfg[key]
                .as_object_mut()
                .context("码表设置无效")?
                .remove("user_table");
            cfg[key]["system_table"] = json!(filename(&main)?);
        }
        let item = cat.json(
            "settings",
            &format!("settings-{key}"),
            label,
            if key == "shortcuts" {
                config.shortcuts.rules.len()
            } else {
                1
            },
            &cfg[key],
        )?;
        if key == "dictionary" {
            item.references.insert("main".into(), table_id(&main));
            item.references
                .insert("main_hash".into(), digest(&fs::read(&main)?));
        }
    }
    for kind in ExpressionKind::ALL {
        let selection = config.expressions.selection(kind);
        let file = selection.path(path, kind);
        if file.is_file() {
            let item = cat.add(
                "expression",
                &format!("expression-{}", kind.slug()),
                &format!("特殊输入 · {}", kind.label()),
                kind.slug(),
                1,
                Source::File(file),
            )?;
            item.references
                .insert("append".into(), selection.append.to_string());
            item.references
                .insert("search".into(), selection.search.to_string());
        }
    }
    for file in files(&core_engine::skin::runtime::store_path(path))? {
        if file.extension().is_some_and(|v| v == "mywubi-skin") {
            let name = filename(&file)?;
            cat.add(
                "skin",
                &format!("skin-{name}"),
                &format!("皮肤 · {name}"),
                name,
                1,
                Source::File(file.clone()),
            )?;
        }
    }
    let mut layouts = BTreeMap::new();
    for mode in ["Main", "Pinyin", "English", "Number", "Phone", "Symbols"] {
        let name = if mode == "Main" {
            "keyboard-selection.json".into()
        } else {
            format!("keyboard-selection-{mode}.json")
        };
        let file = root.join(&name);
        if file.is_file() {
            layouts.insert(name, serde_json::from_slice::<Value>(&fs::read(file)?)?);
        }
    }
    cat.json(
        "layout",
        "layout",
        "Android 键盘布局",
        layouts.len(),
        &layouts,
    )?;
    Ok(cat)
}

fn export(path: &Path, file: &Path, selected: &BTreeSet<String>) -> Result<Vec<Item>> {
    ensure!(!selected.is_empty(), "请至少选择一项");
    let catalog = catalog(path, Some(selected))?;
    let mut items = vec![];
    let mut total = 0;
    let dir = file.parent().context("缺少备份目标目录")?;
    let mut output = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut zip = ZipWriter::new(output.as_file_mut());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (mut item, source) in catalog.0 {
            if !selected.contains(&item.id) {
                continue;
            }
            let data = source.bytes()?;
            item.bytes = data.len() as u64;
            total += item.bytes;
            ensure!(total <= LIMIT, "备份超过 512 MiB");
            item.sha256 = digest(&data);
            zip.start_file(format!("data/{}", items.len()), options)?;
            zip.write_all(&data)?;
            items.push(item);
        }
        ensure!(items.len() == selected.len(), "项目已变化，请刷新清单");
        zip.start_file("manifest.json", options)?;
        serde_json::to_writer(
            &mut zip,
            &Manifest {
                format: "MyWubi-backup/1".into(),
                items: items.clone(),
            },
        )?;
        zip.finish()?;
    }
    output.as_file().sync_all()?;
    output.persist(file)?;
    Ok(items)
}

fn open(file: &Path) -> Result<(ZipArchive<fs::File>, Vec<Item>)> {
    let mut zip = ZipArchive::new(fs::File::open(file)?)?;
    let mut data = Vec::new();
    zip.by_name("manifest.json")?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 1024 * 1024, "清单过大");
    let manifest: Manifest = serde_json::from_slice(&data)?;
    ensure!(
        manifest.format == "MyWubi-backup/1" && manifest.items.len() + 1 == zip.len(),
        "备份版本或清单无效"
    );
    let mut ids = BTreeSet::new();
    let mut remaining = LIMIT;
    for (index, item) in manifest.items.iter().enumerate() {
        ensure!(
            ids.insert(&item.id)
                && item.bytes <= remaining
                && zip.by_name(&format!("data/{index}"))?.size() == item.bytes,
            "备份条目重复或大小无效"
        );
        let valid = match item.kind.as_str() {
            "words" | "manual" | "learning" | "prediction" | "layout" => item.id == item.kind,
            "settings" => item.id.starts_with("settings-"),
            "table" => item.id.starts_with("table-"),
            "expression" => item.id == format!("expression-{}", item.name),
            "skin" => item.id == format!("skin-{}", item.name),
            _ => false,
        };
        ensure!(valid, "备份项目与类别不符");
        remaining -= item.bytes;
    }
    Ok((zip, manifest.items))
}
pub fn execute(path: &Path, request: Request) -> Result<Value> {
    let items = match request {
        Request::Restore {
            file,
            options,
            revision,
        } => return restore::execute(path, &file, &options, revision.as_deref()),
        Request::List => catalog(path, None)?
            .0
            .into_iter()
            .map(|(item, _)| item)
            .collect(),
        Request::Export { file, selected } => export(path, &file, &selected)?,
        Request::Inspect { file } => open(&file)?.1,
    };
    Ok(json!({"items":items}))
}
