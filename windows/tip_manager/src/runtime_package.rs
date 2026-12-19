//! Engine update protocol. Only the user-side client opens a ZIP. The publisher
//! consumes a bounded signed header and three fixed streams in a protected store.
use ring::signature::{UnparsedPublicKey, ED25519};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub const DIRECTORY: &str = "MyWubi Runtime";
const DEBUG_DIRECTORY: &str = "MyWubi Debug Runtime";

pub fn debug_root(generation: &Path) -> Option<&Path> {
    let versions = generation.parent()?;
    versions
        .parent()
        .filter(|root| versions.ends_with("versions") && root.ends_with(DEBUG_DIRECTORY))
}

/// Only configuration and dictionaries may be resolved through this path.
/// Executable helpers always stay beside the protected engine DLL.
pub fn debug_profile(generation: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY,
        KF_FLAG_NO_PACKAGE_REDIRECTION,
    };
    let root = debug_root(generation)?;
    let name = fs::read_to_string(root.join("entry/profile-name")).ok()?;
    let name = name.trim();
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        || name.starts_with('.')
    {
        return None;
    }
    unsafe {
        let local = SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            KF_FLAG_DONT_VERIFY | KF_FLAG_NO_PACKAGE_REDIRECTION,
            None,
        )
        .ok()?;
        let path = PathBuf::from(std::ffi::OsString::from_wide(local.as_wide()));
        CoTaskMemFree(Some(local.0.cast()));
        // The protected marker selects the profile. SearchHost may start before
        // the desktop grants file access, so probing config.toml here can select
        // an unrelated roaming dictionary for the lifetime of that process.
        Some(path.join("MyWubi/test-builds").join(name))
    }
}
pub fn machine_root() -> io::Result<PathBuf> {
    use winreg::{enums::*, RegKey};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion",
        KEY_READ | KEY_WOW64_64KEY,
    )?;
    let directory: String = key.get_value("ProgramFilesDir")?;
    Ok(PathBuf::from(directory).join(DIRECTORY))
}
pub const FILES: [&str; 3] = ["im_engine.dll", crate::X86_DLL, "settings.exe"];
const MAX_HEADER: usize = 16384;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Deserialize)]
struct Manifest {
    format: u32,
    version: String,
    files: [Asset; 3],
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    bytes: u64,
    sha256: String,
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

/// Serialize selected files only. The receiver never opens a client-supplied path.
pub fn write_request(package: &Path, expected: &Version, out: &mut impl Write) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(package)?)?;
    let mut member = |name: &str, limit: u64| -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        zip.by_name(&format!("lib/app/{name}"))?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(invalid("引擎包清单超长"));
        }
        Ok(bytes)
    };
    let header = member("tip-engine.json", MAX_HEADER as u64)?;
    let claimed: Manifest = serde_json::from_slice(&header)?;
    if version(&claimed.version)? != *expected {
        return Err(invalid("签名清单的版本与所选更新不同"));
    }
    let signature = member("tip-engine.sig", 64)?;
    if signature.len() != 64 {
        return Err(invalid("签名长度错误"));
    }
    out.write_all(&(header.len() as u32).to_le_bytes())?;
    out.write_all(&header)?;
    out.write_all(&signature)?;
    for name in FILES {
        let mut entry = zip
            .by_name(&format!("lib/app/{name}"))?
            .take(256 * 1024 * 1024 + 1);
        if io::copy(&mut entry, out)? > 256 * 1024 * 1024 {
            return Err(invalid("引擎包文件过大"));
        }
    }
    Ok(())
}

/// Publish in one writer (the demand-start publisher or initial provisioning).
/// The trusted public key lives beside the protected publisher, outside the inbox.
pub fn publish(mut input: impl Read, runtime: &Path, public_key: &[u8]) -> io::Result<Version> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_HEADER {
        return Err(invalid("引擎包清单超长"));
    }
    let mut header = vec![0; length];
    let mut sig = [0; 64];
    input.read_exact(&mut header)?;
    input.read_exact(&mut sig)?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&header, &sig)
        .map_err(|_| invalid("引擎清单签名无效"))?;
    let manifest: Manifest = serde_json::from_slice(&header)?;
    let next = version(&manifest.version)?;
    if manifest.format != 1 {
        return Err(invalid("固定入口不支持该引擎格式"));
    }
    let previous = match active(runtime) {
        Ok(installed) if installed > next => return Err(invalid("已安装更新的引擎")),
        Ok(installed) => Some(installed),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => None,
    };
    let versions = runtime.join("versions");
    fs::create_dir_all(&versions)?;
    let staging = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(&versions)?;
    let dest = versions.join(next.to_string());
    for (asset, name) in manifest.files.iter().zip(FILES) {
        if asset.name != name || asset.bytes == 0 || asset.bytes > 256 * 1024 * 1024 {
            return Err(invalid("引擎包文件清单不匹配"));
        }
        let path = staging.path().join(name);
        let mut file = File::create(&path)?;
        if io::copy(&mut input.by_ref().take(asset.bytes), &mut file)? != asset.bytes {
            return Err(invalid("引擎包不完整"));
        }
        file.sync_all()?;
        drop(file);
        verify_file(&path, asset)?;
        if dest.exists() {
            verify_file(&dest.join(name), asset)?;
        }
    }
    if input.read(&mut [0; 1])? != 0 {
        return Err(invalid("引擎包尾部有额外内容"));
    }
    if !dest.exists() {
        File::create(staging.path().join("lease"))?.sync_all()?;
        fs::rename(staging.path(), &dest)?;
    }
    let mut marker = tempfile::NamedTempFile::new_in(&versions)?;
    write!(marker, "{next}")?;
    marker.as_file().sync_all()?;
    marker.persist(versions.join("active-version"))?;
    if previous.as_ref() != Some(&next) {
        reclaim(runtime, &next, previous.as_ref());
    }
    Ok(next)
}

fn reclaim(runtime: &Path, active: &Version, previous: Option<&Version>) {
    let Ok(baseline) = fs::read_to_string(runtime.join("entry/baseline-version")) else {
        return;
    };
    let Ok(children) = fs::read_dir(runtime.join("versions")) else {
        return;
    };
    for child in children.flatten() {
        let name = child.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(v) = version(name) else { continue };
        if v >= *active || Some(&v) == previous || name == baseline.trim() {
            continue;
        }
        let directory = child.path();
        // A mapped generation holds "lease" without FILE_SHARE_DELETE.
        // Once the rename succeeds, no new host can enter this generation.
        let retiring = directory.join("retiring");
        if !retiring.is_file() && fs::rename(directory.join("lease"), &retiring).is_err() {
            continue;
        }
        for file in FILES {
            let _ = fs::remove_file(directory.join(file));
        }
        if FILES.iter().all(|f| !directory.join(f).exists()) {
            let _ = fs::remove_file(retiring);
            let _ = fs::remove_dir(directory);
        }
    }
}

fn verify_file(path: &Path, asset: &Asset) -> io::Result<()> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    if format!("{:x}", digest.finalize()) != asset.sha256 {
        return Err(invalid(&format!("{} 校验失败", asset.name)));
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn debug_profile_does_not_switch_to_roaming_before_config_is_readable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(DEBUG_DIRECTORY);
        let generation = root.join("versions/1.0.1");
        let name = format!("pending-profile-{}", std::process::id());
        fs::create_dir_all(root.join("entry")).unwrap();
        fs::write(root.join("entry/profile-name"), &name).unwrap();
        let profile = debug_profile(&generation).unwrap();
        assert!(profile.ends_with(Path::new("MyWubi/test-builds").join(name)));
        fs::write(root.join("entry/profile-name"), "../invalid").unwrap();
        assert!(debug_profile(&generation).is_none());
    }

    fn request(signer: &Ed25519KeyPair, version: &str, data: &[u8]) -> Vec<u8> {
        let assets = FILES.map(|name| serde_json::json!({"name":name,"bytes":data.len(),"sha256":format!("{:x}",Sha256::digest(data))}));
        let header =
            serde_json::to_vec(&serde_json::json!({"format":1,"version":version,"files":assets}))
                .unwrap();
        let mut buf = (header.len() as u32).to_le_bytes().to_vec();
        buf.extend(&header);
        buf.extend(signer.sign(&header).as_ref());
        for _ in FILES {
            buf.extend(data);
        }
        buf
    }

    #[test]
    fn pinned_key_and_complete_generation_are_required_before_activation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let signer = Ed25519KeyPair::from_seed_unchecked(&[1; 32]).unwrap();
        let key = signer.public_key().as_ref();
        let old = request(&signer, "1.0.0", b"old");
        publish(old.as_slice(), root, key).unwrap();
        let held = File::open(root.join("versions/1.0.0/im_engine.dll")).unwrap();
        let attacker = Ed25519KeyPair::from_seed_unchecked(&[2; 32]).unwrap();
        let forged = request(&attacker, "2.0.0", b"altered");
        assert!(publish(forged.as_slice(), root, key).is_err());
        let good = request(&signer, "2.0.0", b"new");
        let mut damaged = good.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert!(publish(damaged.as_slice(), root, key).is_err());
        assert!(publish(&good[..good.len() - 1], root, key).is_err());
        assert_eq!(active(root).unwrap(), Version::new(1, 0, 0));
        assert!(!root.join("versions/2.0.0").exists());
        publish(good.as_slice(), root, key).unwrap();
        publish(good.as_slice(), root, key).unwrap();
        assert!(publish(old.as_slice(), root, key).is_err());
        assert!(publish(
            request(&signer, "2.0.0", b"collision").as_slice(),
            root,
            key
        )
        .is_err());
        assert_eq!(active(root).unwrap(), Version::new(2, 0, 0));
        assert_eq!(held.metadata().unwrap().len(), 3);
        assert_eq!(
            fs::read(root.join("versions/2.0.0/settings.exe")).unwrap(),
            b"new"
        );
    }

    #[test]
    fn retirement_keeps_the_baseline_previous_and_mapped_generations() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let signer = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        fs::create_dir(root.join("entry")).unwrap();
        fs::write(root.join("entry/baseline-version"), "1.0.0").unwrap();
        let install = |n| {
            let data = request(&signer, &format!("1.0.{n}"), b"engine");
            publish(data.as_slice(), root, signer.public_key().as_ref()).unwrap();
        };
        install(0);
        install(1);
        let occupied = root.join("versions/1.0.1");
        let lease = File::options()
            .read(true)
            .share_mode(1)
            .open(occupied.join("lease"))
            .unwrap();
        install(2);
        install(3);
        assert!(occupied.is_dir());
        drop(lease);
        install(4);
        assert!(!occupied.exists());
        assert!(!root.join("versions/1.0.2").exists());
        for version in ["1.0.0", "1.0.3", "1.0.4"] {
            assert!(root
                .join("versions")
                .join(version)
                .join("im_engine.dll")
                .is_file());
        }
    }
}
