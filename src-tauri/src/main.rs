#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "256"]
mod agent;
mod agent_setup;
mod agent_tools;
mod audit;
mod backup;
mod batch;
mod desktop;
mod file_backends;
mod file_native;
mod files;
mod forward;
mod keys;
#[cfg(target_os = "macos")]
mod menu;
mod monitor;
mod openssh;
mod protocols;
mod region_map;
mod remote_desktop;
mod session;
mod snippet_symbol;
mod ssh;
mod store;
mod sync;
mod tamio_commands;
mod tamio_import;
mod tamio_source;
mod tamio_sync;
mod terminal_paste;
mod tray;
mod update_workload;
mod updates;
mod workbench;

use anyhow::{ensure, Context, Result};
use session::{Event, Input, Jobs};
use std::{
    net::IpAddr,
    sync::{atomic::Ordering, Arc, Mutex, OnceLock},
    time::Duration,
};
use store::{Catalog, Credential, Edit, Store, Vault};
use tauri::{ipc::Channel, AppHandle, Manager};
use tauri_plugin_window_state::StateFlags;

type Reply<T> = Result<T, String>;
fn message(e: anyhow::Error) -> String {
    format!("{e:#}")
}
static OPEN: Mutex<()> = Mutex::new(());

fn store(app: &AppHandle) -> Result<&Store> {
    let slot = app.state::<OnceLock<Store>>().inner();
    if let Some(db) = slot.get() {
        return Ok(db);
    }
    // All services share one master key, including during the first concurrent launch.
    let _guard = OPEN.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(db) = slot.get() {
        return Ok(db);
    }
    let db = Store::open(&app.path().app_data_dir()?, &app.config().identifier)?;
    let _ = slot.set(db);
    Ok(slot.get().unwrap())
}
fn snapshot(app: &AppHandle) -> Result<Arc<Vault>> {
    store(app)?.snapshot()
}

// Edits from the GUI, import, sync and MCP share the same live connections.
// A delayed response must not tear down a route opened from a newer catalog.
fn reconcile_connections(app: &AppHandle, catalog: &Catalog) {
    static LAST: Mutex<u64> = Mutex::new(0);
    let mut last = LAST.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(generation) = catalog.generation {
        if generation <= *last {
            return;
        }
        *last = generation;
    }
    forward::reconcile(app, catalog);
    app.state::<monitor::LiveMetrics>().reconcile(app);
    app.state::<files::Browsers>().reconcile(catalog);
}
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(message)
}
#[tauri::command]
async fn catalog(app: AppHandle) -> Reply<Catalog> {
    blocking(move || {
        let catalog = store(&app)?.catalog()?;
        reconcile_connections(&app, &catalog);
        Ok(catalog)
    })
    .await
}
#[tauri::command]
async fn edit(
    app: AppHandle,
    edit: Edit,
    secret: Option<Credential>,
    trust_proxy: Option<bool>,
    credential_protocol: Option<store::Protocol>,
) -> Reply<Catalog> {
    blocking(move || {
        let mut secret = secret;
        // A path typed in the private key field is resolved once, only on a manual edit.
        // A pasted OpenSSH config or a restored backup must never trigger a file read.
        let key_input = match (&edit, credential_protocol) {
            (Edit::Host(host), Some(protocol)) => {
                host.for_protocol(protocol).auth == store::Auth::Key
            }
            (Edit::Host(host), None) => host.auth == store::Auth::Key,
            (Edit::Identity(identity), _) => identity.auth == store::Auth::Key,
            _ => false,
        };
        if key_input {
            if let Some(credential) = &mut secret {
                credential.import_key(&app.path().home_dir()?)?;
            }
        }
        let next = if let (Edit::Host(_), Some(protocol)) = (&edit, credential_protocol) {
            store(&app)?.edit_manual_protocol(
                edit,
                secret,
                trust_proxy.unwrap_or(false),
                protocol,
            )?
        } else {
            store(&app)?.edit_manual(edit, secret, trust_proxy.unwrap_or(false))?
        };
        reconcile_connections(&app, &next);
        Ok(next)
    })
    .await
}
#[tauri::command]
async fn probe(app: AppHandle, host: String) -> Reply<String> {
    blocking(move || snapshot(&app)?.ssh_login(&host)?.probe()).await
}
#[tauri::command]
async fn inspect(app: AppHandle, host: String, view: String) -> Reply<String> {
    blocking(move || ssh::inspect(&snapshot(&app)?.ssh_login(&host)?.connect()?, &view)).await
}
fn region_target(address: &str) -> Option<IpAddr> {
    // Check mapped IPv4 addresses before sending anything to the lookup service.
    let ip = address.trim().parse::<IpAddr>().ok()?.to_canonical();
    let excluded = match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_link_local()
                || v4.is_documentation()
                || matches!(
                    v4.octets(),
                    [0 | 224..=255, ..] | [100, 64..=127, ..] | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v6) => {
            v6.segments()[0] & 0xe000 != 0x2000 || v6.segments()[..2] == [0x2001, 0xdb8]
        }
    };
    (!ip.is_loopback() && !excluded).then_some(ip)
}

#[cfg(test)]
#[test]
fn region_lookups_exclude_internal_and_non_ip_targets() {
    for address in [
        "server.example",
        "127.0.0.1",
        "192.168.1.1",
        "100.65.0.1",
        "10.1.2.3",
        "169.254.1.1",
        "::1",
        "::ffff:10.0.0.1",
        "fe80::1",
        "fd00::1",
        "2001:db8::1",
        "203.0.113.3",
        "255.255.255.255",
        "ff02::1",
    ] {
        assert_eq!(region_target(address), None, "{address}");
    }
    assert!(region_target("8.8.8.8").is_some());
    assert!(region_target("2606:4700:4700::1111").is_some());
}

// Building a client loads the system trust store. Keep one for every lookup.
fn region_client() -> Result<&'static reqwest::blocking::Client> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(2))
                .build()
                .ok()
        })
        .as_ref()
        .context("IP region lookup is unavailable")
}

#[tauri::command]
async fn resolve_region(app: AppHandle, address: String) -> Reply<String> {
    blocking(move || {
        let Some(ip) = region_target(&address) else {
            return Ok(String::new());
        };
        let db = store(&app)?;
        if !db.snapshot()?.allow_region_lookup() {
            return Ok(String::new());
        }
        if let Some(code) = region_map::lookup(&app, ip)? {
            return Ok(code);
        }
        let key = ip.to_string();
        if let Ok(Some(code)) = db.region(&key) {
            return Ok(code);
        }
        let settings = db.snapshot()?;
        if !settings.allow_region_lookup()
            || settings
                .local
                .get(region_map::ONLINE)
                .and_then(|v| v.as_bool())
                != Some(true)
        {
            return Ok(String::new());
        }
        let response = region_client()?
            .get(format!("https://ipapi.co/{ip}/country/"))
            .send()?;
        ensure!(response.status().is_success(), "IP region lookup failed");
        let code = response.text()?.trim().to_ascii_uppercase();
        ensure!(
            code.len() == 2 && code.chars().all(|c| c.is_ascii_alphabetic()),
            "IP region lookup returned an invalid country code"
        );
        // A successful lookup still counts when only the cache write fails.
        let _ = db.remember_region(&key, &code);
        Ok(code)
    })
    .await
}
#[tauri::command]
fn watch(
    app: AppHandle,
    id: String,
    host: String,
    interval: Option<u64>,
    events: Channel<Event>,
) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            session::monitor(
                snapshot(&app)?.login_for_protocol(&host, store::Protocol::Ssh)?,
                interval.unwrap_or(3),
                rx,
                events,
                app.state::<monitor::LiveMetrics>().inner(),
            )
        })
        .map_err(message)
}
#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn terminal(
    app: AppHandle,
    id: String,
    host: Option<String>,
    protocol: Option<store::Protocol>,
    expected: Option<ssh::Expected>,
    directory: Option<String>,
    skip_startup: Option<bool>,
    tmux: Option<String>,
    create_tmux: Option<bool>,
    cols: u16,
    rows: u16,
    events: Channel<Event>,
) -> Reply<()> {
    let jobs = app.state::<Jobs>().inner().clone();
    jobs.start(id, events, move |rx, events| {
        if let Some(host) = host {
            let vault = snapshot(&app)?;
            let raw_login = protocol
                .map(|value| vault.login_for_protocol(&host, value))
                .unwrap_or_else(|| vault.login(&host))?;
            let login = if raw_login.host.protocol == store::Protocol::Ssh {
                expected
                    .ok_or_else(|| anyhow::anyhow!("Server changed."))?
                    .bind(raw_login)?
            } else {
                raw_login
            };
            let startup = vault
                .catalog
                .snippets
                .iter()
                .find(|s| {
                    login.host.protocol == store::Protocol::Ssh
                        && !skip_startup.unwrap_or(false)
                        && s.id == login.host.startup
                })
                .map(|s| s.code.clone())
                .unwrap_or_default();
            let startup = match tmux {
                Some(name) => {
                    ensure!(login.host.protocol == store::Protocol::Ssh, "SSH required.");
                    workbench::tmux_start(&name, create_tmux.unwrap_or(false))?
                }
                None => startup,
            };
            drop(vault);
            if login.host.protocol == store::Protocol::Ssh {
                session::remote_with_options(login, startup, directory, cols, rows, rx, events)
            } else {
                ensure!(
                    directory.is_none(),
                    "Remote folders are available for SSH sessions only."
                );
                protocols::terminal(login, cols, rows, rx, events)
            }
        } else {
            session::local(cols, rows, app.path().home_dir()?, rx, events)
        }
    })
    .map_err(message)
}
#[tauri::command]
fn input(
    app: AppHandle,
    id: String,
    data: Option<String>,
    binary: Option<Vec<u8>>,
    size: Option<(u16, u16)>,
    transfer: Option<session::zmodem::Choice>,
) -> Reply<()> {
    let msg = if let Some(choice) = transfer {
        Input::Transfer(choice)
    } else if let Some(data) = data {
        Input::Data(data.into_bytes())
    } else if let Some(data) = binary {
        Input::Data(data)
    } else if let Some((cols, rows)) = size {
        Input::Size(cols, rows)
    } else {
        Input::Stop
    };
    app.state::<Jobs>().send(&id, msg).map_err(message)
}

#[allow(deprecated)]
fn main() {
    // Several optional features bring both ring and aws-lc-rs into the same
    // process. Select ring before any FTP, WebDAV or desktop TLS connection
    // can construct a rustls client.
    let _ = rustls::crypto::ring::default_provider().install_default();
    if let Some(code) = agent_setup::install_cli() {
        std::process::exit(code);
    }
    let context = tauri::generate_context!();
    if updates::run_helper(&context.config().identifier)
        || agent::stdio(&context.config().identifier)
    {
        return;
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !args.iter().any(|arg| arg == "--mcp-host") {
                desktop::show(app);
            }
        }))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(if cfg!(target_os = "macos") {
                    StateFlags::SIZE
                } else {
                    StateFlags::POSITION | StateFlags::SIZE | StateFlags::MAXIMIZED
                })
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(file_native::init())
        .manage(OnceLock::<Store>::new())
        .manage(Jobs::default())
        .manage(monitor::LiveMetrics::default())
        .manage(agent::Agent::default())
        .manage(tamio_commands::Imports::default())
        .manage(desktop::Desktop::default())
        .manage(forward::Forwards::default())
        .manage(files::Browsers::default())
        .manage(remote_desktop::Sessions::default())
        .manage(sync::SyncService::default())
        .manage(updates::UpdateCenter::default())
        .setup(move |app| {
            agent::setup(app.handle().clone());
            sync::start(app.handle().clone());
            #[cfg(target_os = "macos")]
            menu::setup(app)?;
            if let Err(error) = tray::setup(app) {
                eprintln!("Tray is unavailable: {error}");
            }
            Ok(())
        })
        .on_page_load(|window, payload| {
            if window.label() == "main"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            {
                window
                    .state::<desktop::Desktop>()
                    .ready
                    .store(false, Ordering::Release);
                window.state::<Jobs>().close();
                updates::cancel_update(window.app_handle().clone());
                agent::release_update(window.app_handle());
                window.state::<monitor::LiveMetrics>().close();
                window.state::<files::Browsers>().clear();
                window.state::<remote_desktop::Sessions>().close();
            }
        })
        .on_window_event(|_window, _event| {
            if _window.label() == "main" && matches!(_event, tauri::WindowEvent::Focused(true)) {
                let _ = tauri::Emitter::emit(_window, "window-background", false);
            }
            #[cfg(not(target_os = "macos"))]
            if let tauri::WindowEvent::CloseRequested { api, .. } = _event {
                let desktop = _window.state::<desktop::Desktop>();
                if _window.label() == "main"
                    && desktop.ready.load(Ordering::Acquire)
                    && !desktop.closing.load(Ordering::Acquire)
                {
                    api.prevent_close();
                    desktop::ask_quit(_window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            catalog,
            edit,
            probe,
            inspect,
            resolve_region,
            region_map::region_settings,
            store::history::monitor_peaks,
            workbench::read_workspaces,
            workbench::save_workspaces,
            workbench::tmux_sessions,
            watch,
            terminal,
            protocols::serial_devices,
            input,
            desktop::desktop_ready,
            desktop::quit_app,
            desktop::preferences,
            desktop::set_preferences,
            desktop::clipboard_write,
            desktop::clipboard_read,
            desktop::set_glass,
            desktop::native_alert,
            desktop::build_number,
            terminal_paste::cancel_terminal_paste,
            store::local_permissions,
            ssh::verify_host,
            ssh::cancel_verify_host,
            keys::generate_identity,
            keys::ssh_key_directory,
            keys::draft_private_key,
            keys::discard_private_key,
            keys::inspect_private_key,
            keys::load_public_key,
            keys::list_agent_keys,
            batch::batch_snippet,
            snippet_symbol::snippet_symbol,
            snippet_symbol::snippet_menu,
            monitor::monitor_stream,
            monitor::monitor_action,
            monitor::monitor_shell,
            files::browse,
            files::transfer,
            files::transfer::document::sftp_document,
            files::transfer::resume::discard_partial,
            files::transfer::resume::compare_file_contents,
            files::file_sources,
            files::file_space,
            file_native::clipboard_files,
            file_native::copy_file_paths,
            file_native::drag_files,
            file_native::local_file_action,
            file_native::create_export_folder,
            file_native::notify_transfer,
            remote_desktop::desktop_start,
            remote_desktop::desktop_input,
            forward::start_forward,
            forward::stop_forward,
            forward::stop_all_forwards,
            forward::forward_status,
            agent::agent_status,
            agent::decide,
            agent::agent_set_enabled,
            agent::agent_revoke,
            agent::agent_extend,
            agent::agent_clear_activity,
            audit::commands::audit_list,
            audit::commands::audit_servers,
            audit::commands::audit_verify,
            audit::commands::audit_outputs,
            audit::commands::audit_set_policy,
            audit::commands::audit_clear,
            audit::commands::audit_export,
            update_workload::update_workload,
            agent_setup::agent_skill_status,
            agent_setup::agent_install_skill,
            backup::backup,
            backup::restore_backup,
            backup::temporary_vault,
            sync::sync_status,
            sync::shared_layouts,
            sync::sync_action,
            sync::sync_generate,
            sync::sync_reveal,
            updates::check_for_updates,
            updates::download_update,
            updates::open_update,
            updates::preflight_update,
            updates::install_update_on_quit,
            updates::update_status,
            updates::cancel_update,
            tray::update_tray,
            tray::native_sidebar,
            tray::hide_main_window,
            tamio_commands::tamio_local_available,
            tamio_commands::tamio_preview,
            tamio_commands::tamio_commit,
            tamio_commands::tamio_cancel,
            tamio_commands::openssh_sources,
            tamio_commands::openssh_scan,
            tamio_commands::openssh_resolve,
            tamio_commands::openssh_public_key,
            tamio_commands::openssh_preview,
        ])
        .build(context)
        .expect("TamioX could not start");
    app.run(|app, event| match event {
        tauri::RunEvent::ExitRequested { api, .. } => {
            let desktop = app.state::<desktop::Desktop>();
            if desktop.ready.load(Ordering::Acquire) && !desktop.closing.load(Ordering::Acquire) {
                api.prevent_exit();
                desktop::ask_quit(app);
            }
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => desktop::show(app),
        tauri::RunEvent::Exit => {
            agent::shutdown(app);
            app.state::<Jobs>().close();
            app.state::<monitor::LiveMetrics>().close();
            app.state::<forward::Forwards>().close();
            app.state::<files::Browsers>().clear();
            app.state::<remote_desktop::Sessions>().close();
            app.state::<tamio_commands::Imports>().close();
            ssh::shutdown_proxies();
            updates::finish_exit(app);
        }
        _ => {}
    });
}
