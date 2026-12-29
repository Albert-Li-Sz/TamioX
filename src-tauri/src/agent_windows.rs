//! Each pipe instance has a protected ACL for the current account. Verify
//! both process tokens before using the OS-reported peer PID.
use super::{digest, verify_helper};
use anyhow::{ensure, Context, Result};
use std::{
    ffi::OsString,
    fs,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::{LocalFree, HANDLE, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        },
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        SystemInformation::{ComputerNameDnsHostname, GetComputerNameExW},
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

pub(super) fn directory(path: PathBuf) -> Result<PathBuf> {
    fs::create_dir_all(&path)?;
    ensure!(fs::symlink_metadata(&path)?.is_dir());
    Ok(path)
}

fn sid(process: HANDLE) -> Result<String> {
    let mut token = null_mut();
    // SAFETY: the handle is borrowed from the calling process or OwnedHandle.
    // The token and SID are released using their respective Windows allocators.
    unsafe {
        ensure!(OpenProcessToken(process, TOKEN_QUERY, &mut token) != 0);
        let token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size);
        ensure!(size as usize >= size_of::<TOKEN_USER>());
        let mut bytes = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        ensure!(
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                bytes.as_mut_ptr().cast(),
                size,
                &mut size
            ) != 0
        );
        let user = &*bytes.as_ptr().cast::<TOKEN_USER>();
        let mut text = null_mut();
        ensure!(ConvertSidToStringSidW(user.User.Sid, &mut text) != 0);
        let mut count = 0;
        while *text.add(count) != 0 {
            count += 1;
        }
        let result = String::from_utf16(std::slice::from_raw_parts(text, count));
        LocalFree(text.cast());
        Ok(result?)
    }
}

fn own_sid() -> Result<String> {
    // SAFETY: GetCurrentProcess returns a borrowed pseudo-handle.
    sid(unsafe { GetCurrentProcess() })
}

fn name(dir: &Path) -> Result<String> {
    let app = digest(dir.as_os_str().as_encoded_bytes());
    Ok(format!(r"\\.\pipe\TamioX-{}-{app}", own_sid()?))
}

fn create(name: &str, first: bool) -> Result<NamedPipeServer> {
    let acl: Vec<u16> = format!("D:P(A;;GA;;;{})\0", own_sid()?)
        .encode_utf16()
        .collect();
    // SAFETY: the ACL is NUL-terminated. The returned descriptor only needs
    // to live until CreateNamedPipeW copies it and is freed on both paths.
    unsafe {
        let mut descriptor = null_mut();
        ensure!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut()
            ) != 0
        );
        let mut security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let pipe = ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, (&raw mut security).cast());
        LocalFree(descriptor);
        Ok(pipe?)
    }
}

pub(super) struct Listener(NamedPipeServer, String);
impl Listener {
    pub(super) fn bind(dir: &Path) -> Result<Self> {
        let name = name(dir)?;
        Ok(Self(create(&name, true)?, name))
    }
    pub(super) async fn accept(&mut self) -> Result<Option<(NamedPipeServer, u32)>> {
        let connected = self.0.connect().await;
        let stream = std::mem::replace(&mut self.0, create(&self.1, false)?);
        if let Err(err) = connected {
            if matches!(
                err.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ) {
                return Ok(None);
            }
            return Err(err.into());
        }
        let mut pid = 0;
        // SAFETY: the pipe is connected and pid points to a writable u32.
        if unsafe { GetNamedPipeClientProcessId(stream.as_raw_handle(), &mut pid) } == 0 {
            return Ok(None);
        }
        Ok(Some((stream, pid)))
    }
}

pub(super) async fn connect(dir: &Path) -> Result<NamedPipeClient> {
    let stream = ClientOptions::new().open(name(dir)?)?;
    let mut pid = 0;
    // SAFETY: the pipe is connected and pid points to a writable u32.
    ensure!(unsafe { GetNamedPipeServerProcessId(stream.as_raw_handle(), &mut pid) } != 0);
    verify_helper(pid)?;
    Ok(stream)
}

pub(super) fn image(pid: u32) -> Result<PathBuf> {
    // SAFETY: the successful handle is owned; the UTF-16 output has room
    // for at most the number of code units supplied to Windows.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        ensure!(!handle.is_null());
        let process = OwnedHandle::from_raw_handle(handle);
        ensure!(sid(process.as_raw_handle())? == own_sid()?);
        let mut buf = vec![0u16; 32768];
        let mut count = buf.len() as u32;
        ensure!(
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, buf.as_mut_ptr(), &mut count)
                != 0
        );
        Ok(OsString::from_wide(&buf[..count as usize]).into())
    }
}

pub(super) fn parent(pid: u32) -> Result<u32> {
    // SAFETY: the snapshot is owned and Windows receives an initialized
    // PROCESSENTRY32W with the correct structure size on each iteration.
    unsafe {
        let handle = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        ensure!(handle != INVALID_HANDLE_VALUE);
        let snapshot = OwnedHandle::from_raw_handle(handle);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while more != 0 {
            if entry.th32ProcessID == pid {
                return Ok(entry.th32ParentProcessID);
            }
            more = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
        None.context("Missing parent")
    }
}

pub(super) fn hostname() -> Option<String> {
    let mut buf = [0u16; 256];
    let mut count = buf.len() as u32;
    // SAFETY: count bounds the number of UTF-16 code units Windows writes.
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buf.as_mut_ptr(), &mut count) } == 0 {
        return None;
    }
    String::from_utf16(&buf[..count as usize]).ok()
}
