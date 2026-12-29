use super::{name_of, parent, permissions, safe_name, Entry, EntryId};
use anyhow::{ensure, Context, Result};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, Stat},
    io::Errno,
};
use std::{fs::File, path::Path};

// Resolve every parent without following symlinks and keep its descriptor
// through the operation. A check by pathname alone races a directory swap.
fn directory(path: &Path) -> Result<OwnedFd> {
    ensure!(path.is_absolute(), "Enter an absolute path");
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::RDONLY;
    #[cfg(target_os = "macos")]
    {
        Ok(fs::open(path, flags | OFlags::NOFOLLOW_ANY, Mode::empty())?)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let flags = flags | OFlags::NOFOLLOW;
        let mut dir = fs::open("/", flags, Mode::empty())?;
        for part in path.strip_prefix("/")?.components() {
            ensure!(
                matches!(part, std::path::Component::Normal(_)),
                "Invalid folder"
            );
            dir = fs::openat(&dir, part.as_os_str(), flags, Mode::empty())?;
        }
        Ok(dir)
    }
}

fn entry(name: &str, stat: Stat) -> Option<Entry> {
    let kind = FileType::from_raw_mode(stat.st_mode);
    let dir = kind == FileType::Directory;
    let link = kind == FileType::Symlink;
    if !(dir || link || kind == FileType::RegularFile) {
        return None;
    }
    let hidden = name.starts_with('.');
    #[cfg(target_os = "macos")]
    let hidden = hidden || stat.st_flags & libc::UF_HIDDEN != 0;
    #[cfg(target_os = "macos")]
    let mode = u32::from(stat.st_mode);
    #[cfg(not(target_os = "macos"))]
    let mode = stat.st_mode;
    Some(Entry {
        name: name.to_owned(),
        dir,
        link,
        size: stat.st_size.max(0) as u64,
        modified: stat.st_mtime.max(0) as u64,
        hidden,
        permissions: permissions(mode, dir, link),
        stamp: (
            EntryId::Unix(((stat.st_dev as u128) << 64) | u128::from(stat.st_ino)),
            u64::from(stat.st_mtime_nsec as u32),
        ),
    })
}

pub(super) fn lookup(path: &Path) -> Result<Option<Entry>> {
    let dir = directory(parent(path)?)?;
    let name = name_of(path)?;
    match fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(entry(name, stat).context("Special file")?)),
        Err(Errno::NOENT) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn contents(path: &Path, strict: bool) -> Result<Vec<Entry>> {
    let dir = directory(path)?;
    let mut items = Vec::new();
    for item in Dir::read_from(&dir)? {
        let item = item?;
        let Ok(name) = item.file_name().to_str() else {
            ensure!(!strict, "Unsupported filename");
            continue;
        };
        if matches!(name, "." | "..") {
            continue;
        }
        if safe_name(name).is_err() {
            ensure!(!strict, "Invalid filename");
            continue;
        }
        let stat = match fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT | Errno::ACCESS) if !strict => continue,
            Err(e) => return Err(e.into()),
        };
        if let Some(item) = entry(name, stat) {
            items.push(item);
        } else {
            ensure!(!strict, "Special file");
        }
    }
    Ok(items)
}

pub(super) fn mkdir(path: &Path) -> Result<()> {
    fs::mkdirat(directory(parent(path)?)?, name_of(path)?, Mode::RWXU)?;
    Ok(())
}

pub(super) fn rename(source: &Path, target: &Path) -> Result<()> {
    fs::renameat_with(
        directory(parent(source)?)?,
        name_of(source)?,
        directory(parent(target)?)?,
        name_of(target)?,
        RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

pub(super) fn remove(path: &Path, dir: bool) -> Result<()> {
    let flags = if dir {
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    fs::unlinkat(directory(parent(path)?)?, name_of(path)?, flags)?;
    Ok(())
}

pub(super) fn reader(path: &Path, expected: &Entry) -> Result<File> {
    let fd = fs::openat(
        directory(parent(path)?)?,
        name_of(path)?,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    ensure!(
        entry(&expected.name, fs::fstat(&fd)?).as_ref() == Some(expected),
        "Source changed"
    );
    Ok(fd.into())
}

pub(super) fn writer(path: &Path) -> Result<File> {
    let fd = fs::openat(
        directory(parent(path)?)?,
        name_of(path)?,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?;
    Ok(fd.into())
}
