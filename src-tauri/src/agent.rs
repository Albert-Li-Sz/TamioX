//! MCP clients launch the desktop binary with --mcp. Stdio stays attached to
//! that client, and only this instance can answer its approval prompts.
use crate::{
    ssh,
    store::{Host, Vault},
    Reply,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Write},
    sync::{
        mpsc::{self, Sender},
        Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Clone)]
pub struct Step {
    id: String,
    time: u64,
    client: String,
    task: String,
    hosts: Vec<String>,
    tool: String,
    detail: String,
    outcome: String,
}
#[derive(Serialize, Clone)]
pub struct Request {
    id: String,
    client: String,
    task: String,
    tool: String,
    targets: Vec<String>,
    detail: String,
}
#[derive(Default)]
pub struct Agent {
    pending: Mutex<Option<(Request, Sender<bool>)>>,
}

#[tauri::command]
pub fn agent_status(app: AppHandle) -> Value {
    let state = app.state::<Agent>();
    let pending = state.pending.lock().unwrap();
    json!({"enabled":std::env::args_os().any(|v|v=="--mcp"),"executable":std::env::current_exe().ok(),"request":pending.as_ref().map(|(p,_)|p)})
}
#[tauri::command]
pub fn decide(app: AppHandle, id: String, allow: bool) -> Reply<()> {
    let state = app.state::<Agent>();
    let mut pending = state.pending.lock().unwrap();
    if pending.as_ref().is_some_and(|(p, _)| p.id == id) {
        let (_, tx) = pending.take().unwrap();
        let _ = tx.send(allow);
        Ok(())
    } else {
        Err("Request expired".into())
    }
}
fn approve(app: &AppHandle, request: Request) -> bool {
    let state = app.state::<Agent>();
    let (tx, rx) = mpsc::channel();
    *state.pending.lock().unwrap() = Some((request, tx));
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    let accepted = rx.recv_timeout(Duration::from_secs(120)).unwrap_or(false);
    state.pending.lock().unwrap().take();
    accepted
}
fn tools() -> Value {
    let strings = json!({"type":"array","items":{"type":"string"},"minItems":1});
    let targets = json!({"type":"object","properties":{"hosts":strings},"required":["hosts"]});
    let mut list = vec![];
    for (name, description, props, required) in [
        (
            "list_hosts",
            "List servers without credentials.",
            json!({}),
            vec![],
        ),
        (
            "get_metrics",
            "Read live server metrics by ID.",
            json!({"hosts":strings}),
            vec!["hosts"],
        ),
        (
            "list_snippets",
            "List saved snippet names and IDs.",
            json!({}),
            vec![],
        ),
        (
            "run_command",
            "Execute a command after approval.",
            json!({"targets":targets,"command":{"type":"string"}}),
            vec!["targets", "command"],
        ),
        (
            "run_snippet",
            "Run a snippet by ID after approval.",
            json!({"targets":targets,"snippet":{"type":"string"}}),
            vec!["targets", "snippet"],
        ),
        (
            "get_activity",
            "Read recent agent activity for a server ID.",
            json!({"host":{"type":"string"}}),
            vec!["host"],
        ),
    ] {
        let mut schema = props;
        schema["task"] =
            json!({"type":"string","description":"Goal used to group these actions in Activity."});
        list.push(json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":schema,"required":required}}));
    }
    json!({"tools":list})
}

fn selected<'a>(vault: &'a Vault, tool: &str, args: &Value) -> Result<Vec<&'a Host>> {
    let raw = match tool {
        "list_hosts" => return Ok(vault.catalog.hosts.iter().collect()),
        "list_snippets" => return Ok(vec![]),
        "get_activity" => {
            return Ok(vec![
                vault.host(args["host"].as_str().context("Missing host")?)?
            ])
        }
        "get_metrics" => &args["hosts"],
        "run_command" | "run_snippet" => &args["targets"]["hosts"],
        _ => bail!("Unknown tool"),
    };
    let ids = raw.as_array().context("Specify host IDs")?;
    ensure!(
        !ids.is_empty() && ids.len() <= 32,
        "Choose between 1 and 32 servers"
    );
    let mut hosts: Vec<&Host> = Vec::new();
    for id in ids {
        let host = vault.host(id.as_str().context("Invalid ID")?)?;
        ensure!(!hosts.iter().any(|h| h.id == host.id), "Duplicate host");
        hosts.push(host)
    }
    Ok(hosts)
}

fn scrub(vault: &Vault, mut text: String) -> String {
    if text.contains("PRIVATE KEY-----") {
        return "[redacted]".into();
    }
    for credential in vault.credentials.values() {
        for secret in [&credential.value, &credential.passphrase] {
            if !secret.is_empty() && text.contains(secret.as_str()) {
                text = text.replace(secret.as_str(), "[redacted]")
            }
        }
    }
    text
}
fn metadata(vault: &Vault, hosts: &[&Host], tool: &str) -> Value {
    let clean = |field: &str| scrub(vault, field.into());
    match tool {
        "list_hosts" => Value::Array(
            hosts
                .iter()
                .map(|h| {
                    json!({
                        "id": h.id, "name": clean(&h.name), "address": clean(&h.address),
                        "username": clean(&h.username), "port": h.port, "group": clean(&h.group),
                        "tags": clean(&h.tags)
                    })
                })
                .collect(),
        ),
        "list_snippets" => Value::Array(
            vault
                .catalog
                .snippets
                .iter()
                .map(|s| json!({"id": s.id, "name": clean(&s.name), "group": clean(&s.group)}))
                .collect(),
        ),
        _ => json!(vault
            .catalog
            .activity
            .iter()
            .rev()
            .filter(|s| s.hosts.contains(&hosts[0].id))
            .take(50)
            .collect::<Vec<_>>()),
    }
}

// Keep the command visible in approval prompts exactly as it will run.
fn readable(s: &str) -> bool {
    !s.chars().any(|c| (c.is_control() && !matches!(c,'\n'|'\t'))
        || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

fn execute(app: &AppHandle, client: &str, tool: &str, args: &Value) -> Result<Value> {
    let db = crate::store(app)?;
    let vault = db.snapshot()?;
    let hosts = selected(&vault, tool, args)?;
    let command = match tool {
        "run_snippet" => Some(
            vault
                .catalog
                .snippets
                .iter()
                .find(|s| Some(s.id.as_str()) == args["snippet"].as_str())
                .context("Snippet not found")?
                .code
                .as_str(),
        ),
        "run_command" => Some(args["command"].as_str().context("Missing command")?),
        _ => None,
    };
    if let Some(cmd) = command {
        ensure!(
            !cmd.trim().is_empty() && cmd.len() <= 16384 && readable(cmd),
            "Invalid command"
        );
    }
    let task = args["task"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(tool)
        .chars()
        .take(256)
        .collect::<String>();
    ensure!(
        readable(&task) && readable(client),
        "Invalid task or client name"
    );
    let detail = command.unwrap_or(tool).to_string();
    let prompt = Request {
        id: Uuid::new_v4().to_string(),
        client: client.into(),
        task: task.clone(),
        tool: tool.into(),
        targets: hosts
            .iter()
            .map(|h| format!("{} · {}@{}:{}", h.name, h.username, h.address, h.port))
            .collect(),
        detail: detail.clone(),
    };
    let mut step = Step {
        id: prompt.id.clone(),
        time: SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64,
        client: scrub(&vault, client.into()),
        task: scrub(&vault, task),
        tool: tool.into(),
        hosts: hosts.iter().map(|h| h.id.clone()).collect(),
        detail: scrub(&vault, detail),
        outcome: "Pending".into(),
    };
    db.update(|v| {
        if v.catalog.activity.len() >= 1000 {
            v.catalog.activity.remove(0);
        }
        v.catalog.activity.push(step.clone());
        Ok(())
    })?;
    let allowed = approve(app, prompt);
    let result = (|| -> Result<Value> {
        ensure!(allowed, "Declined");
        if command.is_none() && tool != "get_metrics" {
            return Ok(metadata(&vault, &hosts, tool));
        }
        let mut results = vec![];
        for host in &hosts {
            let login = vault.login(&host.id)?;
            let response = login
                .connect()
                .and_then(|s| ssh::exec(&s, command.unwrap_or(ssh::METRICS)));
            let ok = response.is_ok();
            let text = response.unwrap_or_else(|e| e.to_string());
            let output = scrub(&vault, text).chars().take(65536).collect::<String>();
            results.push(json!({"host":host.id,"ok":ok,"output":output}));
        }
        Ok(Value::Array(results))
    })();
    step.outcome = if !allowed {
        "Declined".into()
    } else if command.is_some() || tool == "get_metrics" {
        result
            .as_ref()
            .map(|v| v.to_string().chars().take(2048).collect())
            .unwrap_or_else(|_| "Failed".into())
    } else {
        "Allowed".into()
    };
    db.update(|v| {
        if let Some(item) = v
            .catalog
            .activity
            .iter_mut()
            .rev()
            .find(|s| s.id == step.id)
        {
            *item = step;
        }
        Ok(())
    })?;
    result
}

fn dispatch(app: &AppHandle, client: &mut String, msg: &Value) -> Value {
    let id = &msg["id"];
    let result = match msg["method"].as_str().unwrap_or_default() {
        "initialize" => {
            *client = msg["params"]["clientInfo"]["name"]
                .as_str()
                .unwrap_or("MCP")
                .chars()
                .take(128)
                .collect();
            json!({"protocolVersion":"2025-06-18","serverInfo":{"name":env!("CARGO_PKG_NAME"),"version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{}}})
        }
        "ping" => json!({}),
        "tools/list" => tools(),
        "tools/call" => {
            let params = &msg["params"];
            let response = execute(
                app,
                client,
                params["name"].as_str().unwrap_or_default(),
                &params["arguments"],
            );
            let failed = response.is_err();
            let text = match response {
                Ok(v) => v.to_string(),
                Err(e) => e.to_string(),
            };
            json!({"isError":failed,"content":[{"type":"text","text":text}]})
        }
        _ => {
            return json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
        }
    };
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
pub fn serve(app: AppHandle) {
    let mut client = "MCP".to_string();
    for line in io::stdin().lock().lines().map_while(|line| line.ok()) {
        if line.len() > 1024 * 1024 {
            break;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if !msg.is_object() || msg.get("id").is_none() {
            continue;
        }
        let response = dispatch(&app, &mut client, &msg);
        if writeln!(io::stdout().lock(), "{response}").is_err() {
            break;
        }
    }
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_explicit_targets_and_masks_credentials() {
        let mut vault = Vault::default();
        let value = Uuid::new_v4().to_string();
        assert!(!readable("ls\u{202e}"));
        assert!(readable("echo ok\npwd"));
        vault.credentials.insert(
            "test".into(),
            crate::store::Credential {
                value: value.clone(),
                passphrase: String::new(),
            },
        );
        assert!(selected(&vault, "run_command", &json!({"targets":{"all":true}})).is_err());
        assert!(!scrub(&vault, value.clone()).contains(&value));
        let host = Host {
            name: value.clone(),
            ..Host::default()
        };
        assert!(!metadata(&vault, &[&host], "list_hosts")
            .to_string()
            .contains(&value));
    }
}
