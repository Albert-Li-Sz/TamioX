//! Resolve references once before approval. Responses are constructed field by
//! field so a future addition to the desktop catalog stays private by default.
use super::{field, strings};
use crate::{
    agent::scrub,
    forward::{Stage, Status},
    keys,
    store::{Auth, Forward, Host, Identity, Snippet, Vault},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    time::{Duration, UNIX_EPOCH},
};

pub(super) fn timestamp(ms: u64) -> Option<String> {
    // RFC 3339 cannot represent years beyond 9999, including malformed imports.
    if !(1..=253_402_300_799_999).contains(&ms) {
        return None;
    }
    UNIX_EPOCH
        .checked_add(Duration::from_millis(ms))
        .map(|date| plist::Date::from(date).to_xml_format())
}

fn equal(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

fn resolve<'a, T>(
    items: &'a [T],
    reference: &str,
    kind: &str,
    id: impl Fn(&T) -> &str,
    named: impl Fn(&T) -> bool,
) -> Result<&'a T> {
    ensure!(!reference.trim().is_empty(), "Specify a {kind} ID or name");
    if let Some(record) = items
        .iter()
        .find(|item| id(item).eq_ignore_ascii_case(reference))
    {
        return Ok(record);
    }
    let mut matches = items.iter().filter(|item| named(item));
    let found = matches
        .next()
        .with_context(|| format!("No matching {kind}"))?;
    ensure!(
        matches.next().is_none(),
        "More than one {kind} matches. Use its ID."
    );
    Ok(found)
}

pub(super) fn host<'a>(vault: &'a Vault, name: &str) -> Result<&'a Host> {
    let exact = vault.catalog.hosts.iter().any(|h| h.address == name);
    resolve(
        &vault.catalog.hosts,
        name,
        "server",
        |h| &h.id,
        |h| equal(&h.name, name) || h.address == name || (!exact && equal(&h.address, name)),
    )
}

pub(super) fn identity<'a>(vault: &'a Vault, name: &str) -> Result<&'a Identity> {
    resolve(
        &vault.catalog.identities,
        name,
        "identity",
        |i| &i.id,
        |i| equal(&i.name, name),
    )
}

pub(super) fn snippet<'a>(vault: &'a Vault, name: &str) -> Result<&'a Snippet> {
    resolve(
        &vault.catalog.snippets,
        name,
        "snippet",
        |s| &s.id,
        |s| equal(&s.name, name),
    )
}

pub(super) fn forward<'a>(vault: &'a Vault, id: &str) -> Result<&'a Forward> {
    vault
        .catalog
        .forwards
        .iter()
        .find(|f| f.id.eq_ignore_ascii_case(id))
        .context("No matching port forward")
}

fn tags(h: &Host) -> impl Iterator<Item = &str> {
    h.tags
        .split([',', '，'])
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn has_tag(h: &Host, tag: &str) -> bool {
    tags(h).any(|v| equal(v, tag))
}

pub(super) fn targets<'a>(vault: &'a Vault, spec: &Value) -> Result<Vec<&'a Host>> {
    let mut result = Vec::new();
    let servers = &vault.catalog.hosts;
    if spec["all"] == true {
        result.extend(servers);
    }
    for name in strings(spec, "hosts") {
        result.push(host(vault, name)?);
    }
    let group = field(spec, "group");
    if !group.is_empty() {
        result.extend(servers.iter().filter(|h| equal(&h.group, group)));
    }
    let tag = field(spec, "tag");
    if !tag.is_empty() {
        result.extend(servers.iter().filter(|h| has_tag(h, tag)));
    }
    let mut seen = HashSet::new();
    result.retain(|h| seen.insert(h.id.as_str()));
    ensure!(
        !result.is_empty(),
        "Select servers by hosts, group, tag or all=true."
    );
    Ok(result)
}

pub(super) fn optional_hosts<'a>(vault: &'a Vault, args: &Value) -> Result<Vec<&'a Host>> {
    if strings(args, "hosts").next().is_some() {
        targets(vault, args)
    } else {
        Ok(vault.catalog.hosts.iter().collect())
    }
}

fn matches_query(vault: &Vault, query: &str, fields: &[&str]) -> bool {
    // Search the redacted text, too. Otherwise repeated searches could reveal
    // a concealed password one prefix at a time.
    query.is_empty()
        || fields
            .iter()
            .any(|s| scrub(vault, (*s).into()).to_lowercase().contains(query))
}

pub(super) fn matching_hosts<'a>(vault: &'a Vault, args: &Value) -> Vec<&'a Host> {
    let query = field(args, "query").to_lowercase();
    let group = field(args, "group");
    let tag = field(args, "tag");
    vault
        .catalog
        .hosts
        .iter()
        .filter(|h| {
            (group.is_empty() || equal(&h.group, group))
                && (tag.is_empty() || has_tag(h, tag))
                && matches_query(
                    vault,
                    &query,
                    &[
                        &h.address,
                        &h.port.to_string(),
                        if args["include_username"] == true {
                            &h.username
                        } else {
                            ""
                        },
                        &h.name,
                        &h.group,
                        &h.banner,
                        &h.comment,
                        &h.tags,
                        &h.proxy,
                    ],
                )
        })
        .collect()
}

pub(super) fn matching_snippets(vault: &Vault, query: &str) -> Value {
    let query = query.to_lowercase();
    Value::Array(
        vault
            .catalog
            .snippets
            .iter()
            .filter(|s| matches_query(vault, &query, &[&s.name, &s.group, &s.code, &s.comment]))
            .map(snippet_info)
            .collect(),
    )
}

pub(super) fn snippet_info(s: &Snippet) -> Value {
    json!({"id":s.id,"name":s.name,"code":s.code,"group":s.group,"comment":s.comment})
}

fn auth_name(auth: &Auth) -> &'static str {
    match auth {
        Auth::Agent => "agent",
        Auth::Auto => "auto",
        Auth::Key => "key",
        Auth::Password => "password",
        Auth::None => "none",
        Auth::Pending | Auth::Identity => "missing",
    }
}

fn public_key(i: &Identity) -> Option<String> {
    // An imported comment may contain a personal identifier or a secret.
    let material = if i.public_key.is_empty() && i.auth == Auth::Agent {
        &i.agent_key
    } else {
        &i.public_key
    };
    if material.is_empty() {
        return None;
    }
    keys::validate_public_key(material).ok().map(|text| {
        text.split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn key_type(key: &str) -> Option<&'static str> {
    match key.split_whitespace().next()? {
        "ssh-ed25519" => Some("ed25519"),
        "ssh-rsa" => Some("rsa"),
        "ssh-dss" => Some("dsa"),
        prefix if prefix == "ecdsa" || prefix.starts_with("ecdsa-") => Some("ecdsa"),
        _ => None,
    }
}

pub(super) fn users<'a>(vault: &'a Vault, i: &Identity) -> Vec<&'a Host> {
    vault
        .catalog
        .hosts
        .iter()
        .filter(|h| h.auth == Auth::Identity && h.identity == i.id)
        .collect()
}

pub(super) fn identity_info(vault: &Vault, i: &Identity) -> Value {
    let public = public_key(i);
    let kind = public.as_deref().and_then(key_type).or_else(|| {
        keys::key_algorithm(vault, &i.id)
            .as_deref()
            .and_then(key_type)
    });
    let used_by = users(vault, i).iter().map(|h| &h.name).collect::<Vec<_>>();
    json!({"id":i.id,"name":i.name,"group":i.group,"kind":auth_name(&i.auth),
        "keyType":kind,"publicKey":public,"usedBy":used_by})
}

fn shared_identity<'a>(vault: &'a Vault, h: &Host) -> Option<&'a Identity> {
    if h.auth != Auth::Identity {
        return None;
    }
    vault.catalog.identities.iter().find(|i| i.id == h.identity)
}

pub(super) fn username<'a>(vault: &'a Vault, h: &'a Host) -> &'a str {
    if !h.username.is_empty() || h.auth == Auth::Auto {
        return &h.username;
    }
    shared_identity(vault, h)
        .map(|i| i.username.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("root")
}

pub(super) fn host_info(vault: &Vault, h: &Host) -> Value {
    let identity = shared_identity(vault, h);
    let auth = identity.map(|i| &i.auth).unwrap_or(&h.auth);
    let kind = if matches!(auth, Auth::Key | Auth::Agent) {
        let id = identity.map_or(&h.id, |i| &i.id);
        keys::key_algorithm(vault, id).as_deref().and_then(key_type)
    } else {
        None
    };
    json!({
        "id":h.id,"name":h.name,"address":h.address,"port":h.port,
        "protocol":h.protocol,"protocols":h.enabled_protocols(),"preset":h.preset,
        "connections":h.connections.iter().map(|connection| json!({
            "protocol":connection.protocol,
            "port":connection.port,
            "folder":connection.folder,
            "username":connection.username,
            "auth":connection.auth.as_ref().map(auth_name),
            "identity":connection.identity,
            "device":connection.device,
            "baudRate":connection.baud_rate,
            "dataBits":connection.data_bits,
            "parity":connection.parity,
            "stopBits":connection.stop_bits,
            "flowControl":connection.flow_control,
            "workgroup":connection.workgroup,
        })).collect::<Vec<_>>(),
        "username":username(vault,h),"group":h.group,"tags":tags(h).collect::<Vec<_>>(),"comment":h.comment,
        "auth":auth_name(auth),"identity":identity.map(|i| &i.name),
        "keyType":kind,
        "lastConnected":timestamp(h.last_used),"proxyCommand":h.proxy
    })
}

pub(super) fn forward_info(vault: &Vault, f: &Forward, status: Option<&Status>) -> Value {
    let active = status.is_some_and(|s| s.state == Stage::Running);
    let port = status
        .and_then(|s| s.port)
        .filter(|_| active)
        .unwrap_or(f.listen);
    json!({
        "id":f.id,"host":vault.host(&f.host).ok().map(|h| &h.name),"hostID":f.host,
        "direction":if f.remote {"remote"} else {"local"},"bindPort":port,"configuredBindPort":f.listen,
        "targetHost":f.destination,"targetPort":f.port,"running":active,
        "state":status.map(|s| s.state).unwrap_or(Stage::Stopped),
        "error":status.and_then(|s| s.error.as_ref())
    })
}

pub(super) fn export(vault: &Vault, hosts: &[&Host]) -> Result<Value> {
    let mut blocks = Vec::new();
    let mut aliases = HashSet::new();
    for h in hosts {
        let alias = h
            .name
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '-' | '.') {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>();
        let base = if alias.is_empty() { &h.address } else { &alias };
        let mut alias = base.to_owned();
        let mut suffix = 2;
        while !aliases.insert(alias.to_lowercase()) {
            alias = format!("{base}-{suffix}");
            suffix += 1;
        }
        let user = username(vault, h);
        // Persisted data may predate current validation. Never export an
        // untrusted newline as a new ssh_config directive.
        ensure!(
            valid_endpoint(&h.address)
                && !user.contains(['\n', '\r', '\0'])
                && !h.proxy.contains(['\n', '\r', '\0'])
                && crate::agent::readable(&h.proxy),
            "Server contains an unsafe ssh_config field"
        );
        let escaped = if user
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '+' | '$'))
        {
            user.to_string()
        } else {
            format!("\"{}\"", user.replace('\\', "\\\\").replace('"', "\\\""))
        };
        let mut block = format!("Host {alias}\n    HostName {}", h.address);
        if h.port != 22 {
            block.push_str(&format!("\n    Port {}", h.port));
        }
        // An automatic identity may supply a different user for each try.
        if !user.is_empty() {
            block.push_str(&format!("\n    User {escaped}"));
        }
        if !h.proxy.is_empty() {
            block.push_str(&format!("\n    ProxyCommand {}", h.proxy));
        }
        blocks.push(block);
    }
    Ok(Value::String(blocks.join("\n\n")))
}

pub(super) fn valid_endpoint(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '%'))
}
