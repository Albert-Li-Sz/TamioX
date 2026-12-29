#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agent;
mod backup;
mod files;
mod forward;
mod session;
mod ssh;
mod store;
mod tamio_commands;
mod tamio_import;
mod tamio_source;
mod tamio_sync;
mod tray;

use anyhow::Result;
use session::{Event, Input, Jobs};
use std::sync::OnceLock;
use store::{Catalog, Credential, Edit, Store, Vault};
use tauri::{ipc::Channel, AppHandle, Manager};

type Reply<T> = Result<T, String>;
fn message(e: anyhow::Error) -> String {
    format!("{e:#}")
}
fn store(app: &AppHandle) -> Result<&Store> {
    let slot = app.state::<OnceLock<Store>>().inner();
    if let Some(db) = slot.get() {
        return Ok(db);
    }
    let db = Store::open(&app.path().app_data_dir()?, &app.config().identifier)?;
    let _ = slot.set(db);
    Ok(slot.get().unwrap())
}
fn snapshot(app: &AppHandle) -> Result<Vault> {
    store(app)?.snapshot()
}
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(message)
}
#[tauri::command]
async fn catalog(app: AppHandle) -> Reply<Catalog> {
    blocking(move || Ok(snapshot(&app)?.catalog)).await
}
#[tauri::command]
async fn edit(app: AppHandle, edit: Edit, secret: Option<Credential>) -> Reply<Catalog> {
    blocking(move || {
        let mut secret = secret;
        // A path typed in the private key field is resolved once, only on a manual edit.
        // A pasted OpenSSH config or a restored backup must never trigger a file read.
        let key_input = matches!(
            &edit,
            Edit::Host(store::Host {
                auth: store::Auth::Key,
                ..
            }) | Edit::Identity(store::Identity {
                auth: store::Auth::Key,
                ..
            })
        );
        if key_input {
            if let Some(credential) = &mut secret {
                credential.import_key(&app.path().home_dir()?)?;
            }
        }
        store(&app)?.update(|v| v.edit(edit, secret))
    })
    .await
}
#[tauri::command]
async fn probe(app: AppHandle, host: String) -> Reply<String> {
    blocking(move || snapshot(&app)?.login(&host)?.probe()).await
}
#[tauri::command]
async fn inspect(app: AppHandle, host: String, view: String) -> Reply<String> {
    blocking(move || ssh::inspect(&snapshot(&app)?.login(&host)?.connect()?, &view)).await
}
#[tauri::command]
fn watch(app: AppHandle, id: String, host: String, events: Channel<Event>) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            session::monitor(snapshot(&app)?.login(&host)?, rx, events)
        })
        .map_err(message)
}
#[tauri::command]
fn terminal(
    app: AppHandle,
    id: String,
    host: Option<String>,
    cols: u16,
    rows: u16,
    events: Channel<Event>,
) -> Reply<()> {
    let jobs = app.state::<Jobs>().inner().clone();
    jobs.start(id, events, move |rx, events| {
        if let Some(host) = host {
            let vault = snapshot(&app)?;
            let login = vault.login(&host)?;
            let startup = vault
                .catalog
                .snippets
                .iter()
                .find(|s| s.id == login.host.startup)
                .map(|s| s.code.clone())
                .unwrap_or_default();
            drop(vault);
            session::remote(login, startup, cols, rows, rx, events)
        } else {
            session::local(cols, rows, app.path().home_dir()?, rx, events)
        }
    })
    .map_err(message)
}
#[tauri::command]
fn input(app: AppHandle, id: String, data: Option<String>, size: Option<(u16, u16)>) -> Reply<()> {
    let msg = if let Some(data) = data {
        Input::Data(data.into_bytes())
    } else if let Some((cols, rows)) = size {
        Input::Size(cols, rows)
    } else {
        Input::Stop
    };
    app.state::<Jobs>().send(&id, msg).map_err(message)
}

fn main() {
    tauri::Builder::default()
        .manage(OnceLock::<Store>::new())
        .manage(Jobs::default())
        .manage(agent::Agent::default())
        .manage(tamio_commands::Imports::default())
        .setup(|app| {
            if std::env::args_os().any(|v| v == "--mcp") {
                let handle = app.handle().clone();
                std::thread::spawn(move || agent::serve(handle));
            } else if let Err(error) = tray::setup(app) {
                eprintln!("Tray is unavailable: {error}");
            }
            Ok(())
        })
        .on_page_load(|window, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                window.state::<Jobs>().close();
            }
        })
        .invoke_handler(tauri::generate_handler![
            catalog,
            edit,
            probe,
            inspect,
            watch,
            terminal,
            input,
            files::browse,
            files::transfer,
            forward::forward,
            agent::agent_status,
            agent::decide,
            backup::backup,
            tamio_commands::tamio_local_available,
            tamio_commands::tamio_preview,
            tamio_commands::tamio_commit,
            tamio_commands::tamio_cancel
        ])
        .run(tauri::generate_context!())
        .expect("TamioX could not start");
}
