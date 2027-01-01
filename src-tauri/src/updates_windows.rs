// Windows Installer cannot replace the running image reliably. A verified
// copy waits for the desktop to exit and owns the entire MSI transaction.
use super::*;
use std::{
    ffi::OsString,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::{Command, Stdio},
    ptr::null_mut,
};
use windows_sys::{
    w,
    Win32::{
        Foundation::{
            ERROR_CANCELLED, ERROR_INSTALL_USEREXIT, ERROR_INVALID_PARAMETER, ERROR_SUCCESS,
            ERROR_SUCCESS_REBOOT_INITIATED, ERROR_SUCCESS_REBOOT_REQUIRED, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            VS_FFI_SIGNATURE, VS_FIXEDFILEINFO,
        },
        System::{
            Registry::{
                RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY,
                RRF_SUBKEY_WOW6464KEY,
            },
            SystemInformation::GetSystemDirectoryW,
            Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
        },
    },
};

const PREFIX: &str = "tamiox-msi-";
const NONCE_LENGTH: usize = 16;
const HELPER: &str = "update-helper.exe";

fn registered_image(view: u32) -> Option<PathBuf> {
    // The Tauri WiX template stores the actual install directory, including
    // custom locations. Do not infer it from a name or a caller's arguments.
    let mut data = vec![0u16; 32768];
    let mut bytes = size_of_val(&data[..]) as u32;
    // SAFETY: both registry strings are terminated and bytes bounds data.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("Software\\albertli\\TamioX"),
            w!("InstallDir"),
            view | RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != ERROR_SUCCESS || bytes < 4 || !bytes.is_multiple_of(2) {
        return None;
    }
    let units = data.get(..(bytes / 2) as usize)?.strip_suffix(&[0])?;
    if units.contains(&0) {
        return None;
    }
    let dir = PathBuf::from(OsString::from_wide(units));
    dir.is_absolute().then(|| dir.join("tamiox.exe"))
}

fn locked_image(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    Ok(file)
}

fn check_version(path: &Path, expected: &str) -> Result<()> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the absolute path is NUL terminated. The buffer is sized from
    // the file and lives until the fixed version block has been copied.
    let info = unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        ensure!((1..=1024 * 1024).contains(&size));
        let mut bytes = vec![0u8; size as usize];
        ensure!(GetFileVersionInfoW(path.as_ptr(), 0, size, bytes.as_mut_ptr().cast()) != 0);
        let mut block = null_mut();
        let mut len = 0;
        ensure!(VerQueryValueW(bytes.as_ptr().cast(), w!("\\"), &mut block, &mut len) != 0);
        ensure!(!block.is_null() && len as usize >= size_of::<VS_FIXEDFILEINFO>());
        block.cast::<VS_FIXEDFILEINFO>().read_unaligned()
    };
    ensure!(info.dwSignature == VS_FFI_SIGNATURE as u32);
    let actual = Version::new(
        (info.dwFileVersionMS >> 16).into(),
        (info.dwFileVersionMS & 0xffff).into(),
        (info.dwFileVersionLS >> 16).into(),
    );
    ensure!(actual.to_string() == expected && info.dwFileVersionLS & 0xffff == 0);
    Ok(())
}

fn installed_image(exe: &Path, expected: &str) -> Result<File> {
    ensure!(exe.is_absolute());
    let image = locked_image(exe)?;
    let real = exe.canonicalize()?;
    let registered = registered_image(RRF_SUBKEY_WOW6464KEY)
        .or_else(|| registered_image(RRF_SUBKEY_WOW6432KEY))
        .ok_or_else(|| anyhow!(MANUAL))?;
    ensure!(registered.canonicalize()? == real, MANUAL);
    check_version(&real, expected)?;
    Ok(image)
}

pub(super) fn preflight(item: &Package, path: &Path, _: &str) -> Result<()> {
    ensure!(
        item.format == Format::Msi && windows_version::OsVersion::current().major >= 10,
        maintenance::SYSTEM
    );
    let exe = std::env::current_exe()?;
    let bytes = installed_image(&exe, env!("CARGO_PKG_VERSION"))?
        .metadata()?
        .len();
    // Windows Installer may elevate. Test the writable helper location, not
    // the current user's right to replace files in Program Files directly.
    maintenance::writable(path.parent().ok_or_else(|| anyhow!(STORAGE))?, bytes)?;
    maintenance::space(
        exe.parent().ok_or_else(|| anyhow!(MANUAL))?,
        item.size.saturating_add(bytes),
    )
}

pub(super) fn supported(format: Format) -> bool {
    format == Format::Msi
        && std::env::current_exe()
            .is_ok_and(|exe| installed_image(&exe, env!("CARGO_PKG_VERSION")).is_ok())
}

fn cleanup_helpers(cache: &Path) {
    // The running helper itself cannot be deleted. Reclaim only known cache
    // files on the next update, without recursing into user-controlled paths.
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let is_helper = name
            .to_str()
            .and_then(|s| s.strip_prefix(PREFIX))
            .is_some_and(|s| {
                s.len() == NONCE_LENGTH && s.bytes().all(|b| b.is_ascii_alphanumeric())
            });
        if is_helper
            && entry.metadata().is_ok_and(|m| {
                m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            })
        {
            let _ = fs::remove_file(entry.path().join(HELPER));
            let _ = fs::remove_dir(entry.path());
        }
    }
}

fn stage_image(source: &Path, cache: &Path) -> Result<(Command, File)> {
    cleanup_helpers(cache);
    let temp = tempfile::Builder::new()
        .prefix(PREFIX)
        .rand_bytes(NONCE_LENGTH)
        .tempdir_in(cache)?;
    let path = temp.path().join(HELPER);
    let mut source = locked_image(source)?;
    let mut copy = File::create_new(&path)?;
    io::copy(&mut source, &mut copy)?;
    copy.sync_all()?;
    drop(copy);

    // Keep the read-only share lock through launch. Compare the staged file
    // after locking it, since the writer had to close before this open.
    let mut staged = locked_image(&path)?;
    ensure!(source.metadata()?.len() == staged.metadata()?.len());
    io::Seek::rewind(&mut source)?;
    let mut left = [0u8; 32768];
    let mut right = [0u8; 32768];
    loop {
        let count = source.read(&mut left)?;
        if count == 0 {
            break;
        }
        staged.read_exact(&mut right[..count])?;
        ensure!(left[..count] == right[..count]);
    }
    let mut command = Command::new(path);
    command.current_dir(temp.keep());
    Ok((command, staged))
}

pub(super) fn helper_command(cache: &Path) -> Result<(Command, File)> {
    stage_image(&std::env::current_exe()?, cache)
}

pub(super) fn verify_parent(pid: u32, exe: &Path) -> Result<()> {
    ensure!(crate::agent::verified_parent(pid)? == exe.canonicalize()?);
    installed_image(exe, env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

pub(super) fn wait_for_exit(pid: u32) -> Result<()> {
    ensure!(pid > 1 && pid != std::process::id());
    // SAFETY: the returned handle is transferred to OwnedHandle exactly once.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        // The desktop may already have exited between the commit and this call.
        ensure!(io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32));
        return Ok(());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: handle remains open for the entire bounded wait.
    ensure!(unsafe { WaitForSingleObject(handle.as_raw_handle(), 60_000) } == WAIT_OBJECT_0);
    Ok(())
}

fn installer(path: &Path) -> Result<Command> {
    let mut buf = vec![0u16; 32768];
    // SAFETY: GetSystemDirectoryW takes its buffer size in UTF-16 units.
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    ensure!(len > 0 && len < buf.len());
    let system = PathBuf::from(OsString::from_wide(&buf[..len]));
    let mut command = Command::new(system.join("msiexec.exe"));
    // Basic UI retains Cancel and normal Windows authorization. Only this
    // helper may restart the app, and the installer must not reboot the PC.
    command
        .current_dir(system)
        .arg("/i")
        .arg(path)
        .args(["/qb", "/norestart", "MSIRESTARTMANAGERCONTROL=Disable"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn outcome(code: Option<i32>) -> InstallState {
    match code.map(|value| value as u32) {
        Some(ERROR_SUCCESS) => InstallState::Installed,
        Some(ERROR_CANCELLED | ERROR_INSTALL_USEREXIT) => InstallState::Cancelled,
        Some(ERROR_SUCCESS_REBOOT_REQUIRED | ERROR_SUCCESS_REBOOT_INITIATED) => {
            InstallState::RebootRequired
        }
        Some(_) => InstallState::Failed,
        None => InstallState::Unknown,
    }
}

fn complete<T>(
    state: InstallState,
    restart: bool,
    verify: impl FnOnce() -> Result<T>,
    launch: impl FnOnce() -> Result<()>,
) -> InstallState {
    if state != InstallState::Installed {
        return state;
    }
    // Keep the verified executable locked until CreateProcess returns.
    let Ok(_image) = verify() else {
        return InstallState::Unknown;
    };
    if restart && launch().is_err() {
        return InstallState::RestartFailed;
    }
    InstallState::Installed
}

pub(super) fn install(
    item: &Package,
    path: &Path,
    version: &str,
    parent_exe: &Path,
    restart: bool,
) -> Result<InstallState> {
    ensure!(item.format == Format::Msi && path.is_absolute());
    // Prevent replacement while msiexec opens the file by name. Do not hold
    // an image lock on the app itself while Windows Installer replaces it.
    let msi = item.verified(path)?;
    mark_download(&msi, path)?;
    installed_image(parent_exe, env!("CARGO_PKG_VERSION"))?;
    let state = match installer(path)?.spawn() {
        Ok(mut child) => outcome(child.wait().ok().and_then(|status| status.code())),
        Err(e) if e.raw_os_error() == Some(ERROR_CANCELLED as i32) => InstallState::Cancelled,
        Err(_) => InstallState::Failed,
    };
    // Only launch the same registered executable, and only once the target
    // version is actually on disk. The helper keeps the user's original token.
    Ok(complete(
        state,
        restart,
        || installed_image(parent_exe, version),
        || {
            handoff::save_result(version, state)?;
            Command::new(parent_exe)
                .current_dir(parent_exe.parent().ok_or_else(|| anyhow!(PREPARE))?)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(drop)?;
            Ok(())
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msi_outcomes_distinguish_cancellation_reboot_and_failure() {
        assert_eq!(outcome(Some(0)), InstallState::Installed);
        for code in [1602, 1223] {
            assert_eq!(outcome(Some(code)), InstallState::Cancelled);
        }
        for code in [1641, 3010] {
            assert_eq!(outcome(Some(code)), InstallState::RebootRequired);
        }
        for code in [1603, 1618, -1] {
            assert_eq!(outcome(Some(code)), InstallState::Failed);
        }
        assert_eq!(outcome(None), InstallState::Unknown);
    }

    #[test]
    fn restart_requires_both_consent_and_a_verified_new_executable() {
        use InstallState::*;
        let never = || panic!("TamioX should remain closed");
        for state in [Cancelled, RebootRequired, Failed, Unknown] {
            assert_eq!(complete(state, true, || Ok(()), never), state);
        }
        assert_eq!(complete(Installed, false, || Ok(()), never), Installed);
        assert_eq!(
            complete(
                Installed,
                true,
                || Err::<(), _>(anyhow!("old version")),
                never
            ),
            Unknown
        );
        assert_eq!(
            complete(Installed, true, || Ok(()), || Err(anyhow!("no launch"))),
            RestartFailed
        );
        let mut started = false;
        let result = complete(
            Installed,
            true,
            || Ok(()),
            || {
                started = true;
                Ok(())
            },
        );
        assert_eq!(result, Installed);
        assert!(started);
    }

    #[test]
    fn msi_path_is_a_single_argument_and_does_not_auto_launch() -> Result<()> {
        let path = Path::new(r"C:\An & Example (1)\TamioX.msi");
        let cmd = installer(path)?;
        assert!(Path::new(cmd.get_program()).is_absolute());
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "/i",
                path.to_str().unwrap(),
                "/qb",
                "/norestart",
                "MSIRESTARTMANAGERCONTROL=Disable",
            ]
        );
        assert!(!supported(Format::Deb));
        assert!(wait_for_exit(std::process::id()).is_err());
        Ok(())
    }

    #[test]
    fn helper_is_locked_until_started_and_reclaimed_later() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("fixture");
        let unrelated = temp.path().join("tamiox-msi-backup");
        fs::create_dir(&unrelated)?;
        fs::write(unrelated.join(HELPER), b"unrelated")?;
        fs::write(&source, b"test executable")?;
        let (cmd, guard) = stage_image(&source, temp.path())?;
        let copy = Path::new(cmd.get_program());
        assert_eq!(fs::read(copy)?, b"test executable");
        assert!(fs::write(copy, b"different").is_err());
        cleanup_helpers(temp.path());
        assert!(copy.exists());
        drop(guard);
        cleanup_helpers(temp.path());
        assert!(!copy.exists());
        assert!(source.exists());
        assert!(unrelated.join(HELPER).exists());
        assert!(installed_image(&source, "1.2.3").is_err());
        Ok(())
    }
}
