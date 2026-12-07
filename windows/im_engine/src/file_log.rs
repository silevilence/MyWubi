//! im_engine.dll 文件日志初始化。
//!
//! 安装版将日志放在 Velopack 替换的目录之外。
//! 文件日志必须在 DllMain loader lock 之外初始化，
//! 在 `DllGetClassObject` 或 `im_engine_init` 等安全时机调用。

use std::path::{Path, PathBuf};

fn log_file_path(dll_dir: &Path) -> PathBuf {
    tip_manager::diagnostic_log::directory(dll_dir, dirs::data_local_dir().as_deref())
        .join("im_engine.log")
}

pub fn init() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        if let Some(directory) = crate::dll_directory() {
            tip_manager::diagnostic_log::init(log_file_path(Path::new(&directory)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, File},
        io::Write,
    };

    #[test]
    fn active_engine_log_allows_velopack_to_move_current_into_its_backup() {
        let install = tempfile::tempdir().unwrap();
        let current = install.path().join("current");
        let backup = install.path().join("packages/VelopackTemp");
        fs::create_dir(&current).unwrap();
        fs::create_dir_all(&backup).unwrap();
        assert_eq!(log_file_path(&current), current.join("log/im_engine.log"));
        File::create(current.join("sq.version")).unwrap();
        let path = log_file_path(&current);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut log = File::create(&path).unwrap();
        fs::rename(&current, backup.join("old")).unwrap();
        log.write_all(b"still running").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"still running");
    }
}
