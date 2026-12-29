use crate::{
    blocking,
    session::{self, Event, Jobs},
    snapshot, Reply,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use ssh2::{ErrorCode, FileStat, Sftp};
use std::{
    collections::{HashMap, HashSet},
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
mod transfer;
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
    #[serde(skip_serializing_if = "Option::is_none")]
    binding: Option<Binding>,
}

// A local file's identity must survive a rename, including when it takes
// the place of another file. SFTP v3 only supplies owner and group IDs.
#[derive(PartialEq, Clone)]
enum EntryId {
    #[cfg(unix)]
    Unix(u128),
    #[cfg(windows)]
    Windows(u64, [u8; 16]),
    #[cfg(windows)]
    LegacyWindows(u32, u64),
    #[cfg(windows)]
    DisplayOnly,
    RemoteOwner(u32),
}

#[derive(Serialize, PartialEq, Clone)]
struct Entry {
    name: String,
    dir: bool,
    link: bool,
    size: u64,
    modified: u64,
    permissions: String,
    hidden: bool,
    // Subsecond timestamps and file identity catch replacements during a copy.
    #[serde(skip)]
    stamp: (EntryId, u64),
}

#[derive(Serialize)]
pub struct Listing {
    path: String,
    parent: Option<String>,
    entries: Vec<Entry>,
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
        modified: m.mtime.unwrap_or(0),
        permissions: permissions(m.perm.unwrap_or_default(), dir, link),
        hidden: name.starts_with('.'),
        stamp: (
            EntryId::RemoteOwner(m.uid.unwrap_or_default()),
            u64::from(m.gid.unwrap_or_default()),
        ),
    })
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent().context("Missing parent folder")
}

impl Pane {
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
        let path = sftp.realpath(Path::new(if path.is_empty() { "." } else { path }))?;
        ensure!(
            path.has_root() && path.to_str().is_some_and(|s| !s.contains(['\\', '\0'])),
            "Invalid remote folder"
        );
        Ok(Self {
            remote: Some(sftp),
            path,
        })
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
            if let Some(entry) = remote_entry(name, &stat) {
                entries.push(entry);
            } else {
                ensure!(!strict, "Special file");
            }
        }
        Ok(entries)
    }

    fn mkdir(&self, path: &Path) -> Result<()> {
        if let Some(s) = &self.remote {
            ensure!(
                s.realpath(parent(path)?)? == parent(path)?,
                "Folder changed"
            );
            s.mkdir(path, 0o700)?;
        } else {
            local::mkdir(path)?;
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

    // Only for remote deletions and our own temporary workspace. A link is
    // always removed as a leaf, even when its target is a directory.
    fn remove_tree(&self, path: &Path, depth: usize) -> Result<()> {
        self.remove_checked(path, depth, &|| Ok(()))
    }

    fn remove_checked(
        &self,
        path: &Path,
        depth: usize,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        check()?;
        ensure!(depth < 68, "Too many nested folders");
        let entry = self.entry(path)?;
        if entry.dir {
            for child in self.contents(path, true)? {
                self.remove_checked(&path.join(child.name), depth + 1, check)?;
            }
        }
        check()?;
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

    fn delete(
        &self,
        names: &[String],
        trash: &Trash,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        ensure!(!names.is_empty(), "Missing filename");
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        for name in names {
            check()?;
            safe_name(name)?;
            if seen.insert(name) {
                let path = self.path.join(name);
                self.entry(&path)?;
                paths.push(path);
            }
        }
        check()?;
        if self.remote.is_none() {
            trash(&paths)?;
        } else {
            for path in paths {
                self.remove_checked(&path, 0, check)?;
            }
        }
        Ok(())
    }

    fn listing(&self) -> Result<Listing> {
        Ok(Listing {
            path: self.display(&self.path),
            parent: self.path.parent().map(|p| self.display(p)),
            entries: self.contents(&self.path, false)?,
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
    host: String,
    identity: [u8; 32],
    account: String,
    sftp: Arc<Sftp>,
    since: Instant,
}

#[derive(Default)]
struct Pool {
    generation: u64,
    idle: Vec<Idle>,
    targets: HashMap<String, Target>,
    cleaning: bool,
}

#[derive(Clone, Default)]
pub struct Browsers(Arc<Mutex<Pool>>);

const IDLE: Duration = Duration::from_secs(60);

impl Browsers {
    pub fn clear(&self) {
        self.disconnect(None);
    }

    fn disconnect(&self, host: Option<&str>) {
        let mut pool = self.0.lock().unwrap();
        pool.generation = pool.generation.wrapping_add(1);
        if host.is_none() {
            pool.targets.clear();
        }
        let old: Vec<_> = pool
            .idle
            .extract_if(.., |item| host.is_none_or(|id| item.host == id))
            .collect();
        drop(pool);
        // Closing an SFTP channel may wait for the server. Never do this on
        // the webview's page-load thread.
        if !old.is_empty() {
            std::thread::spawn(move || drop(old));
        }
    }

    fn put(&self, generation: u64, mut item: Idle) {
        let mut pool = self.0.lock().unwrap();
        if pool.generation != generation || pool.idle.len() >= 8 {
            return;
        }
        item.since = Instant::now();
        pool.idle.push(item);
        if pool.cleaning {
            return;
        }
        pool.cleaning = true;
        let browsers = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(IDLE);
            let mut pool = browsers.0.lock().unwrap();
            let expired: Vec<_> = pool
                .idle
                .extract_if(.., |item| item.since.elapsed() >= IDLE)
                .collect();
            let done = pool.idle.is_empty();
            pool.cleaning = !done;
            drop(pool);
            drop(expired);
            if done {
                return;
            }
        });
    }

    fn browse(
        &self,
        remote: Remote,
        read_only: bool,
        run: impl Fn(Arc<Sftp>, &str) -> Result<Listing>,
    ) -> Result<Listing> {
        // Check the current vault every time, including the saved pin. A new
        // password, proxy, or host key must invalidate an old connection.
        ensure!(remote.login.pin.is_some(), "Verify the host key first");
        let identity = remote.login.session_identity();
        let (generation, cached) = {
            let mut pool = self.0.lock().unwrap();
            let index = pool.idle.iter().position(|item| {
                item.host == remote.login.host.id
                    && item.identity == identity
                    && remote
                        .account
                        .as_ref()
                        .is_none_or(|user| user == &item.account)
                    && item.since.elapsed() < IDLE
            });
            (pool.generation, index.map(|i| pool.idle.swap_remove(i)))
        };
        if let Some(item) = cached {
            match run(item.sftp.clone(), &item.account) {
                Ok(listing) => {
                    self.put(generation, item);
                    return Ok(listing);
                }
                // A stale connection can be retried only if it could not
                // already have changed a file on the server.
                Err(e)
                    if read_only
                        && (crate::ssh::retryable(&e)
                            || e.downcast_ref::<ssh2::Error>().is_some_and(|err| {
                                matches!(err.code(), ErrorCode::SFTP(6 | 7))
                            })) => {}
                Err(e) => return Err(e),
            }
        }
        let (sftp, account) = remote.connect()?;
        let listing = run(sftp.clone(), &account)?;
        self.put(
            generation,
            Idle {
                host: remote.login.host.id,
                identity,
                account,
                sftp,
                since: Instant::now(),
            },
        );
        Ok(listing)
    }
}

#[tauri::command]
pub async fn browse(
    app: AppHandle,
    location: Location,
    action: Option<String>,
    name: Option<String>,
    new_name: Option<String>,
    names: Option<Vec<String>>,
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
                    safe_name(name)?;
                    let path = pane.path.join(name);
                    match action {
                        "mkdir" => pane.mkdir(&path)?,
                        "rename" => {
                            let new_name = new_name.as_deref().context("Enter a new name")?;
                            safe_name(new_name)?;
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
            let host = vault.host(id)?.clone();
            drop(vault);
            browsers.browse(remote, action.is_none(), |sftp, account| {
                let current = snapshot(&app)?.catalog;
                browsers.reconcile(&current);
                let binding = browsers.bind(&host, &current, &location, account)?;
                let pane = Pane::remote(sftp, &location.path, &host.folder)?;
                let mut listing = run(pane, &|| browsers.check_session(id, &binding))?;
                listing.binding = Some(binding);
                Ok(listing)
            })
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
            ensure!(!entry.link, "Symbolic links cannot be transferred");
            let from = Location {
                host: None,
                path: pane.display(&pane.path),
                binding: None,
            };
            items.push(Source { from, entry });
        }
    }
    Ok(items)
}

#[tauri::command]
pub async fn file_sources(paths: Vec<String>) -> Reply<Vec<Source>> {
    blocking(move || sources(paths)).await
}

// A transfer never borrows a browsing connection. The two panes of a move on
// one server must, however, resolve paths on exactly the same SSH connection.
fn transfer_panes(
    app: &AppHandle,
    browsers: &Browsers,
    from: &Location,
    to: &Location,
) -> Result<(Pane, Pane)> {
    let vault = (from.host.is_some() || to.host.is_some())
        .then(|| snapshot(app))
        .transpose()?;
    let (from_login, to_login) = browsers.transfer_logins(vault.as_ref(), from, to)?;
    drop(vault);
    let open =
        |loc: &Location, remote: Option<Remote>, shared: Option<Arc<Sftp>>| -> Result<Pane> {
            browsers.check(from)?;
            browsers.check(to)?;
            let pane = if let Some(remote) = remote {
                let sftp = match shared {
                    Some(sftp) => sftp,
                    None => remote.connect()?.0,
                };
                browsers.check(from)?;
                browsers.check(to)?;
                Pane::remote(sftp, &loc.path, "")?
            } else {
                Pane::local(Path::new(&loc.path))?
            };
            pane.check_folder(&loc.path)?;
            Ok(pane)
        };
    let source = open(from, from_login, None)?;
    let shared = if from.host == to.host {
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
    events: Channel<Event>,
) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            safe_name(&name)?;
            ensure!(!session::stopped(rx), "Cancelled");
            let browsers = app.state::<Browsers>();
            let (source, target) = transfer_panes(&app, &browsers, &from, &to)?;
            let mut sent = 0_u64;
            let mut last = Instant::now();
            let mut current = String::new();
            let mut total = 0_u64;
            let placement = transfer::run(
                &source,
                &target,
                &name,
                collision.unwrap_or_default(),
                move_item.unwrap_or(false),
                &send_to_trash,
                &mut |update| {
                    ensure!(!session::stopped(rx), "Cancelled");
                    browsers.check(&from)?;
                    browsers.check(&to)?;
                    match update {
                        Pulse::Check => return Ok(()),
                        Pulse::Total(n) => {
                            total = n;
                            events.send(Event::Status(
                                serde_json::json!({ "total": n }).to_string(),
                            ))?;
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
                },
            )?;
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
