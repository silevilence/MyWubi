//! File logs shared by the settings process and TSF hosts.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const SEGMENT_BYTES: u64 = 512 * 1024;

/// Keep log handles out of Velopack's replaceable application directory.
pub fn directory(binary_dir: &Path, local_data: Option<&Path>) -> PathBuf {
    if let Some(profile) = crate::runtime_package::debug_profile(binary_dir) {
        return profile.join("log");
    }
    if crate::runtime_package::is_installed_engine(binary_dir) {
        if let Some(local) = local_data {
            return local.join("MyWubi/log");
        }
    }
    if binary_dir
        .file_name()
        .is_some_and(|s| s.eq_ignore_ascii_case("current"))
        && binary_dir.join("sq.version").is_file()
    {
        if let Some(root) = binary_dir.parent() {
            return root.join("log");
        }
    }
    binary_dir.join("log")
}

fn open_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_extension("log.lock"))
}

// Older releases wrote unbounded files. Drop only a leading partial record.
fn tail(mut file: File, limit: u64) -> io::Result<Vec<u8>> {
    let length = file.metadata()?.len();
    let start = length.saturating_sub(limit);
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if start > 0 {
        let first = bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        bytes.drain(..first);
    }
    Ok(bytes)
}

pub fn snapshot(path: &Path) -> io::Result<Vec<u8>> {
    // Historical logs can be in a read-only directory and have no lock file.
    let guard = match File::open(path.with_extension("log.lock")) {
        Ok(file) => {
            file.lock_shared()?;
            Some(file)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    for segment in [path.with_extension("log.1"), path.to_owned()] {
        match File::open(segment) {
            Ok(file) => bytes.extend(tail(file, SEGMENT_BYTES)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    drop(guard);
    Ok(bytes)
}

fn append(path: &Path, line: &str, limit: u64) -> io::Result<()> {
    // A separate lock file survives rotation. Reopen the active file under that
    // lock so other TSF hosts never keep appending to an archived generation.
    let guard = open_lock(path)?;
    guard.lock()?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(path)?;
    let len = file.metadata()?.len();
    if len + line.len() as u64 > limit {
        let archive = path.with_extension("log.1");
        if len > limit {
            let retained = tail(file, limit)?;
            let mut temp =
                tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
            temp.write_all(&retained)?;
            temp.persist(archive)?;
            file = File::create(path)?;
        } else {
            drop(file);
            fs::rename(path, archive)?;
            file = File::create(path)?;
        }
    }
    file.write_all(line.as_bytes())
}

struct Logger(PathBuf);

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::max_level()
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let mut line = format!(
                "[{}.{:03}] [{}] [{}] {}",
                now.as_secs(),
                now.subsec_millis(),
                record.level(),
                record.target(),
                record.args()
            )
            .replace(['\r', '\n'], " ");
            if line.len() > 8192 {
                line.truncate(line.floor_char_boundary(8192));
                line.push('…');
            }
            line.push('\n');
            let _ = append(&self.0, &line, SEGMENT_BYTES);
        }
    }
    fn flush(&self) {}
}

pub fn init(path: PathBuf) -> Option<PathBuf> {
    fs::create_dir_all(path.parent()?).ok()?;
    let level = std::env::var("RUST_LOG")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(log::LevelFilter::Info);
    log::set_boxed_logger(Box::new(Logger(path.clone()))).ok()?;
    log::set_max_level(level);
    log::info!("诊断日志已启动");
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_legacy_history_and_rotates_across_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.log");
        fs::write(&path, "old\nold\nold\nlast\n").unwrap();
        append(&path, "new\n", 9).unwrap();
        assert_eq!(snapshot(&path).unwrap(), b"old\nlast\nnew\n");
        append(&path, "next\n", 9).unwrap();
        append(&path, "again\n", 9).unwrap();
        assert_eq!(snapshot(&path).unwrap(), b"new\nnext\nagain\n");
    }

    #[test]
    fn concurrent_hosts_keep_complete_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("im_engine.log");
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..100 {
                        append(&path, "record\n", 350).unwrap();
                    }
                });
            }
        });
        assert_eq!(snapshot(&path).unwrap(), "record\n".repeat(100).as_bytes());
    }
}
