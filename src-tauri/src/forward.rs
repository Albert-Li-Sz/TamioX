//! Desktop and MCP requests share one set of listeners, independent of webview lifetimes.

mod transport;

use crate::{
    snapshot, ssh,
    store::{Auth, Catalog, Forward, Host, Identity, Vault},
    Reply,
};
use anyhow::{anyhow, ensure, Context, Result};
use serde::Serialize;
use ssh2::Session;
use std::{
    collections::BTreeMap,
    io,
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Starting,
    Running,
    Reconnecting,
    Stopping,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Status {
    pub id: String,
    pub state: Stage,
    pub port: Option<u16>,
    pub error: Option<String>,
}

impl Status {
    pub fn active(&self) -> bool {
        !matches!(self.state, Stage::Stopped | Stage::Failed)
    }
}

// Keep connection settings here, never the credential or a copy of the vault.
struct Route {
    rule: Forward,
    host: Host,
    identities: Vec<Identity>,
    pin: String,
}

fn identities<'a>(catalog: &'a Catalog, host: &'a Host) -> impl Iterator<Item = &'a Identity> {
    catalog.identities.iter().filter(|i| {
        (host.auth == Auth::Identity && i.id == host.identity)
            || (host.auth == Auth::Auto && i.automatic)
    })
}

impl Route {
    fn new(vault: &Vault, rule: Forward, login: &ssh::Login) -> Result<Self> {
        ensure!(
            rule.port != 0,
            "Set a target port before starting this forward."
        );
        ensure!(
            rule.target_address().is_some(),
            "Check forwarding ports and destination"
        );
        let pin = login.pin.clone().context("Verify the host key first")?;
        ensure!(
            vault.catalog.forwards.contains(&rule) && rule.host == login.host.id,
            "Port forwarding settings changed. Try again."
        );
        // Compare the saved SSH route before resolving shared credentials.
        let host = vault
            .host(&rule.host)?
            .for_protocol(crate::store::Protocol::Ssh);
        let identities = identities(&vault.catalog, &host).cloned().collect();
        Ok(Self {
            rule,
            identities,
            host,
            pin,
        })
    }

    fn current(&self, catalog: &Catalog) -> bool {
        catalog.forwards.contains(&self.rule)
            && catalog.hosts.iter().any(|h| {
                h.enabled_protocols().contains(&crate::store::Protocol::Ssh)
                    && ssh::same_connection(
                        &h.for_protocol(crate::store::Protocol::Ssh),
                        &self.host,
                    )
            })
            && identities(catalog, &self.host).eq(&self.identities)
            && catalog.known.get(&self.host.endpoint()) == Some(&self.pin)
    }

    fn same_listener(&self, other: &Route) -> bool {
        self.rule.remote == other.rule.remote
            && (!self.rule.remote || self.host.endpoint() == other.host.endpoint())
    }
}

struct Entry {
    route: Arc<Route>,
    status: Status,
    // A dynamic port is no longer advertised while stopping, but cannot be
    // assigned to another rule until the worker has released the socket.
    bound_port: Option<u16>,
    // Dropping this sender permanently cancels the worker, even during a retry.
    cancel: Option<Sender<()>>,
    waiters: Vec<Sender<()>>,
}

#[derive(Default)]
struct Registry {
    entries: BTreeMap<String, Entry>,
    updates: Vec<Status>,
    closing: bool,
}

enum Reservation {
    Existing(Status),
    New(Receiver<()>),
}

impl Registry {
    fn start(&mut self, route: Arc<Route>, approved: Option<&Catalog>) -> Result<Reservation> {
        // Reserve and check for an existing MCP request under the same lock.
        // A rule ID alone does not identify the approved destination or login.
        if let Some(catalog) = approved {
            ensure!(
                route.current(catalog),
                "Port forwarding settings changed. Try again."
            );
            if let Some(entry) = self
                .entries
                .get(&route.rule.id)
                .filter(|e| e.status.active())
            {
                ensure!(
                    entry.status.state != Stage::Stopping,
                    "Port forward is still stopping"
                );
                ensure!(
                    entry.route.rule == route.rule && entry.route.current(catalog),
                    "Port forwarding settings changed. Try again."
                );
                return Ok(Reservation::Existing(entry.status.clone()));
            }
        }
        self.reserve(route).map(Reservation::New)
    }

    fn reserve(&mut self, route: Arc<Route>) -> Result<Receiver<()>> {
        ensure!(!self.closing, "Application is closing.");
        let rule = &route.rule;
        for entry in self.entries.values().filter(|v| v.status.active()) {
            ensure!(entry.status.id != rule.id, "Port forward already active");
            ensure!(
                rule.listen == 0
                    || !route.same_listener(&entry.route)
                    || (entry.route.rule.listen != rule.listen
                        && entry.bound_port != Some(rule.listen)),
                "Forwarding port already in use"
            );
        }
        let (cancel, receiver) = mpsc::channel();
        let status = Status {
            id: rule.id.clone(),
            state: Stage::Starting,
            port: None,
            error: None,
        };
        self.updates.push(status.clone());
        self.entries.insert(
            rule.id.clone(),
            Entry {
                route,
                status,
                bound_port: None,
                cancel: Some(cancel),
                waiters: Vec::new(),
            },
        );
        Ok(receiver)
    }

    fn update(
        &mut self,
        id: &str,
        state: Stage,
        port: Option<u16>,
        error: Option<String>,
    ) -> Result<Status> {
        let entry = self.entries.get_mut(id).context("Port forward stopped")?;
        ensure!(entry.cancel.is_some(), "Port forward stopped");
        let status = Status {
            id: id.to_owned(),
            state,
            port,
            error,
        };
        if entry.status != status {
            entry.bound_port = port;
            entry.status = status.clone();
            self.updates.push(status.clone());
        }
        Ok(status)
    }

    fn finish(&mut self, id: &str, error: Option<String>) {
        let Some(mut entry) = self.entries.remove(id) else {
            return;
        };
        let failed = entry.cancel.take().is_some() && error.is_some();
        entry.bound_port = None;
        entry.status.port = None;
        entry.status.error = if failed { error } else { None };
        entry.status.state = if failed {
            Stage::Failed
        } else {
            Stage::Stopped
        };
        self.updates.push(entry.status.clone());
        if failed {
            self.entries.insert(id.to_owned(), entry);
        }
    }

    fn cancel(&mut self, matches: impl Fn(&Route) -> bool) -> Receiver<()> {
        let (done, wait) = mpsc::channel();
        self.entries.retain(|_, entry| {
            if !matches(&entry.route) {
                return true;
            }
            if !entry.status.active() {
                entry.status.state = Stage::Stopped;
                entry.status.error = None;
                self.updates.push(entry.status.clone());
                return false;
            }
            entry.waiters.push(done.clone());
            if entry.cancel.take().is_some() {
                entry.status.state = Stage::Stopping;
                entry.status.port = None;
                entry.status.error = None;
                self.updates.push(entry.status.clone());
            }
            true
        });
        // The channel disconnects when every selected worker has released its listener.
        wait
    }
}

#[derive(Default)]
pub struct Forwards(Mutex<Registry>);

impl Forwards {
    pub fn close(&self) {
        // App exit has no webview left to notify. Revoke all workers, including
        // those sleeping between connection attempts, without waiting on SSH.
        let mut registry = self.0.lock().unwrap();
        registry.closing = true;
        registry.entries.clear();
    }
}

fn change<T>(app: &AppHandle, edit: impl FnOnce(&mut Registry) -> T) -> T {
    let state = app.state::<Forwards>();
    let mut registry = state.0.lock().unwrap();
    let result = edit(&mut registry);
    // Publish in the order of the edits so a late ready event cannot undo a stop.
    for status in registry.updates.drain(..) {
        let _ = app.emit("forward-status", status);
    }
    result
}

pub fn statuses(app: &AppHandle) -> Vec<Status> {
    change(app, |registry| {
        registry
            .entries
            .values()
            .map(|e| e.status.clone())
            .collect()
    })
}

pub fn reconcile(app: &AppHandle, catalog: &Catalog) {
    change(app, |registry| {
        registry.cancel(|route| !route.current(catalog))
    });
}

fn wait_for_stop(wait: Receiver<()>) -> Result<()> {
    ensure!(
        matches!(
            wait.recv_timeout(Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected)
        ),
        "Port forward is still stopping"
    );
    Ok(())
}

pub fn stop(app: &AppHandle, id: &str) -> Result<()> {
    wait_for_stop(change(app, |registry| {
        registry.cancel(|route| route.rule.id == id)
    }))
}

pub fn start_mcp(app: &AppHandle, rule: Forward, login: ssh::Login) -> Result<Status> {
    let (route, catalog) = {
        let vault = snapshot(app)?;
        let route = Route::new(&vault, rule, &login)?;
        ensure!(
            vault.ssh_login(&route.rule.host)? == login,
            "Port forwarding settings changed. Try again."
        );
        (route, vault.catalog.clone())
    };
    launch(app, route, login, Some(catalog))
}

fn launch(
    app: &AppHandle,
    route: Route,
    login: ssh::Login,
    approved: Option<Catalog>,
) -> Result<Status> {
    let route = Arc::new(route);
    let cancel = match change(app, |registry| {
        registry.start(route.clone(), approved.as_ref())
    })? {
        Reservation::Existing(status) => return Ok(status),
        Reservation::New(cancel) => cancel,
    };
    drop(approved);
    let (ready, wait) = mpsc::channel();
    let handle = app.clone();
    let id = route.rule.id.clone();
    let worker = thread::Builder::new()
        .name("port-forward".into())
        .spawn(move || {
            let mut ready = Some(ready);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                serve(&handle, &route, login, &cancel, &mut ready)
            }))
            .unwrap_or_else(|_| Err(anyhow!("Port forward ended unexpectedly")));
            let error = result.err().map(|e| e.to_string());
            change(&handle, |registry| {
                registry.finish(&route.rule.id, error.clone())
            });
            if let Some(reply) = ready {
                let _ = reply.send(Err(anyhow!(
                    error.unwrap_or_else(|| "Port forward stopped".into())
                )));
            }
        });
    if let Err(error) = worker {
        change(app, |registry| {
            registry.finish(&id, Some(error.to_string()))
        });
        return Err(error.into());
    }
    wait.recv().context("Port forward ended unexpectedly")?
}

enum Round {
    Bound(Session, transport::Listener),
    Retry(anyhow::Error),
    Cancelled,
}

fn open_round(session: Result<Session>, rule: &Forward, cancel: &Receiver<()>) -> Result<Round> {
    if transport::cancelled(cancel) {
        return Ok(Round::Cancelled);
    }
    let session = match session {
        Ok(session) => session,
        Err(error) if ssh::retryable(&error) => return Ok(Round::Retry(error)),
        // An unattended retry must never repeat a rejected login or bypass a changed pin.
        Err(error) => return Err(error),
    };
    match transport::Listener::bind(&session, rule) {
        Ok(listener) => Ok(Round::Bound(session, listener)),
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::PermissionDenied) =>
        {
            Err(error)
        }
        Err(error) => Ok(Round::Retry(error)),
    }
}

fn notify_start(ready: &mut Option<Sender<Result<Status>>>, status: Status) -> Result<()> {
    // Report the first outcome even if a retry is pending. Desktop and MCP callers
    // must be able to see and cancel a reconnect without waiting for it to succeed.
    if let Some(reply) = ready.take() {
        reply
            .send(Ok(status))
            .map_err(|_| anyhow!("Port forward stopped"))?;
    }
    Ok(())
}

fn serve(
    app: &AppHandle,
    route: &Route,
    login: ssh::Login,
    cancel: &Receiver<()>,
    ready: &mut Option<Sender<Result<Status>>>,
) -> Result<()> {
    let mut initial = Some(login);
    let open = || {
        // Check again after reservation, closing the race with edits and host-key removal.
        let vault = snapshot(app)?;
        ensure!(
            route.current(&vault.catalog),
            "Port forwarding settings changed. Try again."
        );
        let login = vault.ssh_login(&route.rule.host)?;
        if let Some(approved) = initial.take() {
            ensure!(
                approved == login,
                "Port forwarding settings changed. Try again."
            );
        }
        drop(vault);
        if transport::cancelled(cancel) {
            return Ok(Round::Cancelled);
        }
        open_round(login.connect(), &route.rule, cancel)
    };
    run_rounds(
        &route.rule,
        cancel,
        ready,
        Duration::from_secs(3),
        open,
        |state, port, error| {
            change(app, |registry| {
                registry.update(&route.rule.id, state, port, error)
            })
        },
    )
}

fn run_rounds(
    rule: &Forward,
    cancel: &Receiver<()>,
    ready: &mut Option<Sender<Result<Status>>>,
    retry_delay: Duration,
    mut open: impl FnMut() -> Result<Round>,
    mut update: impl FnMut(Stage, Option<u16>, Option<String>) -> Result<Status>,
) -> Result<()> {
    while !transport::cancelled(cancel) {
        let result = match open()? {
            Round::Bound(session, listener) => {
                let port = listener.port();
                let status = update(Stage::Running, Some(port), None)?;
                notify_start(ready, status)?;
                listener.run(&session, rule, cancel, |error| {
                    let _ = update(Stage::Running, Some(port), error);
                })
            }
            Round::Cancelled => return Ok(()),
            Round::Retry(error) => Err(error),
        };
        let Err(error) = result else { return Ok(()) };
        let status = update(Stage::Reconnecting, None, Some(error.to_string()))?;
        notify_start(ready, status)?;
        if !matches!(
            cancel.recv_timeout(retry_delay),
            Err(RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn start_forward(app: AppHandle, rule: String) -> Reply<Status> {
    crate::blocking(move || {
        let vault = snapshot(&app)?;
        let rule = vault
            .catalog
            .forwards
            .iter()
            .find(|f| f.id == rule)
            .context("Missing port forward")?
            .clone();
        let login = vault.ssh_login(&rule.host)?;
        let route = Route::new(&vault, rule, &login)?;
        drop(vault);
        launch(&app, route, login, None)
    })
    .await
}

#[tauri::command]
pub async fn stop_forward(app: AppHandle, rule: String) -> Reply<()> {
    crate::blocking(move || stop(&app, &rule)).await
}

#[tauri::command]
pub async fn stop_all_forwards(app: AppHandle) -> Reply<()> {
    crate::blocking(move || wait_for_stop(change(&app, |registry| registry.cancel(|_| true)))).await
}

#[tauri::command]
pub fn forward_status(app: AppHandle) -> Vec<Status> {
    statuses(&app)
}

#[cfg(test)]
pub fn check_loopback(login: &ssh::Login) {
    tests::check_rebind(login).unwrap();
    transport::check_loopback(login);
}

#[cfg(test)]
mod tests;
