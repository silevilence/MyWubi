use super::*;
use core_engine::{
    frequency::{self, Counts, Statistics},
    portable_words::{Learned, Manual, Parts, Rows},
};
use serde::de::DeserializeOwned;

fn keys<T>(rows: &Rows<T>) -> BTreeSet<(String, String)> {
    rows.iter()
        .flat_map(|(code, r)| r.keys().map(move |w| (code.clone(), w.clone())))
        .collect()
}
fn get<'a, T>(rows: &'a Rows<T>, key: &(String, String)) -> Option<&'a T> {
    rows.get(&key.0)?.get(&key.1)
}
fn put<T>(rows: &mut Rows<T>, key: &(String, String), value: T) {
    rows.entry(key.0.clone())
        .or_default()
        .insert(key.1.clone(), value);
}
fn remove<T>(rows: &mut Rows<T>, key: &(String, String)) {
    if let Some(r) = rows.get_mut(&key.0) {
        r.remove(&key.1);
        if r.is_empty() {
            rows.remove(&key.0);
        }
    }
}
fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    Ok(serde_json::from_slice(bytes)?)
}
fn mode(opts: &Options, id: &str) -> Mode {
    opts.modes.get(id).copied().unwrap_or_default()
}
fn warn(plan: &mut Plan, id: &str, label: &str, count: usize, removed: usize) {
    let clear = count == 0 && removed > 0;
    plan.warnings
        .push(json!({"id":id,"category":label,"count":count,"removed":removed,"clear":clear}));
    plan.lines.push(format!(
        "{label} · 备份 {count} 条，本机独有 {removed} 条将移除，候选顺序可能改变"
    ));
}
fn manual_label(value: &Manual, other: &Manual) -> String {
    let mut label = format!("{:+}", value.adjustment);
    if value.tie_order != other.tie_order {
        label.push_str(&format!(" · 同分顺序 {}", value.tie_order.join("、")));
    }
    for (name, a, b) in [
        ("偏好", value.preference, other.preference),
        ("调位分", value.move_points, other.move_points),
        ("调位微票", value.move_microvotes, other.move_microvotes),
    ] {
        if a != b {
            label.push_str(&format!(" · {name} {a:+}"));
        }
    }
    label
}
fn choice(
    plan: &mut Plan,
    opts: &Options,
    kind: &str,
    key: &(String, String),
    local: String,
    remote: String,
    required: bool,
) -> bool {
    let id = json!([kind, key.0, key.1]).to_string();
    plan.conflicts.push(json!({"key":id,"label":format!("{} · {}",key.0,key.1),"local":local,"remote":remote,"required":required}));
    opts.choices.get(&id).copied().unwrap_or(false)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Learning {
    statistics: Statistics,
    learned: Rows<Learned>,
    consumed: BTreeMap<String, Counts>,
}

fn merge_learning(
    local: &mut Statistics,
    parts: &mut Parts,
    mut incoming: Learning,
    opts: &Options,
    plan: &mut Plan,
) -> Result<()> {
    let prev = local.histories();
    let mut histories = prev.clone();
    let mut remote = incoming.statistics.histories();
    if !remote.is_empty() {
        let mut check = Statistics::default();
        check
            .set_histories(remote.clone())
            .map_err(anyhow::Error::msg)?;
        ensure!(
            check.counts == incoming.statistics.counts,
            "来源次数与学习总数不一致"
        );
    }
    let local_keys = keys(&local.counts)
        .union(&keys(&parts.learned))
        .cloned()
        .collect::<BTreeSet<_>>();
    let remote_keys = keys(&incoming.statistics.counts)
        .union(&keys(&incoming.learned))
        .cloned()
        .collect::<BTreeSet<_>>();
    if mode(opts, "learning") == Mode::Replace {
        warn(
            plan,
            "learning",
            "选词学习记录",
            remote_keys.len(),
            local_keys.difference(&remote_keys).count(),
        );
        histories.clear();
        parts.learned.clear();
        parts.consumed.clear();
        local.scales.clear();
    } else {
        for key in local_keys.intersection(&remote_keys) {
            let legacy = |sources: &BTreeMap<String, frequency::History>| {
                sources
                    .get("")
                    .is_some_and(|h| get(&h.counts, key).is_some())
            };
            if !legacy(&histories) && !legacy(&remote) {
                continue;
            }
            let use_remote = choice(
                plan,
                opts,
                "learning",
                key,
                get(&local.counts, key).unwrap_or(&0).to_string(),
                get(&incoming.statistics.counts, key)
                    .unwrap_or(&0)
                    .to_string(),
                true,
            );
            if use_remote {
                for h in histories.values_mut() {
                    remove(&mut h.counts, key);
                }
                remove(&mut parts.learned, key);
                for counts in parts.consumed.values_mut() {
                    remove(counts, key);
                }
            } else {
                for h in remote.values_mut() {
                    remove(&mut h.counts, key);
                }
                remove(&mut incoming.learned, key);
                for counts in incoming.consumed.values_mut() {
                    remove(counts, key);
                }
            }
        }
    }
    for (id, h) in &remote {
        let local = histories.entry(id.clone()).or_default();
        if h.revision > local.revision {
            *local = h.clone();
        } else if h.revision == local.revision {
            for key in keys(&h.counts) {
                let n = get(&h.counts, &key).copied().unwrap_or(0);
                if n > get(&local.counts, &key).copied().unwrap_or(0) {
                    put(&mut local.counts, &key, n);
                }
            }
        }
    }
    for (code, scale) in incoming.statistics.scales {
        local.scales.entry(code).or_insert(scale);
    }
    local.set_histories(histories).map_err(anyhow::Error::msg)?;
    for (code, words) in incoming.learned {
        for (word, mut learned) in words {
            let key = (code.clone(), word.clone());
            if learned.sources.is_empty() {
                let ids: Vec<_> = incoming
                    .consumed
                    .iter()
                    .filter(|(_, r)| get(r, &key).is_some())
                    .map(|(id, _)| id.clone())
                    .collect();
                learned.sources.insert(
                    if ids.len() == 1 {
                        ids[0].clone()
                    } else {
                        String::new()
                    },
                    core_engine::portable_words::Score {
                        points: learned.points,
                        votes: learned.votes,
                    },
                );
            }
            let current = parts
                .learned
                .entry(code.clone())
                .or_default()
                .entry(word)
                .or_default();
            if current.tie_order.is_empty() {
                current.tie_order = learned.tie_order;
            }
            for (id, score) in learned.sources {
                let before = parts
                    .consumed
                    .get(&id)
                    .and_then(|r| get(r, &key))
                    .copied()
                    .unwrap_or(0);
                let after = incoming
                    .consumed
                    .get(&id)
                    .and_then(|r| get(r, &key))
                    .copied()
                    .unwrap_or(0);
                let newer = remote.get(&id).map(|h| h.revision) > prev.get(&id).map(|h| h.revision);
                if !current.sources.contains_key(&id)
                    || after > before
                    || (newer && after != before)
                {
                    current.sources.insert(id.clone(), score);
                    put(parts.consumed.entry(id).or_default(), &key, after);
                }
            }
            current.points = current
                .sources
                .values()
                .try_fold(0_i64, |n, s| n.checked_add(s.points))
                .context("学习分超出范围")?;
            current.votes = current
                .sources
                .values()
                .try_fold(0_u64, |n, s| n.checked_add(s.votes))
                .context("学习次数超出范围")?;
        }
    }
    for (id, counts) in incoming.consumed {
        let current = parts.consumed.entry(id).or_default();
        for key in keys(&counts) {
            if get(current, &key).is_none() {
                put(
                    current,
                    &key,
                    *get(&counts, &key).context("缺少已计入次数")?,
                );
            }
        }
    }
    plan.lines.push(format!(
        "选词学习记录 · 恢复 {} 条，候选顺序可能改变",
        remote_keys.len()
    ));
    Ok(())
}

pub(super) fn prepare(
    path: &Path,
    main: &Path,
    user: &Path,
    next: &Config,
    data: &Data,
    opts: &Options,
    plan: &mut Plan,
) -> Result<()> {
    let selected = |id: &str| data.contains_key(id) && mode(opts, id) != Mode::Skip;
    for id in ["manual", "learning", "prediction"] {
        if data.contains_key(id) && !selected(id) {
            plan.lines.push(format!("跳过 · {}", data[id].0.label));
        }
    }
    let target_main = resolve_resource_path(path, &next.dictionary.system_table);
    let frequency = frequency::store_path(path, &target_main).context("无法定位选词学习数据")?;
    if selected("learning") {
        plan.guards.push(frequency::lock_file(&frequency)?);
    }
    if selected("words") || selected("manual") || selected("learning") {
        plan.guards.push(frequency::lock_file(user)?);
        let book = UserDictionary::for_edit(user, Some(main))?;
        let dict = Dictionary::load(main)?;
        let mut parts = book.portable_parts(&dict).map_err(anyhow::Error::msg)?;
        let before = book.encode_portable(&parts).map_err(anyhow::Error::msg)?;
        if let Some((item, bytes)) = data.get("words") {
            let incoming: Vec<(String, String)> = decode(bytes)?;
            let unique: BTreeSet<_> = incoming.into_iter().collect();
            ensure!(unique.len() == item.count, "自造词条数无效");
            let mut words: BTreeSet<_> = parts.words.into_iter().collect();
            let len = words.len();
            for (code, word) in unique {
                if !dict.exact(&code).iter().any(|e| e.word == word) {
                    words.insert((code, word));
                }
            }
            let added = words.len() - len;
            parts.words = words.into_iter().collect();
            plan.lines.push(format!(
                "自造词 · 新增 {added}，复用 {}",
                item.count - added
            ));
        }
        if selected("manual") {
            let (item, bytes) = &data["manual"];
            let incoming: Rows<Manual> = decode(bytes)?;
            let remote = keys(&incoming);
            ensure!(remote.len() == item.count, "手工调频条数无效");
            if mode(opts, "manual") == Mode::Replace {
                warn(
                    plan,
                    "manual",
                    "手工调频",
                    remote.len(),
                    keys(&parts.manual).difference(&remote).count(),
                );
                parts.manual = incoming;
            } else {
                for key in remote {
                    let value = get(&incoming, &key).context("缺少调频值")?;
                    if let Some(here) = get(&parts.manual, &key) {
                        if here == value
                            || !choice(
                                plan,
                                opts,
                                "manual",
                                &key,
                                manual_label(here, value),
                                manual_label(value, here),
                                false,
                            )
                        {
                            continue;
                        }
                    }
                    put(&mut parts.manual, &key, value.clone());
                }
                plan.lines.push(format!(
                    "手工调频 · 融合 {} 条，候选顺序可能改变",
                    item.count
                ));
            }
        }
        if selected("learning") {
            let (item, bytes) = &data["learning"];
            let mut stats = frequency::statistics(&frequency)?;
            let payload: Value = decode(bytes)?;
            let incoming: Learning = if payload.get("statistics").is_some() {
                decode(bytes)?
            } else {
                ensure!(payload.get("counts").is_some(), "缺少学习次数");
                Learning {
                    statistics: decode(bytes)?,
                    ..Default::default()
                }
            };
            ensure!(
                keys(&incoming.statistics.counts)
                    .union(&keys(&incoming.learned))
                    .count()
                    == item.count,
                "学习记录数量不一致"
            );
            merge_learning(&mut stats, &mut parts, incoming, opts, plan)?;
            plan.put(&frequency, serde_json::to_vec(&stats)?)?;
        }
        let after = book.encode_portable(&parts).map_err(anyhow::Error::msg)?;
        if after != before {
            plan.put(user, after)?;
        }
    }
    if selected("prediction") {
        let (item, bytes) = &data["prediction"];
        let events: BTreeMap<String, crate::Event> = decode(bytes)?;
        ensure!(events.len() == item.count, "预测记录条数无效");
        let store = Store::beside_config(path)?;
        plan.guards.push(store.lock()?);
        let mut snapshot = store.load_locked()?;
        let replacing = mode(opts, "prediction") == Mode::Replace;
        if replacing {
            let removed = snapshot
                .events
                .keys()
                .filter(|k| !events.contains_key(*k))
                .count();
            warn(plan, "prediction", "个人预测记录", events.len(), removed);
            snapshot.events.clear();
            snapshot.retired.clear();
            snapshot.data_epoch = snapshot
                .data_epoch
                .checked_add(1)
                .context("预测记录版本超限")?;
        }
        let mut added = 0;
        for (id, event) in events {
            ensure!(id == event.id, "预测事件身份不符");
            event.validate().map_err(anyhow::Error::msg)?;
            if let Some(old) = snapshot.events.get(&id) {
                ensure!(
                    crate::store::event_digest(old)? == crate::store::event_digest(&event)?,
                    "预测记录身份冲突"
                );
            } else if !snapshot.retired.contains_key(&id) {
                snapshot.events.insert(id, event);
                added += 1;
            }
        }
        if added > 0 || replacing {
            snapshot.generation = snapshot
                .generation
                .checked_add(1)
                .context("预测记录版本超限")?;
            let bytes = serde_json::to_vec(&snapshot)?;
            ensure!(
                bytes.len() as u64 <= u64::from(next.personal.max_mb) * 1024 * 1024,
                "个人预测记录超过配置容量"
            );
            plan.put(&store.root.join("snapshot.json"), bytes)?;
            for journal in files(&store.root)? {
                let name = filename(&journal)?;
                if name
                    .strip_prefix("journal-")
                    .and_then(|n| n.strip_suffix(".jsonl"))
                    .and_then(|n| n.parse::<u64>().ok())
                    .is_some_and(|n| n < snapshot.generation)
                {
                    plan.change(&journal, None)?;
                }
            }
        }
        plan.lines.push(format!(
            "个人预测记录 · 导入 {added}，复用或跳过 {}",
            item.count - added
        ));
    }
    Ok(())
}
