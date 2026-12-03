//! Long-lived, local duplex connections for TSF sessions. A connection owns exactly one
//! input context. The kernel drops it when its host exits, including during an edit.
use super::*;
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
const FRAME_LIMIT: usize = 4 * 1024 * 1024;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Identity {
    logon: u64,
    integrity: u32,
    session: u32,
}

fn identity(process: HANDLE) -> io::Result<Identity> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle(token);
        let mut stats = TOKEN_STATISTICS::default();
        let mut size = 0;
        GetTokenInformation(
            token.0,
            TokenStatistics,
            Some((&raw mut stats).cast()),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut size,
        )?;
        let mut session = 0u32;
        GetTokenInformation(
            token.0,
            TokenSessionId,
            Some((&raw mut session).cast()),
            4,
            &mut size,
        )?;
        let _ = GetTokenInformation(token.0, TokenIntegrityLevel, None, 0, &mut size);
        let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = (*GetSidSubAuthorityCount(sid))
            .checked_sub(1)
            .ok_or_else(invalid)?;
        let integrity = *GetSidSubAuthority(sid, u32::from(last));
        Ok(Identity {
            logon: ((stats.AuthenticationId.HighPart as u64) << 32)
                | u64::from(stats.AuthenticationId.LowPart),
            integrity,
            session,
        })
    }
}

/// Compare the service with the interactive shell. A separately elevated editor must
/// not start a second tray; a desktop running entirely elevated still needs its icon.
pub fn desktop_owner(shell_pid: u32) -> io::Result<Option<bool>> {
    let user = identity(unsafe { GetCurrentProcess() })?;
    if user.session == 0 || !(0x2000..0x4000).contains(&user.integrity) || is_app_container()? {
        return Ok(None);
    }
    let elevated = user.integrity >= 0x3000;
    if shell_pid == 0 {
        return Ok((!elevated).then_some(false));
    }
    let shell =
        OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid)? });
    Ok((identity(shell.0)? == user).then_some(elevated))
}

/// AppContainer clients cannot join the desktop user's named-pipe trust domain.
pub fn is_app_container() -> io::Result<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle(token);
        let mut value = 0u32;
        let mut used = 0;
        GetTokenInformation(
            token.0,
            TokenIsAppContainer,
            Some((&raw mut value).cast()),
            4,
            &mut used,
        )?;
        Ok(value != 0)
    }
}

pub struct Endpoint {
    name: String,
    owner: Identity,
    helper: PathBuf,
}
impl Endpoint {
    /// Includes the verified package directory so parallel portable installs and
    /// in-flight upgrades never attach to a different resource set.
    pub fn new(helper: &Path) -> io::Result<Self> {
        use sha2::{Digest, Sha256};
        let helper = helper.canonicalize()?;
        let owner = identity(unsafe { GetCurrentProcess() })?;
        let hash = Sha256::digest(helper.to_string_lossy().to_lowercase().as_bytes());
        let name = format!(
            r"\\.\pipe\MyWubi-Input-v1-{:x}-{:x}-{}-{:016x}",
            owner.logon,
            owner.integrity,
            owner.session,
            u64::from_le_bytes(hash[..8].try_into().map_err(|_| invalid())?)
        );
        Ok(Self {
            name,
            owner,
            helper,
        })
    }
    fn check_peer(&self, pid: u32, server: bool) -> io::Result<()> {
        unsafe {
            let process = OwnedHandle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
            if identity(process.0)? != self.owner {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            if server {
                let mut buf = vec![0u16; 32768];
                let mut n = buf.len() as u32;
                QueryFullProcessImageNameW(
                    process.0,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut n,
                )?;
                let path = PathBuf::from(OsString::from_wide(&buf[..n as usize])).canonicalize()?;
                if path != self.helper {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
        }
        Ok(())
    }
    pub fn connect(&self) -> io::Result<Channel> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0)
            .open(&self.name)?;
        let handle = HANDLE(file.as_raw_handle());
        let mut pid = 0;
        unsafe {
            GetNamedPipeServerProcessId(handle, &mut pid)?;
            SetNamedPipeHandleState(handle, Some(&PIPE_NOWAIT), None, None)?;
        }
        self.check_peer(pid, true)?;
        Ok(Channel(file))
    }
    pub fn listen(&self, first: bool) -> io::Result<Listener> {
        unsafe {
            let sddl = wide(&format!("D:P(A;;GA;;;{})", user_sid()?));
            let mut sd = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            };
            let mut flags = PIPE_ACCESS_DUPLEX;
            if first {
                flags |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            let name = wide(&self.name);
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                flags,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                Some(&sa),
            );
            let err = io::Error::last_os_error();
            LocalFree(Some(HLOCAL(sd.0)));
            if handle.is_invalid() {
                return Err(err);
            }
            Ok(Listener(File::from_raw_handle(handle.0)))
        }
    }
}
pub struct Listener(File);
impl Listener {
    pub fn ready(&self) -> io::Result<bool> {
        let handle = HANDLE(self.0.as_raw_handle());
        unsafe {
            match ConnectNamedPipe(handle, None) {
                Ok(()) => Ok(true),
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(true),
                Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => Ok(false),
                Err(e) => Err(e.into()),
            }
        }
    }
    pub fn accept(self, endpoint: &Endpoint) -> io::Result<Channel> {
        let handle = HANDLE(self.0.as_raw_handle());
        let mut pid = 0;
        unsafe {
            GetNamedPipeClientProcessId(handle, &mut pid)?;
        }
        endpoint.check_peer(pid, false)?;
        Ok(Channel(self.0))
    }
}
pub struct Channel(File);
impl Channel {
    fn transfer(&self, data: &mut [u8], write: bool, deadline: Instant) -> io::Result<()> {
        let mut offset = 0;
        let mut spins = 0;
        while offset < data.len() {
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // Nonblocking byte-pipe writes larger than the available kernel
            // buffer can make no progress. Bound each transfer independently.
            let end = data.len().min(offset + 16384);
            let part = &mut data[offset..end];
            let result = if write {
                (&self.0).write(part)
            } else {
                (&self.0).read(part)
            };
            match result {
                Ok(0) => (),
                Ok(n) => {
                    offset += n;
                    spins = 0;
                    continue;
                }
                Err(e)
                    if e.raw_os_error() == Some(ERROR_NO_DATA.0 as i32)
                        || e.kind() == io::ErrorKind::WouldBlock =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
            if spins < 64 {
                std::thread::yield_now();
                spins += 1;
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        Ok(())
    }
    pub fn send(&self, bytes: &[u8], deadline: Instant) -> io::Result<()> {
        if bytes.is_empty() || bytes.len() > FRAME_LIMIT {
            return Err(invalid());
        }
        let mut data = Vec::with_capacity(bytes.len() + 4);
        data.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        data.extend_from_slice(bytes);
        self.transfer(&mut data, true, deadline)
    }
    pub fn receive(&self, deadline: Instant) -> io::Result<Vec<u8>> {
        let mut len = [0; 4];
        self.transfer(&mut len, false, deadline)?;
        let len = u32::from_le_bytes(len) as usize;
        if len == 0 || len > FRAME_LIMIT {
            return Err(invalid());
        }
        let mut data = vec![0; len];
        self.transfer(&mut data, false, deadline)?;
        Ok(data)
    }
    /// Between requests a worker sleeps in the kernel, waking on input or peer exit.
    pub fn wait_for_request(&self) -> io::Result<Vec<u8>> {
        let handle = HANDLE(self.0.as_raw_handle());
        unsafe {
            SetNamedPipeHandleState(handle, Some(&PIPE_WAIT), None, None)?;
        }
        let mut len = [0; 4];
        let header = (&self.0).read_exact(&mut len);
        unsafe {
            SetNamedPipeHandleState(handle, Some(&PIPE_NOWAIT), None, None)?;
        }
        header?;
        let len = u32::from_le_bytes(len) as usize;
        if len == 0 || len > FRAME_LIMIT {
            return Err(invalid());
        }
        let mut data = vec![0; len];
        self.transfer(&mut data, false, Instant::now() + Duration::from_secs(2))?;
        Ok(data)
    }
}
