// Installation needs to outlive the SSH client. The helper inherits private
// pipes, not a reusable on-disk command or a path supplied by the webview.
use super::*;
use std::io::BufRead;

#[cfg(target_os = "macos")]
pub(super) use native::helper_cache;
pub(super) use native::{prepare, run, save_result, take_result, Prepared};

const MAX_REQUEST: u64 = 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    pid: u32,
    parent_exe: PathBuf,
    version: String,
    manifest: SignedManifest,
    item: Package,
    restart: bool,
}

impl Request {
    fn read(input: &mut impl BufRead) -> Result<Self> {
        let mut line = Vec::new();
        input.take(MAX_REQUEST).read_until(b'\n', &mut line)?;
        ensure!(line.last() == Some(&b'\n'), INVALID);
        serde_json::from_slice(&line).map_err(|_| anyhow!(INVALID))
    }

    fn verify(&self, key: &str, current: &Version, targets: &[(Format, &str)]) -> Result<()> {
        let version = Version::parse(&self.version)?;
        ensure!(
            version.build.is_empty() && version.cmp_precedence(current).is_gt(),
            STALE
        );
        ensure!(
            self.item.format != Format::Dmg
                && self.pid != 0
                && self.parent_exe.is_absolute()
                && self.item.ready
                && self.item.can_install
                && (1..=MAX_PACKAGE).contains(&self.item.size)
                && targets.iter().any(|(format, suffix)| {
                    *format == self.item.format
                        && self.item.name == format!("TamioX_{version}_{suffix}")
                }),
            INVALID
        );
        self.manifest.verify(key, &self.item)
    }
}

// The final byte comes only from the app's normal exit path. Dropping the
// parent pipe (cancellation, crash, webview reload) must never mean approval.
fn wait_for_commit(mut input: impl Read, mut output: impl Write) -> Result<()> {
    output.write_all(b"ready\n")?;
    output.flush()?;
    let mut commit = [0; 1];
    input.read_exact(&mut commit)?;
    ensure!(&commit == b"!", CANCELLED);
    Ok(())
}

const RESULT_FILE: &str = "install-result.json";

fn write_result(cache: &Path, version: &str, state: InstallState) -> Result<()> {
    let result = InstallOutcome {
        version: version.to_owned(),
        state,
    };
    let mut file = tempfile::NamedTempFile::new_in(cache)?;
    serde_json::to_writer(&mut file, &result)?;
    file.as_file().sync_all()?;
    file.persist(cache.join(RESULT_FILE))?;
    Ok(())
}

fn consume_result(cache: &Path, current: &Version) -> Option<InstallOutcome> {
    // Move the receipt before reading it. A later result may arrive while
    // the user is opening the app and should survive until the next check.
    let original = cache.join(RESULT_FILE);
    if !fs::symlink_metadata(&original).ok()?.is_file() {
        return None;
    }
    let temp = tempfile::tempdir_in(cache).ok()?;
    let path = temp.path().join(RESULT_FILE);
    fs::rename(original, &path).ok()?;
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > 1024 {
        return None;
    }
    let mut result: InstallOutcome = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    let target = Version::parse(&result.version).ok()?;
    if !target.build.is_empty() {
        return None;
    }
    // The installer saying "done" cannot establish which binary launched.
    if result.state == InstallState::Installed && current.cmp_precedence(&target).is_lt() {
        result.state = InstallState::Unknown;
    }
    Some(result)
}

mod native {
    use super::*;
    use std::{
        io::BufReader,
        process::{Child, ChildStdin, Stdio},
        sync::mpsc,
        thread,
    };

    pub(in crate::updates) struct Prepared {
        process: Child,
        input: Option<ChildStdin>,
        version: String,
        created: Instant,
    }

    impl Prepared {
        pub(in crate::updates) fn commit(mut self) {
            if self.created.elapsed() < Duration::from_secs(120) {
                if let Some(input) = &mut self.input {
                    if input.write_all(b"!").is_ok() {
                        self.input.take();
                        return;
                    }
                }
            }
            let _ = save_result(&self.version, InstallState::Failed);
        }
    }

    impl Drop for Prepared {
        fn drop(&mut self) {
            if self.input.take().is_some() {
                #[cfg(not(target_os = "macos"))]
                let _ = self.process.kill();
                let _ = self.process.wait();
            }
        }
    }

    pub(in crate::updates) fn prepare(
        cache: &Path,
        update: &Update,
        item: &Package,
        restart: bool,
    ) -> Result<Prepared> {
        ensure!(cache == helper_cache()?, STORAGE);
        let request = Request {
            pid: std::process::id(),
            parent_exe: std::env::current_exe()?,
            version: update.version.clone(),
            manifest: update.manifest.clone().ok_or_else(|| anyhow!(SIGNATURE))?,
            item: item.clone(),
            restart,
        };
        let mut bytes = serde_json::to_vec(&request)?;
        bytes.push(b'\n');
        ensure!(bytes.len() as u64 <= MAX_REQUEST, INVALID);
        #[cfg(windows)]
        let (mut cmd, _locked_helper) = platform::helper_command(cache)?;
        #[cfg(unix)]
        let mut cmd = platform::helper_command(cache)?;
        let mut process = cmd
            .arg("--update-helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = process.stdin.take().ok_or_else(|| anyhow!(PREPARE))?;
        let mut output = process.stdout.take().ok_or_else(|| anyhow!(PREPARE))?;
        // Only leave the application when the helper has actually started and
        // checked the task. A failed launch can still be reported in the UI.
        let (tx, rx) = mpsc::sync_channel(1);
        let spawned = thread::Builder::new().spawn(move || {
            let mut ready = [0; 6];
            if input.write_all(&bytes).is_ok()
                && output.read_exact(&mut ready).is_ok()
                && &ready == b"ready\n"
            {
                let _ = tx.send(input);
            }
        });
        let input = if spawned.is_ok() {
            rx.recv_timeout(Duration::from_secs(30)).ok()
        } else {
            None
        };
        if input.is_none() {
            let _ = process.kill();
            let _ = process.wait();
            anyhow::bail!(PREPARE);
        }
        Ok(Prepared {
            process,
            input,
            version: update.version.clone(),
            created: Instant::now(),
        })
    }

    pub(in crate::updates) fn helper_cache() -> Result<PathBuf> {
        // No CLI or IPC path overrides. This matches Tauri's default cache
        // location. Refuse a build with different app directory overrides.
        let cache = dirs::cache_dir()
            .ok_or_else(|| anyhow!(STORAGE))?
            .join(IDENTIFIER)
            .join("updates");
        ensure!(private_cache(&cache), STORAGE);
        Ok(cache)
    }

    pub(in crate::updates) fn save_result(version: &str, state: InstallState) -> Result<()> {
        write_result(&helper_cache()?, version, state)
    }

    pub(in crate::updates) fn take_result() -> Option<InstallOutcome> {
        let current = Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
        consume_result(&helper_cache().ok()?, &current)
    }

    #[cfg(unix)]
    fn wait_for_exit(pid: u32) -> Result<()> {
        let start = Instant::now();
        // SAFETY: getppid has no parameters and cannot fail.
        while unsafe { libc::getppid() } as u32 == pid {
            ensure!(start.elapsed() < Duration::from_secs(60), PREPARE);
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    #[cfg(windows)]
    use platform::wait_for_exit;

    pub(in crate::updates) fn run(key: &str) -> Result<()> {
        let mut input = BufReader::new(io::stdin().lock());
        let request = Request::read(&mut input)?;
        let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
        let targets = packages(std::env::consts::OS, std::env::consts::ARCH, false);
        request.verify(key, &current, &targets)?;
        // SAFETY: getppid has no parameters and cannot fail.
        #[cfg(unix)]
        ensure!(unsafe { libc::getppid() } as u32 == request.pid, PREPARE);
        platform::verify_parent(request.pid, &request.parent_exe)?;
        let path = helper_cache()?.join(&request.item.name);
        #[cfg(target_os = "macos")]
        let staged = platform::stage(&request.item, &path, &request.version)?;
        wait_for_commit(input, io::stdout().lock())?;
        // Leave a conservative result if the helper dies during installation.
        save_result(&request.version, InstallState::Unknown)?;
        let install = || -> Result<InstallState> {
            wait_for_exit(request.pid)?;
            #[cfg(target_os = "macos")]
            return staged.install(request.restart);
            #[cfg(not(target_os = "macos"))]
            request.item.verified(&path)?;
            #[cfg(not(target_os = "macos"))]
            platform::install(
                &request.item,
                &path,
                &request.version,
                &request.parent_exe,
                request.restart,
            )
        };
        let state = install().unwrap_or(InstallState::Failed);
        // The platform writes the receipt before launching a new instance.
        // Never resurrect a result already read by the restarted UI.
        if !request.restart || state != InstallState::Installed {
            save_result(&request.version, state)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_checks_the_publisher_version_architecture_and_package_again() {
        let (mut release, key) = super::super::tests::signed_release();
        let mut item = release.packages.remove(0);
        item.ready = true;
        item.can_install = true;
        let task = Request {
            parent_exe: std::env::current_exe().unwrap(),
            pid: std::process::id(),
            item,
            version: release.version,
            manifest: release.manifest.unwrap(),
            restart: false,
        };
        let mut wire = serde_json::to_vec(&task).unwrap();
        assert!(Request::read(&mut wire.as_slice()).is_err());
        wire.push(b'\n');
        let mut task = Request::read(&mut wire.as_slice()).unwrap();
        let x64 = packages("windows", "x86_64", false);
        let current = Version::new(0, 9, 9);
        assert!(task.verify(&key, &current, &x64).is_ok());
        assert!(task.verify(&key, &Version::new(0, 10, 0), &x64).is_err());
        assert!(task
            .verify(&key, &current, &packages("windows", "aarch64", false))
            .is_err());
        task.item.name.insert_str(0, "../");
        assert!(task.verify(&key, &current, &x64).is_err());
        task.item.name.drain(..3);
        task.manifest.contents.push(' ');
        assert!(task.verify(&key, &current, &x64).is_err());
        assert!(Request::read(&mut vec![0; MAX_REQUEST as usize + 1].as_slice()).is_err());
    }

    #[test]
    fn helper_needs_an_explicit_commit_after_its_ready_signal() {
        for bytes in [b"".as_slice(), b"x", b"!"] {
            let mut signal = Vec::new();
            let result = wait_for_commit(bytes, &mut signal);
            assert_eq!(signal, b"ready\n");
            assert_eq!(result.is_ok(), bytes == b"!");
        }
    }

    #[test]
    fn receipts_are_one_shot_and_check_the_running_version() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path();
        let current = Version::new(0, 10, 0);
        for state in [
            InstallState::Installed,
            InstallState::Cancelled,
            InstallState::Failed,
            InstallState::Unknown,
            InstallState::RestartFailed,
            InstallState::RebootRequired,
        ] {
            write_result(cache, "0.10.0", InstallState::Unknown).unwrap();
            write_result(cache, "0.10.0", state).unwrap();
            assert_eq!(consume_result(cache, &current).unwrap().state, state);
            assert!(consume_result(cache, &current).is_none());
        }
        write_result(cache, "0.11.0", InstallState::Installed).unwrap();
        assert_eq!(
            consume_result(cache, &current).unwrap().state,
            InstallState::Unknown
        );
        fs::write(cache.join(RESULT_FILE), [0; 1025]).unwrap();
        assert!(consume_result(cache, &current).is_none());
        assert_eq!(fs::read_dir(cache).unwrap().count(), 0);
    }
}
