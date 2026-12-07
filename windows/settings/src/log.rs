use std::path::PathBuf;

pub(crate) fn directory() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(tip_manager::diagnostic_log::directory(
        exe.parent()?,
        dirs::data_local_dir().as_deref(),
    ))
}

pub fn init() -> Option<PathBuf> {
    tip_manager::diagnostic_log::init(directory()?.join("settings.log"))
}
