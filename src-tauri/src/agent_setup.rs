// Both the desktop button and the copied command install the exact same guide.
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
};

const SKILL: &[u8] = include_bytes!("../../skills/tamiox/SKILL.md");
const INVALID_CLIENT: &str = "Choose Claude Code or Codex.";
const UNSAFE_PATH: &str = "The skill path contains a link or an unexpected file.";
const EXISTS: &str = "A different SKILL.md already exists. Move it aside before installing.";
const IO_ERROR: &str = "Could not install the skill. Check folder permissions and free space.";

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

fn install(home: &Path, client: &str) -> Result<(), &'static str> {
    let client_dir = match client {
        "claude" => ".claude",
        "codex" => ".codex",
        _ => return Err(INVALID_CLIENT),
    };
    let mut dir = home.to_path_buf();
    for part in [client_dir, "skills", "tamiox"] {
        dir.push(part);
        match fs::create_dir(&dir) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let info = fs::symlink_metadata(&dir).map_err(|_| IO_ERROR)?;
                if is_link(&info) || !info.is_dir() {
                    return Err(UNSAFE_PATH);
                }
            }
            Err(_) => return Err(IO_ERROR),
        }
    }
    let path = dir.join("SKILL.md");
    // Publish only a fully written file, even if the app closes during setup.
    let mut guide = tempfile::NamedTempFile::new_in(dir).map_err(|_| IO_ERROR)?;
    guide
        .write_all(SKILL)
        .and_then(|_| guide.as_file().sync_all())
        .map_err(|_| IO_ERROR)?;
    match guide.persist_noclobber(&path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            let info = fs::symlink_metadata(&path).map_err(|_| IO_ERROR)?;
            if is_link(&info) || !info.is_file() {
                return Err(UNSAFE_PATH);
            }
            // A second click is harmless, and local edits always win.
            if info.len() == SKILL.len() as u64 && fs::read(path).map_err(|_| IO_ERROR)? == SKILL {
                Ok(())
            } else {
                Err(EXISTS)
            }
        }
        Err(_) => Err(IO_ERROR),
    }
}

fn install_home(client: &str) -> Result<(), &'static str> {
    let home = env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or(IO_ERROR)?;
    install(&home, client)
}

#[tauri::command]
pub async fn agent_install_skill(client: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || install_home(&client))
        .await
        .map_err(|_| IO_ERROR)?
        .map_err(str::to_owned)
}

pub fn install_cli() -> Option<i32> {
    let mut args = env::args_os().skip(1);
    if args.next()? != "--install-skill" {
        return None;
    }
    let Some(client) = args.next().filter(|_| args.next().is_none()) else {
        eprintln!("Usage: tamiox --install-skill claude|codex");
        return Some(2);
    };
    match install_home(client.to_str().unwrap_or_default()) {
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
        for client in ["claude", "codex"] {
            install(home.path(), client).unwrap();
            install(home.path(), client).unwrap();
            let path = home
                .path()
                .join(format!(".{client}/skills/tamiox/SKILL.md"));
            assert_eq!(fs::read(path).unwrap(), SKILL);
        }
        assert!(
            SKILL.starts_with(b"---\nname: tamiox\n")
                || SKILL.starts_with(b"---\r\nname: tamiox\r\n")
        );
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
        symlink(other.path(), home.path().join(".claude")).unwrap();
        assert_eq!(install(home.path(), "claude"), Err(UNSAFE_PATH));
        let dir = home.path().join(".codex/skills/tamiox");
        fs::create_dir_all(&dir).unwrap();
        symlink(other.path().join("missing"), dir.join("SKILL.md")).unwrap();
        assert_eq!(install(home.path(), "codex"), Err(UNSAFE_PATH));
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }
}
