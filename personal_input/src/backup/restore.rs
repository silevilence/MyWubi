use super::*;
mod merge;
use anyhow::{bail, Context};
use core_engine::{config::ValidationContext, expressions::ExpressionLibrary, skin::Package};
use sha2::{Digest, Sha256};
use std::io::Cursor;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub selected: BTreeSet<String>,
    pub replace_tables: BTreeSet<String>,
    pub activate: Option<String>,
    pub modes: BTreeMap<String, Mode>,
    pub choices: BTreeMap<String, bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Skip,
    #[default]
    Merge,
    Replace,
}

struct Change {
    target: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}
#[derive(Default)]
struct Plan {
    table_paths: BTreeMap<String, PathBuf>,
    changes: Vec<Change>,
    lines: Vec<String>,
    conflicts: Vec<Value>,
    warnings: Vec<Value>,
    guards: Vec<fs::File>,
}
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
impl Plan {
    fn put(&mut self, path: &Path, bytes: Vec<u8>) -> Result<()> {
        self.change(path, Some(bytes))
    }
    fn change(&mut self, path: &Path, bytes: Option<Vec<u8>>) -> Result<()> {
        if let Some(change) = self.changes.iter().find(|c| c.target == path) {
            ensure!(
                change.after == bytes,
                "多个项目写入同一文件，选择冲突：{}",
                path.display()
            );
            return Ok(());
        }
        let before = read(path)?;
        if before != bytes {
            self.changes.push(Change {
                target: path.into(),
                before,
                after: bytes,
            });
        }
        Ok(())
    }
    fn bytes(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        match self.changes.iter().find(|c| c.target == path) {
            Some(c) => Ok(c.after.clone()),
            None => read(path),
        }
    }
    fn revision(&self, options: &Options) -> Result<String> {
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(
            options,
            &self.lines,
            &self.conflicts,
            &self.warnings,
        ))?);
        for c in &self.changes {
            hash.update(serde_json::to_vec(&(
                &c.target,
                c.before.as_ref().map(|b| digest(b)),
                c.after.as_ref().map(|b| digest(b)),
            ))?);
        }
        Ok(format!("{:x}", hash.finalize()))
    }
    fn apply(&self) -> Result<()> {
        self.publish(|_, _| Ok(()))
    }
    fn publish(&self, checkpoint: impl Fn(&str, usize) -> std::io::Result<()>) -> Result<()> {
        let mut staged = vec![];
        for (i, change) in self.changes.iter().enumerate() {
            checkpoint("stage", i)?;
            let parent = change.target.parent().context("缺少目标目录")?;
            fs::create_dir_all(parent)?;
            let stage = |bytes: &[u8]| -> Result<tempfile::NamedTempFile> {
                let mut f = tempfile::NamedTempFile::new_in(parent)?;
                f.write_all(bytes)?;
                f.as_file().sync_all()?;
                Ok(f)
            };
            staged.push((
                change,
                change.after.as_deref().map(stage).transpose()?,
                change.before.as_deref().map(stage).transpose()?,
            ));
        }
        let mut published = vec![];
        for (i, (change, file, old)) in staged.into_iter().enumerate() {
            let result = (|| -> Result<()> {
                ensure!(
                    read(&change.target)? == change.before,
                    "预览后文件已变化：{}",
                    change.target.display()
                );
                checkpoint("publish", i)?;
                match file {
                    Some(file) if change.before.is_none() => {
                        file.persist_noclobber(&change.target)?;
                    }
                    Some(file) => {
                        file.persist(&change.target)?;
                    }
                    None => fs::remove_file(&change.target)?,
                }
                Ok(())
            })();
            if let Err(e) = result {
                for (target, original) in published.into_iter().rev() {
                    match original {
                        Some(f) => {
                            let f: tempfile::NamedTempFile = f;
                            f.persist(target)?;
                        }
                        None => fs::remove_file(target)?,
                    }
                }
                return Err(e);
            }
            published.push((&change.target, old));
        }
        Ok(())
    }
}
fn safe_name(name: &str, ext: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() < 240
            && !name.starts_with('.')
            && !name.ends_with([' ', '.'])
            && !name
                .chars()
                .any(|c| c.is_control() || r#"\/:"<>|?*"#.contains(c))
            && Path::new(name).extension().is_some_and(|v| v == ext),
        "无效的资源文件名：{name}"
    );
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    ensure!(
        !["CON", "NUL", "AUX", "PRN", "CONIN$", "CONOUT$"].contains(&stem.as_str())
            && !((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.chars().count() == 4),
        "无效的资源文件名"
    );
    Ok(())
}

type Data = BTreeMap<String, (Item, Vec<u8>)>;
fn table(
    id: &str,
    data: &Data,
    options: &Options,
    dir: &Path,
    user: &Path,
    plan: &mut Plan,
    visiting: &mut BTreeSet<String>,
) -> Result<PathBuf> {
    if let Some(target) = plan.table_paths.get(id) {
        return Ok(target.clone());
    }
    ensure!(visiting.insert(id.into()), "码表依赖循环");
    let (item, raw) = data.get(id).context("缺少所选码表")?;
    ensure!(item.kind == "table", "引用的资源不是码表");
    safe_name(&item.name, "dict")?;
    let dict = Dictionary::from_text(std::str::from_utf8(raw)?)?;
    ensure!(!dict.entries().is_empty(), "码表为空");
    let mut header = dict.table_config().clone();
    let mut changed = false;
    for (role, reference) in [
        ("pinyin", &mut header.temporary.pinyin_table),
        ("english", &mut header.temporary.english_table),
    ] {
        if reference.is_empty() {
            continue;
        }
        let previous = reference.clone();
        let dep = item.references.get(role);
        let next = if let Some(dep) = dep.filter(|d| data.contains_key(*d)) {
            Some(table(dep, data, options, dir, user, plan, visiting)?)
        } else {
            let name = reference.rsplit(['/', '\\']).next().unwrap_or("");
            if safe_name(name, "dict").is_ok()
                && fs::read(dir.join(name)).ok().is_some_and(|b| {
                    item.references.get(&format!("{role}_hash")) == Some(&digest(&b))
                })
            {
                Some(dir.join(name))
            } else {
                plan.lines.push(format!(
                    "{} 缺少辅助表 {name}，可返回补选；本次跳过该引用",
                    item.label
                ));
                None
            }
        };
        *reference = next
            .as_deref()
            .map(filename)
            .transpose()?
            .unwrap_or("")
            .to_owned();
        changed |= *reference != previous;
    }
    if header.temporary.pinyin_table.is_empty() && !header.temporary.key.is_empty() {
        header.temporary.key.clear();
        changed = true;
    }
    let bytes = if changed {
        let tmp = tempfile::NamedTempFile::new()?.into_temp_path();
        core_engine::save_table(&tmp, &header, dict.entries())?;
        fs::read(tmp)?
    } else {
        raw.clone()
    };
    let mut target = dir.join(&item.name);
    ensure!(
        table_id(&target) != table_id(user),
        "目标名称与本机用户词典冲突"
    );
    let existing = plan.bytes(&target)?;
    if existing.as_ref().is_some_and(|v| v != &bytes) && !options.replace_tables.contains(id) {
        let stem = target
            .file_stem()
            .and_then(|v| v.to_str())
            .context("码表名无效")?;
        target = dir.join(format!("{stem}-{}.dict", &digest(&bytes)[..12]));
    }
    ensure!(
        table_id(&target) != table_id(user),
        "目标名称与本机用户词典冲突"
    );
    let before = plan.bytes(&target)?;
    let action = if before.as_ref() == Some(&bytes) {
        "复用"
    } else if before.is_some() {
        ensure!(options.replace_tables.contains(id), "另存目标已被占用");
        "替换"
    } else {
        "新增"
    };
    plan.lines.push(format!(
        "{action} · {} → {}",
        item.label,
        filename(&target)?
    ));
    if action == "替换" {
        plan.warnings.push(json!({"id":table_id(&target),"category":item.label,"count":1,"removed":1,"clear":false}));
        plan.lines.push(format!(
            "{} · 替换本机 1 张码表，候选顺序可能改变",
            item.label
        ));
    }
    plan.put(&target, bytes)?;
    plan.table_paths.insert(id.into(), target.clone());
    visiting.remove(id);
    Ok(target)
}

fn layout(path: &Path, cfg: &Config, item: &Item, bytes: &[u8], plan: &mut Plan) -> Result<()> {
    use core_engine::skin::{combination, keyboard::Mode as KeyboardMode};
    let root = path.parent().context("缺少配置目录")?;
    let layouts: BTreeMap<String, Value> = serde_json::from_slice(bytes)?;
    ensure!(layouts.len() == item.count, "布局数量不符");
    let shadow = tempfile::tempdir()?;
    let skins = shadow.path().join("skins");
    fs::create_dir(&skins)?;
    for (name, receipt) in layouts {
        let mode = match name.as_str() {
            "keyboard-selection.json" => KeyboardMode::Main,
            "keyboard-selection-Pinyin.json" => KeyboardMode::Pinyin,
            "keyboard-selection-English.json" => KeyboardMode::English,
            "keyboard-selection-Phone.json" => KeyboardMode::Phone,
            "keyboard-selection-Number.json" => KeyboardMode::Number,
            "keyboard-selection-Symbols.json" => KeyboardMode::Symbols,
            _ => bail!("键盘布局名称无效"),
        };
        let active = receipt.get("active").context("缺少布局选择")?;
        let normalized = if active.is_null() {
            json!({"active":null,"digest":"","previous":null})
        } else {
            let choice: combination::Choice = serde_json::from_value(active.clone())?;
            let mut missing = false;
            for sel in [
                Some(&choice.layout),
                choice.mapping.as_ref(),
                choice.appearance.selection.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                core_engine::skin::preferences::Preference {
                    selection: Some(sel.clone()),
                    ..Default::default()
                }
                .validate()?;
                let name = format!("{}@{}.mywubi-skin", sel.id, sel.version);
                if let Some(bytes) = plan.bytes(&root.join("skins").join(&name))? {
                    fs::write(skins.join(name), bytes)?;
                } else {
                    missing = true;
                }
            }
            if missing {
                plan.lines
                    .push(format!("跳过 · {name} 缺少布局依赖，可补选皮肤包"));
                continue;
            }
            let charset = match mode {
                KeyboardMode::Pinyin => "abcdefghijklmnopqrstuvwxyz'".into(),
                KeyboardMode::English => "abcdefghijklmnopqrstuvwxyz".into(),
                _ => {
                    let main = resolve_resource_path(path, &cfg.dictionary.system_table);
                    let data = plan.bytes(&main)?.context("找不到当前主表")?;
                    Dictionary::from_text(std::str::from_utf8(&data)?)?
                        .table_config()
                        .charset
                        .clone()
                }
            };
            let snapshot =
                combination::resolve(&shadow.path().join("config.toml"), &choice, mode, &charset)?;
            ensure!(
                receipt["digest"] == snapshot.digest,
                "键盘布局与资源摘要不符"
            );
            json!({"active":choice,"digest":snapshot.digest,"previous":null})
        };
        plan.put(&root.join(&name), serde_json::to_vec(&normalized)?)?;
        plan.lines.push(format!("恢复 · {name}"));
    }
    Ok(())
}

pub(super) fn execute(
    path: &Path,
    file: &Path,
    options: &Options,
    revision: Option<&str>,
) -> Result<Value> {
    ensure!(!options.selected.is_empty(), "请至少选择一项");
    let (mut zip, items) = open(file)?;
    let mut data = Data::new();
    for (index, item) in items.into_iter().enumerate() {
        if options.selected.contains(&item.id) {
            let mut bytes = Vec::new();
            zip.by_name(&format!("data/{index}"))?
                .take(item.bytes + 1)
                .read_to_end(&mut bytes)?;
            ensure!(
                bytes.len() as u64 == item.bytes && digest(&bytes) == item.sha256,
                "{} 校验失败",
                item.label
            );
            data.insert(item.id.clone(), (item, bytes));
        }
    }
    ensure!(data.len() == options.selected.len(), "包中缺少所选类别");
    let root = path.parent().context("缺少配置目录")?;
    let original = fs::read(path)?;
    let old = Config::from_str(std::str::from_utf8(&original)?)?;
    let user = resolve_resource_path(path, &old.dictionary.user_table);
    let main = resolve_resource_path(path, &old.dictionary.system_table);
    let mut config = serde_json::to_value(&old)?;
    let mut plan = Plan::default();
    let dir = root.join("tables");
    for (id, (item, _)) in &data {
        if item.kind == "table" {
            table(
                id,
                &data,
                options,
                &dir,
                &user,
                &mut plan,
                &mut BTreeSet::new(),
            )?;
        }
    }
    let mut android_general_changed = None;
    for (id, (item, bytes)) in &data {
        match item.kind.as_str() {
            "table" => {}
            "skin" => {
                let pkg = Package::read(Cursor::new(bytes))?;
                let name = format!("{}@{}.mywubi-skin", pkg.metadata.id, pkg.metadata.version);
                ensure!(name == item.name, "皮肤包身份不一致");
                let target = root.join("skins").join(name);
                let prior = plan.bytes(&target)?;
                if prior.as_ref().is_some_and(|b| b != bytes) {
                    plan.lines
                        .push(format!("跳过 · {} 本机同版本内容不同", item.label));
                } else {
                    plan.lines.push(format!(
                        "{} · {}",
                        if prior.is_some() { "复用" } else { "新增" },
                        item.label
                    ));
                    plan.put(&target, bytes.clone())?;
                }
            }
            "expression" => {
                let kind = ExpressionKind::ALL
                    .into_iter()
                    .find(|k| k.slug() == item.name)
                    .context("特殊输入类别无效")?;
                ExpressionLibrary::parse(std::str::from_utf8(bytes)?, kind)?;
                let rel = format!(
                    "expressions/imports/{}-{}/library.mwe",
                    kind.slug(),
                    digest(bytes)
                );
                let dest = root.join(&rel);
                let exists = dest.is_file();
                plan.put(&dest, bytes.clone())?;
                config["expressions"][kind.slug()] = json!({"resource":rel,"append":item.references.get("append").is_some_and(|v|v=="true"),"search":item.references.get("search").is_some_and(|v|v=="true")});
                plan.lines.push(format!(
                    "{} · {}",
                    if exists { "复用" } else { "新增" },
                    item.label
                ));
            }
            "settings" => {
                let key = id.strip_prefix("settings-").context("设置类别无效")?;
                ensure!(
                    [
                        "basic",
                        "dictionary",
                        "appearance",
                        "hotkey",
                        "frequency",
                        "personal",
                        "prediction",
                        "skins",
                        "shortcuts"
                    ]
                    .contains(&key),
                    "未知设置类别"
                );
                let mut value: Value = serde_json::from_slice(bytes)?;
                if key == "dictionary" {
                    let local = value["system_table"]
                        .as_str()
                        .and_then(|name| safe_name(name, "dict").ok().map(|_| dir.join(name)));
                    let target = item
                        .references
                        .get("main")
                        .and_then(|id| plan.table_paths.get(id))
                        .cloned()
                        .or_else(|| {
                            local.filter(|p| {
                                fs::read(p).ok().is_some_and(|b| {
                                    Some(&digest(&b)) == item.references.get("main_hash")
                                })
                            })
                        });
                    value["user_table"] = config[key]["user_table"].clone();
                    value["system_table"] = match target {
                        Some(p) => json!(p.strip_prefix(root)?),
                        None => {
                            plan.lines
                                .push("保留本机主表 · 缺少相同资源，可返回补选包内码表".into());
                            config[key]["system_table"].clone()
                        }
                    };
                }
                if key == "prediction" {
                    let prediction: core_engine::config::PredictionConfig =
                        serde_json::from_value(value.clone())?;
                    if prediction
                        .model
                        .as_ref()
                        .and_then(|m| m.directory_name())
                        .is_some_and(|n| !root.join("models").join(n).is_dir())
                    {
                        value["model"] = config[key]["model"].clone();
                        plan.lines
                            .push("保留本机预测模型 · 目标设备缺少备份所选模型".into());
                    }
                }
                if key == "skins" {
                    let skins: core_engine::skin::preferences::SkinConfig =
                        serde_json::from_value(value.clone())?;
                    for (platform, pref) in [("android", skins.android), ("windows", skins.windows)]
                    {
                        pref.validate()?;
                        if cfg!(target_os = "android") && platform == "windows" {
                            // Carry the desktop selection even when its package isn't on the phone.
                            continue;
                        }
                        if let Some(sel) = pref.selection {
                            let target = root
                                .join("skins")
                                .join(format!("{}@{}.mywubi-skin", sel.id, sel.version));
                            if !target.is_file()
                                && !data.values().any(|(i, _)| {
                                    i.kind == "skin"
                                        && target.file_name().is_some_and(|n| n == i.name.as_str())
                                })
                            {
                                value[platform]["selection"] =
                                    config[key][platform]["selection"].clone();
                                plan.lines
                                    .push(format!("保留本机 {platform} 皮肤 · 缺少所选皮肤包"));
                            }
                        }
                    }
                }
                if cfg!(target_os = "android") && matches!(key, "basic" | "hotkey" | "appearance") {
                    *android_general_changed.get_or_insert(false) |= config[key] != value;
                } else {
                    plan.lines.push(format!(
                        "{} · {}",
                        if config[key] == value {
                            "复用"
                        } else {
                            "替换"
                        },
                        item.label
                    ));
                }
                config[key] = value;
            }
            "words" | "manual" | "learning" | "prediction" => {}
            "layout" => {}
            _ => bail!("未知备份类别"),
        }
    }
    if let Some(id) = &options.activate {
        let target = plan.table_paths.get(id).context("请先选中要启用的码表")?;
        config["dictionary"]["system_table"] = json!(target.strip_prefix(root)?);
        plan.lines.push(format!("启用码表 · {}", filename(target)?));
    }
    let next: Config = serde_json::from_value(config)?;
    next.validate_for(if cfg!(target_os = "android") {
        ValidationContext::TouchSave
    } else {
        ValidationContext::DesktopSave
    })?;
    if let Some((item, bytes)) = data.get("layout") {
        if cfg!(target_os = "android") {
            layout(path, &next, item, bytes, &mut plan)?;
        } else {
            plan.lines
                .push("跳过 · Android 键盘布局仅适用于 Android".into());
        }
    }
    merge::prepare(path, &main, &user, &next, &data, options, &mut plan)?;
    if let Some(changed) = android_general_changed {
        let action = if changed { "替换" } else { "复用" };
        plan.lines.push(format!("{action} · 常规设置"));
    }
    if serde_json::to_value(&old)? != serde_json::to_value(&next)? {
        plan.put(path, next.to_string_toml()?.into_bytes())?;
    }
    ensure!(fs::read(path)? == original, "设置已变化，请重新预览");
    let token = plan.revision(options)?;
    if let Some(expected) = revision {
        ensure!(expected == token, "预览后内容已变化，请重新预览");
        ensure!(
            plan.conflicts.iter().all(|c| c["required"] != true
                || options
                    .choices
                    .contains_key(c["key"].as_str().unwrap_or(""))),
            "请先选择旧记录的取值并重新预览"
        );
        if data.contains_key("prediction") {
            let store = crate::store::Store::beside_config(path)?;
            if plan
                .changes
                .iter()
                .any(|change| change.target == store.root.join("snapshot.json"))
            {
                store.invalidate_predictions()?;
            }
        }
        plan.apply()?;
    }
    let confirmation = if plan.warnings.is_empty() {
        "确认恢复所选项目".to_string()
    } else {
        plan.warnings
            .iter()
            .map(|w| {
                format!(
                    "确认{}{}",
                    if w["clear"] == true {
                        "清空本机"
                    } else {
                        "覆盖"
                    },
                    w["category"].as_str().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("、")
    };
    Ok(
        json!({"lines":plan.lines,"revision":token,"conflicts":plan.conflicts,"warnings":plan.warnings,"confirmation":confirmation}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staging_disk_full_and_interrupted_publication_preserve_original_files() {
        for (phase, kind) in [
            ("stage", std::io::ErrorKind::StorageFull),
            ("publish", std::io::ErrorKind::PermissionDenied),
        ] {
            let root = tempfile::tempdir().unwrap();
            let old = root.path().join("user.dict");
            let new = root.path().join("new.dict");
            let config = root.path().join("config.toml");
            fs::write(&old, b"words").unwrap();
            fs::write(&config, b"config").unwrap();
            let mut plan = Plan::default();
            plan.put(&old, b"updated words".to_vec()).unwrap();
            plan.put(&new, b"new table".to_vec()).unwrap();
            plan.put(&config, b"updated config".to_vec()).unwrap();
            assert!(plan
                .publish(|step, i| if step == phase && i == 2 {
                    Err(kind.into())
                } else {
                    Ok(())
                })
                .is_err());
            assert_eq!(fs::read(old).unwrap(), b"words");
            assert_eq!(fs::read(config).unwrap(), b"config");
            assert!(!new.exists());
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
        }
    }
}
