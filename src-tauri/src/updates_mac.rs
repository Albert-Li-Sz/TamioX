use super::*;
use rustix::fs::{renameat_with, RenameFlags, CWD};
use std::{
    io::Seek,
    process::{Command, Stdio},
};

const TEAM: Option<&str> = option_env!("TAMIOX_APPLE_TEAM_ID");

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
    automatic_updates(app)
        && TEAM
            .is_some_and(|team| team.len() == 10 && team.bytes().all(|b| b.is_ascii_alphanumeric()))
        && current_bundle().is_some()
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
    let team = TEAM.ok_or_else(|| anyhow!(INSTALL))?;
    let requirement = format!(
        r#"=anchor apple generic and identifier "com.albertli.tamiox" and certificate leaf[subject.OU] = "{team}""#
    );
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R", &requirement])
        .arg(bundle))?;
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
    Ok(())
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

pub(super) fn install(app: &AppHandle, item: &Package, path: &Path, version: &str) -> Result<()> {
    ensure!(supported(app), INSTALL);
    let bundle = current_bundle().ok_or_else(|| anyhow!(INSTALL))?;
    let parent = bundle.parent().ok_or_else(|| anyhow!(INSTALL))?;
    let staging = tempfile::tempdir_in(parent).map_err(|_| anyhow!(INSTALL))?;
    let staged = staging.path().join("TamioX.app");
    extract(item, path, &staged)?;
    verify_bundle(&staged, version)?;
    run(Command::new("/usr/sbin/spctl")
        .args(["--assess", "--type", "execute"])
        .arg(&staged))?;
    verify_bundle(&bundle, &app.package_info().version.to_string())?;
    // Exchange the two complete bundles on one filesystem. A failed swap
    // leaves the installed copy intact. Never request administrator access.
    renameat_with(CWD, &staged, CWD, &bundle, RenameFlags::EXCHANGE).map_err(|_| anyhow!(INSTALL))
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
