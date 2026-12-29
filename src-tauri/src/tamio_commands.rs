use crate::{
    blocking, store,
    store::{Catalog, PreparedUpdate},
    tamio_import::Summary,
    tamio_source, tamio_sync, Reply,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};
use zeroize::Zeroizing;

const EXPIRED: &str = "This preview has expired. Preview the import again.";
const BUSY: &str = "Another Tamio import is in progress.";
const LIFETIME: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(crate) struct Imports(Mutex<Option<Pending>>);
struct Pending {
    token: String,
    created: Instant,
    update: PreparedUpdate,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    token: String,
    #[serde(flatten)]
    summary: Summary,
}

impl Imports {
    fn preview(
        &self,
        prepare: impl FnOnce() -> Result<(Summary, PreparedUpdate)>,
    ) -> Result<Preview> {
        let mut slot = self.0.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        *slot = None;
        let (summary, update) = prepare()?;
        let mut token = String::new();
        if summary.additions() > 0 {
            token = uuid::Uuid::new_v4().to_string();
            *slot = Some(Pending {
                token: token.clone(),
                created: Instant::now(),
                update,
            });
        }
        Ok(Preview { token, summary })
    }

    fn consume(&self, token: &str) -> Result<PreparedUpdate> {
        let mut slot = self.0.try_lock().map_err(|_| anyhow::anyhow!(BUSY))?;
        ensure!(slot.as_ref().is_some_and(|p| p.token == token), EXPIRED);
        let pending = slot.take().context(EXPIRED)?;
        ensure!(pending.created.elapsed() < LIFETIME, EXPIRED);
        Ok(pending.update)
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
pub(crate) async fn tamio_preview(
    window: WebviewWindow,
    app: AppHandle,
    source: String,
    path: PathBuf,
    password: String,
) -> Reply<Preview> {
    let password = Zeroizing::new(password);
    desktop_only(&window)?;
    blocking(move || {
        app.state::<Imports>().preview(|| {
            let data = match source.as_str() {
                "local" => tamio_source::load_local()?,
                "sync" => tamio_sync::load_file(&path, &password)?,
                _ => anyhow::bail!("Invalid Tamio data."),
            };
            drop(password);
            store(&app)?.prepare(|vault| data.merge(vault))
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn tamio_commit(
    window: WebviewWindow,
    app: AppHandle,
    token: String,
) -> Reply<Catalog> {
    desktop_only(&window)?;
    blocking(move || {
        let update = app.state::<Imports>().consume(&token)?;
        store(&app)?.commit(update)
    })
    .await
}

#[tauri::command]
pub(crate) fn tamio_cancel(app: AppHandle, token: String) {
    let _ = app.state::<Imports>().consume(&token);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tamio_import::decode_sync;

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
        state.0.lock().unwrap().as_mut().unwrap().created -= LIFETIME;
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
}
