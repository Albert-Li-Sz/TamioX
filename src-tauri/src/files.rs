use crate::store::{Credential, Host, Protocol};
use crate::{
    blocking, file_backends,
    session::{self, Event, Jobs},
    snapshot, Reply,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ssh2::{ErrorCode, FileStat};
mod sftp;
use sftp::Sftp;
pub(crate) mod sudo;
use std::{
    collections::{hash_map::DefaultHasher, HashMap, HashSet},
    hash::{Hash, Hasher},
    io::{Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{ipc::Channel, AppHandle, Manager};
mod access;
use access::{Binding, Remote, Target};

#[cfg(unix)]
#[path = "files/unix.rs"]
mod local;
#[cfg(windows)]
#[path = "files/windows.rs"]
mod local;
#[cfg(windows)]
pub(crate) use local::validate_drop;
pub(crate) mod transfer;
pub use transfer::Collision;
use transfer::Pulse;
#[cfg(test)]
mod tests;

#[derive(Deserialize, Serialize, Clone)]
pub struct Location {
    // Local requires explicit null. A missing server field must never turn a
    // remote delete into a local operation on a similarly named path.
    #[serde(deserialize_with = "Option::deserialize")]
    host: Option<String>,
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol: Option<Protocol>,
    #[serde(skip_serializing_if = "Option::is_none")]
    binding: Option<Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sudo: Option<String>,
}

// A local file's identity must survive a rename, including when it takes
// the place of another file. SFTP v3 only supplies owner and group IDs.
#[derive(Hash, PartialEq, Clone)]
enum EntryId {
    #[cfg(unix)]
    Unix(u128),
    #[cfg(windows)]
    Windows(u64, [u8; 16]),
    #[cfg(windows)]
    LegacyWindows(u32, u64),
    Unavailable,
    RemoteOwner(u32),
}

#[derive(PartialEq, Clone)]
struct Entry {
    name: String,
    dir: bool,
    link: bool,
    size: u64,
    modified: Option<i64>,
    permissions: String,
    // Windows synthesizes the displayed permissions from a read-only flag.
    // Never use that approximation as an upload mode.
    unix_mode: Option<u32>,
    hidden: bool,
    unavailable: Option<&'static str>,
    // Subsecond timestamps and file identity catch replacements during a copy.
    stamp: (EntryId, u64),
}

impl Serialize for Entry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut row =
            serializer.serialize_struct("Entry", 8 + usize::from(self.unavailable.is_some()))?;
        row.serialize_field("name", &self.name)?;
        row.serialize_field("dir", &self.dir)?;
        row.serialize_field("link", &self.link)?;
        row.serialize_field("size", &self.size)?;
        row.serialize_field("modified", &self.modified)?;
        row.serialize_field("permissions", &self.permissions)?;
        row.serialize_field("hidden", &self.hidden)?;
        row.serialize_field("version", &self.version())?;
        if let Some(reason) = self.unavailable {
            row.serialize_field("unavailable", reason)?;
        }
        row.end()
    }
}

impl Entry {
    // Compare the listing with a fresh lookup when the worker starts. This
    // revision never grants access. SFTP v3 has no inode or subsecond times.
    fn version(&self) -> String {
        let mut state = DefaultHasher::new();
        // On a case-insensitive volume the spelling supplied to lookup may
        // differ from the directory entry even though the file ID matches.
        if matches!(self.stamp.0, EntryId::RemoteOwner(_)) {
            self.name.hash(&mut state);
        }
        (
            &self.stamp,
            self.dir,
            self.link,
            self.size,
            self.modified,
            &self.permissions,
        )
            .hash(&mut state);
        format!("{:016x}", state.finish())
    }

    // An incomplete listing can look like a successful empty directory. Keep
    // unsupported rows visible, but never use them in recursive operations.
    fn unavailable(name: &str, reason: &'static str, strict: bool) -> Result<Self> {
        ensure!(!strict, "{reason}\n{name}");
        Ok(Self {
            name: name.to_owned(),
            hidden: name.starts_with('.'),
            dir: false,
            link: false,
            size: 0,
            modified: None,
            permissions: String::new(),
            unix_mode: None,
            unavailable: Some(reason),
            stamp: (EntryId::Unavailable, 0),
        })
    }

    fn undecodable(bytes: &[u8], strict: bool) -> Result<Self> {
        // '/' cannot appear in a real leaf. A lossy replacement string could
        // otherwise alias another, fully addressable file in this directory.
        let name = format!("[bytes/{}]", bytes.escape_ascii());
        let mut entry = Self::unavailable(&name, "Unsupported filename encoding", strict)?;
        entry.hidden = bytes.starts_with(b".");
        Ok(entry)
    }
}

#[derive(Deserialize)]
pub struct Confirmation {
    source: String,
    target: Option<String>,
}

impl Confirmation {
    fn check(&self, source: &Entry, target: Option<&Entry>, collision: Collision) -> Result<()> {
        ensure!(
            self.source == source.version(),
            "Source changed, refresh and try again"
        );
        if matches!(collision, Collision::Merge | Collision::Replace) {
            ensure!(
                target.is_some_and(|item| self.target.as_ref() == Some(&item.version())),
                "Destination changed, refresh and try again"
            );
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Listing {
    path: String,
    parent: Option<String>,
    entries: Vec<Entry>,
    #[serde(rename = "caseSensitive", skip_serializing_if = "Option::is_none")]
    case_sensitive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    binding: Option<Binding>,
}

#[derive(Serialize)]
pub struct Source {
    from: Location,
    entry: Entry,
}

struct Pane {
    remote: Option<Arc<Sftp>>,
    path: PathBuf,
}

fn name_of(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|n| n.to_str())
        .context("Unsupported filename")
}

fn safe_remote_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\0']),
        "Invalid filename"
    );
    // ssh2 on Windows maps backslashes to '/' and Path::join can discard
    // the parent for drive-prefixed names. Keep those rows read-only.
    #[cfg(windows)]
    ensure!(
        !name.contains('\\')
            && !Path::new(name).has_root()
            && matches!(
                Path::new(name).components().next(),
                Some(std::path::Component::Normal(_))
            ),
        "Unsupported remote filename"
    );
    Ok(())
}

pub(crate) fn safe_name(name: &str) -> Result<()> {
    safe_remote_name(name)?;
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

fn permissions(mode: u32, dir: bool, link: bool) -> String {
    let mut text = String::with_capacity(10);
    text.push(if link {
        'l'
    } else if dir {
        'd'
    } else {
        '-'
    });
    for (i, mark) in "rwxrwxrwx".chars().enumerate() {
        let set = mode & (0o400 >> i) != 0;
        let special = match i {
            2 if mode & 0o4000 != 0 => Some('s'),
            5 if mode & 0o2000 != 0 => Some('s'),
            8 if mode & 0o1000 != 0 => Some('t'),
            _ => None,
        };
        text.push(match special {
            Some(c) if set => c,
            Some(c) => c.to_ascii_uppercase(),
            None if set => mark,
            None => '-',
        });
    }
    text
}

fn remote_entry(name: &str, m: &FileStat) -> Option<Entry> {
    let link = m.file_type().is_symlink();
    let dir = m.is_dir();
    if !(dir || link || m.is_file()) {
        return None;
    }
    Some(Entry {
        name: name.to_owned(),
        dir,
        link,
        size: m.size.unwrap_or(0),
        modified: m.mtime.and_then(|time| time.try_into().ok()),
        permissions: permissions(m.perm.unwrap_or_default(), dir, link),
        unix_mode: m.perm.map(|mode| mode & 0o777),
        unavailable: None,
        hidden: name.starts_with('.'),
        stamp: (
            EntryId::RemoteOwner(m.uid.unwrap_or_default()),
            u64::from(m.gid.unwrap_or_default()),
        ),
    })
}

fn generic_entry(item: file_backends::Entry) -> Entry {
    let mut state = DefaultHasher::new();
    item.name.hash(&mut state);
    item.size.hash(&mut state);
    item.modified.hash(&mut state);
    item.mode.hash(&mut state);
    Entry {
        name: item.name.clone(),
        dir: item.dir,
        link: item.link,
        size: item.size,
        modified: item.modified,
        permissions: item
            .mode
            .map(|mode| permissions(mode, item.dir, item.link))
            .unwrap_or_default(),
        unix_mode: item.mode.map(|mode| mode & 0o777),
        unavailable: None,
        hidden: item.name.starts_with('.'),
        stamp: (EntryId::RemoteOwner(state.finish() as u32), item.size),
    }
}

fn generic_path(path: &str) -> Result<PathBuf> {
    let path = if path.is_empty() { "/" } else { path };
    ensure!(
        !path.contains('\0') && !path.contains('\\'),
        "Unsupported remote filename"
    );
    let path = PathBuf::from(path);
    ensure!(path.is_absolute(), "Enter an absolute remote folder");
    for component in path.components() {
        ensure!(
            !matches!(component, std::path::Component::ParentDir),
            "Invalid remote folder"
        );
    }
    Ok(path)
}

fn generic_listing(
    client: &file_backends::Client,
    location: &Location,
    action: Option<&str>,
    name: Option<&str>,
    new_name: Option<&str>,
    names: Option<&[String]>,
) -> Result<Listing> {
    let path = generic_path(&location.path)?;
    if let Some(action) = action {
        let selected = names
            .filter(|items| !items.is_empty())
            .map(|items| items.to_vec())
            .unwrap_or_else(|| name.map(|value| vec![value.to_owned()]).unwrap_or_default());
        match action {
            "remove" => {
                ensure!(!selected.is_empty(), "Missing filename");
                for item in selected {
                    safe_remote_name(&item)?;
                    let child = path.join(&item);
                    let entry = client.stat(&child)?;
                    client.remove(&child, entry.dir)?;
                }
            }
            "mkdir" => {
                let item = name.context("Missing filename")?;
                safe_remote_name(item)?;
                client.mkdir(&path.join(item))?;
            }
            "rename" => {
                let source = name.context("Missing filename")?;
                let target = new_name.context("Enter a new name")?;
                safe_remote_name(source)?;
                safe_remote_name(target)?;
                if source != target {
                    client.rename(&path.join(source), &path.join(target))?;
                }
            }
            _ => bail!("Unknown file action"),
        }
    }
    let entries = client
        .list(&path)?
        .into_iter()
        .filter_map(|item| {
            safe_remote_name(&item.name)
                .ok()
                .map(|_| generic_entry(item))
        })
        .collect();
    Ok(Listing {
        path: path.to_string_lossy().replace('\\', "/"),
        parent: path
            .parent()
            .map(|parent| parent.to_string_lossy().replace('\\', "/")),
        entries,
        case_sensitive: None,
        binding: None,
    })
}

// Generic backends expose the same safe path contract as SFTP, but they do
// not fit the SFTP-specific transactional pane implementation below. Keep a
// bounded direct path for FTP, WebDAV and NFS so uploads and downloads still
// work without weakening the existing SSH transfer guarantees.
const GENERIC_TRANSFER_LIMIT: u64 = 256 * 1024 * 1024;

enum GenericPane {
    Local {
        path: PathBuf,
    },
    Remote {
        client: file_backends::Shared,
        path: PathBuf,
    },
}

struct ReplacementTarget<'a> {
    entry: &'a Entry,
    digest: Option<[u8; 32]>,
}

impl GenericPane {
    // Two in-place writes can share a file ID, size and modification time.
    // Read only local files selected for replacement, never an entire listing.
    fn review_replacement<'a>(
        &self,
        path: &Path,
        entry: &'a Entry,
    ) -> Result<ReplacementTarget<'a>> {
        let digest = if matches!(self, Self::Local { .. }) && !entry.dir && !entry.link {
            use std::io::Read;

            let mut file = local::reader(path, entry)?;
            let mut hash = Sha256::new();
            let mut buffer = [0u8; 64 * 1024];
            let mut remaining = entry.size;
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(count as u64)
                    .context("Destination changed, refresh and try again")?;
                hash.update(&buffer[..count]);
            }
            ensure!(remaining == 0, "Destination changed, refresh and try again");
            Some(hash.finalize().into())
        } else {
            None
        };
        Ok(ReplacementTarget { entry, digest })
    }

    fn path(&self) -> &Path {
        match self {
            Self::Local { path } | Self::Remote { path, .. } => path,
        }
    }

    fn remote(&self) -> Option<&file_backends::Shared> {
        match self {
            Self::Remote { client, .. } => Some(client),
            Self::Local { .. } => None,
        }
    }

    fn entry(&self, path: &Path) -> Result<Entry> {
        match self {
            Self::Local { .. } => local::lookup(path)?.context("File no longer exists"),
            Self::Remote { client, .. } => Ok(generic_entry(client.stat(path)?)),
        }
    }

    fn lookup(&self, path: &Path) -> Result<Option<Entry>> {
        match self {
            Self::Local { .. } => local::lookup(path),
            Self::Remote { client, .. } => {
                client
                    .stat(path)
                    .map(generic_entry)
                    .map(Some)
                    .or_else(|error| {
                        let text = error.to_string().to_ascii_lowercase();
                        if text.contains("not found") || text.contains("no such") {
                            Ok(None)
                        } else {
                            Err(error)
                        }
                    })
            }
        }
    }

    fn contents(&self, path: &Path) -> Result<Vec<Entry>> {
        match self {
            Self::Local { .. } => local::contents(path, true),
            Self::Remote { client, .. } => client
                .list(path)
                .map(|items| items.into_iter().map(generic_entry).collect()),
        }
    }

    fn mkdir(&self, path: &Path) -> Result<()> {
        match self {
            Self::Local { .. } => local::mkdir(path, 0o700),
            Self::Remote { client, .. } => client.mkdir(path),
        }
    }

    fn rename(&self, source: &Path, target: &Path) -> Result<()> {
        match self {
            Self::Local { .. } => local::rename(source, target),
            Self::Remote { client, .. } => client.rename(source, target),
        }
    }

    fn remove_leaf(&self, path: &Path, dir: bool) -> Result<()> {
        match self {
            Self::Local { .. } => local::remove(path, dir),
            Self::Remote { client, .. } => client.remove(path, dir),
        }
    }
}

fn generic_remove_tree(side: &GenericPane, path: &Path, entry: &Entry) -> Result<()> {
    if entry.dir {
        for child in side.contents(path)? {
            generic_remove_tree(side, &path.join(&child.name), &child)?;
        }
    }
    side.remove_leaf(path, entry.dir)
}

fn generic_temporary_sibling(side: &GenericPane, target: &Path, suffix: &str) -> Result<PathBuf> {
    let parent = target
        .parent()
        .context("Destination has no parent folder")?;
    for _ in 0..8 {
        let name = format!(".tamiox-{}-{suffix}", uuid::Uuid::new_v4());
        let path = parent.join(name);
        if side.lookup(&path)?.is_none() {
            return Ok(path);
        }
    }
    bail!("Could not reserve a temporary destination")
}

fn cleanup_generic_path(side: &GenericPane, path: &Path) {
    if let Ok(Some(entry)) = side.lookup(path) {
        let _ = generic_remove_tree(side, path, &entry);
    }
}

fn generic_replace_tree(
    from: &GenericPane,
    to: &GenericPane,
    source: &Path,
    target: &Path,
    entry: &Entry,
    expected_target: ReplacementTarget<'_>,
    report: &mut dyn for<'a> FnMut(Pulse<'a>) -> Result<()>,
) -> Result<()> {
    let staging = generic_temporary_sibling(to, target, "staging")?;
    to.mkdir(&staging)?;
    let staged_item = staging.join("content");
    if let Err(error) = generic_copy_tree(from, to, source, &staged_item, entry, report) {
        cleanup_generic_path(to, &staging);
        return Err(error);
    }
    match from.entry(source) {
        Ok(current) if current == *entry => {}
        Ok(_) => {
            cleanup_generic_path(to, &staging);
            bail!("Source changed during transfer");
        }
        Err(error) => {
            cleanup_generic_path(to, &staging);
            return Err(error);
        }
    }
    install_replacement(to, &staging, &staged_item, target, expected_target)
}

fn generic_replace_rename(
    side: &GenericPane,
    source: &Path,
    target: &Path,
    expected_target: ReplacementTarget<'_>,
) -> Result<()> {
    let staging = generic_temporary_sibling(side, target, "staging")?;
    side.mkdir(&staging)?;
    install_replacement(side, &staging, source, target, expected_target)
}

fn install_replacement(
    side: &GenericPane,
    staging: &Path,
    source: &Path,
    target: &Path,
    expected: ReplacementTarget<'_>,
) -> Result<()> {
    // Keep the basename unchanged. Remote version stamps and hidden flags can
    // depend on it, and the old name may itself be "content".
    let park = || -> Result<PathBuf> {
        let directory = staging.join("previous");
        let previous = directory.join(target.file_name().context("Missing filename")?);
        side.mkdir(&directory)?;
        ensure!(
            side.lookup(target)?.as_ref() == Some(expected.entry),
            "Destination changed, refresh and try again"
        );
        side.rename(target, &previous)?;
        Ok(previous)
    };
    let previous = match park() {
        Ok(previous) => previous,
        Err(error) => {
            cleanup_generic_path(side, staging);
            return Err(error);
        }
    };
    let install = || -> Result<()> {
        ensure!(
            side.lookup(&previous)?.as_ref() == Some(expected.entry)
                && side.review_replacement(&previous, expected.entry)?.digest == expected.digest,
            "Destination changed, refresh and try again"
        );
        side.rename(source, target)
    };
    if let Err(error) = install() {
        if let Err(restore_error) = side.rename(&previous, target) {
            // Never remove staging if it holds the only surviving original.
            bail!(
                "Replacement failed. Recover the previous item from the path below.\n{}\n{error}\n{restore_error}",
                previous.display()
            );
        }
        cleanup_generic_path(side, staging);
        return Err(error);
    }
    side.lookup(staging)
        .and_then(|item| {
            if let Some(item) = item {
                generic_remove_tree(side, staging, &item)
            } else {
                Ok(())
            }
        })
        .with_context(|| {
            format!(
                "Replacement completed. Check the temporary folder below.\n{}",
                staging.display()
            )
        })
}

fn generic_copy_tree(
    from: &GenericPane,
    to: &GenericPane,
    source: &Path,
    target: &Path,
    entry: &Entry,
    report: &mut dyn for<'a> FnMut(Pulse<'a>) -> Result<()>,
) -> Result<()> {
    report(Pulse::File(&entry.name))?;
    ensure!(!entry.link, "Symbolic links cannot be transferred");
    if entry.dir {
        to.mkdir(target)?;
        for child in from.contents(source)? {
            generic_copy_tree(
                from,
                to,
                &source.join(&child.name),
                &target.join(&child.name),
                &child,
                report,
            )?;
        }
        return Ok(());
    }
    ensure!(
        entry.size <= GENERIC_TRANSFER_LIMIT,
        "File is too large for this file backend"
    );
    // Keep transfers bounded in memory. Remote backends can have a high
    // latency, and buffering an entire file here used to freeze the UI while
    // a drag operation waited for one large allocation and write.
    let mut staging = tempfile::NamedTempFile::new()?;
    let copied = match from {
        GenericPane::Local { .. } => {
            let mut input = local::reader(source, entry)?;
            std::io::copy(&mut input, staging.as_file_mut())?
        }
        GenericPane::Remote { client, .. } => client.read_to(source, staging.as_file_mut())?,
    };
    ensure!(copied == entry.size, "Incomplete transfer");
    staging.as_file_mut().seek(SeekFrom::Start(0))?;
    let written = match to {
        GenericPane::Local { .. } => {
            let mut output = local::writer(target)?;
            let written = std::io::copy(staging.as_file_mut(), &mut output)?;
            output.sync_data()?;
            written
        }
        GenericPane::Remote { client, .. } => client.write_from(target, staging.as_file_mut())?,
    };
    ensure!(written == entry.size, "Incomplete transfer");
    report(Pulse::Bytes(written))?;
    Ok(())
}

fn generic_numbered(name: &str, dir: bool, number: u32) -> String {
    if !dir {
        if let Some((stem, extension)) = name.rsplit_once('.') {
            if !stem.is_empty() && !extension.is_empty() {
                return format!("{stem} {number}.{extension}");
            }
        }
    }
    format!("{name} {number}")
}

fn generic_keep_both(side: &GenericPane, parent: &Path, entry: &Entry) -> Result<String> {
    for number in 1..=u32::MAX {
        let name = if number == 1 {
            entry.name.clone()
        } else {
            generic_numbered(&entry.name, entry.dir, number)
        };
        if side.lookup(&parent.join(&name))?.is_none() {
            return Ok(name);
        }
    }
    bail!("No available filename")
}

#[allow(clippy::too_many_arguments)]
fn generic_transfer(
    app: &AppHandle,
    browsers: &Browsers,
    from: &Location,
    to: &Location,
    from_login: Option<Remote>,
    to_login: Option<Remote>,
    name: &str,
    collision: Collision,
    move_item: bool,
    confirmation: &Confirmation,
    report: &mut dyn for<'a> FnMut(Pulse<'a>) -> Result<()>,
) -> Result<Option<String>> {
    ensure!(
        from_login
            .as_ref()
            .is_none_or(|remote| remote.login.host.protocol != Protocol::Ssh)
            && to_login
                .as_ref()
                .is_none_or(|remote| remote.login.host.protocol != Protocol::Ssh),
        "Transfers between SFTP and other file protocols are not available in this build"
    );
    let same_remote = match (from_login.as_ref(), to_login.as_ref()) {
        (Some(a), Some(b)) => {
            a.login.host.id == b.login.host.id
                && a.login.host.protocol == b.login.host.protocol
                && a.login.host.endpoint() == b.login.host.endpoint()
                && a.account == b.account
        }
        (None, None) => true,
        _ => false,
    };
    let connect_side = |location: &Location, remote: Option<Remote>| -> Result<GenericPane> {
        if let Some(remote) = remote {
            let (client, account) = remote.connect_generic()?;
            let current = snapshot(app)?;
            browsers.bind(&remote.login.host, &current.catalog, location, &account)?;
            Ok(GenericPane::Remote {
                client,
                path: generic_path(&location.path)?,
            })
        } else {
            let path = Path::new(&location.path).canonicalize()?;
            ensure!(path.is_dir(), "Not a folder");
            Ok(GenericPane::Local { path })
        }
    };
    let source_side = connect_side(from, from_login)?;
    let target_side = connect_side(to, to_login)?;
    browsers.check(from)?;
    browsers.check(to)?;
    ensure!(
        !name.is_empty() && !matches!(name, "." | ".."),
        "Invalid filename"
    );
    if source_side.remote().is_some() || target_side.remote().is_some() {
        safe_remote_name(name)?;
    } else {
        safe_name(name)?;
    }
    let source = source_side.path().join(name);
    let mut target_name = name.to_owned();
    let mut target = target_side.path().join(name);
    let entry = source_side.entry(&source)?;
    ensure!(!entry.link, "Symbolic links cannot be transferred");
    let existing = target_side.lookup(&target)?;
    confirmation.check(&entry, existing.as_ref(), collision)?;
    if let Some(item) = &existing {
        match collision {
            Collision::Skip => return Ok(None),
            Collision::Fail => bail!("Destination exists"),
            Collision::KeepBoth => {
                target_name = generic_keep_both(&target_side, target_side.path(), &entry)?;
                target = target_side.path().join(&target_name);
            }
            Collision::Merge => ensure!(entry.dir && item.dir, "Only folders can be merged"),
            Collision::Replace => {}
        }
    }
    ensure!(!move_item || same_remote, "Moves require the same server");
    let replacement = match (collision, existing.as_ref()) {
        (Collision::Replace, Some(item)) => Some(target_side.review_replacement(&target, item)?),
        _ => None,
    };
    if move_item {
        ensure!(source_side.entry(&source)? == entry, "Source changed");
        if let Some(expected) = replacement {
            generic_replace_rename(&target_side, &source, &target, expected)?;
        } else {
            source_side.rename(&source, &target)?;
        }
        browsers.check(from)?;
        browsers.check(to)?;
        return Ok(Some(target_name));
    }
    report(Pulse::Total(if entry.dir { 0 } else { entry.size }))?;
    if collision == Collision::Merge && existing.is_some() {
        for child in source_side.contents(&source)? {
            let child_source = source.join(&child.name);
            let child_target = target.join(&child.name);
            if let Some(old) = target_side.lookup(&child_target)? {
                if child.dir && old.dir {
                    generic_transfer_tree_merge(
                        &source_side,
                        &target_side,
                        &child_source,
                        &child_target,
                        report,
                    )?;
                } else {
                    generic_replace_tree(
                        &source_side,
                        &target_side,
                        &child_source,
                        &child_target,
                        &child,
                        target_side.review_replacement(&child_target, &old)?,
                        report,
                    )?;
                }
            } else {
                generic_copy_tree(
                    &source_side,
                    &target_side,
                    &child_source,
                    &child_target,
                    &child,
                    report,
                )?;
            }
        }
    } else if let Some(expected) = replacement {
        generic_replace_tree(
            &source_side,
            &target_side,
            &source,
            &target,
            &entry,
            expected,
            report,
        )?;
    } else {
        generic_copy_tree(&source_side, &target_side, &source, &target, &entry, report)?;
    }
    if collision != Collision::Replace {
        ensure!(
            source_side.entry(&source)? == entry,
            "Source changed during transfer"
        );
    }
    browsers.check(from)?;
    browsers.check(to)?;
    Ok(Some(target_name))
}

fn generic_transfer_tree_merge(
    from: &GenericPane,
    to: &GenericPane,
    source: &Path,
    target: &Path,
    report: &mut dyn for<'a> FnMut(Pulse<'a>) -> Result<()>,
) -> Result<()> {
    for child in from.contents(source)? {
        let child_source = source.join(&child.name);
        let child_target = target.join(&child.name);
        if let Some(old) = to.lookup(&child_target)? {
            ensure!(old.dir == child.dir, "Cannot merge a file and a folder");
            if child.dir {
                generic_transfer_tree_merge(from, to, &child_source, &child_target, report)?;
            } else {
                generic_replace_tree(
                    from,
                    to,
                    &child_source,
                    &child_target,
                    &child,
                    to.review_replacement(&child_target, &old)?,
                    report,
                )?;
            }
        } else {
            generic_copy_tree(from, to, &child_source, &child_target, &child, report)?;
        }
    }
    Ok(())
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent().context("Missing parent folder")
}

pub(crate) fn read_local_document(path: &Path) -> Result<std::fs::File> {
    let pane = Pane::local(parent(path)?)?;
    pane.check_folder(parent(path)?.to_str().context("Unsupported folder name")?)?;
    let name = name_of(path)?;
    safe_name(name)?;
    let path = pane.path.join(name);
    let entry = pane.entry(&path)?;
    ensure!(!entry.dir && !entry.link, "Special file");
    local::reader(&path, &entry)
}

impl Pane {
    fn safe_name(&self, name: &str) -> Result<()> {
        if self.remote.is_some() {
            safe_remote_name(name)
        } else {
            safe_name(name)
        }
    }

    fn local(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "Enter an absolute path");
        let path = path.canonicalize()?;
        ensure!(path.is_dir(), "Not a folder");
        ensure!(path.to_str().is_some(), "Unsupported folder name");
        Ok(Self { remote: None, path })
    }

    fn remote(sftp: Arc<Sftp>, path: &str, folder: &str) -> Result<Self> {
        let path = match path {
            "" => folder,
            other => other,
        };
        let path = match path {
            "~" | "" => ".",
            other => other.strip_prefix("~/").unwrap_or(other),
        };
        #[cfg(windows)]
        ensure!(!path.contains('\\'), "Unsupported remote filename");
        let path = sftp.realpath(Path::new(if path.is_empty() { "." } else { path }))?;
        ensure!(
            path.has_root()
                && path.to_str().is_some_and(|s| {
                    !s.contains('\0') && (!cfg!(windows) || !s.contains('\\'))
                }),
            "Invalid remote folder"
        );
        Ok(Self {
            remote: Some(sftp),
            path,
        })
    }

    fn display(&self, path: &Path) -> String {
        let text = path.to_string_lossy().to_string();
        if cfg!(windows) && self.remote.is_some() {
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

    // All write requests refer to an already listed, canonical folder. If it
    // became a link after listing it, don't silently act on the new target.
    fn check_folder(&self, requested: &str) -> Result<()> {
        let requested = Path::new(requested);
        ensure!(
            requested == self.path || requested == Path::new(&self.display(&self.path)),
            "Folder changed, refresh and try again"
        );
        Ok(())
    }

    fn lookup(&self, path: &Path) -> Result<Option<Entry>> {
        let Some(s) = &self.remote else {
            return local::lookup(path);
        };
        match s.lstat(path) {
            Ok(m) => Ok(Some(
                remote_entry(name_of(path)?, &m).context("Special file")?,
            )),
            Err(e) if matches!(e.code(), ErrorCode::SFTP(2 | 10)) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn entry(&self, path: &Path) -> Result<Entry> {
        self.lookup(path)?.context("File no longer exists")
    }

    fn contents(&self, path: &Path, strict: bool) -> Result<Vec<Entry>> {
        let Some(s) = &self.remote else {
            return local::contents(path, strict);
        };
        if strict {
            ensure!(s.realpath(path)? == path, "Folder changed during transfer");
        }
        let mut entries = Vec::new();
        // Read directory attributes in one pass. Do not make a separate
        // lstat round trip per file, or join unvalidated server-supplied paths.
        let mut dir = s.opendir(path)?;
        loop {
            let (raw, stat) = match dir.readdir() {
                Ok(item) => item,
                Err(e) if e.code() == ErrorCode::Session(-16) => break, // libssh2 end of directory
                Err(e) => return Err(e.into()),
            };
            let Some(name) = raw.to_str() else {
                entries.push(Entry::undecodable(
                    raw.as_os_str().as_encoded_bytes(),
                    strict,
                )?);
                continue;
            };
            if matches!(name, "." | "..") {
                continue;
            }
            if safe_remote_name(name).is_err() {
                entries.push(Entry::unavailable(
                    name,
                    "Unsupported remote filename",
                    strict,
                )?);
                continue;
            }
            if let Some(entry) = remote_entry(name, &stat) {
                entries.push(entry);
            } else {
                let reason = if stat.perm.is_some() {
                    "Special file"
                } else {
                    "File attributes unavailable"
                };
                entries.push(Entry::unavailable(name, reason, strict)?);
            }
        }
        Ok(entries)
    }

    fn mkdir(&self, path: &Path) -> Result<()> {
        self.mkdir_with_mode(path, 0o700)
    }

    fn mkdir_with_mode(&self, path: &Path, mode: u32) -> Result<()> {
        if let Some(s) = &self.remote {
            ensure!(
                s.realpath(parent(path)?)? == parent(path)?,
                "Folder changed"
            );
            s.mkdir(path, mode as i32)?;
        } else {
            local::mkdir(path, mode)?;
        }
        Ok(())
    }

    // Neither an ordinary rename nor a transfer commit may overwrite a file
    // which appeared after the last directory read.
    fn rename(&self, source: &Path, target: &Path) -> Result<()> {
        if let Some(s) = &self.remote {
            for dir in [parent(source)?, parent(target)?] {
                ensure!(s.realpath(dir)? == dir, "Folder changed");
            }
            s.rename(source, target, Some(ssh2::RenameFlags::empty()))?;
        } else {
            local::rename(source, target)?;
        }
        Ok(())
    }

    // Remove temporary payloads and backups without following symlinks.
    fn remove_tree(&self, path: &Path, depth: usize) -> Result<()> {
        ensure!(depth < 68, "Too many nested folders");
        let entry = self.entry(path)?;
        if entry.dir {
            for child in self.contents(path, true)? {
                self.remove_tree(&path.join(child.name), depth + 1)?;
            }
        }
        self.remove_leaf(path, entry.dir)
    }

    fn remove_leaf(&self, path: &Path, dir: bool) -> Result<()> {
        if let Some(s) = &self.remote {
            ensure!(
                s.realpath(parent(path)?)? == parent(path)?,
                "Folder changed"
            );
        }
        match (&self.remote, dir) {
            (Some(s), true) => s.rmdir(path)?,
            (Some(s), false) => s.unlink(path)?,
            (None, dir) => local::remove(path, dir)?,
        }
        Ok(())
    }

    // Enumerate every selected tree before the first irreversible SFTP
    // removal. An unsupported leaf in a later folder must not cost the
    // user an earlier file. Parent folders follow their children in the plan.
    fn plan_removal(
        &self,
        path: PathBuf,
        entry: Entry,
        depth: usize,
        plan: &mut Vec<(PathBuf, Entry)>,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        check()?;
        ensure!(depth < 68, "Too many nested folders");
        if entry.dir {
            for child in self.contents(&path, true)? {
                self.plan_removal(path.join(&child.name), child, depth + 1, plan, check)?;
            }
        }
        plan.push((path, entry));
        Ok(())
    }

    fn delete(
        &self,
        names: &[String],
        trash: &Trash,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        ensure!(!names.is_empty(), "Missing filename");
        let mut paths = Vec::new();
        let mut plan = Vec::new();
        let mut seen = HashSet::new();
        for name in names {
            check()?;
            self.safe_name(name)?;
            if seen.insert(name) {
                let path = self.path.join(name);
                let entry = self.entry(&path)?;
                if self.remote.is_some() {
                    self.plan_removal(path, entry, 0, &mut plan, check)?;
                } else {
                    paths.push(path);
                }
            }
        }
        check()?;
        if self.remote.is_none() {
            trash(&paths)?;
        } else {
            for (path, expected) in plan {
                check()?;
                let actual = self.entry(&path)?;
                // Removing children updates their parent's time and size.
                if expected.dir {
                    ensure!(
                        actual.dir && actual.stamp == expected.stamp,
                        "Folder changed"
                    );
                } else {
                    ensure!(actual == expected, "Source changed");
                }
                check()?;
                self.remove_leaf(&path, expected.dir)?;
            }
        }
        Ok(())
    }

    fn listing(&self) -> Result<Listing> {
        Ok(Listing {
            path: self.display(&self.path),
            parent: self.path.parent().map(|p| self.display(p)),
            entries: self.contents(&self.path, false)?,
            case_sensitive: if self.remote.is_none() {
                local::case_sensitive(&self.path)
            } else {
                None
            },
            binding: None,
        })
    }
}

type Trash<'a> = dyn Fn(&[PathBuf]) -> Result<()> + 'a;

fn send_to_trash(paths: &[PathBuf]) -> Result<()> {
    for path in paths {
        let dir = parent(path)?;
        ensure!(dir.canonicalize()? == dir, "Folder changed");
    }
    #[cfg(target_os = "macos")]
    let trash = {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut context = trash::TrashContext::default();
        context.set_delete_method(DeleteMethod::NsFileManager);
        context
    };
    #[cfg(not(target_os = "macos"))]
    let trash = trash::TrashContext::default();
    trash
        .delete_all(paths)
        .map_err(|error| anyhow::anyhow!("Could not move items to the Trash.\n{error}"))
}

struct Idle {
    // Browsing connections are never lent to a transfer. Only workers
    // from the same selection may reuse each other's idle transports.
    batch: Option<String>,
    host: String,
    identity: [u8; 32],
    account: String,
    sftp: Arc<Sftp>,
    since: Instant,
}

struct GenericIdle {
    // The complete selected profile and credential bind this transport to the
    // exact protocol route that opened it. A password change therefore cannot
    // reuse an old FTP, SMB, WebDAV or NFS session.
    host: Host,
    secret_fingerprint: [u8; 32],
    account: String,
    client: file_backends::Shared,
    since: Instant,
}

#[derive(Default)]
struct Pool {
    generation: u64,
    idle: Vec<Idle>,
    generic: Vec<GenericIdle>,
    targets: HashMap<String, Target>,
    cleaning: bool,
    sudo: sudo::Sessions,
}

#[derive(Clone, Default)]
pub struct Browsers(Arc<Mutex<Pool>>);

const IDLE: Duration = Duration::from_secs(60);

fn retry_read(e: &anyhow::Error) -> bool {
    crate::ssh::retryable(e)
        || e.downcast_ref::<ssh2::Error>()
            .is_some_and(|err| matches!(err.code(), ErrorCode::SFTP(6 | 7)))
}

fn secret_fingerprint(secret: &Credential) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(secret.value.as_bytes());
    digest.update([0]);
    digest.update(secret.passphrase.as_bytes());
    digest.finalize().into()
}

impl Browsers {
    pub fn clear(&self) {
        self.disconnect(None);
    }

    fn disconnect(&self, host: Option<&str>) {
        let mut pool = self.0.lock().unwrap();
        pool.generation = pool.generation.wrapping_add(1);
        pool.sudo.clear(host);
        if host.is_none() {
            pool.targets.clear();
        }
        let old: Vec<_> = pool
            .idle
            .extract_if(.., |item| host.is_none_or(|id| item.host == id))
            .collect();
        let old_generic: Vec<_> = pool
            .generic
            .extract_if(.., |item| host.is_none_or(|id| item.host.id == id))
            .collect();
        drop(pool);
        // Closing an SFTP channel may wait for the server. Never do this on
        // the webview's page-load thread.
        if !old.is_empty() || !old_generic.is_empty() {
            std::thread::spawn(move || {
                drop(old);
                drop(old_generic);
            });
        }
    }

    fn put(&self, generation: u64, mut item: Idle) {
        let mut pool = self.0.lock().unwrap();
        if pool.generation != generation {
            return;
        }
        // Completed batches should not monopolize the pool for their whole
        // idle timeout. Prefer to keep browsing connections available.
        let retired = if pool.idle.len() >= 8 {
            let Some((index, _)) = pool
                .idle
                .iter()
                .enumerate()
                .filter(|(_, idle)| idle.batch.is_some())
                .min_by_key(|(_, idle)| idle.since)
            else {
                return;
            };
            Some(pool.idle.swap_remove(index))
        } else {
            None
        };
        item.since = Instant::now();
        pool.idle.push(item);
        let cleaning = pool.cleaning;
        pool.cleaning = true;
        drop(pool);
        drop(retired);
        if cleaning {
            return;
        }
        self.schedule_cleanup();
    }

    fn put_generic(&self, generation: u64, mut item: GenericIdle) {
        let mut pool = self.0.lock().unwrap();
        if pool.generation != generation {
            return;
        }
        let retired = if pool.generic.len() >= 4 {
            let index = pool
                .generic
                .iter()
                .enumerate()
                .min_by_key(|(_, idle)| idle.since)
                .map(|(index, _)| index);
            index.map(|index| pool.generic.swap_remove(index))
        } else {
            None
        };
        item.since = Instant::now();
        pool.generic.push(item);
        let cleaning = pool.cleaning;
        pool.cleaning = true;
        drop(pool);
        drop(retired);
        if cleaning {
            return;
        }
        self.schedule_cleanup();
    }

    fn schedule_cleanup(&self) {
        let browsers = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(IDLE);
            let mut pool = browsers.0.lock().unwrap();
            let expired: Vec<_> = pool
                .idle
                .extract_if(.., |item| item.since.elapsed() >= IDLE)
                .collect();
            let expired_generic: Vec<_> = pool
                .generic
                .extract_if(.., |item| item.since.elapsed() >= IDLE)
                .collect();
            let done = pool.idle.is_empty() && pool.generic.is_empty();
            pool.cleaning = !done;
            drop(pool);
            drop(expired);
            drop(expired_generic);
            if done {
                return;
            }
        });
    }

    fn take(&self, remote: &Remote, batch: Option<&str>) -> Result<(u64, Option<Idle>)> {
        ensure!(remote.login.pin.is_some(), "Verify the host key first");
        let identity = remote.login.session_identity();
        let mut pool = self.0.lock().unwrap();
        let index = pool.idle.iter().position(|item| {
            item.batch.as_deref() == batch
                && item.host == remote.login.host.id
                && item.identity == identity
                && remote
                    .account
                    .as_ref()
                    .is_none_or(|user| user == &item.account)
                && item.since.elapsed() < IDLE
        });
        Ok((pool.generation, index.map(|i| pool.idle.swap_remove(i))))
    }

    fn take_generic(&self, remote: &Remote) -> Result<(u64, Option<GenericIdle>)> {
        let account = remote
            .account
            .clone()
            .unwrap_or_else(|| remote.login.host.username.clone());
        let mut pool = self.0.lock().unwrap();
        let fingerprint = secret_fingerprint(&remote.login.secret);
        let index = pool.generic.iter().position(|item| {
            crate::ssh::same_connection(&item.host, &remote.login.host)
                && item.secret_fingerprint == fingerprint
                && item.account == account
                && item.since.elapsed() < IDLE
        });
        Ok((pool.generation, index.map(|i| pool.generic.swap_remove(i))))
    }

    fn transfer_connection(
        &self,
        remote: Remote,
        path: &str,
        batch: Option<&str>,
        reuse: &mut Vec<(u64, Idle)>,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Pane> {
        let Some(batch) = batch else {
            let (sftp, _) = remote.connect()?;
            check()?;
            return Pane::remote(sftp, path, "");
        };
        let (generation, cached) = self.take(&remote, Some(batch))?;
        if let Some(item) = cached {
            match Pane::remote(item.sftp.clone(), path, "") {
                Ok(pane) => {
                    reuse.push((generation, item));
                    return Ok(pane);
                }
                // Only a read-only path resolution may reconnect. Never
                // replay a write on another connection after an error.
                Err(error) if retry_read(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let (sftp, account) = remote.connect()?;
        check()?;
        let pane = Pane::remote(sftp.clone(), path, "")?;
        reuse.push((
            generation,
            Idle {
                batch: Some(batch.to_owned()),
                identity: remote.login.session_identity(),
                host: remote.login.host.id,
                account,
                sftp,
                since: Instant::now(),
            },
        ));
        Ok(pane)
    }

    fn browse(
        &self,
        remote: Remote,
        read_only: bool,
        run: impl Fn(Arc<Sftp>, &str) -> Result<Listing>,
    ) -> Result<Listing> {
        // Check the current vault every time, including the saved pin. A new
        // password, proxy, or host key must invalidate an old connection.
        let (generation, cached) = self.take(&remote, None)?;
        if let Some(item) = cached {
            match run(item.sftp.clone(), &item.account) {
                Ok(listing) => {
                    self.put(generation, item);
                    return Ok(listing);
                }
                // A stale connection can be retried only if it could not
                // already have changed a file on the server.
                Err(e) if read_only && retry_read(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let (sftp, account) = remote.connect()?;
        let listing = run(sftp.clone(), &account)?;
        self.put(
            generation,
            Idle {
                batch: None,
                identity: remote.login.session_identity(),
                host: remote.login.host.id,
                account,
                sftp,
                since: Instant::now(),
            },
        );
        Ok(listing)
    }

    fn browse_generic(
        &self,
        remote: Remote,
        read_only: bool,
        run: impl Fn(file_backends::Shared, &str) -> Result<Listing>,
    ) -> Result<Listing> {
        self.browse_generic_with(remote, read_only, |remote| remote.connect_generic(), run)
    }

    fn browse_generic_with(
        &self,
        remote: Remote,
        read_only: bool,
        connect: impl FnOnce(&Remote) -> Result<(file_backends::Shared, String)>,
        run: impl Fn(file_backends::Shared, &str) -> Result<Listing>,
    ) -> Result<Listing> {
        let (generation, cached) = self.take_generic(&remote)?;
        if let Some(item) = cached {
            match run(item.client.clone(), &item.account) {
                Ok(listing) => {
                    self.put_generic(generation, item);
                    return Ok(listing);
                }
                Err(error) if read_only && generic_retryable(&error) => {}
                Err(error) => return Err(error),
            }
        }
        let (client, account) = connect(&remote)?;
        let listing = run(client.clone(), &account)?;
        self.put_generic(
            generation,
            GenericIdle {
                host: remote.login.host,
                secret_fingerprint: secret_fingerprint(&remote.login.secret),
                account,
                client: client.clone(),
                since: Instant::now(),
            },
        );
        if !read_only {
            // A write operation has already completed before this method
            // returns. The caller still rechecks the binding after the call.
        }
        Ok(listing)
    }
}

fn generic_retryable(error: &anyhow::Error) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    [
        "connection",
        "timed out",
        "timeout",
        "broken pipe",
        "connection reset",
        "connection closed",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

#[tauri::command]
pub async fn browse(
    app: AppHandle,
    location: Location,
    action: Option<String>,
    name: Option<String>,
    new_name: Option<String>,
    names: Option<Vec<String>>,
    offer_sudo: Option<bool>,
) -> Reply<Option<Listing>> {
    if action.as_deref() == Some("disconnect") {
        if let Some(host) = &location.host {
            app.state::<Browsers>().disconnect(Some(host));
        }
        return Ok(None);
    }
    blocking(move || {
        let run = |pane: Pane, check: &dyn Fn() -> Result<()>| -> Result<Listing> {
            check()?;
            if let Some(action) = action.as_deref() {
                pane.check_folder(&location.path)?;
                if action == "remove" {
                    pane.delete(
                        names.as_deref().unwrap_or(name.as_slice()),
                        &send_to_trash,
                        check,
                    )?;
                } else {
                    let name = name.as_deref().context("Missing filename")?;
                    pane.safe_name(name)?;
                    let path = pane.path.join(name);
                    match action {
                        "mkdir" => pane.mkdir(&path)?,
                        "rename" => {
                            let new_name = new_name.as_deref().context("Enter a new name")?;
                            pane.safe_name(new_name)?;
                            if name != new_name {
                                pane.rename(&path, &pane.path.join(new_name))?;
                            }
                        }
                        _ => bail!("Unknown file action"),
                    }
                }
            }
            let listing = pane.listing()?;
            check()?;
            Ok(listing)
        };
        let browsers = app.state::<Browsers>();
        if let Some(id) = &location.host {
            let vault = snapshot(&app)?;
            browsers.reconcile(&vault.catalog);
            let remote = browsers
                .authorize(Some(&vault), &location, action.is_none())?
                .context("Missing server")?;
            let base = vault.host(id)?.clone();
            let host = location
                .protocol
                .map(|protocol| base.for_protocol(protocol))
                .unwrap_or(base);
            drop(vault);
            if host.protocol != Protocol::Ssh {
                return browsers.browse_generic(remote, action.is_none(), |client, account| {
                    let current = snapshot(&app)?;
                    browsers.reconcile(&current.catalog);
                    let binding = browsers.bind(&host, &current.catalog, &location, account)?;
                    let mut listing = generic_listing(
                        &client,
                        &location,
                        action.as_deref(),
                        name.as_deref(),
                        new_name.as_deref(),
                        names.as_deref(),
                    )?;
                    listing.binding = Some(binding);
                    Ok(listing)
                });
            }
            let identity = remote.login.session_identity();
            let list = |sftp, account: &str| {
                let current = snapshot(&app)?;
                browsers.reconcile(&current.catalog);
                let binding = browsers.bind(&host, &current.catalog, &location, account)?;
                let result = Pane::remote(sftp, &location.path, &host.folder)
                    .and_then(|pane| run(pane, &|| browsers.check_session(id, &binding)));
                let mut listing = match result {
                    Err(e)
                        if offer_sudo == Some(true)
                            && action.is_none()
                            && location.sudo.is_none()
                            && sudo::denied(&e) =>
                    {
                        return Err(browsers.offer_sudo(&location, binding, identity));
                    }
                    other => other?,
                };
                listing.binding = Some(binding);
                Ok(listing)
            };
            if let Some(sftp) = browsers.elevated(&location, identity)? {
                return list(sftp, remote.account.as_deref().context(sudo::ENDED)?);
            }
            browsers.browse(remote, action.is_none(), list)
        } else {
            browsers.check(&location)?;
            let path = match location.path.as_str() {
                "" | "~" => app.path().home_dir()?,
                text if text.starts_with("~/") => app.path().home_dir()?.join(&text[2..]),
                text => PathBuf::from(text),
            };
            run(Pane::local(&path)?, &|| Ok(()))
        }
    })
    .await
    .map(Some)
}

fn sources(paths: Vec<String>) -> Result<Vec<Source>> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for path in paths {
        let path = PathBuf::from(path);
        #[cfg(windows)]
        validate_drop(&path)?;
        let name = name_of(&path)?;
        safe_name(name)?;
        let pane = Pane::local(parent(&path)?)?;
        let file = pane.path.join(name);
        if seen.insert(file.clone()) {
            let entry = pane.entry(&file)?;
            let from = Location {
                host: None,
                path: pane.display(&pane.path),
                sudo: None,
                protocol: None,
                binding: None,
            };
            items.push(Source { from, entry });
        }
    }
    // A mixed selection can be reviewed with the links flagged for skipping.
    // A dropped link alone must never be dereferenced or queued.
    ensure!(
        items.is_empty() || items.iter().any(|item| !item.entry.link),
        "Symbolic links cannot be transferred"
    );
    Ok(items)
}

#[cfg(target_os = "macos")]
fn choose_files(title: &str) -> Reply<Vec<String>> {
    use std::ffi::{CStr, CString};
    unsafe extern "C" {
        fn tx_choose_files(title: *const libc::c_char) -> *mut libc::c_char;
    }
    let title = CString::new(title).map_err(|_| "Invalid filename")?;
    // SAFETY: the main-thread picker reads title during this call and returns
    // either null or a NUL-terminated JSON buffer allocated with strndup.
    unsafe {
        let response = tx_choose_files(title.as_ptr());
        if response.is_null() {
            return Err("Unsupported filename".into());
        }
        let paths = serde_json::from_slice(CStr::from_ptr(response).to_bytes());
        libc::free(response.cast());
        paths.map_err(|_| "Unsupported filename".into())
    }
}

#[tauri::command]
pub async fn file_sources(
    app: AppHandle,
    paths: Vec<String>,
    choose: Option<bool>,
    title: Option<String>,
) -> Reply<Vec<Source>> {
    #[cfg(target_os = "macos")]
    let paths = if choose.unwrap_or(false) {
        let (send, receive) = tokio::sync::oneshot::channel();
        app.run_on_main_thread(move || {
            let _ = send.send(choose_files(title.as_deref().unwrap_or_default()));
        })
        .map_err(|e| e.to_string())?;
        receive.await.map_err(|e| e.to_string())??
    } else {
        paths
    };
    #[cfg(not(target_os = "macos"))]
    let _ = (app, choose, title);
    blocking(move || sources(paths)).await
}

#[derive(Serialize)]
pub struct FileSpace {
    capacity: u64,
    used: u64,
}

#[tauri::command]
pub async fn file_space(app: AppHandle, host: String, protocol: Protocol) -> Reply<FileSpace> {
    blocking(move || {
        let vault = snapshot(&app)?;
        let selected = vault.host(&host)?.for_protocol(protocol);
        let (capacity, used) = match protocol {
            Protocol::Nfs => file_backends::nfs_space(&selected)?,
            Protocol::Smb => {
                let login = vault.login_for_protocol(&host, protocol)?;
                file_backends::smb_space(&selected, &login.secret)?
            }
            Protocol::Webdav => {
                let login = vault.login_for_protocol(&host, protocol)?;
                file_backends::webdav_space(&selected, &login.secret)?
            }
            Protocol::Ftp => {
                bail!("File capacity is unavailable for this protocol.")
            }
            _ => bail!("File capacity is unavailable for this protocol."),
        };
        Ok(FileSpace { capacity, used })
    })
    .await
}

// A transfer never borrows a browsing connection. The two panes of a move on
// one server must, however, resolve paths on exactly the same SSH connection.
fn transfer_panes(
    app: &AppHandle,
    browsers: &Browsers,
    from: &Location,
    to: &Location,
    batch: Option<&str>,
    reuse: &mut Vec<(u64, Idle)>,
) -> Result<(Pane, Pane)> {
    let vault = (from.host.is_some() || to.host.is_some())
        .then(|| snapshot(app))
        .transpose()?;
    let (from_login, to_login) = browsers.transfer_logins(vault.as_deref(), from, to)?;
    ensure!(
        from_login
            .as_ref()
            .is_none_or(|remote| remote.login.host.protocol == Protocol::Ssh)
            && to_login
                .as_ref()
                .is_none_or(|remote| remote.login.host.protocol == Protocol::Ssh),
        "Non-SSH transfers require a protocol-bound file route"
    );
    drop(vault);
    let check = || {
        browsers.check(from)?;
        browsers.check(to)
    };
    let mut open = |loc: &Location,
                    remote: Option<Remote>,
                    shared: Option<Arc<Sftp>>|
     -> Result<Pane> {
        check()?;
        let pane = if let Some(remote) = remote {
            match browsers
                .elevated(loc, remote.login.session_identity())?
                .or(shared)
            {
                Some(sftp) => Pane::remote(sftp, &loc.path, "")?,
                None => browsers.transfer_connection(remote, &loc.path, batch, reuse, &check)?,
            }
        } else {
            Pane::local(Path::new(&loc.path))?
        };
        pane.check_folder(&loc.path)?;
        Ok(pane)
    };
    let source = open(from, from_login, None)?;
    let shared = if from.host == to.host && from.sudo == to.sudo {
        source.remote.clone()
    } else {
        None
    };
    let target = open(to, to_login, shared)?;
    if from.host.is_some() || to.host.is_some() {
        browsers.reconcile(&snapshot(app)?.catalog);
    }
    browsers.check(from)?;
    browsers.check(to)?;
    Ok((source, target))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn transfer(
    app: AppHandle,
    id: String,
    from: Location,
    to: Location,
    name: String,
    collision: Option<Collision>,
    move_item: Option<bool>,
    confirmation: Confirmation,
    skip_links: Option<bool>,
    resume: Option<bool>,
    batch: Option<String>,
    events: Channel<Event>,
) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            ensure!(!session::stopped(rx), "Cancelled");
            let browsers = app.state::<Browsers>();
            let mut reuse = Vec::new();
            let batch = batch
                .as_deref()
                .filter(|id| uuid::Uuid::parse_str(id).is_ok());
            let mut sent = 0_u64;
            let mut last = Instant::now();
            let mut current = String::new();
            let mut total = 0_u64;
            let mut report = |update: Pulse<'_>| {
                if !matches!(update, Pulse::Warning(_)) {
                    ensure!(!session::stopped(rx), "Cancelled");
                    browsers.check(&from)?;
                    browsers.check(&to)?;
                }
                match update {
                    Pulse::Check => return Ok(()),
                    Pulse::Warning(message) => {
                        // Publication succeeded even if the renderer is closing.
                        let _ = events.send(Event::Status(
                            serde_json::json!({ "warning": message }).to_string(),
                        ));
                        return Ok(());
                    }
                    Pulse::Total(n) => {
                        total = n;
                        events
                            .send(Event::Status(serde_json::json!({ "total": n }).to_string()))?;
                    }
                    Pulse::File(name) => current = name.to_owned(),
                    Pulse::Bytes(n) => sent = sent.saturating_add(n),
                }
                if last.elapsed() >= Duration::from_millis(100) {
                    if !current.is_empty() {
                        events.send(Event::Status(
                            serde_json::json!({ "name": current }).to_string(),
                        ))?;
                        current.clear();
                    }
                    events.send(Event::Progress(sent))?;
                    last = Instant::now();
                }
                Ok(())
            };
            let placement = if from
                .protocol
                .is_some_and(|protocol| protocol != Protocol::Ssh)
                || to
                    .protocol
                    .is_some_and(|protocol| protocol != Protocol::Ssh)
            {
                let vault = (from.host.is_some() || to.host.is_some())
                    .then(|| snapshot(&app))
                    .transpose()?;
                let (from_login, to_login) =
                    browsers.transfer_logins(vault.as_deref(), &from, &to)?;
                drop(vault);
                ensure!(
                    from.sudo.is_none() && to.sudo.is_none(),
                    "Exit sudo before using other file protocols."
                );
                generic_transfer(
                    &app,
                    &browsers,
                    &from,
                    &to,
                    from_login,
                    to_login,
                    &name,
                    collision.unwrap_or_default(),
                    move_item.unwrap_or(false),
                    &confirmation,
                    &mut report,
                )?
            } else {
                let (source, target) =
                    transfer_panes(&app, &browsers, &from, &to, batch, &mut reuse)?;
                if resume.unwrap_or(false) {
                    ensure!(
                        from.sudo.is_none() && to.sudo.is_none(),
                        "Exit sudo before resuming a transfer."
                    );
                    ensure!(
                        !move_item.unwrap_or(false)
                            && collision.unwrap_or_default() == Collision::Fail,
                        "Resuming requires a new destination file."
                    );
                    transfer::resume::run(
                        crate::store(&app)?,
                        transfer::resume::key(&from, &to, &name)?,
                        &source,
                        &target,
                        &name,
                        &confirmation,
                        &mut report,
                    )?
                } else {
                    transfer::run_checked(
                        &source,
                        &target,
                        &name,
                        collision.unwrap_or_default(),
                        move_item.unwrap_or(false),
                        skip_links.unwrap_or(false),
                        &confirmation,
                        &send_to_trash,
                        &mut report,
                    )?
                }
            };
            // Drop cached connections instead of returning them on failure.
            for (generation, item) in reuse {
                browsers.put(generation, item);
            }
            let status = match placement {
                None => serde_json::json!({ "skipped": true }),
                Some(name) => serde_json::json!({ "targetName": name, "total": total.max(sent) }),
            };
            // The filesystem commit has succeeded. A closed renderer cannot undo it.
            let _ = events.send(Event::Status(status.to_string()));
            let _ = events.send(Event::Progress(sent));
            Ok(())
        })
        .map_err(crate::message)
}
