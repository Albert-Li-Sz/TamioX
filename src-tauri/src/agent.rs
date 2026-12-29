//! The desktop is the only authority for MCP permissions and activity.
//! Never trust a client-supplied name to identify an approved application.
#[path = "agent_activity.rs"]
mod activity;
#[path = "agent_protocol.rs"]
mod protocol;
#[path = "agent_transport.rs"]
mod transport;

pub use activity::Step;
pub(crate) use activity::{retain_recent, scrub_activity};
pub use transport::{setup, stdio};

use crate::{
    agent_tools,
    store::{Store, Vault},
    Reply,
};
use activity::{Log, Secrets};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{watch, Semaphore};
use uuid::Uuid;

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(crate) fn readable(s: &str) -> bool {
    !s.chars().any(|c| (c.is_control() && !matches!(c,'\n'|'\t'))
        || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
}

fn label(s: &str) -> bool {
    readable(s) && !s.contains(['\n', '\t', '\u{2028}', '\u{2029}'])
}

pub(crate) fn scrub(vault: &Vault, text: String) -> String {
    Secrets::new(vault, &Value::Null).clean(text)
}

pub(crate) fn safe_field(vault: &Vault, args: &Value, text: &str) -> bool {
    !Secrets::new(vault, args).sensitive(text)
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct RunResult {
    pub host: String,
    pub exit_code: Option<i32>,
    pub tail: String,
}

#[derive(Clone, Default)]
struct Origin {
    source: String,
    fingerprint: Option<String>,
}

#[derive(Clone, Serialize)]
struct Request {
    id: String,
    client: String,
    source: String,
    remember: bool,
    task: String,
    tool: String,
    summary: String,
    targets: Vec<String>,
    detail: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Grant {
    id: String,
    client: String,
    source: String,
    fingerprint: String,
    #[serde(default)]
    superseded: bool,
    #[serde(skip)]
    expires: Option<(Instant, u64)>,
}
impl Grant {
    fn active(&self) -> bool {
        self.expires
            .is_none_or(|(deadline, epoch)| Instant::now() < deadline && millis() < epoch)
    }
    fn matches(&self, request: &Request, source: &Origin) -> bool {
        request.remember
            && !self.superseded
            && self.client == request.client
            && self.source == source.source
            && Some(&self.fingerprint) == source.fingerprint.as_ref()
            && self.active()
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Settings {
    enabled: bool,
    grants: Vec<Grant>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            grants: Vec::new(),
        }
    }
}
impl Settings {
    fn start(db: &Store) -> Result<Self> {
        let vault = db.snapshot()?;
        let settings = Self::read(&vault)?;
        // The exclusive host lock has been acquired and no listener has
        // started yet. Only an earlier process could have left these steps.
        if vault
            .catalog
            .activity
            .iter()
            .any(|step| step.outcome == "Pending")
        {
            db.update(|v| {
                for step in &mut v.catalog.activity {
                    if step.outcome == "Pending" {
                        step.outcome = "Interrupted".into();
                    }
                }
                Ok(())
            })?;
        }
        Ok(settings)
    }
    fn read(vault: &Vault) -> Result<Self> {
        match vault.local.get("mcp") {
            None => Ok(Self::default()),
            Some(value) => Ok(serde_json::from_value(value.clone())?),
        }
    }
    fn save(&self, db: &Store) -> Result<()> {
        let mut persisted = self.clone();
        // Session grants must not turn into permanent grants on restart.
        persisted.grants.retain(|grant| grant.expires.is_none());
        db.update(|vault| {
            vault
                .local
                .insert("mcp".into(), serde_json::to_value(&persisted)?);
            Ok(())
        })?;
        Ok(())
    }
    fn remember(&mut self, pending: &Pending, decision: Decision) -> Result<Permit> {
        let request = &pending.request;
        ensure!(request.remember, "This request requires one-time approval");
        let fingerprint = pending
            .origin
            .fingerprint
            .clone()
            .context("Unverified client")?;
        let expires = match decision {
            Decision::Hour => Some((
                Instant::now() + Duration::from_secs(3600),
                millis() + 3_600_000,
            )),
            Decision::Always => None,
            _ => anyhow::bail!("Invalid decision"),
        };
        // Reapproving an updated client replaces its old binary's grant.
        self.grants.retain(|g| {
            g.active() && (g.client != request.client || g.source != pending.origin.source)
        });
        let id = Uuid::new_v4().to_string();
        self.grants.push(Grant {
            id: id.clone(),
            client: request.client.clone(),
            source: pending.origin.source.clone(),
            fingerprint,
            superseded: false,
            expires,
        });
        Ok(Permit::Grant(id))
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Deny,
    Once,
    Hour,
    Always,
}

struct Call {
    id: String,
    generation: u64,
    input_closed: AtomicBool,
    cancelled: AtomicBool,
}
impl Call {
    fn new(generation: u64) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            generation,
            input_closed: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        }
    }
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    fn cancel(&self, app: &AppHandle) {
        self.cancelled.store(true, Ordering::Release);
        let agent = app.state::<Agent>();
        let mut live = agent.lock();
        if live.remove(&self.id) {
            drop(live);
            changed(app);
        }
    }
}

struct Pending {
    request: Request,
    origin: Origin,
    answer: mpsc::Sender<Option<Permit>>,
    deadline: Instant,
    call: Arc<Call>,
}
impl Pending {
    fn expired(&self) -> bool {
        self.call.cancelled() || Instant::now() >= self.deadline
    }
}

#[derive(Default)]
struct Live {
    generation: u64,
    terminating: bool,
    settings: Option<Settings>,
    running: bool,
    error: Option<&'static str>,
    pending: VecDeque<Pending>,
}
impl Live {
    fn enabled(&self) -> bool {
        !self.terminating && self.settings.as_ref().is_some_and(|s| s.enabled)
    }
    fn accepts(&self, call: &Call) -> bool {
        self.serving(call.generation) && !call.cancelled()
    }
    fn serving(&self, generation: u64) -> bool {
        self.enabled() && self.running && self.generation == generation
    }
    fn stop(&mut self) {
        self.running = false;
        self.pending.clear();
    }
    fn remove(&mut self, id: &str) -> bool {
        let count = self.pending.len();
        self.pending.retain(|p| p.request.id != id);
        count != self.pending.len()
    }
    // Closing stdin still allows replies to previously authorized calls.
    // Withdraw unanswered prompts, including calls still preparing a plan.
    fn close_input(&mut self, call: &Call) -> bool {
        call.input_closed.store(true, Ordering::Release);
        self.remove(&call.id)
    }
    // Only a verified process at the same path can retire an old version.
    // Rolling a client back later must not silently reinstate its grant.
    fn observe_origin(&mut self, db: &Store, origin: &Origin) -> Result<bool> {
        let (Some(settings), Some(image)) = (&mut self.settings, &origin.fingerprint) else {
            return Ok(false);
        };
        let mut updated = false;
        for grant in &mut settings.grants {
            if !grant.superseded && grant.source == origin.source && grant.fingerprint != *image {
                grant.superseded = true;
                updated = true;
            }
        }
        if updated {
            settings.save(db)?;
        }
        Ok(updated)
    }
    fn status(&self) -> Value {
        let grants: Vec<_> = self
            .settings
            .iter()
            .flat_map(|s| &s.grants)
            .filter(|grant| grant.active())
            .map(|grant| {
                json!({
                    "id":grant.id,"client":grant.client,"source":grant.source,
                    "superseded":grant.superseded,
                    "expiresAt":grant.expires.map(|(_, epoch)| epoch)
                })
            })
            .collect();
        let mut pending = self.pending.iter().filter(|p| !p.expired());
        let first = pending.next();
        json!({
            "enabled":self.enabled(), "running":self.running, "error":self.error,
            "request":first.map(|p| &p.request),
            "remainingMs":first.map(|p| p.deadline.saturating_duration_since(Instant::now()).as_millis() as u64),
            "queued":pending.count(),
            "grants":grants, "executable":transport::executable()
        })
    }
    fn decide(&mut self, db: &Store, id: &str, decision: Decision) -> Result<()> {
        self.pending.retain(|p| !p.expired());
        let pending = self
            .pending
            .front()
            .filter(|p| p.request.id == id && self.accepts(&p.call))
            .context("Request expired")?;
        let permit = match decision {
            Decision::Deny => None,
            Decision::Once => Some(Permit::Once),
            Decision::Hour | Decision::Always => {
                let mut settings = self.settings.clone().context("MCP disabled")?;
                let permit = settings.remember(pending, decision)?;
                settings.save(db)?;
                self.settings = Some(settings);
                // The first call must also stop if this grant is revoked.
                Some(permit)
            }
        };
        let pending = self.pending.pop_front().context("Request expired")?;
        let _ = pending.answer.send(permit);
        Ok(())
    }
    fn set_enabled(&mut self, db: &Store, enabled: bool) -> Result<()> {
        let mut settings = match &self.settings {
            Some(s) => s.clone(),
            None => Settings::read(&db.snapshot()?)?,
        };
        settings.enabled = enabled;
        if !enabled {
            settings.grants.retain(|g| g.expires.is_none());
        }
        settings.save(db)?;
        self.settings = Some(settings);
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
        self.stop();
        Ok(())
    }
    fn revoke(&mut self, db: &Store, id: &str) -> Result<()> {
        let mut settings = self.settings.clone().context("MCP unavailable")?;
        settings.grants.retain(|g| g.id != id && g.active());
        settings.save(db)?;
        self.settings = Some(settings);
        Ok(())
    }
}

pub struct Agent {
    live: Mutex<Live>,
    changed: watch::Sender<u64>,
    workers: Arc<Semaphore>,
}
impl Default for Agent {
    fn default() -> Self {
        Self {
            live: Mutex::default(),
            changed: watch::channel(0).0,
            workers: Arc::new(Semaphore::new(32)),
        }
    }
}
impl Agent {
    fn lock(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(|err| err.into_inner())
    }
}

fn changed(app: &AppHandle) {
    let _ = app.emit("agent-changed", ());
}
fn catalog_changed(app: &AppHandle) {
    let _ = app.emit("catalog-changed", ());
}

pub fn shutdown(app: &AppHandle) {
    let state = app.state::<Agent>();
    let mut live = state.lock();
    live.terminating = true;
    live.stop();
    live.generation = live.generation.wrapping_add(1);
    state.changed.send_replace(live.generation);
}

#[tauri::command]
pub fn agent_status(app: AppHandle) -> Value {
    app.state::<Agent>().lock().status()
}

#[tauri::command]
pub async fn decide(app: AppHandle, id: String, decision: Decision) -> Reply<()> {
    crate::blocking(move || {
        let result = app
            .state::<Agent>()
            .lock()
            .decide(crate::store(&app)?, &id, decision);
        changed(&app);
        result
    })
    .await
}

#[tauri::command]
pub async fn agent_set_enabled(app: AppHandle, enabled: bool) -> Reply<()> {
    crate::blocking(move || {
        let state = app.state::<Agent>();
        let mut live = state.lock();
        live.set_enabled(crate::store(&app)?, enabled)?;
        state.changed.send_replace(live.generation);
        drop(live);
        changed(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn agent_revoke(app: AppHandle, id: String) -> Reply<()> {
    crate::blocking(move || {
        app.state::<Agent>()
            .lock()
            .revoke(crate::store(&app)?, &id)?;
        changed(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn agent_clear_activity(app: AppHandle) -> Reply<()> {
    crate::blocking(move || {
        crate::store(&app)?.update(|vault| {
            vault.catalog.activity.clear();
            vault
                .local
                .insert("activityClearedAt".into(), json!(millis()));
            Ok(())
        })?;
        catalog_changed(&app);
        Ok(())
    })
    .await
}

enum Permit {
    Once,
    Grant(String),
}
impl Permit {
    fn valid(&self, live: &Live, call: &Call) -> bool {
        live.accepts(call)
            && match self {
                Self::Once => true,
                Self::Grant(id) => live
                    .settings
                    .iter()
                    .flat_map(|s| &s.grants)
                    .any(|g| g.id == *id && !g.superseded && g.active()),
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    Declined,
    TimedOut,
    Cancelled,
    Revoked,
}
impl Refusal {
    fn message(self) -> &'static str {
        match self {
            Self::Declined => "Declined",
            Self::TimedOut => "Timed out",
            Self::Cancelled => "Cancelled",
            Self::Revoked => "Authorization revoked",
        }
    }
}

fn wait_for_decision(
    receive: mpsc::Receiver<Option<Permit>>,
    deadline: Instant,
    call: &Call,
) -> Result<Permit, Refusal> {
    match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Some(permit)) => Ok(permit),
        Ok(None) => Err(Refusal::Declined),
        Err(_) if call.cancelled() || call.input_closed.load(Ordering::Acquire) => {
            Err(Refusal::Cancelled)
        }
        Err(_) if Instant::now() >= deadline => Err(Refusal::TimedOut),
        Err(_) => Err(Refusal::Cancelled),
    }
}

fn approve(
    app: &AppHandle,
    call: &Arc<Call>,
    origin: &Origin,
    request: Request,
) -> Result<Permit, Refusal> {
    let state = app.state::<Agent>();
    let (answer, receive) = mpsc::channel();
    let deadline = Instant::now() + Duration::from_secs(120);
    let first = {
        let mut live = state.lock();
        if !live.accepts(call) {
            return Err(Refusal::Cancelled);
        }
        if let Some(grant) = live
            .settings
            .iter()
            .flat_map(|s| &s.grants)
            .find(|g| g.matches(&request, origin))
        {
            return Ok(Permit::Grant(grant.id.clone()));
        }
        if call.input_closed.load(Ordering::Acquire) {
            return Err(Refusal::Cancelled);
        }
        let first = live.pending.is_empty();
        live.pending.push_back(Pending {
            request,
            answer,
            deadline,
            origin: origin.clone(),
            call: call.clone(),
        });
        first
    };
    changed(app);
    // The first prompt can still be pending when the user hides the window
    // in the tray. Show the queue again without interrupting a visible review.
    if first
        || app.get_webview_window("main").is_some_and(|window| {
            !window.is_visible().unwrap_or(true) || window.is_minimized().unwrap_or(false)
        })
    {
        crate::desktop::show(app);
    }
    let permit = wait_for_decision(receive, deadline, call);
    if state.lock().remove(&call.id) {
        changed(app);
    }
    permit
}

fn execute(
    app: &AppHandle,
    call: Arc<Call>,
    client: &str,
    origin: &Origin,
    tool: &str,
    args: &Value,
) -> Result<Value> {
    let state = app.state::<Agent>();
    ensure!(state.lock().accepts(&call), "MCP unavailable");
    let db = crate::store(app).map_err(|_| anyhow::anyhow!("Vault unavailable"))?;
    let vault = db
        .snapshot()
        .map_err(|_| anyhow::anyhow!("Vault unavailable"))?;
    let secrets = Secrets::new(&vault, args);
    let task = match args.get("task") {
        Some(task) => task.as_str().context("Invalid task")?.trim(),
        None => "",
    };
    ensure!(task.chars().count() <= 256 && label(task), "Invalid task");
    let plan = agent_tools::prepare(&vault, tool, args).map_err(|e| secrets.error(e))?;
    ensure!(
        readable(&plan.detail) && label(&plan.summary) && plan.targets.iter().all(|s| label(s)),
        "Invalid request"
    );
    let client_name = secrets.log(if client.is_empty() {
        "Unnamed MCP client"
    } else {
        client
    });
    let source = secrets.clean(origin.source.clone());
    let request = Request {
        id: call.id.clone(),
        remember: !plan.require_once
            && origin.fingerprint.is_some()
            && source == origin.source
            && client_name == client,
        client: client_name,
        source,
        task: secrets.log(task),
        tool: tool.to_owned(),
        summary: secrets.log(&plan.summary),
        targets: plan
            .targets
            .iter()
            .map(|s| secrets.clean(s.clone()))
            .collect(),
        detail: secrets.clean(plan.detail.clone()),
    };
    // An action with obscured text cannot be reviewed reliably.
    ensure!(
        request.detail == plan.detail
            && request.summary == plan.summary
            && request.targets == plan.targets,
        "Cannot display this request safely"
    );
    let log = Log::start(db, &request, &plan, &secrets).context("Could not record activity")?;
    catalog_changed(app);
    let permit = approve(app, &call, origin, request);
    let active = || permit.as_ref().is_ok_and(|p| p.valid(&state.lock(), &call));
    let approved = active();
    let result = if approved {
        let outcome = plan.execute(app, &vault, &call.id, args, &active);
        // The user may have saved additional credentials during approval
        // or execution. Mask both old and new values before logging replies.
        db.snapshot()
            .map_err(|_| anyhow::anyhow!("Vault unavailable"))
            .and_then(|current| {
                let latest = Secrets::new(&current, args);
                outcome
                    .map(|mut result| {
                        secrets.filter(&mut result);
                        latest.filter(&mut result);
                        result
                    })
                    .map_err(|e| latest.error(secrets.error(e)))
            })
    } else {
        let refusal = permit.as_ref().err().copied().unwrap_or_else(|| {
            if call.cancelled() {
                Refusal::Cancelled
            } else {
                Refusal::Revoked
            }
        });
        Err(anyhow::anyhow!(refusal.message()))
    };
    log.finish(
        db,
        &result,
        matches!(permit, Err(Refusal::Declined)),
        &secrets,
        args,
    )
    .context("Could not update activity")?;
    catalog_changed(app);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Live {
        Live {
            settings: Some(Settings::default()),
            running: true,
            ..Live::default()
        }
    }

    fn pending(id: &str) -> (Pending, mpsc::Receiver<Option<Permit>>) {
        let (answer, receiver) = mpsc::channel();
        let origin = Origin {
            source: "/apps/client".into(),
            fingerprint: Some("test-image".into()),
        };
        let request = Request {
            id: id.into(),
            client: "editor".into(),
            source: origin.source.clone(),
            remember: true,
            task: String::new(),
            tool: "list_hosts".into(),
            summary: "List".into(),
            targets: Vec::new(),
            detail: String::new(),
        };
        let mut call = Call::new(0);
        call.id = id.into();
        let pending = Pending {
            request,
            origin,
            answer,
            deadline: Instant::now() + Duration::from_secs(120),
            call: Arc::new(call),
        };
        (pending, receiver)
    }

    #[test]
    fn same_client_name_does_not_identify_the_calling_program() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (entry, rx) = pending("first");
        let mut request = entry.request.clone();
        let caller = entry.origin.clone();
        live.pending.push_back(entry);
        live.decide(&db, "first", Decision::Always)?;
        assert!(matches!(rx.recv()?, Some(Permit::Grant(_))));
        let restored = Settings::read(&db.snapshot()?)?;
        let grant = &restored.grants[0];
        assert!(grant.matches(&request, &caller));
        assert!(!grant.matches(&request, &Origin::default()));
        assert!(!grant.matches(
            &request,
            &Origin {
                source: "/other/path".into(),
                ..caller.clone()
            }
        ));
        assert!(!grant.matches(
            &request,
            &Origin {
                fingerprint: Some("other-image".into()),
                ..caller.clone()
            }
        ));
        request.remember = false;
        assert!(!grant.matches(&request, &caller));
        assert!(!live.status().to_string().contains("test-image"));
        live.revoke(&db, &grant.id)?;
        assert!(Settings::read(&db.snapshot()?)?.grants.is_empty());
        Ok(())
    }

    #[test]
    fn updated_program_retires_only_grants_for_its_old_image() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (entry, rx) = pending("v1");
        let mut origin = entry.origin.clone();
        live.pending.push_back(entry);
        live.decide(&db, "v1", Decision::Always)?;
        let permit = rx.recv()?.context("Missing permit")?;
        assert!(!live.observe_origin(&db, &Origin::default())?);
        assert!(!live.observe_origin(&db, &origin)?);
        assert!(permit.valid(&live, &Call::new(0)));
        origin.fingerprint = Some("new-image".into());
        assert!(live.observe_origin(&db, &origin)?);
        assert!(!permit.valid(&live, &Call::new(0)));
        assert_eq!(live.status()["grants"][0]["superseded"], true);
        assert!(Settings::read(&db.snapshot()?)?.grants[0].superseded);
        let (mut next, next_rx) = pending("v2");
        next.origin = origin;
        live.pending.push_back(next);
        live.decide(&db, "v2", Decision::Always)?;
        assert!(matches!(next_rx.recv()?, Some(Permit::Grant(_))));
        assert_eq!(live.status()["grants"][0]["superseded"], false);
        assert_eq!(Settings::read(&db.snapshot()?)?.grants.len(), 1);
        Ok(())
    }

    #[test]
    fn approval_outcomes_distinguish_timeout_withdrawal_and_user_denial() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (entry, rx) = pending("deny");
        let call = entry.call.clone();
        let deadline = entry.deadline;
        live.pending.push_back(entry);
        let (other, other_rx) = pending("withdraw");
        let other_call = other.call.clone();
        live.pending.push_back(other);
        let status = live.status();
        assert_eq!(status["queued"], 1);
        assert_eq!(status["request"]["id"], "deny");
        assert!((1..=120_000).contains(&status["remainingMs"].as_u64().unwrap()));
        live.decide(&db, "deny", Decision::Deny)?;
        assert_eq!(
            wait_for_decision(rx, deadline, &call).err(),
            Some(Refusal::Declined)
        );
        assert_eq!(live.status()["queued"], 0);
        assert!(live.close_input(&other_call));
        assert_eq!(
            wait_for_decision(other_rx, deadline, &other_call).err(),
            Some(Refusal::Cancelled)
        );
        let (timed, timed_rx) = pending("timeout");
        assert_eq!(
            wait_for_decision(timed_rx, Instant::now(), &timed.call).err(),
            Some(Refusal::TimedOut)
        );
        Ok(())
    }

    #[test]
    fn audit_records_the_actual_reason_an_approval_did_not_run() -> Result<()> {
        let db = Store::memory_store()?;
        let vault = db.snapshot()?;
        let args = json!({});
        let plan = agent_tools::prepare(&vault, "list_hosts", &args)?;
        let secrets = Secrets::new(&vault, &args);
        for reason in [
            Refusal::Declined,
            Refusal::TimedOut,
            Refusal::Cancelled,
            Refusal::Revoked,
        ] {
            let (entry, _) = pending(reason.message());
            let log = Log::start(&db, &entry.request, &plan, &secrets)?;
            log.finish(
                &db,
                &Err(anyhow::anyhow!(reason.message())),
                reason == Refusal::Declined,
                &secrets,
                &args,
            )?;
            let saved = db.snapshot()?;
            let step = saved
                .catalog
                .activity
                .iter()
                .find(|s| s.id == entry.request.id)
                .unwrap();
            assert_eq!(step.outcome, reason.message());
        }
        Ok(())
    }

    #[test]
    fn stopping_mcp_drops_hourly_grants_but_keeps_permanent_grants_revocable() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        for (id, decision) in [("hour", Decision::Hour), ("always", Decision::Always)] {
            let (mut entry, rx) = pending(id);
            entry.request.client = id.into();
            live.pending.push_back(entry);
            live.decide(&db, id, decision)?;
            assert!(matches!(rx.recv()?, Some(Permit::Grant(_))));
        }
        assert_eq!(live.status()["grants"].as_array().unwrap().len(), 2);
        live.set_enabled(&db, false)?;
        live.set_enabled(&db, true)?;
        let status = live.status();
        let grants = status["grants"].as_array().unwrap();
        assert_eq!(grants.len(), 1);
        assert_eq!(grants[0]["client"], "always");
        live.revoke(&db, grants[0]["id"].as_str().unwrap())?;
        assert_eq!(live.status()["grants"], json!([]));
        Ok(())
    }

    #[test]
    fn approval_queue_preserves_unrelated_calls_and_rejects_expired_entries() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (first, rx1) = pending("first");
        let (mut second, rx2) = pending("second");
        second.request.remember = false;
        live.pending.extend([first, second]);
        assert!(live.decide(&db, "second", Decision::Once).is_err());
        live.decide(&db, "first", Decision::Deny)?;
        assert!(rx1.recv()?.is_none());
        assert!(live.decide(&db, "second", Decision::Always).is_err());
        live.decide(&db, "second", Decision::Once)?;
        assert!(matches!(rx2.recv()?, Some(Permit::Once)));
        assert!(live.settings.as_ref().unwrap().grants.is_empty());
        let (mut timed_out, rx3) = pending("expired");
        timed_out.deadline = Instant::now();
        live.pending.push_back(timed_out);
        assert!(live.decide(&db, "expired", Decision::Hour).is_err());
        assert!(rx3.recv().is_err());
        Ok(())
    }

    #[test]
    fn hourly_permissions_expire_and_never_survive_restart() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (entry, rx) = pending("temp");
        live.pending.push_back(entry);
        live.decide(&db, "temp", Decision::Hour)?;
        let permit = rx.recv()?.context("Missing hourly permit")?;
        let call = Call::new(live.generation);
        assert!(permit.valid(&live, &call));
        let status = live.status();
        assert!(status["grants"][0]["expiresAt"].as_u64().unwrap() > millis() + 3_500_000);
        assert!(Settings::read(&db.snapshot()?)?.grants.is_empty());
        live.settings.as_mut().unwrap().grants[0].expires = Some((Instant::now(), u64::MAX));
        assert_eq!(live.status()["grants"], json!([]));
        assert!(!permit.valid(&live, &call));
        Ok(())
    }

    #[test]
    fn disabled_service_cancels_prompts_and_rejects_previous_connections() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (entry, rx) = pending("old");
        let call = entry.call.clone();
        live.pending.push_back(entry);
        assert!(live.accepts(&call));
        live.set_enabled(&db, false)?;
        assert!(!Settings::read(&db.snapshot()?)?.enabled);
        assert!(!live.accepts(&call));
        assert!(rx.recv().is_err());
        assert!(live.decide(&db, "old", Decision::Always).is_err());
        live.set_enabled(&db, true)?;
        live.running = true;
        assert!(!live.accepts(&call));
        assert!(live.accepts(&Call::new(live.generation)));
        Ok(())
    }

    #[test]
    fn revoking_one_grant_stops_its_queued_work_only() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let mut permits = Vec::new();
        for id in ["first", "second"] {
            let (mut entry, rx) = pending(id);
            entry.origin.source = format!("/apps/{id}");
            entry.request.source.clone_from(&entry.origin.source);
            live.pending.push_back(entry);
            live.decide(&db, id, Decision::Always)?;
            permits.push(rx.recv()?.context("Missing permission")?);
        }
        let call = Call::new(live.generation);
        let grants = Settings::read(&db.snapshot()?)?.grants;
        let first = &permits[0];
        let second = &permits[1];
        assert!(first.valid(&live, &call) && second.valid(&live, &call));
        live.revoke(&db, &grants[0].id)?;
        assert!(!first.valid(&live, &call) && second.valid(&live, &call));
        assert_eq!(Settings::read(&db.snapshot()?)?.grants.len(), 1);
        call.cancelled.store(true, Ordering::Release);
        assert!(!second.valid(&live, &call));
        Ok(())
    }

    #[test]
    fn closing_one_client_withdraws_its_unanswered_request() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (first, rx1) = pending("first");
        let (second, rx2) = pending("second");
        let first_call = first.call.clone();
        let second_call = second.call.clone();
        live.pending.extend([first, second]);
        assert!(live.close_input(&first_call));
        assert!(rx1.recv().is_err());
        assert!(live.decide(&db, "first", Decision::Always).is_err());
        assert!(live.settings.as_ref().unwrap().grants.is_empty());
        live.decide(&db, "second", Decision::Once)?;
        assert!(!live.close_input(&second_call));
        let permit = rx2.recv()?.context("Missing one-time permit")?;
        assert!(permit.valid(&live, &second_call));
        Ok(())
    }

    #[test]
    fn restart_does_not_leave_unanswerable_pending_history() -> Result<()> {
        let db = Store::memory_store()?;
        db.update(|v| {
            for outcome in ["Pending", "Allowed"] {
                v.catalog.activity.push(Step {
                    outcome: outcome.into(),
                    ..Default::default()
                });
            }
            Ok(())
        })?;
        Settings::start(&db)?;
        let steps = db.snapshot()?.catalog.activity;
        assert_eq!(steps[0].outcome, "Interrupted");
        assert_eq!(steps[1].outcome, "Allowed");
        Ok(())
    }
}
