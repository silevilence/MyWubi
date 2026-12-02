//! Demand-start engine publisher. The service accepts no paths or commands.
//! Its input slot is writable by desktop users. Only its signed, fixed file
//! set can reach the runtime directory consumed by privileged TSF hosts.
use std::{
    error::Error,
    fs::{self, OpenOptions},
    io,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};
use tip_manager::runtime_package;
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{Foundation::ERROR_SERVICE_SPECIFIC_ERROR, System::Services::*},
};

type Outcome<T> = Result<T, Box<dyn Error>>;
const SERVICE: PCWSTR = w!("MyWubiEngineUpdate");

fn import(root: &Path) -> Outcome<()> {
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let public = fs::read(root.join("entry/tip-engine.pub"))?;
    let inbox = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(root.join("inbox"))?;
    if inbox.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("更新收件文件无效".into());
    }
    runtime_package::publish(inbox, root, &public)?;
    Ok(())
}

unsafe extern "system" fn control(_: u32) {}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    let Ok(handle) = RegisterServiceCtrlHandlerW(SERVICE, Some(control)) else {
        return;
    };
    let mut status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: SERVICE_RUNNING,
        ..Default::default()
    };
    if SetServiceStatus(handle, &status).is_err() {
        return;
    }
    let result = std::panic::catch_unwind(|| import(&runtime_package::machine_root()?));
    if !matches!(result, Ok(Ok(()))) {
        status.dwWin32ExitCode = ERROR_SERVICE_SPECIFIC_ERROR.0;
        status.dwServiceSpecificExitCode = 1;
    }
    status.dwCurrentState = SERVICE_STOPPED;
    let _ = SetServiceStatus(handle, &status);
}

struct ServiceHandle(SC_HANDLE);
impl Drop for ServiceHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn apply(package: &Path, expected: &semver::Version) -> Outcome<()> {
    let directory = runtime_package::machine_root()?;
    // Open provisioned files only. Hold the gate until the result is observed
    // so concurrent setup and settings invocations cannot mix requests.
    let _gate = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(directory.join("client.lock"))?;
    let mut inbox = OpenOptions::new()
        .access_mode(
            windows::Win32::Storage::FileSystem::FILE_WRITE_DATA.0
                | windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES.0,
        )
        .custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT.0)
        .share_mode(0)
        .open(directory.join("inbox"))?;
    if inbox.metadata()?.file_attributes()
        & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0
        != 0
    {
        return Err("更新收件文件无效".into());
    }
    inbox.set_len(0)?;
    runtime_package::write_request(package, expected, &mut inbox)?;
    inbox.sync_all()?;
    drop(inbox);
    unsafe {
        let scm = ServiceHandle(OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?);
        let publisher = ServiceHandle(OpenServiceW(
            scm.0,
            SERVICE,
            SERVICE_QUERY_STATUS | SERVICE_START,
        )?);
        StartServiceW(publisher.0, None)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let mut status = SERVICE_STATUS::default();
            QueryServiceStatus(publisher.0, &mut status)?;
            if status.dwCurrentState == SERVICE_STOPPED {
                if status.dwWin32ExitCode != 0 {
                    return Err("引擎更新未通过签名、版本或文件校验".into());
                }
                break;
            }
            if Instant::now() >= deadline {
                return Err("等待引擎更新超时".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if runtime_package::active(&directory)? != *expected {
        return Err("活动引擎版本和目标版本不同".into());
    }
    Ok(())
}

fn run() -> Outcome<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--bootstrap" => {
            let root = runtime_package::machine_root()?;
            let entry = root.join("entry");
            runtime_package::publish(
                fs::File::open(entry.join("initial-request"))?,
                &root,
                &fs::read(entry.join("tip-engine.pub"))?,
            )?;
        }
        [] => unsafe {
            let entries = [
                SERVICE_TABLE_ENTRYW {
                    lpServiceName: PWSTR(SERVICE.0.cast_mut()),
                    lpServiceProc: Some(service_main),
                },
                SERVICE_TABLE_ENTRYW::default(),
            ];
            StartServiceCtrlDispatcherW(entries.as_ptr())?;
        },
        [flag, package, target] if flag == "--apply" => {
            let version = target.to_str().ok_or("无效的目标版本")?.parse()?;
            apply(Path::new(package), &version)?;
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "无效的更新参数").into()),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
