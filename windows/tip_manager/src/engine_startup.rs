//! Current-user logon command and the active engine selected by this installation.
use crate::runtime_package as package;
use std::{
    io,
    path::{Path, PathBuf},
};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "MyWubi";

pub fn selected_helper(shell: &Path) -> io::Result<PathBuf> {
    if shell.join("sq.version").is_file() {
        let root = package::machine_root()?;
        if package::application_directory(&root.join("entry")) == shell {
            let active = package::active(&root)?;
            return Ok(root
                .join("versions")
                .join(active.to_string())
                .join("settings.exe"));
        }
    }
    Ok(shell.join("settings.exe"))
}

pub fn shell_for(engine: &Path) -> PathBuf {
    package::application_directory(engine).join("settings.exe")
}

fn command(shell: &Path) -> String {
    format!("\"{}\" --start-input-engine", shell.display())
}
pub fn enabled(shell: &Path) -> io::Result<bool> {
    match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN)
        .and_then(|key| key.get_value::<String, _>(NAME))
    {
        Ok(value) => Ok(value.eq_ignore_ascii_case(&command(shell))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
pub fn set_enabled(shell: &Path, enable: bool) -> io::Result<()> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
    if enable {
        key.set_value(NAME, &command(shell))
    } else if enabled(shell)? {
        key.delete_value(NAME)
    } else {
        Ok(())
    }
}
