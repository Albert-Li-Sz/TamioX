//! The desktop is the only authority for MCP permissions and activity.
//! Never trust a client-supplied name to identify an approved application.
#[path = "agent_activity.rs"]
mod activity;
#[path = "agent_protocol.rs"]
mod protocol;
#[path = "agent_audit.rs"]
mod trace;
#[path = "agent_transport.rs"]
mod transport;

pub use activity::Step;
pub(crate) use activity::{retain_recent, scrub_activity};
pub(crate) use trace::scrub_audit;
#[cfg(windows)]
pub(crate) use transport::verified_parent;
pub use transport::{setup, stdio};

use crate::{
    agent_tools, audit,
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
        mpsc, Arc, Mutex, MutexGuard, OnceLock,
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

#[derive(Clone, Default, Serialize)]
pub(crate) struct Conversation {
    pub(crate) id: String,
    pub(crate) title: String,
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
    #[serde(rename = "conversationId", skip_serializing_if = "String::is_empty")]
    conversation_id: String,
    #[serde(rename = "conversationTitle", skip_serializing_if = "String::is_empty")]
    conversation_title: String,
}

#[derive(Clone, Deserialize, Serialize)]
struct Grant {
    id: String,
    client: String,
    source: String,
    fingerprint: String,
    #[serde(default)]
    issued_at: u64,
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
        audit::interrupt(db)?;
        audit::maintain(db)?;
        let vault = db.snapshot()?;
        let settings = Self::read(&vault)?;
        trace::end_previous_session(db, &vault)?;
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
    fn save(&self, db: &Store, previous: Option<&Settings>, reason: trace::End) -> Result<()> {
        let mut persisted = self.clone();
        // Session grants must not turn into permanent grants on restart.
        persisted.grants.retain(|grant| grant.expires.is_none());
        let (events, session) = trace::grant_changes(db, previous, self, reason)?;
        db.update_with_audit(&events, |vault| {
            trace::remember_session(vault, &session)?;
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
            Decision::Timed(duration_ms) => {
                let duration_ms = duration_ms.clamp(60_000, 30 * 24 * 3_600_000);
                Some((
                    Instant::now() + Duration::from_millis(duration_ms),
                    millis() + duration_ms,
                ))
            }
            Decision::Always => None,
            _ => anyhow::bail!("Invalid decision"),
        };
        // Reapproving an updated client replaces its old binary's grant.
        self.grants.retain(|g| {
            g.active() && (g.client != request.client || g.source != pending.origin.source)
        });
        let grant = Grant {
            id: Uuid::new_v4().to_string(),
            issued_at: millis(),
            client: request.client.clone(),
            source: pending.origin.source.clone(),
            fingerprint,
            superseded: false,
            expires,
        };
        let permit = Permit::Grant(trace::GrantUse::new(&grant, true));
        self.grants.push(grant);
        Ok(permit)
    }
}

#[derive(Clone, Copy)]
pub enum Decision {
    Deny,
    Once,
    Hour,
    Timed(u64),
    Always,
}

struct Call {
    id: String,
    update_label: OnceLock<String>,
    generation: u64,
    input_closed: AtomicBool,
    cancelled: AtomicBool,
}
impl Call {
    fn new(generation: u64) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            update_label: OnceLock::new(),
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
    calls: Vec<Arc<Call>>,
    updating: bool,
}
impl Live {
    fn hold_for_update(&mut self, approved: Option<&[String]>) -> bool {
        // A replacement request can keep the count unchanged while the
        // user is confirming. Never cancel an unreviewed request.
        if self
            .calls
            .iter()
            .any(|call| !approved.is_some_and(|ids| ids.contains(&call.id)))
        {
            return false;
        }
        // The same lock admits requests and starts the update. A new call
        // cannot slip in between the idle check and the install hand-off.
        self.updating = true;
        if approved.is_some() {
            for call in &self.calls {
                call.cancelled.store(true, Ordering::Release);
            }
            self.pending.clear();
        }
        true
    }

    fn expire(&mut self, db: &Store) -> Result<bool> {
        let Some(current) = &self.settings else {
            return Ok(false);
        };
        if !current.grants.iter().any(|g| !g.active()) {
            return Ok(false);
        }
        let mut next = current.clone();
        next.grants.retain(Grant::active);
        next.save(db, Some(current), trace::End::Expired)?;
        self.settings = Some(next);
        Ok(true)
    }

    fn enabled(&self) -> bool {
        !self.terminating && self.settings.as_ref().is_some_and(|s| s.enabled)
    }
    fn accepts(&self, call: &Call) -> bool {
        self.serving(call.generation) && !call.cancelled()
    }
    fn serving(&self, generation: u64) -> bool {
        !self.updating && self.enabled() && self.running && self.generation == generation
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
        let previous = settings.clone();
        let mut updated = false;
        for grant in &mut settings.grants {
            if !grant.superseded && grant.source == origin.source && grant.fingerprint != *image {
                grant.superseded = true;
                updated = true;
            }
        }
        if updated {
            settings.save(db, Some(&previous), trace::End::Superseded)?;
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
            Decision::Hour | Decision::Timed(_) | Decision::Always => {
                let mut settings = self.settings.clone().context("MCP disabled")?;
                let permit = settings.remember(pending, decision)?;
                settings.save(db, self.settings.as_ref(), trace::End::Superseded)?;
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
            None => Settings::start(db)?,
        };
        settings.enabled = enabled;
        if !enabled {
            settings.grants.retain(|g| g.expires.is_none());
        }
        settings.save(db, self.settings.as_ref(), trace::End::Disabled)?;
        self.settings = Some(settings);
        self.error = None;
        self.generation = self.generation.wrapping_add(1);
        self.stop();
        Ok(())
    }
    fn extend(&mut self, db: &Store, id: &str, previous: u64, hours: u32) -> Result<()> {
        let mut settings = self.settings.clone().context("MCP unavailable")?;
        let grant = settings
            .grants
            .iter_mut()
            .find(|g| g.id == id && !g.superseded && g.active())
            .context("Authorization has changed or expired.")?;
        let (deadline, epoch) = grant
            .expires
            .context("Authorization has changed or expired.")?;
        ensure!(epoch == previous, "Authorization has changed or expired.");
        let added = u64::from(hours) * 3_600_000;
        let maximum = 720 * 3_600_000_u64;
        ensure!(
            hours > 0
                && added + epoch.saturating_sub(millis()) <= maximum
                && deadline.saturating_duration_since(Instant::now())
                    + Duration::from_millis(added)
                    <= Duration::from_millis(maximum),
            "The remaining authorization cannot exceed 30 days."
        );
        grant.expires = Some((deadline + Duration::from_millis(added), epoch + added));
        settings.save(db, self.settings.as_ref(), trace::End::Expired)?;
        self.settings = Some(settings);
        Ok(())
    }
    fn revoke(&mut self, db: &Store, id: &str) -> Result<()> {
        let mut settings = self.settings.clone().context("MCP unavailable")?;
        settings.grants.retain(|g| g.id != id && g.active());
        settings.save(db, self.settings.as_ref(), trace::End::Revoked)?;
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

// Count from request admission through the last audit write, including the
// approval queue and calls still returning from SSH after cancellation.
struct ActiveCall<'a> {
    state: &'a Agent,
    call: &'a Arc<Call>,
}

impl<'a> ActiveCall<'a> {
    fn begin(state: &'a Agent, call: &'a Arc<Call>) -> Result<Self> {
        let mut live = state.lock();
        ensure!(live.serving(call.generation), "MCP unavailable");
        live.calls.push(call.clone());
        Ok(Self { state, call })
    }
}

impl Drop for ActiveCall<'_> {
    fn drop(&mut self) {
        self.state
            .lock()
            .calls
            .retain(|c| !Arc::ptr_eq(c, self.call));
    }
}

pub(crate) fn running_calls(app: &AppHandle) -> (Vec<String>, Vec<String>) {
    app.state::<Agent>()
        .lock()
        .calls
        .iter()
        .map(|call| {
            let label = call.update_label.get().cloned().unwrap_or_default();
            (call.id.clone(), label)
        })
        .unzip()
}

pub(crate) fn hold_for_update(app: &AppHandle, approved: Option<&[String]>) -> bool {
    let held = app.state::<Agent>().lock().hold_for_update(approved);
    if held {
        changed(app);
    }
    held
}

pub(crate) fn release_update(app: &AppHandle) {
    app.state::<Agent>().lock().updating = false;
    changed(app);
}

fn changed(app: &AppHandle) {
    let _ = app.emit("agent-changed", ());
    trace::changed(app);
}
fn catalog_changed(app: &AppHandle) {
    let _ = app.emit("catalog-changed", ());
}

pub fn shutdown(app: &AppHandle) {
    let state = app.state::<Agent>();
    let mut live = state.lock();
    live.terminating = true;
    live.stop();
    if let Some(settings) = &live.settings {
        if settings.grants.iter().any(|grant| grant.expires.is_some()) {
            if let Ok(db) = crate::store(app) {
                let mut remaining = settings.clone();
                remaining.grants.retain(|grant| grant.expires.is_none());
                // If shutdown cannot flush, startup recovers the session marker.
                let _ = remaining.save(db, Some(settings), trace::End::Interrupted);
            }
        }
    }
    live.generation = live.generation.wrapping_add(1);
    state.changed.send_replace(live.generation);
}

#[tauri::command]
pub fn agent_status(app: AppHandle) -> Value {
    app.state::<Agent>().lock().status()
}

#[tauri::command]
pub async fn decide(
    app: AppHandle,
    id: String,
    decision: String,
    duration_ms: Option<u64>,
) -> Reply<()> {
    crate::blocking(move || {
        let decision = match decision.trim().to_ascii_lowercase().as_str() {
            "deny" => Decision::Deny,
            "once" => Decision::Once,
            "always" => Decision::Always,
            "hour" => Decision::Hour,
            "timed" => Decision::Timed(duration_ms.unwrap_or(3_600_000)),
            _ => anyhow::bail!("Unknown authorization duration"),
        };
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
pub async fn agent_extend(app: AppHandle, id: String, previous: u64, hours: u32) -> Reply<()> {
    crate::blocking(move || {
        app.state::<Agent>()
            .lock()
            .extend(crate::store(&app)?, &id, previous, hours)?;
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
    Grant(trace::GrantUse),
}
impl Permit {
    fn valid(&self, live: &Live, call: &Call) -> bool {
        live.accepts(call)
            && match self {
                Self::Once => true,
                Self::Grant(grant) => live
                    .settings
                    .iter()
                    .flat_map(|s| &s.grants)
                    .any(|g| g.id == grant.id && !g.superseded && g.active()),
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
            return Ok(Permit::Grant(trace::GrantUse::new(grant, false)));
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

#[allow(dead_code)]
fn prepare(
    call: &Call,
    client: &str,
    origin: &Origin,
    tool: &str,
    args: &Value,
    vault: &Vault,
    secrets: &Secrets<'_>,
) -> Result<(Request, agent_tools::Plan)> {
    prepare_with_conversation(
        call,
        client,
        origin,
        &Conversation::default(),
        tool,
        args,
        vault,
        secrets,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_with_conversation(
    call: &Call,
    client: &str,
    origin: &Origin,
    conversation: &Conversation,
    tool: &str,
    args: &Value,
    vault: &Vault,
    secrets: &Secrets<'_>,
) -> Result<(Request, agent_tools::Plan)> {
    let task = match args.get("task") {
        Some(task) => task.as_str().context("Invalid task")?.trim(),
        None => "",
    };
    ensure!(task.chars().count() <= 256 && label(task), "Invalid task");
    let plan = agent_tools::prepare(vault, tool, args).map_err(|e| secrets.error(e))?;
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
        conversation_id: secrets.log(&conversation.id),
        conversation_title: secrets.log(&conversation.title),
    };
    // An action with obscured text cannot be reviewed reliably.
    ensure!(
        request.detail == plan.detail
            && request.summary == plan.summary
            && request.targets == plan.targets,
        "Cannot display this request safely"
    );
    Ok((request, plan))
}

#[allow(clippy::too_many_arguments)]
fn execute(
    app: &AppHandle,
    call: Arc<Call>,
    client: &str,
    origin: &Origin,
    conversation: &Conversation,
    tool: &str,
    args: &Value,
    resource: bool,
) -> Result<Value> {
    let state = app.state::<Agent>();
    let _running = ActiveCall::begin(&state, &call)?;
    let db = crate::store(app).map_err(|_| anyhow::anyhow!("Vault unavailable"))?;
    let vault = db
        .snapshot()
        .map_err(|_| anyhow::anyhow!("Vault unavailable"))?;
    let secrets = Secrets::new(&vault, args);
    let (mut request, plan) = match prepare_with_conversation(
        &call,
        client,
        origin,
        conversation,
        tool,
        args,
        &vault,
        &secrets,
    ) {
        Ok(prepared) => prepared,
        Err(err) => {
            trace::reject(db, client, origin, tool, &err.to_string(), &secrets)
                .context("Could not record activity")?;
            trace::changed(app);
            return Err(err);
        }
    };
    // Resource reads share the list_hosts permission check but have a
    // different wire operation. Show the actual operation in the audit.
    if resource {
        request.tool = "resources/read".into();
    }
    // Only use the redacted approval labels. Never put command arguments
    // or output into the restart confirmation.
    let _ = call.update_label.set(
        [request.client.as_str(), &request.task, &request.tool]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · "),
    );
    let mut log = Log::start(db, &request, &plan, &secrets)
        .map_err(|_| trace::write_error(app, db, &call.id, false))?;
    catalog_changed(app);
    trace::changed(app);
    let permit = approve(app, &call, origin, request);
    let active = || permit.as_ref().is_ok_and(|p| p.valid(&state.lock(), &call));
    let refusal = || match &permit {
        Err(reason) => Some(*reason),
        Ok(_) if call.cancelled() => Some(Refusal::Cancelled),
        Ok(_) if !active() => Some(Refusal::Revoked),
        _ => None,
    };
    let started = Instant::now();
    let mut executed = false;
    let mut authorization_failed = false;
    let result = match &permit {
        Err(reason) => Err(anyhow::anyhow!(reason.message())),
        Ok(approved) => {
            // Persist the basis of this specific call before any side effect.
            // Recheck after the write: the user may have revoked it while waiting.
            if trace::authorize(db, &mut log.0, approved).is_err() {
                authorization_failed = true;
                Err(anyhow::anyhow!(trace::NOT_RUN))
            } else if let Some(reason) = refusal() {
                Err(anyhow::anyhow!(reason.message()))
            } else {
                trace::changed(app);
                executed = true;
                plan.execute(app, &vault, &call.id, args, &active)
            }
        }
    };
    let elapsed = started.elapsed();
    let reason = refusal();
    let latest = db
        .snapshot()
        .map_err(|_| trace::write_error(app, db, &call.id, executed))?;
    // Mask both credentials present at approval and credentials saved while
    // the tool was running. Never pass a raw result to history or the caller.
    let current = Secrets::new(&latest, args);
    let result = result
        .map(|mut value| {
            secrets.filter(&mut value);
            current.filter(&mut value);
            value
        })
        .map_err(|e| current.error(secrets.error(e)));
    trace::complete(&mut log.0, &result, reason, elapsed, args, &secrets);
    trace::scrub_audit(&latest, &mut log.0);
    let saved = log.finish(
        db,
        &result,
        matches!(permit, Err(Refusal::Declined)),
        &secrets,
        args,
    );
    catalog_changed(app);
    trace::changed(app);
    if saved.is_err() || authorization_failed {
        return Err(trace::write_error(app, db, &call.id, executed));
    }
    result
}

#[cfg(test)]
#[path = "agent_audit_ssh_test.rs"]
mod audit_ssh_test;
#[cfg(test)]
pub(crate) use audit_ssh_test::check_ssh_audit;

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
            conversation_id: String::new(),
            conversation_title: String::new(),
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
        let restored = Settings::read(db.snapshot()?.as_ref())?;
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
        assert!(Settings::read(db.snapshot()?.as_ref())?.grants.is_empty());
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
        assert!(Settings::read(db.snapshot()?.as_ref())?.grants[0].superseded);
        let (mut next, next_rx) = pending("v2");
        next.origin = origin;
        live.pending.push_back(next);
        live.decide(&db, "v2", Decision::Always)?;
        assert!(matches!(next_rx.recv()?, Some(Permit::Grant(_))));
        assert_eq!(live.status()["grants"][0]["superseded"], false);
        assert_eq!(Settings::read(db.snapshot()?.as_ref())?.grants.len(), 1);
        let events = audit::scan(&db, 0, 10)?;
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].1.status, "granted");
        assert_eq!(events[1].1.status, "superseded");
        assert_eq!(events[2].1.status, "granted");
        assert_eq!(events[1].1.grant_id, events[2].1.grant_id);
        assert_ne!(events[0].1.grant_id, events[2].1.grant_id);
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
            let mut log = Log::start(&db, &entry.request, &plan, &secrets)?;
            let result = Err(anyhow::anyhow!(reason.message()));
            trace::complete(
                &mut log.0,
                &result,
                Some(reason),
                Duration::ZERO,
                &args,
                &secrets,
            );
            log.finish(&db, &result, reason == Refusal::Declined, &secrets, &args)?;
            let saved = db.snapshot()?;
            let step = saved
                .catalog
                .activity
                .iter()
                .find(|s| s.id == entry.request.id)
                .unwrap();
            assert_eq!(step.outcome, reason.message());
            let audit = audit::get(&db, &entry.request.id)?.unwrap().record;
            let expected = match reason {
                Refusal::Declined => "denied",
                Refusal::TimedOut => "timeout",
                Refusal::Cancelled => "cancelled",
                Refusal::Revoked => "revoked",
            };
            assert_eq!(audit.status, expected);
            assert_eq!(audit.decision == "denied", reason == Refusal::Declined);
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
    fn extend_only_live_timed_access_and_audit_it() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let (entry, _rx) = pending("duration");
        live.pending.push_back(entry);
        live.decide(&db, "duration", Decision::Hour)?;
        let grant = live.settings.as_ref().unwrap().grants[0].clone();
        let old = grant.expires.unwrap().1;
        assert!(live.extend(&db, &grant.id, old, 720).is_err());
        live.extend(&db, &grant.id, old, 4)?;
        assert!(live.extend(&db, &grant.id, old, 1).is_err());
        let expires = old + 4 * 3_600_000;
        assert_eq!(live.status()["grants"][0]["expiresAt"], expires);
        let records = audit::scan(&db, 0, 10)?;
        assert_eq!(records[0].1.status, "extended");
        assert_eq!(records[0].1.grant_id, records[1].1.grant_id);
        assert!(Settings::read(db.snapshot()?.as_ref())?.grants.is_empty());
        live.revoke(&db, &grant.id)?;
        assert!(live.extend(&db, &grant.id, expires, 1).is_err());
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
        assert!(Settings::read(db.snapshot()?.as_ref())?.grants.is_empty());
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
        assert!(!Settings::read(db.snapshot()?.as_ref())?.enabled);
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
        let grants = Settings::read(db.snapshot()?.as_ref())?.grants;
        let first = &permits[0];
        let second = &permits[1];
        assert!(first.valid(&live, &call) && second.valid(&live, &call));
        live.revoke(&db, &grants[0].id)?;
        assert!(!first.valid(&live, &call) && second.valid(&live, &call));
        assert_eq!(Settings::read(db.snapshot()?.as_ref())?.grants.len(), 1);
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
        let steps = db.snapshot()?.catalog.activity.clone();
        assert_eq!(steps[0].outcome, "Interrupted");
        assert_eq!(steps[1].outcome, "Allowed");
        Ok(())
    }

    #[test]
    fn forced_update_blocks_new_work_and_drains_existing_approvals() -> Result<()> {
        let state = Agent::default();
        *state.lock() = running();
        let (entry, rx) = pending("upload");
        let call = entry.call.clone();
        let queued = ActiveCall::begin(&state, &call)?;
        state.lock().pending.push_back(entry);
        let other = Arc::new(Call::new(0));
        let executing = ActiveCall::begin(&state, &other)?;
        assert!(!state.lock().hold_for_update(None));
        assert!(state.lock().accepts(&call));
        assert!(!other.cancelled());
        assert!(!state
            .lock()
            .hold_for_update(Some(std::slice::from_ref(&call.id))));
        assert!(!other.cancelled() && !call.cancelled());
        assert!(state
            .lock()
            .hold_for_update(Some(&[call.id.clone(), other.id.clone()])));
        assert!(rx.recv().is_err());
        assert!(other.cancelled() && call.cancelled());
        assert_eq!(state.lock().calls.len(), 2);
        drop(queued);
        drop(executing);
        assert!(state.lock().calls.is_empty());
        let next = Arc::new(Call::new(0));
        assert!(ActiveCall::begin(&state, &next).is_err());
        state.lock().updating = false;
        assert!(ActiveCall::begin(&state, &next).is_ok());
        assert!(state.lock().hold_for_update(None));
        assert!(ActiveCall::begin(&state, &next).is_err());
        Ok(())
    }

    #[test]
    fn a_failed_audit_write_cannot_leave_a_new_grant_active() -> Result<()> {
        let db = Store::memory_store()?;
        audit::maintain(&db)?;
        db.audit_transaction(rusqlite::TransactionBehavior::Immediate, |sql, _| {
            sql.execute_batch(
                "CREATE TRIGGER fail_audit BEFORE INSERT ON audit_records
                BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;",
            )?;
            Ok(())
        })?;
        let mut live = running();
        let (proposed, rx) = pending("new");
        live.pending.push_back(proposed);
        assert!(live.decide(&db, "new", Decision::Always).is_err());
        assert!(rx.try_recv().is_err());
        assert!(live.settings.as_ref().unwrap().grants.is_empty());
        assert!(Settings::read(db.snapshot()?.as_ref())?.grants.is_empty());
        assert!(audit::scan(&db, 0, 1)?.is_empty());
        Ok(())
    }

    #[test]
    fn expiry_restart_and_disable_end_session_grants_only_once() -> Result<()> {
        for reason in ["expired", "disabled", "interrupted"] {
            let db = Store::memory_store()?;
            let mut live = running();
            let (entry, rx) = pending("grant");
            live.pending.push_back(entry);
            live.decide(&db, "grant", Decision::Hour)?;
            let _permit = rx.recv()?.unwrap();
            let grant = live.settings.as_ref().unwrap().grants[0].clone();
            let saved = serde_json::to_string(&db.snapshot()?.local)?;
            assert!(!saved.contains(&grant.id) && !saved.contains(&grant.fingerprint));
            match reason {
                "expired" => {
                    live.settings.as_mut().unwrap().grants[0].expires =
                        Some((Instant::now(), millis()));
                    assert!(live.expire(&db)?);
                    assert!(!live.expire(&db)?);
                }
                "disabled" => live.set_enabled(&db, false)?,
                _ => {}
            }
            assert!(Settings::start(&db)?.grants.is_empty());
            assert!(Settings::start(&db)?.grants.is_empty());
            let events = audit::scan(&db, 0, 10)?;
            assert_eq!(events.len(), 2);
            let (end, start) = (&events[0].1, &events[1].1);
            assert_eq!(start.status, "granted");
            assert_eq!(start.scope, "hour");
            assert_eq!(end.status, reason);
            assert_eq!(start.grant_id, end.grant_id);
            assert_ne!(start.grant_id, grant.id);
            assert!(start.expires_at > start.decided_at);
        }
        Ok(())
    }

    #[test]
    fn issued_and_reused_calls_link_to_the_original_grant_after_revocation() -> Result<()> {
        let db = Store::memory_store()?;
        let mut live = running();
        let args = json!({"task":"Check access"});
        for (id, decision) in [("first", "issued"), ("again", "reused")] {
            let vault = db.snapshot()?;
            let secrets = Secrets::new(&vault, &args);
            let (mut waiting, rx) = pending(id);
            waiting.request.task = "Check access".into();
            let plan = agent_tools::prepare(&vault, "list_hosts", &args)?;
            let mut log = Log::start(&db, &waiting.request, &plan, &secrets)?;
            let permit = if decision == "issued" {
                live.pending.push_back(waiting);
                live.decide(&db, id, Decision::Always)?;
                rx.recv()?.unwrap()
            } else {
                let restored = Settings::read(&vault)?;
                let grant = &restored.grants[0];
                assert!(grant.matches(&waiting.request, &waiting.origin));
                Permit::Grant(trace::GrantUse::new(grant, false))
            };
            trace::authorize(&db, &mut log.0, &permit)?;
            let result = Ok(json!([]));
            trace::complete(&mut log.0, &result, None, Duration::ZERO, &args, &secrets);
            log.finish(&db, &result, false, &secrets, &args)?;
            assert_eq!(log.0.record.decision, decision);
        }
        let id = live.settings.as_ref().unwrap().grants[0].id.clone();
        live.revoke(&db, &id)?;
        let first = audit::get(&db, "first")?.unwrap().record;
        let again = audit::get(&db, "again")?.unwrap().record;
        assert_eq!(first.task_id, again.task_id);
        assert!(!first.grant_id.is_empty());
        assert_eq!(first.grant_id, again.grant_id);
        assert_eq!(first.scope, "always");
        assert_eq!(first.decided_at, again.decided_at);
        assert_eq!(first.expires_at, 0);
        let entries = audit::scan(&db, 0, 10)?;
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].1.status, "revoked");
        for (_, event) in entries {
            assert_eq!(event.grant_id, first.grant_id);
            assert!(!serde_json::to_string(&event)?.contains(&id));
        }
        assert!(!serde_json::to_string(&db.catalog()?)?.contains(&first.grant_id));
        Ok(())
    }
}
