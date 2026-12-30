use super::*;
use rustix::fs::{renameat_with, RenameFlags, CWD};
use std::{
    io::Seek,
    process::{Command, Stdio},
};

fn destination(executable: &Path, home: Option<&Path>) -> Option<PathBuf> {
    if !executable.ends_with("TamioX.app/Contents/MacOS/tamiox") {
        return None;
    }
    let bundle = executable.ancestors().nth(3)?;
    let parent = bundle.parent()?;
    // Do not modify a translocated, development or mounted copy, or follow
    // a caller-supplied destination. Only the running app may be replaced.
    (parent == Path::new("/Applications")
        || home.is_some_and(|dir| parent == dir.join("Applications")))
    .then(|| bundle.to_owned())
}

fn current_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    destination(&exe, dirs::home_dir().as_deref())
}

pub(super) fn supported(app: &AppHandle) -> bool {
    automatic_updates(app) && current_bundle().is_some()
}

fn run(command: &mut Command) -> Result<()> {
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| anyhow!(INSTALL))?;
    ensure!(status.success(), INSTALL);
    Ok(())
}

fn verify_bundle(bundle: &Path, version: &str) -> Result<()> {
    ensure!(
        fs::symlink_metadata(bundle).is_ok_and(|meta| meta.is_dir()),
        INSTALL
    );
    let value = plist::Value::from_file(bundle.join("Contents/Info.plist"))
        .map_err(|_| anyhow!(INSTALL))?;
    let info = value.as_dictionary().ok_or_else(|| anyhow!(INSTALL))?;
    ensure!(
        info.get("CFBundleIdentifier")
            .and_then(plist::Value::as_string)
            == Some("com.albertli.tamiox")
            && info
                .get("CFBundleShortVersionString")
                .and_then(plist::Value::as_string)
                == Some(version),
        INSTALL
    );
    ensure!(
        fs::symlink_metadata(bundle.join("Contents/MacOS/tamiox")).is_ok_and(|meta| meta.is_file()),
        INSTALL
    );
    Ok(())
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn apple_script_quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn elevated_swap(staged: &Path, bundle: &Path) -> Result<()> {
    // The usual atomic exchange works when the app is in a user-writable
    // Applications folder. A system-owned /Applications folder needs one
    // explicit administrator prompt, while the paths remain fixed by the
    // running bundle and the private staging directory.
    let backup = bundle.with_extension(format!("app.old-{}", uuid::Uuid::new_v4()));
    let command = format!(
        "if /bin/mv {} {}; then if /bin/mv {} {}; then /bin/rm -rf {}; exit 0; else /bin/mv {} {}; fi; fi; exit 1",
        shell_quote(bundle),
        shell_quote(&backup),
        shell_quote(staged),
        shell_quote(bundle),
        shell_quote(&backup),
        shell_quote(&backup),
        shell_quote(bundle),
    );
    let script = format!(
        "do shell script \"{}\" with administrator privileges",
        apple_script_quote(&command)
    );
    run(Command::new("/usr/bin/osascript").args(["-e", &script]))
}

fn extract(item: &Package, path: &Path, staged: &Path) -> Result<()> {
    // Mount a private, freshly verified copy. The cache path can have been
    // changed after the user chose to install this update.
    let dir = tempfile::tempdir().map_err(|_| anyhow!(INSTALL))?;
    let image = dir.path().join(&item.name);
    let mount = dir.path().join("volume");
    fs::create_dir(&mount).map_err(|_| anyhow!(INSTALL))?;
    let mut input = item.verified(path)?;
    input.rewind().map_err(|_| anyhow!(INSTALL))?;
    item.store(dir.path(), input, |_| Ok(()))?;
    run(Command::new("/usr/bin/hdiutil")
        .args([
            "attach",
            "-readonly",
            "-nobrowse",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount)
        .arg(image))?;
    let source = mount.join("TamioX.app");
    let copy = if fs::symlink_metadata(&source).is_ok_and(|meta| meta.is_dir()) {
        run(Command::new("/usr/bin/ditto").arg(source).arg(staged))
    } else {
        Err(anyhow!(INSTALL))
    };
    let detach = run(Command::new("/usr/bin/hdiutil").arg("detach").arg(mount));
    if detach.is_err() {
        // Never walk a volume still mounted inside a temporary directory.
        let _ = dir.keep();
    }
    detach?;
    copy
}

pub(super) fn install(
    app: &AppHandle,
    item: &Package,
    path: &Path,
    version: &str,
    restart: bool,
) -> Result<()> {
    ensure!(supported(app), INSTALL);
    let bundle = current_bundle().ok_or_else(|| anyhow!(INSTALL))?;
    let staging = tempfile::tempdir().map_err(|_| anyhow!(INSTALL))?;
    let staged = staging.path().join("TamioX.app");
    extract(item, path, &staged)?;
    verify_bundle(&staged, version)?;
    verify_bundle(&bundle, &app.package_info().version.to_string())?;
    // Exchange the two complete bundles on one filesystem. If the system
    // Applications folder rejects the exchange, ask once for administrator
    // access and perform the same checked swap through macOS.
    if renameat_with(CWD, &staged, CWD, &bundle, RenameFlags::EXCHANGE).is_err() {
        elevated_swap(&staged, &bundle)?;
    }
    verify_bundle(&bundle, version)?;
    if restart {
        Command::new("/usr/bin/open")
            .arg(&bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| anyhow!(INSTALL))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
