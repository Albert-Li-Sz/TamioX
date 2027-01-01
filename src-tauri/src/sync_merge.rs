//! Change stamps and approvals stay on the device. An incoming startup
//! reference or keyboard shortcut is not permission to run a command.
use super::{file::digest, Issue, Kinds};
use crate::{
    agent::Step,
    store::{Auth, Credential, Edit, Forward, Host, Identity, Protocol, Snippet, Vault},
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    protocol_logins: BTreeMap<Protocol, ProtocolLogin>,
}

#[derive(Serialize, Deserialize)]
struct ProtocolLogin {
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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    layouts: Entries<Value>,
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
#[serde(default)]
pub(super) struct State {
    servers: Stamps,
    logins: Stamps,
    identities: Stamps,
    snippets: Stamps,
    layouts: Stamps,
    pub(super) received: BTreeMap<String, Value>,
    forwards: Stamps,
    known: Stamps,
    settings: Stamps,
    links: BTreeMap<String, Links>,
    input: BTreeMap<String, Input>,
    pub(super) pending: Vec<Pending>,
}

// Keep an unapproved reference intact when publishing an unrelated edit,
// such as renaming a server. A deliberate local edit supersedes the hint.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Links {
    target: String,
    startup: String,
    identity: String,
    local_startup: String,
    local_identity: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Input {
    local: Option<String>,
    remote: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pending {
    pub(super) kind: String,
    pub(super) item: String,
    pub(super) review: Option<Choice>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Choice {
    Startup(String),
    Identity(String),
    Terminal(String),
}

#[derive(Serialize, Clone)]
pub(super) struct Review {
    pub(super) choice: Choice,
    pub(super) revision: String,
    title: String,
    detail: Option<String>,
}

impl State {
    pub(super) fn configure(&mut self, before: Kinds, after: Kinds) {
        // On rejoining a category, take the cloud's copy of existing IDs.
        // A local absence while opted out must never become a deletion.
        if before.servers != after.servers {
            self.servers.clear();
            self.links.clear();
        }
        if before.identities != after.identities {
            self.identities.clear();
        }
        if before.servers != after.servers || before.identities != after.identities {
            self.logins.clear();
        }
        if before.layouts != after.layouts {
            self.layouts.clear();
            self.received.clear();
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
        if before.settings != after.settings || before.terminal_input != after.terminal_input {
            self.settings.retain(|key, _| !review_setting(key));
            self.input.clear();
        }
        self.pending.clear();
    }

    fn defer(&mut self, kind: &str, item: &str, review: Option<Choice>) {
        self.pending.push(Pending {
            kind: kind.into(),
            item: item.into(),
            review,
        });
    }

    pub(super) fn review(&self, vault: &Vault, choice: Choice, revision: String) -> Result<Review> {
        ensure!(
            self.pending
                .iter()
                .any(|p| p.review.as_ref() == Some(&choice)),
            Issue::Changed
        );
        let (title, detail) = match &choice {
            Choice::Terminal(key) => {
                let input = self.input.get(key).context(Issue::Changed)?;
                (key.clone(), input.remote.clone())
            }
            Choice::Startup(id) | Choice::Identity(id) => {
                let host = vault.host(id)?;
                let links = self.links.get(id).context(Issue::Changed)?;
                ensure!(
                    links.target == target(host)?
                        && links.local_startup == host.startup
                        && links.local_identity == host.identity,
                    Issue::Changed
                );
                let title = format!("{} · {}@{}", host.name, host.username, host.endpoint());
                if matches!(&choice, Choice::Startup(_)) {
                    ensure!(host.auth != Auth::Pending, Issue::Changed);
                    let snippet = vault
                        .catalog
                        .snippets
                        .iter()
                        .find(|s| s.id == links.startup)
                        .context(Issue::Changed)?;
                    (
                        format!("{title} · {}", snippet.name),
                        Some(snippet.code.clone()),
                    )
                } else {
                    ensure!(host.auth == Auth::Pending, Issue::Changed);
                    let identity = vault
                        .catalog
                        .identities
                        .iter()
                        .find(|i| i.id == links.identity)
                        .context(Issue::Changed)?;
                    let method = serde_json::to_value(&identity.auth)?;
                    let detail = format!(
                        "{} · {} · {}\n{}",
                        identity.name,
                        identity.username,
                        method.as_str().context(Issue::Failed)?,
                        identity.id
                    );
                    (title, Some(detail))
                }
            }
        };
        ensure!(
            crate::agent::safe_field(vault, &Value::Null, &title)
                && detail
                    .as_deref()
                    .is_none_or(|value| crate::agent::safe_field(vault, &Value::Null, value)),
            Issue::Sensitive
        );
        Ok(Review {
            choice,
            revision,
            title,
            detail,
        })
    }

    pub(super) fn approve(&mut self, vault: &mut Vault, choice: &Choice) -> Result<()> {
        // Revalidate against the same vault revision that was reviewed. Never
        // take the target, command text or identity from the frontend.
        self.review(vault, choice.clone(), String::new())?;
        match choice {
            Choice::Terminal(key) => {
                let input = self.input.remove(key).context(Issue::Changed)?;
                apply_setting(vault, key, input.remote.map(Value::String).as_ref())?;
            }
            Choice::Startup(id) | Choice::Identity(id) => {
                let mut host = vault.host(id)?.clone();
                let links = self.links.get(id).context(Issue::Changed)?;
                if matches!(choice, Choice::Startup(_)) {
                    host.startup.clone_from(&links.startup);
                } else {
                    host.auth = Auth::Identity;
                    host.identity.clone_from(&links.identity);
                    host.startup.clear();
                }
                vault.edit(Edit::Host(host), None)?;
            }
        }
        Ok(())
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
                // A blocked deletion still needs its tombstone on the next
                // round, even when this device was offline for six months.
                if item.is_none()
                    && theirs.digest.is_none()
                    && now.saturating_sub(theirs.modified) > TOMBSTONE_MS
                {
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
    // Connection profiles carry the same local authentication references as
    // the legacy top-level fields. Share their endpoint settings, while
    // requiring each receiving device to choose and approve credentials.
    for connection in &mut copy.connections {
        if connection.auth.as_ref().is_some_and(|auth| {
            matches!(
                auth,
                Auth::Agent | Auth::Auto | Auth::Password | Auth::Key | Auth::Identity
            )
        }) {
            connection.auth = Some(Auth::Pending);
            connection.identity = None;
        }
    }
    copy
}

fn outgoing(host: &Host, state: &State) -> Result<Host> {
    let mut copy = server(host);
    copy.startup.clone_from(&host.startup);
    copy.identity.clone_from(&host.identity);
    if let Some(links) = state.links.get(&host.id) {
        if links.target == target(host)? {
            if links.local_startup == host.startup {
                copy.startup.clone_from(&links.startup);
            }
            if links.local_identity == host.identity && !links.identity.is_empty() {
                copy.identity.clone_from(&links.identity);
            }
        }
    }
    Ok(copy)
}

fn logins(vault: &Vault) -> Result<BTreeMap<String, Login>> {
    vault
        .catalog
        .hosts
        .iter()
        .map(|h| {
            let mut protocol_logins = BTreeMap::new();
            for protocol in h.enabled_protocols() {
                if protocol == h.protocol && protocol == Protocol::Ssh {
                    continue;
                }
                let route = h.for_protocol(protocol);
                if !matches!(route.auth, Auth::Key | Auth::Password | Auth::Identity) {
                    continue;
                }
                let identity_digest = if route.auth == Auth::Identity {
                    let identity = vault
                        .catalog
                        .identities
                        .iter()
                        .find(|i| i.id == route.identity)
                        .context(Issue::Failed)?;
                    Some(identity_digest(
                        identity,
                        vault.credentials.get(&identity.id),
                    )?)
                } else {
                    None
                };
                let key = Vault::protocol_credential_key(&h.id, protocol);
                protocol_logins.insert(
                    protocol,
                    ProtocolLogin {
                        target: target(&route)?,
                        auth: route.auth,
                        identity: route.identity,
                        identity_digest,
                        credential: vault.credentials.get(&key).cloned(),
                    },
                );
            }
            let primary = h.for_protocol(h.protocol);
            let primary_auth = if h.protocol == Protocol::Ssh {
                primary.auth.clone()
            } else {
                Auth::Pending
            };
            let primary_has_secret = matches!(primary_auth, Auth::Key | Auth::Password);
            let identity_digest = if primary_auth == Auth::Identity {
                let identity = vault
                    .catalog
                    .identities
                    .iter()
                    .find(|i| i.id == primary.identity)
                    .context(Issue::Failed)?;
                Some(identity_digest(
                    identity,
                    vault.credentials.get(&identity.id),
                )?)
            } else {
                None
            };
            let key = if h.protocol == Protocol::Ssh {
                h.id.clone()
            } else {
                Vault::protocol_credential_key(&h.id, h.protocol)
            };
            if !matches!(primary_auth, Auth::Key | Auth::Password | Auth::Identity)
                && protocol_logins.is_empty()
            {
                return Ok(None);
            }
            Ok(Some((
                h.id.clone(),
                Login {
                    target: target(h)?,
                    auth: primary_auth,
                    identity: primary.identity,
                    identity_digest,
                    credential: primary_has_secret
                        .then(|| vault.credentials.get(&key).cloned())
                        .flatten(),
                    protocol_logins,
                },
            )))
        })
        .filter_map(Result::transpose)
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

fn route_target(vault: &Vault, route: &Forward) -> Result<String> {
    if route.host.is_empty() {
        // A detached rule has no login target and cannot be started.
        return Ok(String::new());
    }
    target(vault.host(&route.host)?)
}

fn routes(vault: &Vault) -> Result<BTreeMap<String, Route>> {
    vault
        .catalog
        .forwards
        .iter()
        .map(|item| {
            Ok((
                item.id.clone(),
                Route {
                    target: route_target(vault, item)?,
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
        state.pending.clear();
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
                .map(|h| Ok((h.id.clone(), outgoing(h, state)?)))
                .collect::<Result<_>>()?;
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
        if kinds.layouts {
            self.merge_layouts(vault, state, now, dirty)?;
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
                if !route_target(vault, &route.forward).is_ok_and(|target| target == route.target) {
                    // A UUID alone isn't enough to redirect a port forward.
                    // Retry when the matching server has reached this device.
                    state.forwards.remove(&id);
                    state.defer("forward", &route.forward.name, None);
                    continue;
                }
                vault.edit(route.forward.clone().into_saved_edit(), None)?;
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
                    state.defer("server", &vault.host(&id)?.name, None);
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
                    if let Some(identity) = vault.catalog.identities.iter().find(|i| i.id == id) {
                        state.defer("identity", &identity.name, None);
                    }
                    continue;
                }
                vault.edit(Edit::Delete(id), None)?;
                changes.catalog = true;
            }
        }
        if kinds.servers {
            self.track_links(vault, state, kinds.identities)?;
        }
        if kinds.known {
            changes.catalog |= self.merge_known(vault, &mut state.known, now, dirty)?;
        }
        if kinds.settings {
            changes.preferences = sync_preferences(
                vault,
                state,
                &mut self.settings,
                now,
                dirty,
                kinds.terminal_input,
            )?;
        }
        if kinds.activity {
            changes.catalog |= sync_activity(vault, &mut self.activity, dirty)?;
        }
        for pending in &mut state.pending {
            pending.item = crate::agent::scrub(vault, std::mem::take(&mut pending.item));
        }
        Ok(changes)
    }

    fn track_links(&self, vault: &Vault, state: &mut State, with_logins: bool) -> Result<()> {
        state.links.clear();
        for host in &vault.catalog.hosts {
            let Some(remote) = get(&self.servers, &host.id) else {
                continue;
            };
            let binding = target(host)?;
            if binding != target(remote)? {
                continue;
            }
            if !remote.startup.is_empty() && remote.startup != host.startup {
                let available = host.auth != Auth::Pending
                    && vault
                        .catalog
                        .snippets
                        .iter()
                        .any(|s| s.id == remote.startup);
                state.defer(
                    if available {
                        "startup"
                    } else {
                        "snippetMissing"
                    },
                    &host.name,
                    available.then(|| Choice::Startup(host.id.clone())),
                );
            }
            if host.auth == Auth::Pending {
                if !remote.identity.is_empty() {
                    // When the credentials category is on, its stronger
                    // binding check takes priority over the server hint.
                    let login = get(&self.logins, &host.id);
                    let available = (!with_logins || login.is_none())
                        && vault
                            .catalog
                            .identities
                            .iter()
                            .any(|i| i.id == remote.identity);
                    state.defer(
                        if available { "login" } else { "loginMissing" },
                        &host.name,
                        available.then(|| Choice::Identity(host.id.clone())),
                    );
                } else if with_logins && get(&self.logins, &host.id).is_some() {
                    state.defer("loginMissing", &host.name, None);
                }
            }
            if !remote.startup.is_empty() || !remote.identity.is_empty() {
                state.links.insert(
                    host.id.clone(),
                    Links {
                        target: binding,
                        startup: remote.startup.clone(),
                        identity: remote.identity.clone(),
                        local_startup: host.startup.clone(),
                        local_identity: host.identity.clone(),
                    },
                );
            }
        }
        Ok(())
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

    fn merge_layouts(
        &mut self,
        vault: &Vault,
        state: &mut State,
        now: u64,
        dirty: &mut bool,
    ) -> Result<()> {
        let mut outgoing = BTreeMap::new();
        if let Some(book) = vault.local.get("workspaces.v1") {
            ensure!(book["version"] == 1, Issue::Unreadable);
            for item in book["saved"].as_array().context(Issue::Unreadable)? {
                let key = item["key"].as_str().context(Issue::Unreadable)?;
                ensure!(uuid::Uuid::parse_str(key).is_ok(), Issue::Unreadable);
                outgoing.insert(key.to_string(), portable_layout(item)?);
            }
        }
        // Received copies stay in the inbox. Never replace a local name or
        // make the incoming layout the next auto-restore proposal.
        for (id, entry) in &self.layouts {
            ensure!(uuid::Uuid::parse_str(id).is_ok(), Issue::Unreadable);
            if let Some(value) = &entry.value {
                ensure!(&portable_layout(value)? == value, Issue::Unreadable);
            }
        }
        let mine: BTreeSet<_> = outgoing.keys().cloned().collect();
        for (id, item) in &state.received {
            if self.layouts.contains_key(id) && !mine.contains(id) {
                outgoing.insert(id.clone(), item.clone());
            }
        }
        reconcile(outgoing, &mut state.layouts, &mut self.layouts, now, dirty)?;
        state.received = self
            .layouts
            .iter()
            .filter(|(id, _)| !mine.contains(*id))
            .filter_map(|(id, entry)| Some((id.clone(), entry.value.clone()?)))
            .collect();
        Ok(())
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

    fn matches_protocol_login(
        &self,
        vault: &Vault,
        login: &ProtocolLogin,
        previous: Option<&Host>,
    ) -> Result<bool> {
        match login.auth {
            Auth::Identity => {
                let Some((identity, secret)) = get(&self.identities, &login.identity) else {
                    return Ok(false);
                };
                let existing = previous.is_some_and(|host| {
                    host.auth == Auth::Identity && host.identity == login.identity
                });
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
        let old = vault.host(&host.id).ok().cloned();
        let previous_protocol_credentials: BTreeMap<_, _> = host
            .enabled_protocols()
            .into_iter()
            .map(|protocol| {
                (
                    protocol,
                    vault
                        .credentials
                        .get(&Vault::protocol_credential_key(&host.id, protocol))
                        .cloned(),
                )
            })
            .collect();
        let binding = target(&host)?;
        let same_target = old.as_ref().map(target).transpose()?.as_ref() == Some(&binding);
        let mut secret = None;
        if host.auth == Auth::Pending {
            if with_logins {
                if let Some(login) = get(&self.logins, &host.id) {
                    let legacy_non_ssh_login = host.protocol != Protocol::Ssh
                        && login.protocol_logins.is_empty()
                        && matches!(login.auth, Auth::Password | Auth::Key | Auth::Identity);
                    if login.auth != Auth::Pending && !legacy_non_ssh_login {
                        check_secret(&login.auth, login.credential.as_ref())?;
                        let previous = old.as_ref().filter(|_| same_target);
                        // A server-only edit can point to a different identity
                        // while the old login is still in the shared file.
                        let same_identity = item.identity.is_empty()
                            || (login.auth == Auth::Identity && login.identity == item.identity);
                        if login.target == binding
                            && same_identity
                            && self.matches_login(vault, login, previous)?
                        {
                            host.auth = login.auth.clone();
                            host.identity.clone_from(&login.identity);
                            secret.clone_from(&login.credential);
                        } else if login.protocol_logins.is_empty() {
                            state.logins.remove(&host.id);
                        }
                    }
                }
            } else if host.protocol == Protocol::Ssh {
                if let Some(previous) = old.as_ref().filter(|h| {
                    same_target && matches!(h.auth, Auth::Password | Auth::Key | Auth::Identity)
                }) {
                    host.auth = previous.auth.clone();
                    host.identity.clone_from(&previous.identity);
                    secret = vault.credentials.get(&host.id).cloned();
                }
            }
        }
        host.pinned = vault.keep_pin(&host, secret.as_ref());
        let has_protocol_logins = with_logins
            && get(&self.logins, &host.id).is_some_and(|login| {
                !login.protocol_logins.is_empty()
                    || (host.protocol != Protocol::Ssh
                        && matches!(login.auth, Auth::Password | Auth::Key | Auth::Identity))
            });
        if let Some(previous) = old.as_ref().filter(|_| same_target) {
            host.last_used = previous.last_used;
            host.banner.clone_from(&previous.banner);
            let same_login = crate::ssh::same_connection(previous, &host)
                && secret.as_ref() == vault.credentials.get(&host.id);
            if same_login {
                let was_shared = state
                    .links
                    .get(&host.id)
                    .is_some_and(|links| links.startup == previous.startup);
                if !was_shared || item.startup == previous.startup {
                    host.startup.clone_from(&previous.startup);
                }
                if previous == &host && !has_protocol_logins {
                    return Ok(false);
                }
            }
        }
        vault.edit(Edit::Host(host.clone()), secret)?;
        for protocol in host
            .enabled_protocols()
            .into_iter()
            .filter(|protocol| *protocol != Protocol::Ssh || host.protocol != Protocol::Ssh)
        {
            let previous_route = old.as_ref().map(|previous| previous.for_protocol(protocol));
            let source_route = item.for_protocol(protocol);
            let route_target = target(&host.for_protocol(protocol))?;
            let same_route_target = old
                .as_ref()
                .map(|previous| target(&previous.for_protocol(protocol)))
                .transpose()?
                .as_ref()
                == Some(&route_target);
            let previous = previous_route.as_ref().filter(|_| same_route_target);
            let mut login_value = None;
            if with_logins {
                if let Some(login) = get(&self.logins, &host.id) {
                    let legacy = login.protocol_logins.is_empty()
                        && protocol == host.protocol
                        && matches!(login.auth, Auth::Password | Auth::Key | Auth::Identity);
                    let legacy_login = legacy.then(|| ProtocolLogin {
                        target: login.target.clone(),
                        auth: login.auth.clone(),
                        identity: login.identity.clone(),
                        identity_digest: login.identity_digest.clone(),
                        credential: login.credential.clone(),
                    });
                    if let Some(route_login) = login
                        .protocol_logins
                        .get(&protocol)
                        .or(legacy_login.as_ref())
                    {
                        check_secret(&route_login.auth, route_login.credential.as_ref())?;
                        let same_identity = source_route.identity.is_empty()
                            || (route_login.auth == Auth::Identity
                                && route_login.identity == source_route.identity);
                        if route_target == route_login.target
                            && same_identity
                            && self.matches_protocol_login(vault, route_login, previous)?
                        {
                            login_value = Some((
                                route_login.auth.clone(),
                                route_login.identity.clone(),
                                route_login.credential.clone(),
                            ));
                        } else {
                            state.defer("loginMissing", &host.name, None);
                        }
                    }
                }
                if login_value.is_none() && source_route.auth == Auth::None {
                    // AUTH_SYS and other no-secret routes are already safe to
                    // share. Keep them active when no login payload exists.
                    login_value = Some((Auth::None, String::new(), None));
                }
            } else if let Some(previous) = previous.filter(|previous| {
                matches!(previous.auth, Auth::Password | Auth::Key | Auth::Identity)
            }) {
                login_value = Some((
                    previous.auth.clone(),
                    previous.identity.clone(),
                    previous_protocol_credentials
                        .get(&protocol)
                        .cloned()
                        .flatten(),
                ));
            }
            let (auth, identity, credential) =
                login_value.unwrap_or((Auth::Pending, String::new(), None));
            // Each edit replaces the complete record, including the preceding routes.
            let mut routed = vault.host(&host.id)?.clone();
            if let Some(connection) = routed
                .connections
                .iter_mut()
                .find(|connection| connection.protocol == protocol)
            {
                connection.auth = Some(auth);
                connection.identity = (!identity.is_empty()).then_some(identity);
            }
            vault.edit_protocol(Edit::Host(routed), credential, false, protocol)?;
        }
        Ok(true)
    }
}

// Inputs which could send text, write to a clipboard or suppress a warning
// require separate sharing consent and local review of each incoming change.
fn review_setting(key: &str) -> bool {
    matches!(
        key.strip_prefix("terminal."),
        Some(
            "copy-on-select"
                | "keybind"
                | "clipboard-paste-protection"
                | "clipboard-paste-bracketed-safe"
                | "enquiry-response"
                | "vt-kam-allowed"
        )
    )
}

// This allowlist is shared with encrypted backups. Language and window
// materials can be restored from a backup but stay local during ongoing sync.
pub(crate) fn allowed_setting(key: &str, value: &Value) -> bool {
    match key {
        "theme" => matches!(value.as_str(), Some("light" | "dark" | "system")),
        "language" => matches!(value.as_str(), Some("system" | "zh" | "en")),
        "font" => value.as_f64().is_some_and(|v| (4.0..=144.0).contains(&v)),
        "interval" => matches!(value.as_u64(), Some(3..=3600)),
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
                            | "clipboard-trim-trailing-spaces"
                            | "title"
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

fn shared_setting(key: &str, value: &Value, terminal_input: bool) -> bool {
    if matches!(key, "language" | "glass") {
        return false;
    }
    if review_setting(key) {
        return terminal_input
            && value.as_str().is_some_and(|text| match key {
                "terminal.keybind" | "terminal.enquiry-response" => text.len() <= 131_072,
                "terminal.copy-on-select" => matches!(text, "false" | "true" | "clipboard"),
                _ => matches!(text, "false" | "true"),
            });
    }
    allowed_setting(key, value)
}

fn apply_setting(vault: &mut Vault, key: &str, value: Option<&Value>) -> Result<()> {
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
        (prefs, key)
    };
    if let Some(value) = value {
        map.insert(field.into(), value.clone());
    } else {
        map.remove(field);
    }
    Ok(())
}

fn sync_preferences(
    vault: &mut Vault,
    state: &mut State,
    settings: &mut Entries<Value>,
    now: u64,
    dirty: &mut bool,
    terminal_input: bool,
) -> Result<Option<Value>> {
    let mut local = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    if let Some(prefs) = vault.local.get("preferences").and_then(Value::as_object) {
        for (key, value) in prefs {
            if key == "terminal" {
                if let Some(terminal) = value.as_object() {
                    for (field, val) in terminal {
                        let key = format!("terminal.{field}");
                        if shared_setting(&key, val, terminal_input) {
                            if matches!(field.as_str(), "keybind" | "enquiry-response" | "title")
                                && val.as_str().is_some_and(|text| {
                                    !crate::agent::safe_field(vault, &Value::Null, text)
                                })
                            {
                                blocked.insert(key);
                                continue;
                            }
                            local.insert(key, val.clone());
                        }
                    }
                }
            } else if !key.contains('.') && shared_setting(key, value, terminal_input) {
                local.insert(key.clone(), value.clone());
            }
        }
    }
    state.settings.retain(|key, _| {
        !blocked.contains(key)
            && !matches!(key.as_str(), "language" | "glass")
            && (terminal_input || !review_setting(key))
    });
    for key in &blocked {
        // Do not turn a withheld local value into a deletion on other devices.
        state.defer("sensitive", key, None);
        state.input.remove(key);
    }
    let inputs: BTreeMap<_, _> = local
        .iter()
        .filter(|(key, _)| review_setting(key))
        .filter_map(|(key, val)| Some((key.clone(), val.as_str()?.to_owned())))
        .collect();
    // A local value retained while awaiting approval is not a new edit.
    for (key, pending) in &state.input {
        if terminal_input && inputs.get(key) == pending.local.as_ref() {
            if let Some(value) = &pending.remote {
                local.insert(key.clone(), Value::String(value.clone()));
            } else {
                local.remove(key);
            }
        }
    }
    let incoming = reconcile(local, &mut state.settings, settings, now, dirty)?;
    state.input.clear();
    if terminal_input {
        for (key, entry) in settings.iter().filter(|(key, _)| review_setting(key)) {
            if blocked.contains(key) {
                continue;
            }
            if entry
                .value
                .as_ref()
                .is_some_and(|v| !shared_setting(key, v, true))
            {
                state.settings.remove(key);
                continue;
            }
            let local = inputs.get(key).cloned();
            let remote = entry
                .value
                .as_ref()
                .and_then(Value::as_str)
                .map(str::to_owned);
            if local != remote {
                state.input.insert(key.clone(), Input { local, remote });
                state.defer("terminal", key, Some(Choice::Terminal(key.clone())));
            }
        }
    }
    let mut changed = false;
    for key in incoming {
        let value = get(settings, &key);
        // On an older client an unsupported preference is neither applied nor
        // considered locally deleted when the next sync runs.
        if blocked.contains(&key) || value.is_some_and(|v| !shared_setting(&key, v, terminal_input))
        {
            state.settings.remove(&key);
            continue;
        }
        if !review_setting(&key) && !matches!(key.as_str(), "language" | "glass") {
            apply_setting(vault, &key, value)?;
            changed = true;
        }
    }
    Ok(if changed {
        vault.local.get("preferences").cloned()
    } else {
        None
    })
}

fn recent_activity(steps: &[Step]) -> impl Iterator<Item = &Step> {
    Step::groups(steps)
        .into_iter()
        .rev()
        .filter(move |indices| indices.iter().any(|&i| steps[i].outcome != "Pending"))
        .take(ACTIVITY_LIMIT)
        .flat_map(move |indices| {
            indices
                .into_iter()
                .rev()
                .map(move |i| &steps[i])
                .filter(|step| step.outcome != "Pending")
                .take(Step::STEP_LIMIT)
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
    for entry in remote.iter().chain(recent_activity(local)) {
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
    // Group after deduplication, since two devices may hold different steps
    // of the same task. Keep stable chronological order in the v1 file.
    let selected: BTreeSet<_> = recent_activity(&entries)
        .map(|step| step.id.clone())
        .collect();
    entries.retain(|step| selected.contains(&step.id));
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

// Build a new object with positional IDs. Never serialize local paths, tmux
// commands, login bindings, account names, shortcuts or trust decisions.
fn portable_layout(layout: &Value) -> Result<Value> {
    use serde_json::json;
    let name = layout["name"].as_str().context(Issue::Unreadable)?;
    ensure!(
        !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control),
        Issue::Unreadable
    );
    let windows = layout["windows"].as_array().context(Issue::Unreadable)?;
    ensure!(
        !windows.is_empty() && windows.len() <= 512,
        Issue::Unreadable
    );
    let mut result = vec![];
    let id = |n| format!("pane-{n}");
    let map = |value: &Value| windows.iter().position(|w| &w["id"] == value).map(id);
    for (n, window) in windows.iter().enumerate() {
        let protocol = window["protocol"].as_str().context(Issue::Unreadable)?;
        let tool = window["tool"].as_str().context(Issue::Unreadable)?;
        ensure!(
            matches!(
                (tool, protocol),
                ("monitor", "ssh")
                    | ("terminal", "ssh" | "telnet" | "serial")
                    | ("files", "ssh" | "smb" | "ftp" | "nfs" | "webdav")
                    | ("desktop", "rdp" | "vnc")
            ),
            Issue::Unreadable
        );
        let mut next = json!({"id":id(n), "tool":tool,"protocol":protocol});
        if let Some(host) = window["host"].as_str() {
            ensure!(uuid::Uuid::parse_str(host).is_ok(), Issue::Unreadable);
            next["host"] = json!(host);
        } else {
            ensure!(tool == "terminal", Issue::Unreadable);
        }
        if tool == "monitor"
            && matches!(
                window["tab"].as_str(),
                Some("Overview" | "Processes" | "Containers")
            )
        {
            next["tab"] = window["tab"].clone();
        }
        result.push(next);
    }
    let mut out = json!({"name":name,"windows":result,"active":map(&layout["active"]).unwrap_or_else(|| id(0))});
    let split = &layout["split"];
    if let (Some(first), Some(second), Some(ratio)) = (
        map(&split["first"]),
        map(&split["second"]),
        split["ratio"].as_u64(),
    ) {
        ensure!(
            first != second && (20..=80).contains(&ratio),
            Issue::Unreadable
        );
        out["split"] =
            json!({"first":first,"second":second,"ratio":ratio,"stacked":split["stacked"] == true});
    }
    Ok(out)
}
