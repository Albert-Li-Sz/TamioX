//! Parse JSON-RPC before scheduling any work. Notifications can cancel a
//! request, but can never invoke a tool or change an initialized identity.
use super::{label, Agent, Call, Origin};
use crate::agent_tools;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    task::JoinSet,
};

const MAX_REQUEST: u64 = 1024 * 1024;
const HOSTS: &str = "tamio://hosts";
const INSTRUCTIONS: &str = "TamioX manages SSH servers. Read get_activity first. Set task to the same short goal for related steps. Use list_hosts to find servers, get_metrics for live readings, run_command or run_snippet to work on them, and log_activity to report changes made outside TamioX. The user approves access. Prefer generate: true in add_identity and use the returned public key. Do not place credentials in commands, task names or activity.";

fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

enum Action {
    Reply(Value),
    Cancel(String),
    Invoke {
        id: Value,
        tool: String,
        args: Value,
        resource: bool,
    },
    Ignore,
}

fn valid_id(id: &Value) -> bool {
    id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 256)
}

fn parse(bytes: &[u8], client: &mut Option<String>) -> Action {
    let Ok(mut message) = serde_json::from_slice::<Value>(bytes) else {
        return Action::Reply(error(&Value::Null, -32700, "Parse error"));
    };
    let id = message.get("id").cloned().unwrap_or_default();
    if !message.is_object() || message["jsonrpc"] != "2.0" || !message["method"].is_string() {
        return Action::Reply(error(&Value::Null, -32600, "Invalid request"));
    }
    let mut params = message["params"].take();
    let method = message["method"].as_str().unwrap_or_default();
    if message.get("id").is_none() {
        return if method == "notifications/cancelled" && valid_id(&params["requestId"]) {
            Action::Cancel(params["requestId"].to_string())
        } else {
            Action::Ignore
        };
    }
    if !valid_id(&id) {
        return Action::Reply(error(&Value::Null, -32600, "Invalid request ID"));
    }
    let invalid = || Action::Reply(error(&id, -32602, "Invalid params"));
    if !params.is_null() && !params.is_object() {
        return invalid();
    }
    let result = match method {
        "initialize" => {
            if client.is_some() {
                return Action::Reply(error(&id, -32600, "Already initialized"));
            }
            let Some(name) = params["clientInfo"]["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 256 && label(s))
            else {
                return invalid();
            };
            *client = Some(name.to_owned());
            let version = params["protocolVersion"]
                .as_str()
                .filter(|v| {
                    matches!(
                        *v,
                        "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                    )
                })
                .unwrap_or("2025-06-18");
            json!({
                "protocolVersion":version,
                "capabilities":{"tools":{"listChanged":false},"resources":{"listChanged":false}},
                "serverInfo":{"name":env!("CARGO_PKG_NAME"),"version":env!("CARGO_PKG_VERSION")},
                "instructions":INSTRUCTIONS
            })
        }
        "ping" => json!({}),
        _ if client.is_none() => return Action::Reply(error(&id, -32002, "Initialize first")),
        "tools/list" => agent_tools::tools(),
        "resources/list" => json!({"resources":[{
            "uri":HOSTS,"name":"Servers","description":"Saved SSH servers without credentials",
            "mimeType":"application/json"
        }]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "resources/read" => {
            if params["uri"] != HOSTS {
                return Action::Reply(error(&id, -32002, "Unknown resource"));
            }
            return Action::Invoke {
                id,
                tool: "list_hosts".into(),
                args: json!({}),
                resource: true,
            };
        }
        "tools/call" => {
            let Some(name) = params["name"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 80 && label(s))
            else {
                return invalid();
            };
            let tool = name.to_owned();
            let args = match params.get_mut("arguments") {
                None => json!({}),
                Some(args) if args.is_object() => args.take(),
                _ => return invalid(),
            };
            return Action::Invoke {
                id,
                tool,
                args,
                resource: false,
            };
        }
        _ => return Action::Reply(error(&id, -32601, "Method not found")),
    };
    Action::Reply(response(&id, result))
}

fn output(id: &Value, resource: bool, result: Result<Value>) -> Value {
    if resource {
        return match result {
            Ok(value) => response(
                id,
                json!({"contents":[{
                    "uri":HOSTS,"mimeType":"application/json","text":value.to_string()
                }]}),
            ),
            Err(_) => error(id, -32000, "Resource unavailable or access denied"),
        };
    }
    let failed = result.is_err();
    let text = match result {
        Ok(value) => value.to_string(),
        Err(error) => error.to_string(),
    };
    response(
        id,
        json!({"isError":failed,"content":[{"type":"text","text":text}]}),
    )
}

struct Session {
    app: AppHandle,
    pending: HashMap<String, Arc<Call>>,
}

impl Session {
    fn close_input(&self) {
        let agent = self.app.state::<Agent>();
        let mut live = agent.lock();
        let mut changed = false;
        for call in self.pending.values() {
            changed |= live.close_input(call);
        }
        drop(live);
        if changed {
            super::changed(&self.app);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for call in self.pending.values() {
            call.cancel(&self.app);
        }
    }
}

pub(super) async fn serve(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    app: AppHandle,
    generation: u64,
    origin: Origin,
) -> Result<()> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut input = BufReader::new(reader).take(MAX_REQUEST + 1);
    let mut session = Session {
        app,
        pending: HashMap::new(),
    };
    let mut client = None;
    let mut jobs = JoinSet::<(String, Value)>::new();
    let mut line = Vec::new();
    let mut drain = false;
    while !drain || !jobs.is_empty() {
        let reply = tokio::select! {
            finished = jobs.join_next(), if !jobs.is_empty() => {
                let (key, reply) = finished.context("Missing task")??;
                let Some(call) = session.pending.remove(&key) else { continue };
                if call.cancelled() { continue; }
                reply
            }
            read = input.read_until(b'\n', &mut line) => {
                if read? == 0 || drain {
                    break;
                }
                ensure!(line.len() as u64 <= MAX_REQUEST, "Request too large");
                input.set_limit(MAX_REQUEST + 1);
                if line == b"\0\n" {
                    session.close_input();
                    line.clear();
                    drain = true;
                    continue;
                }
                if line.iter().all(u8::is_ascii_whitespace) {
                    line.clear();
                    continue;
                }
                let action = parse(&line, &mut client);
                line.clear();
                match action {
                    Action::Ignore => continue,
                    Action::Cancel(key) => {
                        if let Some(call) = session.pending.get(&key) {
                            call.cancel(&session.app);
                        }
                        continue;
                    }
                    Action::Reply(reply) => reply,
                    Action::Invoke { id, tool, args, resource } => {
                        let key = id.to_string();
                        let agent = session.app.state::<Agent>();
                        if session.pending.contains_key(&key) {
                            error(&id, -32600, "Duplicate request ID")
                        } else if session.pending.len() >= 8 {
                            error(&id, -32000, "Too many pending requests")
                        } else if let Ok(permit) = agent.workers.clone().try_acquire_owned() {
                            let call = Arc::new(Call::new(generation));
                            session.pending.insert(key.clone(), call.clone());
                            let app = session.app.clone();
                            let name = client.clone().context("Missing client")?;
                            let origin = origin.clone();
                            jobs.spawn_blocking(move || {
                                let _permit = permit;
                                let result = super::execute(&app, call, &name, &origin, &tool, &args);
                                (key, output(&id, resource, result))
                            });
                            continue;
                        } else {
                            error(&id, -32000, "Server busy")
                        }
                    }
                }
            }
        };
        if !session.app.state::<Agent>().lock().serving(generation) {
            break;
        }
        let mut bytes = serde_json::to_vec(&reply)?;
        bytes.push(b'\n');
        writer.write_all(&bytes).await?;
        writer.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(client: &mut Option<String>, message: Value) -> Action {
        parse(&message.to_string().into_bytes(), client)
    }

    #[test]
    fn cannot_run_tools_via_notifications_or_change_the_client() {
        let mut client = None;
        let request =
            json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"run_command"}});
        assert!(matches!(rpc(&mut client, request), Action::Ignore));
        let init = |name: &str| json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":name}}});
        assert!(
            matches!(rpc(&mut client, init("client")), Action::Reply(v) if v["result"]["capabilities"]["resources"].is_object())
        );
        assert!(
            matches!(rpc(&mut client, init("other")), Action::Reply(v) if v["error"]["code"] == -32600)
        );
        assert_eq!(client.as_deref(), Some("client"));
    }

    #[test]
    fn resource_read_and_tool_call_use_the_same_access_check() {
        let mut client = Some("client".into());
        let resource =
            json!({"jsonrpc":"2.0","id":"r","method":"resources/read","params":{"uri":HOSTS}});
        let tool =
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_hosts"}});
        for message in [resource, tool] {
            assert!(
                matches!(rpc(&mut client, message), Action::Invoke { tool, args, .. } if tool == "list_hosts" && args == json!({}))
            );
        }
    }
}
