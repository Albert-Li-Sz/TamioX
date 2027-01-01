// A deferred install must stay closed. Keep the old bundle on the same
// volume until the user starts the new one and its webview is ready.
use super::*;
use std::{
    process::{Child, ChildStdin},
    sync::{mpsc, OnceLock},
    thread,
};

const WATCH: &str = "--watch-first-launch";
const RECORD: &str = "pending.json";
static WATCHER: OnceLock<Mutex<Option<ChildStdin>>> = OnceLock::new();

#[derive(Serialize, Deserialize)]
struct Pending {
    previous: String,
    target: String,
    old_id: u64,
    new_id: u64,
}

fn folder(bundle: &Path) -> Result<PathBuf> {
    let id = fs::symlink_metadata(bundle)?.ino();
    Ok(bundle.with_file_name(format!("TamioX Recovery-{id}")))
}

pub(super) fn retain(staged: &Staged) -> Result<()> {
    let pending = Pending {
        previous: staged.previous.clone(),
        target: staged.version.clone(),
        old_id: staged.original,
        new_id: fs::symlink_metadata(&staged.bundle)?.ino(),
    };
    let dir = folder(&staged.bundle)?;
    // Never merge into an existing directory. The helper still owns the
    // old bundle if writing the receipt fails, so it can reverse the swap.
    let record = staged.scratch.path().join(RECORD);
    let mut file = File::create_new(record)?;
    serde_json::to_writer(&mut file, &pending)?;
    file.sync_all()?;
    renameat_with(
        CWD,
        staged.scratch.path(),
        CWD,
        &dir,
        RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

impl Pending {
    fn check(&self, bundle: &Path, dir: &Path, version: &str) -> Result<()> {
        ensure!(private_cache(dir) && folder(bundle)? == dir, STALE);
        ensure!(
            self.target == version
                && Version::parse(&self.previous)?
                    .cmp_precedence(&Version::parse(version)?)
                    .is_lt(),
            STALE
        );
        for (path, inode) in [
            (bundle.to_owned(), self.new_id),
            (dir.join(APP), self.old_id),
        ] {
            let meta = fs::symlink_metadata(path)?;
            ensure!(meta.is_dir() && meta.ino() == inode, STALE);
        }
        Ok(())
    }

    fn finish(
        &self,
        bundle: &Path,
        dir: &Path,
        version: &str,
        ready: bool,
    ) -> Result<InstallState> {
        self.check(bundle, dir, version)?;
        let previous = dir.join(APP);
        // The directory has been on disk across a possible reboot. Recheck
        // code identity before restoring or deleting either application.
        verify_bundle(&previous, &self.previous)?;
        self.check(bundle, dir, version)?;
        if !ready {
            exchange(&previous, bundle)?;
        }
        // Disarm recovery before cleanup. A locked file must never make a
        // later launch reverse an already confirmed installation.
        let _ = fs::remove_file(dir.join(RECORD));
        let discarded = if ready { self.old_id } else { self.new_id };
        // Preserve a failed installation that has been modified in place.
        if fs::symlink_metadata(&previous).is_ok_and(|m| m.is_dir() && m.ino() == discarded)
            && (ready || verify_bundle(&previous, version).is_ok())
        {
            let _ = fs::remove_dir_all(previous);
            let _ = fs::remove_dir(dir);
        }
        Ok(if ready {
            InstallState::Installed
        } else {
            InstallState::RolledBack
        })
    }
}

fn wait_for_ui(input: impl Read + Send + 'static, timeout: Duration) -> Result<bool> {
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let mut byte = [0];
        let mut stream = input;
        let _ = tx.send(stream.read_exact(&mut byte).is_ok() && byte == *b"!");
    })?;
    Ok(rx.recv_timeout(timeout).unwrap_or(false))
}

fn watch() -> Result<()> {
    let bundle = current_bundle()?;
    // SAFETY: getppid has no arguments.
    verify_parent(unsafe { libc::getppid() } as u32, &bundle.join(BINARY))?;
    let dir = folder(&bundle)?;
    ensure!(private_cache(&dir), STORAGE);
    let file = Package::open_file(&dir.join(RECORD))?;
    ensure!(file.metadata()?.len() <= 1024, STALE);
    file.try_lock()?;
    let info: Pending = serde_json::from_reader(&file)?;
    let version = env!("CARGO_PKG_VERSION");
    info.check(&bundle, &dir, version)?;
    let mut output = io::stdout().lock();
    output.write_all(b"ready\n")?;
    output.flush()?;
    drop(output);
    let ready = wait_for_ui(io::stdin(), Duration::from_secs(60))?;
    let result = info.finish(&bundle, &dir, version, ready);
    if !ready {
        handoff::save_result(version, result.unwrap_or(InstallState::Unknown))?;
    }
    Ok(())
}

fn start() -> Result<()> {
    let bundle = current_bundle()?;
    let dir = folder(&bundle)?;
    if !private_cache(&dir) || !dir.join(RECORD).is_file() {
        return Ok(());
    }
    let mut child = Command::new(bundle.join(BINARY))
        .arg(WATCH)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let input = child.stdin.take().ok_or_else(|| anyhow!(PREPARE))?;
    let mut output = child.stdout.take().ok_or_else(|| anyhow!(PREPARE))?;
    // Wait until the observer has checked its parent and locked the record.
    // Another launch cannot arm a second rollback for the same transaction.
    let (tx, rx) = mpsc::sync_channel(1);
    thread::Builder::new().spawn(move || {
        let mut ack = [0; 6];
        let _ = tx.send(output.read_exact(&mut ack).is_ok() && &ack == b"ready\n");
    })?;
    if rx.recv_timeout(Duration::from_secs(5)) == Ok(true) {
        let _ = WATCHER.set(Mutex::new(Some(input)));
    } else {
        // Only the newly spawned observer can be terminated. Preserve the
        // backup for manual recovery if the observer itself could not start.
        let _ = child.kill();
    }
    reap(child);
    Ok(())
}

fn reap(mut child: Child) {
    let _ = thread::Builder::new().spawn(move || {
        let _ = child.wait();
    });
}

pub(crate) fn ready() {
    if let Some(handle) = WATCHER.get() {
        if let Ok(mut guard) = handle.lock() {
            if let Some(mut input) = guard.take() {
                let _ = input.write_all(b"!");
            }
        }
    }
}

pub(crate) fn bootstrap() -> bool {
    let mode = std::env::args_os().nth(1);
    let mode = mode.as_deref().and_then(|arg| arg.to_str());
    if mode == Some(WATCH) {
        let _ = watch();
        return true;
    }
    if matches!(mode, None | Some("--mcp-host")) {
        let _ = start();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_success_requires_an_explicit_confirmation() {
        for (bytes, expected) in [(b"!".as_slice(), true), (b"", false), (b"x", false)] {
            assert_eq!(
                wait_for_ui(bytes, Duration::from_secs(1)).unwrap(),
                expected
            );
        }
    }

    #[test]
    #[ignore = "requires two signed releases, only modifies disposable copies"]
    fn check_deferred_upgrade() -> Result<()> {
        let old = PathBuf::from(std::env::var_os("TAMIOX_TEST_OLD_BUNDLE").unwrap());
        let previous = std::env::var("TAMIOX_TEST_PREVIOUS")?;
        let archive = PathBuf::from(std::env::var_os("TAMIOX_TEST_ARCHIVE").unwrap());
        let version = env!("CARGO_PKG_VERSION");
        let item = Package {
            format: Format::MacArchive,
            name: "candidate.tar.gz".into(),
            ready: true,
            can_install: true,
            size: fs::metadata(&archive)?.len(),
            sha256: hex(&Sha256::digest(fs::read(&archive)?)),
        };
        for ready in [true, false] {
            let root = tempfile::tempdir()?;
            let app = root.path().join(APP);
            ensure!(Command::new("/usr/bin/ditto")
                .arg(&old)
                .arg(&app)
                .status()?
                .success());
            let staged = stage_at(&item, &archive, version, app.clone(), &previous)?;
            assert_eq!(staged.install(false)?, InstallState::Installed);
            let recovery = folder(&app)?;
            let record: Pending = serde_json::from_reader(File::open(recovery.join(RECORD))?)?;
            verify_bundle(&app, version)?;
            verify_bundle(&recovery.join(APP), &previous)?;
            let result = record.finish(&app, &recovery, version, ready)?;
            assert_eq!(
                result,
                if ready {
                    InstallState::Installed
                } else {
                    InstallState::RolledBack
                }
            );
            verify_bundle(&app, if ready { version } else { &previous })?;
            assert!(!recovery.exists());
        }
        Ok(())
    }

    #[test]
    fn recovery_is_bound_to_both_bundles_and_the_target_version() -> Result<()> {
        let root = tempfile::tempdir()?;
        let bundle = root.path().join(APP);
        fs::create_dir(&bundle)?;
        let scratch = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root.path())?;
        fs::create_dir(scratch.path().join(APP))?;
        let original = fs::metadata(&bundle)?.ino();
        let staged = Staged {
            scratch,
            bundle: bundle.clone(),
            original,
            previous: "1.1.0".into(),
            version: "1.2.0".into(),
        };
        staged.replace(retain)?;
        let dir = folder(&bundle)?;
        let info: Pending = serde_json::from_reader(File::open(dir.join(RECORD))?)?;
        info.check(&bundle, &dir, "1.2.0")?;
        assert!(info.check(&bundle, &dir, "1.2.1").is_err());
        fs::rename(&bundle, root.path().join("moved"))?;
        fs::create_dir(&bundle)?;
        assert!(info.check(&bundle, &dir, "1.2.0").is_err());
        fs::remove_dir(&bundle)?;
        fs::rename(root.path().join("moved"), &bundle)?;
        fs::rename(dir.join(APP), dir.join("moved"))?;
        fs::create_dir(dir.join(APP))?;
        assert!(info.check(&bundle, &dir, "1.2.0").is_err());
        Ok(())
    }
}
