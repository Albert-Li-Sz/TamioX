use crate::{
    blocking, message,
    session::{self, Event, Jobs},
    snapshot, ssh, Reply,
};
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
#[cfg(test)]
use ssh2::Session;
use std::{
    collections::HashSet,
    sync::{Arc, Condvar, Mutex, Weak},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{ipc::Channel, AppHandle, Manager};

mod operations;
mod sampling;
mod transport;
#[cfg(test)]
pub(crate) use operations::check_slow_stats;
use operations::{valid_container, valid_start};
#[cfg(test)]
use sampling::parse_metrics;
#[cfg(all(test, unix))]
pub(crate) use sampling::SAMPLE;
pub(crate) use sampling::{metrics, physical};
use sampling::{number, Sampler};
pub(crate) use transport::MonitorConnection;

#[cfg(test)]
pub(crate) fn basic_metrics(session: &Session) -> Result<String> {
    Ok(sampling::summary(&Sampler::default().read(session, false)?))
}

// Each entry belongs to one verified transport. The registry holds only weak
// references, so a closed stream can never supply a future agent request.
#[derive(Default)]
pub(crate) struct LiveMetrics(Mutex<Vec<Weak<LiveSlot>>>, transport::Pool);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Monitor,
    Inspector,
    Watch,
    Lease,
}

const LEASE: Duration = Duration::from_secs(60);
const FIRST_SAMPLE: Duration = Duration::from_secs(6);

struct LiveSlot {
    host_id: String,
    identity: [u8; 32],
    role: Role,
    state: Mutex<LiveState>,
    changed: Condvar,
}

struct LiveState {
    period: Duration,
    overview: Weak<LiveSlot>,
    active: bool,
    readers: usize,
    expires: Instant,
    sample: Option<(Instant, u64, Value)>,
}

impl LiveSlot {
    fn period(&self) -> Duration {
        self.state.lock().unwrap().period
    }

    fn valid(&self, state: &LiveState, now: Instant) -> bool {
        state.active && (self.role != Role::Lease || now < state.expires)
    }

    fn matches(&self, login: &ssh::Login, background: bool) -> bool {
        (background || self.role == Role::Monitor)
            && self.host_id == login.host.id
            && self.identity == login.session_identity()
            && self.valid(&self.state.lock().unwrap(), Instant::now())
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.active = false;
        state.sample = None;
        self.changed.notify_all();
    }

    fn publish(&self, reading: &Value) {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if self.valid(&state, now) {
            let updated = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            state.sample = Some((now, updated, reading.clone()));
            self.changed.notify_all();
        }
    }

    fn recent<'a>(&self, state: &'a LiveState, now: Instant) -> Option<(&'a Value, u64)> {
        let (at, updated, sample) = state.sample.as_ref()?;
        // Allow an in-flight one-second CPU sample plus normal SSH latency.
        (now.saturating_duration_since(*at) <= state.period + Duration::from_secs(2))
            .then_some((sample, *updated))
    }

    fn requested(&self, state: &LiveState) -> bool {
        state.readers > 0 && self.recent(state, Instant::now()).is_none()
    }

    fn read(&self, active: &dyn Fn() -> bool) -> Option<(Value, u64)> {
        if !active() {
            return None;
        }
        let deadline = Instant::now() + FIRST_SAMPLE;
        let mut state = self.state.lock().ok()?;
        if !self.valid(&state, Instant::now()) {
            return None;
        }
        if self.role == Role::Lease {
            state.expires = Instant::now() + LEASE;
        }
        state.readers += 1;
        self.changed.notify_all();
        let result = loop {
            let now = Instant::now();
            if !self.valid(&state, now) || !active() {
                break None;
            }
            if let Some((sample, updated)) = self.recent(&state, now) {
                break Some((sample.clone(), updated));
            }
            let Some(wait) = deadline.checked_duration_since(now) else {
                break None;
            };
            state = self
                .changed
                .wait_timeout(state, wait.min(Duration::from_millis(100)))
                .ok()?
                .0;
        };
        state.readers -= 1;
        result
    }
}

// Only the worker that owns the SSH connection may issue commands. Concurrent
// requests share one pending reading, including during the initial handshake.
pub(crate) struct LiveOwner(Arc<LiveSlot>);

enum WatchUpdate {
    Sample(String),
    Collect,
    Stop,
}

impl Drop for LiveOwner {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl LiveOwner {
    // The inspector and standalone monitor already have the full sample.
    // A background watch can follow their timestamps without issuing a
    // second command. Fall back to its own sampler if the stream goes away.
    fn follow(
        &self,
        rx: &std::sync::mpsc::Receiver<session::Input>,
        previous: &mut Option<Instant>,
    ) -> WatchUpdate {
        let Some(overview) = self.0.state.lock().unwrap().overview.upgrade() else {
            return WatchUpdate::Collect;
        };
        let started = Instant::now();
        let mut state = overview.state.lock().unwrap();
        while state.active {
            if session::stopped(rx) || !self.0.state.lock().unwrap().active {
                return WatchUpdate::Stop;
            }
            if let Some((at, _, reading)) = &state.sample {
                if previous.is_none_or(|last| last < *at)
                    && overview.recent(&state, Instant::now()).is_some()
                {
                    *previous = Some(*at);
                    return WatchUpdate::Sample(sampling::summary(reading));
                }
            }
            let timeout = if previous.is_some() {
                state.period + FIRST_SAMPLE
            } else {
                FIRST_SAMPLE
            };
            if started.elapsed() >= timeout {
                break;
            }
            state = overview
                .changed
                .wait_timeout(state, Duration::from_millis(250))
                .unwrap()
                .0;
        }
        drop(state);
        let mut watch = self.0.state.lock().unwrap();
        if watch.overview.ptr_eq(&Arc::downgrade(&overview)) {
            watch.overview = Weak::new();
        }
        WatchUpdate::Collect
    }

    pub(crate) fn stream(
        &self,
        session: &MonitorConnection,
        source: Option<&Value>,
        rx: &std::sync::mpsc::Receiver<session::Input>,
        events: &Channel<Event>,
    ) -> Result<()> {
        let mut sampler = Sampler::default();
        let mut previous = None;
        let failed = |_: &anyhow::Error| {
            let _ = events.send(Event::Status("sample-error".into()));
        };
        while !session::stopped(rx) {
            if source.is_none() {
                match self.follow(rx, &mut previous) {
                    WatchUpdate::Sample(status) => {
                        events.send(Event::Status(status))?;
                        sampler = Sampler::default();
                        continue;
                    }
                    WatchUpdate::Stop => break,
                    WatchUpdate::Collect => previous = None,
                }
            }
            if !self.0.state.lock().unwrap().active {
                break;
            }
            let reading = session
                .run(|ssh| sampler.read(ssh, source.is_some()))
                .inspect_err(failed)?;
            if session::stopped(rx) {
                return Ok(());
            }
            if !self.0.state.lock().unwrap().active {
                break;
            }
            let status = if let Some(source) = source {
                self.0.publish(&reading);
                json!({"source":source, "reading":reading}).to_string()
            } else {
                sampling::summary(&reading)
            };
            events.send(Event::Status(status))?;
            if !self.wait_for_watch(session, rx).inspect_err(failed)? {
                break;
            }
        }
        // Credential-only edits cannot be observed from the public catalog.
        // Ask any still subscribed view to reconnect with the current login.
        if !self.0.state.lock().unwrap().active {
            let _ = events.send(Event::Status("sample-error".into()));
        }
        Ok(())
    }

    fn wait_for_watch(
        &self,
        session: &MonitorConnection,
        rx: &std::sync::mpsc::Receiver<session::Input>,
    ) -> Result<bool> {
        let finished = Instant::now();
        loop {
            if session::stopped(rx) {
                return Ok(false);
            }
            let state = self.0.state.lock().unwrap();
            if !state.active {
                return Ok(false);
            }
            if state.overview.strong_count() != 0 {
                return Ok(true);
            }
            if self.0.role == Role::Watch && self.0.requested(&state) {
                drop(state);
                let reading = session.run(metrics)?;
                if session::stopped(rx) {
                    return Ok(false);
                }
                self.0.publish(&reading);
                continue;
            }
            let Some(wait) = state.period.checked_sub(finished.elapsed()) else {
                return Ok(true);
            };
            // The stop channel and metric requests have different producers.
            // Bound stop latency even when the user's interval is a minute.
            drop(
                self.0
                    .changed
                    .wait_timeout(state, wait.min(Duration::from_millis(250)))
                    .unwrap(),
            );
        }
    }

    fn lease(self, app: AppHandle) -> Result<()> {
        let mut session = None;
        loop {
            let mut state = self.0.state.lock().unwrap();
            while self.0.valid(&state, Instant::now()) && !self.0.requested(&state) {
                let delay = state.expires.saturating_duration_since(Instant::now());
                state = self.0.changed.wait_timeout(state, delay).unwrap().0;
            }
            if !self.0.valid(&state, Instant::now()) {
                return Ok(());
            }
            drop(state);
            let vault = snapshot(&app)?;
            let current = vault.ssh_login(&self.0.host_id)?;
            if !monitor_enabled(&vault) || !self.0.matches(&current, true) {
                return Ok(());
            }
            drop(vault);
            if !self.0.requested(&self.0.state.lock().unwrap()) {
                continue;
            }
            if session.is_none() {
                session = Some(current.connect()?);
            }
            drop(current);
            {
                let state = self.0.state.lock().unwrap();
                if !self.0.valid(&state, Instant::now()) {
                    return Ok(());
                }
                if !self.0.requested(&state) {
                    continue;
                }
            }
            let reading = metrics(session.as_ref().unwrap())?;
            self.0.publish(&reading);
        }
    }
}

impl LiveMetrics {
    pub(crate) fn connection(
        &self,
        login: &ssh::Login,
        account: Option<&str>,
    ) -> Result<MonitorConnection> {
        self.1.connection(login, account)
    }

    fn add(
        slots: &mut Vec<Weak<LiveSlot>>,
        login: &ssh::Login,
        role: Role,
        period: Duration,
    ) -> Result<LiveOwner> {
        ensure!(
            login.pin.as_ref().is_some_and(|s| !s.is_empty()),
            "Verify the host key first"
        );
        slots.retain(|item| {
            let Some(slot) = item.upgrade() else {
                return false;
            };
            if slot.host_id == login.host.id && (slot.role == role || slot.role == Role::Lease) {
                slot.close();
                return false;
            }
            true
        });
        let slot = Arc::new(LiveSlot {
            host_id: login.host.id.clone(),
            identity: login.session_identity(),
            role,
            state: Mutex::new(LiveState {
                period,
                overview: Weak::new(),
                active: true,
                readers: 0,
                expires: Instant::now() + LEASE,
                sample: None,
            }),
            changed: Condvar::new(),
        });
        slots.push(Arc::downgrade(&slot));
        let same = || {
            slots
                .iter()
                .filter_map(Weak::upgrade)
                .filter(|item| item.host_id == slot.host_id && item.identity == slot.identity)
        };
        if let Some(watch) = same().find(|item| item.role == Role::Watch) {
            let overview = same()
                .filter(|item| matches!(item.role, Role::Inspector | Role::Monitor))
                .min_by_key(|item| item.role);
            watch.state.lock().unwrap().overview =
                overview.as_ref().map(Arc::downgrade).unwrap_or_default();
            watch.changed.notify_all();
        }
        Ok(LiveOwner(slot))
    }

    fn register(&self, login: &ssh::Login, role: Role, period: Duration) -> Result<LiveOwner> {
        Self::add(&mut self.0.lock().unwrap(), login, role, period)
    }

    pub(crate) fn watch(&self, login: &ssh::Login, period: Duration) -> Result<LiveOwner> {
        self.register(login, Role::Watch, period)
    }

    fn select(
        &self,
        login: &ssh::Login,
        background: bool,
        period: Duration,
    ) -> Option<(Arc<LiveSlot>, Option<LiveOwner>)> {
        let mut slots = self.0.lock().ok()?;
        if let Some(slot) = slots
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|s| {
                (s.role != Role::Lease || s.period() == period) && s.matches(login, background)
            })
            .min_by_key(|s| s.role)
        {
            return Some((slot, None));
        }
        if !background {
            return None;
        }
        let owner = Self::add(&mut slots, login, Role::Lease, period).ok()?;
        Some((owner.0.clone(), Some(owner)))
    }

    fn retain(&self, keep: impl Fn(&LiveSlot) -> bool) {
        self.0.lock().unwrap().retain(|item| {
            let Some(slot) = item.upgrade() else {
                return false;
            };
            if keep(&slot) {
                return true;
            }
            slot.close();
            false
        });
    }

    pub(crate) fn close(&self) {
        self.retain(|_| false)
    }

    pub(crate) fn set_interval(&self, seconds: u64) {
        if !(3..=3600).contains(&seconds) {
            return;
        }
        let period = Duration::from_secs(seconds);
        self.retain(|slot| {
            let mut state = slot.state.lock().unwrap();
            if state.period != period {
                state.period = period;
                slot.changed.notify_all();
            }
            true
        });
    }

    pub(crate) fn reconcile(&self, app: &AppHandle) {
        if self.0.lock().unwrap().is_empty() {
            return;
        }
        match snapshot(app) {
            Ok(vault) => self.reconcile_logins(&vault),
            Err(_) => self.close(),
        }
    }

    fn reconcile_logins(&self, vault: &crate::store::Vault) {
        // Imports can change the current interval while live views remain open.
        if let Some(seconds) = vault
            .local
            .get("preferences")
            .and_then(|p| p["interval"].as_u64())
        {
            self.set_interval(seconds);
        }
        // Keep the private login comparison in Rust, including passwords
        // inherited from shared and automatic identities.
        self.retain(|slot| {
            vault
                .ssh_login(&slot.host_id)
                .is_ok_and(|login| slot.matches(&login, true))
        });
    }

    pub(crate) fn disable_background(&self, catalog: &crate::store::Catalog) {
        // A watch can predate its tray pin. Keep its transport for the tray,
        // while LiveSlot::matches still restricts MCP to standalone monitors.
        let pinned: HashSet<_> = catalog
            .hosts
            .iter()
            .filter(|host| host.pinned)
            .map(|host| host.id.as_str())
            .collect();
        self.retain(|slot| {
            slot.role == Role::Monitor
                || (slot.role == Role::Watch && pinned.contains(slot.host_id.as_str()))
        })
    }
}

pub(crate) fn monitor_enabled(vault: &crate::store::Vault) -> bool {
    vault
        .local
        .get("preferences")
        .and_then(|p| p.get("monitor"))
        .is_none_or(|v| v == true)
}

pub(crate) fn live_metrics(
    app: &AppHandle,
    login: &ssh::Login,
    background: bool,
    active: &dyn Fn() -> bool,
) -> Option<(Value, u64)> {
    if !active() {
        return None;
    }
    let vault = snapshot(app).ok()?;
    if &vault.ssh_login(&login.host.id).ok()? != login {
        return None;
    }
    let background = background && monitor_enabled(&vault);
    let seconds = vault
        .local
        .get("preferences")
        .and_then(|p| p["interval"].as_u64())
        .filter(|v| matches!(v, 3..=3600))
        .unwrap_or(3);
    drop(vault);
    let registry = app.state::<LiveMetrics>();
    let (slot, new) = registry.select(login, background, Duration::from_secs(seconds))?;
    if let Some(owner) = new {
        let app = app.clone();
        std::thread::Builder::new()
            .name("metrics-lease".into())
            .spawn(move || {
                let _ = owner.lease(app);
            })
            .ok()?;
    }
    let reading = slot.read(active)?;
    let latest = snapshot(app).ok()?;
    if !active()
        || &latest.ssh_login(&login.host.id).ok()? != login
        || !slot.matches(login, background && monitor_enabled(&latest))
    {
        return None;
    }
    Some(reading)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    Overview,
    Processes,
    Containers,
}

#[cfg(test)]
pub(crate) fn verify_read_only(session: &Session) -> Result<()> {
    let rows =
        operations::processes(session).map_err(|_| anyhow::anyhow!("Process list unavailable"))?;
    ensure!(
        rows[0]["pid"].is_u64() && rows[0]["name"].is_string(),
        "Invalid process list"
    );
    Ok(())
}

#[tauri::command]
pub fn monitor_stream(
    app: AppHandle,
    id: String,
    host: String,
    view: View,
    dedicated: Option<bool>,
    interval: u64,
    events: Channel<Event>,
) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            ensure!(
                matches!(interval, 3..=3600),
                "Invalid monitoring interval"
            );
            let period = Duration::from_secs(interval);
            let login = snapshot(&app)?.ssh_login(&host)?;
            if session::stopped(rx) {
                return Ok(());
            }
            let live = if matches!(view, View::Overview) {
                let role = if dedicated.unwrap_or(false) {
                    Role::Monitor
                } else {
                    Role::Inspector
                };
                Some(app.state::<LiveMetrics>().register(&login, role, period)?)
            } else {
                None
            };
            let report_disconnect = |error: &anyhow::Error| {
                if ssh::retryable(error) {
                    let _ = events.send(Event::Status("network-error".into()));
                }
            };
            let session = app.state::<LiveMetrics>().connection(&login, None).inspect_err(report_disconnect)?;
            let account = &session.account;
            events.send(Event::Banner(session.run(|ssh| Ok(ssh::banner(ssh)))?))?;
            let source = json!({"host":host, "transport":session.id(), "address":login.host.address,
                "port":login.host.port, "username":login.host.username, "pin":login.pin, "account":account});
            let Some(live) = live else {
                let identity = login.session_identity();
                drop(login);
                let store = crate::store(&app)?;
                let mut revision = None;
                return operations::watch(&session, view, source, period, rx, events, || {
                    // Avoid decrypting the entire vault on every poll. A new
                    // revision still requires a fresh private login check.
                    let next = store.revision()?;
                    if next.is_none() || next != revision {
                        ensure!(
                            store.snapshot()?.ssh_login(&host)?.session_identity() == identity,
                            "The server has changed. Refresh the list."
                        );
                        revision = next;
                    }
                    Ok(())
                });
            };
            drop(login);
            live.stream(&session, Some(&source), rx, events).inspect_err(report_disconnect)
        })
        .map_err(message)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    host: String,
    transport: String,
    address: String,
    port: u16,
    username: String,
    account: String,
    pin: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectOperation {
    Start,
    Stop,
    Restart,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Compose {
        project: String,
        service: Option<String>,
        operation: ProjectOperation,
        ids: Vec<String>,
    },
    Terminate {
        pid: u32,
        started: String,
    },
    Force {
        pid: u32,
        started: String,
    },
    Start {
        id: String,
    },
    Stop {
        id: String,
    },
    Restart {
        id: String,
    },
}

fn action_command(action: &Action) -> Result<String> {
    match action {
        Action::Compose { operation, ids, .. } => {
            ensure!(
                (1..=100).contains(&ids.len())
                    && ids.iter().all(|s| valid_container(s))
                    && ids.iter().collect::<HashSet<_>>().len() == ids.len(),
                "Invalid container ID"
            );
            let verb = match operation {
                ProjectOperation::Start => "start",
                ProjectOperation::Stop => "stop",
                ProjectOperation::Restart => "restart",
            };
            Ok(format!("docker {verb} {}", ids.join(" ")))
        }
        Action::Terminate { pid, started } | Action::Force { pid, started } => {
            ensure!((2..=4_194_304).contains(pid), "Invalid process ID");
            ensure!(valid_start(started), "Invalid process start time");
            // The PID may have been reused while the confirmation was open.
            let signal = if matches!(action, Action::Terminate { .. }) {
                "TERM"
            } else {
                "KILL"
            };
            Ok(format!(
                r#"export LC_ALL=C
current=$(ps -p {pid} -o lstart= | awk '{{$1=$1;print}}')
if [ "$current" != '{started}' ]; then echo 'The process has changed. Refresh the list.'; exit 1; fi
kill -{signal} {pid}"#
            ))
        }
        Action::Start { id } | Action::Stop { id } | Action::Restart { id } => {
            ensure!(valid_container(id), "Invalid container ID");
            let verb = match action {
                Action::Start { .. } => "start",
                Action::Stop { .. } => "stop",
                _ => "restart",
            };
            Ok(format!("docker {verb} {id}"))
        }
    }
}

// Lock-screen notifications must not reveal endpoints, account names or
// remote error text. The history panel carries the details.
#[tauri::command]
pub fn notify_monitor(window: tauri::WebviewWindow, chinese: bool, recovered: bool) {
    use tauri_plugin_notification::NotificationExt;
    if window.is_focused().unwrap_or(true) {
        return;
    }
    let body = match (chinese, recovered) {
        (true, true) => "监控已恢复正常",
        (true, false) => "收到监控告警，请查看监控历史。",
        (false, true) => "Monitoring returned to normal.",
        (false, false) => "Monitoring alert. Check the monitoring history.",
    };
    if window.notification().builder().body(body).show().is_err() {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

#[tauri::command]
pub async fn monitor_action(
    app: AppHandle,
    source: Source,
    action: Action,
    confirmed: bool,
) -> Reply<()> {
    blocking(move || {
        ensure!(confirmed, "Confirm the action first.");
        let command = action_command(&action)?;
        let login = snapshot(&app)?.ssh_login(&source.host)?;
        ensure!(
            login.host.address == source.address
                && login.host.port == source.port
                && login.host.username == source.username
                && login.pin.as_deref() == Some(&source.pin),
            "The server has changed. Refresh the list."
        );
        let session = app
            .state::<LiveMetrics>()
            .connection(&login, Some(&source.account))?;
        ensure!(
            session.id() == source.transport,
            "The server has changed. Refresh the list."
        );
        session.run(|ssh| {
            // A long sample can delay an action. Recheck the reviewed target
            // after waiting for the channel and before sending any command.
            ensure!(
                snapshot(&app)?.ssh_login(&source.host)? == login,
                "The server has changed. Refresh the list."
            );
            if let Action::Compose {
                project,
                service,
                operation,
                ids,
            } = &action
            {
                operations::check_project(
                    ssh,
                    project,
                    service.as_deref(),
                    matches!(operation, ProjectOperation::Start),
                    ids,
                )?;
                ensure!(
                    snapshot(&app)?.ssh_login(&source.host)? == login,
                    "The server has changed. Refresh the list."
                );
            }
            ssh.set_timeout(60_000);
            ssh::exec(ssh, &command)?;
            Ok(())
        })
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Shell,
    Logs,
}

fn container_command(id: &str, mode: Mode) -> Result<String> {
    ensure!(valid_container(id), "Invalid container ID");
    Ok(match mode {
        Mode::Logs => format!("docker logs --follow --tail 200 {id}"),
        Mode::Shell => format!(
            "docker exec -it {id} sh -c 'command -v bash >/dev/null && exec bash || exec sh'"
        ),
    })
}

fn container_startup(mut startup: String, command: &str) -> String {
    // Run the fixed Docker command in the host PTY. Exiting the container
    // or interrupting log follow then returns to the original login shell.
    if !startup.is_empty() && !startup.ends_with(['\r', '\n']) {
        startup.push('\r');
    }
    startup.push(' ');
    startup.push_str(command);
    startup
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn monitor_shell(
    app: AppHandle,
    id: String,
    host: String,
    container: String,
    expected: crate::ssh::Expected,
    mode: Mode,
    cols: u16,
    rows: u16,
    events: Channel<Event>,
) -> Reply<()> {
    let command = container_command(&container, mode).map_err(message)?;
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            let vault = snapshot(&app)?;
            let login = expected.bind(vault.ssh_login(&host)?)?;
            let startup = vault
                .catalog
                .snippets
                .iter()
                .find(|s| s.id == login.host.startup)
                .map(|s| s.code.clone())
                .unwrap_or_default();
            drop(vault);
            session::remote(
                login,
                container_startup(startup, &command),
                cols,
                rows,
                rx,
                events,
            )
        })
        .map_err(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use operations::{add_stats, containers, process};

    pub(super) fn login() -> ssh::Login {
        let host = crate::store::Host {
            id: "monitor".into(),
            address: "monitor.invalid".into(),
            port: 22,
            username: "test".into(),
            auth: crate::store::Auth::None,
            ..Default::default()
        };
        let mut vault = crate::store::Vault::default();
        vault
            .catalog
            .known
            .insert(host.endpoint(), "test-pin".into());
        vault.catalog.hosts.push(host);
        vault.login("monitor").unwrap()
    }

    #[test]
    fn cached_samples_are_bound_to_current_host_route_user_and_pin() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        let monitor = store.register(&login, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":21}));
        let fetch = |who: &ssh::Login| {
            store
                .select(who, false, period)
                .and_then(|(slot, _)| slot.read(&|| true))
        };
        let (sample, stamp) = fetch(&login).unwrap();
        assert_eq!(sample["cpu"], 21);
        assert_ne!(stamp, 0);
        let mut changed = login.clone();
        changed.host.last_used = 1;
        assert_eq!(fetch(&changed).unwrap().1, stamp);
        for change in 0..9 {
            let mut other = login.clone();
            match change {
                0 => other.host.id.push('2'),
                1 => other.host.address.push('2'),
                2 => other.host.port = 2222,
                3 => other.host.username.push('2'),
                4 => other.pin = None,
                5 => other.pin = Some("changed".into()),
                6 => other.host.proxy = "different".into(),
                7 => other.secret.value = uuid::Uuid::new_v4().to_string(),
                _ => other.secret.passphrase = uuid::Uuid::new_v4().to_string(),
            }
            assert!(fetch(&other).is_none());
        }
        let prior = monitor.0.clone();
        drop(monitor);
        assert!(prior.read(&|| true).is_none());
        assert!(fetch(&login).is_none());
    }

    #[test]
    fn changed_shared_password_invalidates_only_the_affected_watches() {
        use crate::store::{Auth, Credential, Identity, Vault};
        let mut vault = Vault::default();
        let mut host = login().host;
        host.auth = Auth::Identity;
        host.identity = "shared".into();
        let mut other = login().host;
        other.id = "unaffected".into();
        vault
            .catalog
            .known
            .insert(host.endpoint(), "test-pin".into());
        vault.catalog.hosts.extend([host, other]);
        vault.catalog.identities.push(Identity {
            id: "shared".into(),
            auth: Auth::Password,
            ..Default::default()
        });
        let fixture = || Credential {
            value: uuid::Uuid::new_v4().to_string(),
            passphrase: String::new(),
        };
        vault.credentials.insert("shared".into(), fixture());
        let cache = LiveMetrics::default();
        let period = Duration::from_secs(3);
        let watch = cache
            .watch(&vault.login("monitor").unwrap(), period)
            .unwrap();
        let other = cache
            .watch(&vault.login("unaffected").unwrap(), period)
            .unwrap();
        vault.catalog.hosts[0].last_used = 42;
        cache.reconcile_logins(&vault);
        assert!(watch.0.state.lock().unwrap().active);
        vault.credentials.insert("shared".into(), fixture());
        cache.reconcile_logins(&vault);
        assert!(!watch.0.state.lock().unwrap().active);
        assert!(other.0.state.lock().unwrap().active);
    }

    #[test]
    fn watches_follow_open_overviews_and_change_period_without_losing_samples() {
        let cache = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        let watch = cache.watch(&login, period).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut last = None;
        assert!(matches!(watch.follow(&rx, &mut last), WatchUpdate::Collect));
        let inspector = cache.register(&login, Role::Inspector, period).unwrap();
        inspector.0.publish(&json!({"cpu":42, "diskUsed":16}));
        cache.set_interval(7);
        for slot in [&watch.0, &inspector.0] {
            assert_eq!(slot.period(), Duration::from_secs(7));
        }
        assert!(matches!(watch.follow(&rx, &mut last),
            WatchUpdate::Sample(data) if data.contains("cpu=42\n") && data.contains("diskUsed=16\n")));
        tx.send(session::Input::Stop).unwrap();
        assert!(matches!(watch.follow(&rx, &mut last), WatchUpdate::Stop));
        drop(inspector);
        assert!(matches!(watch.follow(&rx, &mut last), WatchUpdate::Collect));
        let monitor = cache.register(&login, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":56}));
        let replacement = cache.watch(&login, period).unwrap();
        assert!(matches!(replacement.follow(&rx, &mut None),
            WatchUpdate::Sample(data) if data.contains("cpu=56\n")));
    }

    #[test]
    fn automatic_account_changes_do_not_inherit_a_reading() {
        let host = crate::store::Host {
            auth: crate::store::Auth::Auto,
            username: String::new(),
            ..login().host
        };
        let mut vault = crate::store::Vault::default();
        ssh::permit_auto(&mut vault, &host).unwrap();
        vault
            .catalog
            .known
            .insert(host.endpoint(), "synthetic".into());
        vault.catalog.hosts.push(host);
        let identity = crate::store::Identity {
            id: "fixture".into(),
            username: "first".into(),
            auth: crate::store::Auth::Agent,
            automatic: true,
            ..Default::default()
        };
        vault.catalog.identities.push(identity);
        let login = vault.login("monitor").unwrap();
        let cache = LiveMetrics::default();
        let period = Duration::from_secs(3);
        let source = cache.register(&login, Role::Monitor, period).unwrap();
        source.0.publish(&json!({"cpu":76}));
        assert!(cache.select(&login, false, period).is_some());
        vault.catalog.identities[0].username = "second".into();
        let updated = vault.login("monitor").unwrap();
        assert!(cache.select(&updated, false, period).is_none());
    }

    #[test]
    fn cancelled_waiters_do_not_trigger_an_idle_watch() {
        let cache = LiveMetrics::default();
        let login = login();
        let owner = cache.watch(&login, Duration::from_secs(5)).unwrap();
        let calls = std::cell::Cell::new(0);
        let result = owner.0.read(&|| {
            calls.set(calls.get() + 1);
            calls.get() <= 1
        });
        assert!(result.is_none());
        let state = owner.0.state.lock().unwrap();
        assert!(!owner.0.requested(&state));
        assert_eq!(state.readers, 0);
    }

    #[test]
    fn live_status_off_allows_only_an_independent_monitor() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        assert!(store.select(&login, false, period).is_none());
        assert!(store.0.lock().unwrap().is_empty());
        let bg = store.watch(&login, period).unwrap();
        bg.0.publish(&json!({"cpu":1}));
        let inspector = store.register(&login, Role::Inspector, period).unwrap();
        inspector.0.publish(&json!({"cpu":2}));
        assert!(store.select(&login, false, period).is_none());
        assert_eq!(
            store
                .select(&login, true, period)
                .unwrap()
                .0
                .read(&|| true)
                .unwrap()
                .0["cpu"],
            2
        );
        let monitor = store.register(&login, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":3}));
        store.disable_background(&Default::default());
        assert!(bg.0.read(&|| true).is_none());
        assert!(inspector.0.read(&|| true).is_none());
        assert_eq!(
            store
                .select(&login, false, period)
                .unwrap()
                .0
                .read(&|| true)
                .unwrap()
                .0["cpu"],
            3
        );
        store.close();
        assert!(monitor.0.read(&|| true).is_none());
    }

    #[test]
    fn disabling_live_status_keeps_current_tray_watches_private_to_the_tray() {
        let store = LiveMetrics::default();
        let period = Duration::from_secs(3);
        let mut pinned = login();
        let mut unpinned = pinned.clone();
        unpinned.host.id = "same-endpoint".into();
        unpinned.host.pinned = true;
        let retained = store.watch(&pinned, period).unwrap();
        retained.0.publish(&json!({"cpu":41}));
        let removed = store.watch(&unpinned, period).unwrap();
        let inspector = store.register(&pinned, Role::Inspector, period).unwrap();

        // Pin and unpin after both streams started, without reconnecting.
        pinned.host.pinned = true;
        unpinned.host.pinned = false;
        let mut catalog = crate::store::Catalog {
            hosts: vec![pinned.host.clone(), unpinned.host.clone()],
            ..Default::default()
        };
        store.disable_background(&catalog);
        assert!(retained.0.matches(&pinned, true));
        assert!(!removed.0.matches(&unpinned, true));
        assert!(!inspector.0.matches(&pinned, true));
        assert!(store.select(&pinned, false, period).is_none());

        let monitor = store.register(&pinned, Role::Monitor, period).unwrap();
        monitor.0.publish(&json!({"cpu":52}));
        store.disable_background(&catalog);
        let (selected, owner) = store.select(&pinned, false, period).unwrap();
        assert!(owner.is_none());
        assert!(Arc::ptr_eq(&selected, &monitor.0));
        assert_eq!(selected.read(&|| true).unwrap().0["cpu"], 52);
        drop(monitor);
        assert!(store.select(&pinned, false, period).is_none());
        assert!(retained.0.matches(&pinned, true));

        catalog.hosts[0].pinned = false;
        store.disable_background(&catalog);
        assert!(!retained.0.matches(&pinned, true));
    }

    #[test]
    fn concurrent_leases_share_a_worker_and_expire_with_the_transport() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(3);
        let (slot, guard) = store.select(&login, true, period).unwrap();
        assert!(guard.is_some());
        let (again, duplicate) = store.select(&login, true, period).unwrap();
        assert!(duplicate.is_none() && Arc::ptr_eq(&slot, &again));
        assert!(store.select(&login, false, period).is_none());
        assert!(slot.read(&|| false).is_none());
        assert_eq!(slot.state.lock().unwrap().readers, 0);
        slot.publish(&json!({"cpu":12}));
        {
            let mut state = slot.state.lock().unwrap();
            state.sample.as_mut().unwrap().0 = Instant::now() - Duration::from_secs(6);
        }
        std::thread::scope(|scope| {
            let request = scope.spawn(|| slot.read(&|| true));
            let concurrent = scope.spawn(|| again.read(&|| true));
            let lock = slot.state.lock().unwrap();
            let (state, timeout) = slot
                .changed
                .wait_timeout_while(lock, Duration::from_secs(2), |s| s.readers < 2)
                .unwrap();
            assert!(!timeout.timed_out());
            drop(state);
            again.publish(&json!({"cpu":42}));
            let sample = request.join().unwrap().unwrap();
            assert_eq!(sample.0["cpu"], 42);
            assert_eq!(concurrent.join().unwrap().unwrap(), sample);
            assert_eq!(slot.state.lock().unwrap().readers, 0);
        });
        slot.state.lock().unwrap().expires = Instant::now();
        assert!(slot.read(&|| true).is_none());
        assert!(!slot.matches(&login, true));
        let (new, next) = store.select(&login, true, period).unwrap();
        assert!(next.is_some() && !Arc::ptr_eq(&new, &slot));
        store.disable_background(&Default::default());
        assert!(!new.matches(&login, true));
    }

    #[test]
    fn a_superseded_stream_cannot_publish_into_its_replacement() {
        let store = LiveMetrics::default();
        let login = login();
        let period = Duration::from_secs(5);
        let old = store.watch(&login, period).unwrap();
        let new = store.watch(&login, period).unwrap();
        old.0.publish(&json!({"cpu":23}));
        assert!(old.0.read(&|| true).is_none());
        new.0.publish(&json!({"cpu":35}));
        drop(old);
        assert_eq!(new.0.read(&|| true).unwrap().0["cpu"], 35);
    }

    #[test]
    fn detailed_metrics_include_bridges_in_rates_only_and_ignore_counter_resets() {
        let m = parse_metrics(
            "os=Linux\nhostname=test\nsample=100\n\
             ticks=cpu 100 10 20 100 0 0 0 0\nticks=cpu2 0 0 0 0 0 0 0 0\n\
             net=eth0 20 60\nnet=eth1 200 40\nnet=veth0 20 40\nsample=102\n\
             ticks=cpu 115 11 23 170 5 1 2 3\nticks=cpu2 10 0 5 85 0 0 0 0\n\
             net=eth0 2020 10\nnet=eth1 2200 2040\nnet=veth0 20000 30000\n\
             ram=1024\nramFree=256\nramCache=128\nswap=512\nswapFree=128\n\
             OutSegs=20\nRetransSegs=1\nload=0.4\nload5=0.2\nload15=0.1\n\
             disk=/dev/device 1024 512 512 50% /\ndisk=Disc A 256 64 192 25% /mnt/Work Files\n\
             disk=/dev/device 0 0 0 0% /system\ngpu=GPU, Model X, 9, 256, 8192, 60, [N/A]",
        )
        .unwrap();
        assert_eq!(m["cpu"], 24.);
        assert_eq!(m["cpuWait"], 5.);
        assert_eq!(m["cpuNice"], 1.);
        assert_eq!(m["cpuSteal"], 3.);
        assert_eq!(m["coreUsage"][0]["id"], 2);
        assert_eq!(m["coreUsage"][0]["usage"], 15.);
        assert_eq!(m["interfaces"][2]["name"], "veth0");
        assert_eq!(m["interfaces"][0]["up"], 0.);
        assert_eq!(m["networkDownBytesPerSecond"], 11990.);
        assert_eq!(m["networkUpBytesPerSecond"], 15980.);
        assert_eq!(m["rx"], 4220);
        assert_eq!(m["tx"], 2050);
        assert_eq!(m["memory"], 62.5);
        assert_eq!(m["ramUsed"], 640.);
        assert_eq!(m["swapUsed"], 384.);
        assert_eq!(m["tcpRetrans"], 5.);
        assert_eq!(m["load15"], 0.1);
        assert_eq!(m["disk"], 50);
        assert_eq!(m["disks"].as_array().unwrap().len(), 2);
        assert_eq!(m["disks"][1]["mount"], "/mnt/Work Files");
        assert_eq!(m["gpus"][0]["name"], "GPU, Model X");
        assert_eq!(m["gpus"][0]["utilization"], 9.);
        assert!(m["gpus"][0]["fan"].is_null());
    }

    #[test]
    fn malformed_samples_do_not_turn_missing_readings_into_numbers() {
        assert!(parse_metrics("os=Linux\ncpu=NaN\nram=inf\ndisk=invalid").is_err());
        let m = parse_metrics(
            "cpu=30\nload=NaN\nram=-1\nnet=unparsed\n\
          sample=20\nnet=en0 0 0\nsample=20\nnet=en0 100 200\ngpu=N/A\nOutSegs=0\nRetransSegs=0",
        )
        .unwrap();
        assert!(m["load"].is_null());
        assert!(m["memory"].is_null());
        assert!(m["tcpRetrans"].is_null());
        assert!(m["interfaces"][0]["up"].is_null());
        assert!(m["networkDownBytesPerSecond"].is_null());
        assert!(m["gpus"].as_array().unwrap().is_empty());
    }

    #[test]
    fn project_commands_include_only_reviewed_full_ids() {
        let command = |ids| {
            action_command(&Action::Compose {
                project: "demo".into(),
                service: None,
                ids,
                operation: ProjectOperation::Stop,
            })
        };
        let id = "a".repeat(64);
        assert_eq!(
            command(vec![id.clone()]).unwrap(),
            format!("docker stop {id}")
        );
        assert!(command(vec![]).is_err());
        assert!(command(vec![id.clone(), id]).is_err());
        assert!(command(vec!["a".repeat(12)]).is_err());
    }

    #[test]
    fn signals_require_one_pid_and_a_process_start_time() {
        let started = "Mon Jan 5 21:02:34 2026";
        let row = process(" 500  47.1   412 Mon Jan  5 21:02:34 2026 Worker name").unwrap();
        assert_eq!(row["name"], "Worker name");
        assert_eq!(row["started"], started);
        let force = |pid, start: &str| {
            action_command(&Action::Force {
                pid,
                started: start.into(),
            })
        };
        assert!(force(0, started).is_err());
        assert!(force(1, started).is_err());
        assert!(force(u32::MAX, started).is_err());
        for invalid in [
            "",
            "Mon Jan 5 21:02:34 2026'",
            "Mon Jan 5 21:02:34 ;foo",
            "Mon J'n 5 21:02:34 2026",
        ] {
            assert!(force(15, invalid).is_err());
        }
        let cmd = force(500, started).unwrap();
        assert!(cmd.contains("ps -p 500 -o lstart=") && cmd.contains(started));
        assert!(cmd.ends_with("kill -KILL 500"));
        assert!(action_command(&Action::Terminate {
            pid: 500,
            started: started.into()
        })
        .unwrap()
        .ends_with("kill -TERM 500"));
        assert!(serde_json::from_value::<Action>(
            json!({"kind":"force","pid":"-1","started":started})
        )
        .is_err());
        assert!(serde_json::from_value::<Action>(
            json!({"kind":"terminate","pid":3,"started":started,"signal":"OTHER"})
        )
        .is_err());
    }

    #[test]
    fn container_is_a_foreground_command_after_the_host_setup() {
        let id = "1234567890abcdef".repeat(4);
        for mode in [Mode::Shell, Mode::Logs] {
            let command = container_command(&id, mode).unwrap();
            for end in ["", "\r", "\n", "\r\n"] {
                let setup = format!("export DOCKER_CONTEXT=test{end}");
                let input = container_startup(setup.clone(), &command);
                assert_eq!(
                    input,
                    format!(
                        "{}{} {command}",
                        setup,
                        if end.is_empty() { "\r" } else { "" }
                    )
                );
            }
            assert_eq!(
                container_startup(String::new(), &command),
                format!(" {command}")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn finishing_docker_returns_to_the_configured_host_shell() {
        let id = "0123456789abcdef".repeat(4);
        for mode in [Mode::Shell, Mode::Logs] {
            let command = container_command(&id, mode).unwrap();
            let input = container_startup("export DOCKER_CONTEXT=fixture\n".into(), &command);
            let stub = r#"docker() { printf '%s\n' "$DOCKER_CONTEXT"; return 130; }"#;
            let script = format!("{stub}\n{input}\nprintf 'host:%s' \"$?\"");
            let output = std::process::Command::new("/bin/sh")
                .env_clear()
                .args(["-c", &script])
                .output()
                .unwrap();
            assert_eq!(output.stdout, b"fixture\nhost:130");
        }
    }

    #[test]
    fn docker_only_accepts_full_ids_and_fixed_actions() {
        let id = "1234567890abcdef".repeat(4);
        let mut rows = containers(&format!(
            "{id}\tapp\tsite:1\trunning\tUp 5 hours\ninvalid\twrong\tv1\trunning\tUp"
        ));
        add_stats(&mut rows, &format!("{id}\t30%\t2 / 10\t3 / 6\t5 / 8"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["cpu"], "30%");
        for invalid in [
            "",
            "web",
            "-a",
            "123456789abc",
            &id.to_uppercase(),
            &format!("{id};"),
            &format!("{} ", &id[1..]),
        ] {
            assert!(action_command(&Action::Start { id: invalid.into() }).is_err());
            assert!(container_command(invalid, Mode::Shell).is_err());
            assert!(container_command(invalid, Mode::Logs).is_err());
        }
        assert_eq!(
            action_command(&Action::Restart { id: id.clone() }).unwrap(),
            format!("docker restart {id}")
        );
        assert_eq!(
            container_command(&id, Mode::Logs).unwrap(),
            format!("docker logs --follow --tail 200 {id}")
        );
        assert!(container_command(&id, Mode::Shell)
            .unwrap()
            .starts_with(&format!("docker exec -it {id} sh")));
        assert!(serde_json::from_value::<Action>(json!({"kind":"remove","id":id})).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn shell_samples_accept_synthetic_linux_and_darwin_utilities() {
        // Stub all machine-specific utilities and file reads. No host, Docker,
        // process or other local system state is inspected by this fixture.
        let fixture = r#"
uname() { if [ "$1" = "-n" ]; then echo test; else echo "$os"; fi; }
sleep() { second=1; }
df() { printf 'Filesystem size used available capacity mount\n/dev/root 100 20 80 20%% /\n'; }
nvidia_smi() { echo 'Model, 21, 321, 456, 65, 34'; }
top() { second=1; echo 'CPU usage: 14% user, 12% sys, 74% idle'; }
date() { echo 101; }
netstat() { printf 'Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\nen0 1500 <Link#1> 0000 2 0 200 5 0 500 0\nen1 1500 <Link#2> 4 0 400 6 0 600 0\n'; }
sw_vers() { echo '14'; }
vm_stat() { printf 'Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free: 1024.\nPages inactive: 2048.\nPages speculative: 128.\nFile-backed pages: 4096.\n'; }
sysctl() {
 case "$2" in
 hw.ncpu) echo 8 ;;
 vm.loadavg) echo '{ 3.90 2.3 1.0 }' ;;
 kern.boottime) echo '{ sec = 20, usec = 0 }' ;;
 hw.memsize) echo 67108864 ;;
 vm.swapusage) echo 'total = 4.0G used = 1024.00M free = 3.0G' ;;
 esac
}
awk() {
 case "$2" in
 fixture/uptime) echo $((100+second)) | command awk "$1" ;;
 fixture/stat) printf 'cpu %s 0 0 %s 0 0 0 0\ncpu0 %s 0 0 %s 0 0 0 0\n' "$((second*25))" "$((second*75))" "$((second*25))" "$((second*75))" | command awk "$1" ;;
 fixture/net/dev) printf 'headers\nheaders\neth0: 100 0 0 0 0 0 0 0 200 0\n' | command awk "$1" ;;
 fixture/loadavg) echo '0.2 0.3 0.4' | command awk "$1" ;;
 fixture/meminfo) printf 'MemTotal: 8192\nMemFree: 2048\nCached: 1024\nBuffers: 1024\nSReclaimable: 512\nShmem: 64\n' | command awk "$1" ;;
 /dev/null) printf 'Tcp: RtoAlgorithm OutSegs RetransSegs ActiveOpens\nTcp: 0 10 1 30\n' | command awk "$1" ;;
 *) command awk "$@" ;;
 esac
}
"#;
        let stubbed = SAMPLE
            .replace("nvidia-smi", "nvidia_smi")
            .replace("/proc/net/snmp", "/dev/null")
            .replace("/proc/", "fixture/")
            .replace("/etc/os-release", "/dev/null");
        let run = |os: &str, compact: u8, warmup: u8| {
            let output = std::process::Command::new("/bin/sh")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("compact", compact.to_string())
                .env("warmup", warmup.to_string())
                .args(["-c", &format!("os={os}; second=0\n{fixture}\n{stubbed}")])
                .output()
                .unwrap();
            assert!(
                output.status.success() && output.stderr.is_empty(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        for os in ["Linux", "Darwin"] {
            let stdout = run(os, 0, 1);
            assert!(stdout.contains("gpuAvailable=1"));
            let m = parse_metrics(&stdout).unwrap();
            let compact = run(os, 1, 1);
            assert!(!compact.contains("gpuAvailable="));
            assert!(!compact.contains("ticks=cpu0 "));
            let card = parse_metrics(&compact).unwrap();
            assert_eq!(sampling::summary(&m), sampling::summary(&card));
            let refresh = run(os, 1, 0);
            assert_eq!(refresh.matches("sample=").count(), 1);
            assert_eq!(m["disk"], 20);
            assert!(m["gpus"].as_array().unwrap().is_empty());
            if os == "Linux" {
                assert_eq!(m["cores"], 1.);
                assert_eq!(m["coreUsage"][0]["usage"], 25.);
                assert_eq!(m["memory"], 50.);
                assert_eq!(m["ramUsed"], 4096.);
                assert_eq!(m["cpu"], 25.);
                assert_eq!(m["tcpRetrans"], 10.);
                assert_eq!(m["tx"], 200);
            } else {
                assert_eq!(m["cpu"], 26.);
                assert_eq!(m["ramFree"], 4608.);
                assert_eq!(m["ramCache"], 15872.);
                assert_eq!(m["swapUsed"], 1048576.);
                assert_eq!(m["tx"], 1100);
                assert_eq!(m["rx"], 600);
                assert_eq!(m["interfaces"][1]["rx"], 400);
                assert_eq!(m["interfaces"][1]["tx"], 600);
                assert_eq!(m["uptime"], 81.);
            }
        }
    }
}
