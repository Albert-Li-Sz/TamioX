use crate::{
    blocking,
    session::{self, Event, Jobs},
    snapshot, Reply,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use ssh2::{OpenFlags, OpenType, Sftp};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Instant, UNIX_EPOCH},
};
use tauri::{ipc::Channel, AppHandle, Manager};

#[derive(Deserialize, Clone)]
pub struct Location {
    host: Option<String>,
    path: String,
}
#[derive(Serialize)]
struct Entry {
    name: String,
    dir: bool,
    link: bool,
    size: u64,
    modified: u64,
}
#[derive(Serialize)]
pub struct Listing {
    path: String,
    parent: Option<String>,
    entries: Vec<Entry>,
}

struct Pane {
    remote: Option<Sftp>,
    path: PathBuf,
}
fn name_of(path: &Path) -> Result<String> {
    Ok(path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Unsupported filename")?
        .to_owned())
}
fn safe_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', '\0']),
        "Invalid filename"
    );
    #[cfg(windows)]
    {
        let stem = name
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        let reserved_port = ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        ensure!(
            !name.contains([':', '*', '?', '"', '<', '>', '|'])
                && !name.chars().any(char::is_control)
                && !name.ends_with([' ', '.'])
                && !matches!(
                    stem.as_str(),
                    "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
                )
                && !reserved_port,
            "Invalid Windows filename"
        );
    }
    Ok(())
}
impl Pane {
    fn open(app: &AppHandle, location: Location) -> Result<Self> {
        if let Some(id) = location.host {
            let login = snapshot(app)?.login(&id)?;
            let sftp = login.connect()?.sftp()?;
            let path = if !location.path.is_empty() {
                &location.path
            } else if login.host.folder.is_empty() {
                "."
            } else {
                &login.host.folder
            };
            let path = sftp.realpath(Path::new(path))?;
            Ok(Self {
                remote: Some(sftp),
                path,
            })
        } else {
            let path = if location.path.is_empty() {
                app.path().home_dir()?
            } else {
                PathBuf::from(location.path)
            };
            ensure!(path.is_absolute(), "Enter an absolute path");
            Ok(Self {
                remote: None,
                path: fs::canonicalize(path)?,
            })
        }
    }
    fn display(&self, path: &Path) -> String {
        let text = path.to_string_lossy().to_string();
        if self.remote.is_some() {
            text.replace('\\', "/")
        } else {
            #[cfg(windows)]
            if let Some(path) = text.strip_prefix(r"\\?\") {
                if let Some(share) = path.strip_prefix(r"UNC\") {
                    return format!(r"\\{share}");
                }
                if path.as_bytes().get(1) == Some(&b':') {
                    return path.to_owned();
                }
            }
            text
        }
    }
    fn entry(&self, path: &Path) -> Result<Entry> {
        let name = name_of(path)?;
        if let Some(s) = &self.remote {
            let m = s.lstat(path)?;
            ensure!(
                m.is_dir() || m.is_file() || m.file_type().is_symlink(),
                "Special file"
            );
            Ok(Entry {
                name,
                dir: m.is_dir(),
                link: m.file_type().is_symlink(),
                size: m.size.unwrap_or(0),
                modified: m.mtime.unwrap_or(0),
            })
        } else {
            let m = fs::symlink_metadata(path)?;
            ensure!(m.is_dir() || m.is_file() || m.is_symlink(), "Special file");
            Ok(Entry {
                name,
                dir: m.is_dir(),
                link: m.is_symlink(),
                size: m.len(),
                modified: m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            })
        }
    }
    fn contents(&self, path: &Path) -> Result<Vec<Entry>> {
        if let Some(s) = &self.remote {
            let mut entries = vec![];
            for (file, stat) in s.readdir(path)? {
                if !(stat.is_dir() || stat.is_file() || stat.file_type().is_symlink()) {
                    continue;
                }
                let name = name_of(&file)?;
                entries.push(Entry {
                    name,
                    dir: stat.is_dir(),
                    link: stat.file_type().is_symlink(),
                    size: stat.size.unwrap_or(0),
                    modified: stat.mtime.unwrap_or(0),
                });
            }
            Ok(entries)
        } else {
            let mut entries = Vec::new();
            for item in fs::read_dir(path)? {
                let item = item?;
                let kind = item.file_type()?;
                // A Unix socket in a folder must not make the entire folder unreadable.
                if kind.is_dir() || kind.is_file() || kind.is_symlink() {
                    entries.push(self.entry(&item.path())?);
                }
            }
            Ok(entries)
        }
    }
    fn mkdir(&self, path: &Path) -> Result<()> {
        if let Some(s) = &self.remote {
            s.mkdir(path, 0o700)?
        } else {
            fs::create_dir(path)?
        }
        Ok(())
    }
    fn remove(&self, path: &Path, dir: bool) -> Result<()> {
        match (&self.remote, dir) {
            (Some(s), true) => s.rmdir(path)?,
            (Some(s), false) => s.unlink(path)?,
            (None, true) => fs::remove_dir(path)?,
            (None, false) => fs::remove_file(path)?,
        }
        Ok(())
    }
    fn copy(
        &self,
        to: &Self,
        file: &Path,
        target: &Path,
        depth: usize,
        progress: &mut impl FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        ensure!(depth < 64, "Too many nested folders");
        progress(0)?;
        let entry = self.entry(file)?;
        ensure!(!entry.link, "Symbolic links cannot be transferred");
        if entry.dir {
            let children = self.contents(file)?;
            to.mkdir(target)?;
            for child in children {
                safe_name(&child.name)?;
                self.copy(
                    to,
                    &file.join(&child.name),
                    &target.join(&child.name),
                    depth + 1,
                    progress,
                )?;
            }
            return Ok(());
        }
        let mut source: Box<dyn Read> = match &self.remote {
            Some(s) => Box::new(s.open(file)?),
            None => Box::new(fs::File::open(file)?),
        };
        // Only clean up a partial file that this transfer created.
        let mut sink: Box<dyn Write> = match &to.remote {
            Some(s) => Box::new(s.open_mode(
                target,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUSIVE,
                0o600,
                OpenType::File,
            )?),
            None => Box::new(fs::File::create_new(target)?),
        };
        let result = (|| -> Result<()> {
            let mut buf = vec![0; 65536];
            loop {
                let n = source.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sink.write_all(&buf[..n])?;
                progress(n as u64)?;
            }
            sink.flush()?;
            Ok(())
        })();
        drop(sink);
        if result.is_err() {
            let _ = to.remove(target, false);
        }
        result
    }
}
#[tauri::command]
pub async fn browse(
    app: AppHandle,
    location: Location,
    action: Option<String>,
    name: Option<String>,
    new_name: Option<String>,
) -> Reply<Listing> {
    blocking(move || {
        let pane = Pane::open(&app, location)?;
        if let Some(action) = action {
            let name = name.context("Missing filename")?;
            safe_name(&name)?;
            let path = pane.path.join(name);
            match action.as_str() {
                "mkdir" => pane.mkdir(&path)?,
                "remove" => pane.remove(&path, pane.entry(&path)?.dir)?,
                "rename" => {
                    let new_name = new_name.context("Enter a new name")?;
                    safe_name(&new_name)?;
                    let target = pane.path.join(new_name);
                    if let Some(s) = &pane.remote {
                        s.rename(&path, &target, Some(ssh2::RenameFlags::empty()))?
                    } else {
                        ensure!(fs::symlink_metadata(&target).is_err(), "Destination exists");
                        fs::rename(path, target)?
                    }
                }
                _ => anyhow::bail!("Unknown file action"),
            }
        }
        let mut entries = pane.contents(&pane.path)?;
        entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
        Ok(Listing {
            path: pane.display(&pane.path),
            parent: pane.path.parent().map(|p| pane.display(p)),
            entries,
        })
    })
    .await
}
#[tauri::command]
pub fn transfer(
    app: AppHandle,
    id: String,
    from: Location,
    to: Location,
    name: String,
    events: Channel<Event>,
) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            safe_name(&name)?;
            let same = from.host == to.host;
            let src = Pane::open(&app, from)?;
            let dst = Pane::open(&app, to)?;
            let file = src.path.join(&name);
            let target = dst.path.join(&name);
            ensure!(
                !same || !target.starts_with(&file),
                "Cannot copy into itself"
            );
            let mut total = 0;
            let mut last = Instant::now();
            src.copy(&dst, &file, &target, 0, &mut |n| {
                ensure!(!session::stopped(rx), "Cancelled");
                total += n;
                if last.elapsed().as_millis() >= 100 {
                    events.send(Event::Progress(total))?;
                    last = Instant::now();
                }
                Ok(())
            })?;
            events.send(Event::Progress(total))?;
            Ok(())
        })
        .map_err(crate::message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_never_tramples_files() {
        assert!(safe_name("../etc").is_err());
        assert!(safe_name("..\\etc").is_err());
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        let a = path.join("a");
        let b = path.join("b");
        let pane = Pane {
            path: path.clone(),
            remote: None,
        };
        fs::write(&a, b"test").unwrap();
        #[cfg(unix)]
        {
            let _socket = std::os::unix::net::UnixListener::bind(path.join("socket")).unwrap();
            assert_eq!(pane.contents(&path).unwrap().len(), 1);
        }
        assert!(pane
            .copy(&pane, &a, &b, 0, &mut |n| {
                ensure!(n == 0, "Cancelled");
                Ok(())
            })
            .is_err());
        assert!(!b.exists());
        pane.copy(&pane, &a, &b, 0, &mut |_| Ok(())).unwrap();
        fs::write(&a, b"new").unwrap();
        assert!(pane.copy(&pane, &a, &b, 0, &mut |_| Ok(())).is_err());
        assert_eq!(fs::read(&b).unwrap(), b"test");
        fs::remove_dir_all(path).unwrap();
    }
}
