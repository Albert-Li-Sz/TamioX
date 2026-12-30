//! Parse JSON-RPC before scheduling any work. Notifications can cancel a
//! request, but can never invoke a tool or change an initialized identity.
use super::{label, Agent, Call, Conversation, Origin};
use crate::agent_tools;
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    task::JoinSet,
};

const MAX_REQUEST: u64 = 1024 * 1024;
const HOSTS: &str = "tamio://hosts";
const INSTRUCTIONS: &str = "TamioX manages SSH servers. Read get_activity first and use get_audit for bounded redacted audit records. Set task to the same short goal for related steps. Use list_hosts to find servers, get_metrics for live readings, run_command or run_snippet to work on them, and log_activity to report changes made outside TamioX. All tools and server reads require approval. Requests expire after 120 seconds in the approval queue. Keep JSON lines within 1 MiB including the newline, with at most 8 outstanding calls per connection. Prefer generate: true in add_identity and use the returned public key. Do not place credentials in commands, task names or activity. Conversation ID and title may be supplied in initialize metadata under _meta.tamiox.";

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

fn parse(bytes: &[u8], client: &mut Option<String>, conversation: &mut Conversation) -> Action {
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
            let name = match &params["clientInfo"]["name"] {
                // Older clients may omit their name. Keep this identity
                // distinct and never issue a reusable grant for it.
                Value::Null
                    if params["clientInfo"].is_null() || params["clientInfo"].is_object() =>
                {
                    ""
                }
                Value::String(name) if name.len() <= 256 && label(name) => name.trim(),
                _ => return invalid(),
            };
            if client.as_deref().is_some_and(|existing| existing != name) {
                return Action::Reply(error(
                    &id,
                    -32600,
                    "Client identity cannot change after initialization",
                ));
            }
            *client = Some(name.to_owned());
            let metadata = params["_meta"]["tamiox"].clone();
            let conversation_id = metadata["conversationId"]
                .as_str()
                .or_else(|| params["conversationId"].as_str())
                .unwrap_or_default();
            let title = metadata["conversationTitle"]
                .as_str()
                .or_else(|| params["conversationTitle"].as_str())
                .unwrap_or_default();
            if conversation_id.len() > 256
                || title.len() > 512
                || !label(conversation_id)
                || !label(title)
            {
                return invalid();
            }
            if (!conversation.id.is_empty() && conversation.id != conversation_id)
                || (!conversation.title.is_empty() && conversation.title != title)
            {
                return Action::Reply(error(
                    &id,
                    -32600,
                    "Conversation identity cannot change after initialization",
                ));
            }
            conversation.id = conversation_id.trim().to_owned();
            conversation.title = title.trim().to_owned();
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
        "tools/list" => agent_tools::tools(),
        "resources/list" => json!({"resources":[{
            "uri":HOSTS,"name":"Servers","description":"Saved SSH servers without credentials",
            "mimeType":"application/json"
        }]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        _ if client.is_none() => return Action::Reply(error(&id, -32002, "Initialize first")),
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

// read_until may stop at the byte limit in the middle of an oversized
// frame. Discard its entire suffix, including anything that looks like RPC.
fn frame(
    line: &[u8],
    discarding: &mut bool,
    client: &mut Option<String>,
    conversation: &mut Conversation,
) -> Action {
    let oversized = line.len() as u64 > MAX_REQUEST;
    if *discarding || oversized {
        let first = !*discarding;
        *discarding = !line.ends_with(b"\n");
        if first {
            return Action::Reply(error(
                &Value::Null,
                -32600,
                "Request exceeds 1 MiB including newline",
            ));
        }
        return Action::Ignore;
    }
    if line.iter().all(u8::is_ascii_whitespace) {
        return Action::Ignore;
    }
    parse(line, client, conversation)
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
    // A saved rule remains usable after a failed start. Preserve its ID so
    // callers can retry the start without creating a duplicate rule.
    let failed = result.is_err()
        || matches!(&result, Ok(value) if value["saved"] == true && value["state"] == "failed");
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
    conversation: Conversation,
}

impl Session {
    // A syntactically valid call can be rejected before it reaches a worker.
    // Never persist the frame, JSON-RPC ID or the unvalidated arguments.
    async fn rejected(
        &self,
        client: Option<&str>,
        origin: &Origin,
        tool: String,
        reply: Value,
    ) -> Result<Value> {
        let app = self.app.clone();
        let origin = origin.clone();
        let name = client.unwrap_or_default().to_owned();
        tokio::task::spawn_blocking(move || {
            let db = crate::store(&app)?;
            let vault = db.snapshot()?;
            super::trace::reject(
                db,
                &name,
                &origin,
                &tool,
                reply["error"]["message"]
                    .as_str()
                    .unwrap_or("Invalid MCP request"),
                &super::Secrets::new(&vault, &Value::Null),
            )?;
            super::trace::changed(&app);
            Ok(reply)
        })
        .await?
    }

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
        conversation: Conversation::default(),
    };
    let mut client = None;
    let mut jobs = JoinSet::<(String, Value)>::new();
    let mut line = Vec::new();
    let mut drain = false;
    let mut discarding = false;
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
                input.set_limit(MAX_REQUEST + 1);
                if !discarding && line == b"\0\n" {
                    session.close_input();
                    line.clear();
                    drain = true;
                    continue;
                }
                let action = frame(&line, &mut discarding, &mut client, &mut session.conversation);
                let rejected = match &action {
                    Action::Reply(reply) if reply["error"].is_object() && line.len() as u64 <= MAX_REQUEST =>
                        rejected_method(&line),
                    _ => None,
                };
                line.clear();
                match action {
                    Action::Ignore => continue,
                    Action::Cancel(key) => {
                        if let Some(call) = session.pending.get(&key) {
                            call.cancel(&session.app);
                        }
                        continue;
                    }
                    Action::Reply(reply) => match rejected {
                        Some(method) => session.rejected(client.as_deref(), &origin, method.into(), reply).await?,
                        None => reply,
                    },
                    Action::Invoke { id, tool, args, resource } => {
                        let key = id.to_string();
                        let agent = session.app.state::<Agent>();
                        let reply = if session.pending.contains_key(&key) {
                            error(&id, -32600, "Duplicate request ID")
                        } else if session.pending.len() >= 8 {
                            error(&id, -32000, "At most 8 pending requests per connection. Wait for a reply and retry.")
                        } else if let Ok(permit) = agent.workers.clone().try_acquire_owned() {
                            let call = Arc::new(Call::new(generation));
                            session.pending.insert(key.clone(), call.clone());
                            let app = session.app.clone();
                            let name = client.clone().context("Missing client")?;
                            let origin = origin.clone();
                            let conversation = session.conversation.clone();
                            jobs.spawn_blocking(move || {
                                let _permit = permit;
                                let result = super::execute(&app, call, &name, &origin, &conversation, &tool, &args, resource);
                                (key, output(&id, resource, result))
                            });
                            continue;
                        } else {
                            error(&id, -32000, "All 32 server workers are busy. Wait for a reply and retry.")
                        };
                        session.rejected(client.as_deref(), &origin, tool, reply).await?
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

fn rejected_method(line: &[u8]) -> Option<&'static str> {
    let message: Value = serde_json::from_slice(line).ok()?;
    match message["method"].as_str()? {
        "tools/call" => Some("tools/call"),
        "resources/read" => Some("resources/read"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rpc(client: &mut Option<String>, message: Value) -> Action {
        let mut conversation = Conversation::default();
        parse(&message.to_string().into_bytes(), client, &mut conversation)
    }

    #[test]
    fn invalid_invocations_are_classified_without_saving_arguments() {
        for method in ["tools/call", "resources/read"] {
            let raw = json!({"jsonrpc":"2.0","id":1,"method":method,"params":[123]});
            assert_eq!(rejected_method(raw.to_string().as_bytes()), Some(method));
        }
        assert_eq!(rejected_method(br#"{"method":"ping"}"#), None);
        assert_eq!(rejected_method(b"not a request"), None);
    }

    #[test]
    fn a_saved_but_failed_port_forward_is_an_error_with_a_retryable_id() {
        let saved = json!({"saved":true, "id":"rule", "state":"failed", "error":"Could not start"});
        let reply = output(&json!(17), false, Ok(saved.clone()));
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(reply["result"]["content"][0]["text"], saved.to_string());
        let normal = output(&json!(18), false, Ok(json!({"state":"failed"})));
        assert_eq!(normal["result"]["isError"], false);
    }

    #[test]
    fn legacy_handshakes_allow_retries_but_do_not_change_identity() {
        let mut client = None;
        let ping = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        assert!(
            matches!(rpc(&mut client, ping), Action::Reply(v) if v["result"]["tools"].is_array())
        );
        let call =
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_hosts"}});
        assert!(matches!(rpc(&mut client, call), Action::Reply(v) if v["error"]["code"] == -32002));
        let mut init = json!({"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"unknown"}});
        for _ in 0..2 {
            assert!(
                matches!(rpc(&mut client, init.clone()), Action::Reply(v) if v["result"]["protocolVersion"] == "2025-06-18")
            );
        }
        assert_eq!(client.as_deref(), Some(""));
        init["params"]["clientInfo"] = json!({"name":"changed"});
        assert!(matches!(rpc(&mut client, init), Action::Reply(v) if v["error"]["code"] == -32600));
        assert_eq!(client.as_deref(), Some(""));
    }

    #[test]
    fn oversized_frames_report_once_and_resume_at_the_next_complete_line() {
        let mut discarding = false;
        let mut client = None;
        let mut conversation = Conversation::default();
        let bytes = vec![b'x'; MAX_REQUEST as usize + 1];
        assert!(
            matches!(frame(&bytes, &mut discarding, &mut client, &mut conversation), Action::Reply(v) if v["error"]["code"] == -32600)
        );
        assert!(matches!(
            frame(&bytes, &mut discarding, &mut client, &mut conversation),
            Action::Ignore
        ));
        let suffix = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n";
        assert!(matches!(
            frame(suffix, &mut discarding, &mut client, &mut conversation),
            Action::Ignore
        ));
        assert!(client.is_none());
        assert!(
            matches!(frame(suffix, &mut discarding, &mut client, &mut conversation), Action::Reply(v) if v["result"].is_object())
        );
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
