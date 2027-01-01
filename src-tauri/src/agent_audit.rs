//! Capture only the reviewed action and the redacted result. No raw tool
//! arguments, credential material or reusable approval handles enter the audit.
use super::{
    activity::Secrets, millis, transport, Grant, Origin, Permit, Refusal, Request, Settings, Step,
};
use crate::{
    audit::{self, Entry, Host, Record},
    store::{Store, Vault},
};
use anyhow::Result;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

pub(super) const INCOMPLETE: &str =
    "Operation may have taken effect. The audit is incomplete. Do not retry automatically.";
pub(super) const NOT_RUN: &str =
    "The MCP audit could not be saved. The operation was not executed.";

pub(super) fn changed(app: &AppHandle) {
    let _ = app.emit("audit-changed", ());
}

// A failed result transaction might be caused by the size of the output.
// Try to close the existing row with a small warning. Never re-run the action.
fn mark_incomplete(db: &Store, id: &str, executed: bool) -> Result<()> {
    if let Some(mut entry) = audit::get(db, id)? {
        if matches!(entry.record.status.as_str(), "pending" | "running") {
            entry.record.status = if executed { "interrupted" } else { "failed" }.into();
            entry.record.error = if executed { INCOMPLETE } else { NOT_RUN }.into();
            for host in &mut entry.record.hosts {
                host.status.clone_from(&entry.record.status);
            }
            audit::put(db, &entry)?;
        }
    }
    Ok(())
}

pub(super) fn write_error(app: &AppHandle, db: &Store, id: &str, executed: bool) -> anyhow::Error {
    let message = if executed { INCOMPLETE } else { NOT_RUN };
    let _ = mark_incomplete(db, id, executed);
    let _ = app.emit("audit-error", message);
    changed(app);
    anyhow::anyhow!(message)
}

fn sanitize(entry: &mut Entry, secrets: &Secrets) {
    let record = &mut entry.record;
    for text in [
        &mut record.device,
        &mut record.source,
        &mut record.conversation_id,
        &mut record.conversation_title,
        &mut record.client,
        &mut record.task,
        &mut record.summary,
        &mut record.detail,
        &mut record.error,
        &mut record.tool,
    ] {
        *text = secrets.log(text);
    }
    for host in &mut record.hosts {
        host.name = secrets.log(&host.name);
        host.id = secrets.log(&host.id);
        host.error = secrets.log(&host.error);
    }
    for (host, output) in record.hosts.iter_mut().zip(&mut entry.outputs) {
        *output = secrets.log(output);
        if !host.cleared {
            host.output_bytes = output.len() as u64;
        }
    }
}

pub(crate) fn scrub_audit(vault: &Vault, entry: &mut Entry) {
    sanitize(entry, &Secrets::new(vault, &Value::Null));
}

// A stable, non-authoritative reference also works with existing grants, which
// predate authorization history. Never use it to approve or revoke anything.
pub(super) struct GrantUse {
    pub(super) id: String,
    issued_at: u64,
    expires_at: u64,
    fresh: bool,
}

impl GrantUse {
    pub(super) fn new(grant: &Grant, fresh: bool) -> Self {
        Self {
            id: grant.id.clone(),
            issued_at: grant.issued_at,
            expires_at: grant.expires.map_or(0, |(_, when)| when),
            fresh,
        }
    }

    fn describe(&self, record: &mut Record) {
        let mut hash = Sha256::new();
        hash.update(b"TamioX/audit/grant/v1\0");
        hash.update(self.id.as_bytes());
        record.grant_id = URL_SAFE_NO_PAD.encode(hash.finalize());
        record.scope = if self.expires_at == 0 {
            "always"
        } else if self
            .expires_at
            .saturating_sub(self.issued_at)
            .abs_diff(3_600_000)
            < 1000
        {
            "hour"
        } else {
            "timed"
        }
        .into();
        record.decided_at = self.issued_at;
        record.expires_at = self.expires_at;
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum End {
    Superseded,
    Disabled,
    Revoked,
    Expired,
    Interrupted,
}

fn grant_event(grant: &Grant, end: Option<End>, vault: &Vault) -> Entry {
    let (status, summary) = match end {
        None => ("granted", "Client access granted"),
        Some(End::Superseded) => ("superseded", "Client access superseded"),
        Some(End::Disabled) => ("disabled", "MCP disabled"),
        Some(End::Revoked) => ("revoked", "Client access revoked"),
        Some(End::Expired) => ("expired", "Temporary access expired"),
        Some(End::Interrupted) => ("interrupted", "Session ended"),
    };
    let mut entry = Entry {
        record: Record {
            id: Uuid::new_v4().to_string(),
            time: millis(),
            device: transport::device(),
            source: grant.source.clone(),
            client: grant.client.clone(),
            tool: "authorization".into(),
            status: status.into(),
            summary: summary.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    GrantUse::new(grant, end.is_none()).describe(&mut entry.record);
    if end.is_none() {
        entry.record.decision = "issued".into();
        entry.record.time = grant.issued_at;
    }
    scrub_audit(vault, &mut entry);
    entry
}

// Session grants cannot survive a restart. Store only their redacted audit
// markers, with no permission IDs or executable fingerprints. If the app
// crashes, recovery can report an interruption without inventing an expiry.
const SESSION: &str = "mcpSessionAudit";

pub(super) fn remember_session(vault: &mut Vault, session: &[Entry]) -> Result<()> {
    if session.is_empty() {
        vault.local.remove(SESSION);
    } else {
        vault
            .local
            .insert(SESSION.into(), serde_json::to_value(session)?);
    }
    Ok(())
}

pub(super) fn end_previous_session(db: &Store, vault: &Vault) -> Result<()> {
    if let Some(value) = vault.local.get(SESSION) {
        let mut events: Vec<Entry> = serde_json::from_value(value.clone())?;
        for entry in &mut events {
            entry.record.time = millis();
            scrub_audit(vault, entry);
        }
        db.update_with_audit(&events, |v| remember_session(v, &[]))?;
    }
    Ok(())
}

pub(super) fn grant_changes(
    db: &Store,
    previous: Option<&Settings>,
    current: &Settings,
    reason: End,
) -> Result<(Vec<Entry>, Vec<Entry>)> {
    let vault = db.snapshot()?;
    let mut events = Vec::new();
    let mut session = Vec::new();
    if let Some(previous) = previous {
        for old in &previous.grants {
            let replacement = current.grants.iter().find(|g| g.id == old.id);
            let end = match replacement {
                None if !old.active() => End::Expired,
                None if old.superseded && reason == End::Superseded => continue,
                None => reason,
                Some(g) if !old.superseded && g.superseded => End::Superseded,
                Some(g) if old.expires != g.expires => {
                    let mut event = grant_event(g, None, &vault);
                    event.record.time = millis();
                    event.record.status = "extended".into();
                    event.record.summary = "Authorization extended".into();
                    event.record.decision.clear();
                    events.push(event);
                    continue;
                }
                _ => continue,
            };
            events.push(grant_event(old, Some(end), &vault));
        }
        for grant in &current.grants {
            if !previous.grants.iter().any(|g| g.id == grant.id) {
                events.push(grant_event(grant, None, &vault));
            }
        }
    }
    for grant in &current.grants {
        if grant.expires.is_some() && !grant.superseded {
            session.push(grant_event(grant, Some(End::Interrupted), &vault));
        }
    }
    Ok((events, session))
}

pub(super) fn pending(step: &Step, request: &Request, secrets: &Secrets<'_>) -> Entry {
    let mut entry = Entry {
        record: Record {
            id: step.id.clone(),
            time: step.time,
            task_id: step.id.clone(),
            device: step.device.clone(),
            client: step.client.clone(),
            source: request.source.clone(),
            conversation_id: request.conversation_id.clone(),
            conversation_title: request.conversation_title.clone(),
            task: step.task.clone(),
            tool: request.tool.clone(),
            summary: step.summary.clone(),
            detail: step.detail.clone(),
            status: "pending".into(),
            hosts: step
                .hosts
                .iter()
                .enumerate()
                .map(|(i, id)| Host {
                    id: id.clone(),
                    name: step.host_names.get(i).cloned().unwrap_or_default(),
                    // MCP command and metric tools currently execute through
                    // the SSH transport. Keep the protocol in every new audit
                    // host so later non-SSH tools can extend this field.
                    protocol: "ssh".into(),
                    status: "pending".into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
        outputs: vec![String::new(); step.hosts.len()],
    };
    sanitize(&mut entry, secrets);
    entry
}

// Validation failures can include invalid commands or unreadable fields.
// Keep only a known tool name, the client and the reason for rejecting it.
pub(super) fn reject(
    db: &Store,
    client: &str,
    origin: &Origin,
    tool: &str,
    reason: &str,
    secrets: &Secrets<'_>,
) -> Result<()> {
    let known = crate::agent_tools::tools()["tools"]
        .as_array()
        .is_some_and(|tools| tools.iter().any(|def| def["name"] == tool));
    let mut entry = Entry {
        record: Record {
            id: Uuid::new_v4().to_string(),
            time: millis(),
            device: transport::device(),
            client: client.to_string(),
            source: origin.source.clone(),
            tool: if known || tool == "resources/read" {
                tool
            } else {
                "tools/call"
            }
            .into(),
            summary: "Invalid MCP request".into(),
            status: "invalid".into(),
            error: reason.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    sanitize(&mut entry, secrets);
    audit::put(db, &entry)
}

pub(super) fn authorize(db: &Store, entry: &mut Entry, permit: &Permit) -> Result<()> {
    let record = &mut entry.record;
    match permit {
        Permit::Once => {
            record.decision = "once".into();
            record.scope = "once".into();
            record.decided_at = millis();
        }
        Permit::Grant(grant) => {
            grant.describe(record);
            record.decision = if grant.fresh { "issued" } else { "reused" }.into();
        }
    }
    record.status = "running".into();
    for host in &mut record.hosts {
        host.status = "running".into();
    }
    audit::put(db, entry)
}

fn failure(error: &str, refusal: Option<Refusal>) -> &'static str {
    match refusal {
        Some(Refusal::Declined) => "denied",
        Some(Refusal::TimedOut) => "timeout",
        Some(Refusal::Cancelled) => "cancelled",
        Some(Refusal::Revoked) => "revoked",
        None if error == "Cancelled" => "cancelled",
        None if error.starts_with("Timed out") => "timeout",
        None if error.starts_with("Removal saved.") => "partial",
        None => "failed",
    }
}

fn aggregate(hosts: &[Host]) -> &'static str {
    let Some(first) = hosts.first() else {
        return "success";
    };
    if hosts.iter().all(|h| h.status == first.status) {
        return match first.status.as_str() {
            "success" => "success",
            "timeout" => "timeout",
            "revoked" => "revoked",
            "cancelled" => "cancelled",
            _ => "failed",
        };
    }
    if hosts.iter().any(|h| h.status == "success") {
        "partial"
    } else {
        "failed"
    }
}

fn command_results(entry: &mut Entry, results: &[Value], refusal: Option<Refusal>) {
    // The runner maintains the approved host order even when jobs complete
    // out of order. An error can arrive after output has already been read.
    for (i, host) in entry.record.hosts.iter_mut().enumerate() {
        let Some(result) = results.get(i) else {
            host.status = "failed".into();
            host.error = "Result unavailable".into();
            continue;
        };
        host.exit_code = result["exitCode"]
            .as_i64()
            .and_then(|code| code.try_into().ok());
        host.error = result["error"].as_str().unwrap_or_default().into();
        host.elapsed_ms = (result["seconds"].as_f64().unwrap_or_default() * 1000.).round() as u64;
        host.truncated = result["truncated"].as_bool().unwrap_or(false);
        host.status = match host.exit_code {
            Some(0) => "success",
            Some(_) => "failed",
            None => failure(&host.error, refusal.filter(|_| host.error == "Cancelled")),
        }
        .into();
        entry.outputs[i] = result["output"].as_str().unwrap_or_default().into();
    }
    entry.record.status = aggregate(&entry.record.hosts).into();
}

fn metric_results(hosts: &mut [Host], samples: &Value) {
    let mut names = std::collections::HashSet::new();
    let ids: std::collections::HashSet<_> = hosts.iter().map(|h| h.id.clone()).collect();
    for host in hosts {
        // Match the duplicate-name handling in agent_tools/metrics.rs.
        let sample = if ids.contains(&host.name) || !names.insert(host.name.clone()) {
            &samples[&host.id]
        } else {
            samples.get(&host.name).unwrap_or(&samples[&host.id])
        };
        if sample.is_null() || sample.get("status").is_some_and(Value::is_null) {
            host.status = "failed".into();
            host.error = sample["statusHint"]
                .as_str()
                .unwrap_or("No server reading")
                .into();
        }
    }
}

pub(super) fn complete(
    entry: &mut Entry,
    result: &Result<Value>,
    refusal: Option<Refusal>,
    elapsed: Duration,
    args: &Value,
    secrets: &Secrets<'_>,
) {
    let record = &mut entry.record;
    record.elapsed_ms = elapsed.as_millis() as u64;
    record.status = match result {
        Err(e) => {
            record.error = e.to_string();
            if refusal == Some(Refusal::Declined) {
                record.decision = "denied".into();
                record.decided_at = millis();
            }
            failure(&record.error, refusal)
        }
        Ok(value) if value["saved"] == true && value["state"] == "failed" => {
            record.error = value["error"].as_str().unwrap_or("Failed").into();
            "partial"
        }
        Ok(_) => "success",
    }
    .into();
    for host in &mut record.hosts {
        host.status.clone_from(&record.status);
        host.elapsed_ms = record.elapsed_ms;
    }
    if let Ok(value) = result {
        match record.tool.as_str() {
            "run_command" | "run_snippet" => {
                command_results(entry, value.as_array().map_or(&[], Vec::as_slice), refusal);
            }
            "get_metrics" => {
                metric_results(&mut record.hosts, value);
                record.status = aggregate(&record.hosts).into();
            }
            "log_activity" => {
                if let Some(outcome) = args["outcome"].as_str() {
                    record.detail.push('\n');
                    record.detail.push_str(outcome);
                }
            }
            _ => {}
        }
    }
    sanitize(entry, secrets);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::{activity::Log, Call},
        store::Credential,
    };
    use serde_json::json;

    #[test]
    fn command_audit_keeps_each_host_and_error_when_activity_is_cleared() -> Result<()> {
        let db = Store::memory_store()?;
        db.update(|vault| {
            for name in ["web", "db", "backup"] {
                vault.catalog.hosts.push(crate::store::Host {
                    id: name.into(),
                    name: name.into(),
                    address: format!("{name}.example.invalid"),
                    port: 22,
                    ..Default::default()
                });
            }
            Ok(())
        })?;
        let vault = db.snapshot()?;
        let args = json!({"command":"uptime","targets":{"hosts":["web","db","backup"]},"task":"Check uptime"});
        let secrets = Secrets::new(&vault, &args);
        let (request, plan) = super::super::prepare(
            &Call::new(0),
            "client",
            &Origin::default(),
            "run_command",
            &args,
            &vault,
            &secrets,
        )?;
        let mut log = Log::start(&db, &request, &plan, &secrets)?;
        assert_eq!(
            audit::get(&db, &request.id)?.unwrap().record.status,
            "pending"
        );
        authorize(&db, &mut log.0, &Permit::Once)?;
        assert_eq!(
            audit::get(&db, &request.id)?.unwrap().record.status,
            "running"
        );
        db.update(|vault| {
            vault.catalog.activity.clear();
            Ok(())
        })?;
        let result = Ok(json!([
            {"exitCode":0,"seconds":0.025,"output":"文".repeat(10000)},
            {"error":"Timed out after 1 s.","truncated":true,"seconds":1.2,"output":"partial output"},
            {"exitCode":1,"seconds":0.05,"output":"TOKEN=untrusted"}
        ]));
        complete(
            &mut log.0,
            &result,
            None,
            Duration::from_secs(2),
            &args,
            &secrets,
        );
        log.finish(&db, &result, false, &secrets, &args)?;
        assert!(db.catalog()?.activity.is_empty());
        let stored = audit::get(&db, &request.id)?.unwrap();
        let record = stored.record;
        assert_eq!(record.status, "partial");
        assert_eq!(record.decision, "once");
        assert_eq!(record.scope, "once");
        assert!(record.grant_id.is_empty());
        assert_eq!(record.elapsed_ms, 2000);
        assert_eq!(record.hosts[0].elapsed_ms, 25);
        assert_eq!(record.hosts[0].exit_code, Some(0));
        assert_eq!(stored.outputs[0], "文".repeat(10000));
        assert_eq!(record.hosts[0].output_bytes, 30000);
        assert_eq!(record.hosts[1].status, "timeout");
        assert_eq!(record.hosts[1].error, "Timed out after 1 s.");
        assert!(record.hosts[1].truncated);
        assert_eq!(stored.outputs[1], "partial output");
        assert_eq!(record.hosts[2].exit_code, Some(1));
        assert_eq!(record.hosts[2].status, "failed");
        assert_eq!(stored.outputs[2], "[redacted]");
        Ok(())
    }

    #[test]
    fn invalid_arguments_and_new_credentials_never_appear_in_audit_exports() -> Result<()> {
        let db = Store::memory_store()?;
        let hidden = Uuid::new_v4().to_string();
        let args = json!({"password":hidden});
        let mut vault = Vault::default();
        let secrets = Secrets::new(&vault, &args);
        reject(
            &db,
            &hidden,
            &Origin::default(),
            &hidden,
            "Invalid task",
            &secrets,
        )?;
        let rejected = audit::scan(&db, 0, 1)?.pop().unwrap().1;
        assert_eq!(rejected.status, "invalid");
        assert_eq!(rejected.tool, "tools/call");
        assert_eq!(rejected.client, "[redacted]");
        let mut entry = Entry {
            record: Record {
                detail: hidden.clone(),
                source: hidden.clone(),
                error: hidden.clone(),
                hosts: vec![Host {
                    name: hidden.clone(),
                    error: hidden.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            outputs: vec![hidden.clone()],
        };
        vault.credentials.insert(
            "new".into(),
            Credential {
                value: hidden.clone(),
                passphrase: String::new(),
            },
        );
        scrub_audit(&vault, &mut entry);
        assert!(!serde_json::to_string(&entry)?.contains(&hidden));
        assert_eq!(entry.outputs[0], "[redacted]");
        Ok(())
    }

    #[test]
    fn saved_forward_with_a_failed_start_is_not_marked_successful() {
        let vault = Vault::default();
        let secrets = Secrets::new(&vault, &Value::Null);
        let mut entry = Entry::default();
        entry.record.tool = "add_port_forward".into();
        let result = Ok(json!({"state":"failed","saved":true,"error":"Bind failed"}));
        complete(
            &mut entry,
            &result,
            None,
            Duration::ZERO,
            &Value::Null,
            &secrets,
        );
        assert_eq!(entry.record.status, "partial");
        assert_eq!(entry.record.error, "Bind failed");
    }

    #[test]
    fn incomplete_audit_distinguishes_aborted_requests_from_unknown_outcomes() -> Result<()> {
        let db = Store::memory_store()?;
        for (executed, warning, state) in [
            (false, NOT_RUN, "failed"),
            (true, INCOMPLETE, "interrupted"),
        ] {
            let mut entry = Entry::default();
            entry.record.id = Uuid::new_v4().to_string();
            entry.record.time = millis();
            entry.record.status = "running".into();
            audit::put(&db, &entry)?;
            mark_incomplete(&db, &entry.record.id, executed)?;
            let stored = audit::get(&db, &entry.record.id)?.unwrap().record;
            assert_eq!(stored.status, state);
            assert_eq!(stored.error, warning);
            mark_incomplete(&db, &entry.record.id, !executed)?;
            assert_eq!(audit::get(&db, &entry.record.id)?.unwrap().record, stored);
        }
        Ok(())
    }
}
