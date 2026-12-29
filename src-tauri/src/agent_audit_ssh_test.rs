//! Exercise the full-size audit and ordinary activity summary with the same
//! verified SSH fixtures as the transport tests. Only printf runs remotely.
use super::*;
use crate::{ssh::Login, store::Credential};

fn run_probe(
    db: &Store,
    live: &mut Live,
    origin: &Origin,
    host: &str,
    command: &str,
) -> Result<audit::Entry> {
    let call = Arc::new(Call::new(live.generation));
    let args = json!({"task":"Check audit output","targets":{"hosts":[host]},"command":command,"timeout":20});
    let vault = db.snapshot()?;
    let secrets = Secrets::new(&vault, &args);
    let (request, plan) = prepare(
        &call,
        "Audit fixture",
        origin,
        "run_command",
        &args,
        &vault,
        &secrets,
    )?;
    let mut log = Log::start(db, &request, &plan, &secrets)?;
    let grant = live
        .settings
        .iter()
        .flat_map(|s| &s.grants)
        .find(|grant| grant.matches(&request, origin));
    let permit = if let Some(grant) = grant {
        Permit::Grant(trace::GrantUse::new(grant, false))
    } else {
        let (answer, response) = mpsc::channel();
        live.pending.push_back(Pending {
            request,
            origin: origin.clone(),
            answer,
            deadline: Instant::now() + Duration::from_secs(30),
            call: call.clone(),
        });
        live.decide(db, &call.id, Decision::Hour)?;
        response.try_recv()?.context("Approval not granted")?
    };
    trace::authorize(db, &mut log.0, &permit)?;
    let active = || permit.valid(live, &call);
    let start = Instant::now();
    let mut result = agent_tools::run_audit_probe(db, &vault, &plan, &active);
    let elapsed = start.elapsed();
    let latest = db.snapshot()?;
    if let Ok(value) = &mut result {
        secrets.filter(value);
        Secrets::new(&latest, &args).filter(value);
    }
    trace::complete(&mut log.0, &result, None, elapsed, &args, &secrets);
    trace::scrub_audit(&latest, &mut log.0);
    log.finish(db, &result, false, &secrets, &args)?;
    ensure!(result.is_ok(), "SSH audit command did not complete");
    let entry = audit::get(db, &call.id)?.context("No audit entry")?;
    assert!(entry.record.status == "success" && entry.record.scope == "hour");
    assert!(entry.record.hosts.len() == 1 && entry.record.hosts[0].id == host);
    assert!(entry.record.hosts[0].exit_code == Some(0));
    assert!(!entry.record.hosts[0].truncated);
    Ok(entry)
}

pub(crate) fn check_ssh_audit(login: &Login) -> Result<()> {
    let db = Store::memory_store()?;
    let mut host = login.host.clone();
    host.id = Uuid::new_v4().to_string();
    host.name = "Verified SSH fixture".into();
    let pin = login.pin.clone().context("Missing trusted host key")?;
    db.update(|v| {
        v.catalog.known.insert(host.endpoint(), pin);
        v.catalog.hosts.push(host.clone());
        v.local
            .insert("timeout".into(), json!(login.timeout.as_secs()));
        v.credentials.insert(host.id.clone(), login.secret.clone());
        // Assemble this synthetic marker only in the output. A command
        // containing an actual saved value would fail before approval.
        v.credentials.insert(
            "fixture".into(),
            Credential {
                value: "synthetic-audit-marker".into(),
                passphrase: String::new(),
            },
        );
        Ok(())
    })?;
    let mut live = Live {
        settings: Some(Settings::start(&db)?),
        running: true,
        ..Default::default()
    };
    let origin = Origin {
        source: "fixture".into(),
        fingerprint: Some("fixture-image".into()),
    };
    let first = run_probe(
        &db,
        &mut live,
        &origin,
        &host.id,
        "printf 'begin%010000dend' 7",
    )?;
    assert!(first.record.decision == "issued" && !first.record.grant_id.is_empty());
    assert!(first.outputs == [format!("begin{:010000}end", 7)]);
    assert!(first.record.hosts[0].output_bytes == 10_008);
    let second = run_probe(
        &db,
        &mut live,
        &origin,
        &host.id,
        "printf '%s%s' synthetic- audit-marker",
    )?;
    assert!(second.record.decision == "reused");
    assert!(second.outputs == ["[redacted]"]);
    assert!(first.record.grant_id == second.record.grant_id);
    assert!(first.record.task_id == second.record.task_id);
    assert!(first.record.decided_at > 0 && first.record.decided_at == second.record.decided_at);
    let live_id = live.settings.as_ref().unwrap().grants[0].id.clone();
    assert!(first.record.grant_id != live_id);
    live.revoke(&db, &live_id)?;
    let events = audit::scan(&db, 0, 10)?;
    for status in ["granted", "revoked"] {
        assert!(events.iter().any(|(_, event)| event.tool == "authorization"
            && event.status == status
            && event.grant_id == first.record.grant_id));
    }
    let catalog = db.catalog()?;
    assert!(catalog.activity[0].results[0].tail.len() == 2_000);
    assert!(catalog.activity[1].results[0].tail == "[redacted]");
    Ok(())
}
