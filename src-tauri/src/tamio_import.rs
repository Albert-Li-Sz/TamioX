//! Map Tamio 0.3.3's Swift records onto a private, uncommitted vault snapshot.
use crate::{
    keys, openssh,
    store::{Auth, Credential, Edit, Forward, Host, Identity, Snippet, Vault},
    tamio_sync::Extras,
};
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use zeroize::Zeroize;

const INVALID: &str = "Invalid Tamio data.";
type Attributes = BTreeMap<String, String>;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Machine {
    id: String,
    name: String,
    group: String,
    comment: String,
    remote_address: String,
    remote_port: String,
    associated_identity: Option<String>,
    last_banner: String,
    last_connection: Value,
    attachment: Attributes,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    #[serde(default)]
    id: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    group: String,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    authentic_automatically: bool,
    #[serde(default)]
    password: String,
    #[serde(default)]
    public_key: String,
    #[serde(default)]
    private_key: String,
    #[serde(default)]
    attachment: Attributes,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.password.zeroize();
        self.private_key.zeroize();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rule {
    id: String,
    forward_orientation: String,
    bind_port: i64,
    target_host: String,
    target_port: i64,
    using_machine: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Command {
    id: String,
    name: String,
    group: String,
    code: String,
    comment: String,
    attachment: Attributes,
}

impl From<Command> for Snippet {
    fn from(v: Command) -> Self {
        Self {
            id: v.id,
            name: v.name,
            group: v.group,
            code: v.code,
            comment: v.comment,
            symbol: v.attachment.get("sfAvatar").cloned().unwrap_or_default(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct ImportOptions {
    pub(crate) allow_legacy: bool,
    pub(crate) hosts: Option<bool>,
    pub(crate) identities: Option<bool>,
    pub(crate) snippets: Option<bool>,
    pub(crate) forwards: Option<bool>,
    pub(crate) list_records: bool,
    pub(crate) selected: Option<HashSet<String>>,
    pub(crate) refresh_existing: bool,
    pub(crate) review_startup: bool,
    pub(crate) startup: HashMap<String, String>,
    pub(crate) remove: HashSet<String>,
    pub(crate) known_hosts: bool,
    pub(crate) unpaired_keys: bool,
    pub(crate) preferences: bool,
    pub(crate) replace_preferences: bool,
    pub(crate) activity: bool,
    pub(crate) activity_details: bool,
}

impl ImportOptions {
    pub(crate) fn groups(&self) -> [bool; 4] {
        [self.hosts, self.identities, self.snippets, self.forwards].map(|v| v != Some(false))
    }

    fn selected(&self, id: &str) -> bool {
        self.selected.as_ref().is_none_or(|ids| ids.contains(id))
    }
}

pub(crate) fn swift_ms(value: &Value) -> u64 {
    // Foundation stores dates as seconds since 2001 in JSON and as dates in plists.
    if let Some(seconds) = value.as_f64() {
        if seconds != 0.0 && (-978_307_200.0..253_402_300_800.0).contains(&seconds) {
            return ((seconds + 978_307_200.0) * 1000.0).round() as u64;
        }
    }
    value
        .as_str()
        .and_then(|s| plist::Date::from_xml_format(s).ok())
        .and_then(|d| SystemTime::from(d).duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[derive(Default)]
pub(crate) struct TamioData {
    machines: Vec<Machine>,
    identities: Vec<Login>,
    snippets: Vec<Command>,
    forwards: Vec<Rule>,
    pub(crate) extras: Extras,
    deleted: Vec<(Kind, String)>,
    pub(crate) legacy: bool,
    pub(crate) pinned: Vec<String>,
}

// A missing group is normal if the user never saved that type of record.
// A present group must have the right shape, even when it has no items.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn decode_groups(
    machines: Option<&[u8]>,
    identities: Option<&[u8]>,
    snippets: Option<&[u8]>,
    forwards: Option<&[u8]>,
) -> Result<TamioData> {
    #[derive(Deserialize)]
    struct Group {
        machines: Option<Vec<Machine>>,
        identities: Option<Vec<Login>>,
        snippets: Option<Vec<Command>>,
        forwards: Option<Vec<Rule>>,
    }
    fn read<T>(
        bytes: Option<&[u8]>,
        field: impl FnOnce(Group) -> Option<Vec<T>>,
    ) -> Result<Vec<T>> {
        match bytes {
            None => Ok(Vec::new()),
            Some(b) => plist::from_bytes(b)
                .ok()
                .and_then(field)
                .ok_or_else(|| anyhow!(INVALID)),
        }
    }
    Ok(TamioData {
        machines: read(machines, |g| g.machines)?,
        identities: read(identities, |g| g.identities)?,
        snippets: read(snippets, |g| g.snippets)?,
        forwards: read(forwards, |g| g.forwards)?,
        ..Default::default()
    })
}

#[derive(Deserialize)]
struct Entry<T> {
    value: Option<T>,
    #[serde(default)]
    modified: Value,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SyncDocument {
    machines: BTreeMap<String, Entry<Machine>>,
    identities: BTreeMap<String, Entry<Login>>,
    snippets: BTreeMap<String, Entry<Command>>,
    port_forwards: BTreeMap<String, Entry<Rule>>,
    #[serde(flatten)]
    extras: Extras,
}

pub(crate) fn normalized(id: &str) -> Option<String> {
    Uuid::parse_str(id)
        .ok()
        .filter(|v| !v.is_nil())
        .map(|v| v.to_string())
}

pub(crate) fn decode_sync(plain: &[u8]) -> Result<TamioData> {
    fn live<T>(
        entries: BTreeMap<String, Entry<T>>,
        id: impl Fn(&T) -> &str,
        kind: Kind,
        deleted: &mut Vec<(Kind, String)>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        for (key, entry) in entries {
            if let Some(value) = entry.value {
                let key = normalized(&key).ok_or_else(|| anyhow!(INVALID))?;
                ensure!(normalized(id(&value)).as_ref() == Some(&key), INVALID);
                items.push(value);
            } else if swift_ms(&entry.modified) != 0 {
                deleted.push((kind, normalized(&key).ok_or_else(|| anyhow!(INVALID))?));
            }
        }
        Ok(items)
    }
    let d: SyncDocument = serde_json::from_slice(plain).map_err(|_| anyhow!(INVALID))?;
    let mut deleted = Vec::new();
    Ok(TamioData {
        machines: live(d.machines, |v| &v.id, Kind::Host, &mut deleted)?,
        identities: live(d.identities, |v| &v.id, Kind::Identity, &mut deleted)?,
        snippets: live(d.snippets, |v| &v.id, Kind::Snippet, &mut deleted)?,
        forwards: live(d.port_forwards, |v| &v.id, Kind::Forward, &mut deleted)?,
        deleted,
        extras: d.extras,
        ..Default::default()
    })
}

#[derive(Clone, Copy, Serialize, PartialEq)]
enum Kind {
    #[serde(rename = "Servers")]
    Host,
    #[serde(rename = "Identities")]
    Identity,
    #[serde(rename = "Snippets")]
    Snippet,
    #[serde(rename = "Port forwards")]
    Forward,
}

#[derive(Serialize)]
struct Record {
    id: String,
    kind: Kind,
    name: String,
    status: &'static str,
    selected: bool,
    deletion: bool,
}

#[derive(Serialize)]
struct Startup {
    host: String,
    label: String,
    endpoint: String,
    code: String,
    revision: String,
    enabled: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    pub(crate) hosts: usize,
    pub(crate) updated: usize,
    pub(crate) identities: usize,
    snippets: usize,
    forwards: usize,
    pub(crate) duplicates: usize,
    pub(crate) skipped: usize,
    pub(crate) disabled_startup: usize,
    skipped_proxy: usize,
    skipped_auth: usize,
    skipped_legacy_trust: usize,
    pub(crate) pending_auth: usize,
    pub(crate) proxies: usize,
    pub(crate) custom_agents: usize,
    pub(crate) auto_auth: usize,
    disabled_automatic: usize,
    pinned: usize,
    skipped_pins: usize,
    pub(crate) legacy: bool,
    pub(crate) known_hosts: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) conflicting_keys: BTreeMap<String, (String, String)>,
    pub(crate) preferences: BTreeMap<String, Value>,
    pub(crate) activity: usize,
    pub(crate) activity_limited: bool,
    refreshed: usize,
    removed: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    records: Vec<Record>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    startup: Vec<Startup>,
}

impl Summary {
    pub(crate) fn additions(&self) -> usize {
        self.hosts
            + self.updated
            + self.identities
            + self.snippets
            + self.forwards
            + self.known_hosts.len()
            + self.preferences.len()
            + self.activity
            + self.refreshed
            + self.removed
    }
    pub(crate) fn requires_review(&self) -> bool {
        self.legacy
            || self.proxies > 0
            || self.custom_agents > 0
            || self.auto_auth > 0
            || self.pinned > 0
            || !self.known_hosts.is_empty()
            || !self.preferences.is_empty()
            || self.activity > 0
            || self.refreshed > 0
            || self.removed > 0
            || self.startup.iter().any(|item| item.enabled)
    }

    fn record(
        &mut self,
        options: &ImportOptions,
        kind: Kind,
        id: &str,
        name: &str,
        group: &str,
        deletion: bool,
    ) -> bool {
        let selected = if deletion {
            options.remove.contains(id)
        } else {
            options.selected(id)
        };
        if options.list_records {
            // Only user-facing labels belong here. Never include login, proxy,
            // command, or credential fields in an import preview.
            let label = if group.trim().is_empty() {
                name.to_owned()
            } else {
                format!("{group} / {name}")
            };
            let name = if label.len() > 1024
                || label.contains("PRIVATE KEY-----")
                || label.chars().any(char::is_control)
            {
                String::new()
            } else {
                label
            };
            self.records.push(Record {
                id: id.into(),
                kind,
                name,
                selected,
                deletion,
                status: if selected {
                    "Skipped"
                } else if deletion {
                    "Deleted in source"
                } else {
                    "Excluded"
                },
            });
        }
        selected
    }

    fn status(&mut self, status: &'static str) {
        if let Some(record) = self.records.last_mut() {
            record.status = status;
        }
    }
    fn unsupported_auth(&mut self) {
        self.skipped += 1;
        self.skipped_auth += 1;
    }
}

enum Method {
    Agent(String, String),
    Shared(String),
    Private(Auth, Credential),
    Unsupported,
}

struct ImportedLogin {
    username: String,
    method: Method,
}

impl Login {
    fn credentials(&mut self) -> Option<(Auth, Credential)> {
        let mut secret = Credential::default();
        if !self.private_key.is_empty() {
            // Never interpret imported text as a path to read on this device.
            if !self.private_key.starts_with("-----BEGIN ")
                || !self.private_key.contains("PRIVATE KEY-----")
            {
                return None;
            }
            secret.value = std::mem::take(&mut self.private_key);
            if !secret.value.ends_with('\n') {
                secret.value.push('\n');
            }
            secret.passphrase = std::mem::take(&mut self.password);
            Some((Auth::Key, secret))
        } else if !self.password.is_empty() && self.public_key.is_empty() {
            secret.value = std::mem::take(&mut self.password);
            Some((Auth::Password, secret))
        } else {
            None
        }
    }

    fn import(
        mut self,
        dest: &mut Vault,
        ids: &HashSet<String>,
        counts: &mut Summary,
    ) -> Result<ImportedLogin> {
        let username = std::mem::take(&mut self.username);
        let private = self.attachment.get("private").is_some_and(|s| s == "1");
        let mut socket = self
            .attachment
            .get("agent.socket")
            .map(|s| s.trim().to_owned());
        if socket.as_deref()
            == Some("~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock")
        {
            socket = Some("1password".into());
        }
        let public_key = if self.public_key.is_empty() {
            Some(String::new())
        } else {
            keys::validate_public_key(&self.public_key).ok()
        };
        let credentials = if let Some(socket) = &socket {
            // A malformed key restriction must never become "offer every agent key".
            if public_key.is_some()
                && !socket.chars().any(char::is_control)
                && !socket.contains("PRIVATE KEY-----")
            {
                Some((Auth::Agent, None))
            } else {
                None
            }
        } else {
            self.credentials()
                .filter(|(_, s)| s.value.len() <= 1024 * 1024)
                .map(|(auth, secret)| (auth, Some(secret)))
        };
        let method = if let Some((auth, secret)) = credentials {
            let public_key = public_key.unwrap_or_default();
            let socket = socket.unwrap_or_default();
            if private {
                match secret {
                    Some(secret) => Method::Private(auth, secret),
                    None => Method::Agent(socket, public_key),
                }
            } else if ids.contains(&self.id) {
                counts.duplicates += 1;
                // A UUID collision must not bind a new server to an unrelated local secret.
                if let Some(existing) = dest.catalog.identities.iter().find(|i| {
                    normalized(&i.id).as_ref() == Some(&self.id)
                        && i.auth == auth
                        && i.agent_socket == socket
                        && (socket.is_empty() || !crate::ssh::agent_permitted(dest, &i.id, &socket))
                        && (auth != Auth::Agent || i.agent_key == public_key)
                        && dest.credentials.get(&i.id) == secret.as_ref()
                }) {
                    Method::Shared(existing.id.clone())
                } else {
                    Method::Unsupported
                }
            } else {
                let name = self
                    .attachment
                    .get("name")
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&username);
                let item = Identity {
                    id: self.id.clone(),
                    name: if name.trim().is_empty() {
                        format!("Tamio {}", &self.id[..8])
                    } else {
                        name.to_owned()
                    },
                    group: std::mem::take(&mut self.group),
                    comment: std::mem::take(&mut self.comment),
                    username: username.clone(),
                    agent_key: if auth == Auth::Agent {
                        public_key.clone()
                    } else {
                        String::new()
                    },
                    public_key,
                    agent_socket: socket.clone(),
                    auth,
                    ..Default::default()
                };
                if dest.edit(Edit::Identity(item), secret).is_ok() {
                    if let Some(path) = self.attachment.get("openssh.identity.path") {
                        openssh::remember_key_source(dest, &self.id, path);
                    }
                    counts.identities += 1;
                    counts.custom_agents += usize::from(!socket.is_empty());
                    counts.disabled_automatic += usize::from(self.authentic_automatically);
                    Method::Shared(self.id.clone())
                } else {
                    Method::Unsupported
                }
            }
        } else {
            Method::Unsupported
        };
        if matches!(method, Method::Unsupported) && !private && !ids.contains(&self.id) {
            counts.unsupported_auth();
        }
        Ok(ImportedLogin { username, method })
    }
}

impl TamioData {
    fn select_groups(&mut self, options: &ImportOptions) {
        let [hosts, identities, snippets, forwards] = options.groups();
        if !hosts {
            self.machines.clear();
        }
        if !identities {
            self.identities.clear();
        }
        if !snippets {
            self.snippets.clear();
        }
        if !forwards {
            self.forwards.clear();
        }
        self.deleted.retain(|(kind, _)| match kind {
            Kind::Host => hosts,
            Kind::Identity => identities,
            Kind::Snippet => snippets,
            Kind::Forward => forwards,
        });
    }

    fn validate(&mut self) -> Result<()> {
        let total = self.identities.len()
            + self.machines.len()
            + self.snippets.len()
            + self.forwards.len()
            + self.deleted.len()
            + self.extras.len();
        ensure!(total > 0, "No Tamio records found.");
        ensure!(
            total <= 50_000,
            "Tamio data is too large to import. Select fewer categories."
        );
        let mut ids = HashSet::new();
        for id in self
            .identities
            .iter_mut()
            .map(|i| &mut i.id)
            .chain(self.machines.iter_mut().map(|h| &mut h.id))
            .chain(self.snippets.iter_mut().map(|s| &mut s.id))
            .chain(self.forwards.iter_mut().map(|r| &mut r.id))
        {
            *id = normalized(id).ok_or_else(|| anyhow!(INVALID))?;
            ensure!(ids.insert(id.as_str()), INVALID);
        }
        for (_, id) in &self.deleted {
            ensure!(ids.insert(id.as_str()), INVALID);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn merge(self, dest: &mut Vault) -> Result<Summary> {
        self.merge_selected(dest, &ImportOptions::default())
    }

    pub(crate) fn merge_selected(
        mut self,
        dest: &mut Vault,
        options: &ImportOptions,
    ) -> Result<Summary> {
        // Also filter credentials from skipped or replaced identities. Neither
        // a preview label nor an old command should expose a login just because
        // that particular identity will not be in the destination vault.
        let mut redactions = Vault::default();
        if options.list_records || options.activity {
            redactions.credentials.clone_from(&dest.credentials);
            if let Some(sync) = dest.local.get("sync") {
                redactions.local.insert("sync".into(), sync.clone());
            }
            for (index, login) in self.identities.iter().enumerate() {
                if !login.password.is_empty() || !login.private_key.is_empty() {
                    redactions.credentials.insert(
                        format!("source:{index}"),
                        Credential {
                            value: login.private_key.clone(),
                            passphrase: login.password.clone(),
                        },
                    );
                }
            }
        }
        self.select_groups(options);
        self.validate()?;
        let mut counts = Summary {
            legacy: self.legacy,
            ..Default::default()
        };
        ensure!(
            !self.legacy || options.allow_legacy,
            "This Tamio data format is unsupported."
        );
        let has_automatic = self.identities.iter().any(|i| {
            options.selected(&i.id)
                && i.authentic_automatically
                && !i.attachment.get("private").is_some_and(|s| s == "1")
        });
        let private: HashSet<_> = self
            .identities
            .iter()
            .filter(|i| i.attachment.get("private").is_some_and(|s| s == "1"))
            .map(|i| i.id.as_str())
            .collect();
        let mut used_private = HashSet::new();
        for machine in &self.machines {
            if !machine.attachment.get("auth").is_some_and(|s| s == "none") {
                if let Some(id) = machine.associated_identity.as_deref().and_then(normalized) {
                    ensure!(
                        !private.contains(id.as_str()) || used_private.insert(id),
                        INVALID
                    );
                }
            }
        }
        let c = &dest.catalog;
        let ids: HashSet<_> = c
            .hosts
            .iter()
            .map(|h| &h.id)
            .chain(c.identities.iter().map(|i| &i.id))
            .chain(c.snippets.iter().map(|s| &s.id))
            .chain(c.forwards.iter().map(|f| &f.id))
            .filter_map(|id| normalized(id))
            .collect();
        let refresh = options.refresh_existing && !self.legacy;
        let mut logins = HashMap::new();
        for login in self.identities {
            let private = login.attachment.get("private").is_some_and(|s| s == "1");
            if !private
                && !counts.record(
                    options,
                    Kind::Identity,
                    &login.id,
                    login.attachment.get("name").map_or("", String::as_str),
                    &login.group,
                    false,
                )
            {
                logins.insert(
                    login.id.clone(),
                    ImportedLogin {
                        username: login.username.clone(),
                        method: Method::Unsupported,
                    },
                );
                continue;
            }
            let id = login.id.clone();
            let imported = login.import(dest, &ids, &mut counts)?;
            if !private {
                counts.status(if ids.contains(&id) {
                    "Kept local"
                } else if matches!(imported.method, Method::Unsupported) {
                    "Unsupported authentication"
                } else {
                    "Add"
                });
            }
            logins.insert(id, imported);
        }
        let review_startup = options.review_startup && options.list_records && !self.legacy;
        let mut commands = HashMap::new();
        for item in self.snippets {
            if !counts.record(
                options,
                Kind::Snippet,
                &item.id,
                &item.name,
                &item.group,
                false,
            ) {
                continue;
            }
            let snippet: Snippet = item.into();
            if review_startup
                && !snippet.code.trim().is_empty()
                && snippet.code.len() <= 4096
                && !snippet.code.chars().any(|c| {
                    (c.is_control() && !matches!(c, '\n' | '\t'))
                        || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
                })
            {
                let mut review = crate::agent::Step {
                    detail: snippet.code.clone(),
                    ..Default::default()
                };
                crate::agent::scrub_activity(&redactions, &mut review);
                if review.detail == snippet.code && review.detail != "[redacted]" {
                    commands.insert(snippet.id.clone(), review.detail);
                }
            }
            if snippet.name.trim().is_empty() {
                counts.skipped += 1;
            } else if refresh
                && dest
                    .catalog
                    .snippets
                    .iter()
                    .any(|s| s.id == snippet.id && s != &snippet)
            {
                // A command replacement must never grant permission to run the new text.
                let changed = dest
                    .catalog
                    .snippets
                    .iter()
                    .any(|s| s.id == snippet.id && s.code != snippet.code);
                let id = snippet.id.clone();
                if dest.edit(Edit::Snippet(snippet), None).is_ok() {
                    if changed {
                        for h in dest.catalog.hosts.iter_mut().filter(|h| h.startup == id) {
                            h.startup.clear();
                            counts.disabled_startup += 1;
                        }
                    }
                    counts.refreshed += 1;
                    counts.status("Update");
                } else {
                    counts.skipped += 1;
                }
            } else if ids.contains(&snippet.id) {
                counts.duplicates += 1;
                counts.status("Kept local");
            } else if dest.edit(Edit::Snippet(snippet), None).is_err() {
                counts.skipped += 1;
            } else {
                counts.snippets += 1;
                counts.status("Add");
            }
        }
        let mut allowed_hosts = HashMap::new();
        // A local snippet with the same UUID but different text is not the
        // reviewed command, even if the imported server refers to its ID.
        commands.retain(|id, code| {
            dest.catalog
                .snippets
                .iter()
                .any(|s| s.id == *id && s.code == *code)
        });
        let mut startup_budget = 1024 * 1024usize;
        let pins: HashSet<_> = self.pinned.iter().collect();
        let mut ready_to_pin = HashSet::new();
        for machine in self.machines {
            let selected = counts.record(
                options,
                Kind::Host,
                &machine.id,
                &machine.name,
                &machine.group,
                false,
            );
            let attr = &machine.attachment;
            let no_auth = attr.get("auth").is_some_and(|s| s == "none");
            let login = machine
                .associated_identity
                .as_deref()
                .filter(|_| !no_auth)
                .and_then(normalized)
                .and_then(|key| logins.get(&key));
            let auto = !no_auth && machine.associated_identity.is_none() && has_automatic;
            let username = attr
                .get("username")
                .filter(|s| !s.is_empty())
                .or_else(|| login.map(|l| &l.username).filter(|s| !s.is_empty()))
                .cloned()
                .unwrap_or_else(|| {
                    if auto {
                        String::new()
                    } else {
                        "root".to_owned()
                    }
                });
            let addr = machine.remote_address.trim();
            let mut host = Host {
                pinned: !self.legacy && pins.contains(&machine.id),
                id: machine.id,
                integration: attr.get("shell.integration").is_some_and(|v| v == "1"),
                banner: machine.last_banner,
                last_used: swift_ms(&machine.last_connection),
                proxy: attr
                    .get("proxy.command")
                    .map(|s| s.trim().into())
                    .unwrap_or_default(),
                username,
                address: addr
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(addr)
                    .to_owned(),
                port: machine.remote_port.trim().parse().unwrap_or_default(),
                name: machine.name,
                group: machine.group,
                comment: machine.comment,
                tags: attr.get("tags").cloned().unwrap_or_default(),
                folder: attr
                    .get("sftp.login.path")
                    .filter(|p| !p.trim().is_empty() && p.trim() != "/")
                    .cloned()
                    .unwrap_or_default(),
                ..Host::default()
            };
            if !selected && !ids.contains(&host.id) {
                continue;
            }
            if !host.proxy.is_empty() && !openssh::valid_proxy(&host.proxy, &host.address) {
                if !selected {
                    continue;
                }
                counts.skipped += 1;
                counts.skipped_proxy += 1;
                counts.status("Unsupported proxy routes");
                continue;
            }
            let endpoint = host.endpoint();
            // Tamio permits independent profiles for the same user and endpoint.
            // Only reuse a matching UUID, and only on an unchanged route.
            if ids.contains(&host.id) {
                if let Some(existing) = dest.catalog.hosts.iter_mut().find(|h| {
                    h.id.eq_ignore_ascii_case(&host.id)
                        && h.username == host.username
                        && h.endpoint() == endpoint
                        && h.proxy == host.proxy
                }) {
                    allowed_hosts.insert(host.id, existing.id.clone());
                    if selected && refresh {
                        let old = existing.clone();
                        if !host.name.trim().is_empty() {
                            existing.name = host.name;
                        }
                        existing.group = host.group;
                        existing.tags = host.tags;
                        existing.comment = host.comment;
                        existing.folder = host.folder;
                        if *existing != old {
                            counts.refreshed += 1;
                            counts.status("Update");
                            continue;
                        }
                    }
                }
                if selected {
                    counts.duplicates += 1;
                    counts.status("Kept local");
                }
                continue;
            }
            // Host keys are shared across usernames. A legacy record without
            // integrity protection must not inherit trust for another login.
            if self.legacy && dest.catalog.known.contains_key(&endpoint) {
                counts.skipped += 1;
                counts.skipped_legacy_trust += 1;
                counts.status("Legacy servers skipped because the address is already trusted");
                continue;
            }
            let mut secret = None;
            if no_auth {
                host.auth = Auth::None;
            } else {
                // Tamio's automatic list of identities is not the system SSH agent.
                match login.map(|l| &l.method) {
                    Some(Method::Shared(id)) => {
                        host.auth = Auth::Identity;
                        host.identity = id.clone();
                    }
                    Some(Method::Private(auth, credential)) => {
                        host.auth = auth.clone();
                        secret = Some(credential.clone());
                    }
                    Some(Method::Agent(socket, key)) => {
                        host.auth = Auth::Agent;
                        host.agent_socket.clone_from(socket);
                        host.agent_key.clone_from(key);
                    }
                    None if auto => host.auth = Auth::Auto,
                    Some(Method::Unsupported) | None => host.auth = Auth::Pending,
                }
            }
            // Imported commands stay in Snippets until explicitly enabled by the user.
            let startup = attr.get("startup.snippet").is_some_and(|s| !s.is_empty());
            let pending = host.auth == Auth::Pending;
            if host.name.trim().is_empty() {
                host.name = host.address.clone();
            }
            let id = host.id.clone();
            let mut startup_review = None;
            if let Some(snippet) = attr.get("startup.snippet").and_then(|v| normalized(v)) {
                if let Some(code) = commands
                    .get(&snippet)
                    .filter(|code| code.len() <= startup_budget)
                {
                    use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
                    use sha2::{Digest, Sha256};
                    // Re-reading a file after the user makes a selection must
                    // not transfer consent to changed commands or login targets.
                    let revision = STANDARD_NO_PAD.encode(Sha256::digest(serde_json::to_vec(&(
                        &id,
                        &host.username,
                        &endpoint,
                        &host.proxy,
                        &snippet,
                        code,
                    ))?));
                    let enabled = options.startup.get(&id) == Some(&revision);
                    if enabled {
                        host.startup = snippet;
                    }
                    startup_review = Some(Startup {
                        host: id.clone(),
                        label: String::new(),
                        endpoint: endpoint.clone(),
                        code: code.clone(),
                        revision,
                        enabled,
                    });
                }
            }
            let (proxy, custom, automatic, pinned) = (
                !host.proxy.is_empty(),
                !host.agent_socket.is_empty(),
                host.auth == Auth::Auto,
                host.pinned,
            );
            if host.username.contains(['\0', '\r', '\n'])
                || dest.edit(Edit::Host(host), secret).is_err()
            {
                counts.skipped += 1;
                continue;
            }
            if pinned && !pending && dest.login(&id).is_ok() {
                ready_to_pin.insert(id.clone());
            } else if pinned {
                counts.skipped_pins += 1;
            }
            if let (Some(source), Some(alias)) = (
                attr.get("openssh.config.path"),
                attr.get("openssh.config.alias"),
            ) {
                openssh::remember_source(
                    dest,
                    &id,
                    source,
                    alias,
                    attr.get("openssh.config.location")
                        .map(String::as_str)
                        .unwrap_or_default(),
                );
            }
            allowed_hosts.insert(id.clone(), id);
            counts.status(if pending {
                "Set up authentication"
            } else {
                "Add"
            });
            counts.proxies += usize::from(proxy);
            counts.custom_agents += usize::from(custom);
            counts.auto_auth += usize::from(automatic);
            counts.hosts += 1;
            counts.pending_auth += usize::from(pending);
            counts.disabled_startup +=
                usize::from(startup && !startup_review.as_ref().is_some_and(|v| v.enabled));
            if let Some(review) = startup_review {
                startup_budget -= review.code.len();
                counts.startup.push(review);
            }
        }
        // Recreate eligible Mac pins in the original menu order, after existing
        // local pins. This preview needs separate confirmation before commit.
        for id in self.pinned.into_iter().filter(|id| ready_to_pin.remove(id)) {
            dest.edit(Edit::Pin { id, pinned: true }, None)?;
            counts.pinned += 1;
        }
        for rule in self.forwards {
            if !counts.record(
                options,
                Kind::Forward,
                &rule.id,
                &format!("{} → {}", rule.bind_port, rule.target_port),
                "",
                false,
            ) {
                continue;
            }
            if !refresh && ids.contains(&rule.id) {
                counts.duplicates += 1;
                counts.status("Kept local");
                continue;
            }
            let Some(host) = rule
                .using_machine
                .as_deref()
                .and_then(normalized)
                .and_then(|id| allowed_hosts.get(&id).cloned())
            else {
                counts.skipped += 1;
                counts.status("No matching server");
                continue;
            };
            let remote = match rule.forward_orientation.as_str() {
                "Local" => false,
                "Remote" => true,
                _ => {
                    counts.skipped += 1;
                    continue;
                }
            };
            let (Ok(listen), Ok(port)) = (
                u16::try_from(rule.bind_port),
                u16::try_from(rule.target_port),
            ) else {
                counts.skipped += 1;
                continue;
            };
            let item = Forward {
                id: rule.id,
                host,
                name: format!(
                    "{} → {}:{}",
                    rule.bind_port, rule.target_host, rule.target_port
                ),
                remote,
                listen,
                destination: rule.target_host,
                port,
            };
            let existing = ids.contains(&item.id);
            if existing
                && !dest
                    .catalog
                    .forwards
                    .iter()
                    .any(|f| f.id == item.id && f.host == item.host && f != &item)
            {
                counts.duplicates += 1;
                counts.status("Kept local");
                continue;
            }
            if item.destination.chars().any(char::is_whitespace)
                || item.destination.contains('\0')
                || dest.edit(item.into_saved_edit(), None).is_err()
            {
                counts.skipped += 1;
            } else if existing {
                counts.refreshed += 1;
                counts.status(if port == 0 {
                    "Update as draft"
                } else {
                    "Update"
                });
            } else {
                counts.forwards += 1;
                counts.status(if port == 0 { "Add as draft" } else { "Add" });
            }
        }
        if !self.legacy {
            // A tombstone only proposes a deletion. The user must select it
            // individually and confirm the resulting preview before commit.
            self.deleted.sort_by_key(|(kind, _)| match kind {
                Kind::Forward => 0,
                Kind::Host => 1,
                _ => 2,
            });
            for (kind, id) in self.deleted {
                let c = &dest.catalog;
                let name = match kind {
                    Kind::Host => c.hosts.iter().find(|h| h.id == id).map(|h| &h.name),
                    Kind::Identity => c.identities.iter().find(|i| i.id == id).map(|i| &i.name),
                    Kind::Snippet => c.snippets.iter().find(|s| s.id == id).map(|s| &s.name),
                    Kind::Forward => c.forwards.iter().find(|f| f.id == id).map(|f| &f.name),
                };
                let Some(name) = name else {
                    continue;
                };
                if !counts.record(options, kind, &id, name, "", true) {
                    continue;
                }
                // Do not detach any forward that the user did not review.
                if c.forwards.iter().any(|f| f.host == id)
                    || c.hosts.iter().any(|h| h.startup == id)
                    || dest.edit(Edit::Delete(id), None).is_err()
                {
                    counts.skipped += 1;
                    counts.status("Still in use");
                } else {
                    counts.removed += 1;
                    counts.status("Delete");
                }
            }
            if options.activity && options.hosts == Some(false) {
                // Activity is display-only. Match its original UUID even when
                // reading the machine group is disabled for this batch.
                allowed_hosts.extend(
                    dest.catalog
                        .hosts
                        .iter()
                        .map(|h| (h.id.to_ascii_lowercase(), h.id.clone())),
                );
            }
            self.extras
                .apply(dest, options, &mut counts, &allowed_hosts, &redactions)?;
        }
        if !counts.records.is_empty() {
            let mut labels = crate::agent::Step {
                host_names: counts
                    .records
                    .iter_mut()
                    .map(|r| std::mem::take(&mut r.name))
                    .chain(
                        counts
                            .startup
                            .iter_mut()
                            .map(|s| std::mem::take(&mut s.endpoint)),
                    )
                    .collect(),
                ..Default::default()
            };
            crate::agent::scrub_activity(&redactions, &mut labels);
            let mut names = labels.host_names.into_iter();
            for (record, name) in counts.records.iter_mut().zip(&mut names) {
                record.name = name;
            }
            let labels: HashMap<_, _> = counts.records.iter().map(|r| (&r.id, &r.name)).collect();
            for (review, endpoint) in counts.startup.iter_mut().zip(names) {
                review.label.clone_from(labels[&review.host]);
                review.endpoint = endpoint;
            }
        }
        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn id() -> String {
        Uuid::new_v4().to_string().to_uppercase()
    }
    fn read(doc: &Value) -> Result<TamioData> {
        decode_sync(&serde_json::to_vec(doc)?)
    }

    #[test]
    fn same_endpoint_profiles_keep_distinct_routes_forwards_and_pin_order() -> Result<()> {
        let (a, b, c, f) = (id(), id(), id(), id());
        let doc = json!({
            "machines":{
                &a:{"value":{"id":a,"name":"First","remoteAddress":"same.test","remotePort":"22","attachment":{"auth":"none"}}},
                &b:{"value":{"id":b,"name":"Relay","remoteAddress":"same.test","remotePort":"22","attachment":{"auth":"none","proxy.command":"nc %h %p"}}},
                &c:{"value":{"id":c,"name":"Second","remoteAddress":"same.test","remotePort":"22","attachment":{"auth":"none"}}}
            },
            "portForwards":{&f:{"value":{"id":f,"forwardOrientation":"Local","bindPort":8080,"targetHost":"localhost","targetPort":80,"usingMachine":b}}}
        });
        let mut vault = Vault::default();
        let mut data = read(&doc)?;
        let order = vec![c.to_lowercase(), a.to_lowercase()];
        data.pinned.clone_from(&order);
        let summary = data.merge(&mut vault)?;
        assert_eq!((summary.hosts, summary.forwards, summary.pinned), (3, 1, 2));
        assert_eq!(vault.catalog.forwards[0].host, b.to_lowercase());
        assert_eq!(vault.local["pinOrder"], json!(order));
        assert_eq!(read(&doc)?.merge(&mut vault)?.duplicates, 4);
        Ok(())
    }

    #[test]
    fn selective_preview_hides_logins_and_keeps_empty_drafts() -> Result<()> {
        let (a, b, i, s, secret) = (id(), id(), id(), id(), id());
        let doc = json!({
            "machines":{
                &a:{"value":{"id":a,"name":"Included","remoteAddress":"a.test","remotePort":"22","associatedIdentity":i}},
                &b:{"value":{"id":b,"name":"Other","remoteAddress":"b.test","remotePort":"22"}}
            },
            "identities":{&i:{"value":{"id":i,"attachment":{"name":secret},"password":secret}}},
            "snippets":{&s:{"value":{"id":s,"name":"Draft","code":""}}}
        });
        let options = ImportOptions {
            list_records: true,
            selected: Some(HashSet::from([a.to_lowercase(), s.to_lowercase()])),
            ..Default::default()
        };
        let mut vault = Vault::default();
        let summary = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!(
            (summary.hosts, summary.pending_auth, summary.snippets),
            (1, 1, 1)
        );
        assert!(vault.credentials.is_empty() && vault.catalog.identities.is_empty());
        assert!(vault.catalog.snippets[0].code.is_empty());
        assert!(vault.host(&b.to_lowercase()).is_err());
        assert_eq!(summary.records.len(), 4);
        let preview = serde_json::to_string(&summary)?;
        assert!(!preview.contains(&secret));
        assert!(!preview.contains("a.test"));
        assert!(preview.contains("Excluded"));
        Ok(())
    }

    #[test]
    fn explicit_startup_approval_binds_to_the_reviewed_command_and_target() -> Result<()> {
        let (h, s, i, secret) = (id(), id(), id(), id());
        let mut doc = json!({
            "machines":{&h:{"value":{"id":h,"name":"New","remoteAddress":"first.test","remotePort":"22","attachment":{"startup.snippet":s}}}},
            "identities":{&i:{"value":{"id":i,"password":secret}}},
            "snippets":{&s:{"value":{"id":s,"name":"Setup","code":"echo demo"}}}
        });
        let mut options = ImportOptions {
            list_records: true,
            review_startup: true,
            ..Default::default()
        };
        let mut vault = Vault::default();
        let review = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!(review.startup.len(), 1);
        assert_eq!(review.startup[0].code, "echo demo");
        assert!(vault.catalog.hosts[0].startup.is_empty());
        options
            .startup
            .insert(h.to_lowercase(), review.startup[0].revision.clone());
        let mut vault = Vault::default();
        let confirmed = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert!(confirmed.requires_review());
        assert_eq!(vault.catalog.hosts[0].startup, s.to_lowercase());
        assert_eq!(confirmed.disabled_startup, 0);
        doc["machines"][&h]["value"]["remoteAddress"] = json!("second.test");
        let mut changed = Vault::default();
        assert_eq!(
            read(&doc)?
                .merge_selected(&mut changed, &options)?
                .disabled_startup,
            1
        );
        assert!(changed.catalog.hosts[0].startup.is_empty());
        doc["machines"][&h]["value"]["remoteAddress"] = json!("first.test");
        doc["snippets"][&s]["value"]["code"] = json!("echo changed");
        let mut changed = Vault::default();
        assert_eq!(
            read(&doc)?
                .merge_selected(&mut changed, &options)?
                .disabled_startup,
            1
        );
        assert!(changed.catalog.hosts[0].startup.is_empty());
        doc["snippets"][&s]["value"]["code"] = json!(secret);
        let review = read(&doc)?.merge_selected(&mut Vault::default(), &options)?;
        assert!(review.startup.is_empty());
        assert!(!serde_json::to_string(&review)?.contains(&secret));
        Ok(())
    }

    #[test]
    fn reimport_changes_only_reviewed_records_and_protects_startup_and_routes() -> Result<()> {
        let (h, s, f, i) = (id(), id(), id(), id());
        let mut doc = json!({
            "machines":{&h:{"value":{"id":h,"name":"First","remoteAddress":"same.test","remotePort":"22","associatedIdentity":i}}},
            "identities":{&i:{"value":{"id":i,"password":id()}}},
            "snippets":{&s:{"value":{"id":s,"name":"First","code":"echo old"}}},
            "portForwards":{&f:{"value":{"id":f,"forwardOrientation":"Local","bindPort":8888,"targetHost":"localhost","targetPort":80,"usingMachine":h}}}
        });
        let mut vault = Vault::default();
        read(&doc)?.merge(&mut vault)?;
        vault.catalog.hosts[0].startup = s.to_lowercase();
        let original = vault.credentials.clone();
        doc["machines"][&h]["value"]["name"] = json!("Second");
        doc["identities"][&i]["value"]["password"] = json!(id());
        doc["snippets"][&s]["value"]["code"] = json!("echo new");
        doc["portForwards"][&f]["value"]["targetPort"] = json!(443);
        assert_eq!(read(&doc)?.merge(&mut vault)?.additions(), 0);
        let mut options = ImportOptions {
            list_records: true,
            refresh_existing: true,
            ..Default::default()
        };
        let summary = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!((summary.refreshed, summary.disabled_startup), (3, 1));
        assert!(summary.requires_review() && vault.credentials == original);
        assert_eq!(vault.catalog.hosts[0].name, "Second");
        assert!(vault.catalog.hosts[0].startup.is_empty());
        assert_eq!(vault.catalog.forwards[0].port, 443);
        assert_eq!(vault.catalog.snippets[0].code, "echo new");
        doc["machines"][&h] = json!({"modified": 600000000});
        doc["portForwards"][&f] = json!({"modified": 600000000});
        assert_eq!(read(&doc)?.merge_selected(&mut vault, &options)?.removed, 0);
        options.remove.insert(h.to_lowercase());
        assert_eq!(read(&doc)?.merge_selected(&mut vault, &options)?.removed, 0);
        assert_eq!(vault.catalog.forwards[0].host, h.to_lowercase());
        options.remove.insert(f.to_lowercase());
        let changes = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert!(changes.requires_review());
        assert_eq!(changes.removed, 2);
        assert!(vault.catalog.hosts.is_empty() && vault.catalog.forwards.is_empty());
        Ok(())
    }

    #[test]
    fn independent_keys_and_overriding_settings_require_explicit_review() -> Result<()> {
        let (k, bad, a, b, c) = (id(), id(), id(), id(), id());
        let (_, public) = keys::generate_ed25519(String::new())?;
        let doc = json!({
            "knownHosts":{
                &k:{"value":{"id":k,"name":"[orphan.test]:22","line":public}},
                &bad:{"value":{"id":bad,"name":"[orphan.test]:0","line":public}}
            },
            "preferences":{
                &a:{"value":{"id":a,"key":"sb.moe.tamio.disableConformation","value":{"bool":{"_0":true}}}},
                &b:{"value":{"id":b,"key":"sb.moe.tamio.liveStatus","value":{"bool":{"_0":true}}}},
                &c:{"value":{"id":c,"key":"sb.moe.tamio.appearance","value":{"string":{"_0":"dark"}}}}
            }
        });
        let mut vault = Vault::default();
        vault.local.insert(
            "preferences".into(),
            json!({"theme":"light","monitor":false}),
        );
        let mut options = ImportOptions {
            preferences: true,
            known_hosts: true,
            ..Default::default()
        };
        let first = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!(first.preferences.len(), 1);
        assert_eq!(first.preferences["confirmClose"], false);
        assert!(first.known_hosts.is_empty() && first.requires_review());
        options.replace_preferences = true;
        options.unpaired_keys = true;
        let reviewed = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!(reviewed.known_hosts.len(), 1);
        assert_eq!(reviewed.preferences["theme"], "dark");
        assert_eq!(reviewed.preferences["monitor"], true);
        assert!(reviewed.requires_review());
        let existing = keys::fingerprint(b"preserve this");
        vault
            .catalog
            .known
            .insert("[orphan.test]:22".into(), existing.clone());
        assert_eq!(
            read(&doc)?
                .merge_selected(&mut vault, &options)?
                .additions(),
            0
        );
        assert_eq!(vault.catalog.known["[orphan.test]:22"], existing);
        let conflicts = read(&doc)?.merge_selected(&mut vault, &options)?;
        let (local, imported) = &conflicts.conflicting_keys["[orphan.test]:22"];
        assert_eq!(local, &existing);
        assert_eq!(imported, &reviewed.known_hosts["[orphan.test]:22"]);
        Ok(())
    }

    #[test]
    fn activity_details_are_opt_in_redacted_and_bounded_by_character() -> Result<()> {
        let (a, i, h, secret) = (id(), id(), id(), id());
        let doc = json!({
            "machines":{&h:{"value":{"id":h,"remoteAddress":"example.test","remotePort":"22"}}},
            "identities":{&i:{"value":{"id":i,"password":secret}}},
            "activity":[{"id":a,"date":"2025-04-05T14:00:00Z","device":"mac","client":"cli","hosts":[h],"hostNames":["example"],"task":"demo",
                "steps":[{"date":"2025-04-05T14:00:01Z","tool":"run_command","summary":"one","outcome":"ok","detail":"echo demo",
                    "results":[{"host":"example","exitCode":0,"tail":"好".repeat(701)}]},
                {"date":"2025-04-05T14:00:02Z","tool":"run_command","summary":"two","detail":secret,"outcome":"ok",
                    "results":[{"host":"example","exitCode":0,"tail":secret}]}]}]
        });
        let mut vault = Vault::default();
        let options = ImportOptions {
            activity: true,
            activity_details: true,
            selected: Some(HashSet::from([h.to_lowercase()])),
            ..Default::default()
        };
        let summary = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!(summary.activity, 2);
        assert!(vault.credentials.is_empty() && summary.requires_review());
        assert!(!serde_json::to_string(&vault.catalog)?.contains(&secret));
        let step = &vault.catalog.activity[0];
        assert_eq!(step.detail, "echo demo");
        assert_eq!(step.results[0].tail.chars().count(), 600);
        assert_eq!(step.results[0].host, h.to_lowercase());
        assert_eq!(step.task_id, a.to_lowercase());
        assert!(step.task_time < step.time);
        assert_eq!(
            read(&doc)?.merge_selected(&mut vault, &options)?.activity,
            0
        );
        Ok(())
    }

    #[test]
    fn swift_groups_require_their_own_container_and_allow_missing_kinds() -> Result<()> {
        let machine = id();
        let mut bytes = Vec::new();
        plist::to_writer_binary(
            &mut bytes,
            &json!({"machines":[{
                "id":machine,"remoteAddress":"[2001:db8::1]","remotePort":"2222",
                "attachment":{"username":"test","auth":"none","tags":"blue,prod","sftp.login.path":"/srv"}
            }]}),
        )?;
        let mut v = Vault::default();
        let data = decode_groups(Some(&bytes), None, None, None)?;
        assert_eq!(data.merge(&mut v)?.hosts, 1);
        let host = v.host(&machine.to_lowercase())?;
        assert_eq!(host.address, "2001:db8::1");
        assert_eq!(host.port, 2222);
        assert_eq!(host.folder, "/srv");
        assert_eq!(host.tags, "blue,prod");
        assert_eq!(host.username, "test");
        assert!(host.auth == Auth::None);
        assert!(decode_groups(None, Some(&bytes), None, None).is_err());
        Ok(())
    }

    #[test]
    fn preserves_private_and_shared_logins_without_exposing_or_replacing_them() -> Result<()> {
        let (a, b, i, j, s, f) = (id(), id(), id(), id(), id(), id());
        let secret = id();
        let mut doc = json!({
            "identities":{
                &i:{"value":{"id":i,"password":secret,"privateKey":"","publicKey":"","username":"legacy","attachment":{"name":"Shared"}}},
                &j:{"value":{"id":j,"password":id(),"privateKey":"","publicKey":"","attachment":{"private":"1"}}}
            },
            "machines":{
                &a:{"value":{"id":a,"remoteAddress":"a.test","remotePort":"22","associatedIdentity":i.to_lowercase(),"attachment":{"startup.snippet":s}}},
                &b:{"value":{"id":b,"remoteAddress":"b.test","remotePort":"22","associatedIdentity":j,"attachment":{"username":"ops"}}},
                id():{"modified":42}
            },
            "snippets":{&s:{"value":{"id":s,"name":"Welcome","group":"","code":"echo welcome"}}},
            "portForwards":{&f:{"value":{"id":f,"forwardOrientation":"Remote","bindPort":8000,"targetHost":"localhost","targetPort":80,"usingMachine":a}}},
            "knownHosts":{id():{"value":{}}},"activity":[{}]
        });
        let mut v = Vault::default();
        let counts = read(&doc)?.merge(&mut v)?;
        assert_eq!(counts.additions(), 5);
        assert_eq!(counts.disabled_startup, 1);
        assert_eq!(v.credentials.len(), 2);
        assert_eq!(v.catalog.identities.len(), 1);
        let first = v.login(&a.to_lowercase())?;
        assert_eq!(first.host.username, "legacy");
        assert!(first.secret.value == secret);
        assert!(first.host.startup.is_empty() && first.pin.is_none());
        let other = v.host(&b.to_lowercase())?;
        assert!(other.auth == Auth::Password && other.identity.is_empty());
        assert_eq!(v.catalog.forwards[0].host, a.to_lowercase());
        assert!(v.catalog.forwards[0].remote);
        assert!(v.catalog.known.is_empty() && v.catalog.activity.is_empty());
        assert!(!serde_json::to_string(&v.catalog)?.contains(&secret));
        assert!(!serde_json::to_string(&counts)?.contains(&secret));
        let again = read(&doc)?.merge(&mut v)?;
        assert_eq!((again.additions(), again.duplicates), (0, 5));

        doc["identities"][&i]["value"]["password"] = json!(id());
        let new_host = id();
        doc["machines"][&new_host] = json!({"value":{"id":new_host,"remoteAddress":"new.test","remotePort":"22","associatedIdentity":i}});
        let count = read(&doc)?.merge(&mut v)?;
        assert_eq!(count.pending_auth, 1);
        assert!(v.login(&new_host.to_lowercase()).is_err());
        assert!(v.login(&a.to_lowercase())?.secret.value == secret);
        Ok(())
    }

    #[test]
    fn legacy_data_must_not_reuse_existing_host_trust() -> Result<()> {
        let (h, i) = (id(), id());
        let doc = json!({
            "identities":{&i:{"value":{"id":i,"password":id(),"attachment":{"private":"1"}}}},
            "machines":{&h:{"value":{"id":h,"remoteAddress":"KNOWN.test","remotePort":"22","associatedIdentity":i}}}
        });
        let mut v = Vault::default();
        v.catalog
            .known
            .insert("[known.test]:22".into(), keys::fingerprint(b"known"));
        let mut imported = read(&doc)?;
        imported.legacy = true;
        imported.pinned.push(h.to_lowercase());
        let counts = imported.merge_selected(
            &mut v,
            &ImportOptions {
                allow_legacy: true,
                ..Default::default()
            },
        )?;
        assert_eq!((counts.additions(), counts.skipped_legacy_trust), (0, 1));
        assert!(v.catalog.hosts.is_empty() && v.credentials.is_empty());
        assert!(counts.requires_review());
        Ok(())
    }

    #[test]
    fn zero_target_port_imports_as_a_draft_but_invalid_targets_are_skipped() -> Result<()> {
        let (h, f, bad, overflow) = (id(), id(), id(), id());
        let doc = json!({
            "machines":{&h:{"value":{"id":h,"remoteAddress":"example.test","remotePort":"22"}}},
            "portForwards":{
                &f:{"value":{"id":f,"forwardOrientation":"Remote","bindPort":0,"targetHost":"[::1]","targetPort":0,"usingMachine":h}},
                &bad:{"value":{"id":bad,"forwardOrientation":"Local","bindPort":123,"targetHost":"bad host","targetPort":0,"usingMachine":h}},
                &overflow:{"value":{"id":overflow,"forwardOrientation":"Local","bindPort":123,"targetHost":"localhost","targetPort":65536,"usingMachine":h}}
            }
        });
        let mut vault = Vault::default();
        let options = ImportOptions {
            list_records: true,
            ..Default::default()
        };
        let summary = read(&doc)?.merge_selected(&mut vault, &options)?;
        assert_eq!((summary.forwards, summary.skipped), (1, 2));
        let draft = &vault.catalog.forwards[0];
        assert_eq!(draft.id, f.to_lowercase());
        assert_eq!(draft.host, h.to_lowercase());
        assert!(draft.remote && draft.listen == 0 && draft.port == 0);
        assert_eq!(draft.stored_address(), Some("::1"));
        assert!(draft.target_address().is_none());
        assert!(summary
            .records
            .iter()
            .any(|r| r.id == draft.id && r.status == "Add as draft"));
        Ok(())
    }

    #[test]
    fn forward_cannot_attach_to_existing_host_on_a_different_route() -> Result<()> {
        let (h, f) = (id(), id());
        let mut v = Vault::default();
        let mut doc = json!({
            "machines":{&h:{"value":{"id":h,"remoteAddress":"example.test","remotePort":"22"}}},
        });
        read(&doc)?.merge(&mut v)?;
        doc["machines"][&h]["value"]["attachment"] = json!({"proxy.command":"ssh relay -W %h:%p"});
        doc["portForwards"] = json!({&f:{"value":{
            "id":f,"forwardOrientation":"Local","bindPort":8080,"targetHost":"localhost","targetPort":80,"usingMachine":h
        }}});
        let counts = read(&doc)?.merge(&mut v)?;
        assert_eq!(
            (counts.duplicates, counts.skipped, counts.additions()),
            (1, 1, 0)
        );
        assert!(v.catalog.forwards.is_empty());
        Ok(())
    }

    #[test]
    fn never_broadens_authentication_or_substitutes_a_direct_route() -> Result<()> {
        let (a, b, c, d, e, i) = (id(), id(), id(), id(), id(), id());
        let doc = json!({
            "identities":{&i:{"value":{"id":i,"username":"legacy","password":"","privateKey":"","publicKey":"","attachment":{"agent.socket":"/test/agent"}}}},
            "machines":{
                &a:{"value":{"id":a,"remoteAddress":"a.test","remotePort":"22","associatedIdentity":i}},
                &b:{"value":{"id":b,"remoteAddress":"b.test","remotePort":"22","associatedIdentity":i,"attachment":{"auth":"none","sftp.login.path":"/"}}},
                &c:{"value":{"id":c,"remoteAddress":"c.test","remotePort":"22","attachment":{"proxy.command":"example"}}},
                &d:{"value":{"id":d,"remoteAddress":"d.test","remotePort":"22"}},
                &e:{"value":{"id":e,"remoteAddress":"e.test","remotePort":"0"}}
            }
        });
        let mut v = Vault::default();
        let counts = read(&doc)?.merge(&mut v)?;
        assert_eq!(
            (counts.hosts, counts.pending_auth, counts.skipped_proxy),
            (4, 2, 0)
        );
        assert_eq!((counts.proxies, counts.custom_agents), (1, 1));
        assert!(counts.requires_review());
        assert!(v.login(&a.to_lowercase()).is_err() && v.login(&d.to_lowercase()).is_err());
        assert_eq!(v.host(&c.to_lowercase())?.proxy, "example");
        assert!(v.login(&c.to_lowercase()).is_err());
        assert_eq!(v.catalog.identities[0].agent_socket, "/test/agent");
        assert!(v.local.is_empty());
        let host = v.host(&b.to_lowercase())?;
        assert!(host.auth == Auth::None && host.folder.is_empty());
        assert_eq!(host.username, "root");
        Ok(())
    }

    #[test]
    fn rejects_mismatched_ids_and_reused_private_credentials() -> Result<()> {
        let (a, b, i) = (id(), id(), id());
        let mut doc = json!({
            "identities":{&i:{"value":{"id":i,"username":"","password":id(),"privateKey":"","publicKey":"","attachment":{"private":"1"}}}},
            "machines":{
                &a:{"value":{"id":a,"remoteAddress":"a.test","remotePort":"22","associatedIdentity":i}},
                &b:{"value":{"id":b,"remoteAddress":"b.test","remotePort":"22","associatedIdentity":i}}
            }
        });
        let mut v = Vault::default();
        assert!(read(&doc)?.merge(&mut v).is_err());
        assert!(v.catalog.hosts.is_empty() && v.credentials.is_empty());
        doc["machines"][&a]["value"]["id"] = json!(id());
        assert!(read(&doc).is_err());
        Ok(())
    }

    #[test]
    fn maps_swift_metadata_auto_and_private_agent_without_grants() -> Result<()> {
        let (a, b, i, j, s, f, invalid) = (id(), id(), id(), id(), id(), id(), id());
        let (_, public) = keys::generate_ed25519(String::new())?;
        let doc = json!({
            "identities":{
                &i:{"value":{"id":i,"attachment":{"name":"Team"},"username":"ops","comment":"saved","password":id(),"authenticAutomatically":true}},
                &j:{"value":{"id":j,"publicKey":public,"attachment":{
                    "private":"1","agent.socket":"~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock"}}}
            },
            "machines":{
                &a:{"value":{"id":a,"remoteAddress":"a.example","remotePort":"22","lastConnection":600000000.25,
                   "lastBanner":"OpenSSH","attachment":{"shell.integration":"1","openssh.config.alias":"a","openssh.config.path":"/local/config"}}},
                &b:{"value":{"id":b,"remoteAddress":"b.example","remotePort":"22","associatedIdentity":j}}
            },
            "snippets":{&s:{"value":{"id":s,"name":"Welcome","group":"Team","code":"echo welcome",
                "comment":"Description","attachment":{"sfAvatar":"bolt"}}}},
            "portForwards":{
                &f:{"value":{"id":f,"forwardOrientation":"Local","bindPort":0,"targetHost":"localhost","targetPort":80,"usingMachine":a}},
                &invalid:{"value":{"id":invalid,"forwardOrientation":"Local","bindPort":65536,"targetHost":"localhost","targetPort":80,"usingMachine":a}}
            }
        });
        let mut v = Vault::default();
        let mut data = read(&doc)?;
        data.pinned.push(a.to_lowercase());
        let counts = data.merge(&mut v)?;
        assert_eq!(
            (
                counts.auto_auth,
                counts.disabled_automatic,
                counts.custom_agents
            ),
            (1, 1, 1)
        );
        assert_eq!((counts.forwards, counts.skipped), (1, 1));
        assert_eq!(v.catalog.forwards[0].listen, 0);
        let auto = v.host(&a.to_lowercase())?;
        assert!(auto.integration && auto.auth == Auth::Auto && !auto.pinned);
        assert_eq!(counts.skipped_pins, 1);
        assert_eq!(auto.last_used, 1578307200250);
        assert_eq!(auto.banner, "OpenSSH");
        assert_eq!(v.local[&format!("openssh:{}", auto.id)]["alias"], "a");
        assert!(v.login(&auto.id).is_err());
        let private = v.host(&b.to_lowercase())?;
        assert!(private.auth == Auth::Agent && private.identity.is_empty());
        assert_eq!(private.agent_socket, "1password");
        assert!(private.agent_key == public);
        assert!(v.login(&private.id).is_err());
        let shared = &v.catalog.identities[0];
        assert!(!shared.automatic && shared.username == "ops" && shared.comment == "saved");
        assert_eq!(v.catalog.snippets[0].comment, "Description");
        assert_eq!(v.catalog.snippets[0].symbol, "bolt");
        assert_eq!(read(&doc)?.merge(&mut v)?.additions(), 0);
        Ok(())
    }

    #[test]
    fn swift_dates_read_from_real_binary_plist() -> Result<()> {
        let mut machine = plist::Dictionary::new();
        machine.insert("id".into(), id().into());
        machine.insert("remoteAddress".into(), "example.test".into());
        machine.insert("remotePort".into(), "22".into());
        machine.insert(
            "lastConnection".into(),
            plist::Date::from_xml_format("2022-03-01T00:00:00Z")?.into(),
        );
        let mut group = plist::Dictionary::new();
        group.insert("machines".into(), plist::Value::Array(vec![machine.into()]));
        let mut bytes = Vec::new();
        plist::Value::Dictionary(group).to_writer_binary(&mut bytes)?;
        let mut v = Vault::default();
        decode_groups(Some(&bytes), None, None, None)?.merge(&mut v)?;
        assert_eq!(v.catalog.hosts[0].last_used, 1_646_092_800_000);
        Ok(())
    }

    #[test]
    fn duplicate_custom_agent_identity_cannot_inherit_local_approval() -> Result<()> {
        let (a, b, i) = (id(), id(), id());
        let mut doc = json!({
            "identities":{ &i:{"value":{"id":i,"attachment":{"agent.socket":"1password"}}}},
            "machines":{ &a:{"value":{"id":a,"remoteAddress":"a.example","remotePort":"22","associatedIdentity":i}} }
        });
        let mut v = Vault::default();
        read(&doc)?.merge(&mut v)?;
        crate::ssh::permit_agent(&mut v, &i.to_lowercase(), "1password")?;
        doc["machines"][&b] = json!({"value":{"id":b,"remoteAddress":"new.example","remotePort":"22","associatedIdentity":i}});
        let counts = read(&doc)?.merge(&mut v)?;
        assert_eq!(counts.pending_auth, 1);
        assert!(v.host(&b.to_lowercase())?.auth == Auth::Pending);
        assert!(v.host(&a.to_lowercase())?.auth == Auth::Identity);
        Ok(())
    }

    #[test]
    fn authenticated_extras_are_opt_in_scrubbed_scoped_and_idempotent() -> Result<()> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let (h, k, p, g, a, i, other) = (id(), id(), id(), id(), id(), id(), id());
        let secret = id();
        let (_, public) = keys::generate_ed25519(String::new())?;
        let config = STANDARD.encode(serde_json::to_vec(&json!({
            "overrides":{
                "font-family":["Menlo"],"keybind":["ctrl+x=text:untrusted"],"enquiry-response":["ignored"],
                "clipboard-write":["allow"], "title":["not imported"],"theme":["ignored\nkeybind=x"]
            }
        }))?);
        let doc = json!({
            "identities":{&i:{"value":{"id":i,"password":secret}}},
            "machines":{&h:{"value":{"id":h,"remoteAddress":"example.test","remotePort":"22","associatedIdentity":i}}},
            "knownHosts":{
                &k:{"value":{"id":k,"name":"[example.test]:22","line":public}},
                &other:{"value":{"id":other,"name":"[elsewhere.test]:22","line":public}}
            },
            "preferences":{
                &p:{"value":{"id":p,"key":"sb.moe.tamio.appearance","value":{"string":{"_0":"dark"}}}},
                &g:{"value":{"id":g,"key":"sb.moe.tamio.ghosttyConfiguration","value":{"data":{"_0":config}}}},
                &other:{"value":{"id":other,"key":"sb.moe.tamio.mcp","value":{"bool":{"_0":true}}}}
            },
            "activity":[{"id":a,"device":"laptop","client":"cli","hosts":[h,other],"hostNames":["web","old"],"task":"test",
                "steps":[{"date":700000001,"tool":"run_command","summary":secret,"outcome":"ok","detail":secret,
                    "results":[{"host":"web","exitCode":42,"tail":secret},{"host":"old","exitCode":0}]},
                {"date":700000002,"tool":"report","summary":"Report","outcome":"ok","results":[{"tail":secret}]},
                {"date":700000003,"tool":"run_command","summary":"Ignore","outcome":"ok","results":[{"host":"old","exitCode":0}]},
                {"date":700000003,"tool":"report","summary":"Ignore","outcome":"Pending"}]}]
        });
        let options = ImportOptions {
            known_hosts: true,
            preferences: true,
            activity: true,
            ..Default::default()
        };
        let mut v = Vault::default();
        read(&doc)?.merge(&mut v)?;
        assert!(v.catalog.known.is_empty() && v.catalog.activity.is_empty() && v.local.is_empty());
        let counts = read(&doc)?.merge_selected(&mut v, &options)?;
        assert!(counts.requires_review());
        assert_eq!(counts.known_hosts.len(), 1);
        assert_eq!(counts.preferences.len(), 2);
        assert_eq!(counts.activity, 2);
        assert!(v.catalog.known["[example.test]:22"].starts_with("SHA256:"));
        assert_eq!(
            v.local["preferences"],
            json!({"theme":"dark","terminal":{"font-family":"Menlo"}})
        );
        assert!(v
            .catalog
            .activity
            .iter()
            .all(|step| step.hosts == [h.to_lowercase()]
                && step.host_names == ["web"]
                && step.detail.is_empty()));
        let runs = &v.catalog.activity[0].results;
        assert_eq!(runs.len(), 1);
        assert!(
            runs[0].host == h.to_lowercase()
                && runs[0].exit_code == Some(42)
                && runs[0].tail.is_empty()
        );
        assert!(v.catalog.activity[1].results.is_empty());
        assert!(!serde_json::to_string(&v.catalog)?.contains(&secret));
        assert!(!serde_json::to_string(&counts)?.contains(&secret));
        v.local.get_mut("preferences").unwrap()["theme"] = json!("light");
        let other_pin = keys::fingerprint(b"already trusted");
        v.catalog
            .known
            .insert("[example.test]:22".into(), other_pin.clone());
        assert_eq!(read(&doc)?.merge_selected(&mut v, &options)?.additions(), 0);
        assert_eq!(v.local["preferences"]["theme"], "light");
        assert_eq!(v.catalog.known["[example.test]:22"], other_pin);
        Ok(())
    }
}
