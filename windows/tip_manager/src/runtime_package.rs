//! Locate the protected machine runtime and the existing user data.
use semver::Version;
use std::{fs,io,path::{Path,PathBuf}};

pub const DIRECTORY: &str = "MyWubi Runtime";
pub fn machine_root() -> io::Result<PathBuf> {
    use winreg::{enums::*, RegKey};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion",
        KEY_READ | KEY_WOW64_64KEY,
    )?;
    let directory: String = key.get_value("ProgramFilesDir")?;
    Ok(PathBuf::from(directory).join(DIRECTORY))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn version(text: &str) -> io::Result<Version> {
    let v = Version::parse(text).map_err(|_| invalid("无效的引擎版本"))?;
    if !v.pre.is_empty() || !v.build.is_empty() {
        return Err(invalid("仅支持正式引擎版本"));
    }
    Ok(v)
}

pub fn active(runtime: &Path) -> io::Result<Version> {
    version(fs::read_to_string(runtime.join("versions/active-version"))?.trim())
}

pub fn is_installed_engine(directory: &Path) -> bool {
    let Some(parent) = directory.parent() else {
        return false;
    };
    (parent.ends_with("versions")
        && parent
            .parent()
            .is_some_and(|root| root.ends_with(DIRECTORY)))
        || (directory.ends_with("entry") && parent.ends_with(DIRECTORY))
}

/// Only use the Velopack directory for configuration and bundled data. Executable
/// helpers always come from the same verified directory as the mapped engine.
pub fn application_directory(engine: &Path) -> PathBuf {
    if is_installed_engine(engine) {
        let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        if let Ok(key) =
            user.open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\MyWubi")
        {
            if let Ok(location) = key.get_value::<String, _>("InstallLocation") {
                let current = PathBuf::from(location).join("current");
                if current.is_absolute() && current.join("sq.version").is_file() {
                    return current;
                }
            }
        }
    }
    engine.to_owned()
}
