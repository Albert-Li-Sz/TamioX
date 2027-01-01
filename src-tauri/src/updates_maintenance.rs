// Check the destination, not only the cache. They can be on separate volumes.
use super::*;
use std::time::SystemTime;

const SPACE: &str = "Not enough free disk space for this update. Free up space and try again.";
pub(super) const SYSTEM: &str =
    "This update is incompatible with your operating system or its installed components.";
const RESERVE: u64 = 32 * 1024 * 1024;
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);

#[cfg(unix)]
fn free_bytes(dir: &Path) -> Result<u64> {
    let stat = rustix::fs::statvfs(dir)?;
    let block = if stat.f_frsize == 0 {
        stat.f_bsize
    } else {
        stat.f_frsize
    };
    Ok(stat.f_bavail.saturating_mul(block))
}

#[cfg(windows)]
fn free_bytes(dir: &Path) -> Result<u64> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: path is terminated. Only the calling user's quota is requested.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) };
    ensure!(ok != 0, STORAGE);
    Ok(free)
}

fn capacity(free: u64, bytes: u64) -> Result<()> {
    ensure!(free.saturating_sub(bytes) >= RESERVE, SPACE);
    Ok(())
}

pub(super) fn space(dir: &Path, bytes: u64) -> Result<()> {
    capacity(free_bytes(dir).map_err(|_| anyhow!(STORAGE))?, bytes)
}

pub(super) fn writable(dir: &Path, bytes: u64) -> Result<()> {
    space(dir, bytes)?;
    // Probe the effective permissions including ACLs and read-only mounts.
    tempfile::tempfile_in(dir).map_err(|_| anyhow!(STORAGE))?;
    Ok(())
}

fn expired(name: &str, current: &Version, age: Duration) -> bool {
    if let Some(hash) = name.strip_prefix(".partial-") {
        return age >= WEEK && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let Some((tag, suffix)) = name.strip_prefix("TamioX_").and_then(|s| s.split_once('_')) else {
        return false;
    };
    let Ok(version) = Version::parse(tag) else {
        return false;
    };
    version.build.is_empty()
        && !version.cmp_precedence(current).is_gt()
        && packages(std::env::consts::OS, std::env::consts::ARCH, false)
            .iter()
            .any(|(_, allowed)| *allowed == suffix)
}

// Never walk directories, remove backups, or follow a link in the cache.
// Failed upgrades retain the newer package for a retry.
pub(super) fn prune(dir: &Path, current: &Version, now: SystemTime) {
    if !private_cache(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
            {
                continue;
            }
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| expired(name, current, age))
        {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_checks_user_available_space_with_a_reserve() {
        assert!(capacity(RESERVE + 4, 4).is_ok());
        assert!(capacity(RESERVE + 3, 4).is_err());
        assert!(capacity(u64::MAX, u64::MAX).is_err());
        let dir = tempfile::tempdir().unwrap();
        writable(dir.path(), 1).unwrap();
        assert!(writable(dir.path(), u64::MAX).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn cleanup_keeps_future_packages_recent_fragments_links_and_unrelated_files() {
        let cache = tempfile::Builder::new().tempdir().unwrap();
        let dir = cache.path();
        let targets = packages(std::env::consts::OS, std::env::consts::ARCH, false);
        let pkg = |v: &str| dir.join(format!("TamioX_{v}_{}", targets[0].1));
        let partial = dir.join(format!(".partial-{}", "9".repeat(64)));
        let unrelated = dir.join("install-result.json");
        let backup = dir.join("TamioX-previous-0.8.1-a.AppImage");
        let current = Version::new(0, 9, 0);
        for f in [
            &pkg("0.8.3"),
            &pkg("0.9.0"),
            &pkg("0.9.1"),
            &partial,
            &unrelated,
            &backup,
        ] {
            fs::write(f, "data").unwrap();
        }
        fs::create_dir(pkg("0.8.1")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&unrelated, pkg("0.8.2")).unwrap();
        let now = SystemTime::now();
        prune(dir, &current, now);
        assert!(!pkg("0.8.3").exists() && !pkg("0.9.0").exists());
        assert!(partial.exists());
        prune(dir, &current, now + WEEK + Duration::from_secs(2));
        assert!(!partial.exists());
        assert!(pkg("0.9.1").exists() && unrelated.exists() && backup.exists());
        assert!(pkg("0.8.1").is_dir());
        #[cfg(unix)]
        assert!(pkg("0.8.2").is_symlink());
    }
}
