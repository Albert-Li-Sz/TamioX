//! Capture the targets before a change, including hosts being deleted.
//! Treat client labels, reports, SSH output and error text as untrusted.
use super::{millis, transport, Request, RunResult};
use crate::{
    agent_tools::Plan,
    store::{Store, Vault},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Step {
    pub id: String,
    pub time: u64,
    pub device: String,
    pub client: String,
    pub task: String,
    pub hosts: Vec<String>,
    pub host_names: Vec<String>,
    pub tool: String,
    pub summary: String,
    pub detail: String,
    pub outcome: String,
    pub results: Vec<RunResult>,
}

const REDACTED: &str = "[redacted]";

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
            &mut step.device,
            &mut step.task,
            &mut step.tool,
            &mut step.summary,
            &mut step.detail,
            &mut step.outcome,
        ]
        .into_iter()
        .chain(step.host_names.iter_mut())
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
    let mut budget = 16 * 1024 * 1024usize;
    let mut count = 0;
    for step in steps.iter().rev().take(5000) {
        let bytes = step.detail.len()
            + step.task.len()
            + step.summary.len()
            + step.outcome.len()
            + step.device.len()
            + step.client.len()
            + step
                .hosts
                .iter()
                .chain(&step.host_names)
                .map(String::len)
                .sum::<usize>()
            + step
                .results
                .iter()
                .map(|r| r.host.len() + r.tail.len() + 48)
                .sum::<usize>()
            + 192;
        if count > 0 && bytes > budget {
            break;
        }
        budget = budget.saturating_sub(bytes);
        count += 1;
    }
    steps.drain(..steps.len() - count);
}

pub(super) struct Log(String);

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
            task: request.task.clone(),
            hosts: plan.hosts.clone(),
            host_names: plan.host_names.clone(),
            tool: if request.tool == "log_activity" {
                "report".into()
            } else {
                request.tool.clone()
            },
            summary: request.summary.clone(),
            detail: request.detail.clone(),
            outcome: "Pending".into(),
            results: Vec::new(),
        };
        secrets.apply(&mut step);
        step.detail = step.detail.chars().take(16384).collect();
        db.update(|vault| {
            vault.catalog.activity.push(step);
            retain_recent(&mut vault.catalog.activity);
            Ok(())
        })?;
        Ok(Self(request.id.clone()))
    }

    pub(super) fn finish(
        &self,
        db: &Store,
        result: &Result<Value>,
        approved: bool,
        secrets: &Secrets,
        args: &Value,
    ) -> Result<()> {
        db.update(|vault| {
            let steps = &mut vault.catalog.activity;
            // A user clearing activity while a command runs must not have
            // old history resurrected when the command eventually finishes.
            if let Some(step) = steps.iter_mut().rev().find(|s| s.id == self.0) {
                step.outcome = match result {
                    Err(_) if !approved => "Declined".into(),
                    Err(e) => secrets.log(&e.to_string()).chars().take(1024).collect(),
                    Ok(Value::Array(runs)) if step.tool.starts_with("run_") => {
                        summarize(runs, step, secrets)
                    }
                    Ok(_) if step.tool == "report" => {
                        secrets.log(args["outcome"].as_str().unwrap_or("reported"))
                    }
                    Ok(_) => "Allowed".into(),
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
    let mut budget = 16384;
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
        let tail: Vec<char> = secrets
            .log(text)
            .chars()
            .rev()
            .take(budget.min(2000))
            .collect();
        budget -= tail.len();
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
}
