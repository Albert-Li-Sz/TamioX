use super::{name_of, parent, permissions, safe_name, Entry, EntryId};
use anyhow::{ensure, Result};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, MoveFileExW,
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
};

pub(super) fn case_sensitive(_: &Path) -> Option<bool> {
    Some(false)
}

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

fn file_id(file: &File) -> io::Result<EntryId> {
    // NTFS can give a newly published file the creation time of the file
    // just moved to backup. ReFS can also require all 128 bits of the ID.
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the handle stays open and the output buffer has the requested layout and size.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } != 0
    {
        return Ok(EntryId::Windows(
            info.VolumeSerialNumber,
            info.FileId.Identifier,
        ));
    }
    // Some volumes implement only the older file index query.
    let mut legacy = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle and its matching output buffer remain live for this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut legacy) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(legacy.nFileIndexHigh) << 32) | u64::from(legacy.nFileIndexLow);
    Ok(EntryId::LegacyWindows(legacy.dwVolumeSerialNumber, index))
}

fn attributes(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn checked_entry(name: &str, file: &File) -> io::Result<Entry> {
    Ok(entry(name, &file.metadata()?, file_id(file)?))
}

fn entry(name: &str, m: &Metadata, id: EntryId) -> Entry {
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
        modified: Some((m.last_write_time() / 10_000_000) as i64 - 11_644_473_600),
        hidden: name.starts_with('.') || m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0,
        unavailable: None,
        permissions: format!(
            "≈{}",
            permissions(if dir { access | 0o111 } else { access }, dir, link)
        ),
        unix_mode: None,
        stamp: (id, m.last_write_time()),
    }
}

pub(super) fn lookup(path: &Path) -> Result<Option<Entry>> {
    check_dir(parent(path)?)?;
    match attributes(path) {
        Ok(file) => Ok(Some(checked_entry(name_of(path)?, &file)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// System files at a drive root can return a sharing violation or an
// unsupported file ID even when the directory itself can be enumerated.
// Listing those rows read-only is safe. Copies must still fail closed.
fn listed_entry(name: &str, result: io::Result<Entry>, strict: bool) -> Result<Option<Entry>> {
    match result {
        Ok(entry) => Ok(Some(entry)),
        Err(e) if strict => Err(e.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Entry::unavailable(name, "File attributes unavailable", false).map(Some),
    }
}

#[test]
fn system_files_with_unavailable_attributes_do_not_block_navigation() {
    for code in [5, 32, 33, 50] {
        let inaccessible = || Err(io::Error::from_raw_os_error(code));
        let entry = listed_entry("system", inaccessible(), false)
            .unwrap()
            .unwrap();
        assert!(entry.unavailable.is_some());
        assert!(listed_entry("system", inaccessible(), true).is_err());
    }
}

pub(super) fn contents(path: &Path, strict: bool) -> Result<Vec<Entry>> {
    check_dir(path)?;
    let mut items = Vec::new();
    for item in fs::read_dir(path)? {
        let item = item?;
        let file = item.path();
        let Ok(name) = name_of(&file) else {
            items.push(Entry::undecodable(
                item.file_name().as_encoded_bytes(),
                strict,
            )?);
            continue;
        };
        if safe_name(name).is_err() {
            items.push(Entry::unavailable(
                name,
                "Invalid Windows filename",
                strict,
            )?);
            continue;
        }
        // Use a metadata-only handle without following reparse points. The
        // file ID is needed to detect a replacement after confirmation.
        let result = attributes(&file).and_then(|handle| checked_entry(name, &handle));
        if let Some(entry) = listed_entry(name, result, strict)? {
            items.push(entry);
        }
    }
    Ok(items)
}

pub(super) fn mkdir(path: &Path, _mode: u32) -> Result<()> {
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
        &checked_entry(&expected.name, &file)? == expected,
        "Source changed"
    );
    Ok(file)
}

pub(super) fn resume_writer(path: &Path, expected: &Entry) -> Result<File> {
    check_dir(parent(path)?)?;
    let file = OpenOptions::new()
        .append(true)
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the handle throughout the call and info is writable.
    ensure!(
        unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } != 0
            && info.nNumberOfLinks == 1,
        "Source changed"
    );
    ensure!(
        &checked_entry(&expected.name, &file)? == expected,
        "Source changed"
    );
    Ok(file)
}

pub(super) fn writer(path: &Path) -> Result<File> {
    check_dir(parent(path)?)?;
    Ok(File::create_new(path)?)
}
