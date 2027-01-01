mod archive;

use crate::{
    blocking, store,
    store::{Auth, Catalog, Edit, Protocol, Store, Vault},
    Reply,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use zeroize::Zeroizing;

const FORMAT: &[u8] = b"TamioDesktop\x01";
const LIMIT: usize = 32 * 1024 * 1024;
fn derive(password: &str, salt: &[u8]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(pbkdf2::pbkdf2_hmac_array::<sha2::Sha256, 32>(
        password.as_bytes(),
        salt,
        600_000,
    ))
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    added: usize,
    replaced: usize,
    settings: usize,
    trusted: usize,
    activity: usize,
    skipped_activity: usize,
    audit: usize,
    skipped_audit: usize,
    pending_auth: usize,
    pending_local: usize,
    disabled_automatic: usize,
    disabled_startup: usize,
    skipped_forwards: usize,
}

impl Review {
    fn changed(&self) -> bool {
        self.added + self.replaced + self.settings + self.trusted + self.activity + self.audit != 0
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Scope {
    settings: bool,
    known: bool,
    activity: bool,
    audit: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Choices {
    confirmed: bool,
    new_vault: bool,
    replace: HashSet<String>,
    settings: bool,
    trust: BTreeMap<String, String>,
    activity: bool,
    audit: bool,
    startup: bool,
}

#[derive(Serialize)]
struct Conflict {
    kind: &'static str,
    id: String,
    before: String,
    after: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    token: String,
    new_vault: bool,
    temporary: bool,
    added: usize,
    conflicts: Vec<Conflict>,
    known: BTreeMap<String, String>,
    skipped_keys: usize,
    settings: usize,
    activity: usize,
    audit: Option<archive::Summary>,
    startup: usize,
}

#[derive(Serialize)]
pub(crate) struct BackupResult {
    catalog: Option<Catalog>,
    review: Review,
    #[serde(skip)]
    preferences: Option<Value>,
}

// Use the same allowlist on export and import. An encrypted file can still
// come from another person, so never import arbitrary local preferences.
fn portable_settings(vault: &Vault) -> Value {
    let mut result = json!({});
    if let Some(prefs) = vault.local.get("preferences").and_then(Value::as_object) {
        for (key, value) in prefs {
            if key == "terminal" {
                if let Some(fields) = value.as_object() {
                    for (field, setting) in fields {
                        if crate::sync::allowed_setting(&format!("terminal.{field}"), setting) {
                            result["terminal"][field] = setting.clone();
                        }
                    }
                }
            } else if (!key.contains('.') && crate::sync::allowed_setting(key, value))
                || (key == "redact" && matches!(value.as_str(), Some("sensitive" | "all")))
            {
                result[key] = value.clone();
            }
        }
    }
    result
}

fn allowed_pin(endpoint: &str, pin: &str) -> bool {
    endpoint
        .strip_prefix('[')
        .and_then(|s| s.rsplit_once("]:"))
        .is_some_and(|(address, port)| {
            !address.is_empty()
                && address.len() <= 1024
                && !address.contains(['[', ']', '/'])
                && !address.chars().any(char::is_whitespace)
                && crate::agent::readable(address)
                && !address.contains("PRIVATE KEY-----")
                && port
                    .parse::<u16>()
                    .is_ok_and(|p| p != 0 && p.to_string() == port)
                && store::valid_fingerprint(pin)
        })
}

fn selected_data(vault: &Vault, scope: &Scope) -> Vault {
    let mut vault = vault.clone();
    let preferences = scope.settings.then(|| portable_settings(&vault));
    let mut known = std::mem::take(&mut vault.catalog.known);
    let mut activity = std::mem::take(&mut vault.catalog.activity);
    if scope.activity {
        activity.retain(|step| step.outcome != "Pending");
        for step in &mut activity {
            crate::agent::scrub_activity(&vault, step);
        }
    }
    let mut result = portable(vault);
    if let Some(settings) = preferences.filter(|v| v.as_object().is_some_and(|o| !o.is_empty())) {
        result.local.insert("preferences".into(), settings);
    }
    if scope.known {
        known.retain(|endpoint, pin| allowed_pin(endpoint, pin));
        result.catalog.known = known;
    }
    if scope.activity {
        result.catalog.activity = activity;
    }
    result
}

fn migrate_primary_credentials(vault: &mut Vault) {
    // Older backups stored the primary login under the host ID. Migrate it
    // before preview, restore or export can mistake it for a secondary SSH login.
    for host in &vault.catalog.hosts {
        if host.protocol == Protocol::Ssh || !matches!(host.auth, Auth::Password | Auth::Key) {
            continue;
        }
        let protocol_key = Vault::protocol_credential_key(&host.id, host.protocol);
        if !vault.credentials.contains_key(&protocol_key) {
            if let Some(credential) = vault.credentials.remove(&host.id) {
                vault.credentials.insert(protocol_key, credential);
            }
        }
    }
}

fn portable(mut vault: Vault) -> Vault {
    // Device approvals, credentials for sync and MCP client permissions
    // must stay in the encrypted database on the device that issued them.
    vault.local.clear();
    vault.catalog.known.clear();
    vault.catalog.activity.clear();
    for host in &mut vault.catalog.hosts {
        host.pinned = false;
    }
    migrate_primary_credentials(&mut vault);
    // A stale entry from a previous version must not carry a deleted login
    // to another device. Only include credentials referenced by live records.
    let mut required: HashSet<String> = vault
        .catalog
        .identities
        .iter()
        .filter(|identity| matches!(identity.auth, Auth::Password | Auth::Key))
        .map(|identity| identity.id.clone())
        .collect();
    for host in &vault.catalog.hosts {
        for protocol in host.enabled_protocols() {
            let route = host.for_protocol(protocol);
            if matches!(route.auth, Auth::Password | Auth::Key) {
                required.insert(if protocol == Protocol::Ssh {
                    host.id.clone()
                } else {
                    Vault::protocol_credential_key(&host.id, protocol)
                });
            }
        }
    }
    vault.credentials.retain(|id, _| required.contains(id));
    vault
}

fn read_backup(
    path: &Path,
    password: &str,
    local: &Vault,
) -> Result<(Vault, Option<archive::Archive>)> {
    let mut file = fs::File::open(path)?;
    let mut version = [0; FORMAT.len()];
    file.read_exact(&mut version)
        .context("Invalid desktop backup")?;
    if version == archive::FORMAT {
        let (vault, archive) = archive::Archive::open(file, password, local)?;
        return Ok((vault, Some(archive)));
    }
    ensure!(version == FORMAT, "Invalid desktop backup");
    let mut input = Vec::new();
    file.take((LIMIT + 1 - FORMAT.len()) as u64)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() + FORMAT.len() <= LIMIT && input.len() > 16,
        "Invalid desktop backup"
    );
    let (salt, bytes) = input.split_at(16);
    let key = derive(password, salt);
    Ok((store::decode(&*key, bytes)?, None))
}

fn write_backup(path: &Path, password: &str, db: &Store, scope: &Scope) -> Result<()> {
    let vault = db.snapshot()?;
    // Publish only complete data at the chosen path. A failed write leaves
    // no partial destination and cannot overwrite a previous backup.
    let directory = path
        .parent()
        .context("Enter an absolute backup file path")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    if scope.audit {
        let portable = selected_data(&vault, scope);
        archive::write(file.as_file_mut(), password, db, &vault, &portable)?;
    } else {
        // Old versions can still read exports without the new audit section.
        let vault = selected_data(&vault, scope);
        let salt = uuid::Uuid::new_v4();
        let key = derive(password, salt.as_bytes());
        let data = store::encode(&*key, &vault)?;
        ensure!(data.len() + FORMAT.len() + 16 <= LIMIT, "Backup too large");
        file.write_all(FORMAT)?;
        file.write_all(salt.as_bytes())?;
        file.write_all(&data)?;
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

fn validate_ids(incoming: &Vault) -> Result<()> {
    let catalog = &incoming.catalog;
    let mut ids = HashSet::new();
    for id in catalog
        .hosts
        .iter()
        .map(|h| &h.id)
        .chain(catalog.identities.iter().map(|i| &i.id))
        .chain(catalog.snippets.iter().map(|s| &s.id))
        .chain(catalog.forwards.iter().map(|f| &f.id))
    {
        ensure!(
            ids.insert(id) && uuid::Uuid::parse_str(id).is_ok_and(|id| !id.is_nil()),
            "Invalid desktop backup"
        );
    }
    Ok(())
}

fn identity_login_changed(
    local: &Vault,
    old: &store::Identity,
    item: &store::Identity,
    credential: Option<&store::Credential>,
) -> bool {
    old.auth != item.auth
        || old.username != item.username
        || old.agent_socket != item.agent_socket
        || old.agent_key != item.agent_key
        || old.public_key != item.public_key
        || local.credentials.get(&old.id) != credential
}

fn preview(local: &Vault, incoming: &Vault, new_vault: bool) -> Result<Preview> {
    validate_ids(incoming)?;
    let mut conflicts = vec![];
    let mut added = 0;
    let mut inspect = |kind, id: &str, before: Option<String>, after: String, changed: bool| {
        if let Some(before) = before {
            if changed {
                let label = |text: String| {
                    crate::agent::scrub(local, crate::agent::scrub(incoming, text))
                        .chars()
                        .take(160)
                        .collect()
                };
                conflicts.push(Conflict {
                    kind,
                    id: id.to_owned(),
                    before: label(before),
                    after: label(after),
                });
            }
        } else {
            added += 1;
        }
    };
    let secret_changed = |id: &str| incoming.credentials.get(id) != local.credentials.get(id);
    let host_secret_changed = |host: &store::Host| {
        host.enabled_protocols().into_iter().any(|protocol| {
            let key = Vault::protocol_credential_key(&host.id, protocol);
            incoming.credentials.get(&key) != local.credentials.get(&key)
        })
    };
    let mut dependencies = HashSet::new();
    for item in &incoming.catalog.identities {
        let old = local.catalog.identities.iter().find(|v| v.id == item.id);
        if old.is_some_and(|v| {
            identity_login_changed(local, v, item, incoming.credentials.get(&item.id))
        }) {
            dependencies.insert(&item.id);
        }
        inspect(
            "Identity",
            &item.id,
            old.map(|v| v.name.clone()),
            item.name.clone(),
            old != Some(item) || secret_changed(&item.id),
        );
    }
    for item in &incoming.catalog.snippets {
        let old = local.catalog.snippets.iter().find(|v| v.id == item.id);
        if old.is_some_and(|v| v.code != item.code) {
            dependencies.insert(&item.id);
        }
        inspect(
            "Snippet",
            &item.id,
            old.map(|v| v.name.clone()),
            item.name.clone(),
            old != Some(item),
        );
    }
    for item in &incoming.catalog.hosts {
        let old = local.catalog.hosts.iter().find(|v| v.id == item.id);
        let label = |h: &store::Host| format!("{} · {}@{}", h.name, h.username, h.endpoint());
        let mut comparable = item.clone();
        comparable.pinned = old.is_some_and(|h| h.pinned);
        inspect(
            "Server",
            &item.id,
            old.map(label),
            label(item),
            old != Some(&comparable)
                || host_secret_changed(item)
                || dependencies.contains(&item.identity)
                || dependencies.contains(&item.startup),
        );
    }
    for item in &incoming.catalog.forwards {
        let old = local.catalog.forwards.iter().find(|v| v.id == item.id);
        let label = |f: &store::Forward| {
            let direction = if f.remote { "-R" } else { "-L" };
            let ports = format!("{direction} :{} → :{}", f.listen, f.port);
            if f.name.is_empty() {
                ports
            } else {
                format!("{ports} · {}", f.name)
            }
        };
        inspect(
            "Port forward",
            &item.id,
            old.map(label),
            label(item),
            old != Some(item),
        );
    }
    let known: BTreeMap<_, _> = incoming
        .catalog
        .known
        .iter()
        .filter(|(endpoint, pin)| {
            allowed_pin(endpoint, pin) && !local.catalog.known.contains_key(*endpoint)
        })
        .map(|(address, pin)| (address.clone(), pin.clone()))
        .collect();
    Ok(Preview {
        token: uuid::Uuid::new_v4().to_string(),
        new_vault,
        temporary: false,
        added,
        conflicts,
        skipped_keys: incoming.catalog.known.len() - known.len(),
        known,
        settings: portable_settings(incoming)
            .as_object()
            .map_or(0, |fields| fields.len()),
        activity: incoming.catalog.activity.len(),
        audit: None,
        startup: incoming
            .catalog
            .hosts
            .iter()
            .filter(|h| !h.startup.is_empty())
            .count(),
    })
}

fn restore_extras(
    vault: &mut Vault,
    incoming: &mut Vault,
    options: &Choices,
    review: &mut Review,
) -> Result<()> {
    for (endpoint, pin) in &options.trust {
        ensure!(
            allowed_pin(endpoint, pin)
                && incoming.catalog.known.get(endpoint) == Some(pin)
                && !vault.catalog.known.contains_key(endpoint),
            "Known hosts changed. Review them again."
        );
        vault.catalog.known.insert(endpoint.clone(), pin.clone());
        review.trusted += 1;
    }
    if options.settings {
        let settings = portable_settings(incoming);
        let mut merged = vault
            .local
            .get("preferences")
            .cloned()
            .unwrap_or_else(|| json!({}));
        ensure!(merged.is_object(), "Invalid preferences.");
        for (key, value) in settings.as_object().context("Invalid preferences.")? {
            if key == "terminal" {
                let terminal = merged
                    .as_object_mut()
                    .context("Invalid preferences.")?
                    .entry("terminal")
                    .or_insert_with(|| json!({}));
                let fields = terminal.as_object_mut().context("Invalid preferences.")?;
                for (field, setting) in value.as_object().context("Invalid preferences.")? {
                    if fields.get(field) != Some(setting) {
                        fields.insert(field.clone(), setting.clone());
                        review.settings += 1;
                    }
                }
            } else if merged.get(key) != Some(value) {
                merged[key] = value.clone();
                review.settings += 1;
            }
        }
        ensure!(
            serde_json::to_vec(&merged)?.len() <= 512 * 1024,
            "Preferences are too large."
        );
        if review.settings > 0 {
            vault.local.insert("preferences".into(), merged);
        }
    }
    if options.activity {
        let mut ids: HashSet<_> = vault
            .catalog
            .activity
            .iter()
            .map(|s| s.id.clone())
            .collect();
        let mut combined = vault.catalog.activity.clone();
        let steps = std::mem::take(&mut incoming.catalog.activity);
        let count = steps.len();
        for mut step in steps {
            if !step.outcome.eq_ignore_ascii_case("pending")
                && uuid::Uuid::parse_str(&step.id).is_ok()
                && ids.insert(step.id.clone())
            {
                crate::agent::scrub_activity(incoming, &mut step);
                crate::agent::scrub_activity(vault, &mut step);
                combined.push(step);
            }
        }
        combined.sort_by(|a, b| (a.time, &a.id).cmp(&(b.time, &b.id)));
        crate::agent::retain_recent(&mut combined);
        // Old audit entries on this device must not be displaced by a file.
        let kept: HashSet<_> = combined.iter().map(|s| &s.id).collect();
        ensure!(
            vault.catalog.activity.iter().all(|s| kept.contains(&s.id)),
            "There is not enough room for this activity. Restore without activity."
        );
        review.activity = combined.len().saturating_sub(vault.catalog.activity.len());
        review.skipped_activity = count - review.activity;
        if review.activity > 0 {
            vault.catalog.activity = combined;
        }
    }
    Ok(())
}

// The same UUID may have diverged on two devices. Only reuse a reference
// when its meaning still matches the copy in the backup.
fn restore_selected(vault: &mut Vault, mut incoming: Vault, options: &Choices) -> Result<Review> {
    validate_ids(&incoming)?;
    migrate_primary_credentials(&mut incoming);
    let mut review = Review::default();
    restore_extras(vault, &mut incoming, options, &mut review)?;
    let mut identities = HashSet::new();
    let mut custom_agents = HashSet::new();
    for mut item in incoming.catalog.identities {
        let credential = incoming.credentials.remove(&item.id);
        let local = vault.catalog.identities.iter().find(|v| v.id == item.id);
        if let Some(local) = local.filter(|_| !options.replace.contains(&item.id)) {
            // Reusing an approved custom socket would authorize a restored
            // server to use a resource on this computer without confirmation.
            let same_login = match item.auth {
                Auth::Agent => {
                    item.agent_socket.is_empty()
                        && local.agent_socket.is_empty()
                        && local.agent_key == item.agent_key
                        && local.public_key == item.public_key
                }
                Auth::Password | Auth::Key => {
                    credential.is_some() && vault.credentials.get(&local.id) == credential.as_ref()
                }
                _ => false,
            };
            if local.auth == item.auth && local.username == item.username && same_login {
                identities.insert(item.id);
            }
        } else {
            if let Some(old) = local {
                review.replaced += 1;
                // Existing bindings must not silently start using another
                // credential. A selected server will be rebound below.
                if identity_login_changed(vault, old, &item, credential.as_ref()) {
                    for host in &mut vault.catalog.hosts {
                        if host.auth == Auth::Identity
                            && host.identity == item.id
                            && !options.replace.contains(&host.id)
                        {
                            host.auth = Auth::Pending;
                            host.identity.clear();
                            host.pinned = false;
                            review.pending_auth += 1;
                        }
                    }
                }
                vault.clear_record_data(&item.id);
            } else {
                review.added += 1;
            }
            review.disabled_automatic += usize::from(item.automatic);
            item.automatic = false;
            if item.auth == Auth::Agent && !item.agent_socket.is_empty() {
                custom_agents.insert(item.id.clone());
            }
            identities.insert(item.id.clone());
            vault.edit(Edit::Identity(item), credential)?;
        }
    }
    let mut snippets = HashSet::new();
    for item in incoming.catalog.snippets {
        let local = vault.catalog.snippets.iter().find(|v| v.id == item.id);
        if let Some(local) = local.filter(|_| !options.replace.contains(&item.id)) {
            if local.code == item.code {
                snippets.insert(item.id);
            }
        } else {
            if let Some(old) = local {
                review.replaced += 1;
                if old.code != item.code {
                    for host in &mut vault.catalog.hosts {
                        if host.startup == item.id && !options.replace.contains(&host.id) {
                            host.startup.clear();
                            review.disabled_startup += 1;
                        }
                    }
                }
            } else {
                review.added += 1;
            }
            snippets.insert(item.id.clone());
            vault.edit(Edit::Snippet(item), None)?;
        }
    }
    let mut hosts = HashSet::new();
    for mut item in incoming.catalog.hosts {
        // A menu bar pin opts this device into background monitoring.
        item.pinned = false;
        let local = vault.catalog.hosts.iter().find(|v| v.id == item.id);
        if let Some(local) = local.filter(|_| !options.replace.contains(&item.id)) {
            if local.endpoint() == item.endpoint()
                && local.username == item.username
                && local.proxy == item.proxy
            {
                hosts.insert(item.id);
            }
            continue;
        }
        if let Some(old) = local {
            ensure!(
                crate::ssh::same_connection(old, &item)
                    || !vault.catalog.forwards.iter().any(|f| f.host == item.id),
                "Remove this server’s port forwards first"
            );
            vault.clear_record_data(&item.id);
            review.replaced += 1;
        } else {
            review.added += 1;
        }
        let missing_primary_secret = item.protocol == Protocol::Ssh
            && matches!(item.auth, Auth::Password | Auth::Key)
            && incoming
                .credentials
                .get(&item.id)
                .is_none_or(|value| value.value.is_empty());
        let missing_primary_identity =
            item.auth == Auth::Identity && !identities.contains(&item.identity);
        if missing_primary_secret || missing_primary_identity {
            item.auth = Auth::Pending;
            item.identity.clear();
        }
        let mut pending_auth = item.auth == Auth::Pending;
        let protocols = item.enabled_protocols();
        let mut route_logins = Vec::new();
        for protocol in protocols
            .iter()
            .copied()
            .filter(|protocol| *protocol != Protocol::Ssh || item.protocol != Protocol::Ssh)
        {
            let mut route = item.for_protocol(protocol);
            let key = Vault::protocol_credential_key(&item.id, protocol);
            let secret = incoming.credentials.remove(&key);
            let missing_secret = matches!(route.auth, Auth::Password | Auth::Key)
                && secret.as_ref().is_none_or(|value| value.value.is_empty());
            let missing_identity =
                route.auth == Auth::Identity && !identities.contains(&route.identity);
            if missing_secret || missing_identity {
                route.auth = Auth::Pending;
                route.identity.clear();
            }
            pending_auth |= route.auth == Auth::Pending;
            route_logins.push((protocol, route.auth, route.identity, secret));
        }
        // Non-SSH host credentials use the protocol-scoped vault key. Keep
        // the legacy host-level fields pending until that profile is applied.
        if item.protocol != Protocol::Ssh {
            item.auth = Auth::Pending;
            item.identity.clear();
        }
        review.pending_auth += usize::from(pending_auth);
        let pending_local = !item.proxy.is_empty()
            || item.auth == Auth::Auto
            || (item.auth == Auth::Agent && !item.agent_socket.is_empty())
            || (item.auth == Auth::Identity && custom_agents.contains(&item.identity));
        review.pending_local += usize::from(pending_local);
        if !item.startup.is_empty()
            && (!options.startup
                || item.auth == Auth::Pending
                || pending_local
                || !snippets.contains(&item.startup))
        {
            item.startup.clear();
            review.disabled_startup += 1;
        }
        hosts.insert(item.id.clone());
        let credential = (item.protocol == Protocol::Ssh)
            .then(|| incoming.credentials.remove(&item.id))
            .flatten();
        let id = item.id.clone();
        vault.edit(Edit::Host(item), credential)?;
        for (protocol, auth, identity, secret) in route_logins {
            let mut host = vault.host(&id)?.clone();
            if let Some(connection) = host
                .connections
                .iter_mut()
                .find(|connection| connection.protocol == protocol)
            {
                connection.auth = Some(auth.clone());
                connection.identity = (!identity.is_empty()).then_some(identity);
            }
            vault.edit_protocol(Edit::Host(host), secret, false, protocol)?;
        }
    }
    for item in incoming.catalog.forwards {
        let existing = vault.catalog.forwards.iter().any(|v| v.id == item.id);
        if existing && !options.replace.contains(&item.id) {
            continue;
        }
        if (item.host.is_empty() || hosts.contains(&item.host)) && item.stored_address().is_some() {
            if existing {
                review.replaced += 1;
            } else {
                review.added += 1;
            }
            vault.edit(item.into_saved_edit(), None)?;
        } else {
            // Earlier versions accepted any nonempty destination. Skip an
            // unusable rule without hiding an ID collision in another list.
            if !existing {
                vault.check_new_id(&item.id)?;
            }
            review.skipped_forwards += 1;
        }
    }
    Ok(review)
}

const EXPIRED: &str = "Backup preview expired. Review the backup again.";
const CHANGED: &str = "Your vault changed. Review the backup again.";
const LIFETIME: Duration = Duration::from_secs(300);
static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

struct Pending {
    token: String,
    created: Instant,
    revision: Option<Vec<u8>>,
    new_vault: bool,
    key: Zeroizing<[u8; 32]>,
    bytes: Vec<u8>,
    audit: Option<archive::Archive>,
}

impl Pending {
    fn new(preview: &Preview, incoming: &Vault, revision: Option<Vec<u8>>) -> Result<Self> {
        use aes_gcm::{aead::OsRng, Aes256Gcm, KeyInit};
        let key = Zeroizing::<[u8; 32]>::new(Aes256Gcm::generate_key(&mut OsRng).into());
        Ok(Self {
            token: preview.token.clone(),
            new_vault: preview.new_vault,
            created: Instant::now(),
            revision,
            bytes: store::encode(&*key, incoming)?,
            audit: None,
            key,
        })
    }

    fn apply(&self, local: &mut Vault, choices: &Choices) -> Result<Review> {
        ensure!(
            choices.confirmed && self.new_vault == choices.new_vault,
            "Confirm the restore first."
        );
        ensure!(self.created.elapsed() < LIFETIME, EXPIRED);
        let incoming = store::decode(&*self.key, &self.bytes)?;
        let reviewed = preview(local, &incoming, self.new_vault)?;
        ensure!(
            choices
                .replace
                .iter()
                .all(|id| reviewed.conflicts.iter().any(|row| &row.id == id)),
            CHANGED
        );
        restore_selected(local, incoming, choices)
    }

    fn audit_entries(
        &self,
        choices: &Choices,
        local: &Vault,
    ) -> Result<(usize, impl Iterator<Item = Result<crate::audit::Entry>>)> {
        let selected = if choices.audit {
            Some(
                self.audit
                    .as_ref()
                    .filter(|a| a.summary.count > 0)
                    .context(CHANGED)?,
            )
        } else {
            None
        };
        let count = selected.map_or(0, |a| a.summary.count);
        let entries = selected.map(archive::Archive::entries).transpose()?;
        let incoming = selected
            .map(|_| store::decode(&*self.key, &self.bytes))
            .transpose()?;
        let local = selected.map(|_| local.clone());
        Ok((
            count,
            entries.into_iter().flatten().map(move |item| {
                let mut entry = item?;
                crate::agent::scrub_audit(incoming.as_ref().context(CHANGED)?, &mut entry);
                crate::agent::scrub_audit(local.as_ref().context(CHANGED)?, &mut entry);
                Ok(entry)
            }),
        ))
    }

    fn merge(&self, db: &Store, choices: &Choices) -> Result<BackupResult> {
        ensure!(!self.new_vault, CHANGED);
        let ((mut review, preferences, audit), update) = db.prepare(|local| {
            let audit = self.audit_entries(choices, local)?;
            let review = self.apply(local, choices)?;
            Ok((review, local.local.get("preferences").cloned(), audit))
        })?;
        ensure!(self.revision == db.revision()?, CHANGED);
        let catalog = if audit.0 > 0 {
            let (catalog, added) = db.commit_with_audit(update, audit.1)?;
            review.audit = added;
            review.skipped_audit = audit.0.saturating_sub(added);
            review.changed().then_some(catalog)
        } else if review.changed() {
            Some(db.commit(update)?)
        } else {
            None
        };
        Ok(BackupResult {
            catalog,
            review,
            preferences,
        })
    }
}

fn review_file(
    path: &Path,
    password: &str,
    local: &Vault,
    recovery: bool,
    revision: Option<Vec<u8>>,
) -> Result<(Preview, Pending)> {
    let (mut incoming, audit) = read_backup(path, password, local)?;
    migrate_primary_credentials(&mut incoming);
    let incoming = selected_data(
        &incoming,
        &Scope {
            settings: true,
            known: true,
            activity: true,
            audit: false,
        },
    );
    let mut preview = preview(local, &incoming, recovery)?;
    preview.audit = audit.as_ref().map(|a| a.summary.clone());
    let mut pending = Pending::new(&preview, &incoming, revision)?;
    pending.audit = audit;
    Ok((preview, pending))
}

fn desktop_only(window: &WebviewWindow) -> Reply<()> {
    if window.label() != "main" || std::env::args_os().any(|s| s == "--mcp") {
        return Err("Backups are only available in the desktop window.".into());
    }
    Ok(())
}

fn install_store(app: &AppHandle, create: impl FnOnce() -> Result<Store>) -> Result<Catalog> {
    let _guard = crate::OPEN.lock().unwrap_or_else(|e| e.into_inner());
    let slot = app.state::<OnceLock<Store>>().inner();
    ensure!(slot.get().is_none(), CHANGED);
    let db = create()?;
    let catalog = db.catalog()?;
    ensure!(slot.set(db).is_ok(), CHANGED);
    Ok(catalog)
}

#[tauri::command]
pub(crate) async fn temporary_vault(
    window: WebviewWindow,
    app: AppHandle,
    confirmed: bool,
) -> Reply<()> {
    desktop_only(&window)?;
    blocking(move || {
        ensure!(confirmed, "Confirm temporary mode first.");
        install_store(&app, Store::temporary)?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn backup(
    window: WebviewWindow,
    app: AppHandle,
    path: PathBuf,
    password: String,
    import: bool,
    scope: Option<Scope>,
    new_vault: Option<bool>,
) -> Reply<Option<Preview>> {
    let password = Zeroizing::new(password);
    desktop_only(&window)?;
    blocking(move || {
        ensure!(path.is_absolute(), "Enter an absolute backup file path");
        ensure!(
            password.chars().count() >= 12,
            "Use at least 12 characters."
        );
        if import {
            let recovery = new_vault.unwrap_or(false);
            let (local, revision, temporary) = if recovery {
                ensure!(app.state::<OnceLock<Store>>().get().is_none(), CHANGED);
                (Vault::default(), None, false)
            } else {
                let db = store(&app)?;
                let revision = db.revision()?;
                (
                    Vault::clone(db.snapshot()?.as_ref()),
                    revision,
                    db.is_temporary(),
                )
            };
            let (mut preview, pending) = review_file(&path, &password, &local, recovery, revision)?;
            preview.temporary = temporary;
            *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(pending);
            let token = preview.token.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(LIFETIME).await;
                let mut slot = PENDING.lock().unwrap_or_else(|e| e.into_inner());
                if slot.as_ref().is_some_and(|p| p.token == token) {
                    *slot = None;
                }
            });
            Ok(Some(preview))
        } else {
            write_backup(&path, &password, store(&app)?, &scope.unwrap_or_default())?;
            Ok(None)
        }
    })
    .await
}

#[tauri::command]
pub(crate) async fn restore_backup(
    window: WebviewWindow,
    app: AppHandle,
    token: String,
    choices: Option<Choices>,
) -> Reply<Option<BackupResult>> {
    desktop_only(&window)?;
    blocking(move || {
        let pending = {
            let mut slot = PENDING.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(slot.as_ref().is_some_and(|p| p.token == token), EXPIRED);
            slot.take().context(EXPIRED)?
        };
        let Some(choices) = choices else { return Ok(None) };
        let result = if pending.new_vault {
            let mut vault = Vault::default();
            let mut review = pending.apply(&mut vault, &choices)?;
            let (count, entries) = pending.audit_entries(&choices, &vault)?;
            ensure!(review.changed() || count > 0, "Choose data to restore to the new vault.");
            let preferences = vault.local.get("preferences").cloned();
            let catalog = install_store(&app, || {
                let (db, added) = Store::recover_with_audit(
                    &app.path().app_data_dir()?, &app.config().identifier, vault, entries, !review.changed()
                ).map_err(|error| match error.to_string().as_str() {
                    "There is not enough room for this audit history. Restore without audit records or increase the audit limit."
                    | "Choose data to restore to the new vault." | "Invalid desktop backup"
                    | "Incorrect backup passphrase or damaged file." => error,
                    _ => anyhow::anyhow!("Could not create a new vault. Check your system keyring and available disk space."),
                })?;
                review.audit = added;
                review.skipped_audit = count.saturating_sub(added);
                Ok(db)
            })?;
            BackupResult { catalog: Some(catalog), review, preferences }
        } else {
            pending.merge(store(&app)?, &choices)?
        };
        if result.review.audit > 0 {
            let _ = app.emit("audit-changed", ());
        }
        if let Some(catalog) = &result.catalog {
            crate::reconcile_connections(&app, catalog);
            if let Some(prefs) = result.preferences.as_ref().filter(|_| result.review.settings > 0) {
                if prefs.get("monitor") == Some(&Value::Bool(false)) {
                    app.state::<crate::monitor::LiveMetrics>().disable_background(catalog);
                }
                let _ = app.emit("preferences-changed", prefs);
            }
        }
        Ok(Some(result))
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Credential, Forward, Host, Identity, Snippet};
    use uuid::Uuid;

    fn id() -> String {
        Uuid::new_v4().to_string()
    }

    fn restore(vault: &mut Vault, incoming: Vault) -> Result<Review> {
        restore_selected(
            vault,
            incoming,
            &Choices {
                startup: true,
                ..Default::default()
            },
        )
    }

    fn source() -> Result<Vault> {
        let mut vault = Vault::default();
        let identity = Identity {
            id: id(),
            name: "Login".into(),
            group: String::new(),
            auth: Auth::Password,
            ..Default::default()
        };
        let snippet = Snippet {
            id: id(),
            name: "Welcome".into(),
            group: String::new(),
            code: "echo ready".into(),
            ..Default::default()
        };
        let host = Host {
            id: id(),
            address: "one.test".into(),
            username: "user".into(),
            port: 22,
            auth: Auth::Identity,
            identity: identity.id.clone(),
            startup: snippet.id.clone(),
            ..Host::default()
        };
        let forward = Forward {
            id: id(),
            name: "Local".into(),
            host: host.id.clone(),
            remote: false,
            listen: 2345,
            destination: "localhost".into(),
            port: 80,
        };
        vault.edit(
            Edit::Identity(identity),
            Some(Credential {
                value: id(),
                passphrase: String::new(),
            }),
        )?;
        vault.edit(Edit::Snippet(snippet), None)?;
        vault.edit(Edit::Host(host), None)?;
        vault.edit(Edit::Forward(forward), None)?;
        Ok(vault)
    }

    #[test]
    fn backup_restores_primary_and_secondary_file_protocol_credentials() -> Result<()> {
        use crate::store::{HostConnection, Protocol};

        let source = Store::memory_store()?;
        let destination = Store::memory_store()?;
        let host = Host {
            id: id(),
            name: "Mixed protocol".into(),
            address: "files.example".into(),
            username: "ssh-user".into(),
            port: 22,
            auth: Auth::Agent,
            protocols: vec![Protocol::Ssh, Protocol::Ftp],
            connections: vec![HostConnection {
                protocol: Protocol::Ftp,
                port: 21,
                username: Some("ftp-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            }],
            ..Default::default()
        };
        let id = host.id.clone();
        source.edit_manual_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "ftp-secret".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ftp,
        )?;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("mixed.backup");
        let password = Zeroizing::new("backup passphrase".to_owned());
        write_backup(&path, &password, &source, &Scope::default())?;
        let (preview, pending) = review_file(
            &path,
            &password,
            destination.snapshot()?.as_ref(),
            false,
            destination.revision()?,
        )?;
        assert_eq!(preview.added, 1);
        pending.merge(
            &destination,
            &Choices {
                confirmed: true,
                ..Default::default()
            },
        )?;
        assert_eq!(
            destination
                .snapshot()?
                .login_for_protocol(&id, Protocol::Ftp)?
                .secret
                .value,
            "ftp-secret"
        );
        Ok(())
    }

    #[test]
    fn backup_restores_a_primary_ftp_credential() -> Result<()> {
        use crate::store::Protocol;

        let source = Store::memory_store()?;
        let destination = Store::memory_store()?;
        let host = Host {
            id: id(),
            name: "FTP server".into(),
            address: "files.example".into(),
            username: "ftp-user".into(),
            port: 21,
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ftp],
            auth: Auth::Password,
            ..Default::default()
        };
        let id = host.id.clone();
        source.edit_manual_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "ftp-secret".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ftp,
        )?;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("ftp.backup");
        let password = Zeroizing::new("backup passphrase".to_owned());
        write_backup(&path, &password, &source, &Scope::default())?;
        let (preview, pending) = review_file(
            &path,
            &password,
            destination.snapshot()?.as_ref(),
            false,
            destination.revision()?,
        )?;
        assert_eq!(preview.added, 1);
        pending.merge(
            &destination,
            &Choices {
                confirmed: true,
                ..Default::default()
            },
        )?;
        assert_eq!(
            destination
                .snapshot()?
                .login_for_protocol(&id, Protocol::Ftp)?
                .secret
                .value,
            "ftp-secret"
        );
        Ok(())
    }

    #[test]
    fn backup_migrates_a_legacy_primary_ftp_credential() -> Result<()> {
        use crate::store::Protocol;

        let source = Store::memory_store()?;
        let destination = Store::memory_store()?;
        let host = Host {
            id: id(),
            name: "Legacy FTP server".into(),
            address: "files.example".into(),
            username: "ftp-user".into(),
            port: 21,
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ftp],
            auth: Auth::Password,
            ..Default::default()
        };
        let id = host.id.clone();
        source.edit_manual_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "legacy-ftp-secret".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ftp,
        )?;
        source.update(|vault| {
            let scoped = Vault::protocol_credential_key(&id, Protocol::Ftp);
            let credential = vault
                .credentials
                .remove(&scoped)
                .context("Missing credential")?;
            vault.credentials.insert(id.clone(), credential);
            Ok(())
        })?;

        let mut incoming = (*source.snapshot()?).clone();
        let scoped = Vault::protocol_credential_key(&id, Protocol::Ftp);
        if let Some(credential) = incoming.credentials.remove(&scoped) {
            incoming.credentials.insert(id.clone(), credential);
        }
        let mut restored = (*destination.snapshot()?).clone();
        restore_selected(
            &mut restored,
            incoming,
            &Choices {
                confirmed: true,
                ..Default::default()
            },
        )?;
        assert_eq!(
            restored
                .login_for_protocol(&id, Protocol::Ftp)?
                .secret
                .value,
            "legacy-ftp-secret"
        );
        Ok(())
    }

    #[test]
    fn restore_legacy_ftp_is_independent_of_protocol_order() -> Result<()> {
        use crate::store::{HostConnection, Protocol};

        let mut vault = Vault::default();
        let host = Host {
            id: id(),
            name: "Legacy FTP with SSH".into(),
            address: "files.example".into(),
            username: "ftp-user".into(),
            port: 21,
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ssh, Protocol::Ftp],
            auth: Auth::Password,
            connections: vec![HostConnection {
                protocol: Protocol::Ssh,
                port: 2222,
                username: Some("ssh-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            }],
            ..Default::default()
        };
        let id = host.id.clone();
        vault.catalog.hosts.push(host);
        vault.credentials.insert(
            id.clone(),
            Credential {
                value: Uuid::new_v4().to_string(),
                passphrase: String::new(),
            },
        );

        for protocols in [
            vec![Protocol::Ssh, Protocol::Ftp],
            vec![Protocol::Ftp, Protocol::Ssh],
        ] {
            let mut vault = vault.clone();
            vault.catalog.hosts[0].protocols = protocols;
            let mut destination = Vault::default();
            restore(&mut destination, vault)?;
            let host = destination.host(&id)?;
            assert_eq!(
                (
                    host.for_protocol(Protocol::Ftp).auth,
                    host.for_protocol(Protocol::Ssh).auth
                ),
                (Auth::Password, Auth::Pending)
            );
        }
        Ok(())
    }

    #[test]
    fn portable_backup_does_not_export_legacy_ftp_password_as_secondary_ssh() -> Result<()> {
        use crate::store::{HostConnection, Protocol};

        let mut vault = Vault::default();
        let host = Host {
            id: id(),
            name: "Legacy FTP with SSH".into(),
            address: "files.example".into(),
            username: "ftp-user".into(),
            port: 21,
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ftp, Protocol::Ssh],
            auth: Auth::Password,
            connections: vec![HostConnection {
                protocol: Protocol::Ssh,
                port: 2222,
                username: Some("ssh-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            }],
            ..Default::default()
        };
        let id = host.id.clone();
        vault.catalog.hosts.push(host);
        vault.credentials.insert(
            id.clone(),
            Credential {
                value: "legacy-ftp-secret".into(),
                passphrase: String::new(),
            },
        );

        let exported = portable(vault);
        assert_eq!(
            exported
                .credentials
                .get(&Vault::protocol_credential_key(&id, Protocol::Ftp))
                .map(|secret| secret.value.as_str()),
            Some("legacy-ftp-secret")
        );
        assert!(!exported.credentials.contains_key(&id));
        Ok(())
    }

    #[test]
    fn backup_restores_a_secondary_ssh_credential() -> Result<()> {
        use crate::store::{HostConnection, Protocol};

        let source = Store::memory_store()?;
        let destination = Store::memory_store()?;
        let host = Host {
            id: id(),
            name: "FTP with SSH".into(),
            address: "files.example".into(),
            username: "ftp-user".into(),
            port: 21,
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ftp, Protocol::Ssh],
            auth: Auth::None,
            connections: vec![HostConnection {
                protocol: Protocol::Ssh,
                port: 2222,
                username: Some("ssh-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            }],
            ..Default::default()
        };
        let id = host.id.clone();
        source.edit_manual_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "ssh-secret".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ssh,
        )?;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("secondary-ssh.backup");
        let password = Zeroizing::new("backup passphrase".to_owned());
        write_backup(&path, &password, &source, &Scope::default())?;
        let (preview, pending) = review_file(
            &path,
            &password,
            destination.snapshot()?.as_ref(),
            false,
            destination.revision()?,
        )?;
        assert_eq!(preview.added, 1);
        pending.merge(
            &destination,
            &Choices {
                confirmed: true,
                ..Default::default()
            },
        )?;
        assert_eq!(
            destination
                .snapshot()?
                .login_for_protocol(&id, Protocol::Ssh)?
                .secret
                .value,
            "ssh-secret"
        );
        Ok(())
    }

    #[test]
    fn old_backup_without_secondary_credential_restores_pending_profile() -> Result<()> {
        use crate::store::{HostConnection, Protocol};

        let mut incoming = Vault::default();
        let host = Host {
            id: id(),
            name: "Older backup".into(),
            address: "files.example".into(),
            username: "ssh-user".into(),
            port: 22,
            auth: Auth::Agent,
            protocols: vec![Protocol::Ssh, Protocol::Ftp],
            connections: vec![HostConnection {
                protocol: Protocol::Ftp,
                port: 21,
                username: Some("ftp-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            }],
            ..Default::default()
        };
        let id = host.id.clone();
        incoming.catalog.hosts.push(host);
        let mut destination = Vault::default();
        restore(&mut destination, incoming)?;
        assert_eq!(
            destination.host(&id)?.for_protocol(Protocol::Ftp).auth,
            Auth::Pending
        );
        Ok(())
    }

    #[test]
    fn portable_backups_exclude_device_secrets_history_and_trust() -> Result<()> {
        let mut src = source()?;
        let marker = id();
        src.credentials.insert(
            id(),
            Credential {
                value: marker.clone(),
                passphrase: String::new(),
            },
        );
        src.local
            .insert("sync".into(), serde_json::json!({"passphrase": marker}));
        src.catalog
            .known
            .insert("example.test".into(), marker.clone());
        src.catalog
            .activity
            .push(serde_json::from_value(serde_json::json!({
                "id": id(), "time": 1, "client":"test", "task":"test", "hosts":[],
                "tool":"list_hosts", "detail":marker, "outcome":"ok"
            }))?);
        let exported = portable(src);
        let json = serde_json::to_string(&exported)?;
        assert!(!json.contains(&marker));
        assert!(!json.contains("\"local\":"));
        assert!(exported.catalog.known.is_empty() && exported.catalog.activity.is_empty());
        assert_eq!(exported.credentials.len(), 1);
        Ok(())
    }

    #[test]
    fn optional_backup_sections_require_explicit_restore_and_match_reviewed_pins() -> Result<()> {
        let mut src = source()?;
        let endpoint = src.catalog.hosts[0].endpoint();
        let pin = format!("SHA256:{}", "A".repeat(43));
        src.catalog.known.insert(endpoint.clone(), pin.clone());
        src.catalog.known.insert("invalid".into(), pin.clone());
        src.local.insert("sync".into(), json!({"passphrase": id()}));
        src.local.insert(
            "preferences".into(),
            json!({
                "theme": "dark", "clipboardWrite": true, "terminal": {
                    "font-size": "17", "enquiry-response": "ignored", "keybind": "ignored"
                }
            }),
        );
        src.catalog.activity.push(crate::agent::Step {
            id: id(),
            time: 1,
            outcome: "ok".into(),
            detail: src.credentials.values().next().unwrap().value.clone(),
            ..Default::default()
        });
        src.catalog.activity.push(crate::agent::Step {
            id: id(),
            time: 2,
            outcome: "Pending".into(),
            ..Default::default()
        });
        let scope = Scope {
            settings: true,
            known: true,
            activity: true,
            audit: false,
        };
        let directory = tempfile::tempdir()?;
        let file = directory.path().join("complete.backup");
        let password = Zeroizing::new(id());
        let source_db = Store::memory_store()?;
        source_db.update(|v| {
            *v = src;
            Ok(())
        })?;
        write_backup(&file, &password, &source_db, &scope)?;
        let (data, audit) = read_backup(&file, &password, &Vault::default())?;
        assert!(audit.is_none());
        assert_eq!(data.local.len(), 1);
        assert_eq!(
            data.local["preferences"],
            json!({"theme":"dark","terminal":{"font-size":"17"}})
        );
        assert_eq!(data.catalog.known.len(), 1);
        assert_eq!(data.catalog.activity.len(), 1);
        assert_eq!(data.catalog.activity[0].detail, "[redacted]");

        let db = Store::memory_store()?;
        let plan = preview(db.snapshot()?.as_ref(), &data, false)?;
        assert_eq!((plan.added, plan.known.len()), (4, 1));
        let pending = Pending::new(&plan, &data, db.revision()?)?;
        let mut choices = Choices::default();
        assert!(pending.merge(&db, &choices).is_err());
        assert!(db.snapshot()?.catalog.hosts.is_empty());
        choices.confirmed = true;
        let result = pending.merge(&db, &choices)?;
        assert_eq!(result.review.disabled_startup, 1);
        let local = db.snapshot()?;
        assert!(
            local.catalog.known.is_empty()
                && local.catalog.activity.is_empty()
                && local.local.is_empty()
        );

        let pending = Pending::new(&preview(&local, &data, false)?, &data, db.revision()?)?;
        choices.settings = true;
        choices.activity = true;
        choices.trust.insert(endpoint.clone(), id());
        assert!(pending.merge(&db, &choices).is_err());
        assert!(db.snapshot()?.catalog.known.is_empty());
        choices.trust.insert(endpoint.clone(), pin.clone());
        let review = pending.merge(&db, &choices)?.review;
        assert_eq!(
            (review.settings, review.activity, review.trusted),
            (2, 1, 1)
        );
        let restored = db.snapshot()?;
        assert_eq!(restored.catalog.known[&endpoint], pin);
        assert!(preview(&restored, &data, false)?.known.is_empty());
        let pending = Pending::new(&preview(&restored, &data, false)?, &data, db.revision()?)?;
        assert!(pending.merge(&db, &choices).is_err());
        choices.trust.clear();
        let repeat = pending.merge(&db, &choices)?;
        assert!(repeat.catalog.is_none());
        assert_eq!(repeat.review.skipped_activity, 1);
        Ok(())
    }

    fn audit_entry(outputs: Vec<String>) -> crate::audit::Entry {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        crate::audit::Entry {
            record: crate::audit::Record {
                id: id(),
                time,
                task_id: id(),
                grant_id: id(),
                device: "Fixture desktop".into(),
                client: "Example client".into(),
                task: "Check uptime".into(),
                tool: "run_command".into(),
                status: "success".into(),
                decision: "reused".into(),
                scope: "hour".into(),
                hosts: outputs
                    .iter()
                    .map(|_| crate::audit::Host {
                        id: id(),
                        name: "Example host".into(),
                        status: "success".into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
            outputs,
        }
    }

    #[test]
    fn audit_requires_separate_consent_and_never_restores_permissions() -> Result<()> {
        let db = Store::memory_store()?;
        let mut vault = source()?;
        let marker = vault.credentials.values().next().unwrap().value.clone();
        vault
            .local
            .insert("mcp".to_owned(), json!({"enabled":true}));
        db.update(|v| {
            *v = vault;
            Ok(())
        })?;
        let message = "Fixture output".repeat(400);
        let mut item = audit_entry(vec![message.clone(), marker.clone()]);
        let original = item.record.clone();
        crate::audit::put(&db, &item)?;
        item.record.id = id();
        item.record.status = "running".into();
        crate::audit::put(&db, &item)?;
        let dir = tempfile::tempdir()?;
        let password = Zeroizing::new(id());
        let path = dir.path().join("audit.backup");
        let scope = Scope {
            audit: true,
            ..Default::default()
        };
        write_backup(&path, &password, &db, &scope)?;
        let data = fs::read(&path)?;
        assert!(data.starts_with(archive::FORMAT));
        for text in ["Fixture output", "Fixture desktop", &marker] {
            assert!(!data.windows(text.len()).any(|x| x == text.as_bytes()));
        }
        assert!(read_backup(&path, &id(), &Vault::default()).is_err());
        assert!(write_backup(&path, &password, &db, &scope).is_err());
        let dest = Store::temporary()?;
        let review = || {
            review_file(
                &path,
                &password,
                dest.snapshot()?.as_ref(),
                false,
                dest.revision()?,
            )
        };
        let (preview, pending) = review()?;
        let metadata = serde_json::to_value(&preview)?;
        assert_eq!(metadata["audit"]["count"], 1);
        assert_eq!(metadata["audit"]["devices"][0], "Fixture desktop");
        assert_eq!(metadata["audit"]["from"], original.time);
        assert_eq!(metadata["audit"]["to"], original.time);
        assert!(metadata["audit"]["bytes"].as_u64().unwrap() > message.len() as u64);
        assert!(!metadata.to_string().contains("Fixture output"));
        let mut options = Choices {
            confirmed: true,
            activity: true,
            ..Default::default()
        };
        assert_eq!(pending.merge(&dest, &options)?.review.audit, 0);
        assert!(crate::audit::scan(&dest, 0, 10)?.is_empty());
        options.audit = true;
        let result = review()?.1.merge(&dest, &options)?;
        assert_eq!(result.review.audit, 1);
        assert!(result.catalog.is_some());
        let copy = crate::audit::get(&dest, &original.id)?.unwrap();
        assert!(copy.record.restored);
        assert_ne!(copy.record.grant_id, original.grant_id);
        assert_eq!(copy.record.decision, "reused");
        assert_eq!(copy.outputs[0], message);
        assert!(copy.outputs[1] == "[redacted]");
        assert!(!dest.snapshot()?.local.contains_key("mcp"));
        assert!(dest.catalog()?.activity.is_empty());
        let repeated = review()?.1.merge(&dest, &options)?;
        assert_eq!(repeated.review.audit, 0);
        assert_eq!(repeated.review.skipped_audit, 1);
        let activity_only = dir.path().join("activity.backup");
        write_backup(
            &activity_only,
            &password,
            &db,
            &Scope {
                activity: true,
                ..Default::default()
            },
        )?;
        let (preview, pending) = review_file(
            &activity_only,
            &password,
            dest.snapshot()?.as_ref(),
            false,
            dest.revision()?,
        )?;
        assert!(preview.audit.is_none());
        assert!(pending.merge(&dest, &options).is_err());
        Ok(())
    }

    #[test]
    fn audit_after_preview_must_remain_intact_or_entire_restore_rolls_back() -> Result<()> {
        let db = Store::memory_store()?;
        db.update(|v| {
            *v = source()?;
            Ok(())
        })?;
        crate::audit::put(&db, &audit_entry(vec!["hello".into()]))?;
        let dir = tempfile::tempdir()?;
        let password = Zeroizing::new(id());
        let path = dir.path().join("audit.backup");
        write_backup(
            &path,
            &password,
            &db,
            &Scope {
                audit: true,
                ..Default::default()
            },
        )?;
        let dest = Store::memory_store()?;
        let (_, pending) = review_file(
            &path,
            &password,
            dest.snapshot()?.as_ref(),
            false,
            dest.revision()?,
        )?;
        let mut data = fs::read(&path)?;
        let end = data.len() - 1;
        data[end] ^= 1;
        fs::write(&path, &data)?;
        let options = Choices {
            confirmed: true,
            audit: true,
            ..Default::default()
        };
        assert!(pending.merge(&dest, &options).is_err());
        assert!(dest.catalog()?.hosts.is_empty());
        assert!(crate::audit::scan(&dest, 0, 10)?.is_empty());
        assert!(read_backup(&path, &password, dest.snapshot()?.as_ref()).is_err());
        fs::write(&path, &data[..end])?;
        assert!(read_backup(&path, &password, dest.snapshot()?.as_ref()).is_err());
        Ok(())
    }

    #[test]
    fn audit_archive_exceeds_the_legacy_limit_without_truncation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("large.backup");
        let password = Zeroizing::new(id());
        let scope = Scope {
            audit: true,
            ..Default::default()
        };
        let db = Store::memory_store()?;
        for _ in 0..2 {
            let item = audit_entry(vec!["ok".repeat(500_000); 17]);
            crate::audit::put(&db, &item)?;
        }
        write_backup(&path, &password, &db, &scope)?;
        assert!(fs::metadata(&path)?.len() > LIMIT as u64);
        let dest = Store::temporary()?;
        let (_, pending) = review_file(
            &path,
            &password,
            dest.snapshot()?.as_ref(),
            false,
            dest.revision()?,
        )?;
        let result = pending.merge(
            &dest,
            &Choices {
                confirmed: true,
                audit: true,
                ..Default::default()
            },
        )?;
        assert_eq!(result.review.audit, 2);
        let records = crate::audit::scan(&dest, 0, 10)?;
        assert_eq!(records.len(), 2);
        for (_, record) in records {
            let copy = crate::audit::get(&dest, &record.id)?.unwrap();
            assert_eq!(copy.outputs.len(), 17);
            assert!(copy
                .outputs
                .iter()
                .all(|s| s.len() == 1_000_000 && s.ends_with("ok")));
        }
        Ok(())
    }

    #[test]
    fn restoring_selected_conflicts_cannot_reuse_local_approvals_or_stale_previews() -> Result<()> {
        let db = Store::memory_store()?;
        let original = source()?;
        let host = original.catalog.hosts[0].clone();
        db.update(|local| {
            *local = original.clone();
            local.catalog.hosts[0].name = "keep".into();
            local.catalog.snippets[0].code = "echo changed".into();
            local.credentials.get_mut(&host.identity).unwrap().value = id();
            Ok(())
        })?;
        let plan = preview(db.snapshot()?.as_ref(), &original, false)?;
        assert_eq!(plan.conflicts.len(), 3);
        let serialized = serde_json::to_string(&plan)?;
        assert!(!serialized.contains("echo changed"));
        assert!(!serialized.contains(&original.credentials[&host.identity].value));
        let pending = Pending::new(&plan, &original, db.revision()?)?;
        let mut choices = Choices {
            confirmed: true,
            ..Default::default()
        };
        assert!(pending.merge(&db, &choices)?.catalog.is_none());
        choices.replace.insert(host.startup.clone());
        choices.replace.insert(host.identity.clone());
        let result = pending.merge(&db, &choices)?;
        assert_eq!(result.review.replaced, 2);
        let current = db.snapshot()?;
        assert_eq!(current.host(&host.id)?.name, "keep");
        assert!(current.host(&host.id)?.startup.is_empty());
        assert!(current.host(&host.id)?.auth == Auth::Pending);
        assert!(pending.merge(&db, &choices).is_err());
        let mut expired = Pending::new(
            &preview(&current, &original, false)?,
            &original,
            db.revision()?,
        )?;
        expired.created -= LIFETIME;
        assert!(expired.merge(&db, &choices).is_err());
        let mut replacement = original.clone();
        replacement.catalog.hosts[0].address = "different.test".into();
        let pending = Pending::new(
            &preview(&current, &replacement, false)?,
            &replacement,
            db.revision()?,
        )?;
        choices.replace = HashSet::from([host.id.clone()]);
        assert!(pending.merge(&db, &choices).is_err());
        assert_eq!(db.snapshot()?.host(&host.id)?.address, host.address);
        Ok(())
    }

    #[test]
    fn recovery_requires_separate_confirmation_and_keeps_unbound_forwards_disabled() -> Result<()> {
        let mut incoming = source()?;
        incoming.catalog.forwards[0].host.clear();
        let mut vault = Vault::default();
        let pending = Pending::new(&preview(&vault, &incoming, true)?, &incoming, None)?;
        let mut choices = Choices {
            confirmed: true,
            ..Default::default()
        };
        assert!(pending.apply(&mut vault, &choices).is_err());
        assert!(vault.catalog.hosts.is_empty());
        choices.new_vault = true;
        assert_eq!(pending.apply(&mut vault, &choices)?.added, 4);
        assert!(vault.catalog.forwards[0].host.is_empty());
        Ok(())
    }

    #[test]
    fn restoring_servers_preserves_local_pins_and_ignores_incoming_pins() -> Result<()> {
        let mut src = source()?;
        src.catalog.hosts[0].pinned = true;
        let id = src.catalog.hosts[0].id.clone();
        let portable = portable(src.clone());
        assert!(!portable.host(&id)?.pinned);
        assert!(serde_json::to_value(portable.host(&id)?)?
            .get("pinned")
            .is_none());
        let mut dest = Vault::default();
        restore(&mut dest, src)?;
        assert!(!dest.host(&id)?.pinned);
        dest.edit(
            Edit::Pin {
                id: id.clone(),
                pinned: true,
            },
            None,
        )?;
        restore(&mut dest, portable)?;
        assert!(dest.host(&id)?.pinned);
        Ok(())
    }

    #[test]
    fn encrypted_backup_round_trip_refuses_overwrites_and_wrong_passwords() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.backup");
        let mut src = source()?;
        let private = Host {
            id: id(),
            address: "private.test".into(),
            username: "test".into(),
            port: 22,
            auth: Auth::Password,
            ..Default::default()
        };
        src.edit(
            Edit::Host(private),
            Some(Credential {
                value: id(),
                passphrase: String::new(),
            }),
        )?;
        src.local
            .insert("sync".into(), serde_json::json!({"passphrase":id()}));
        let password = Zeroizing::new(id());
        let source_db = Store::memory_store()?;
        source_db.update(|v| {
            *v = src.clone();
            Ok(())
        })?;
        write_backup(&path, &password, &source_db, &Scope::default())?;
        let first = fs::read(&path)?;
        assert!(first.starts_with(b"TamioDesktop\x01"));
        assert!(write_backup(&path, &password, &source_db, &Scope::default()).is_err());
        assert!(fs::read(&path)? == first);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        assert!(read_backup(&path, &id(), &Vault::default()).is_err());
        let (incoming, audit) = read_backup(&path, &password, &Vault::default())?;
        assert!(audit.is_none());
        assert!(incoming.local.is_empty());
        let mut dest = Vault::default();
        restore(&mut dest, incoming)?;
        assert_eq!(dest.credentials.len(), 2);
        assert!(src.credentials == dest.credentials);
        assert!(src.catalog.hosts == dest.catalog.hosts);
        Ok(())
    }

    #[test]
    fn restore_ignores_forged_local_permissions_and_disables_auto_enrollment() -> Result<()> {
        for auth in [Auth::Auto, Auth::Agent, Auth::Identity, Auth::Password] {
            let mut src = source()?;
            let mut identity = src.catalog.identities[0].clone();
            identity.automatic = true;
            identity.username = "example".into();
            let mut host = src.catalog.hosts[0].clone();
            host.auth = auth.clone();
            match auth {
                Auth::Auto => host.username.clear(),
                Auth::Agent => host.agent_socket = "1password".into(),
                Auth::Identity => {
                    identity.auth = Auth::Agent;
                    identity.agent_socket = "1password".into();
                }
                Auth::Password => host.proxy = "example %h %p".into(),
                _ => unreachable!(),
            }
            src.edit_manual(Edit::Identity(identity.clone()), None, true)?;
            let private = (auth == Auth::Password).then(|| Credential {
                value: id(),
                passphrase: String::new(),
            });
            src.edit_manual(Edit::Host(host.clone()), private, true)?;
            assert!(src.login(&host.id).is_ok());
            assert!(!src.local.is_empty());
            let mut dest = Vault::default();
            dest.local.insert("timeout".into(), 9.into());
            let local = dest.local.clone();
            // Pass the actual source vault, including valid authorization
            // records, to simulate a backup crafted outside the app.
            let review = restore(&mut dest, src)?;
            assert_eq!(review.pending_local, 1);
            assert_eq!(review.disabled_startup, 1);
            assert_eq!(review.disabled_automatic, 1);
            assert!(dest.local == local);
            assert!(!dest.catalog.identities[0].automatic);
            assert!(dest.login(&host.id).is_err());
            let restored = dest.host(&host.id)?.clone();
            assert_eq!(restored.proxy, host.proxy);
            assert_eq!(restored.agent_socket, host.agent_socket);
            if matches!(auth, Auth::Identity | Auth::Auto) {
                dest.edit_manual(Edit::Identity(identity), None, true)?;
            }
            dest.edit_manual(Edit::Host(restored), None, true)?;
            assert!(dest.login(&host.id).is_ok());
        }
        Ok(())
    }

    #[test]
    fn restored_server_cannot_borrow_an_existing_custom_agent_permission() -> Result<()> {
        let mut src = source()?;
        let mut identity = src.catalog.identities[0].clone();
        identity.auth = Auth::Agent;
        identity.agent_socket = "1password".into();
        src.edit(Edit::Identity(identity.clone()), None)?;
        let mut dest = Vault::default();
        dest.edit_manual(Edit::Identity(identity), None, true)?;
        let local = dest.local.clone();
        let review = restore(&mut dest, src)?;
        assert_eq!(review.pending_auth, 1);
        assert!(dest.catalog.hosts[0].auth == Auth::Pending);
        assert!(dest.catalog.hosts[0].identity.is_empty());
        assert!(dest.local == local);
        Ok(())
    }

    #[test]
    fn duplicate_backup_ids_fail_before_adding_any_secret() -> Result<()> {
        let mut src = source()?;
        src.catalog.snippets[0]
            .id
            .clone_from(&src.catalog.identities[0].id);
        let mut dest = Vault::default();
        assert!(restore(&mut dest, src).is_err());
        assert!(dest.catalog.hosts.is_empty() && dest.credentials.is_empty());
        Ok(())
    }

    #[test]
    fn restore_keeps_compatible_references_and_leaves_local_trust_alone() -> Result<()> {
        for existing in [false, true] {
            let mut src = source()?;
            let mut dest = Vault::default();
            let host = src.catalog.hosts[0].clone();
            let secret = src.credentials[&host.identity].clone();
            if existing {
                dest.edit(
                    Edit::Identity(src.catalog.identities[0].clone()),
                    Some(secret.clone()),
                )?;
                dest.edit(Edit::Snippet(src.catalog.snippets[0].clone()), None)?;
            }
            src.catalog.known.insert(host.endpoint(), id());
            let review = restore(&mut dest, src)?;
            assert_eq!(
                (
                    review.pending_auth,
                    review.disabled_startup,
                    review.skipped_forwards
                ),
                (0, 0, 0)
            );
            let login = dest.login(&host.id)?;
            assert!(login.secret == secret && login.pin.is_none());
            assert_eq!(login.host.startup, host.startup);
            assert_eq!(dest.catalog.forwards.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn restore_never_binds_a_different_local_secret_or_command() -> Result<()> {
        for change_secret in [false, true] {
            let src = source()?;
            let mut dest = Vault::default();
            let host = src.catalog.hosts[0].clone();
            let mut secret = src.credentials[&host.identity].clone();
            if change_secret {
                secret.value = id();
            }
            dest.edit(
                Edit::Identity(src.catalog.identities[0].clone()),
                Some(secret.clone()),
            )?;
            let mut snippet = src.catalog.snippets[0].clone();
            snippet.code = "echo different".into();
            dest.edit(Edit::Snippet(snippet), None)?;
            let review = restore(&mut dest, src)?;
            assert_eq!(review.pending_auth, usize::from(change_secret));
            assert_eq!(review.disabled_startup, 1);
            assert!(dest.host(&host.id)?.startup.is_empty());
            assert!(dest.credentials[&host.identity] == secret);
            assert_eq!(dest.login(&host.id).is_err(), change_secret);
            if change_secret {
                let restored = dest.host(&host.id)?;
                assert!(restored.auth == Auth::Pending && restored.identity.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn restore_skips_forwards_when_the_existing_host_changed() -> Result<()> {
        let src = source()?;
        let mut dest = Vault::default();
        let existing = Host {
            id: src.catalog.hosts[0].id.clone(),
            address: "other.test".into(),
            port: 22,
            username: "user".into(),
            ..Host::default()
        };
        dest.edit(Edit::Host(existing), None)?;
        let review = restore(&mut dest, src)?;
        assert_eq!(review.skipped_forwards, 1);
        assert!(dest.catalog.forwards.is_empty());
        assert_eq!(dest.catalog.hosts[0].address, "other.test");
        Ok(())
    }

    #[test]
    fn restore_preserves_zero_port_drafts_without_permitting_invalid_hosts() -> Result<()> {
        let mut incoming = source()?;
        let local = incoming.clone();
        let draft = &mut incoming.catalog.forwards[0];
        draft.name.clear();
        draft.port = 0;
        draft.destination = "[::1]".into();
        let mut invalid = draft.clone();
        invalid.id = id();
        invalid.destination = "invalid host".into();
        incoming.catalog.forwards.push(invalid);
        let review = preview(&local, &incoming, false)?;
        let change = review
            .conflicts
            .iter()
            .find(|c| c.kind == "Port forward")
            .unwrap();
        assert!(change.before.starts_with("-L :2345 → :80"));
        assert_eq!(change.after, "-L :2345 → :0");
        let mut restored = Vault::default();
        let review = restore(&mut restored, incoming)?;
        assert_eq!(review.skipped_forwards, 1);
        assert_eq!(restored.catalog.forwards.len(), 1);
        let draft = &restored.catalog.forwards[0];
        assert_eq!(draft.port, 0);
        assert_eq!(draft.host, restored.catalog.hosts[0].id);
        assert_eq!(draft.stored_address(), Some("::1"));
        assert!(draft.target_address().is_none());
        Ok(())
    }

    #[test]
    fn invalid_legacy_forward_does_not_block_valid_servers_or_ipv6_rules() -> Result<()> {
        let mut src = source()?;
        let mut other = src.catalog.forwards[0].clone();
        src.catalog.forwards[0].destination = "invalid destination".into();
        other.id = id();
        other.destination = "[::1]".into();
        src.catalog.forwards.push(other);
        let mut dest = Vault::default();
        let review = restore(&mut dest, src)?;
        assert_eq!(review.skipped_forwards, 1);
        assert_eq!(dest.catalog.hosts.len(), 1);
        assert_eq!(dest.credentials.len(), 1);
        assert_eq!(dest.catalog.forwards.len(), 1);
        assert_eq!(dest.catalog.forwards[0].destination, "::1");
        Ok(())
    }
}
