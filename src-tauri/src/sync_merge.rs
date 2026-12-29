//! Change stamps stay on the device. Only explicitly selected records enter
//! this document, so granting a local permission can never upload it.
use super::{file::digest, Issue, Kinds};
use crate::{
    agent::Step,
    store::{Auth, Credential, Edit, Forward, Host, Identity, Snippet, Vault},
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroizing;

const TOMBSTONE_MS: u64 = 180 * 24 * 60 * 60 * 1000;
const ACTIVITY_LIMIT: usize = 200;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "T: Deserialize<'de>"))]
struct Entry<T> {
    modified: u64,
    // A tombstone must contain an explicit null. A missing field is damage,
    // not authorization to remove the matching local record.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    value: Option<T>,
}
type Entries<T> = BTreeMap<String, Entry<T>>;

#[derive(Serialize, Deserialize)]
struct Login {
    target: String,
    auth: Auth,
    identity: String,
    identity_digest: Option<String>,
    credential: Option<Credential>,
}

#[derive(Serialize, Deserialize)]
struct Route {
    target: String,
    forward: Forward,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Document {
    servers: Entries<Host>,
    // Direct credentials require BOTH servers and identities to be selected.
    logins: Entries<Login>,
    identities: Entries<(Identity, Option<Credential>)>,
    snippets: Entries<Snippet>,
    forwards: Entries<Route>,
    known: Entries<String>,
    settings: Entries<Value>,
    activity: Vec<Step>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    modified: u64,
    digest: Option<String>,
}

type Stamps = BTreeMap<String, Stamp>;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub(super) struct State {
    servers: Stamps,
    logins: Stamps,
    identities: Stamps,
    snippets: Stamps,
    forwards: Stamps,
    known: Stamps,
    settings: Stamps,
}

impl State {
    pub(super) fn configure(&mut self, before: Kinds, after: Kinds) {
        // On rejoining a category, take the cloud's copy of existing IDs.
        // A local absence while opted out must never become a deletion.
        if before.servers != after.servers {
            self.servers.clear();
        }
        if before.identities != after.identities {
            self.identities.clear();
        }
        if before.servers != after.servers || before.identities != after.identities {
            self.logins.clear();
        }
        if before.snippets != after.snippets {
            self.snippets.clear();
        }
        if before.forwards != after.forwards {
            self.forwards.clear();
        }
        if before.known != after.known {
            self.known.clear();
        }
        if before.settings != after.settings {
            self.settings.clear();
        }
    }
}

#[derive(Default)]
pub(super) struct Changes {
    pub(super) upload: bool,
    pub(super) catalog: bool,
    pub(super) preferences: Option<Value>,
}

fn fingerprint(value: &impl Serialize) -> Result<String> {
    let data = Zeroizing::new(serde_json::to_vec(value)?);
    Ok(digest(&data))
}

fn get<'a, T>(entries: &'a Entries<T>, id: &str) -> Option<&'a T> {
    entries.get(id)?.value.as_ref()
}

// Compare against the last observation, not the time of this poll. The
// digest breaks simultaneous edits deterministically on every device.
fn reconcile<T: Serialize>(
    mut local: BTreeMap<String, T>,
    state: &mut Stamps,
    remote: &mut Entries<T>,
    now: u64,
    dirty: &mut bool,
) -> Result<BTreeSet<String>> {
    let mut incoming = BTreeSet::new();
    let ids: BTreeSet<_> = local
        .keys()
        .chain(state.keys())
        .chain(remote.keys())
        .cloned()
        .collect();
    for id in ids {
        let item = local.remove(&id);
        let digest = item.as_ref().map(fingerprint).transpose()?;
        let mine = match state.get(&id) {
            Some(old) if old.digest == digest => Some(old.clone()),
            Some(old) => Some(Stamp {
                modified: now.max(old.modified.saturating_add(1)),
                digest: digest.clone(),
            }),
            None if item.is_some() && !remote.contains_key(&id) => Some(Stamp {
                modified: now,
                digest: digest.clone(),
            }),
            None => None,
        };
        if let Some(entry) = remote.get(&id) {
            let theirs = Stamp {
                modified: entry.modified,
                digest: entry.value.as_ref().map(fingerprint).transpose()?,
            };
            if digest == theirs.digest || mine.as_ref().is_none_or(|stamp| *stamp < theirs) {
                if digest != theirs.digest {
                    incoming.insert(id.clone());
                }
                if theirs.digest.is_none() && now.saturating_sub(theirs.modified) > TOMBSTONE_MS {
                    state.remove(&id);
                    remote.remove(&id);
                    *dirty = true;
                } else {
                    state.insert(id, theirs);
                }
                continue;
            }
        } else if item.is_none() {
            // An expired deletion has already been collected by a peer.
            state.remove(&id);
            continue;
        }
        if let Some(stamp) = mine {
            remote.insert(
                id.clone(),
                Entry {
                    modified: stamp.modified,
                    value: item,
                },
            );
            state.insert(id, stamp);
            *dirty = true;
        }
    }
    Ok(incoming)
}

fn target(host: &Host) -> Result<String> {
    fingerprint(&(&host.id, host.endpoint(), &host.username, &host.proxy))
}

fn identity_digest(identity: &Identity, secret: Option<&Credential>) -> Result<String> {
    fingerprint(&(
        &identity.id,
        &identity.auth,
        &identity.username,
        &identity.agent_key,
        &identity.agent_socket,
        secret,
    ))
}

fn check_secret(auth: &Auth, value: Option<&Credential>) -> Result<()> {
    // Blank secrets retain existing credentials in the manual editor. That
    // behavior would bind a damaged remote identity to an unrelated secret.
    if matches!(auth, Auth::Key | Auth::Password) {
        ensure!(
            value.is_some_and(|s| !s.value.is_empty()),
            Issue::Unreadable
        );
    } else {
        ensure!(value.is_none(), Issue::Unreadable);
    }
    Ok(())
}

fn server(host: &Host) -> Host {
    let mut copy = host.clone();
    copy.last_used = 0;
    copy.banner.clear();
    copy.pinned = false;
    // A command chosen on another machine must never become a startup command here.
    copy.startup.clear();
    if matches!(copy.auth, Auth::Key | Auth::Password | Auth::Identity) {
        copy.auth = Auth::Pending;
    }
    copy.identity.clear();
    copy
}

fn logins(vault: &Vault) -> Result<BTreeMap<String, Login>> {
    vault
        .catalog
        .hosts
        .iter()
        .filter(|h| matches!(h.auth, Auth::Key | Auth::Password | Auth::Identity))
        .map(|h| {
            let identity_digest = if h.auth == Auth::Identity {
                let identity = vault
                    .catalog
                    .identities
                    .iter()
                    .find(|i| i.id == h.identity)
                    .context(Issue::Failed)?;
                Some(identity_digest(
                    identity,
                    vault.credentials.get(&identity.id),
                )?)
            } else {
                None
            };
            Ok((
                h.id.clone(),
                Login {
                    target: target(h)?,
                    auth: h.auth.clone(),
                    identity: h.identity.clone(),
                    identity_digest,
                    credential: vault.credentials.get(&h.id).cloned(),
                },
            ))
        })
        .collect()
}

fn identities(vault: &Vault) -> BTreeMap<String, (Identity, Option<Credential>)> {
    vault
        .catalog
        .identities
        .iter()
        .map(|item| {
            let mut identity = item.clone();
            identity.automatic = false;
            (
                item.id.clone(),
                (identity, vault.credentials.get(&item.id).cloned()),
            )
        })
        .collect()
}

fn routes(vault: &Vault) -> Result<BTreeMap<String, Route>> {
    vault
        .catalog
        .forwards
        .iter()
        .map(|item| {
            let host = vault.host(&item.host)?;
            Ok((
                item.id.clone(),
                Route {
                    target: target(host)?,
                    forward: item.clone(),
                },
            ))
        })
        .collect()
}

fn apply_identity(vault: &mut Vault, mut item: Identity, secret: Option<Credential>) -> Result<()> {
    check_secret(&item.auth, secret.as_ref())?;
    let old = vault
        .catalog
        .identities
        .iter()
        .find(|prior| prior.id == item.id);
    // Vault::edit retains a prior approval only if the login still matches.
    item.automatic = old.is_some_and(|prior| prior.automatic);
    if let Some(prior) = old {
        let old_digest = identity_digest(prior, vault.credentials.get(&item.id))?;
        if old_digest != identity_digest(&item, secret.as_ref())? {
            for host in &mut vault.catalog.hosts {
                if host.auth == Auth::Identity && host.identity == item.id {
                    host.startup.clear();
                }
            }
        }
    }
    vault.edit(Edit::Identity(item), secret)
}

impl Document {
    pub(super) fn merge(
        &mut self,
        vault: &mut Vault,
        state: &mut State,
        kinds: Kinds,
        now: u64,
    ) -> Result<Changes> {
        let mut changes = Changes::default();
        let dirty = &mut changes.upload;
        // Pins authorize monitoring even when background monitoring is off.
        // Strip them before comparing, importing or re-sealing older documents.
        for host in self
            .servers
            .values_mut()
            .filter_map(|entry| entry.value.as_mut())
        {
            *dirty |= kinds.servers && host.pinned;
            host.pinned = false;
        }
        // Read every local category before applying remote changes. Otherwise
        // updating a server could look like an edit to a dependent forward.
        let mut hosts = BTreeSet::new();
        if kinds.servers {
            let records = vault
                .catalog
                .hosts
                .iter()
                .map(|h| (h.id.clone(), server(h)))
                .collect();
            hosts = reconcile(records, &mut state.servers, &mut self.servers, now, dirty)?;
            if kinds.identities {
                hosts.extend(reconcile(
                    logins(vault)?,
                    &mut state.logins,
                    &mut self.logins,
                    now,
                    dirty,
                )?);
            }
        }
        let mut identity_ids = BTreeSet::new();
        if kinds.identities {
            identity_ids = reconcile(
                identities(vault),
                &mut state.identities,
                &mut self.identities,
                now,
                dirty,
            )?;
        }
        let mut forwards = BTreeSet::new();
        if kinds.forwards {
            forwards = reconcile(
                routes(vault)?,
                &mut state.forwards,
                &mut self.forwards,
                now,
                dirty,
            )?;
        }
        if kinds.snippets {
            changes.catalog |= self.merge_snippets(vault, &mut state.snippets, now, dirty)?;
        }
        for id in &identity_ids {
            if let Some((item, secret)) = get(&self.identities, id) {
                ensure!(item.id == *id, Issue::Unreadable);
                apply_identity(vault, item.clone(), secret.clone())?;
                changes.catalog = true;
            }
        }
        for id in &hosts {
            if let Some(item) = get(&self.servers, id) {
                ensure!(item.id == *id, Issue::Unreadable);
                changes.catalog |= self.apply_host(vault, state, item, kinds.identities)?;
            }
        }
        for id in forwards {
            if let Some(route) = get(&self.forwards, &id) {
                ensure!(route.forward.id == id, Issue::Unreadable);
                let host = vault.host(&route.forward.host).ok();
                if host.map(target).transpose()?.as_ref() != Some(&route.target) {
                    // A UUID alone isn't enough to redirect a port forward.
                    // Retry when the matching server has reached this device.
                    state.forwards.remove(&id);
                    continue;
                }
                vault.edit(Edit::Forward(route.forward.clone()), None)?;
            } else if vault.catalog.forwards.iter().any(|f| f.id == id) {
                vault.edit(Edit::Delete(id), None)?;
            }
            changes.catalog = true;
        }
        // Remove dependencies last. A kind left local must never be silently
        // deleted just to make a related cloud deletion possible.
        for id in hosts {
            if get(&self.servers, &id).is_none() && vault.host(&id).is_ok() {
                if vault.catalog.forwards.iter().any(|f| f.host == id) {
                    state.servers.remove(&id);
                    state.logins.remove(&id);
                    continue;
                }
                vault.edit(Edit::Delete(id), None)?;
                changes.catalog = true;
            }
        }
        for id in identity_ids {
            if get(&self.identities, &id).is_none()
                && vault.catalog.identities.iter().any(|i| i.id == id)
            {
                if vault
                    .catalog
                    .hosts
                    .iter()
                    .any(|h| h.auth == Auth::Identity && h.identity == id)
                {
                    state.identities.remove(&id);
                    continue;
                }
                vault.edit(Edit::Delete(id), None)?;
                changes.catalog = true;
            }
        }
        if kinds.known {
            changes.catalog |= self.merge_known(vault, &mut state.known, now, dirty)?;
        }
        if kinds.settings {
            changes.preferences =
                sync_preferences(vault, &mut state.settings, &mut self.settings, now, dirty)?;
        }
        if kinds.activity {
            changes.catalog |= sync_activity(vault, &mut self.activity, dirty)?;
        }
        Ok(changes)
    }

    fn merge_known(
        &mut self,
        vault: &mut Vault,
        state: &mut Stamps,
        now: u64,
        dirty: &mut bool,
    ) -> Result<bool> {
        // Never let a second device silently replace this device's SSH pin.
        for (endpoint, local) in &vault.catalog.known {
            if let Some(remote) = get(&self.known, endpoint) {
                ensure!(local == remote, Issue::HostKey);
            }
        }
        let ids = reconcile(
            vault.catalog.known.clone(),
            state,
            &mut self.known,
            now,
            dirty,
        )?;
        let changed = !ids.is_empty();
        for id in ids {
            if let Some(pin) = get(&self.known, &id) {
                let hash = pin.strip_prefix("SHA256:").context(Issue::Unreadable)?;
                ensure!(
                    STANDARD_NO_PAD
                        .decode(hash)
                        .is_ok_and(|bytes| bytes.len() == 32),
                    Issue::Unreadable
                );
                vault.catalog.known.insert(id, pin.clone());
            } else {
                vault.catalog.known.remove(&id);
            }
        }

        Ok(changed)
    }

    fn merge_snippets(
        &mut self,
        vault: &mut Vault,
        state: &mut Stamps,
        now: u64,
        dirty: &mut bool,
    ) -> Result<bool> {
        let snippets = vault
            .catalog
            .snippets
            .iter()
            .map(|s| (s.id.clone(), s.clone()))
            .collect();
        let ids = reconcile(snippets, state, &mut self.snippets, now, dirty)?;
        let changed = !ids.is_empty();
        for id in ids {
            if let Some(snippet) = get(&self.snippets, &id) {
                ensure!(snippet.id == id, Issue::Unreadable);
                // Even an existing local startup choice no longer authorizes
                // a snippet whose executable text changed on another device.
                if !vault
                    .catalog
                    .snippets
                    .iter()
                    .any(|s| s.id == id && s.code == snippet.code)
                {
                    for h in &mut vault.catalog.hosts {
                        if h.startup == id {
                            h.startup.clear();
                        }
                    }
                }
                vault.edit(Edit::Snippet(snippet.clone()), None)?;
            } else if vault.catalog.snippets.iter().any(|s| s.id == id) {
                vault.edit(Edit::Delete(id), None)?;
            }
        }

        Ok(changed)
    }

    fn matches_login(&self, vault: &Vault, login: &Login, previous: Option<&Host>) -> Result<bool> {
        match login.auth {
            Auth::Identity => {
                let Some((identity, secret)) = get(&self.identities, &login.identity) else {
                    return Ok(false);
                };
                // A custom socket approval only covers this target if it was
                // already attached to the same identity on this device.
                let existing = previous
                    .is_some_and(|h| h.auth == Auth::Identity && h.identity == login.identity);
                let approved_socket = !identity.agent_socket.is_empty()
                    && crate::ssh::agent_permitted(vault, &identity.id, &identity.agent_socket);
                Ok((existing || !approved_socket)
                    && login.identity_digest.as_ref()
                        == Some(&identity_digest(identity, secret.as_ref())?))
            }
            Auth::Password | Auth::Key => Ok(true),
            _ => Ok(false),
        }
    }

    fn apply_host(
        &self,
        vault: &mut Vault,
        state: &mut State,
        item: &Host,
        with_logins: bool,
    ) -> Result<bool> {
        let mut host = server(item);
        let old = vault.host(&host.id).ok();
        let binding = target(&host)?;
        let same_target = old.map(target).transpose()?.as_ref() == Some(&binding);
        let mut secret = None;
        if host.auth == Auth::Pending {
            if with_logins {
                if let Some(login) = get(&self.logins, &host.id) {
                    check_secret(&login.auth, login.credential.as_ref())?;
                    let previous = old.filter(|_| same_target);
                    if login.target == binding && self.matches_login(vault, login, previous)? {
                        host.auth = login.auth.clone();
                        host.identity.clone_from(&login.identity);
                        secret.clone_from(&login.credential);
                    } else {
                        state.logins.remove(&host.id);
                    }
                }
            } else if let Some(previous) = old.filter(|h| {
                same_target && matches!(h.auth, Auth::Password | Auth::Key | Auth::Identity)
            }) {
                host.auth = previous.auth.clone();
                host.identity.clone_from(&previous.identity);
                secret = vault.credentials.get(&host.id).cloned();
            }
        }
        host.pinned = vault.keep_pin(&host, secret.as_ref());
        if let Some(previous) = old.filter(|_| same_target) {
            host.last_used = previous.last_used;
            host.banner.clone_from(&previous.banner);
            let same_login = crate::ssh::same_connection(previous, &host)
                && secret.as_ref() == vault.credentials.get(&host.id);
            if same_login {
                host.startup.clone_from(&previous.startup);
                if previous == &host {
                    return Ok(false);
                }
            }
        }
        vault.edit(Edit::Host(host), secret)?;
        Ok(true)
    }
}

// Use an allowlist in both directions. Future terminal commands, key bindings,
// paste protections and other permissions must default to device-local.
fn allowed_setting(key: &str, value: &Value) -> bool {
    match key {
        "theme" => matches!(value.as_str(), Some("light" | "dark" | "system")),
        "language" => matches!(value.as_str(), Some("system" | "zh" | "en")),
        "font" => value.as_f64().is_some_and(|v| (4.0..=144.0).contains(&v)),
        "interval" => matches!(value.as_u64(), Some(3 | 5 | 10 | 15 | 30 | 60)),
        "timeout" => matches!(value.as_u64(), Some(2..=30)),
        "monitor" | "glass" | "openSession" | "confirmClose" | "hiddenFiles" => value.is_boolean(),
        _ => {
            value.as_str().is_some_and(|s| s.len() <= 131_072)
                && matches!(
                    key.strip_prefix("terminal."),
                    Some(
                        "font-family"
                            | "font-style"
                            | "font-size"
                            | "font-thicken"
                            | "font-thicken-strength"
                            | "font-family-bold"
                            | "font-style-bold"
                            | "font-family-italic"
                            | "font-style-italic"
                            | "font-family-bold-italic"
                            | "font-style-bold-italic"
                            | "font-synthetic-style"
                            | "font-feature"
                            | "font-variation"
                            | "font-variation-bold"
                            | "font-variation-italic"
                            | "font-variation-bold-italic"
                            | "font-codepoint-map"
                            | "grapheme-width-method"
                            | "adjust-cell-width"
                            | "adjust-cell-height"
                            | "adjust-font-baseline"
                            | "adjust-underline-position"
                            | "adjust-underline-thickness"
                            | "adjust-strikethrough-position"
                            | "adjust-strikethrough-thickness"
                            | "adjust-overline-position"
                            | "adjust-overline-thickness"
                            | "adjust-box-thickness"
                            | "theme"
                            | "foreground"
                            | "background"
                            | "bold-color"
                            | "minimum-contrast"
                            | "selection-foreground"
                            | "selection-background"
                            | "palette"
                            | "cursor-style"
                            | "cursor-style-blink"
                            | "adjust-cursor-thickness"
                            | "adjust-cursor-height"
                            | "cursor-color"
                            | "cursor-text"
                            | "cursor-opacity"
                            | "background-opacity"
                            | "background-opacity-cells"
                            | "window-padding-x"
                            | "window-padding-y"
                            | "window-padding-balance"
                            | "window-padding-color"
                            | "selection-clear-on-copy"
                            | "selection-clear-on-typing"
                            | "mouse-scroll-multiplier"
                            | "mouse-shift-capture"
                            | "cursor-click-to-move"
                            | "link-url"
                            | "scrollback-limit"
                            | "image-storage-limit"
                    )
                )
        }
    }
}

fn sync_preferences(
    vault: &mut Vault,
    stamps: &mut Stamps,
    settings: &mut Entries<Value>,
    now: u64,
    dirty: &mut bool,
) -> Result<Option<Value>> {
    let mut local = BTreeMap::new();
    if let Some(prefs) = vault.local.get("preferences").and_then(Value::as_object) {
        for (key, value) in prefs {
            if key == "terminal" {
                if let Some(terminal) = value.as_object() {
                    for (field, val) in terminal {
                        let key = format!("terminal.{field}");
                        if allowed_setting(&key, val) {
                            local.insert(key, val.clone());
                        }
                    }
                }
            } else if !key.contains('.') && allowed_setting(key, value) {
                local.insert(key.clone(), value.clone());
            }
        }
    }
    let incoming = reconcile(local, stamps, settings, now, dirty)?;
    let mut changed = false;
    for key in incoming {
        let value = get(settings, &key);
        // On an older client an unsupported preference is neither applied nor
        // considered locally deleted when the next sync runs.
        if value.is_some_and(|v| !allowed_setting(&key, v)) {
            stamps.remove(&key);
            continue;
        }
        let prefs = vault
            .local
            .entry("preferences".into())
            .or_insert_with(|| serde_json::json!({}));
        let prefs = prefs.as_object_mut().context(Issue::Failed)?;
        let (map, field) = if let Some(field) = key.strip_prefix("terminal.") {
            let terminal = prefs
                .entry("terminal")
                .or_insert_with(|| serde_json::json!({}));
            (terminal.as_object_mut().context(Issue::Failed)?, field)
        } else {
            (prefs, key.as_str())
        };
        if let Some(value) = value {
            map.insert(field.into(), value.clone());
        } else {
            map.remove(field);
        }
        changed = true;
    }
    Ok(if changed {
        vault.local.get("preferences").cloned()
    } else {
        None
    })
}

fn sync_activity(vault: &mut Vault, remote: &mut Vec<Step>, dirty: &mut bool) -> Result<bool> {
    let mut all = BTreeMap::new();
    let cutoff = vault
        .local
        .get("activityClearedAt")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let local = &vault.catalog.activity;
    let ids: BTreeSet<_> = local.iter().map(|s| s.id.as_str()).collect();
    for entry in remote.iter().chain(
        local
            .iter()
            .rev()
            .filter(|s| s.outcome != "Pending")
            .take(ACTIVITY_LIMIT),
    ) {
        if entry.outcome == "Pending" || all.contains_key(&entry.id) {
            continue;
        }
        let mut copy = entry.clone();
        crate::agent::scrub_activity(vault, &mut copy);
        for result in &mut copy.results {
            if let Some((offset, _)) = result.tail.char_indices().rev().nth(599) {
                result.tail.drain(..offset);
            }
        }
        all.insert(entry.id.clone(), copy);
    }
    let mut entries: Vec<_> = all.into_values().collect();
    entries.sort_by(|a, b| (a.time, &a.id).cmp(&(b.time, &b.id)));
    entries.drain(..entries.len().saturating_sub(ACTIVITY_LIMIT));
    *dirty |= fingerprint(&entries)? != fingerprint(remote)?;
    *remote = entries;

    let arrived: Vec<_> = remote
        .iter()
        .filter(|s| s.time > cutoff && !ids.contains(s.id.as_str()))
        .cloned()
        .collect();
    if arrived.is_empty() {
        return Ok(false);
    }
    let local = &mut vault.catalog.activity;
    let before = fingerprint(local)?;
    local.extend(arrived);
    local.sort_by(|a, b| (a.time, &a.id).cmp(&(b.time, &b.id)));
    crate::agent::retain_recent(local);
    Ok(before != fingerprint(local)?)
}
