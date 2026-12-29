use super::{name_of, parent, permissions, safe_name, Entry};
use anyhow::{ensure, Result};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
};

// Check pasted paths before even asking for metadata. UNC and device paths can
// contact network services, and a colon below the drive can name a file stream.
pub(crate) fn validate_drop(path: &Path) -> Result<()> {
    let text = path.to_str().unwrap_or_default();
    let bytes = text.as_bytes();
    ensure!(
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'/' | b'\\'),
        "Expected a local drive path"
    );
    for part in text[3..].split(['/', '\\']).filter(|part| !part.is_empty()) {
        safe_name(part)?;
    }
    Ok(())
}

fn check_dir(path: &Path) -> Result<()> {
    ensure!(path.canonicalize()? == path, "Folder changed");
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Folder changed"
    );
    Ok(())
}

fn entry(name: &str, m: &Metadata) -> Entry {
    let link = m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let dir = m.is_dir() && !link;
    let access = if m.permissions().readonly() {
        0o444
    } else {
        0o666
    };
    Entry {
        name: name.to_owned(),
        dir,
        link,
        size: m.len(),
        modified: m.last_write_time().saturating_sub(116444736000000000) / 10000000,
        hidden: name.starts_with('.') || m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0,
        permissions: permissions(if dir { access | 0o111 } else { access }, dir, link),
        stamp: (u128::from(m.creation_time()), m.last_write_time()),
    }
}

pub(super) fn lookup(path: &Path) -> Result<Option<Entry>> {
    check_dir(parent(path)?)?;
    match path.symlink_metadata() {
        Ok(m) => Ok(Some(entry(name_of(path)?, &m))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn contents(path: &Path, strict: bool) -> Result<Vec<Entry>> {
    check_dir(path)?;
    let mut items = Vec::new();
    for item in fs::read_dir(path)? {
        let item = item?;
        let file = item.path();
        let Ok(name) = name_of(&file) else {
            ensure!(!strict, "Unsupported filename");
            continue;
        };
        if safe_name(name).is_err() {
            ensure!(!strict, "Invalid filename");
            continue;
        }
        match item.metadata() {
            Ok(m) => items.push(entry(name, &m)),
            Err(e) if !strict && e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(items)
}

pub(super) fn mkdir(path: &Path) -> Result<()> {
    check_dir(parent(path)?)?;
    fs::create_dir(path)?;
    Ok(())
}

pub(super) fn rename(source: &Path, target: &Path) -> Result<()> {
    check_dir(parent(source)?)?;
    check_dir(parent(target)?)?;
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let source = wide(source);
    let target = wide(target);
    // Both paths are live NUL-terminated UTF-16 strings. Zero flags disallow
    // replacing an existing destination or copying across volumes.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

pub(super) fn remove(path: &Path, dir: bool) -> Result<()> {
    check_dir(parent(path)?)?;
    if dir {
        fs::remove_dir(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(super) fn reader(path: &Path, expected: &Entry) -> Result<File> {
    check_dir(parent(path)?)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    ensure!(
        &entry(&expected.name, &file.metadata()?) == expected,
        "Source changed"
    );
    Ok(file)
}

pub(super) fn writer(path: &Path) -> Result<File> {
    check_dir(parent(path)?)?;
    Ok(File::create_new(path)?)
}
