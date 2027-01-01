use super::*;
use rustix::fs::{renameat_with, RenameFlags, CWD};
use std::{
    io::{BufReader, Seek},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::Component,
    process::{Command, Stdio},
};

#[path = "updates_recovery.rs"]
pub(crate) mod recovery;

const APP: &str = "TamioX.app";
const BINARY: &str = "Contents/MacOS/tamiox";
const UNPACK_LIMIT: u64 = 1024 * 1024 * 1024;

fn destination(executable: &Path, home: Option<&Path>) -> Option<PathBuf> {
    if !executable.ends_with("TamioX.app/Contents/MacOS/tamiox") {
        return None;
    }
    let bundle = executable.ancestors().nth(3)?;
    let parent = bundle.parent()?;
    (parent == Path::new("/Applications")
        || home.is_some_and(|dir| parent == dir.join("Applications")))
    .then(|| bundle.to_owned())
}

fn current_bundle() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    ensure!(exe.canonicalize()? == exe, MANUAL);
    let bundle = destination(&exe, dirs::home_dir().as_deref()).ok_or_else(|| anyhow!(MANUAL))?;
    let parent = bundle.parent().ok_or_else(|| anyhow!(MANUAL))?;
    let owner = fs::symlink_metadata(&bundle)?.uid();
    // A system-managed installation stays manual. Never elevate an archive
    // extractor or an installation supplied by a different user.
    // SAFETY: geteuid has no arguments.
    ensure!(
        owner == unsafe { libc::geteuid() }
            && rustix::fs::access(parent, rustix::fs::Access::WRITE_OK).is_ok(),
        MANUAL
    );
    Ok(bundle)
}

pub(super) fn supported(format: Format) -> bool {
    format == Format::MacArchive && current_bundle().is_ok()
}

pub(super) fn helper_command(_: &Path) -> Result<Command> {
    Ok(Command::new(current_bundle()?.join(BINARY)))
}

fn process_path(pid: u32) -> Result<PathBuf> {
    let mut buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the kernel receives the size of the writable buffer.
    let n = unsafe { libc::proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    ensure!(n > 0, MANUAL);
    let path = std::ffi::CStr::from_bytes_until_nul(&buf)?;
    Ok(std::ffi::OsStr::from_bytes(path.to_bytes()).into())
}

pub(super) fn verify_parent(pid: u32, exe: &Path) -> Result<()> {
    ensure!(
        process_path(pid)? == exe && current_bundle()?.join(BINARY) == exe,
        MANUAL
    );
    Ok(())
}

fn mac_version(value: &str) -> Result<[u32; 3]> {
    let mut parts = [0; 3];
    for (i, s) in value.trim().split('.').enumerate() {
        ensure!(i < parts.len(), maintenance::SYSTEM);
        parts[i] = s.parse().map_err(|_| anyhow!(maintenance::SYSTEM))?;
    }
    Ok(parts)
}

fn verify_bundle(bundle: &Path, version: &str) -> Result<()> {
    ensure!(
        fs::symlink_metadata(bundle)?.is_dir()
            && fs::symlink_metadata(bundle.join(BINARY))?.is_file(),
        INSTALL
    );
    let plist = plist::Value::from_file(bundle.join("Contents/Info.plist"))?;
    let info = plist.as_dictionary().ok_or_else(|| anyhow!(INSTALL))?;
    let field = |key: &str| info.get(key).and_then(plist::Value::as_string);
    ensure!(
        field("CFBundleIdentifier") == Some(IDENTIFIER)
            && field("CFBundleShortVersionString") == Some(version)
            && field("CFBundleExecutable") == Some("tamiox"),
        INSTALL
    );
    if let Some(minimum) = field("LSMinimumSystemVersion") {
        let os = Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()?;
        ensure!(
            os.status.success()
                && mac_version(std::str::from_utf8(&os.stdout)?)? >= mac_version(minimum)?,
            maintenance::SYSTEM
        );
    }
    let mut verify = Command::new("/usr/bin/codesign");
    verify.args(["--verify", "--deep", "--strict"]);
    // Once a distribution pins an Apple team it must never accept an ad hoc
    // replacement, even with a valid project signature.
    if let Some(team) = option_env!("TAMIOX_APPLE_TEAM_ID") {
        ensure!(
            team.len() == 10
                && team
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
            INSTALL
        );
        verify.arg("-R").arg(format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"));
    }
    ensure!(verify.arg(bundle).status()?.success(), INSTALL);
    if option_env!("TAMIOX_APPLE_TEAM_ID").is_some() {
        ensure!(
            Command::new("/usr/sbin/spctl")
                .args(["--assess", "--type", "execute"])
                .arg(bundle)
                .status()?
                .success(),
            INSTALL
        );
    }
    Ok(())
}

// The distribution contains one self-contained application. Never let an
// archive supply link targets, device nodes, ACLs or arbitrary permissions.
fn unpack(reader: impl Read, dir: &Path) -> Result<PathBuf> {
    let gzip = flate2::read::MultiGzDecoder::new(reader);
    let mut archive = tar::Archive::new(gzip.take(UNPACK_LIMIT + 1));
    let mut total = 0u64;
    let mut seen = std::collections::HashSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        ensure!(
            path.starts_with(APP)
                && path.components().all(|c| matches!(c, Component::Normal(_)))
                && path.as_os_str().len() <= 1024
                && seen.len() < 8192
                && seen.insert(path.clone()),
            CORRUPT
        );
        let dest = dir.join(&path);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            ensure!(entry.size() == 0, CORRUPT);
            fs::create_dir_all(dest)?;
            continue;
        }
        ensure!(
            kind.is_file() && path.starts_with("TamioX.app/Contents"),
            CORRUPT
        );
        let size = entry.size();
        total = total.checked_add(size).ok_or_else(|| anyhow!(CORRUPT))?;
        ensure!(total <= UNPACK_LIMIT, CORRUPT);
        fs::create_dir_all(dest.parent().ok_or_else(|| anyhow!(CORRUPT))?)?;
        let mode = if path == Path::new(APP).join(BINARY) {
            0o755
        } else {
            0o644
        };
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(dest)?;
        ensure!(io::copy(&mut entry, &mut output)? == size, CORRUPT);
    }
    // Force gzip trailer verification and allow only zero tar padding.
    let mut tail = archive.into_inner();
    let mut padding = [0u8; 8192];
    loop {
        let n = tail.read(&mut padding)?;
        if n == 0 {
            break;
        }
        ensure!(padding[..n].iter().all(|b| *b == 0), CORRUPT);
    }
    let bundle = dir.join(APP);
    ensure!(tail.limit() > 0 && bundle.join(BINARY).is_file(), CORRUPT);
    Ok(bundle)
}

pub(super) struct Staged {
    scratch: tempfile::TempDir,
    bundle: PathBuf,
    original: u64,
    previous: String,
    version: String,
}

pub(super) fn preflight(item: &Package, path: &Path, version: &str) -> Result<()> {
    // Validate the actual signed bundle before the user stops any tasks.
    // The helper will repeat this from verified bytes at the point of use.
    stage(item, path, version).map(drop)
}

pub(super) fn stage(item: &Package, path: &Path, version: &str) -> Result<Staged> {
    stage_at(
        item,
        path,
        version,
        current_bundle()?,
        env!("CARGO_PKG_VERSION"),
    )
}

fn stage_at(
    item: &Package,
    path: &Path,
    version: &str,
    bundle: PathBuf,
    previous: &str,
) -> Result<Staged> {
    ensure!(item.format == Format::MacArchive, MANUAL);
    verify_bundle(&bundle, previous)?;
    let original = fs::metadata(&bundle)?.ino();
    // CI writes a single gzip member below 1 GiB. ISIZE is a space estimate
    // only. Independent limits still bound extraction of the verified file.
    let mut input = item.verified(path)?;
    input
        .seek(io::SeekFrom::End(-4))
        .map_err(|_| anyhow!(CORRUPT))?;
    let mut size = [0u8; 4];
    input.read_exact(&mut size)?;
    let expanded = u32::from_le_bytes(size) as u64;
    ensure!(expanded > 0 && expanded <= UNPACK_LIMIT, CORRUPT);
    maintenance::writable(
        bundle.parent().ok_or_else(|| anyhow!(INSTALL))?,
        item.size.saturating_add(expanded),
    )?;
    let scratch = tempfile::Builder::new()
        .prefix(".tamiox-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(bundle.parent().ok_or_else(|| anyhow!(INSTALL))?)?;
    // A private verified copy prevents cache replacement during extraction.
    input.rewind()?;
    let mut copy = tempfile::tempfile_in(scratch.path())?;
    item.copy_verified(input, &mut copy, |_| Ok(()))?;
    copy.rewind()?;
    let candidate = unpack(BufReader::new(copy), scratch.path())?;
    verify_bundle(&candidate, version)?;
    // Keep the same Internet origin policy as downloads opened in Finder.
    mark_download(&File::open(&candidate)?, &candidate)?;
    Ok(Staged {
        scratch,
        bundle,
        original,
        previous: previous.into(),
        version: version.into(),
    })
}

fn exchange(candidate: &Path, bundle: &Path) -> Result<()> {
    renameat_with(CWD, candidate, CWD, bundle, RenameFlags::EXCHANGE)?;
    Ok(())
}

impl Staged {
    pub(super) fn install(self, restart: bool) -> Result<InstallState> {
        let candidate = self.scratch.path().join(APP);
        ensure!(
            fs::symlink_metadata(&self.bundle)?.ino() == self.original,
            STALE
        );
        verify_bundle(&candidate, &self.version)?;
        self.replace(|staged| {
            verify_bundle(&staged.bundle, &staged.version)?;
            if restart {
                handoff::save_result(&staged.version, InstallState::Installed)?;
                relaunch(
                    &staged.bundle,
                    &staged.version,
                    &handoff::helper_cache()?,
                    Duration::from_secs(60),
                )?;
            } else {
                recovery::retain(staged)?;
            }
            Ok(())
        })
    }

    fn replace(self, after: impl FnOnce(&Self) -> Result<()>) -> Result<InstallState> {
        let candidate = self.scratch.path().join(APP);
        let new_id = fs::symlink_metadata(&candidate)?.ino();
        exchange(&candidate, &self.bundle)?;
        if !fs::symlink_metadata(&candidate).is_ok_and(|m| m.ino() == self.original)
            || after(&self).is_err()
        {
            // Don't overwrite a different installation if the user moved it
            // while Launch Services was opening the new version.
            if fs::symlink_metadata(&self.bundle).is_ok_and(|m| m.ino() == new_id)
                && exchange(&candidate, &self.bundle).is_ok()
            {
                return Ok(InstallState::RolledBack);
            }
            // Keep the previous bundle intact for recovery if a different
            // installation now occupies the destination.
            let _ = self.scratch.keep();
            return Ok(InstallState::Unknown);
        }
        Ok(InstallState::Installed)
    }
}

const START_ARG: &str = "--tamiox-update-start=";

fn ready_file(cache: &Path, token: &str, version: &str) -> Result<PathBuf> {
    ensure!(
        token.len() == 24 && token.bytes().all(|b| b.is_ascii_alphanumeric()),
        INVALID
    );
    let dir = cache.join(format!("launch-{token}"));
    ensure!(private_cache(&dir), STORAGE);
    Ok(dir.join(format!("ready-{version}")))
}

// A successful open command only confirms that Launch Services accepted the
// request. Wait for the new webview to mount, even on a slow first launch.
pub(crate) fn confirm_launch(app: &AppHandle) {
    recovery::ready();
    if !automatic_updates(app) {
        return;
    }
    let Some(token) = std::env::args_os()
        .find_map(|arg| arg.to_str()?.strip_prefix(START_ARG).map(str::to_owned))
    else {
        return;
    };
    if let Ok(path) =
        cache_dir(app).and_then(|dir| ready_file(&dir, &token, env!("CARGO_PKG_VERSION")))
    {
        let _ = File::create_new(path);
    }
}

fn relaunch(bundle: &Path, version: &str, cache: &Path, timeout: Duration) -> Result<()> {
    let launch = tempfile::Builder::new()
        .prefix("launch-")
        .rand_bytes(24)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(cache)?;
    let token = launch
        .path()
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("launch-"))
        .ok_or_else(|| anyhow!(INSTALL))?;
    let ready = ready_file(cache, token, version)?;
    let status = Command::new("/usr/bin/open")
        .arg("-n")
        .arg(bundle)
        .arg("--args")
        .arg(format!("{START_ARG}{token}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    ensure!(status.success(), INSTALL);
    let start = Instant::now();
    while !ready.is_file() {
        ensure!(start.elapsed() < timeout, INSTALL);
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_confirmation_is_bound_to_the_attempt_and_version() {
        assert_eq!(
            process_path(std::process::id()).unwrap(),
            std::env::current_exe().unwrap()
        );
        let dir = tempfile::tempdir().unwrap();
        let attempt = tempfile::Builder::new()
            .prefix("launch-")
            .rand_bytes(24)
            .tempdir_in(dir.path())
            .unwrap();
        let token = attempt
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_prefix("launch-")
            .unwrap()
            .to_owned();
        let path = ready_file(dir.path(), &token, "1.2.3").unwrap();
        File::create_new(path).unwrap();
        assert!(!ready_file(dir.path(), &token, "1.2.4").unwrap().exists());
        assert!(ready_file(dir.path(), "../../bad", "1.2.3").is_err());
        drop(attempt);
        assert!(ready_file(dir.path(), &token, "1.2.3").is_err());
    }

    #[test]
    #[ignore = "requires macOS Launch Services and opens only a disposable background probe"]
    fn launch_services_passes_the_start_token_to_the_new_bundle() {
        let cache = tempfile::tempdir().unwrap();
        let app = cache.path().join("UpdateProbe.app");
        let exe = app.join("Contents/MacOS/probe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let mut info = plist::Dictionary::new();
        info.insert(
            "CFBundleIdentifier".into(),
            format!("test.tamiox.probe.{}", uuid::Uuid::new_v4()).into(),
        );
        info.insert("CFBundlePackageType".into(), "APPL".into());
        info.insert("CFBundleExecutable".into(), "probe".into());
        info.insert("LSBackgroundOnly".into(), true.into());
        plist::Value::Dictionary(info)
            .to_file_xml(app.join("Contents/Info.plist"))
            .unwrap();
        fs::write(
            &exe,
            r#"#!/bin/sh
set -eu
cd "$(dirname "$0")/../../.."
token=${1#--tamiox-update-start=}
: > "launch-$token/ready-1.2.3"
"#,
        )
        .unwrap();
        fs::set_permissions(exe, fs::Permissions::from_mode(0o700)).unwrap();
        relaunch(&app, "1.2.3", cache.path(), Duration::from_secs(10)).unwrap();
        assert!(relaunch(&app, "1.2.4", cache.path(), Duration::from_secs(1)).is_err());
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 1);
    }

    #[test]
    fn limits_installation_to_the_running_tamiox_in_applications() {
        let home = Path::new("/Users/synthetic");
        for folder in ["/Applications", "/Users/synthetic/Applications"] {
            let app = Path::new(folder).join("TamioX.app");
            assert_eq!(
                destination(&app.join("Contents/MacOS/tamiox"), Some(home)),
                Some(app)
            );
        }
        for path in [
            "/Volumes/TamioX/TamioX.app/Contents/MacOS/tamiox",
            "/Applications/Tamio.app/Contents/MacOS/tamiox",
            "/Applications/TamioX.app/Contents/MacOS/test",
            "/Users/another/Applications/TamioX.app/Contents/MacOS/tamiox",
            "/tmp/target/release/tamiox",
        ] {
            assert_eq!(destination(Path::new(path), Some(home)), None);
        }
    }

    #[test]
    #[ignore = "requires a packaged CI archive, never launches TamioX"]
    fn check_ci_update_archive() {
        let path = std::env::var_os("TAMIOX_TEST_ARCHIVE").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = unpack(BufReader::new(File::open(path).unwrap()), dir.path()).unwrap();
        mark_download(&File::open(&app).unwrap(), &app).unwrap();
        verify_bundle(&app, env!("CARGO_PKG_VERSION")).unwrap();
        assert!(verify_bundle(&app, "99.99.99").is_err());
        fs::write(app.join("Contents/Resources/LICENSE"), "changed").unwrap();
        assert!(verify_bundle(&app, env!("CARGO_PKG_VERSION")).is_err());
    }

    #[test]
    fn archive_is_confined_to_a_single_bundle_and_regular_files() {
        use flate2::{write::GzEncoder, Compression};
        let archive = |path: &str, kind: tar::EntryType| {
            let mut writer = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
            for (name, ty) in [
                ("TamioX.app/Contents/MacOS/tamiox", tar::EntryType::Regular),
                (path, kind),
            ] {
                let mut h = tar::Header::new_ustar();
                h.set_entry_type(ty);
                h.set_size(1);
                h.set_mode(0o6777);
                h.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
                h.set_cksum();
                writer.append(&h, &b"x"[..]).unwrap();
            }
            writer.into_inner().unwrap().finish().unwrap()
        };
        for (name, ty) in [
            ("TamioX.app/Contents/link", tar::EntryType::Symlink),
            ("TamioX.app/Contents/hard", tar::EntryType::Link),
            ("TamioX.app/Contents/MacOS/tamiox", tar::EntryType::Regular),
            ("TamioX.app/../other", tar::EntryType::Regular),
            ("/TamioX.app/Contents/test", tar::EntryType::Regular),
            ("Other.app/Contents/test", tar::EntryType::Regular),
        ] {
            let dir = tempfile::tempdir().unwrap();
            assert!(
                unpack(archive(name, ty).as_slice(), dir.path()).is_err(),
                "{name}"
            );
        }
        let mut bytes = archive("TamioX.app/Contents/file", tar::EntryType::Regular);
        let dir = tempfile::tempdir().unwrap();
        let app = unpack(bytes.as_slice(), dir.path()).unwrap();
        assert_eq!(
            fs::metadata(app.join(BINARY)).unwrap().mode() & 0o7777,
            0o755
        );
        assert_eq!(
            fs::metadata(app.join("Contents/file")).unwrap().mode() & 0o7111,
            0
        );
        bytes.pop();
        let dir = tempfile::tempdir().unwrap();
        assert!(unpack(bytes.as_slice(), dir.path()).is_err());
    }

    #[test]
    fn bundle_exchange_rolls_back_if_launch_fails() {
        for fail in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let bundle = dir.path().join(APP);
            let scratch = tempfile::tempdir_in(dir.path()).unwrap();
            let candidate = scratch.path().join(APP);
            for (app, contents) in [(&bundle, "old"), (&candidate, "new")] {
                fs::create_dir(app).unwrap();
                fs::write(app.join("version"), contents).unwrap();
            }
            let staged = Staged {
                scratch,
                bundle: bundle.clone(),
                original: fs::metadata(&bundle).unwrap().ino(),
                previous: "0.9.0".into(),
                version: "1.0.0".into(),
            };
            let state = staged
                .replace(|_| {
                    assert_eq!(fs::read_to_string(bundle.join("version"))?, "new");
                    ensure!(!fail, INSTALL);
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                state,
                if fail {
                    InstallState::RolledBack
                } else {
                    InstallState::Installed
                }
            );
            assert_eq!(
                fs::read_to_string(bundle.join("version")).unwrap(),
                if fail { "old" } else { "new" }
            );
        }
    }
}
