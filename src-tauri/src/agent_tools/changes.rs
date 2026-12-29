//! Proposed changes are inert until approved. Use Vault::edit, never the
//! editor's path importer or device-permission grants, for all MCP writes.
use super::{field, records, strings, unchanged, Action, Active, Plan};
use crate::{
    agent::scrub,
    forward, keys,
    store::{Auth, Credential, Edit, Forward, Host, Identity, Snippet, Vault},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

pub(super) enum Change {
    Host(Box<Host>, Option<Credential>),
    DeleteHost(String),
    Identity(Identity, Credential),
    DeleteIdentity(String),
    Snippet(Snippet),
    DeleteSnippet(String),
    Forward(Forward, bool),
    DeleteForward(String),
}

impl Change {
    fn action(self) -> Action {
        Action::Change(Box::new(self))
    }

    pub(super) fn starts_forward(&self) -> bool {
        matches!(self, Self::Forward(_, true))
    }

    // Do not generate a key or parse client-supplied key material until after
    // approval. Keep expensive key processing outside the database transaction.
    pub(super) fn prepare_keys(&mut self) -> Result<()> {
        if let Self::Identity(i, secret) = self {
            if secret.value.is_empty() {
                let (generated, public) =
                    keys::generate_ed25519(std::mem::take(&mut secret.passphrase))?;
                *secret = generated;
                i.public_key = public;
            } else {
                i.public_key = keys::identity_public_key(secret, &i.public_key)?;
            }
            // Strip untrusted comments before the public key enters the catalog.
            i.public_key = i
                .public_key
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
        }
        Ok(())
    }

    pub(super) fn commit(
        mut self,
        app: &AppHandle,
        approved: &Vault,
        active: &Active<'_>,
    ) -> Result<Value> {
        self.prepare_keys()?;
        ensure!(active(), "Cancelled");
        let store = crate::store(app)?;
        let mut launch = None;
        if let Self::Forward(rule, true) = &self {
            launch = Some(rule.clone());
        }
        let remove_rules = match &self {
            Self::DeleteHost(id) => approved
                .catalog
                .forwards
                .iter()
                .filter(|f| f.host == *id)
                .map(|f| f.id.as_str())
                .collect::<Vec<_>>(),
            Self::DeleteForward(id) => vec![records::forward(approved, id)?.id.as_str()],
            _ => vec![],
        };
        let mut result = Value::Null;
        let catalog = store.update(|v| {
            unchanged(approved, v)?;
            result = self.apply(v)?;
            Ok(())
        })?;
        // Revoke obsolete routes only after a successful commit. An approval
        // rejected because the record changed must not stop somebody's tunnel.
        crate::reconcile_connections(app, &catalog);
        let _ = app.emit("catalog-changed", ());
        // Reconciliation signals cancellation. Wait for the listener to
        // release its port before reporting that a rule was removed.
        for id in remove_rules {
            forward::stop(app, id).context("Rule removed. Its port forward is still stopping.")?;
        }
        if let Some(rule) = launch {
            let attempt = (|| {
                let fresh = store.snapshot()?;
                let mut expected = approved.clone();
                expected.catalog.forwards.push(rule.clone());
                unchanged(&expected, &fresh)?;
                ensure!(active(), "Cancelled");
                forward::start(app, rule.clone(), fresh.login(&rule.host)?)
            })();
            let status = attempt
                .with_context(|| format!("Saved forward {} but could not start it", rule.id))?;
            result = records::forward_info(approved, &rule, Some(&status));
        }
        Ok(result)
    }

    pub(super) fn apply(self, v: &mut Vault) -> Result<Value> {
        match self {
            Self::Host(h, secret) => {
                let id = h.id.clone();
                v.edit(Edit::Host(*h), secret)?;
                Ok(records::host_info(v, v.host(&id)?))
            }
            Self::DeleteHost(id) => {
                let name = v.host(&id)?.name.clone();
                let rules = v
                    .catalog
                    .forwards
                    .iter()
                    .filter(|f| f.host == id)
                    .map(|f| f.id.clone())
                    .collect::<Vec<_>>();
                for rule in rules {
                    v.edit(Edit::Delete(rule), None)?;
                }
                v.edit(Edit::Delete(id), None)?;
                Ok(json!({"removed":name}))
            }
            Self::Identity(i, secret) => {
                let id = i.id.clone();
                v.edit(Edit::Identity(i), Some(secret))?;
                Ok(records::identity_info(v, records::identity(v, &id)?))
            }
            Self::DeleteIdentity(id) => {
                let identity = records::identity(v, &id)?;
                let name = identity.name.clone();
                let users = records::users(v, identity)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                for mut h in users {
                    // Losing a credential never silently enables agent login.
                    h.identity.clear();
                    h.auth = Auth::Pending;
                    v.edit(Edit::Host(h), None)?;
                }
                v.edit(Edit::Delete(id), None)?;
                Ok(json!({"removed":name}))
            }
            Self::Snippet(snippet) => {
                let response = records::snippet_info(&snippet);
                v.edit(Edit::Snippet(snippet), None)?;
                Ok(response)
            }
            Self::DeleteSnippet(id) => {
                let name = records::snippet(v, &id)?.name.clone();
                v.edit(Edit::Delete(id), None)?;
                Ok(json!({"removed":name}))
            }
            Self::Forward(rule, _) => {
                let response = records::forward_info(v, &rule, None);
                v.edit(Edit::Forward(rule), None)?;
                Ok(response)
            }
            Self::DeleteForward(id) => {
                v.edit(Edit::Delete(id.clone()), None)?;
                Ok(json!({"removed":id}))
            }
        }
    }
}

pub(super) fn check_fields(vault: &Vault, args: &Value) -> Result<()> {
    // An incoming password and a public label can be identical even when the
    // vault was initially empty. Check all proposed catalog fields before
    // the first edit, including individual tags and their joined display.
    let safe = |text: &str| crate::agent::safe_field(vault, args, text);
    let single_line = |s: &str| !s.contains(['\n', '\t', '\u{2028}', '\u{2029}']);
    for key in ["name", "group", "username", "proxy_command"] {
        ensure!(single_line(field(args, key)), "Use a single line for {key}");
    }
    for key in [
        "name",
        "group",
        "address",
        "username",
        "comment",
        "proxy_command",
        "code",
        "public_key",
        "target_host",
    ] {
        if let Some(value) = args[key].as_str() {
            ensure!(safe(value), "Credentials are not allowed in public fields");
        }
    }
    let tags = strings(args, "tags").map(str::trim).collect::<Vec<_>>();
    ensure!(
        tags.iter().all(|tag| single_line(tag)),
        "Use a single line for each tag"
    );
    ensure!(
        tags.iter().all(|tag| safe(tag)) && safe(&tags.join(", ")),
        "Credentials are not allowed in tags"
    );
    Ok(())
}

fn assign(args: &Value, key: &str, dest: &mut String) {
    if let Some(value) = args[key].as_str() {
        *dest = value.into();
    }
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

pub(super) fn host(vault: &Vault, tool: &str, args: &Value) -> Result<Plan> {
    let before = if tool == "add_host" {
        None
    } else {
        Some(records::host(vault, field(args, "host"))?)
    };
    if let Some(h) = before.filter(|_| tool == "remove_host") {
        let rules = vault
            .catalog
            .forwards
            .iter()
            .filter(|f| f.host == h.id)
            .map(forward_label)
            .collect::<Vec<_>>();
        let detail = if rules.is_empty() {
            "Delete the server and any private login".into()
        } else {
            format!(
                "Delete the server, its private login and these forwards:\n{}",
                rules.join("\n")
            )
        };
        return Plan::new(
            vault,
            Change::DeleteHost(h.id.clone()).action(),
            &[h],
            format!("Remove server {}", h.name),
            detail,
            false,
        );
    }
    let mut h = before.cloned().unwrap_or_else(|| Host {
        id: id(),
        port: 22,
        auth: Auth::Pending,
        ..Host::default()
    });
    assign(args, "address", &mut h.address);
    assign(args, "name", &mut h.name);
    assign(args, "username", &mut h.username);
    assign(args, "group", &mut h.group);
    assign(args, "comment", &mut h.comment);
    assign(args, "proxy_command", &mut h.proxy);
    if let Some(port) = args["port"].as_u64() {
        h.port = port as u16;
    }
    ensure!(records::valid_endpoint(&h.address), "Invalid address");
    ensure!(
        !h.proxy.contains(['\n', '\r']),
        "ProxyCommand must be on one line"
    );
    if h.name.trim().is_empty() {
        h.name.clone_from(&h.address);
    }
    if args.get("tags").is_some() {
        let tags = strings(args, "tags").map(str::trim).collect::<Vec<_>>();
        ensure!(
            tags.iter()
                .all(|tag| !tag.is_empty() && !tag.contains([',', '，'])),
            "Supply each tag as a separate string"
        );
        h.tags = tags.join(", ");
    }
    let auth_fields = ["identity", "password", "auth"]
        .iter()
        .filter(|k| args.get(**k).is_some())
        .count();
    ensure!(
        auth_fields <= 1,
        "Choose only one of identity, password, or auth=none"
    );
    let mut secret = None;
    if let Some(name) = args["identity"].as_str() {
        let i = records::identity(vault, name)?;
        h.auth = Auth::Identity;
        h.identity.clone_from(&i.id);
    } else if let Some(password) = args["password"].as_str() {
        ensure!(!password.is_empty(), "A password cannot be empty");
        h.auth = Auth::Password;
        h.identity.clear();
        secret = Some(Credential {
            value: password.into(),
            passphrase: String::new(),
        });
    } else if args["auth"] == "none" {
        h.auth = Auth::None;
        h.identity.clear();
    }
    if h.username.trim().is_empty() && h.auth != Auth::Auto {
        h.username = "root".into();
    }
    let redirect = before.is_some_and(|old| {
        old.address != h.address || old.port != h.port || old.username != h.username
    });
    let proxy = args.get("proxy_command").is_some();
    let force = redirect || proxy || auth_fields > 0;
    let mut detail = records::host_info(vault, &h);
    if secret.is_some() {
        detail["replaceLoginSecret"] = json!(true);
    }
    if proxy && !h.proxy.is_empty() {
        detail["requiresLocalProxyApproval"] = json!(true);
    }
    if redirect && auth_fields == 0 && !matches!(h.auth, Auth::None | Auth::Pending) {
        detail["keepExistingLoginForNewTarget"] = json!(true);
    }
    let summary = match before {
        Some(old) => format!("Change server {}", old.name),
        None => format!("Add server {}", h.name),
    };
    let display = before.unwrap_or(&h);
    Plan::new(
        vault,
        Change::Host(Box::new(h.clone()), secret).action(),
        &[display],
        summary,
        serde_json::to_string_pretty(&detail)?,
        force,
    )
}

pub(super) fn identity(vault: &Vault, tool: &str, args: &Value) -> Result<Plan> {
    if tool == "remove_identity" {
        let i = records::identity(vault, field(args, "identity"))?;
        let mut users = records::users(vault, i);
        let linked = users.len();
        if i.automatic {
            users.extend(vault.catalog.hosts.iter().filter(|h| h.auth == Auth::Auto));
        }
        let detail = if users.len() > linked {
            "Linked servers will need login setup. Automatic login will no longer try this identity."
        } else if users.is_empty() {
            "No servers use this identity"
        } else {
            "These servers will need login setup"
        };
        return Plan::new(
            vault,
            Change::DeleteIdentity(i.id.clone()).action(),
            &users,
            format!("Remove SSH identity {}", i.name),
            detail,
            false,
        );
    }
    let generate = args["generate"] == true;
    let name = field(args, "name");
    ensure!(!name.trim().is_empty(), "An identity name is required");
    let key = field(args, "private_key").trim();
    if generate {
        ensure!(
            args.get("private_key").is_none() && args.get("public_key").is_none(),
            "Generated keys take no key input"
        );
    } else {
        ensure!(
            key.starts_with("-----BEGIN ")
                && key.contains("PRIVATE KEY-----")
                && key.len() <= 1024 * 1024,
            "Paste a private key or set generate=true. File paths are not accepted."
        );
    }
    let secret = Credential {
        value: if generate {
            String::new()
        } else {
            format!("{key}\n")
        },
        passphrase: field(args, "passphrase").into(),
    };
    let identity = Identity {
        id: id(),
        name: name.into(),
        group: field(args, "group").into(),
        auth: Auth::Key,
        public_key: field(args, "public_key").into(),
        ..Identity::default()
    };
    let source = if generate {
        "Generate a new Ed25519 key"
    } else {
        "Import a private key supplied by the client"
    };
    let detail = format!("{source}\nGroup: {}", identity.group);
    Plan::new(
        vault,
        Change::Identity(identity, secret).action(),
        &[],
        format!("Add SSH identity {name}"),
        detail,
        false,
    )
}

pub(super) fn snippet(vault: &Vault, tool: &str, args: &Value) -> Result<Plan> {
    let mut snippet = if tool == "add_snippet" {
        Snippet {
            id: id(),
            ..Snippet::default()
        }
    } else {
        records::snippet(vault, field(args, "snippet"))?.clone()
    };
    let hosts = vault
        .catalog
        .hosts
        .iter()
        .filter(|h| h.startup == snippet.id)
        .collect::<Vec<_>>();
    if tool == "remove_snippet" {
        return Plan::new(
            vault,
            Change::DeleteSnippet(snippet.id).action(),
            &hosts,
            format!("Remove snippet {}", snippet.name),
            snippet.code,
            false,
        );
    }
    assign(args, "name", &mut snippet.name);
    assign(args, "code", &mut snippet.code);
    assign(args, "group", &mut snippet.group);
    assign(args, "comment", &mut snippet.comment);
    ensure!(
        !snippet.name.trim().is_empty() && !snippet.code.trim().is_empty(),
        "A name and snippet code are required"
    );
    ensure!(
        scrub(vault, snippet.code.clone()) == snippet.code,
        "A snippet containing a stored credential cannot be approved"
    );
    let label = if !hosts.is_empty() {
        "Change automatic startup snippet"
    } else if tool == "add_snippet" {
        "Save snippet"
    } else {
        "Change snippet"
    };
    let summary = format!("{label} {}", snippet.name);
    let detail = format!(
        "Group: {}\nComment: {}\n\n{}",
        snippet.group, snippet.comment, snippet.code
    );
    Plan::new(
        vault,
        Change::Snippet(snippet).action(),
        &hosts,
        summary,
        detail,
        !hosts.is_empty(),
    )
}

fn forward_label(rule: &Forward) -> String {
    let (listen, from) = if rule.remote {
        ("server", "this computer")
    } else {
        ("this computer", "server")
    };
    format!(
        "{listen} 127.0.0.1:{} → {}:{} (from {from})",
        rule.listen, rule.destination, rule.port
    )
}

pub(super) fn port_forward(vault: &Vault, tool: &str, args: &Value) -> Result<Plan> {
    if tool == "add_port_forward" {
        let h = records::host(vault, field(args, "host"))?;
        let destination = field(args, "target_host");
        ensure!(records::valid_endpoint(destination), "Invalid target_host");
        let mut rule = Forward {
            id: id(),
            name: String::new(),
            host: h.id.clone(),
            remote: args["direction"] == "remote",
            listen: args["bind_port"].as_u64().context("Missing bind_port")? as u16,
            destination: destination.into(),
            port: args["target_port"]
                .as_u64()
                .context("Missing target_port")? as u16,
        };
        let start = args["start"] == true;
        let summary = if start {
            "Save and start port forward"
        } else {
            "Save port forward"
        };
        let force = rule.remote;
        let detail = forward_label(&rule);
        rule.name = format!(
            "{}:{} → {}:{}",
            h.name, rule.listen, rule.destination, rule.port
        );
        return Plan::new(
            vault,
            Change::Forward(rule, start).action(),
            &[h],
            summary,
            detail,
            force,
        );
    }
    let rule = records::forward(vault, field(args, "forward"))?;
    let h = vault.host(&rule.host)?;
    let id = rule.id.clone();
    let (action, summary, force) = match tool {
        "start_port_forward" => (
            Action::Switch { id, start: true },
            "Start port forward",
            rule.remote,
        ),
        "stop_port_forward" => (
            Action::Switch { id, start: false },
            "Stop port forward",
            false,
        ),
        "remove_port_forward" => (
            Change::DeleteForward(id).action(),
            "Stop and delete port forward",
            false,
        ),
        _ => bail!("Unknown port forward action"),
    };
    Plan::new(vault, action, &[h], summary, forward_label(rule), force)
}
