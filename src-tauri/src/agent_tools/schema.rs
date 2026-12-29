//! The exact same definitions drive tools/list and the runtime argument checks.
//! A misspelled selector or an out-of-range port must never change the target.
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::sync::OnceLock;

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
        let mut host_fields = json!({
            "address":string,"port":port,"username":string,"name":string,
            "group":string,"tags":strings,"comment":string,
            "identity":{"type":"string","description":"ID or name of a saved identity."},
            "password":{"type":"string","writeOnly":true,"description":"Server-specific password. Never returned."},
            "auth":{"type":"string","enum":["none"],"description":"Use only for servers that require no credentials."},
            "proxy_command":{"type":"string","description":"SSH ProxyCommand with %h and %p. A local user must authorize it in TamioX before use. Empty disables it."}
        });
        let mut snippet = json!({"name":string,"code":string,"group":string,"comment":string});
        let execution = json!({
            "targets":targets,
            "sudo":{"type":"boolean","default":false,"description":"Use sudo -n. Never prompt for a password."},
            "concurrency":{"type":"integer","minimum":1,"maximum":32,"default":8},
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
        add("list_hosts", "List saved servers without secrets. Query, group and tag filters are combined.", json!({"query":string,"group":string,"tag":string}), &[], true);
        add("get_host", "Read a server and its current monitor sample. If unavailable, status is null and statusHint explains why.", json!({"host":host}), &["host"], true);
        add("get_metrics", "Read CPU, memory, swap, load, disk, network and OS data. Omit hosts for all servers. Disabling live status permits only open monitors. An unavailable reading has statusHint.", json!({"hosts":hosts}), &[], true);
        add("export_ssh_config", "Export ssh_config Host blocks without credentials. Omit hosts for all servers.", json!({"hosts":hosts}), &[], true);
        let mut command = execution.clone();
        command["command"] = string.clone();
        add("run_command", "Run one shell command over verified SSH. Returns output, exit code and timing per server.", command, &["targets","command"], false);
        let mut run_snippet = execution;
        run_snippet["snippet"] = json!({"type":"string","description":"Saved snippet ID or name."});
        add("run_snippet", "Run a saved snippet over verified SSH with the same options as run_command.", run_snippet, &["targets","snippet"], false);
        add("add_host", "Save a server. Defaults to root on port 22. Choose one of identity, password or auth=none. Otherwise login needs setup.", host_fields.clone(), &["address"], false);
        host_fields["host"] = host.clone();
        add("update_host", "Change only supplied fields of one server.", host_fields, &["host"], false);
        add("remove_host", "Delete a server and its forwarding rules, stopping running forwards.", json!({"host":host}), &["host"], false);
        add("list_identities", "List shared identities, public keys and the servers using them.", json!({}), &[], true);
        add("add_identity", "Create an Ed25519 identity with generate=true, or supply private_key as text. Returns public material only.", json!({
            "name":string,"group":string,"generate":boolean,
            "private_key":{"type":"string","writeOnly":true,"description":"Pasted private key text only. Paths are never opened."},
            "public_key":string,"passphrase":{"type":"string","writeOnly":true}
        }), &["name"], false);
        add("remove_identity", "Delete an identity. Affected servers will need login setup.", json!({"identity":string}), &["identity"], false);
        add("list_snippets", "List saved snippets, including code, optionally filtered by query.", json!({"query":string}), &[], true);
        add("add_snippet", "Save a snippet.", snippet.clone(), &["name","code"], false);
        snippet["snippet"] = string.clone();
        add("update_snippet", "Change only supplied fields of a saved snippet by ID or name.", snippet, &["snippet"], false);
        add("remove_snippet", "Delete a snippet and detach it from startup commands.", json!({"snippet":string}), &["snippet"], false);
        add("list_port_forwards", "List saved loopback forwarding rules and their running state.", json!({}), &[], true);
        add("add_port_forward", "Save a local or remote forward. Local reaches the destination from the server. Remote reaches it from this computer.", json!({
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
        add("get_activity", "Read recent activity by task, newest first. Omit host for all servers.", json!({"host":host,"limit":{"type":"integer","minimum":0,"maximum":5000,"default":50}}), &[], true);
        add("log_activity", "Report work done outside TamioX. Include what changed and why. Never include secrets.", json!({"hosts":hosts,"summary":string,"details":string,"commands":strings}), &["hosts","summary"], false);
        tools
    })
}

pub(super) fn tools() -> Value {
    json!({"tools":definitions()})
}

pub(super) fn validate(tool: &str, args: &Value) -> Result<()> {
    let definition = definitions()
        .iter()
        .find(|item| item["name"] == tool)
        .context("Unknown tool")?;
    check(args, &definition["inputSchema"], "arguments")
}

fn check(value: &Value, schema: &Value, field: &str) -> Result<()> {
    let valid = match schema["type"].as_str() {
        Some("object") => {
            let properties = &schema["properties"];
            if let Some(required) = schema["required"].as_array() {
                for key in required.iter().filter_map(Value::as_str) {
                    ensure!(value.get(key).is_some(), "Missing {key}");
                }
            }
            for (key, argument) in value.as_object().context("Expected an object")? {
                let sub_schema = properties
                    .get(key)
                    .context("Unsupported argument. Check tools/list.")?;
                check(argument, sub_schema, key)?;
            }
            true
        }
        Some("integer") => value.as_u64().is_some_and(|n| {
            n >= schema["minimum"].as_u64().unwrap_or(0)
                && n <= schema["maximum"].as_u64().unwrap_or(u64::MAX)
        }),
        Some("boolean") => value.is_boolean(),
        Some("array") => {
            for item in value.as_array().context("Expected an array")? {
                check(item, &schema["items"], field)?;
            }
            true
        }
        Some("string") => {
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
