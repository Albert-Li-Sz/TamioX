use super::*;
use rustix::fs::{access, renameat_with, Access, RenameFlags, CWD};
use std::{
    env,
    io::Seek,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    process::{Command, Stdio},
    sync::OnceLock,
};

const DEB_EXE: &str = "/usr/bin/tamiox";
// Tauri converts the product name to kebab case in the DEB control file.
const DEB_PACKAGE: &str = "tamio-x";
const QUERY: &str = "/usr/bin/dpkg-query";
const DEB: &str = "/usr/bin/dpkg-deb";
const PKEXEC: &str = "/usr/bin/pkexec";
const APT: &str = "/usr/bin/apt-get";
const SOURCE_ID: &str = "TAMIOX_UPDATING_IMAGE";

// The FUSE mount can disappear as soon as the desktop exits. Bind the install
// to the original image while both executables and the mount still exist.
#[derive(Debug, PartialEq)]
struct Image {
    path: PathBuf,
    id: String,
    mode: u32,
}

static SOURCE: OnceLock<Image> = OnceLock::new();

fn image_header(file: &mut File) -> Result<()> {
    let mut header = [0; 11];
    file.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"\x7fELF" && &header[8..] == b"AI\x02",
        MANUAL
    );
    Ok(())
}

impl Image {
    fn inspect(path: &Path) -> Result<Self> {
        ensure!(
            path.is_absolute()
                && path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("AppImage"))
                && path.canonicalize()? == path,
            MANUAL
        );
        let dir = path.parent().ok_or_else(|| anyhow!(MANUAL))?;
        let parent = fs::symlink_metadata(dir)?;
        // SAFETY: geteuid has no arguments or preconditions.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            parent.is_dir() && parent.uid() == uid && parent.mode() & 0o022 == 0,
            MANUAL
        );
        access(dir, Access::WRITE_OK | Access::EXEC_OK)?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.nlink() == 1
                && meta.uid() == uid
                && meta.mode() & 0o7022 == 0
                && meta.mode() & 0o700 == 0o700,
            MANUAL
        );
        access(path, Access::WRITE_OK | Access::EXEC_OK)?;
        image_header(&mut file)?;
        Ok(Self {
            path: path.to_owned(),
            id: format!(
                "{}:{}:{}:{}:{}",
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec()
            ),
            mode: meta.mode() & 0o777,
        })
    }

    fn running(exe: &Path) -> Result<&'static Self> {
        let mount = PathBuf::from(env::var_os("APPDIR").ok_or_else(|| anyhow!(MANUAL))?);
        // Extracted AppDirs and development builds don't own an installed
        // image. A pair of environment variables alone is not sufficient.
        ensure!(
            mount.is_absolute()
                && mount
                    .file_name()
                    .is_some_and(|n| n.as_encoded_bytes().starts_with(b".mount_"))
                && mount.join("usr/bin/tamiox") == exe
                && rustix::fs::statfs(&mount)?.f_type == libc::FUSE_SUPER_MAGIC,
            MANUAL
        );
        let image = env::var_os("APPIMAGE").ok_or_else(|| anyhow!(MANUAL))?;
        let current = Self::inspect(Path::new(&image))?;
        if let Some(original) = SOURCE.get() {
            ensure!(*original == current, MANUAL);
        }
        Ok(SOURCE.get_or_init(|| current))
    }

    fn replace(&self, item: &Package, path: &Path) -> Result<PathBuf> {
        let dir = self.path.parent().ok_or_else(|| anyhow!(MANUAL))?;
        let mut source = item.verified(path)?;
        source.rewind()?;
        image_header(&mut source)?;
        source.rewind()?;
        // A unique sibling holds the old image after exchange. Never clobber
        // another backup, even if the same version is installed twice.
        let mut staged = tempfile::Builder::new()
            .prefix(concat!("TamioX-previous-", env!("CARGO_PKG_VERSION"), "-"))
            .suffix(".AppImage")
            .tempfile_in(dir)?;
        item.copy_verified(source, &mut staged, |_| Ok(()))?;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(self.mode))?;
        staged.as_file().sync_all()?;
        ensure!(Self::inspect(&self.path)? == *self, MANUAL);
        // Close the writable descriptor before launching. Commit the name
        // before exchanging so a scoped cleanup cannot delete the old image.
        let previous = staged.into_temp_path().keep()?;
        if let Err(err) = renameat_with(CWD, &previous, CWD, &self.path, RenameFlags::EXCHANGE) {
            let _ = fs::remove_file(&previous);
            return Err(err.into());
        }
        if !Self::inspect(&previous).is_ok_and(|old| old.id == self.id)
            || item.verified(&self.path).is_err()
        {
            renameat_with(CWD, &previous, CWD, &self.path, RenameFlags::EXCHANGE)?;
            anyhow::bail!(CORRUPT);
        }
        File::open(dir)?.sync_all()?;
        Ok(previous)
    }
}

fn installed_package(exe: &Path) -> bool {
    exe == Path::new(DEB_EXE)
        && env::var_os("APPIMAGE").is_none()
        && env::var_os("APPDIR").is_none()
        && [DEB_EXE, QUERY, DEB, PKEXEC, APT].iter().all(|path| {
            fs::symlink_metadata(path).is_ok_and(|meta| {
                meta.is_file()
                    && meta.uid() == 0
                    && meta.mode() & 0o022 == 0
                    && meta.mode() & 0o111 != 0
            })
        })
        && query(
            QUERY,
            &["--search", DEB_EXE],
            &format!("{DEB_PACKAGE}: {DEB_EXE}"),
        )
        && installed_version(env!("CARGO_PKG_VERSION"))
}

fn query(command: &str, args: &[&str], expected: &str) -> bool {
    Command::new(command)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii_end() == expected.as_bytes())
}

fn package_id(version: &str) -> String {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    };
    format!("{DEB_PACKAGE} {version} {arch}")
}

fn installed_version(version: &str) -> bool {
    query(
        QUERY,
        &[
            "--show",
            "--showformat=${Status} ${Package} ${Version} ${Architecture}",
            DEB_PACKAGE,
        ],
        &format!("install ok installed {}", package_id(version)),
    )
}

fn deb_result(code: Option<i32>, version_matches: bool) -> InstallState {
    match code {
        Some(0) if version_matches => InstallState::Installed,
        Some(126) => InstallState::Cancelled,
        Some(0) | None => InstallState::Unknown,
        Some(_) => InstallState::Failed,
    }
}

fn install_deb(item: &Package, path: &Path, version: &str) -> Result<InstallState> {
    // Give APT only a private, fixed-name copy of this signed package. Avoid
    // inheriting a caller's directory, package configuration or shell.
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let local = dir.path().join("tamiox.deb");
    let mut source = item.verified(path)?;
    source.rewind()?;
    let mut output = File::create_new(&local)?;
    item.copy_verified(source, &mut output, |_| Ok(()))?;
    output.sync_all()?;
    drop(output);
    ensure!(
        query(
            DEB,
            &[
                "--show",
                "--showformat=${Package} ${Version} ${Architecture}",
                local.to_str().ok_or_else(|| anyhow!(MANUAL))?
            ],
            &package_id(version)
        ),
        CORRUPT
    );
    // Polkit owns authorization. Restrict APT to an upgrade, with no package
    // removals or downloads. A changed dependency set can be handled manually.
    let status = Command::new(PKEXEC)
        .current_dir("/")
        .args([
            "--disable-internal-agent",
            APT,
            "--assume-yes",
            "--only-upgrade",
            "--no-remove",
            "-o",
            "Dir::Etc::sourcelist=",
            "-o",
            "Dir::Etc::sourceparts=",
            "--no-install-recommends",
            "install",
        ])
        .arg(&local)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(deb_result(status.code(), installed_version(version)))
}

pub(super) fn preflight(item: &Package, path: &Path, version: &str) -> Result<()> {
    let exe = env::current_exe()?;
    match item.format {
        Format::AppImage => {
            let image = Image::running(&exe)?;
            image_header(&mut Package::open_file(path)?)?;
            maintenance::writable(
                image.path.parent().ok_or_else(|| anyhow!(MANUAL))?,
                item.size,
            )
        }
        Format::Deb if installed_package(&exe) => {
            let file = path.to_str().ok_or_else(|| anyhow!(STORAGE))?;
            ensure!(
                query(
                    DEB,
                    &[
                        "--show",
                        "--showformat=${Package} ${Version} ${Architecture}",
                        file
                    ],
                    &package_id(version)
                ),
                maintenance::SYSTEM
            );
            let size = Command::new(DEB)
                .args(["--field", file, "Installed-Size"])
                .output()?;
            ensure!(size.status.success(), maintenance::SYSTEM);
            let kib = std::str::from_utf8(&size.stdout)?.trim().parse::<u64>()?;
            maintenance::writable(Path::new("/tmp"), item.size)?;
            maintenance::space(Path::new("/usr"), kib.saturating_mul(1024))
        }
        _ => anyhow::bail!(MANUAL),
    }
}

pub(super) fn supported(format: Format) -> bool {
    let Ok(exe) = env::current_exe() else {
        return false;
    };
    match format {
        Format::Deb => installed_package(&exe),
        Format::AppImage => Image::running(&exe).is_ok(),
        _ => false,
    }
}

pub(super) fn helper_command(_cache: &Path) -> Result<Command> {
    let exe = env::current_exe()?;
    let mut command = Command::new(&exe);
    if exe != Path::new(DEB_EXE) {
        command.env(SOURCE_ID, &Image::running(&exe)?.id);
    }
    Ok(command)
}

pub(super) fn verify_parent(pid: u32, exe: &Path) -> Result<()> {
    let parent = format!("/proc/{pid}/exe");
    ensure!(
        env::current_exe()? == exe && fs::read_link(&parent)? == exe,
        MANUAL
    );
    let desktop = fs::metadata(&parent)?;
    let helper = fs::metadata("/proc/self/exe")?;
    ensure!(
        desktop.dev() == helper.dev() && desktop.ino() == helper.ino(),
        MANUAL
    );
    if exe == Path::new(DEB_EXE) {
        ensure!(installed_package(exe), MANUAL);
    } else {
        let image = Image::running(exe)?;
        ensure!(env::var(SOURCE_ID)? == image.id, MANUAL);
    }
    Ok(())
}

pub(super) fn install(
    item: &Package,
    path: &Path,
    version: &str,
    parent_exe: &Path,
    restart: bool,
) -> Result<InstallState> {
    let mut launch = match item.format {
        Format::AppImage => {
            let image = SOURCE.get().ok_or_else(|| anyhow!(MANUAL))?;
            image.replace(item, path)?;
            let mut cmd = Command::new(&image.path);
            // The old runtime's library and desktop paths point into a stale mount.
            for key in [
                "APPIMAGE",
                "APPDIR",
                "ARGV0",
                "OWD",
                "LD_LIBRARY_PATH",
                "GSETTINGS_SCHEMA_DIR",
                "GDK_PIXBUF_MODULE_FILE",
                "GTK_PATH",
                "XDG_DATA_DIRS",
                SOURCE_ID,
            ] {
                cmd.env_remove(key);
            }
            cmd
        }
        Format::Deb if installed_package(parent_exe) => {
            let state = install_deb(item, path, version)?;
            if state != InstallState::Installed {
                return Ok(state);
            }
            Command::new(DEB_EXE)
        }
        _ => anyhow::bail!(MANUAL),
    };
    if restart {
        super::handoff::save_result(version, InstallState::Installed)?;
        if launch
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_err()
        {
            return Ok(InstallState::RestartFailed);
        }
    }
    Ok(InstallState::Installed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const OLD: &[u8] = b"\x7fELF\x02\x01\x01\x00AI\x02first";
    const NEW: &[u8] = b"\x7fELF\x02\x01\x01\x00AI\x02second";

    fn image(dir: &Path) -> Result<Image> {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join("Tamio X.AppImage");
        fs::write(&path, OLD)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750))?;
        Image::inspect(&path)
    }

    fn package() -> Package {
        Package {
            name: "fixture.AppImage".into(),
            format: Format::AppImage,
            size: NEW.len() as u64,
            sha256: hex(&Sha256::digest(NEW)),
            ready: true,
            can_install: true,
        }
    }

    #[test]
    fn exchange_preserves_an_executable_recovery_copy_and_the_cache() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let original = image(dir.path())?;
        let package = package();
        let cache = dir.path().join(&package.name);
        fs::write(&cache, NEW)?;
        let backup = original.replace(&package, &cache)?;
        assert_eq!(fs::read(&original.path)?, NEW);
        assert_eq!(fs::read(&cache)?, NEW);
        assert_eq!(fs::read(&backup)?, OLD);
        assert_eq!(Image::inspect(&backup)?.mode, 0o750);
        assert_eq!(Image::inspect(&original.path)?.mode, 0o750);
        Ok(())
    }

    #[test]
    fn changed_target_or_cached_bytes_never_replace_a_live_image() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let original = image(dir.path())?;
        let package = package();
        let cache = dir.path().join(&package.name);
        fs::write(&cache, OLD)?;
        assert!(original.replace(&package, &cache).is_err());
        assert_eq!(fs::read(&original.path)?, OLD);
        fs::write(&cache, NEW)?;
        fs::rename(&original.path, dir.path().join("moved"))?;
        let replacement = image(dir.path())?;
        assert_ne!(replacement.id, original.id);
        assert!(original.replace(&package, &cache).is_err());
        assert_eq!(fs::read(&replacement.path)?, OLD);
        assert_eq!(fs::read_dir(dir.path())?.count(), 3);
        Ok(())
    }

    #[test]
    fn refuses_links_non_images_read_only_and_shared_destinations() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = image(dir.path())?.path;
        let alias = dir.path().join("Alias.AppImage");
        symlink(&path, &alias)?;
        assert!(Image::inspect(&alias).is_err());
        fs::remove_file(&alias)?;
        fs::hard_link(&path, &alias)?;
        assert!(Image::inspect(&path).is_err());
        fs::remove_file(&alias)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500))?;
        assert!(Image::inspect(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        fs::write(&path, b"not an AppImage")?;
        assert!(Image::inspect(&path).is_err());
        fs::write(&path, OLD)?;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o770))?;
        assert!(Image::inspect(&path).is_err());
        Ok(())
    }

    #[test]
    fn requires_a_successful_transaction_and_installed_version_match() {
        assert!(package_id("0.4.0").starts_with("tamio-x 0.4.0 "));
        assert_eq!(deb_result(Some(0), true), InstallState::Installed);
        assert_eq!(deb_result(Some(0), false), InstallState::Unknown);
        assert_eq!(deb_result(Some(126), false), InstallState::Cancelled);
        assert_eq!(deb_result(Some(127), false), InstallState::Failed);
        assert_eq!(deb_result(Some(100), true), InstallState::Failed);
        assert_eq!(deb_result(None, false), InstallState::Unknown);
        assert!(!installed_package(Path::new("/tmp/tamiox")));
    }
}
