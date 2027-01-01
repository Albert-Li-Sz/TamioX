use crate::{
    blocking, openssh, store,
    store::{Catalog, PreparedUpdate},
    tamio_import::{ImportOptions, Summary},
    tamio_source, tamio_sync, Reply,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use zeroize::Zeroizing;

const EXPIRED: &str = "This preview has expired. Preview the import again.";
const BUSY: &str = "Another Tamio import is in progress.";
const LIFETIME: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(crate) struct Imports {
    pending: Mutex<Option<Pending>>,
    review: Mutex<Option<(Instant, openssh::Scan)>>,
    native: Mutex<NativeState>,
    idle: Condvar,
}

#[derive(Default)]
struct NativeState {
    closing: bool,
    active: Option<Arc<AtomicBool>>,
}

struct Resolving<'a>(&'a Imports);

impl Drop for Resolving<'_> {
    fn drop(&mut self) {
        let mut state = self.0.native.lock().unwrap_or_else(|e| e.into_inner());
        state.active = None;
        self.0.idle.notify_all();
    }
}
struct Pending {
    token: String,
    created: Instant,
    update: PreparedUpdate,
    needs_review: bool,
    preferences: bool,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    token: String,
    #[serde(rename = "needsReview")]
    needs_review: bool,
    #[serde(flatten)]
    summary: Summary,
}

impl Imports {
    fn begin_resolution(&self, cancelled: Arc<AtomicBool>) -> Result<Resolving<'_>> {
        let mut state = self.native.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(!state.closing && state.active.is_none(), BUSY);
        state.active = Some(cancelled);
        Ok(Resolving(self))
    }

    pub(crate) fn close(&self) {
        let mut state = self.native.lock().unwrap_or_else(|e| e.into_inner());
        state.closing = true;
        if let Some(active) = &state.active {
            active.store(true, Ordering::Release);
            // Give the resolver time to reap its process group and remove the
            // temporary snapshot before the desktop process exits.
            drop(
                self.idle
                    .wait_timeout_while(state, Duration::from_secs(1), |s| s.active.is_some()),
            );
        }
    }

    fn preview(
        &self,
        prepare: impl FnOnce() -> Result<(Summary, PreparedUpdate)>,
    ) -> Result<Preview> {
        let mut slot = self.pending.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        *slot = None;
        let (summary, update) = prepare()?;
        let mut token = String::new();
        let needs_review = summary.requires_review();
        if summary.additions() > 0 {
            token = uuid::Uuid::new_v4().to_string();
            *slot = Some(Pending {
                token: token.clone(),
                created: Instant::now(),
                update,
                needs_review,
                preferences: !summary.preferences.is_empty(),
            });
        }
        Ok(Preview {
            token,
            summary,
            needs_review,
        })
    }

    #[cfg(test)]
    fn consume(&self, token: &str) -> Result<PreparedUpdate> {
        Ok(self.confirm(token, false)?.update)
    }

    fn confirm(&self, token: &str, reviewed: bool) -> Result<Pending> {
        let mut slot = self.pending.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        ensure!(slot.as_ref().is_some_and(|p| p.token == token), EXPIRED);
        let pending = slot.take().context(EXPIRED)?;
        ensure!(pending.created.elapsed() < LIFETIME, EXPIRED);
        ensure!(
            !pending.needs_review || reviewed,
            "Review the import warnings before saving."
        );
        Ok(pending)
    }
}

fn desktop_only(window: &WebviewWindow) -> Reply<()> {
    if window.label() != "main" || std::env::args_os().any(|a| a == "--mcp") {
        return Err("Import is only available in the desktop window.".into());
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn tamio_local_available() -> bool {
    cfg!(target_os = "macos")
}

#[tauri::command]
pub(crate) async fn openssh_sources(
    window: WebviewWindow,
    app: AppHandle,
) -> Reply<Vec<openssh::SavedSource>> {
    desktop_only(&window)?;
    blocking(move || Ok(openssh::saved_sources(store(&app)?.snapshot()?.as_ref()))).await
}

#[tauri::command]
pub(crate) async fn openssh_scan(
    window: WebviewWindow,
    app: AppHandle,
    path: Option<PathBuf>,
    text: String,
    approved: Vec<PathBuf>,
    system: bool,
    options: Option<openssh::ScanOptions>,
) -> Reply<openssh::Scan> {
    desktop_only(&window)?;
    blocking(move || {
        let state = app.state::<Imports>();
        let mut review = state.review.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        if let Some((_, scan)) = review.take() {
            scan.cancel();
        }
        let scan = openssh::scan_with_options(
            path,
            text,
            approved,
            system,
            options.unwrap_or_default(),
            store(&app)?.snapshot()?.as_ref(),
        )?;
        if !scan.token.is_empty() {
            *review = Some((Instant::now(), scan.clone()));
        }
        Ok(scan)
    })
    .await
}

#[tauri::command]
pub(crate) async fn openssh_resolve(
    window: WebviewWindow,
    app: AppHandle,
    token: String,
    trusted: bool,
) -> Reply<openssh::Scan> {
    desktop_only(&window)?;
    blocking(move || {
        let state = app.state::<Imports>();
        let (snapshot, _active) = {
            let mut review = state.review.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
            let (created, scan) = review.as_mut().context(EXPIRED)?;
            ensure!(scan.token == token && created.elapsed() < LIFETIME, EXPIRED);
            let active = state.begin_resolution(scan.cancel_token())?;
            (scan.take_snapshot(trusted)?, active)
        };
        // Closing the sheet must be able to cancel a running resolver.
        let resolved = snapshot.resolve_native(store(&app)?.snapshot()?.as_ref())?;
        let mut review = state.review.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        ensure!(
            review.as_ref().is_some_and(|(_, scan)| scan.token == token),
            EXPIRED
        );
        *review = Some((Instant::now(), resolved.clone()));
        Ok(resolved)
    })
    .await
}

#[tauri::command]
pub(crate) async fn openssh_public_key(
    window: WebviewWindow,
    app: AppHandle,
    token: String,
    alias: String,
    hint_index: Option<usize>,
    path: Option<PathBuf>,
    approved: bool,
) -> Reply<openssh::PublicMatch> {
    desktop_only(&window)?;
    blocking(move || {
        let state = app.state::<Imports>();
        let review = state.review.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        let (created, scan) = review.as_ref().context(EXPIRED)?;
        ensure!(scan.token == token && created.elapsed() < LIFETIME, EXPIRED);
        scan.match_public_key(
            store(&app)?.snapshot()?.as_ref(),
            &alias,
            hint_index,
            path,
            approved,
        )
    })
    .await
}

#[tauri::command]
pub(crate) async fn openssh_preview(
    window: WebviewWindow,
    app: AppHandle,
    token: String,
    selections: Vec<openssh::Selection>,
) -> Reply<Preview> {
    desktop_only(&window)?;
    blocking(move || {
        let state = app.state::<Imports>();
        let review = state.review.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        let (created, scan) = review.as_ref().context(EXPIRED)?;
        ensure!(scan.token == token && created.elapsed() < LIFETIME, EXPIRED);
        state.preview(|| store(&app)?.prepare(|vault| scan.merge(selections, vault)))
    })
    .await
}

#[tauri::command]
pub(crate) async fn tamio_preview(
    window: WebviewWindow,
    app: AppHandle,
    source: String,
    path: PathBuf,
    password: String,
    options: Option<ImportOptions>,
) -> Reply<Preview> {
    let password = Zeroizing::new(password);
    desktop_only(&window)?;
    blocking(move || {
        app.state::<Imports>().preview(|| {
            let options = options.unwrap_or_default();
            let data = match source.as_str() {
                "local" => tamio_source::load_local(&options)?,
                "sync" => tamio_sync::load_selected(&path, &password, &options)?,
                _ => anyhow::bail!("Invalid Tamio data."),
            };
            drop(password);
            store(&app)?.prepare(|vault| data.merge_selected(vault, &options))
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn tamio_commit(
    window: WebviewWindow,
    app: AppHandle,
    token: String,
    reviewed: Option<bool>,
) -> Reply<Catalog> {
    desktop_only(&window)?;
    blocking(move || {
        let pending = app
            .state::<Imports>()
            .confirm(&token, reviewed.unwrap_or(false))?;
        let db = store(&app)?;
        let catalog = db.commit(pending.update)?;
        crate::reconcile_connections(&app, &catalog);
        if pending.preferences {
            if let Ok(vault) = db.snapshot() {
                if let Some(prefs) = vault.local.get("preferences") {
                    let _ = app.emit("preferences-changed", prefs);
                }
            }
        }
        Ok(catalog)
    })
    .await
}

#[tauri::command]
pub(crate) fn tamio_cancel(app: AppHandle, token: String) {
    let state = app.state::<Imports>();
    let _ = state.confirm(&token, true);
    if let Ok(mut review) = state.review.try_lock() {
        if let Some((_, scan)) = review.take_if(|(_, scan)| scan.token == token) {
            scan.cancel();
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tamio_import::decode_sync;

    #[test]
    fn shutdown_cancels_native_work_and_refuses_new_requests() -> Result<()> {
        let imports = Imports::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let active = imports.begin_resolution(cancelled.clone())?;
        assert!(imports.begin_resolution(cancelled.clone()).is_err());
        std::thread::scope(|workers| {
            workers.spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !cancelled.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(cancelled.load(Ordering::Acquire));
                drop(active);
            });
            imports.close();
        });
        assert!(imports
            .begin_resolution(Arc::new(AtomicBool::new(false)))
            .is_err());
        Ok(())
    }

    #[test]
    fn previews_are_single_use_and_expire_without_writing() -> Result<()> {
        let store = store::Store::memory_store()?;
        let state = Imports::default();
        let id = uuid::Uuid::new_v4().to_string();
        let document = serde_json::to_vec(&serde_json::json!({
            "machines":{&id:{"value":{"id":id,"remoteAddress":"internal.test","remotePort":"22"}}}
        }))?;
        let preview = || state.preview(|| store.prepare(|v| decode_sync(&document)?.merge(v)));
        let canceled = preview()?;
        drop(state.consume(&canceled.token)?);
        assert!(state.consume(&canceled.token).is_err());
        let expired = preview()?;
        state.pending.lock().unwrap().as_mut().unwrap().created -= LIFETIME;
        assert!(state.consume(&expired.token).is_err());
        let old = preview()?;
        let current = preview()?;
        let reply = serde_json::to_value(&current)?;
        assert_eq!(reply["pendingAuth"], 1);
        assert!(!reply.to_string().contains("internal.test"));
        assert!(state.consume(&old.token).is_err());
        assert!(store.snapshot()?.catalog.hosts.is_empty());
        let catalog = store.commit(state.consume(&current.token)?)?;
        assert_eq!(catalog.hosts.len(), 1);
        assert!(state.consume(&current.token).is_err());
        let duplicate = preview()?;
        assert!(duplicate.token.is_empty());
        assert!(state.consume("").is_err());
        Ok(())
    }

    #[test]
    fn sensitive_updates_need_separate_approval_even_with_a_valid_token() -> Result<()> {
        let store = store::Store::memory_store()?;
        let state = Imports::default();
        let id = uuid::Uuid::new_v4().to_string();
        let document = serde_json::to_vec(&serde_json::json!({
            "machines":{&id:{"value":{"id":id,"remoteAddress":"example.test","remotePort":"22",
                "attachment":{"proxy.command":"nc %h %p","auth":"none"}}}}
        }))?;
        let preview = || state.preview(|| store.prepare(|v| decode_sync(&document)?.merge(v)));
        let declined = preview()?;
        assert!(declined.needs_review);
        assert!(state.confirm(&declined.token, false).is_err());
        assert!(store.snapshot()?.catalog.hosts.is_empty());
        let approved = preview()?;
        let update = state.confirm(&approved.token, true)?.update;
        store.commit(update)?;
        let saved = store.snapshot()?;
        assert_eq!(saved.host(&id)?.proxy, "nc %h %p");
        assert!(saved.login(&id).is_err());
        Ok(())
    }
}
