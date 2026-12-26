//! Immutable runtime construction and publication. No filesystem work in input dispatch.
use crate::{BehaviorProfile, Config, Dictionary, StateMachine, TemporaryTables, UserDictionary};
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

/// A consistent resource set. Mutable input buffers belong to sessions.
#[derive(Debug, Clone)]
pub struct RuntimeSnapshot {
    pub revision: u64,
    pub dict: Arc<Dictionary>,
    pub temporary: Arc<TemporaryTables>,
    pub expressions: Arc<crate::expressions::ExpressionResources>,
    pub config: Config,
    pub config_path: PathBuf,
    pub system_table_path: PathBuf,
    pub user_table_path: PathBuf,
}

impl RuntimeSnapshot {
    pub fn state_machine(&self) -> StateMachine {
        let options = self.config.engine_options();
        let mut sm = StateMachine::with_full_behavior(
            Arc::clone(&self.dict),
            self.config.basic.candidate_count as usize,
            options.auto_commit_unique,
            self.config.basic.punctuation_mode,
            self.dict.table_config().max_code_len as usize,
            options.commit_on_max_code_overflow,
        );
        sm.ignore_unmatched_candidate_digit = self.config.basic.ignore_unmatched_candidate_digit;
        sm.menu_pinyin = self.config.basic.menu_pinyin;
        sm.uppercase_english = self.config.basic.uppercase_english;
        sm.width = self.config.basic.character_width;
        sm.punctuation = self.config.basic.punctuation.clone();
        sm.ascii_punctuation_after_digit = self.config.basic.ascii_punctuation_after_digit;
        sm.set_temporary_tables(Arc::clone(&self.temporary));
        sm.set_expression_resources(
            Arc::clone(&self.expressions),
            self.config.expressions.clone(),
        );
        if let Err(error) = sm.set_shortcut_rules(&self.config.shortcuts.rules) {
            log::warn!("[shortcuts] {error}");
        }
        sm
    }
    /// Complete a staged Windows startup without reparsing the main or user table.
    pub fn with_background_resources(&self, system: &Dictionary, profile: BehaviorProfile) -> Self {
        let temporary = TemporaryTables::load_for_profile(
            system,
            &self.system_table_path,
            &self.config.hotkey,
            profile,
        );
        for error in &temporary.load_errors {
            log::warn!("[temporary] {error}");
        }
        if self.config.prediction.enabled || self.config.personal.predict {
            self.dict.prediction_lexicon();
        }
        Self {
            temporary: Arc::new(temporary),
            expressions: Arc::new(crate::expressions::ExpressionResources::load(
                &self.config_path,
                &self.config.expressions,
            )),
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
            ..self.clone()
        }
    }
    pub fn dependencies(&self) -> Vec<PathBuf> {
        let mut paths = vec![
            self.config_path.clone(),
            self.system_table_path.clone(),
            self.user_table_path.clone(),
        ];
        paths.extend(self.temporary.paths.iter().cloned());
        paths.extend(self.expressions.paths().cloned());
        paths
    }
    /// Legacy construction tolerates auxiliary errors so the watcher can inspect new references.
    pub fn initial_from_config(path: PathBuf, config: Config) -> Result<Self, String> {
        RuntimeBuilder::build(path, config, BehaviorProfile::LegacyV1, LoadPolicy::Startup)
            .map_err(|error| error.message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadPolicy {
    Startup,
    /// Publish ordinary input before constructing temporary, expression and prediction resources.
    StartupMain,
    Reload,
}

#[derive(Debug)]
pub struct BuildError {
    pub message: String,
    pub dependencies: Vec<PathBuf>,
}

/// Build is separate from publication and session adoption, and can run on a loader thread.
pub struct RuntimeBuilder;
impl RuntimeBuilder {
    pub fn build(
        config_path: PathBuf,
        config: Config,
        profile: BehaviorProfile,
        policy: LoadPolicy,
    ) -> Result<RuntimeSnapshot, BuildError> {
        Self::build_with_system(config_path, config, profile, policy).map(|(snapshot, _)| snapshot)
    }

    /// Retain the original system table for building reverse lookup off the startup path.
    pub fn build_with_system(
        config_path: PathBuf,
        config: Config,
        profile: BehaviorProfile,
        policy: LoadPolicy,
    ) -> Result<(RuntimeSnapshot, Arc<Dictionary>), BuildError> {
        let system_table_path = crate::config_path::resolve_resource_path(
            &config_path,
            &config.dictionary.system_table,
        );
        let user_table_path =
            crate::config_path::resolve_resource_path(&config_path, &config.dictionary.user_table);
        let mut dependencies = vec![
            config_path.clone(),
            system_table_path.clone(),
            user_table_path.clone(),
        ];
        config
            .validate_for(crate::config::ValidationContext::ActiveResources)
            .map_err(|e| BuildError {
                message: e.to_string(),
                dependencies: dependencies.clone(),
            })?;
        let main = Dictionary::load(&system_table_path).map_err(|e| BuildError {
            message: e.to_string(),
            dependencies: dependencies.clone(),
        })?;
        let temporary = if policy == LoadPolicy::StartupMain {
            // Watch references immediately, including files repaired during background loading.
            let options = &main.table_config().temporary;
            let paths = [&options.pinyin_table, &options.english_table]
                .into_iter()
                .filter_map(|reference| {
                    crate::table_options::TemporaryConfig::resolve_path(
                        &system_table_path,
                        reference,
                    )
                })
                .collect();
            Arc::new(TemporaryTables {
                paths,
                ..Default::default()
            })
        } else {
            Arc::new(TemporaryTables::load_for_profile(
                &main,
                &system_table_path,
                &config.hotkey,
                profile,
            ))
        };
        for error in &temporary.load_errors {
            log::warn!("[temporary] {error}");
        }
        dependencies.extend(temporary.paths.iter().cloned());
        if policy == LoadPolicy::Reload && !temporary.load_errors.is_empty() {
            return Err(BuildError {
                message: temporary.load_errors.join("; "),
                dependencies,
            });
        }
        let expressions = if policy == LoadPolicy::StartupMain {
            Arc::default()
        } else {
            Arc::new(crate::expressions::ExpressionResources::load(
                &config_path,
                &config.expressions,
            ))
        };
        dependencies.extend(expressions.paths().cloned());
        let expression_errors: Vec<_> = expressions.errors().collect();
        for error in &expression_errors {
            log::warn!("[expressions] {error}");
        }
        if policy == LoadPolicy::Reload && !expression_errors.is_empty() {
            return Err(BuildError {
                message: expression_errors.join("; "),
                dependencies,
            });
        }
        let dict =
            merge_dictionary(main.clone(), &user_table_path, &config).map_err(|message| {
                BuildError {
                    message,
                    dependencies,
                }
            })?;
        if policy == LoadPolicy::StartupMain
            && (config.prediction.enabled || config.personal.predict)
        {
            dict.prepare_prediction_in_background();
        } else if config.prediction.enabled || config.personal.predict {
            dict.prediction_lexicon();
        }
        Ok((
            RuntimeSnapshot {
                revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
                dict,
                temporary,
                expressions,
                config,
                config_path,
                system_table_path,
                user_table_path,
            },
            main,
        ))
    }

    /// Windows startup fallback preserves the old retry-main-then-empty policy.
    pub fn legacy_startup(path: PathBuf) -> RuntimeSnapshot {
        let config = match Config::load(&path) {
            Ok(config) => config,
            Err(error) => {
                log::error!("{error}");
                return Self::legacy_fallback(path, Config::default());
            }
        };
        match Self::build(
            path.clone(),
            config.clone(),
            BehaviorProfile::LegacyV1,
            LoadPolicy::Startup,
        ) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                log::error!("{}", error.message);
                Self::legacy_fallback(path, config)
            }
        }
    }

    /// The legacy failure branch deliberately skips auxiliary resources, even if
    /// retrying the main dictionary succeeds. It never retries the whole startup.
    pub fn legacy_fallback(path: PathBuf, config: Config) -> RuntimeSnapshot {
        let system_table_path =
            crate::config_path::resolve_resource_path(&path, &config.dictionary.system_table);
        let user_table_path =
            crate::config_path::resolve_resource_path(&path, &config.dictionary.user_table);
        let dict = load_dictionary(&system_table_path, &user_table_path, &config).unwrap_or_else(
            |error| {
                log::error!("{error}");
                Dictionary::empty()
            },
        );
        RuntimeSnapshot {
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
            dict,
            temporary: Arc::default(),
            expressions: Arc::default(),
            config,
            config_path: path,
            system_table_path,
            user_table_path,
        }
    }
}
pub fn load_dictionary(
    system: &Path,
    user: &Path,
    config: &Config,
) -> Result<Arc<Dictionary>, String> {
    let main = Dictionary::load(system)
        .map_err(|e| format!("加载码表失败 ({}): {e}", system.display()))?;
    merge_dictionary(main, user, config)
}

/// Version 2 user entries add to the strongest matching system row.
pub fn merge_dictionary(
    system: Arc<Dictionary>,
    user_path: &Path,
    config: &Config,
) -> Result<Arc<Dictionary>, String> {
    if !config.dictionary.enable_user_dict {
        return Ok(system);
    }
    let user = UserDictionary::load(user_path)
        .map_err(|e| format!("加载用户词库失败 ({}): {e}", user_path.display()))?;
    Ok(merge_loaded(system, &user))
}

pub(crate) fn merge_loaded(system: Arc<Dictionary>, user: &UserDictionary) -> Arc<Dictionary> {
    if user.entries().is_empty() {
        return system;
    }
    let keys: HashSet<(&str, &str)> = user
        .entries()
        .iter()
        .map(|e| (e.code.as_str(), e.word.as_str()))
        .collect();
    let mut entries = user.entries().to_vec();
    if user.additive() {
        entries.sort_by(|a, b| a.word.cmp(&b.word));
        for entry in &mut entries {
            let base = system.base_weight(&entry.code, &entry.word);
            entry.weight = base.saturating_add(entry.weight);
        }
    }
    entries.extend(
        system
            .entries()
            .iter()
            .filter(|e| !keys.contains(&(e.code.as_str(), e.word.as_str())))
            .cloned(),
    );
    system.with_user_entries(entries, user)
}

/// Reserve request order before background work. Failed newer requests also invalidate older work.
pub struct RuntimeStore {
    current: ArcSwap<RuntimeSnapshot>,
    request: Mutex<u64>,
}
impl RuntimeStore {
    pub fn new(initial: RuntimeSnapshot) -> Self {
        Self {
            current: ArcSwap::from_pointee(initial),
            request: Mutex::new(0),
        }
    }
    pub fn request(&self) -> u64 {
        let mut n = self.request.lock();
        *n += 1;
        *n
    }
    pub fn snapshot(&self) -> Arc<RuntimeSnapshot> {
        self.current.load_full()
    }
    pub fn publish(&self, request: u64, snapshot: RuntimeSnapshot) -> bool {
        let mut latest = self.request.lock();
        if request != *latest
            || !snapshot.temporary.load_errors.is_empty()
            || snapshot.expressions.errors().next().is_some()
        {
            return false;
        }
        self.current.store(Arc::new(snapshot));
        *latest += 1;
        true
    }
}
