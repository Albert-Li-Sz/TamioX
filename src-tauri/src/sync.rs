//! Opt-in continuous synchronization through the user's folder provider.
//! The background task and the settings commands share one writer.
#[path = "sync_file.rs"]
mod file;
#[path = "sync_merge.rs"]
mod merge;
#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;

use crate::{
    blocking,
    store::{Store, Vault},
    Reply,
};
use aes_gcm::aead::{rand_core::RngCore, OsRng};
use anyhow::{ensure, Context, Result};
use file::{Change, Folder, Key, Marker, Remote};
pub(crate) use merge::allowed_setting;
use merge::{Changes, Choice, Document, Pending, Review, State};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager};
use zeroize::Zeroize;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Issue {
    ChooseFolder,
    Unavailable,
    Missing,
    Locked,
    Unreadable,
    Newer,
    TooLarge,
    Changed,
    Passphrase,
    Disabled,
    HostKey,
    Conflict,
    Temporary,
    Sensitive,
    Failed,
}

impl Issue {
    fn from(error: &anyhow::Error) -> Self {
        error
            .downcast_ref::<Self>()
            .copied()
            .unwrap_or(Self::Failed)
    }

    fn message(self) -> &'static str {
        match self {
            Self::ChooseFolder => "Choose a sync folder.",
            Self::Unavailable => {
                "The sync folder is unavailable. Check its permissions and cloud provider."
            }
            Self::Missing => {
                "The sync file is missing. Check your other devices before replacing it."
            }
            Self::Locked => "The sync passphrase is incorrect or the file was changed.",
            Self::Unreadable => "The sync file is damaged or has an unknown format.",
            Self::Newer => "Update TamioX to read this sync file.",
            Self::TooLarge => "The sync file exceeds 32 MiB.",
            Self::Changed => "Your data changed. Refresh and try again.",
            Self::Passphrase => "Use at least 12 characters.",
            Self::Disabled => "Turn on sync first.",
            Self::HostKey => {
                "Different host keys were found. Review Known Hosts or disable host key sync."
            }
            Self::Conflict => "Possible sync conflict. Check the extra TamioX files in this folder before syncing.",
            Self::Temporary => "Sync is unavailable in a temporary vault.",
            Self::Sensitive => "This change contains a saved credential. Remove it before reviewing the change.",
            Self::Failed => "Could not sync data. Check the vault and try again.",
        }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}
impl std::error::Error for Issue {}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Kinds {
    servers: bool,
    identities: bool,
    snippets: bool,
    #[serde(default)]
    layouts: bool,
    forwards: bool,
    known: bool,
    settings: bool,
    #[serde(default, rename = "terminalInput")]
    terminal_input: bool,
    activity: bool,
}

impl Default for Kinds {
    fn default() -> Self {
        Self {
            servers: true,
            identities: true,
            snippets: true,
            layouts: false,
            forwards: true,
            known: true,
            settings: true,
            terminal_input: false,
            activity: true,
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize, PartialEq)]
struct Profile {
    directory: String,
    passphrase: String,
    kinds: Kinds,
    state: State,
    last_sync: u64,
    revision: String,
}

impl Drop for Profile {
    fn drop(&mut self) {
        self.passphrase.zeroize();
    }
}

impl Profile {
    fn load(vault: &Vault) -> Result<Self> {
        match vault.local.get("sync") {
            Some(value) => Ok(Self::deserialize(value)?),
            None => Ok(Self::default()),
        }
    }

    fn save(&self, vault: &mut Vault) -> Result<()> {
        vault
            .local
            .insert("sync".into(), serde_json::to_value(self)?);
        Ok(())
    }

    fn enabled(&self) -> bool {
        !self.passphrase.is_empty()
    }

    fn disable(&mut self) {
        self.passphrase.zeroize();
        self.state = State::default();
    }

    fn configure(&mut self, mut kinds: Kinds) {
        kinds.terminal_input &= kinds.settings;
        self.state.configure(self.kinds, kinds);
        self.kinds = kinds;
    }

    fn status(&self, directory: Option<&str>, default: Option<&Path>) -> SyncStatus {
        let mut directory = directory.unwrap_or(&self.directory).to_string();
        if directory.is_empty() {
            if let Some(path) = default {
                directory = path.to_string_lossy().into_owned();
            }
        }
        let same = directory == self.directory;
        let enabled = same && self.enabled();
        SyncStatus {
            enabled,
            is_icloud: default == Some(Path::new(&directory)),
            directory,
            kinds: self.kinds,
            last_sync: if same { self.last_sync } else { 0 },
            revision: String::new(),
            exists: false,
            status: if enabled { "syncing" } else { "off" },
            error: "",
            pending: if enabled {
                self.state.pending.clone()
            } else {
                vec![]
            },
            review: None,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncStatus {
    enabled: bool,
    directory: String,
    #[serde(rename = "isICloud")]
    is_icloud: bool,
    kinds: Kinds,
    exists: bool,
    revision: String,
    status: &'static str,
    last_sync: u64,
    error: &'static str,
    pending: Vec<Pending>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<Review>,
}

impl SyncStatus {
    fn finish(&mut self) {
        self.status = if self.pending.is_empty() {
            "synced"
        } else {
            "pending"
        };
    }

    fn record(&mut self, remote: &Remote) {
        self.exists = remote.exists();
        self.revision.clone_from(&remote.revision);
    }

    fn fail(&mut self, issue: Issue) {
        self.error = issue.message();
        self.status = match issue {
            Issue::ChooseFolder | Issue::Unavailable => "unavailable",
            Issue::Missing => "missing",
            Issue::Locked => "locked",
            Issue::Unreadable => "unreadable",
            Issue::Newer => "newer",
            _ => "failed",
        };
    }
}

#[derive(Default, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Enable,
    Disable,
    Configure,
    Replace,
    Change,
    Delete,
    Approve,
    #[default]
    Now,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    action: Action,
    directory: Option<String>,
    kinds: Option<Kinds>,
    #[serde(default)]
    revision: String,
    #[serde(default)]
    passphrase: String,
    approval: Option<Approval>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    choice: Choice,
    revision: String,
}

fn review_revision(db: &Store, choice: &Choice) -> Result<String> {
    let nonce = db.revision()?.context(Issue::Changed)?;
    Ok(file::digest(&serde_json::to_vec(&(nonce, choice))?))
}

impl Drop for Request {
    fn drop(&mut self) {
        self.passphrase.zeroize();
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct Round<'a> {
    db: &'a Store,
    previous: &'a Profile,
    folder: Folder,
    remote: Remote,
}

impl<'a> Round<'a> {
    fn read(
        db: &'a Store,
        previous: &'a Profile,
        default: Option<&Path>,
        request: &Request,
        status: &mut SyncStatus,
    ) -> Result<Self> {
        let folder = Folder::select(&status.directory, default)?;
        let remote = folder.read()?;
        status.record(&remote);
        if !matches!(request.action, Action::Configure | Action::Now) {
            // A destructive prompt only authorizes the version the user saw.
            ensure!(request.revision == remote.revision, Issue::Changed);
            if let Err(error) = remote.inspect() {
                ensure!(Issue::from(&error) != Issue::Newer, Issue::Newer);
            }
        }
        Ok(Self {
            db,
            previous,
            folder,
            remote,
        })
    }

    fn delete(self) -> Result<Profile> {
        ensure!(self.remote.exists(), Issue::Missing);
        let (disabled, update) = self.db.prepare(|vault| {
            let mut local = Profile::load(vault)?;
            ensure!(local == *self.previous, Issue::Changed);
            local.disable();
            local.revision.clear();
            local.last_sync = 0;
            local.save(vault)?;
            Ok(local)
        })?;
        let finish = self
            .folder
            .prepare_publish(&self.remote.revision, Change::Delete)?;
        self.db.commit_with(update, finish)?;
        Ok(disabled)
    }

    fn merge(
        self,
        directory: &str,
        request: &Request,
        cache: &mut Option<Key>,
    ) -> Result<(Profile, Changes)> {
        let creating = request.action == Action::Enable
            && !self.remote.exists()
            && (self.previous.directory != directory || self.previous.revision.is_empty());
        let reset = creating || request.action == Action::Replace;
        let mut next = self.previous.clone();
        if reset || !next.enabled() {
            next.state = State::default();
        }
        if matches!(request.action, Action::Enable | Action::Replace) {
            next.directory = directory.into();
            next.configure(request.kinds.context(Issue::Failed)?);
            next.passphrase.zeroize();
            next.passphrase.clone_from(&request.passphrase);
        }
        let document = if reset {
            Document::default()
        } else {
            self.remote.open(&next.passphrase, cache)?
        };
        // A normal password change merges first under the old key, keeping
        // peer edits and data in locally disabled categories intact.
        let rotate = reset || request.action == Action::Change;
        if request.action == Action::Change {
            next.passphrase.zeroize();
            next.passphrase.clone_from(&request.passphrase);
        }
        let fresh = rotate.then(|| Key::fresh(&next.passphrase));
        let key = fresh.as_ref().or(cache.as_ref()).context(Issue::Failed)?;
        let approval = if request.action == Action::Approve {
            ensure!(request.revision == self.previous.revision, Issue::Changed);
            Some(request.approval.as_ref().context(Issue::Changed)?)
        } else {
            None
        };
        let changes = self.commit(document, &mut next, key, rotate, approval)?;
        if fresh.is_some() {
            *cache = fresh;
        }
        Ok((next, changes))
    }

    fn commit(
        &self,
        mut document: Document,
        next: &mut Profile,
        key: &Key,
        rotate: bool,
        approval: Option<&Approval>,
    ) -> Result<Changes> {
        let timestamp = now();
        let ((changes, upload, commit), prepared) = self.db.prepare(|vault| {
            ensure!(Profile::load(vault)? == *self.previous, Issue::Changed);
            if let Some(approval) = approval {
                next.state.approve(vault, &approval.choice)?;
            }
            let mut changes = document.merge(vault, &mut next.state, next.kinds, timestamp)?;
            if let Some(approval) = approval {
                if matches!(approval.choice, Choice::Terminal(_)) {
                    changes.preferences = vault.local.get("preferences").cloned();
                } else {
                    changes.catalog = true;
                }
            }
            let upload = (rotate || changes.upload)
                .then(|| key.seal(&document))
                .transpose()?;
            next.revision = upload
                .as_deref()
                .map(file::digest)
                .unwrap_or_else(|| self.remote.revision.clone());
            // Do not invalidate a backup/import preview on every idle poll.
            let commit = *next != *self.previous
                || changes.catalog
                || changes.preferences.is_some()
                || upload.is_some();
            if next.state.pending.is_empty() {
                next.last_sync = timestamp;
            }
            if commit {
                next.save(vault)?;
            }
            Ok((changes, upload, commit))
        })?;
        if let Some(approval) = approval {
            // Prepared updates compare the original ciphertext again at
            // commit, so both this preview and subsequent edits are covered.
            ensure!(
                review_revision(self.db, &approval.choice)? == approval.revision,
                Issue::Changed
            );
        }
        if commit {
            let staged = upload
                .as_deref()
                .map(|bytes| self.folder.stage(bytes))
                .transpose()?;
            let change = staged.map(Change::Replace).unwrap_or(Change::Check);
            // All expensive I/O finishes before taking the SQLite write lock.
            let finish = self.folder.prepare_publish(&self.remote.revision, change)?;
            self.db.commit_with(prepared, finish)?;
        }
        Ok(changes)
    }
}

struct Observation {
    nonce: Option<Vec<u8>>,
    folder: Option<Folder>,
    marker: Option<Marker>,
    checked: Instant,
}

#[derive(Default)]
struct Engine {
    key: Option<Key>,
    observed: Option<Observation>,
    last: Option<SyncStatus>,
}

impl Engine {
    fn preview(
        &self,
        profile: &Profile,
        directory: Option<&str>,
        default: Option<&Path>,
    ) -> SyncStatus {
        let mut status = profile.status(directory, default);
        // Opening Settings alone is not consent to access a cloud directory.
        if directory.is_none() && !profile.enabled() {
            return status;
        }
        let mut inspect = || -> Result<()> {
            let folder = Folder::select(&status.directory, default)?;
            let remote = folder.read()?;
            status.record(&remote);
            if !remote.exists() {
                ensure!(
                    status.directory != profile.directory || profile.revision.is_empty(),
                    Issue::Missing
                );
            } else {
                remote.inspect()?;
                if status.enabled {
                    if let Some(last) = self.last.as_ref().filter(|s| {
                        s.directory == status.directory
                            && s.revision == status.revision
                            && s.enabled
                    }) {
                        status.status = last.status;
                        status.error = last.error;
                        status.last_sync = status.last_sync.max(last.last_sync);
                    } else if profile.revision == remote.revision {
                        status.finish();
                    }
                }
            }
            Ok(())
        };
        if let Err(error) = inspect() {
            status.fail(Issue::from(&error));
        }
        status
    }

    fn run(
        &mut self,
        db: &Store,
        default: Option<&Path>,
        request: &Request,
        progress: impl FnOnce(&SyncStatus),
    ) -> Result<(SyncStatus, Changes)> {
        let mut profile = Profile::load(db.snapshot()?.as_ref())?;
        let action = request.action;
        if matches!(action, Action::Disable | Action::Configure) {
            // These actions are local. An offline, locked or full cloud drive
            // must never prevent a user from opting out.
            db.update(|vault| {
                profile = Profile::load(vault)?;
                if action == Action::Disable {
                    profile.disable();
                } else {
                    profile.configure(request.kinds.context(Issue::Failed)?);
                }
                profile.save(vault)
            })?;
        }
        let mut status = profile.status(request.directory.as_deref(), default);
        if !profile.enabled() && !matches!(action, Action::Enable | Action::Replace) {
            self.key = None;
            ensure!(
                matches!(action, Action::Disable | Action::Configure),
                Issue::Disabled
            );
            return Ok((status, Changes::default()));
        }
        if profile.enabled() {
            ensure!(status.directory == profile.directory, Issue::Changed);
        }
        if matches!(action, Action::Enable | Action::Change | Action::Replace) {
            ensure!(request.passphrase.chars().count() >= 12, Issue::Passphrase);
        }
        let attempt = || -> Result<Changes> {
            let round = Round::read(db, &profile, default, request, &mut status)?;
            if action == Action::Delete {
                let disabled = round.delete()?;
                self.key = None;
                status = disabled.status(None, default);
                return Ok(Changes::default());
            }
            if status.enabled {
                progress(&status);
            }
            let (next, changes) = round.merge(&status.directory, request, &mut self.key)?;
            status = next.status(None, default);
            status.revision.clone_from(&next.revision);
            status.exists = true;
            status.finish();
            Ok(changes)
        };
        match attempt() {
            Ok(changes) => Ok((status, changes)),
            Err(error) if matches!(action, Action::Configure | Action::Now) => {
                status.fail(Issue::from(&error));
                Ok((status, Changes::default()))
            }
            Err(error) => {
                if !profile.enabled() {
                    self.key = None;
                }
                Err(error)
            }
        }
    }

    fn poll(&mut self, db: &Store, default: Option<&Path>) -> Result<bool> {
        let nonce = db.revision()?;
        if let Some(last) = self.observed.as_ref().filter(|s| s.nonce == nonce) {
            let Some(folder) = &last.folder else {
                return Ok(false);
            };
            // Periodically recheck even if a cloud provider preserves mtimes.
            if last.checked.elapsed() < Duration::from_secs(30)
                && folder.marker().is_ok_and(|marker| marker == last.marker)
            {
                return Ok(false);
            }
        }
        let profile = Profile::load(db.snapshot()?.as_ref())?;
        if !profile.enabled() {
            self.key = None;
            self.observed = Some(Observation {
                nonce,
                folder: None,
                marker: None,
                checked: Instant::now(),
            });
            return Ok(false);
        }
        let folder = Folder::select(&profile.directory, default)?;
        let marker = folder.marker().ok().flatten();
        // Observe BEFORE the round so concurrent edits aren't lost in the
        // interval between committing and recording the next polling marker.
        self.observed = Some(Observation {
            nonce,
            folder: Some(folder),
            marker,
            checked: Instant::now(),
        });
        Ok(true)
    }
}

#[derive(Default)]
pub(crate) struct SyncService(Mutex<Engine>);

fn default_folder(app: &AppHandle) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return app
            .path()
            .home_dir()
            .ok()
            .map(|p| p.join("Library/Mobile Documents/com~apple~CloudDocs/TamioX"));
    }
    None
}

fn drive(app: &AppHandle, db: &Store, request: Option<Request>) -> Result<Option<SyncStatus>> {
    ensure!(!db.is_temporary(), Issue::Temporary);
    let service = app.state::<SyncService>();
    let mut engine = service.0.lock().map_err(|_| Issue::Failed)?;
    let default = default_folder(app);
    let automatic = request.is_none();
    if automatic && !engine.poll(db, default.as_deref())? {
        return Ok(None);
    }
    if !automatic {
        engine.observed = None;
    }
    let request = request.unwrap_or_default();
    let (status, changes) = engine.run(db, default.as_deref(), &request, |status| {
        if matches!(request.action, Action::Now | Action::Configure) {
            let _ = app.emit("sync-status", status);
        }
    })?;
    if status.error == Issue::Changed.message() || status.error == Issue::Failed.message() {
        // A local contention error may be transient with unchanged files.
        engine.observed = None;
    }
    if changes.catalog {
        crate::reconcile_connections(app, &db.catalog()?);
        let _ = app.emit("catalog-changed", ());
    }
    if let Some(preferences) = changes.preferences {
        if preferences
            .get("monitor")
            .and_then(serde_json::Value::as_bool)
            == Some(false)
        {
            app.state::<crate::monitor::LiveMetrics>()
                .disable_background(&db.catalog()?);
        }
        if let Some(seconds) = preferences["interval"].as_u64() {
            app.state::<crate::monitor::LiveMetrics>()
                .set_interval(seconds);
        }
        let _ = app.emit("preferences-changed", preferences);
    }
    let _ = app.emit("sync-status", &status);
    engine.last = Some(status.clone());
    Ok(Some(status))
}

pub(crate) fn start(app: AppHandle) {
    let window = app.get_webview_window("main");
    let (wake, focused) = std::sync::mpsc::sync_channel(1);
    if let Some(window) = window {
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Focused(true)) {
                let _ = wake.try_send(());
            }
        });
    }
    std::thread::spawn(move || loop {
        // Let normal startup unlock the vault. A disabled background service
        // must never trigger a keyring prompt on its own.
        if let Some(db) = app.state::<OnceLock<Store>>().get() {
            let _ = drive(&app, db, None);
        }
        match focused.recv_timeout(Duration::from_secs(2)) {
            Ok(()) => {
                // A folder provider may replace a file while preserving its
                // timestamp. Re-read it once when the window regains focus.
                if let Ok(mut engine) = app.state::<SyncService>().0.lock() {
                    engine.observed = None;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    });
}

#[tauri::command]
pub(crate) async fn shared_layouts(app: AppHandle) -> Reply<Vec<serde_json::Value>> {
    blocking(move || {
        let vault = crate::snapshot(&app)?;
        let profile = Profile::load(&vault)?;
        if !profile.kinds.layouts || profile.directory.is_empty() {
            return Ok(vec![]);
        }
        Ok(profile.state.received.values().cloned().collect())
    })
    .await
}

#[tauri::command]
pub(crate) async fn sync_status(
    app: AppHandle,
    window: tauri::WebviewWindow,
    directory: Option<String>,
    review: Option<Choice>,
) -> Reply<SyncStatus> {
    blocking(move || {
        let service = app.state::<SyncService>();
        let engine = service.0.lock().map_err(|_| Issue::Failed)?;
        let db = crate::store(&app)?;
        ensure!(!db.is_temporary(), Issue::Temporary);
        let revision = review
            .as_ref()
            .map(|choice| review_revision(db, choice))
            .transpose()?;
        let vault = db.snapshot()?;
        let profile = Profile::load(&vault)?;
        let mut status = engine.preview(
            &profile,
            directory.as_deref(),
            default_folder(&app).as_deref(),
        );
        if let (Some(choice), Some(revision)) = (review, revision) {
            ensure!(
                window.label() == "main"
                    && window.is_focused().unwrap_or(false)
                    && status.enabled
                    && status.status == "pending"
                    && status.revision == profile.revision
                    && review_revision(db, &choice)? == revision,
                Issue::Changed
            );
            // Command text is returned only for this focused review request,
            // never via a broadcast status update.
            status.review = Some(profile.state.review(&vault, choice, revision)?);
        }
        Ok(status)
    })
    .await
}

#[tauri::command]
pub(crate) async fn sync_action(
    app: AppHandle,
    window: tauri::WebviewWindow,
    request: Request,
) -> Reply<SyncStatus> {
    blocking(move || {
        if request.action == Action::Approve {
            ensure!(
                window.label() == "main" && window.is_focused().unwrap_or(false),
                Issue::Changed
            );
        }
        drive(&app, crate::store(&app)?, Some(request))
            .map_err(|error| Issue::from(&error))?
            .context(Issue::Failed)
    })
    .await
}

#[tauri::command]
pub(crate) fn sync_generate() -> String {
    // Four-character groups are easier to type on a second device. Use
    // enough groups to preserve the previous generator's 256 bits of entropy.
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut generated = String::with_capacity(64);
    let mut rng = OsRng;
    for i in 0..52 {
        if i > 0 && i % 4 == 0 {
            generated.push('-');
        }
        loop {
            let index = (rng.next_u32() & 31) as usize;
            if let Some(&letter) = ALPHABET.get(index) {
                generated.push(letter as char);
                break;
            }
        }
    }
    generated
}

#[tauri::command]
pub(crate) async fn sync_reveal(window: tauri::WebviewWindow, app: AppHandle) -> Reply<String> {
    blocking(move || {
        ensure!(
            window.label() == "main" && window.is_focused().unwrap_or(false),
            Issue::Failed
        );
        let db = crate::store(&app)?;
        ensure!(!db.is_temporary(), Issue::Temporary);
        let mut profile = Profile::load(db.snapshot()?.as_ref())?;
        ensure!(profile.enabled(), Issue::Disabled);
        Ok(std::mem::take(&mut profile.passphrase))
    })
    .await
}
