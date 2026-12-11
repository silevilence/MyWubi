mod trie;
use crate::{frequency::Ranking, Dictionary, SearchOptions};
use std::collections::BTreeSet;
use trie::{Span, Trie};

type Postings<'a> = (Vec<(&'a str, Span)>, Vec<u32>);

/// Build from the same deduplicated and ranked rows as a live, unbounded query.
/// Only IDs are retained, so words and code strings still belong to the dictionary.
fn postings<'a>(dict: &'a Dictionary, ranking: &Ranking) -> Option<Postings<'a>> {
    let entries = dict.entries();
    let mut prefixes = BTreeSet::new();
    for entry in entries {
        // Index ordinary short codes; longer input still uses the normal search.
        for (i, ch) in entry.code.char_indices().take(8) {
            prefixes.insert(&entry.code[..i + ch.len_utf8()]);
        }
    }
    let mut keys = Vec::with_capacity(prefixes.len());
    let mut ids = Vec::new();
    for prefix in prefixes {
        let mut rows = dict.search_literal(
            prefix,
            SearchOptions {
                prefer_exact: true,
                limit: entries.len(),
            },
        );
        ranking.sort(prefix, &mut rows);
        let span = Span {
            start: u32::try_from(ids.len()).ok()?,
            len: u32::try_from(rows.len()).ok()?,
        };
        for row in rows {
            // search_literal borrows entries from this single contiguous slice.
            let index = (std::ptr::from_ref(row).addr() - entries.as_ptr().addr())
                / size_of::<crate::Entry>();
            ids.push(u32::try_from(index).ok()?);
        }
        keys.push((prefix, span));
    }
    Some((keys, ids))
}

use crate::runtime::RuntimeSnapshot;
use std::sync::{Arc, Weak};

#[derive(Debug)]
pub(crate) struct Index {
    table: Weak<Dictionary>,
    config_path: std::path::PathBuf,
    system_path: std::path::PathBuf,
    user_path: std::path::PathBuf,
    frequency: crate::frequency::FrequencyConfig,
    user_enabled: bool,
    directory: Trie,
    rows: Box<[u32]>,
}

impl Index {
    fn matches(&self, runtime: &RuntimeSnapshot) -> bool {
        self.config_path == runtime.config_path
            && self.system_path == runtime.system_table_path
            && self.user_path == runtime.user_table_path
            && self.frequency == runtime.config.frequency
            && self.user_enabled == runtime.config.dictionary.enable_user_dict
    }

    pub(crate) fn lookup(&self, dict: &Dictionary, prefix: &str) -> Option<&[u32]> {
        if !std::ptr::eq(self.table.as_ptr(), dict)
            || prefix.is_empty()
            || dict
                .table_config()
                .wildcard_key
                .is_some_and(|ch| prefix.contains(ch))
            || dict.table_config().is_repeat_code(prefix)
            || prefix.chars().count() > 8
        {
            return None;
        }
        let span = self.directory.get(prefix).unwrap_or_default();
        Some(&self.rows[span.start as usize..][..span.len as usize])
    }
}

impl RuntimeSnapshot {
    pub(crate) fn cached_ranking(&self) -> Option<Arc<Ranking>> {
        self.dict
            .ranked
            .load_full()
            .filter(|rank| rank.index.as_ref().is_some_and(|i| i.matches(self)))
    }

    /// Called by platform background workers. Active input sessions retain their ranking
    /// while the worker builds, and adopt the replacement between words.
    pub fn refresh_ranked_prefixes(&self) -> Result<(), String> {
        if self.dict.pinyin_group_index().is_some() || self.dict.is_empty() {
            return Ok(());
        }
        let _builder = self.dict.rank_builder.lock();
        let mut rank = if self.config.frequency.rank {
            Ranking::load(self)?
        } else {
            Ranking::default()
        };
        if self
            .cached_ranking()
            .is_some_and(|old| old.same_weights(&rank))
        {
            return Ok(());
        }
        let (keys, rows) = postings(&self.dict, &rank).ok_or("码表超过前缀索引容量")?;
        rank.index = Some(Index {
            table: Arc::downgrade(&self.dict),
            config_path: self.config_path.clone(),
            system_path: self.system_table_path.clone(),
            user_path: self.user_table_path.clone(),
            frequency: self.config.frequency.clone(),
            user_enabled: self.config.dictionary.enable_user_dict,
            directory: Trie::new(&keys).ok_or("前缀节点过多")?,
            rows: rows.into_boxed_slice(),
        });
        self.dict.ranked.store(Some(Arc::new(rank)));
        Ok(())
    }
}
