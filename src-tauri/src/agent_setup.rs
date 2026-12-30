// Both the desktop button and the copied command install the exact same guide.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const SKILL: &[u8] = include_bytes!("../../skills/tamiox/SKILL.md");
const INVALID_CLIENT: &str = "Choose Codex or Google Antigravity.";
const UNSAFE_PATH: &str = "The skill path contains a link or an unexpected file.";
const EXISTS: &str = "A different SKILL.md already exists. Move it aside before installing.";
const IO_ERROR: &str = "Could not install the skill. Check folder permissions and free space.";
const CHANGED: &str = "The skill changed. Check its status and try again.";
const RESTORE: &str =
    "The update failed. Your original guide is in the backup folder next to SKILL.md.";
const MAX_GUIDE: u64 = 1024 * 1024;

#[derive(Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum SkillStatus {
    Missing,
    Installed,
    Different { revision: String },
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A Windows directory junction can redirect writes just like a symlink.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

fn directory(home: &Path, client: &str, create: bool) -> Result<Option<PathBuf>, &'static str> {
    let parts: &[&str] = match client {
        "codex" => &[".codex", "skills", "tamiox"],
        "antigravity" => &[".gemini", "config", "skills", "tamiox"],
        _ => return Err(INVALID_CLIENT),
    };
    let mut dir = home.to_path_buf();
    for part in parts {
        dir.push(part);
        if create {
            match fs::create_dir(&dir) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(IO_ERROR),
            }
        }
        match fs::symlink_metadata(&dir) {
            Ok(info) if !is_link(&info) && info.is_dir() => (),
            Ok(_) => return Err(UNSAFE_PATH),
            Err(e) if !create && e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(IO_ERROR),
        }
    }
    Ok(Some(dir))
}

fn inspect(path: &Path) -> Result<SkillStatus, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(info) if !is_link(&info) && info.is_file() => (),
        Ok(_) => return Err(UNSAFE_PATH),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(SkillStatus::Missing),
        Err(_) => return Err(IO_ERROR),
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| IO_ERROR)?;
    let info = file.metadata().map_err(|_| IO_ERROR)?;
    if is_link(&info) || !info.is_file() {
        return Err(UNSAFE_PATH);
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    file.take(MAX_GUIDE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| IO_ERROR)?;
    if bytes.len() as u64 > MAX_GUIDE {
        return Err(EXISTS);
    }
    if bytes.as_slice() == SKILL {
        return Ok(SkillStatus::Installed);
    }
    // Compare the exact reviewed revision without returning local edits to the UI.
    Ok(SkillStatus::Different {
        revision: URL_SAFE_NO_PAD.encode(Sha256::digest(bytes.as_slice())),
    })
}

fn status(home: &Path, client: &str) -> Result<SkillStatus, &'static str> {
    match directory(home, client, false)? {
        None => Ok(SkillStatus::Missing),
        Some(dir) => inspect(&dir.join("SKILL.md")),
    }
}

fn publish(dir: &Path) -> Result<(), &'static str> {
    // Publish only a fully written file, even if the app closes during setup.
    let mut guide = tempfile::NamedTempFile::new_in(dir).map_err(|_| IO_ERROR)?;
    guide
        .write_all(SKILL)
        .and_then(|_| guide.as_file().sync_all())
        .map_err(|_| IO_ERROR)?;
    let path = dir.join("SKILL.md");
    match guide.persist_noclobber(&path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            if inspect(&path)? == SkillStatus::Installed {
                Ok(())
            } else {
                Err(EXISTS)
            }
        }
        Err(_) => Err(IO_ERROR),
    }
}

fn install(home: &Path, client: &str) -> Result<(), &'static str> {
    let dir = directory(home, client, true)?.ok_or(IO_ERROR)?;
    publish(&dir)
}

fn update(home: &Path, client: &str, revision: String) -> Result<String, &'static str> {
    let dir = directory(home, client, false)?.ok_or(CHANGED)?;
    let path = dir.join("SKILL.md");
    let reviewed = SkillStatus::Different { revision };
    if inspect(&path)? != reviewed {
        return Err(CHANGED);
    }
    let name = format!("backup-{}", uuid::Uuid::new_v4());
    let backup = dir.join(&name);
    fs::create_dir(&backup).map_err(|_| IO_ERROR)?;
    let original = backup.join("SKILL.md.bak");
    fs::rename(&path, &original).map_err(|_| IO_ERROR)?;
    // A concurrent editor may have changed the file during the move. Keep
    // that copy and never overwrite another file that has taken its place.
    let result = match inspect(&original) {
        Ok(actual) if actual == reviewed => publish(&dir),
        _ => Err(CHANGED),
    };
    if let Err(error) = result {
        fs::hard_link(&original, &path).map_err(|_| RESTORE)?;
        return Err(error);
    }
    Ok(format!("{name}/SKILL.md.bak"))
}

fn home() -> Result<PathBuf, &'static str> {
    env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or(IO_ERROR)
}

#[tauri::command]
pub async fn agent_skill_status(client: String) -> Result<SkillStatus, String> {
    tauri::async_runtime::spawn_blocking(move || status(&home()?, &client))
        .await
        .map_err(|_| IO_ERROR)?
        .map_err(str::to_owned)
}

#[tauri::command]
pub async fn agent_install_skill(
    client: String,
    revision: Option<String>,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || match revision {
        Some(revision) => update(&home()?, &client, revision).map(Some),
        None => install(&home()?, &client).map(|()| None),
    })
    .await
    .map_err(|_| IO_ERROR)?
    .map_err(str::to_owned)
}

pub fn install_cli() -> Option<i32> {
    let mut args = env::args_os().skip(1);
    let mode = args.next()?;
    if mode == "--print-skill" {
        return Some(if io::stdout().write_all(SKILL).is_ok() {
            0
        } else {
            1
        });
    }
    if mode != "--install-skill" {
        return None;
    }
    let Some(client) = args.next().filter(|_| args.next().is_none()) else {
        eprintln!("Usage: tamiox --install-skill codex|antigravity");
        return Some(2);
    };
    match home().and_then(|path| install(&path, client.to_str().unwrap_or_default())) {
        Ok(()) => {
            println!("TamioX skill installed.");
            Some(0)
        }
        Err(error) => {
            eprintln!("{error}");
            Some(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skill_is_embedded_and_installation_is_idempotent() {
        let home = tempfile::tempdir().unwrap();
        for client in ["codex", "antigravity"] {
            install(home.path(), client).unwrap();
            install(home.path(), client).unwrap();
            let path = if client == "codex" {
                home.path().join(".codex/skills/tamiox/SKILL.md")
            } else {
                home.path().join(".gemini/config/skills/tamiox/SKILL.md")
            };
            assert_eq!(fs::read(path).unwrap(), SKILL);
        }
        assert!(
            SKILL.starts_with(b"---\nname: tamiox\n")
                || SKILL.starts_with(b"---\r\nname: tamiox\r\n")
        );
    }

    #[test]
    fn skill_status_never_installs_and_an_update_keeps_the_reviewed_file() {
        let home = tempfile::tempdir().unwrap();
        assert!(matches!(
            status(home.path(), "codex"),
            Ok(SkillStatus::Missing)
        ));
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
        install(home.path(), "codex").unwrap();
        assert!(matches!(
            status(home.path(), "codex"),
            Ok(SkillStatus::Installed)
        ));
        let dir = home.path().join(".codex/skills/tamiox");
        let file = dir.join("SKILL.md");
        fs::write(&file, "user edits").unwrap();
        let SkillStatus::Different { revision } = status(home.path(), "codex").unwrap() else {
            panic!("Expected a different revision");
        };
        fs::write(&file, "later edits").unwrap();
        assert_eq!(update(home.path(), "codex", revision), Err(CHANGED));
        assert_eq!(fs::read(&file).unwrap(), b"later edits");
        let SkillStatus::Different { revision } = status(home.path(), "codex").unwrap() else {
            panic!("Expected a different revision");
        };
        let backup = update(home.path(), "codex", revision).unwrap();
        assert_eq!(fs::read(dir.join(backup)).unwrap(), b"later edits");
        assert_eq!(fs::read(file).unwrap(), SKILL);
    }

    #[test]
    fn never_overwrites_user_edits_or_accepts_arbitrary_paths() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(install(home.path(), "../elsewhere"), Err(INVALID_CLIENT));
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
        let dir = home.path().join(".codex/skills/tamiox");
        fs::create_dir_all(&dir).unwrap();
        let guide = dir.join("SKILL.md");
        let custom = vec![b'x'; SKILL.len()];
        fs::write(&guide, &custom).unwrap();
        assert_eq!(install(home.path(), "codex"), Err(EXISTS));
        assert_eq!(fs::read(guide).unwrap(), custom);
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_redirected_directories_or_guides() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        symlink(other.path(), home.path().join(".gemini")).unwrap();
        assert_eq!(install(home.path(), "antigravity"), Err(UNSAFE_PATH));
        let dir = home.path().join(".codex/skills/tamiox");
        fs::create_dir_all(&dir).unwrap();
        symlink(other.path().join("missing"), dir.join("SKILL.md")).unwrap();
        assert_eq!(install(home.path(), "codex"), Err(UNSAFE_PATH));
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }
}
