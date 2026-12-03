//! A quick-word panel edits its own draft and persists only an explicitly saved pair.
use crate::{
    config_path::resolve_resource_path,
    data::{FileVersion, WritePolicy},
    phrase::FullCodeIndex,
    Config, Dictionary, Entry, UserDictionary,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

pub struct WordBook {
    config_path: PathBuf,
    system_path: PathBuf,
    user_path: PathBuf,
    pub main: Arc<Dictionary>,
    pub index: FullCodeIndex,
    user: UserDictionary,
    pub enabled: bool,
}

impl WordBook {
    pub fn open(config_path: &Path) -> Result<Self, String> {
        let cfg = Config::load(config_path).map_err(|e| e.to_string())?;
        let system_path = resolve_resource_path(config_path, &cfg.dictionary.system_table);
        let user_path = resolve_resource_path(config_path, &cfg.dictionary.user_table);
        let main = Dictionary::load(&system_path).map_err(|e| e.to_string())?;
        let index = FullCodeIndex::new(main.entries());
        let user =
            UserDictionary::for_edit(&user_path, Some(&system_path)).map_err(|e| e.to_string())?;
        Ok(Self {
            config_path: config_path.into(),
            system_path,
            user_path,
            main,
            index,
            user,
            enabled: cfg.dictionary.enable_user_dict,
        })
    }

    pub fn matches(&self, code: &str) -> BTreeSet<&str> {
        self.main
            .exact(code)
            .into_iter()
            .chain(self.user.entries().iter().filter(|e| e.code == code))
            .map(|e| e.word.as_str())
            .collect()
    }

    /// Reopen the user dictionary on every attempt so a retry observes a concurrent save.
    pub fn save(&self, code: &str, word: &str, enable: bool) -> Result<(), String> {
        let entry = Entry {
            code: code.trim().into(),
            word: word.trim().into(),
            weight: 1,
        };
        let current_main = Dictionary::load(&self.system_path).map_err(|e| e.to_string())?;
        let table = current_main.table_config();
        let report = crate::validate_table(table, std::slice::from_ref(&entry), 1);
        if let Some(issue) = report.issues.first() {
            return Err(issue.message.clone());
        }
        let version = FileVersion::read(&self.config_path).map_err(|e| e.to_string())?;
        let mut cfg = Config::load(&self.config_path).map_err(|e| e.to_string())?;
        if resolve_resource_path(&self.config_path, &cfg.dictionary.system_table)
            != self.system_path
            || resolve_resource_path(&self.config_path, &cfg.dictionary.user_table)
                != self.user_path
        {
            return Err("当前码表已切换，请重新打开造词面板".into());
        }
        if !cfg.dictionary.enable_user_dict {
            if !enable {
                return Err("请先启用用户词库".into());
            }
            cfg.dictionary.enable_user_dict = true;
            crate::data::save_config(
                &cfg,
                &self.config_path,
                crate::config::ValidationContext::TouchSave,
                WritePolicy::Expected(version),
            )
            .map_err(|e| e.to_string())?;
        }
        let mut user = UserDictionary::for_edit(&self.user_path, Some(&self.system_path))
            .map_err(|e| e.to_string())?;
        if current_main
            .exact(&entry.code)
            .iter()
            .any(|e| e.word == entry.word)
            || user
                .entries()
                .iter()
                .any(|e| e.code == entry.code && e.word == entry.word)
        {
            return Ok(());
        }
        user.add(entry).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_and_retrying_preserve_existing_weights_and_distinct_pairs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.dictionary.system_table = "main.dict".into();
        cfg.dictionary.user_table = "user.dict".into();
        cfg.save(&path).unwrap();
        std::fs::write(dir.path().join("main.dict"), "aa\t甲\t76\n").unwrap();
        let book = WordBook::open(&path).unwrap();
        book.save("aa", "甲", true).unwrap();
        // A blocked destination preserves the original table and can be retried.
        let user = dir.path().join("user.dict");
        std::fs::create_dir(&user).unwrap();
        assert!(book.save("aa", "乙", false).is_err());
        std::fs::remove_dir(&user).unwrap();
        book.save("aa", "乙", false).unwrap();
        book.save("aa", "乙", false).unwrap();
        book.save("ab", "乙", false).unwrap();
        let mut dictionary =
            UserDictionary::for_edit(&user, Some(&dir.path().join("main.dict"))).unwrap();
        let index = dictionary
            .entries()
            .iter()
            .position(|entry| entry.code == "aa" && entry.word == "乙")
            .unwrap();
        dictionary
            .update(
                index,
                Entry {
                    code: "aa".into(),
                    word: "乙".into(),
                    weight: 923,
                },
            )
            .unwrap();
        let before = std::fs::read(&user).unwrap();
        book.save("aa", "乙", false).unwrap();
        assert_eq!(before, std::fs::read(&user).unwrap());
        let loaded = WordBook::open(&path).unwrap();
        assert!(loaded.enabled);
        assert_eq!(loaded.matches("aa"), BTreeSet::from(["甲", "乙"]));
        assert_eq!(loaded.user.entries().len(), 2);
        assert_eq!(loaded.main.exact("aa")[0].weight, 76);
    }
}
