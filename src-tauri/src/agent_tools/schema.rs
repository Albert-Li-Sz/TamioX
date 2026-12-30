//! Normalize legacy shorthand before checking the schema published by tools/list.
//! A misspelled selector or an out-of-range port must never change the target.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub(super) const SCRIPT_LIMIT: usize = 1024 * 1024;

fn definitions() -> &'static [Value] {
    static DEFINITIONS: OnceLock<Vec<Value>> = OnceLock::new();
    DEFINITIONS.get_or_init(|| {
        let string = json!({"type":"string"});
        let strings = json!({"type":"array", "items":string});
        let boolean = json!({"type":"boolean"});
        let port = json!({"type":"integer","minimum":1,"maximum":65535});
        let bind = json!({"type":"integer","minimum":0,"maximum":65535,
            "description":"Loopback listen port. Zero requests a free port."});
        let host = json!({"type":"string","description":"Unique server ID, name, or address."});
        let hosts = json!({"type":"array","items":host});
        let targets = json!({
            "type":"object","additionalProperties":false,
            "description":"Combine hosts, group, tag, or all to select a union of servers. Each runs once.",
            "properties":{"hosts":hosts,"group":string,"tag":string,"all":boolean}
        });
        let protocol = json!({
            "type":"string",
            "enum":["ssh","telnet","serial","vnc","rdp","ftp","smb","webdav","nfs"],
            "default":"ssh",
            "description":"Default route used when opening a terminal or Files workspace. SSH includes SFTP."
        });
        let protocols = json!({
            "type":"array",
            "items":protocol.clone(),
            "description":"Enabled connection capabilities. The default route is included automatically."
        });
        let mut host_fields = json!({
            "address":string,"port":port,"username":string,"name":string,
            "group":string,"tags":strings,"comment":string,
            "protocol":protocol,"protocols":protocols,
            "identity":{"type":"string","description":"ID or name of a saved identity."},
            "password":{"type":"string","writeOnly":true,"description":"Server-specific password. Never returned."},
            "auth":{"type":"string","enum":["none"],"description":"Use only for servers that require no credentials."},
            "proxy_command":{"type":"string","description":"SSH ProxyCommand with %h and %p. A local user must authorize it in TamioX before use. Empty disables it."}
        });
        let script = json!({"type":"string","description":"Up to 1 MiB of UTF-8 after converting CRLF to LF. Blank snippets are drafts and cannot run."});
        let mut snippet = json!({"name":string,"code":script,"group":string,"comment":string});
        let extended = json!({"type":"boolean","default":false,"description":"Use exact KiB × 1024 memory conversions and unrounded samples. Includes an explanation when metrics are unavailable."});
        let execution = json!({
            "targets":targets,
            "sudo":{"type":"boolean","default":false,"description":"Use sudo -n. Never prompt for a password."},
            "concurrency":{"type":"integer","default":8,"description":"Clamped to 1–32 workers before approval."},
            "timeout":{"type":"integer","minimum":1,"maximum":86400,"default":300,"description":"Command deadline in seconds per server."}
        });
        let mut tools = Vec::new();
        let mut add = |name:&str, description:&str, mut properties:Value, required:&[&str], read:bool| {
            properties["task"] = json!({"type":"string","description":"Short goal for the activity log. Reuse this task across steps of the same operation."});
            tools.push(json!({
                "name":name,"description":description,
                "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},
                "annotations":{"readOnlyHint":read,"destructiveHint":name.starts_with("remove_")}
            }));
        };
        add("list_hosts", "List saved servers without secrets. Query, group and tag filters are combined. Set include_username to search usernames too.", json!({"query":string,"group":string,"tag":string,"include_username":boolean}), &[], true);
        add("get_host", "Read a server and its current monitor sample. Missing status is null. Legacy memory values use KB × 1000. Set extended for exact metrics and diagnostic hints.", json!({"host":host,"extended":extended}), &["host"], true);
        add("get_metrics", "Read monitor samples by name or ID for duplicate names. Omit hosts for all servers. Missing samples are null. Legacy memory values use KB × 1000. Set extended for exact metrics and diagnostic hints.", json!({"hosts":hosts,"extended":extended}), &[], true);
        add("export_ssh_config", "Export ssh_config Host blocks without credentials. Omit hosts for all servers.", json!({"hosts":hosts}), &[], true);
        let mut command = execution.clone();
        command["command"] = script.clone();
        add("run_command", "Run one shell command over verified SSH. Returns the last 1,000,000 output bytes per host (32,000,000 total), exit code and timing. Legacy top-level selectors are accepted instead of targets.", command, &["targets","command"], false);
        let mut run_snippet = execution;
        run_snippet["snippet"] = json!({"type":"string","description":"Saved snippet ID or name."});
        add("run_snippet", "Run a saved snippet over verified SSH with the same options as run_command.", run_snippet, &["targets","snippet"], false);
        add("add_host", "Save a server. Defaults to root on port 22. Choose one of identity, password or auth=none. Otherwise login needs setup.", host_fields.clone(), &["address"], false);
        host_fields["host"] = host.clone();
        add("update_host", "Change only supplied fields of one server.", host_fields, &["host"], false);
        add("remove_host", "Delete a server and stop its port forwards. Their saved rules remain available for reassignment.", json!({"host":host}), &["host"], false);
        add("list_identities", "List shared identities, public keys and the servers using them.", json!({}), &[], true);
        add("add_identity", "Create an Ed25519 identity with generate=true, or supply private_key as text. Returns public material only.", json!({
            "name":string,"group":string,"generate":boolean,
            "private_key":{"type":"string","writeOnly":true,"description":"Pasted private key text only. Paths are never opened."},
            "public_key":string,"passphrase":{"type":"string","writeOnly":true}
        }), &["name"], false);
        add("remove_identity", "Delete an identity. Disconnecting linked servers requires separate approval. They will need login setup.", json!({"identity":string}), &["identity"], false);
        add("list_snippets", "List saved snippets, including code, optionally filtered by query.", json!({"query":string}), &[], true);
        add("add_snippet", "Save a snippet.", snippet.clone(), &["name","code"], false);
        snippet["snippet"] = string.clone();
        add("update_snippet", "Change only supplied fields of a saved snippet by ID or name.", snippet, &["snippet"], false);
        add("remove_snippet", "Delete a snippet and detach it from startup commands.", json!({"snippet":string}), &["snippet"], false);
        add("list_port_forwards", "List saved loopback forwarding rules. configuredBindPort is the saved port. bindPort is the actual port while running. A missing host needs reassignment.", json!({}), &[], true);
        add("add_port_forward", "Save a local or remote forward. Local reaches the destination from the server. Remote reaches it from this computer. With start=true, check state and error. If saved, retry by ID with start_port_forward.", json!({
            "host":host,"direction":{"type":"string","enum":["local","remote"],"default":"local"},
            "bind_port":bind,"target_host":string,"target_port":port,"start":boolean
        }), &["host","bind_port","target_host","target_port"], false);
        for (name, description) in [
            ("start_port_forward", "Start a saved port forward by ID."),
            ("stop_port_forward", "Stop a running port forward by ID."),
            ("remove_port_forward", "Stop and delete a saved port forward by ID."),
        ] {
            add(name, description, json!({"forward":string}), &["forward"], false);
        }
        add("get_activity", "Read recent activity by task, newest first. Filtering by host includes steps and outputs from other servers in the same task. Retains up to 5000 tasks, 100 steps per task, subject to a 16 MiB history limit.", json!({"host":host,"limit":{"type":"integer","minimum":0,"maximum":5000,"default":50}}), &[], true);
        add("get_audit", "Read bounded, redacted MCP audit records for an auditor. Conversation filters keep one review thread together. Outputs are omitted unless include_output=true.", json!({
            "conversation_id":{"type":"string","description":"Exact conversation ID from the MCP initialize metadata."},
            "conversation_title":{"type":"string","description":"Exact conversation title from the MCP initialize metadata."},
            "limit":{"type":"integer","minimum":1,"maximum":500,"default":50},
            "include_output":{"type":"boolean","default":false}
        }), &[], true);
        add("log_activity", "Report work done outside TamioX. Include what changed and why. Never include secrets.", json!({"hosts":hosts,"summary":string,"details":string,"commands":strings}), &["hosts","summary"], false);
        tools
    })
}

pub(super) fn tools() -> Value {
    json!({"tools":definitions()})
}

pub(super) fn validate(tool: &str, args: &Value) -> Result<Value> {
    let definition = definitions()
        .iter()
        .find(|item| item["name"] == tool)
        .context("Unknown tool")?;
    let mut args = args.clone();
    if matches!(tool, "run_command" | "run_snippet") {
        let fields = args.as_object_mut().context("Expected an object")?;
        let mut selectors = serde_json::Map::new();
        for key in ["host", "hosts", "tag", "group", "all"] {
            if let Some(value) = fields.remove(key) {
                selectors.insert(key.into(), value);
            }
        }
        if !selectors.is_empty() {
            ensure!(
                !fields.contains_key("targets"),
                "Use either targets or top-level selectors"
            );
            fields.insert("targets".into(), Value::Object(selectors));
        }
        if let Some(targets) = fields.get_mut("targets").and_then(Value::as_object_mut) {
            if let Some(host) = targets.remove("host") {
                // Both aliases may be present. Neither may be silently discarded.
                let mut hosts = targets.remove("hosts").map(as_list).unwrap_or_default();
                hosts.extend(as_list(host));
                targets.insert("hosts".into(), Value::Array(hosts));
            }
        }
    }
    check(&mut args, &definition["inputSchema"], "arguments")?;
    Ok(args)
}

fn as_list(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items,
        item => vec![item],
    }
}

fn check(value: &mut Value, schema: &Value, field: &str) -> Result<()> {
    let valid = match schema["type"].as_str() {
        Some("object") => {
            let properties = &schema["properties"];
            if let Some(required) = schema["required"].as_array() {
                for key in required.iter().filter_map(Value::as_str) {
                    ensure!(value.get(key).is_some(), "Missing {key}");
                }
            }
            for (key, argument) in value.as_object_mut().context("Expected an object")? {
                let sub_schema = properties
                    .get(key)
                    .context("Unsupported argument. Check tools/list.")?;
                check(argument, sub_schema, key)?;
            }
            true
        }
        Some("integer") => {
            let n = value
                .as_i64()
                .or_else(|| value.as_str()?.parse::<i64>().ok())
                .with_context(|| format!("Expected an integer for {field}"))?;
            let n = if field == "concurrency" {
                n.clamp(1, 32)
            } else {
                n
            };
            *value = json!(n);
            n >= schema["minimum"].as_i64().unwrap_or(0)
                && n <= schema["maximum"].as_i64().unwrap_or(i64::MAX)
        }
        Some("boolean") => value.is_boolean(),
        Some("array") => {
            if value.is_string() {
                *value = Value::Array(vec![value.take()]);
            }
            for item in value.as_array_mut().context("Expected an array")? {
                check(item, &schema["items"], field)?;
            }
            true
        }
        Some("string") => {
            if matches!(
                field,
                "command" | "code" | "commands" | "comment" | "details"
            ) {
                if let Some(text) = value.as_str().filter(|s| s.contains("\r\n")) {
                    *value = Value::String(text.replace("\r\n", "\n"));
                }
            }
            let text = value.as_str().context("Expected a string")?;
            if schema["writeOnly"] == true {
                ensure!(!text.contains('\0'), "Invalid credential");
            } else {
                ensure!(
                    crate::agent::readable(text),
                    "Unsupported control character in {field}"
                );
            }
            schema["enum"]
                .as_array()
                .is_none_or(|variants| variants.contains(value))
        }
        _ => bail!("Invalid tool schema"),
    };
    ensure!(valid, "Invalid {field}. Check tools/list.");
    Ok(())
}
