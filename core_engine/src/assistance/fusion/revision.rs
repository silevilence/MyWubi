//! Only in-flight rounds hold strong references. A data change retires
//! their answers without a file-system check on each input or timer tick.
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Weak,
    },
};

static ACTIVE: LazyLock<Mutex<HashMap<PathBuf, Weak<AtomicBool>>>> =
    LazyLock::new(Default::default);

pub(super) fn subscribe(profile: PathBuf) -> Arc<AtomicBool> {
    let mut active = ACTIVE.lock();
    if let Some(flag) = active.get(&profile).and_then(Weak::upgrade) {
        return flag;
    }
    active.retain(|_, flag| flag.strong_count() > 0);
    let flag = Arc::new(AtomicBool::new(false));
    active.insert(profile, Arc::downgrade(&flag));
    flag
}

/// Discard unpublished personal answers for this store on a revision change.
/// General model and dictionary answers remain eligible.
pub fn revoke_personal(profile: &Path) {
    if let Some(flag) = ACTIVE
        .lock()
        .remove(profile)
        .and_then(|flag| flag.upgrade())
    {
        flag.store(true, Ordering::Release);
    }
}
