//! Desktop and MCP requests share one set of listeners, independent of webview lifetimes.

mod transport;

use crate::{
    snapshot, ssh,
    store::{Auth, Catalog, Forward, Host, Identity, Vault},
    Reply,
};
use anyhow::{anyhow, ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::BTreeMap,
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
            rule.port != 0
                && !rule.destination.is_empty()
                && !rule
                    .destination
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control()),
            "Check forwarding ports and destination"
        );
        let pin = login.pin.clone().context("Verify the host key first")?;
        ensure!(
            vault.catalog.forwards.contains(&rule) && rule.host == login.host.id,
            "Port forwarding settings changed. Try again."
        );
        let host = vault.host(&rule.host)?.clone();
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
            && catalog
                .hosts
                .iter()
                .any(|h| ssh::same_connection(h, &self.host))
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

impl Registry {
    fn reserve(&mut self, route: Arc<Route>) -> Result<Receiver<()>> {
        ensure!(!self.closing, "Application is closing.");
        let rule = &route.rule;
        for entry in self.entries.values().filter(|v| v.status.active()) {
            ensure!(entry.status.id != rule.id, "Port forward already active");
            ensure!(
                rule.listen == 0
                    || !route.same_listener(&entry.route)
                    || (entry.route.rule.listen != rule.listen
                        && entry.status.port != Some(rule.listen)),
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

pub fn start(app: &AppHandle, rule: Forward, login: ssh::Login) -> Result<Status> {
    launch(app, Route::new(&snapshot(app)?, rule, &login)?, login)
}

fn launch(app: &AppHandle, route: Route, login: ssh::Login) -> Result<Status> {
    let route = Arc::new(route);
    let cancel = change(app, |registry| registry.reserve(route.clone()))?;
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

fn serve(
    app: &AppHandle,
    route: &Route,
    login: ssh::Login,
    cancel: &Receiver<()>,
    ready: &mut Option<Sender<Result<Status>>>,
) -> Result<()> {
    let id = &route.rule.id;
    let mut initial = Some(login);
    while !transport::cancelled(cancel) {
        // Check again after reservation, closing the race with edits and host-key removal.
        let vault = snapshot(app)?;
        ensure!(
            route.current(&vault.catalog),
            "Port forwarding settings changed. Try again."
        );
        let login = vault.login(&route.rule.host)?;
        if let Some(approved) = initial.take() {
            ensure!(
                approved == login,
                "Port forwarding settings changed. Try again."
            );
        }
        drop(vault);
        if transport::cancelled(cancel) {
            return Ok(());
        }
        let session = login.connect();
        drop(login);
        let result = match session {
            Ok(session) if !transport::cancelled(cancel) => {
                let listener = transport::Listener::bind(&session, &route.rule)?;
                let port = listener.port();
                let status = change(app, |registry| {
                    registry.update(id, Stage::Running, Some(port), None)
                })?;
                if let Some(reply) = ready.take() {
                    reply
                        .send(Ok(status))
                        .map_err(|_| anyhow!("Port forward stopped"))?;
                }
                listener.run(&session, &route.rule, cancel, |error| {
                    let _ = change(app, |registry| {
                        registry.update(id, Stage::Running, Some(port), error)
                    });
                })
            }
            Ok(_) => return Ok(()),
            Err(error) if ready.is_some() || !ssh::retryable(&error) => return Err(error),
            Err(error) => Err(error),
        };
        let Err(error) = result else { return Ok(()) };
        change(app, |registry| {
            registry.update(id, Stage::Reconnecting, None, Some(error.to_string()))
        })?;
        if !matches!(
            cancel.recv_timeout(Duration::from_secs(3)),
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
        let login = vault.login(&rule.host)?;
        let route = Route::new(&vault, rule, &login)?;
        drop(vault);
        launch(&app, route, login)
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
pub use transport::check_loopback;

#[cfg(test)]
mod tests;
