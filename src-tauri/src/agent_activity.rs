//! Capture the targets before a change, including hosts being deleted.
//! Treat client labels, reports, SSH output and error text as untrusted.
use super::{millis, trace, transport, Request, RunResult};
use crate::{
    agent_tools::Plan,
    store::{Store, Vault},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub time: u64,
    pub device: String,
    pub client: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub conversation_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub conversation_title: String,
    pub task: String,
    // Only the first retained step needs the original task's identity and
    // targets after its older steps have rolled out of the history window.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub task_id: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub task_time: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prior_hosts: Vec<(String, String)>,
    pub hosts: Vec<String>,
    pub host_names: Vec<String>,
    pub tool: String,
    pub summary: String,
    pub detail: String,
    pub outcome: String,
    pub results: Vec<RunResult>,
}

const REDACTED: &str = "[redacted]";
const TASK_LIMIT: usize = 5000;
const HISTORY_BYTES: usize = 16 * 1024 * 1024;

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl Step {
    pub(crate) const TASK_GAP_MS: u64 = 3 * 3600 * 1000;
    pub(crate) const STEP_LIMIT: usize = 100;

    pub(crate) fn task_start(&self) -> (&str, u64) {
        if self.task_id.is_empty() {
            (&self.id, self.time)
        } else {
            (&self.task_id, self.task_time.min(self.time))
        }
    }

    pub(crate) fn targets(&self) -> impl Iterator<Item = (&str, &str)> {
        self.prior_hosts
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .chain(self.hosts.iter().enumerate().map(|(i, id)| {
                (
                    id.as_str(),
                    self.host_names.get(i).map_or("", String::as_str),
                )
            }))
    }

    // The same grouping drives local retention, sync and get_activity. Filter
    // servers only after this pass so a task cannot split at an unrelated step.
    pub(crate) fn groups(steps: &[Step]) -> Vec<Vec<usize>> {
        let mut groups = Vec::<Vec<usize>>::new();
        let mut recent = HashMap::<_, usize>::new();
        let mut identified = HashMap::<_, usize>::new();
        let mut indices: Vec<_> = (0..steps.len()).collect();
        indices.sort_by_key(|&i| steps[i].time);
        for i in indices {
            let step = &steps[i];
            let task = step.task.trim();
            if !task.is_empty() {
                let key = (&step.client, &step.device, task.to_lowercase());
                let identity = (&step.client, &step.device, &step.task_id);
                // An imported entry already knows its identity. Two such
                // entries can have the same name or an obscured task label.
                let mut index = identified.get(&identity).copied();
                if index.is_none() && task != REDACTED {
                    index = recent.get(&key).copied().filter(|&index| {
                        let group = &groups[index];
                        let first = &steps[group[0]];
                        let last = &steps[*group.last().unwrap()];
                        (step.task_id.is_empty() || step.task_id == first.task_start().0)
                            && step.time - last.time < Self::TASK_GAP_MS
                    });
                }
                let index = index.unwrap_or(groups.len());
                recent.insert(key, index);
                if !step.task_id.is_empty() {
                    identified.insert(identity, index);
                }
                if let Some(group) = groups.get_mut(index) {
                    group.push(i);
                    continue;
                }
            }
            groups.push(vec![i]);
        }
        groups.sort_by_key(|group| steps[group[0]].task_start().1);
        groups
    }

    fn history_bytes(&self) -> usize {
        self.detail.len()
            + self.id.len()
            + self.task.len()
            + self.task_id.len()
            + self.tool.len()
            + self.summary.len()
            + self.outcome.len()
            + self.device.len()
            + self.client.len()
            + self.conversation_id.len()
            + self.conversation_title.len()
            + self
                .prior_hosts
                .iter()
                .map(|(id, name)| id.len() + name.len() + 8)
                .sum::<usize>()
            + self
                .hosts
                .iter()
                .chain(&self.host_names)
                .map(String::len)
                .sum::<usize>()
            + self
                .results
                .iter()
                .map(|r| r.host.len() + r.tail.len() + 48)
                .sum::<usize>()
            + 192
    }
}

pub(super) struct Secrets<'a> {
    values: Vec<&'a str>,
}
impl<'a> Secrets<'a> {
    pub(super) fn new(vault: &'a Vault, args: &'a Value) -> Self {
        let saved = vault
            .credentials
            .values()
            .flat_map(|c| [c.value.as_str(), c.passphrase.as_str()]);
        let supplied = ["password", "private_key", "passphrase"]
            .into_iter()
            .filter_map(|key| args[key].as_str());
        let sync = vault
            .local
            .get("sync")
            .and_then(|config| config["passphrase"].as_str());
        let mut values = Vec::new();
        for secret in saved.chain(supplied).chain(sync).filter(|s| !s.is_empty()) {
            values.push(secret);
            if secret.contains("PRIVATE KEY-----") {
                values.extend(secret.lines().filter(|line| line.len() > 24));
            }
        }
        Self { values }
    }
    pub(super) fn sensitive(&self, text: &str) -> bool {
        text.contains("PRIVATE KEY-----") || self.values.iter().any(|s| text.contains(s))
    }
    pub(super) fn clean(&self, text: String) -> String {
        if self.sensitive(&text) {
            REDACTED.into()
        } else {
            text
        }
    }
    // Apply an additional check to the long-lived log and tool output.
    // Dropping the whole field avoids leaving a second half of a secret
    // behind when output is truncated after masking.
    pub(super) fn log(&self, text: &str) -> String {
        if self.sensitive(text) || suspicious(text) {
            return REDACTED.into();
        }
        text.to_owned()
    }
    pub(super) fn error(&self, error: anyhow::Error) -> anyhow::Error {
        anyhow::anyhow!(self.log(&error.to_string()))
    }
    pub(super) fn filter(&self, value: &mut Value) {
        match value {
            Value::String(text) => {
                if self.sensitive(text) || suspicious(text) {
                    *text = REDACTED.into();
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.filter(item);
                }
            }
            Value::Object(fields) => {
                fields.retain(|key, _| {
                    !self.sensitive(key)
                        && !suspicious(key)
                        && !matches!(
                            key.to_ascii_lowercase().as_str(),
                            "password"
                                | "passphrase"
                                | "private_key"
                                | "privatekey"
                                | "credential"
                                | "credentials"
                        )
                });
                for field in fields.values_mut() {
                    self.filter(field);
                }
            }
            _ => {}
        }
    }
    fn apply(&self, step: &mut Step) {
        for field in [
            &mut step.client,
            &mut step.conversation_id,
            &mut step.conversation_title,
            &mut step.device,
            &mut step.task,
            &mut step.tool,
            &mut step.summary,
            &mut step.detail,
            &mut step.outcome,
        ]
        .into_iter()
        .chain(step.host_names.iter_mut())
        .chain(step.prior_hosts.iter_mut().map(|(_, name)| name))
        {
            *field = self.log(field);
        }
        for result in &mut step.results {
            result.tail = self.log(&result.tail);
        }
    }
}

fn suspicious(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "--password ",
        "--passphrase ",
        "--token ",
        "--api-key ",
        "authorization:",
        "bearer ",
        "private key-----",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        || lower.lines().any(|line| {
            // Match assignments in shell output, JSON and configuration files.
            line.match_indices(['=', ':']).any(|(i, _)| {
                let name = line[..i].trim_end_matches([' ', '\t', '\'', '"']);
                [
                    "password",
                    "passwd",
                    "passphrase",
                    "secret",
                    "token",
                    "access_key",
                    "api_key",
                    "api-key",
                ]
                .iter()
                .any(|key| name.ends_with(key))
            }) || line.split("://").skip(1).any(|url| {
                url.split(['/', '?', '#', ' '])
                    .next()
                    .and_then(|authority| authority.split_once('@'))
                    .is_some_and(|(user, _)| user.contains(':'))
            })
        })
}

pub(crate) fn scrub_activity(vault: &Vault, step: &mut Step) {
    Secrets::new(vault, &Value::Null).apply(step)
}

pub(crate) fn retain_recent(steps: &mut Vec<Step>) {
    // The entire encrypted catalog is read on each request. Keep a memory
    // bound as well as a task count, evicting whole inactive tasks first.
    let mut groups = Step::groups(steps);
    groups.sort_by_key(|group| steps[*group.last().unwrap()].time);
    let mut keep = vec![false; steps.len()];
    let mut budget = HISTORY_BYTES;
    for (rank, group) in groups.iter().rev().enumerate() {
        let mut start = group.len().saturating_sub(Step::STEP_LIMIT);
        let pending = group.iter().any(|&i| steps[i].outcome == "Pending");
        let mut bytes: usize = group[start..]
            .iter()
            .map(|&i| steps[i].history_bytes())
            .sum();
        if rank == 0 || pending {
            while bytes > budget && start < group.len() - 1 {
                bytes -= steps[group[start]].history_bytes();
                start += 1;
            }
        } else if rank >= TASK_LIMIT || bytes > budget {
            budget = 0;
            continue;
        }
        if start > 0 {
            let (id, time) = steps[group[0]].task_start();
            let id = id.to_owned();
            let mut seen = HashSet::new();
            let prior_hosts = group[..start]
                .iter()
                .flat_map(|&i| steps[i].targets())
                .chain(
                    steps[group[start]]
                        .prior_hosts
                        .iter()
                        .map(|(id, name)| (id.as_str(), name.as_str())),
                )
                .filter(|&(id, _)| seen.insert(id))
                .map(|(id, name)| (id.to_owned(), name.to_owned()))
                .collect();
            // Keep outstanding calls addressable without retaining every
            // intervening step for the lifetime of a long-running command.
            for &i in &group[..start] {
                if steps[i].outcome == "Pending" {
                    keep[i] = true;
                    steps[i].task_id.clone_from(&id);
                    steps[i].task_time = time;
                    bytes += steps[i].history_bytes();
                }
            }
            let first = &mut steps[group[start]];
            bytes -= first.history_bytes();
            first.task_id = id;
            first.task_time = time;
            first.prior_hosts = prior_hosts;
            bytes += first.history_bytes();
        }
        budget = budget.saturating_sub(bytes);
        for &i in &group[start..] {
            keep[i] = true;
        }
    }
    let mut keep = keep.into_iter();
    steps.retain(|_| keep.next().unwrap());
}

pub(super) struct Log(pub(super) crate::audit::Entry);

impl Log {
    pub(super) fn start(
        db: &Store,
        request: &Request,
        plan: &Plan,
        secrets: &Secrets,
    ) -> Result<Self> {
        let mut step = Step {
            id: request.id.clone(),
            time: millis(),
            device: transport::device(),
            client: request.client.clone(),
            conversation_id: request.conversation_id.clone(),
            conversation_title: request.conversation_title.clone(),
            task: request.task.clone(),
            hosts: plan.hosts.clone(),
            host_names: plan.host_names.clone(),
            tool: match request.tool.as_str() {
                "log_activity" => "report".into(),
                "resources/read" => "list_hosts".into(),
                _ => request.tool.clone(),
            },
            summary: request.summary.clone(),
            detail: request.detail.clone(),
            outcome: "Pending".into(),
            results: Vec::new(),
            ..Default::default()
        };
        secrets.apply(&mut step);
        let mut entry = trace::pending(&step, request, secrets);
        let catalog = db.update_with_audit(std::slice::from_ref(&entry), |vault| {
            vault.catalog.activity.push(step);
            retain_recent(&mut vault.catalog.activity);
            Ok(())
        })?;
        // Derive the display group from the snapshot that included this call.
        // It never provides authority for grants, even for imported history.
        let steps = &catalog.activity;
        if let Some(group) = Step::groups(steps)
            .into_iter()
            .find(|group| group.iter().any(|&index| steps[index].id == request.id))
        {
            entry.record.task_id = steps[group[0]].task_start().0.to_owned();
        }
        Ok(Self(entry))
    }

    pub(super) fn finish(
        &self,
        db: &Store,
        result: &Result<Value>,
        declined: bool,
        secrets: &Secrets,
        args: &Value,
    ) -> Result<()> {
        db.update_with_audit(std::slice::from_ref(&self.0), |vault| {
            let steps = &mut vault.catalog.activity;
            // A user clearing activity while a command runs must not have
            // old history resurrected when the command eventually finishes.
            if let Some(step) = steps.iter_mut().rev().find(|s| s.id == self.0.record.id) {
                step.outcome = match result {
                    Err(_) if declined => "Declined".into(),
                    Err(e) => secrets.log(&e.to_string()).chars().take(1024).collect(),
                    Ok(Value::Array(runs)) if step.tool.starts_with("run_") => {
                        summarize(runs, step, secrets)
                    }
                    Ok(_) if step.tool == "report" => {
                        secrets.log(args["outcome"].as_str().unwrap_or("reported"))
                    }
                    Ok(value) if step.tool == "add_port_forward" && value["state"] == "failed" => {
                        secrets.log(value["error"].as_str().unwrap_or("Failed"))
                    }
                    Ok(_) => "ok".into(),
                };
                retain_recent(steps);
            }
            Ok(())
        })?;
        Ok(())
    }
}

fn summarize(runs: &[Value], step: &mut Step, secrets: &Secrets) -> String {
    let mut counts = BTreeMap::<String, usize>::new();
    for (index, run) in runs.iter().enumerate() {
        let code = run["exitCode"].as_i64().and_then(|n| n.try_into().ok());
        let state = code
            .map(|c| format!("exit {c}"))
            .unwrap_or_else(|| "failed".into());
        *counts.entry(state).or_default() += 1;
        let text = run["output"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| run["error"].as_str())
            .unwrap_or_default();
        let tail: Vec<char> = secrets.log(text).chars().rev().take(2000).collect();
        step.results.push(RunResult {
            host: step.hosts.get(index).cloned().unwrap_or_default(),
            exit_code: code,
            tail: tail.into_iter().rev().collect(),
        });
    }
    counts
        .into_iter()
        .map(|(state, count)| format!("{state} on {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Credential;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn handles_legacy_steps_and_cleans_nested_unescaped_values() -> Result<()> {
        let mut vault = Vault::default();
        let value = format!("{}\"{}", Uuid::new_v4(), Uuid::new_v4());
        let phrase = Uuid::new_v4().to_string();
        let sync = Uuid::new_v4().to_string();
        vault
            .local
            .insert("sync".into(), json!({"passphrase":sync}));
        vault.credentials.insert(
            "id".into(),
            Credential {
                value: value.clone(),
                passphrase: phrase.clone(),
            },
        );
        let mut old: Step = serde_json::from_value(json!({
            "id":"s","time":1,"client":"client","task":phrase,"hosts":["id"],
            "tool":"run_command","detail":value,"outcome":"ok"
        }))?;
        scrub_activity(&vault, &mut old);
        assert!(old.device.is_empty() && old.results.is_empty());
        assert_eq!(old.detail, REDACTED);
        assert_eq!(old.task, REDACTED);
        let args = json!({"password":Uuid::new_v4().to_string()});
        let secrets = Secrets::new(&vault, &args);
        assert_eq!(secrets.log(&sync), REDACTED);
        let mut result = json!([{"description":args["password"],"nested":[{"output": value}], "private_key":"not returned"}]);
        result[0][&value] = json!("custom name");
        secrets.filter(&mut result);
        assert_eq!(result[0]["description"], REDACTED);
        assert_eq!(result[0]["nested"][0]["output"], REDACTED);
        assert!(result[0].get("private_key").is_none());
        assert!(result[0].get(&value).is_none());
        Ok(())
    }

    #[test]
    fn omits_credential_assignments_and_url_user_info_from_history() {
        for text in [
            "PASSWORD = value",
            r#"{"api_key": "value"}"#,
            "git clone https://name:value@example.invalid/repo",
            "command --token value",
            "Authorization: Bearer value",
        ] {
            assert!(suspicious(text));
        }
        assert!(!suspicious("ssh user@example.invalid -p 2222"));
        assert!(!suspicious("https://example.invalid:8443/health"));
    }

    #[test]
    fn limits_results_per_server_after_redaction() {
        let vault = Vault::default();
        let secrets = Secrets::new(&vault, &Value::Null);
        let mut step = Step {
            hosts: vec!["a".into(), "b".into()],
            ..Default::default()
        };
        let runs = [
            json!({"exitCode":0,"output":"测".repeat(2200)}),
            json!({"exitCode":1,"output":"token=hidden"}),
        ];
        assert_eq!(
            summarize(&runs, &mut step, &secrets),
            "exit 0 on 1, exit 1 on 1"
        );
        assert_eq!(step.results[0].tail.chars().count(), 2000);
        assert_eq!(step.results[1].host, "b");
        assert_eq!(step.results[1].tail, REDACTED);
    }

    #[test]
    fn each_server_keeps_its_own_output_tail_even_in_a_large_batch() {
        let vault = Vault::default();
        let secrets = Secrets::new(&vault, &Value::Null);
        let mut step = Step {
            hosts: (0..16).map(|i| i.to_string()).collect(),
            ..Default::default()
        };
        let runs: Vec<_> = (0..16)
            .map(|i| json!({"exitCode":0,"output":format!("{}{i}", "界".repeat(2100))}))
            .collect();
        assert_eq!(summarize(&runs, &mut step, &secrets), "exit 0 on 16");
        assert_eq!(step.results.len(), 16);
        for (i, result) in step.results.iter().enumerate() {
            assert_eq!(result.tail.chars().count(), 2000);
            assert!(result.tail.ends_with(&i.to_string()));
        }
    }

    #[test]
    fn retains_five_thousand_tasks_instead_of_five_thousand_steps() {
        let mut steps = Vec::new();
        for task in 0..=5000 {
            for n in 0..2 {
                steps.push(Step {
                    id: format!("{task}-{n}"),
                    time: task * 2 + n,
                    task: format!("Task {task}"),
                    ..Default::default()
                });
            }
        }
        retain_recent(&mut steps);
        assert_eq!(steps.len(), 10000);
        assert_eq!(steps[0].id, "1-0");
        assert_eq!(steps.last().unwrap().id, "5000-1");
    }

    #[test]
    fn task_window_preserves_identity_time_and_earlier_servers() {
        let mut steps: Vec<_> = (1..=102)
            .map(|i| Step {
                task: "Inspect".into(),
                id: format!("step-{i}"),
                time: i,
                hosts: vec![if i == 1 { "web" } else { "db" }.into()],
                outcome: if i == 1 { "Pending" } else { "ok" }.into(),
                ..Default::default()
            })
            .collect();
        retain_recent(&mut steps);
        assert_eq!(steps[0].outcome, "Pending");
        assert_eq!(steps.len(), 101);
        steps[0].outcome = "ok".into();
        retain_recent(&mut steps);
        assert_eq!(steps.len(), 100);
        assert_eq!(steps[0].id, "step-3");
        assert_eq!(steps[0].task_start(), ("step-1", 1));
        assert!(steps[0].targets().any(|(id, _)| id == "web"));
        let mut next = steps.last().unwrap().clone();
        next.time += 1;
        next.id = "step-103".into();
        steps.push(next);
        retain_recent(&mut steps);
        assert_eq!(steps.len(), 100);
        assert_eq!(steps[0].task_start(), ("step-1", 1));
        assert!(steps[0].targets().any(|(id, _)| id == "web"));
    }

    #[test]
    fn long_external_report_keeps_its_last_command_after_storage() -> Result<()> {
        let db = Store::memory_store()?;
        let mut vault = Vault::default();
        vault.catalog.hosts.push(crate::store::Host {
            id: Uuid::new_v4().to_string(),
            name: "Web".into(),
            address: "web.test".into(),
            port: 22,
            ..Default::default()
        });
        let args = json!({"hosts":["Web"],"summary":"Deploy","details":"界".repeat(17_000),"commands":["echo last"]});
        let plan = crate::agent_tools::prepare(&vault, "log_activity", &args)?;
        let request = Request {
            id: Uuid::new_v4().to_string(),
            client: "cli".into(),
            source: String::new(),
            task: "Deploy".into(),
            remember: false,
            tool: "log_activity".into(),
            targets: plan.targets.clone(),
            detail: plan.detail.clone(),
            summary: plan.summary.clone(),
            conversation_id: String::new(),
            conversation_title: String::new(),
        };
        let secrets = Secrets::new(&vault, &args);
        let log = Log::start(&db, &request, &plan, &secrets)?;
        log.finish(
            &db,
            &Ok(json!({"recorded":request.id})),
            false,
            &secrets,
            &args,
        )?;
        let saved = db.snapshot()?;
        let step = &saved.catalog.activity[0];
        assert_eq!(step.outcome, "reported");
        assert_eq!(step.detail, plan.detail);
        assert!(step.detail.ends_with("$ echo last"));
        Ok(())
    }

    #[test]
    fn approval_expiry_and_start_failure_do_not_report_success_or_denial() -> Result<()> {
        let db = Store::memory_store()?;
        let vault = Vault::default();
        let secrets = Secrets::new(&vault, &Value::Null);
        for (expected, declined, result) in [
            ("Timed out", false, Err(anyhow::anyhow!("Timed out"))),
            ("Cancelled", false, Err(anyhow::anyhow!("Cancelled"))),
            (
                "Authorization revoked",
                false,
                Err(anyhow::anyhow!("Authorization revoked")),
            ),
            ("Declined", true, Err(anyhow::anyhow!("Declined"))),
            (
                "Bind failed",
                false,
                Ok(json!({"state":"failed","error":"Bind failed","saved":true})),
            ),
            ("ok", false, Ok(json!({"state":"running"}))),
        ] {
            db.update(|v| {
                v.catalog.activity.push(Step {
                    id: expected.into(),
                    tool: "add_port_forward".into(),
                    outcome: "Pending".into(),
                    ..Default::default()
                });
                Ok(())
            })?;
            let mut audit = crate::audit::Entry::default();
            audit.record.id = expected.into();
            audit.record.time = millis();
            audit.record.status = "success".into();
            Log(audit).finish(&db, &result, declined, &secrets, &Value::Null)?;
            assert_eq!(
                db.snapshot()?.catalog.activity.last().unwrap().outcome,
                expected
            );
        }
        Ok(())
    }
}
