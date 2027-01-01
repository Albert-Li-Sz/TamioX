use aes_gcm::{
    aead::{Aead, AeadCore, OsRng},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    #[default]
    Agent,
    Auto,
    Password,
    Key,
    Identity,
    None,
    Pending,
}

/// The transport used by a saved server. Older vaults omit this field and
/// deserialize as SSH so existing records keep their original behaviour.
#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Ssh,
    Telnet,
    Serial,
    Vnc,
    Rdp,
    Ftp,
    Smb,
    Webdav,
    Nfs,
}

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum WebdavScheme {
    Http,
    #[default]
    Https,
}

fn protocol_port(protocol: Protocol) -> u16 {
    match protocol {
        Protocol::Ssh => 22,
        Protocol::Telnet => 23,
        Protocol::Serial => 0,
        Protocol::Vnc => 5900,
        Protocol::Rdp => 3389,
        Protocol::Ftp => 21,
        Protocol::Smb => 445,
        Protocol::Webdav => 443,
        Protocol::Nfs => 2049,
    }
}

/// Settings that belong to one enabled connection rather than to the host as
/// a whole. Legacy hosts keep using `port` and `folder` when this list is empty.
#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Eq, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct HostConnection {
    pub protocol: Protocol,
    pub port: u16,
    pub folder: String,
    pub username: Option<String>,
    pub auth: Option<Auth>,
    pub identity: Option<String>,
    #[serde(default)]
    pub webdav_scheme: WebdavScheme,
    pub device: String,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub parity: String,
    pub stop_bits: String,
    pub flow_control: String,
    pub workgroup: String,
}

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum DevicePreset {
    #[default]
    Server,
    Switch,
    Nas,
    Router,
    Custom,
}

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum FtpSecurity {
    #[default]
    Required,
    Preferred,
    Plain,
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Host {
    pub id: String,
    pub name: String,
    pub group: String,
    pub tags: String,
    pub address: String,
    pub port: u16,
    #[serde(default)]
    pub protocol: Protocol,
    /// Capabilities enabled for this host. An empty vector represents a legacy
    /// record and is interpreted as the single `protocol` route.
    #[serde(default)]
    pub protocols: Vec<Protocol>,
    #[serde(default)]
    pub connections: Vec<HostConnection>,
    #[serde(default)]
    pub preset: DevicePreset,
    #[serde(default)]
    pub ftp_security: FtpSecurity,
    #[serde(default)]
    pub region: String,
    pub username: String,
    pub auth: Auth,
    pub identity: String,
    pub folder: String,
    pub comment: String,
    pub startup: String,
    pub proxy: String,
    pub integration: bool,
    pub last_used: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    pub banner: String,
    pub agent_socket: String,
    pub agent_key: String,
}

impl Host {
    pub fn endpoint(&self) -> String {
        format!("[{}]:{}", self.address.to_lowercase(), self.port)
    }

    pub fn enabled_protocols(&self) -> Vec<Protocol> {
        let values = if self.protocols.is_empty() {
            vec![self.protocol]
        } else {
            self.protocols.clone()
        };
        let mut protocols = Vec::with_capacity(values.len() + 1);
        for value in values {
            if !protocols.contains(&value) {
                protocols.push(value);
            }
        }
        if !protocols.contains(&self.protocol) {
            protocols.insert(0, self.protocol);
        }
        protocols
    }

    // Local proxy and agent permissions belong to the SSH endpoint even if
    // another protocol is the default action for this device.
    fn ssh_or_default(&self) -> std::borrow::Cow<'_, Self> {
        if self.protocol != Protocol::Ssh && self.enabled_protocols().contains(&Protocol::Ssh) {
            std::borrow::Cow::Owned(self.for_protocol(Protocol::Ssh))
        } else {
            std::borrow::Cow::Borrowed(self)
        }
    }

    fn uses_identity(&self, id: &str) -> bool {
        (self.auth == Auth::Identity && self.identity == id)
            || self.connections.iter().any(|route| {
                route.auth == Some(Auth::Identity) && route.identity.as_deref() == Some(id)
            })
    }

    /// Fill missing per-protocol profiles while preserving values already
    /// entered for a capability. This is also used when a host is first saved,
    /// so backups and in-memory edits have the same canonical shape.
    pub fn normalize_connections(&mut self) {
        // Older drafts accepted a complete WebDAV URL in the address field.
        // Keep those records usable while storing the scheme and path in the
        // same independent profile used by newly edited hosts.
        let legacy_webdav_scheme = if self.protocol == Protocol::Webdav {
            reqwest::Url::parse(self.address.trim())
                .ok()
                .and_then(|url| match url.scheme() {
                    "http" => Some(WebdavScheme::Http),
                    "https" => Some(WebdavScheme::Https),
                    _ => None,
                })
        } else {
            None
        };
        if self.protocol == Protocol::Webdav {
            if let Ok(url) = reqwest::Url::parse(self.address.trim()) {
                if matches!(url.scheme(), "http" | "https") {
                    if let Some(host) = url.host_str() {
                        self.address = host.to_owned();
                    }
                    if let Some(port) = url.port() {
                        self.port = port;
                    }
                    if self.folder.trim().is_empty() && url.path() != "/" {
                        self.folder = url.path().to_owned();
                    }
                }
            }
        }
        let enabled = self.enabled_protocols();
        self.protocols = enabled.clone();
        for protocol in enabled {
            if self
                .connections
                .iter()
                .all(|connection| connection.protocol != protocol)
            {
                self.connections.push(HostConnection {
                    protocol,
                    port: if protocol == self.protocol {
                        self.port
                    } else {
                        protocol_port(protocol)
                    },
                    folder: if protocol == self.protocol {
                        self.folder.clone()
                    } else {
                        String::new()
                    },
                    username: Some(self.username.clone()),
                    auth: Some(self.auth.clone()),
                    identity: (!self.identity.is_empty()).then(|| self.identity.clone()),
                    webdav_scheme: if protocol == Protocol::Webdav {
                        legacy_webdav_scheme.unwrap_or_default()
                    } else {
                        WebdavScheme::Https
                    },
                    ..HostConnection::default()
                });
            }
        }
        if let Some(scheme) = legacy_webdav_scheme {
            if let Some(connection) = self
                .connections
                .iter_mut()
                .find(|connection| connection.protocol == Protocol::Webdav)
            {
                connection.webdav_scheme = scheme;
            }
        }
        if let Some(connection) = self
            .connections
            .iter_mut()
            .find(|connection| connection.protocol == self.protocol)
        {
            connection.username = Some(self.username.clone());
            connection.auth = Some(self.auth.clone());
            connection.identity = (!self.identity.is_empty()).then(|| self.identity.clone());
        }
    }

    /// Apply one connection profile without mutating the saved host. The
    /// resulting value is passed to a single session or file operation.
    pub fn for_protocol(&self, protocol: Protocol) -> Self {
        let mut host = self.clone();
        host.protocol = protocol;
        if let Some(connection) = self
            .connections
            .iter()
            .find(|connection| connection.protocol == protocol)
        {
            if connection.port > 0 {
                host.port = connection.port;
            }
            host.folder.clone_from(&connection.folder);
            if let Some(username) = &connection.username {
                host.username.clone_from(username);
            }
            if let Some(auth) = &connection.auth {
                host.auth = auth.clone();
                host.identity = connection.identity.clone().unwrap_or_default();
                if host.auth != Auth::Identity {
                    host.identity.clear();
                }
            }
        }
        if protocol != Protocol::Ssh && self.enabled_protocols().contains(&Protocol::Ssh) {
            host.startup.clear();
            host.proxy.clear();
            host.integration = false;
        }
        host
    }
}
#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub group: String,
    pub auth: Auth,
    #[serde(default)]
    pub public_key: String,
    #[serde(default)]
    pub agent_socket: String,
    #[serde(default)]
    pub agent_key: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub automatic: bool,
    #[serde(default)]
    pub comment: String,
}
#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub group: String,
    pub code: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub symbol: String,
}
#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Forward {
    pub id: String,
    pub name: String,
    pub host: String,
    pub remote: bool,
    pub listen: u16,
    pub destination: String,
    pub port: u16,
}

impl Forward {
    pub(crate) fn stored_address(&self) -> Option<&str> {
        // Older backups may contain bracketed IPv6. The native SSH and TCP
        // APIs accept the address without brackets.
        let target = self
            .destination
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|s| s.parse::<std::net::Ipv6Addr>().is_ok())
            .unwrap_or(&self.destination);
        valid_address(target).then_some(target)
    }

    pub(crate) fn target_address(&self) -> Option<&str> {
        self.stored_address().filter(|_| self.port != 0)
    }

    // Tamio used zero for an unfinished target. Keep that representation in
    // backups and sync files, but never turn a normal save into a draft.
    pub(crate) fn into_saved_edit(self) -> Edit {
        if self.port == 0 {
            Edit::ForwardDraft(self)
        } else {
            Edit::Forward(self)
        }
    }
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Catalog {
    #[serde(skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    pub temporary: bool,
    // Responses from concurrent commands may cross in transit. Only assign
    // a sequence while holding the store lock, never accept one from a file.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    #[serde(
        rename = "pinOrder",
        skip_deserializing,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub pin_order: Vec<String>,
    // Only an issued catalog carries these hints. Restored and synced records
    // must use the credentials and permissions on the receiving device.
    #[serde(
        rename = "automaticIdentities",
        skip_deserializing,
        skip_serializing_if = "Option::is_none"
    )]
    pub automatic_identities: Option<Vec<String>>,
    #[serde(
        rename = "keyAlgorithms",
        skip_deserializing,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub key_algorithms: BTreeMap<String, String>,
    pub hosts: Vec<Host>,
    pub identities: Vec<Identity>,
    pub snippets: Vec<Snippet>,
    pub forwards: Vec<Forward>,
    pub known: BTreeMap<String, String>,
    #[serde(default)]
    pub activity: Vec<crate::agent::Step>,
}
impl Vault {
    // Only the local pin grants background monitoring. A saved order
    // cannot restore a removed or revoked pin.
    fn pin_order(&self) -> Vec<String> {
        let mut remaining: std::collections::HashSet<&str> = self
            .catalog
            .hosts
            .iter()
            .filter(|h| h.pinned)
            .map(|h| h.id.as_str())
            .collect();
        let mut order = Vec::with_capacity(remaining.len());
        if let Some(previous) = self.local.get("pinOrder").and_then(|v| v.as_array()) {
            for id in previous.iter().filter_map(|v| v.as_str()) {
                if remaining.remove(id) {
                    order.push(id.to_owned());
                }
            }
        }
        for host in &self.catalog.hosts {
            if remaining.remove(host.id.as_str()) {
                order.push(host.id.clone());
            }
        }
        order
    }

    fn issued(&self, temporary: bool) -> Catalog {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut catalog = self.catalog.clone();
        catalog.generation = Some(NEXT.fetch_add(1, Ordering::Relaxed));
        catalog.temporary = temporary;
        catalog.pin_order = self.pin_order();
        catalog.automatic_identities = Some(
            self.automatic_identities()
                .iter()
                .map(|i| i.id.clone())
                .collect(),
        );
        catalog.key_algorithms = self
            .catalog
            .identities
            .iter()
            .filter_map(|i| {
                crate::keys::identity_algorithm(self, i).map(|algorithm| (i.id.clone(), algorithm))
            })
            .collect();
        catalog
    }
}
#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Credential {
    pub value: String,
    pub passphrase: String,
}
impl Credential {
    pub fn import_key(&mut self, home: &Path) -> Result<()> {
        if crate::keys::resolve_draft(self)? {
            return Ok(());
        }
        let input = self.value.trim();
        crate::keys::reject_public_input(input)?;
        if input.is_empty() || input.starts_with("-----BEGIN ") {
            return Ok(());
        }
        let path = Path::new(input).to_owned();
        self.read_key_file(&path, home)
    }

    pub(crate) fn read_key_file(&mut self, input: &Path, home: &Path) -> Result<()> {
        use std::io::Read;
        let path = match input.strip_prefix("~") {
            Ok(relative) => home.join(relative),
            Err(_) => input.to_owned(),
        };
        ensure!(
            path.is_absolute() && path.is_file(),
            "Paste a private key or enter its absolute file path"
        );
        let mut contents = Zeroizing::new(String::new());
        std::fs::File::open(path)?
            .take(1024 * 1024 + 1)
            .read_to_string(&mut contents)?;
        crate::keys::reject_public_input(contents.trim())?;
        ensure!(
            contents.len() <= 1024 * 1024
                && contents.starts_with("-----BEGIN ")
                && contents.contains("PRIVATE KEY-----"),
            "Invalid private key file"
        );
        self.value = std::mem::take(&mut contents);
        if !self.value.ends_with('\n') {
            self.value.push('\n');
        }
        Ok(())
    }

    pub(crate) fn use_saved_key(&mut self, saved: Option<&Credential>) -> Result<()> {
        if self.value.is_empty() {
            let existing = saved.context("Choose a saved SSH key")?;
            self.value.clone_from(&existing.value);
        }
        Ok(())
    }
}
impl Drop for Credential {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.value.zeroize();
        self.passphrase.zeroize();
    }
}

// Only the catalog crosses IPC. Omitting a credential retains the old one.
// An explicitly empty private key in the editor updates only its passphrase.
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Vault {
    pub catalog: Catalog,
    pub(crate) credentials: BTreeMap<String, Credential>,
    // Device-specific permissions and settings never travel with the catalog.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) local: BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyRecord {
    pub id: String,
    pub new_id: String,
    pub name: String,
}

#[derive(Deserialize)]
pub struct RemovalHost {
    pub id: String,
    pub name: String,
    pub username: String,
    pub endpoint: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "lowercase")]
// Host carries the complete encrypted connection configuration. Keeping the
// edit payload by value preserves the existing Tauri wire format.
#[allow(clippy::large_enum_variant)]
pub enum Edit {
    Host(Host),
    Identity(Identity),
    Snippet(Snippet),
    Forward(Forward),
    ForwardDraft(Forward),
    Delete(String),
    DeleteHosts(Vec<String>),
    RemoveIdentity {
        id: String,
        name: String,
        hosts: Vec<RemovalHost>,
    },
    RemoveServers {
        hosts: Vec<RemovalHost>,
        forwards: Vec<Forward>,
    },
    CopyHost(CopyRecord),
    CopyIdentity(CopyRecord),
    CopySnippet(CopyRecord),
    CopyForward(CopyRecord),
    Pin {
        id: String,
        pinned: bool,
    },
    Touch {
        id: String,
        endpoint: Option<String>,
        banner: Option<String>,
    },
    Forget(String),
    #[serde(alias = "forgetKey")]
    ForgetKey {
        endpoint: String,
        fingerprint: String,
    },
    #[serde(alias = "forgetAll")]
    ForgetAll(BTreeMap<String, String>),
    Trust {
        id: String,
        endpoint: String,
        username: Option<String>,
        fingerprint: String,
    },
    Import(Vec<Host>),
}
fn upsert<T>(list: &mut Vec<T>, value: T, matches: impl Fn(&T) -> bool) {
    if let Some(item) = list.iter_mut().find(|v| matches(v)) {
        *item = value;
    } else {
        list.push(value);
    }
}
fn check_id(id: &str) -> Result<()> {
    ensure!(
        uuid::Uuid::parse_str(id).is_ok_and(|uuid| !uuid.is_nil()),
        "Invalid record ID"
    );
    Ok(())
}

fn valid_address(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(['[', ']', '/'])
        && !value.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn valid_host_address(host: &Host) -> bool {
    if host.protocol == Protocol::Serial {
        return !host.address.trim().is_empty()
            && !host.address.chars().any(char::is_control)
            && !host.address.contains('\0');
    }
    valid_address(&host.address)
}

pub(crate) fn valid_fingerprint(key: &str) -> bool {
    key.strip_prefix("SHA256:").is_some_and(|fp| {
        fp.len() == 43
            && STANDARD_NO_PAD
                .decode(fp)
                .is_ok_and(|bytes| bytes.len() == 32)
    })
}

fn check_agent(socket: &str, key: &mut String) -> Result<()> {
    ensure!(
        !socket.chars().any(char::is_control) && !socket.contains("PRIVATE KEY-----"),
        "Invalid SSH agent socket"
    );
    if key.starts_with("SHA256:") {
        ensure!(valid_fingerprint(key), "Invalid SSH agent fingerprint");
    } else if !key.is_empty() {
        *key = crate::keys::validate_public_key(key)?;
    }
    Ok(())
}

#[derive(Default, Serialize)]
pub(crate) struct LocalPermissions {
    proxy: bool,
    socket: bool,
    auto: bool,
}

#[tauri::command]
pub(crate) async fn local_permissions(
    app: tauri::AppHandle,
    id: String,
) -> crate::Reply<LocalPermissions> {
    crate::blocking(move || crate::snapshot(&app)?.permissions(&id)).await
}

impl Vault {
    pub fn host(&self, id: &str) -> Result<&Host> {
        self.catalog
            .hosts
            .iter()
            .find(|h| h.id == id)
            .context("Server not found")
    }
    pub fn login(&self, id: &str) -> Result<crate::ssh::Login> {
        crate::ssh::Login::from_vault(self, id)
    }

    pub fn ssh_login(&self, id: &str) -> Result<crate::ssh::Login> {
        self.login_for_protocol(id, Protocol::Ssh)
    }

    pub fn login_for_protocol(&self, id: &str, protocol: Protocol) -> Result<crate::ssh::Login> {
        let host = self.host(id)?;
        ensure!(
            host.enabled_protocols().contains(&protocol),
            "Connection protocol is not enabled"
        );
        crate::ssh::Login::from_vault_protocol(self, id, protocol)
    }

    fn permissions(&self, id: &str) -> Result<LocalPermissions> {
        if let Ok(host) = self.host(id) {
            let host = host.ssh_or_default();
            Ok(LocalPermissions {
                proxy: !host.proxy.is_empty() && crate::ssh::proxy_permitted(self, &host),
                socket: !host.agent_socket.is_empty()
                    && crate::ssh::agent_permitted(self, id, &host.agent_socket),
                auto: host.auth == Auth::Auto && crate::ssh::auto_permitted(self, &host),
            })
        } else {
            let identity = self
                .catalog
                .identities
                .iter()
                .find(|i| i.id == id)
                .context("Identity not found")?;
            Ok(LocalPermissions {
                proxy: false,
                socket: !identity.agent_socket.is_empty()
                    && crate::ssh::agent_permitted(self, id, &identity.agent_socket),
                auto: identity.automatic,
            })
        }
    }

    fn host_mut(&mut self, id: &str) -> Result<&mut Host> {
        self.catalog
            .hosts
            .iter_mut()
            .find(|h| h.id == id)
            .context("Server not found")
    }

    pub(crate) fn clear_record_data(&mut self, id: &str) {
        self.credentials.remove(id);
        let prefix = format!("{id}::protocol:");
        self.credentials.retain(|key, _| !key.starts_with(&prefix));
        for kind in ["proxy", "socket", "auto", "openssh"] {
            self.local.remove(&format!("{kind}:{id}"));
        }
    }

    fn remove_servers(&mut self, hosts: &[RemovalHost], forwards: &[Forward]) -> Result<()> {
        const CHANGED: &str = "Servers or port forwards changed. Review them again.";
        // Compare the records shown at confirmation time. A later connection
        // or a change to a different server does not invalidate the selection.
        let mut selected: BTreeMap<_, _> = hosts.iter().map(|h| (&h.id, Some(h))).collect();
        ensure!(
            !selected.is_empty() && selected.len() == hosts.len(),
            CHANGED
        );
        for host in &self.catalog.hosts {
            if let Some(entry) = selected.get_mut(&host.id) {
                let expected = entry.take().context(CHANGED)?;
                ensure!(
                    host.name == expected.name
                        && host.username == expected.username
                        && host.endpoint() == expected.endpoint,
                    CHANGED
                );
            }
        }
        ensure!(selected.values().all(Option::is_none), CHANGED);
        ensure!(
            !self
                .catalog
                .identities
                .iter()
                .any(|i| selected.contains_key(&i.id)),
            CHANGED
        );
        let mut rules: BTreeMap<_, _> = forwards.iter().map(|f| (&f.id, f)).collect();
        ensure!(rules.len() == forwards.len(), CHANGED);
        for rule in &self.catalog.forwards {
            if selected.contains_key(&rule.host) {
                ensure!(rules.remove(&rule.id) == Some(rule), CHANGED);
            }
        }
        ensure!(rules.is_empty(), CHANGED);

        // A later restore of the deleted host ID must not reactivate a tunnel.
        for rule in &mut self.catalog.forwards {
            if selected.contains_key(&rule.host) {
                rule.host.clear();
            }
        }
        self.catalog.hosts.retain(|h| !selected.contains_key(&h.id));
        for id in selected.into_keys() {
            self.clear_record_data(id);
        }
        Ok(())
    }

    // The delete operation and the credentials table share a single ID namespace.
    pub(crate) fn check_new_id(&self, id: &str) -> Result<()> {
        check_id(id)?;
        let c = &self.catalog;
        ensure!(
            !c.hosts.iter().any(|h| h.id == id)
                && !c.identities.iter().any(|i| i.id == id)
                && !c.snippets.iter().any(|s| s.id == id)
                && !c.forwards.iter().any(|f| f.id == id)
                && !self.credentials.contains_key(id),
            "Duplicate ID"
        );
        Ok(())
    }
    fn copied_secret(&self, id: &str, auth: &Auth) -> Result<Option<Credential>> {
        if matches!(auth, Auth::Password | Auth::Key) {
            Ok(Some(
                self.credentials
                    .get(id)
                    .context("Missing credential")?
                    .clone(),
            ))
        } else {
            Ok(None)
        }
    }
    pub(crate) fn protocol_credential_key(id: &str, protocol: Protocol) -> String {
        if protocol == Protocol::Ssh {
            id.to_owned()
        } else {
            format!("{id}::protocol::{protocol:?}")
        }
    }

    fn credential(
        &mut self,
        id: &str,
        auth: &Auth,
        old: Option<Auth>,
        secret: Option<Credential>,
    ) -> Result<()> {
        if !matches!(auth, Auth::Key | Auth::Password) {
            self.credentials.remove(id);
        } else if let Some(secret) = secret.filter(|s| !s.value.is_empty()) {
            ensure!(secret.value.len() <= 1024 * 1024, "Credential too large");
            if *auth == Auth::Key {
                ensure!(
                    secret.value.contains("PRIVATE KEY-----"),
                    "Paste an SSH private key"
                );
            }
            self.credentials.insert(id.into(), secret);
        } else {
            ensure!(
                old.as_ref() == Some(auth) && self.credentials.contains_key(id),
                "Enter a password or private key"
            );
        }
        Ok(())
    }

    fn credential_key(id: &str, protocol: Option<Protocol>) -> String {
        protocol
            .map(|value| Self::protocol_credential_key(id, value))
            .unwrap_or_else(|| id.to_owned())
    }

    pub(crate) fn edit_protocol(
        &mut self,
        edit: Edit,
        secret: Option<Credential>,
        approved: bool,
        protocol: Protocol,
    ) -> Result<()> {
        self.apply_scoped(edit, secret, approved, Some(protocol))
    }
    pub fn edit(&mut self, edit: Edit, secret: Option<Credential>) -> Result<()> {
        self.apply(edit, secret, false)
    }

    // Only an explicit save from the editor can grant device access. The
    // importer, sync service and MCP tools all use edit(), even for updates.
    pub(crate) fn edit_manual(
        &mut self,
        edit: Edit,
        secret: Option<Credential>,
        trust_proxy: bool,
    ) -> Result<()> {
        // Check credentials and permissions without contacting the server.
        // Removing a pin must still work after a login becomes invalid.
        if let Edit::Pin { id, pinned: true } = &edit {
            self.ssh_login(id)?;
        }
        match edit {
            Edit::Host(host) => {
                let save = self.prepare_host_edit(host, secret, trust_proxy, None)?;
                save(self)
            }
            Edit::Identity(identity) => {
                let save = self.prepare_identity_edit(identity, secret, trust_proxy)?;
                save(self)
            }
            _ => self.apply(edit, secret, trust_proxy),
        }
    }

    fn prepare_host_edit(
        &self,
        mut host: Host,
        mut secret: Option<Credential>,
        approved: bool,
        protocol: Option<Protocol>,
    ) -> Result<impl FnOnce(&mut Vault) -> Result<()> + 'static> {
        let original = self.host(&host.id).ok().cloned();
        let credential_id = Self::credential_key(&host.id, protocol);
        let previous = self.credentials.get(&credential_id).cloned();
        let selected_protocol = protocol.unwrap_or(host.protocol);
        let selected = if protocol.is_some() {
            host.for_protocol(selected_protocol)
        } else {
            host.clone()
        };
        let selected_auth = selected.auth;
        let previous_auth = original.as_ref().map(|old| {
            if protocol.is_some() {
                old.for_protocol(selected_protocol).auth
            } else {
                old.auth.clone()
            }
        });
        if selected_auth == Auth::Key {
            if let Some(key) = &mut secret {
                key.use_saved_key(previous.as_ref().filter(|_| {
                    previous_auth
                        .as_ref()
                        .is_some_and(|auth| auth == &Auth::Key)
                }))?;
                crate::keys::identity_public_key(key, "")?;
            }
        }
        Ok(move |vault: &mut Vault| {
            let saved = vault.host(&host.id).ok();
            ensure!(
                match (original.as_ref(), saved) {
                    (Some(old), Some(current)) => crate::ssh::same_connection(old, current),
                    (None, None) => true,
                    _ => false,
                } && vault.credentials.get(&credential_id) == previous.as_ref(),
                "Server changed."
            );
            // Last connection information follows the record, even when its
            // address changes. A verified connection replaces it in Edit::Touch.
            if let Some(saved) = saved {
                host.last_used = saved.last_used;
                host.banner.clone_from(&saved.banner);
            }
            vault.apply_scoped(Edit::Host(host), secret, approved, protocol)
        })
    }

    fn prepare_identity_edit(
        &self,
        mut identity: Identity,
        mut secret: Option<Credential>,
        approved: bool,
    ) -> Result<impl FnOnce(&mut Vault) -> Result<()> + 'static> {
        let original = self
            .catalog
            .identities
            .iter()
            .find(|i| i.id == identity.id)
            .cloned();
        if original.is_none() {
            self.check_new_id(&identity.id)?;
        }
        let original_secret = self.credentials.get(&identity.id).cloned();
        if identity.auth == Auth::Key {
            if let Some(key) = &mut secret {
                key.use_saved_key(
                    original_secret
                        .as_ref()
                        .filter(|_| original.as_ref().is_some_and(|i| i.auth == Auth::Key)),
                )?;
            }
        }
        ensure!(
            !identity.automatic || approved || self.keeps_automatic(&identity, secret.as_ref()),
            "Approve automatic authentication first."
        );
        if identity.auth == Auth::Key {
            if let Some(key) = secret.as_ref().filter(|s| !s.value.is_empty()) {
                identity.public_key = crate::keys::identity_public_key(key, &identity.public_key)?;
            } else if let Some(old) = original.as_ref().filter(|i| i.auth == Auth::Key) {
                if identity.public_key.is_empty() || identity.public_key == old.public_key {
                    identity.public_key.clone_from(&old.public_key);
                } else {
                    let key = original_secret
                        .as_ref()
                        .context("Enter a password or private key")?;
                    identity.public_key =
                        crate::keys::identity_public_key(key, &identity.public_key)?;
                }
            }
        }
        // A key can take time to unlock. A concurrent change to this login
        // invalidates the result, while unrelated updates can safely stand.
        Ok(move |vault: &mut Vault| {
            let current = vault
                .catalog
                .identities
                .iter()
                .find(|i| i.id == identity.id);
            ensure!(
                current == original.as_ref()
                    && vault.credentials.get(&identity.id) == original_secret.as_ref(),
                "Identity changed. Reopen it and try again."
            );
            vault.apply(Edit::Identity(identity), secret, approved)
        })
    }

    // Generated keys were already verified before encryption by the key editor.
    pub(crate) fn edit_generated(
        &mut self,
        identity: Identity,
        secret: Credential,
        trust_proxy: bool,
    ) -> Result<()> {
        ensure!(
            identity.auth == Auth::Key && !identity.public_key.is_empty(),
            "Check identity details"
        );
        ensure!(
            !identity.automatic || trust_proxy,
            "Approve automatic authentication first."
        );
        self.apply(Edit::Identity(identity), Some(secret), trust_proxy)
    }

    fn retains_secret(&self, id: &str, secret: Option<&Credential>) -> bool {
        secret
            .filter(|s| !s.value.is_empty())
            .is_none_or(|s| self.credentials.get(id) == Some(s))
    }

    // Pinned servers can be monitored even when global monitoring is off.
    // Only an explicit local Pin action can add a monitoring target.
    pub(crate) fn keep_pin(&self, host: &Host, secret: Option<&Credential>) -> bool {
        self.host(&host.id).is_ok_and(|old| {
            old.pinned
                && crate::ssh::same_connection(old, host)
                && self.retains_secret(&host.id, secret)
        })
    }

    fn same_identity_login(
        &self,
        old: &Identity,
        identity: &Identity,
        secret: Option<&Credential>,
    ) -> bool {
        old.id == identity.id
            && old.auth == identity.auth
            && old.username == identity.username
            && old.agent_socket == identity.agent_socket
            && old.agent_key == identity.agent_key
            && self.retains_secret(&identity.id, secret)
    }

    fn keeps_automatic(&self, identity: &Identity, secret: Option<&Credential>) -> bool {
        self.catalog
            .identities
            .iter()
            .any(|old| old.automatic && self.same_identity_login(old, identity, secret))
    }

    fn apply(&mut self, edit: Edit, secret: Option<Credential>, approved: bool) -> Result<()> {
        self.apply_scoped(edit, secret, approved, None)
    }

    fn apply_scoped(
        &mut self,
        edit: Edit,
        secret: Option<Credential>,
        approved: bool,
        credential_protocol: Option<Protocol>,
    ) -> Result<()> {
        let forward_draft = matches!(&edit, Edit::ForwardDraft(_));
        let update_key_hints = matches!(
            &edit,
            Edit::Trust { .. }
                | Edit::Touch { .. }
                | Edit::Forget(_)
                | Edit::ForgetKey { .. }
                | Edit::ForgetAll(_)
        );
        match edit {
            Edit::Host(mut h) => {
                let id = h.id.clone();
                check_id(&id)?;
                if let Some(protocol) = credential_protocol {
                    ensure!(
                        h.enabled_protocols().contains(&protocol),
                        "Connection protocol is not enabled"
                    );
                    if protocol == h.protocol {
                        if let Some(connection) = h
                            .connections
                            .iter()
                            .find(|connection| connection.protocol == protocol)
                        {
                            if let Some(auth) = &connection.auth {
                                h.auth = auth.clone();
                                h.identity = connection.identity.clone().unwrap_or_default();
                            }
                        }
                    }
                }
                // Normalize capability lists at the vault boundary so legacy
                // records and MCP edits share one canonical representation.
                h.normalize_connections();
                ensure!(
                    valid_host_address(&h)
                        && (h.protocol == Protocol::Serial || h.port > 0)
                        && !h.username.chars().any(char::is_control)
                        && (matches!(h.protocol, Protocol::Serial)
                            || h.auth == Auth::Auto
                            || !h.username.trim().is_empty()),
                    "Check the address, port and username"
                );
                ensure!(
                    !h.proxy.contains('\0') && !h.proxy.contains("PRIVATE KEY-----"),
                    "Invalid proxy command"
                );
                if h.auth == Auth::Identity {
                    ensure!(
                        self.catalog.identities.iter().any(|i| i.id == h.identity),
                        "Choose an identity"
                    );
                } else {
                    h.identity.clear();
                }
                if h.ssh_or_default().auth == Auth::Agent {
                    check_agent(&h.agent_socket, &mut h.agent_key)?;
                } else {
                    h.agent_socket.clear();
                    h.agent_key.clear();
                }
                h.pinned = self.keep_pin(&h, secret.as_ref());
                let old = self.host(&id).ok();
                if old.is_some_and(|previous| previous.address != h.address) {
                    h.region.clear();
                }
                if old.is_none() {
                    self.check_new_id(&id)?;
                }
                let route = h.ssh_or_default();
                let prior = old.map(Host::ssh_or_default);
                let same_route = prior.as_ref().is_some_and(|old| {
                    old.protocol == route.protocol
                        && old.address == route.address
                        && old.port == route.port
                        && old.username == route.username
                        && old.proxy == route.proxy
                });
                let keep_socket = same_route
                    && prior.as_ref().is_some_and(|old| {
                        old.auth == Auth::Agent
                            && route.auth == Auth::Agent
                            && old.agent_socket == route.agent_socket
                            && old.agent_key == route.agent_key
                    });
                let keep_auto = same_route
                    && prior
                        .as_ref()
                        .is_some_and(|old| old.auth == Auth::Auto && route.auth == Auth::Auto);
                let selected_protocol = credential_protocol.unwrap_or(h.protocol);
                let selected_auth = if credential_protocol.is_some() {
                    h.for_protocol(selected_protocol).auth
                } else {
                    h.auth.clone()
                };
                let previous_auth = old.map(|v| {
                    if credential_protocol.is_some() {
                        v.for_protocol(selected_protocol).auth
                    } else {
                        v.auth.clone()
                    }
                });
                let credential_id = Self::credential_key(&id, credential_protocol);
                self.credential(&credential_id, &selected_auth, previous_auth, secret)?;
                if !same_route {
                    self.local.remove(&format!("proxy:{id}"));
                }
                if !keep_socket {
                    self.local.remove(&format!("socket:{id}"));
                }
                if !keep_auto {
                    self.local.remove(&format!("auto:{id}"));
                }
                if approved {
                    if !route.proxy.is_empty() {
                        crate::ssh::permit_proxy(self, &route)?;
                    }
                    if route.auth == Auth::Agent && !route.agent_socket.is_empty() {
                        crate::ssh::permit_agent(self, &id, &route.agent_socket)?;
                    }
                    if route.auth == Auth::Auto {
                        crate::ssh::permit_auto(self, &route)?;
                    }
                }
                upsert(&mut self.catalog.hosts, h, |item| item.id == id);
            }
            Edit::Import(hosts) => {
                for h in hosts {
                    ensure!(
                        h.auth == Auth::Agent && h.startup.is_empty() && self.host(&h.id).is_err(),
                        "Invalid imported server"
                    );
                    self.edit(Edit::Host(h), None)?;
                }
            }
            Edit::Identity(mut i) => {
                let id = i.id.clone();
                check_id(&id)?;
                ensure!(
                    !i.username.chars().any(char::is_control)
                        && matches!(i.auth, Auth::Key | Auth::Password | Auth::Agent),
                    "Check identity details"
                );
                if i.auth == Auth::Password {
                    i.public_key.clear();
                } else if !i.public_key.is_empty() {
                    i.public_key = crate::keys::validate_public_key(&i.public_key)?;
                }
                if i.auth == Auth::Agent {
                    if i.agent_key.is_empty() {
                        i.agent_key.clone_from(&i.public_key);
                    }
                    check_agent(&i.agent_socket, &mut i.agent_key)?;
                    if !i.public_key.is_empty() && i.agent_key != i.public_key {
                        ensure!(
                            crate::ssh::key_fingerprint(&i.agent_key)?
                                == crate::ssh::key_fingerprint(&i.public_key)?,
                            "Invalid SSH agent fingerprint"
                        );
                    }
                } else {
                    i.agent_key.clear();
                    i.agent_socket.clear();
                }
                if !approved && i.automatic {
                    i.automatic = self.keeps_automatic(&i, secret.as_ref());
                }
                let old = self.catalog.identities.iter().find(|v| v.id == id);
                if old.is_none() {
                    self.check_new_id(&id)?;
                }
                let same_login =
                    old.is_some_and(|v| self.same_identity_login(v, &i, secret.as_ref()));
                // Automatic sign-in tries enabled identities in name order.
                let was_auto = old.is_some_and(|v| v.automatic);
                let auto_changed = was_auto != i.automatic
                    || (was_auto && (!same_login || old.is_some_and(|v| v.name != i.name)));
                let keep_socket = old.is_some_and(|v| {
                    v.auth == Auth::Agent
                        && i.auth == Auth::Agent
                        && v.agent_socket == i.agent_socket
                        && v.agent_key == i.agent_key
                });
                self.credential(&id, &i.auth, old.map(|v| v.auth.clone()), secret)?;
                if !keep_socket {
                    self.local.remove(&format!("socket:{id}"));
                }
                if approved && i.auth == Auth::Agent && !i.agent_socket.is_empty() {
                    crate::ssh::permit_agent(self, &id, &i.agent_socket)?;
                }
                for host in &mut self.catalog.hosts {
                    if (auto_changed && host.auth == Auth::Auto)
                        || (!same_login && host.auth == Auth::Identity && host.identity == id)
                    {
                        host.pinned = false;
                    }
                }
                upsert(&mut self.catalog.identities, i, |item| item.id == id);
            }
            Edit::Snippet(s) => {
                let id = s.id.clone();
                check_id(&id)?;
                if !self.catalog.snippets.iter().any(|v| v.id == id) {
                    self.check_new_id(&id)?;
                }
                ensure!(!s.name.trim().is_empty(), "Enter a snippet name.");
                upsert(&mut self.catalog.snippets, s, |item| item.id == id);
            }
            Edit::Forward(mut f) | Edit::ForwardDraft(mut f) => {
                if !f.host.is_empty() {
                    self.host(&f.host)?;
                }
                let id = f.id.clone();
                check_id(&id)?;
                if !self.catalog.forwards.iter().any(|v| v.id == id) {
                    self.check_new_id(&id)?;
                }
                let address = if forward_draft {
                    f.stored_address().filter(|_| f.port == 0)
                } else {
                    f.target_address()
                };
                f.destination = address
                    .context("Check forwarding ports and destination")?
                    .into();
                upsert(&mut self.catalog.forwards, f, |item| item.id == id);
            }
            Edit::CopyHost(copy) => {
                self.check_new_id(&copy.new_id)?;
                let mut host = self.host(&copy.id)?.clone();
                // A private login gets its own encrypted entry. A shared
                // identity remains shared, without exposing either to IPC.
                host.normalize_connections();
                let mut credentials = Vec::new();
                for protocol in host.enabled_protocols() {
                    let key = Self::protocol_credential_key(&host.id, protocol);
                    let auth = host.for_protocol(protocol).auth;
                    if let Some(secret) = self.copied_secret(&key, &auth)? {
                        credentials.push((protocol, secret));
                    }
                }
                host.id = copy.new_id;
                host.name = copy.name;
                host.pinned = false;
                let primary = host.protocol;
                let secret = credentials
                    .iter()
                    .position(|(p, _)| *p == primary)
                    .map(|index| credentials.swap_remove(index).1);
                self.edit_protocol(Edit::Host(host.clone()), secret, false, primary)?;
                for (protocol, secret) in credentials {
                    self.edit_protocol(Edit::Host(host.clone()), Some(secret), false, protocol)?;
                }
            }
            Edit::CopyIdentity(copy) => {
                self.check_new_id(&copy.new_id)?;
                let mut identity = self
                    .catalog
                    .identities
                    .iter()
                    .find(|i| i.id == copy.id)
                    .context("Identity not found")?
                    .clone();
                let secret = self.copied_secret(&copy.id, &identity.auth)?;
                identity.id = copy.new_id;
                identity.name = copy.name;
                identity.automatic = false;
                self.edit(Edit::Identity(identity), secret)?;
            }
            Edit::CopySnippet(copy) => {
                self.check_new_id(&copy.new_id)?;
                let mut snippet = self
                    .catalog
                    .snippets
                    .iter()
                    .find(|s| s.id == copy.id)
                    .context("Snippet not found")?
                    .clone();
                snippet.id = copy.new_id;
                snippet.name = copy.name;
                self.edit(Edit::Snippet(snippet), None)?;
            }
            Edit::CopyForward(copy) => {
                self.check_new_id(&copy.new_id)?;
                let mut forward = self
                    .catalog
                    .forwards
                    .iter()
                    .find(|f| f.id == copy.id)
                    .context("Missing port forward")?
                    .clone();
                forward.id = copy.new_id;
                forward.name = copy.name;
                self.edit(forward.into_saved_edit(), None)?;
            }
            Edit::Pin { id, pinned } => {
                if self.host(&id)?.pinned != pinned {
                    let mut order = self.pin_order();
                    if pinned {
                        order.push(id.clone());
                    } else {
                        order.retain(|key| key != &id);
                    }
                    self.host_mut(&id)?.pinned = pinned;
                    if order.is_empty() {
                        self.local.remove("pinOrder");
                    } else {
                        self.local
                            .insert("pinOrder".into(), serde_json::json!(order));
                    }
                }
            }
            Edit::Touch {
                id,
                endpoint,
                banner,
            } => {
                let host = self.host_mut(&id)?;
                ensure!(
                    endpoint.is_none_or(|v| v == host.ssh_or_default().endpoint()),
                    "Server changed."
                );
                host.last_used = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
                if let Some(banner) = banner {
                    host.banner = banner
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(512)
                        .collect();
                }
            }
            Edit::RemoveIdentity { id, name, hosts } => {
                const CHANGED: &str = "Servers or identities changed. Review them again.";
                ensure!(
                    self.catalog
                        .identities
                        .iter()
                        .any(|i| i.id == id && i.name == name),
                    CHANGED
                );
                let mut expected: BTreeMap<_, _> = hosts.iter().map(|h| (&h.id, h)).collect();
                ensure!(expected.len() == hosts.len(), CHANGED);
                let affected = |h: &&Host| h.uses_identity(&id);
                for host in self.catalog.hosts.iter().filter(affected) {
                    let prior = expected.remove(&host.id).context(CHANGED)?;
                    ensure!(
                        host.name == prior.name
                            && host.username == prior.username
                            && host.endpoint() == prior.endpoint,
                        CHANGED
                    );
                }
                ensure!(expected.is_empty(), CHANGED);
                for host in &mut self.catalog.hosts {
                    if !host.uses_identity(&id) {
                        continue;
                    }
                    host.pinned = false;
                    if host.auth == Auth::Identity && host.identity == id {
                        host.identity.clear();
                        host.auth = Auth::Pending;
                    }
                    for route in &mut host.connections {
                        if route.auth == Some(Auth::Identity)
                            && route.identity.as_deref() == Some(&id)
                        {
                            route.auth = Some(Auth::Pending);
                            route.identity = None;
                        }
                    }
                }
                self.edit(Edit::Delete(id), None)?;
            }
            Edit::DeleteHosts(ids) => {
                // Store::update commits this batch only if every host can be removed.
                for id in ids {
                    self.host(&id)?;
                    self.edit(Edit::Delete(id), None)?;
                }
            }
            Edit::RemoveServers { hosts, forwards } => self.remove_servers(&hosts, &forwards)?,
            Edit::Delete(id) => {
                let c = &mut self.catalog;
                ensure!(
                    !c.hosts.iter().any(|h| h.uses_identity(&id)),
                    "This identity is still in use"
                );
                for rule in &mut c.forwards {
                    if rule.host == id {
                        rule.host.clear();
                    }
                }
                c.hosts.retain(|v| v.id != id);
                let removed_auto = c.identities.iter().any(|v| v.id == id && v.automatic);
                for h in &mut c.hosts {
                    if removed_auto && h.auth == Auth::Auto {
                        h.pinned = false;
                    }
                    if h.startup == id {
                        h.startup.clear();
                    }
                }
                c.identities.retain(|v| v.id != id);
                c.snippets.retain(|v| v.id != id);
                c.forwards.retain(|v| v.id != id);
                self.clear_record_data(&id);
            }
            Edit::Trust {
                id,
                endpoint,
                username,
                fingerprint,
            } => {
                let base = self.host(&id)?;
                ensure!(
                    base.enabled_protocols().contains(&Protocol::Ssh),
                    "Server changed."
                );
                let host = base.for_protocol(Protocol::Ssh);
                ensure!(
                    username.as_ref().is_none_or(|user| user == &host.username),
                    "Server changed."
                );
                ensure!(
                    host.endpoint() == endpoint
                        && !self.catalog.known.contains_key(&endpoint)
                        && valid_fingerprint(&fingerprint),
                    "Host key changed. Check the fingerprint in Settings."
                );
                self.catalog.known.insert(endpoint, fingerprint);
            }
            Edit::Forget(endpoint) => {
                self.catalog.known.remove(&endpoint);
            }
            Edit::ForgetKey {
                endpoint,
                fingerprint,
            } => {
                ensure!(
                    self.catalog.known.get(&endpoint) == Some(&fingerprint),
                    "Known hosts changed. Review them again."
                );
                self.catalog.known.remove(&endpoint);
            }
            Edit::ForgetAll(expected) => {
                ensure!(
                    self.catalog.known == expected,
                    "Known hosts changed. Review them again."
                );
                self.catalog.known.clear();
            }
        }
        if update_key_hints {
            crate::ssh::persist_host_key_hints(self);
        }
        Ok(())
    }
}

pub(crate) mod history;
mod regions;

struct CachedVault {
    data: Option<Vec<u8>>,
    vault: Arc<Vault>,
}

pub struct Store {
    db: Mutex<Connection>,
    key: Zeroizing<Vec<u8>>,
    temporary: bool,
    // Decrypting and parsing the whole vault on every read dominates batch
    // work. The stored ciphertext is the cache key, so a write from any
    // source replaces the entry and identical bytes always decode alike.
    cache: Mutex<Option<CachedVault>>,
}

// A preview holds only encrypted snapshots. The original blob is the
// compare-and-swap guard, including edits made by another TamioX process.
pub(crate) struct PreparedUpdate {
    original: Option<Vec<u8>>,
    replacement: Vec<u8>,
}

impl Store {
    pub(crate) fn is_temporary(&self) -> bool {
        self.temporary
    }

    pub(crate) fn temporary() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE vault (id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL)",
        )?;
        Ok(Self {
            db: Mutex::new(db),
            key: Zeroizing::new(Aes256Gcm::generate_key(&mut OsRng).to_vec()),
            temporary: true,
            cache: Mutex::new(None),
        })
    }

    // A recovery never renames or replaces the old database, its SQLite
    // sidecars, or its keyring entry. Only publish the new selection once
    // the new encrypted file can be opened again with the saved key.
    fn selection_file(dir: &Path) -> Result<Option<Vec<u8>>> {
        use std::io::Read;
        match std::fs::File::open(dir.join("active-vault")) {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(1025).read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= 1024, "Invalid vault selection");
                Ok(Some(bytes))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn selected(dir: &Path) -> Result<Option<uuid::Uuid>> {
        Self::selection_file(dir)?
            .map(|bytes| {
                let name = std::str::from_utf8(&bytes).context("Invalid vault selection")?;
                uuid::Uuid::parse_str(name.trim()).context("Invalid vault selection")
            })
            .transpose()
    }

    pub fn open(dir: &Path, service: &str) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        if let Some(id) = Self::selected(dir)? {
            let selected = dir.join(format!("vault-{id}"));
            ensure!(
                selected.join("vault.sqlite3").is_file(),
                "Recovered vault is missing."
            );
            return Self::open_file(&selected, &format!("{service}.vault-{id}"), false);
        }
        Self::open_file(dir, service, true)
    }

    pub(crate) fn recover_with_audit(
        dir: &Path,
        service: &str,
        vault: Vault,
        entries: impl IntoIterator<Item = Result<crate::audit::Entry>>,
        require_audit: bool,
    ) -> Result<(Self, usize)> {
        Self::recover_with(dir, vault, entries, require_audit, |path, id, create| {
            Self::open_file(path, &format!("{service}.vault-{id}"), create)
        })
    }

    fn recover_with(
        dir: &Path,
        vault: Vault,
        entries: impl IntoIterator<Item = Result<crate::audit::Entry>>,
        require_audit: bool,
        open: impl Fn(&Path, uuid::Uuid, bool) -> Result<Self>,
    ) -> Result<(Self, usize)> {
        use std::io::Write;
        std::fs::create_dir_all(dir)?;
        let previous = Self::selection_file(dir)?;
        let id = uuid::Uuid::new_v4();
        let path = dir.join(format!("vault-{id}"));
        std::fs::create_dir(&path)?;
        let db = open(&path, id, true)?;
        let (_, update) = db.prepare(move |dest| {
            *dest = vault;
            Ok(())
        })?;
        let (_, restored) = db.commit_transaction(update, |sql, key| {
            let count = crate::audit::restore_rows(sql, key, entries)?;
            ensure!(
                !require_audit || count > 0,
                "Choose data to restore to the new vault."
            );
            Ok(count)
        })?;
        drop(db);
        let verified = open(&path, id, false)?;
        if restored != 0 {
            crate::audit::visit_completed(&verified, |_| Ok(()))?;
        }
        if let Some(bytes) = &previous {
            // Keep the previous pointer even if it was itself unreadable.
            std::fs::write(path.join("previous-vault"), bytes)?;
        }
        let mut selection = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(selection, "{id}")?;
        selection.as_file().sync_all()?;
        ensure!(
            Self::selection_file(dir)? == previous,
            "Vault selection changed. Retry opening TamioX."
        );
        selection
            .persist(dir.join("active-vault"))
            .map_err(|e| e.error)?;
        Ok((verified, restored))
    }

    fn open_file(dir: &Path, service: &str, create: bool) -> Result<Self> {
        let path = dir.join("vault.sqlite3");
        let initialize = create && (!path.try_exists()? || path.metadata()?.len() == 0);
        let mut db = Connection::open(path)?;
        // A nonempty SQLite file without the expected table may be damaged.
        // Do not silently present it as an empty database.
        if initialize {
            db.execute_batch("CREATE TABLE IF NOT EXISTS vault (id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL)")?;
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM vault)", [], |r| r.get(0))?;
        ensure!(exists || create, "Recovered vault is missing.");
        let entry = keyring::Entry::new(service, "vault-v1")?;
        let key = match entry.get_secret() {
            Ok(key) => Zeroizing::new(key),
            Err(keyring::Error::NoEntry) if !exists => {
                let key = Zeroizing::new(Aes256Gcm::generate_key(&mut OsRng).to_vec());
                entry.set_secret(&key)?;
                key
            }
            Err(_) => {
                bail!("Unlock your system keyring to open TamioX. The database was left untouched.")
            }
        };
        ensure!(key.len() == 32, "Invalid vault key");
        tx.commit()?;
        let store = Self {
            db: Mutex::new(db),
            key,
            temporary: false,
            cache: Mutex::new(None),
        };
        // Do not cache a handle that cannot decrypt its contents. Recovery
        // and retry must still be able to choose another database.
        store.snapshot()?;
        Ok(store)
    }
    fn encrypted(db: &Connection) -> Result<Option<Vec<u8>>> {
        Ok(db
            .query_row("SELECT data FROM vault WHERE id=1", [], |r| r.get(0))
            .optional()?)
    }
    fn decrypt(&self, data: Option<&[u8]>) -> Result<Vault> {
        let mut vault = match data {
            Some(bytes) => decode(&self.key, bytes),
            None => Ok(Vault::default()),
        }?;
        // Normalize records as they enter the process. This keeps old vaults
        // usable immediately and makes the next write persist independent
        // protocol profiles without changing their SSH route.
        for host in &mut vault.catalog.hosts {
            host.normalize_connections();
        }
        Ok(vault)
    }
    fn read(&self, db: &Connection) -> Result<Vault> {
        self.decrypt(Self::encrypted(db)?.as_deref())
    }
    // Share one decoded vault between readers. The database is still read
    // under its lock on every call, so a changed blob is never served stale.
    fn shared(&self, db: &Connection) -> Result<Arc<Vault>> {
        let stored = Self::encrypted(db)?;
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.as_ref() {
            if entry.data == stored {
                return Ok(Arc::clone(&entry.vault));
            }
        }
        // Drop stale credentials even if decoding the replacement fails.
        // A missing row is an empty vault. A zero-length row is corrupt.
        *cache = None;
        let vault = Arc::new(self.decrypt(stored.as_deref())?);
        *cache = Some(CachedVault {
            data: stored,
            vault: Arc::clone(&vault),
        });
        Ok(vault)
    }

    fn invalidate_snapshot(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    pub(crate) fn prepare<T>(
        &self,
        apply: impl FnOnce(&mut Vault) -> Result<T>,
    ) -> Result<(T, PreparedUpdate)> {
        let original = {
            let db = self
                .db
                .lock()
                .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
            Self::encrypted(&db)?
        };
        let mut vault = self.decrypt(original.as_deref())?;
        let summary = apply(&mut vault)?;
        let replacement = encode(&self.key, &vault)?;
        Ok((
            summary,
            PreparedUpdate {
                original,
                replacement,
            },
        ))
    }
    pub(crate) fn commit(&self, update: PreparedUpdate) -> Result<Catalog> {
        self.commit_with(update, || Ok(()))
    }
    pub(crate) fn commit_with(
        &self,
        update: PreparedUpdate,
        finish: impl FnOnce() -> Result<()>,
    ) -> Result<Catalog> {
        self.commit_transaction(update, |_, _| finish())
            .map(|(catalog, ())| catalog)
    }
    pub(crate) fn commit_with_audit(
        &self,
        update: PreparedUpdate,
        entries: impl IntoIterator<Item = Result<crate::audit::Entry>>,
    ) -> Result<(Catalog, usize)> {
        self.commit_transaction(update, |db, key| {
            crate::audit::restore_rows(db, key, entries)
        })
    }
    fn commit_transaction<T>(
        &self,
        update: PreparedUpdate,
        finish: impl FnOnce(&Connection, &[u8]) -> Result<T>,
    ) -> Result<(Catalog, T)> {
        let vault = decode(&self.key, &update.replacement)?;
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let writes = match update.original {
            Some(old) => tx.execute(
                "UPDATE vault SET data=?1 WHERE id=1 AND data=?2",
                [&update.replacement, &old],
            )?,
            None => tx.execute(
                "INSERT OR IGNORE INTO vault (id, data) VALUES(1, ?1)",
                [&update.replacement],
            )?,
        };
        ensure!(
            writes == 1,
            "Your saved data changed. Preview the import again."
        );
        // Publish only after the local snapshot has passed its conflict check.
        // If the other side changed in the meantime, roll back this write.
        let result = finish(&tx, &self.key)?;
        tx.commit()?;
        self.invalidate_snapshot();
        Ok((vault.issued(self.temporary), result))
    }
    pub fn catalog(&self) -> Result<Catalog> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        Ok(self.shared(&db)?.issued(self.temporary))
    }
    pub fn snapshot(&self) -> Result<Arc<Vault>> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        self.shared(&db)
    }
    // Each encrypted write gets a fresh nonce. Polling just that prefix
    // avoids decrypting every credential when the vault has not changed.
    pub(crate) fn revision(&self) -> Result<Option<Vec<u8>>> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        Ok(db
            .query_row("SELECT substr(data,1,12) FROM vault WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub(crate) fn edit_manual(
        &self,
        edit: Edit,
        secret: Option<Credential>,
        trust_proxy: bool,
    ) -> Result<Catalog> {
        // Unlock encrypted keys before taking a write lock. Both editors check
        // that the login and saved secret still match the prepared snapshot.
        match edit {
            Edit::Identity(identity) if identity.auth == Auth::Key => {
                let save = self
                    .snapshot()?
                    .prepare_identity_edit(identity, secret, trust_proxy)?;
                self.update(save)
            }
            Edit::Host(host) if host.auth == Auth::Key && secret.is_some() => {
                let save = self
                    .snapshot()?
                    .prepare_host_edit(host, secret, trust_proxy, None)?;
                self.update(save)
            }
            _ => self.update(|vault| vault.edit_manual(edit, secret, trust_proxy)),
        }
    }

    pub(crate) fn edit_manual_protocol(
        &self,
        edit: Edit,
        secret: Option<Credential>,
        trust_proxy: bool,
        protocol: Protocol,
    ) -> Result<Catalog> {
        if let Edit::Host(host) = edit {
            let snapshot = self.snapshot()?;
            let save = snapshot.prepare_host_edit(host, secret, trust_proxy, Some(protocol))?;
            return self.update(save);
        }
        self.update(|vault| vault.edit_protocol(edit, secret, trust_proxy, protocol))
    }

    pub fn update(&self, apply: impl FnOnce(&mut Vault) -> Result<()>) -> Result<Catalog> {
        self.update_with_audit(&[], apply)
    }

    // Persist a grant and its audit trail in one transaction. A failed write
    // must never leave a new permission active without the matching event.
    pub(crate) fn update_with_audit(
        &self,
        entries: &[crate::audit::Entry],
        apply: impl FnOnce(&mut Vault) -> Result<()>,
    ) -> Result<Catalog> {
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut vault = self.read(&tx)?;
        apply(&mut vault)?;
        let bytes = encode(&self.key, &vault)?;
        tx.execute("INSERT OR REPLACE INTO vault VALUES(1,?1)", [bytes])?;
        if !entries.is_empty() {
            crate::audit::write_rows(&tx, &self.key, entries)?;
        }
        tx.commit()?;
        self.invalidate_snapshot();
        Ok(vault.issued(self.temporary))
    }

    // Audit rows share the selected vault's lifetime, key and writer lock,
    // without changing the catalog revision on every command.
    pub(crate) fn audit_transaction<T>(
        &self,
        behavior: TransactionBehavior,
        run: impl FnOnce(&Connection, &[u8]) -> Result<T>,
    ) -> Result<T> {
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        let tx = db.transaction_with_behavior(behavior)?;
        let result = run(&tx, &self.key)?;
        tx.commit()?;
        Ok(result)
    }
}
pub fn encode(key: &[u8], vault: &Vault) -> Result<Vec<u8>> {
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let plain = Zeroizing::new(serde_json::to_vec(vault)?);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow::anyhow!("Invalid key"))?;
    let sealed = cipher
        .encrypt(&nonce, plain.as_slice())
        .map_err(|_| anyhow::anyhow!("Could not encrypt database"))?;
    Ok([nonce.as_slice(), &sealed].concat())
}
pub fn decode(key: &[u8], data: &[u8]) -> Result<Vault> {
    ensure!(data.len() >= 28, "Truncated vault");
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow::anyhow!("Invalid key"))?;
    let plain = Zeroizing::new(
        cipher
            .decrypt(Nonce::from_slice(&data[..12]), &data[12..])
            .map_err(|_| anyhow::anyhow!("Could not unlock vault. Check the key and file."))?,
    );
    Ok(serde_json::from_slice(&plain)?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    impl Store {
        pub(crate) fn memory_store() -> Result<Store> {
            let db = Connection::open_in_memory()?;
            db.execute_batch("CREATE TABLE vault (id INTEGER PRIMARY KEY, data BLOB NOT NULL)")?;
            Ok(Store {
                db: Mutex::new(db),
                key: Zeroizing::new(Aes256Gcm::generate_key(&mut OsRng).to_vec()),
                temporary: false,
                cache: Mutex::new(None),
            })
        }
    }

    #[test]
    fn temporary_vault_is_isolated_and_marks_every_catalog() -> Result<()> {
        let db = Store::temporary()?;
        assert!(db.is_temporary() && db.catalog()?.temporary);
        assert!(
            db.update(|vault| vault.edit(Edit::Host(host("scratch")), None))?
                .temporary
        );
        let (_, update) = db.prepare(|_| Ok(()))?;
        assert!(db.commit(update)?.temporary);
        assert!(!db.snapshot()?.catalog.temporary);
        assert!(Store::temporary()?.catalog()?.hosts.is_empty());
        Ok(())
    }

    #[test]
    fn a_snapshot_is_shared_until_another_writer_changes_the_vault() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("vault.sqlite3");
        let key = Zeroizing::new(Aes256Gcm::generate_key(&mut OsRng).to_vec());
        let open = || -> Result<Store> {
            let db = Connection::open(&path)?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS vault (id INTEGER PRIMARY KEY, data BLOB NOT NULL)",
            )?;
            Ok(Store {
                db: Mutex::new(db),
                key: key.clone(),
                temporary: false,
                cache: Mutex::new(None),
            })
        };
        let reader = open()?;
        let writer = open()?;
        let before = reader.snapshot()?;
        assert!(Arc::ptr_eq(&before, &reader.snapshot()?));
        // A separate handle stands in for sync, MCP or a second app process.
        writer.update(|vault| vault.edit(Edit::Host(host("shared")), None))?;
        let after = reader.snapshot()?;
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(after.catalog.hosts[0].name, "shared");
        assert!(Arc::ptr_eq(&after, &reader.snapshot()?));
        Ok(())
    }

    #[test]
    fn vault_cache_distinguishes_missing_from_corrupt_and_releases_old_snapshots() -> Result<()> {
        let store = Store::memory_store()?;
        let empty = Arc::downgrade(&store.snapshot()?);
        store
            .db
            .lock()
            .unwrap()
            .execute("INSERT INTO vault VALUES (1,zeroblob(0))", [])?;
        assert!(store.snapshot().is_err());
        assert!(empty.upgrade().is_none());
        store.db.lock().unwrap().execute("DELETE FROM vault", [])?;
        let before = Arc::downgrade(&store.snapshot()?);
        store.update(|_| Ok(()))?;
        assert!(before.upgrade().is_none());
        let current = Arc::downgrade(&store.snapshot()?);
        let (_, import) = store.prepare(|_| Ok(()))?;
        store.commit(import)?;
        assert!(current.upgrade().is_none());
        Ok(())
    }

    #[test]
    fn recovery_switches_only_after_reopening_and_preserves_original_files() -> Result<()> {
        use std::fs;
        let dir = tempfile::tempdir()?;
        for name in ["vault.sqlite3", "vault.sqlite3-wal", "vault.sqlite3-shm"] {
            fs::write(dir.path().join(name), b"damaged")?;
        }
        fs::write(dir.path().join("active-vault"), b"damaged selection")?;
        assert!(Store::selected(dir.path()).is_err());
        let key = Zeroizing::new(Aes256Gcm::generate_key(&mut OsRng).to_vec());
        let open = |path: &Path, _: Uuid, create: bool| -> Result<Store> {
            let db = Connection::open(path.join("vault.sqlite3"))?;
            if create {
                db.execute_batch(
                    "CREATE TABLE vault (id INTEGER PRIMARY KEY, data BLOB NOT NULL)",
                )?;
            }
            let store = Store {
                db: Mutex::new(db),
                key: key.clone(),
                temporary: false,
                cache: Mutex::new(None),
            };
            store.snapshot()?;
            Ok(store)
        };
        let mut source = Vault::default();
        source.edit(Edit::Host(host("recovered")), None)?;
        let (recovered, count) = Store::recover_with(dir.path(), source.clone(), [], false, open)?;
        assert_eq!(count, 0);
        assert_eq!(recovered.catalog()?.hosts[0].name, "recovered");
        let selected = Store::selected(dir.path())?.context("Selection missing")?;
        let folder = dir.path().join(format!("vault-{selected}"));
        assert_eq!(
            fs::read(folder.join("previous-vault"))?,
            b"damaged selection"
        );
        assert_eq!(
            open(&folder, selected, false)?.catalog()?.hosts[0].name,
            "recovered"
        );
        let failed = Store::recover_with(dir.path(), source, [], false, |path, id, create| {
            ensure!(create, "test keyring unavailable on reopen");
            open(path, id, create)
        });
        assert!(failed.is_err());
        assert_eq!(Store::selected(dir.path())?, Some(selected));
        // An expired audit-only archive must not replace the user's vault
        // with an empty one. A valid archive must survive a full reopen.
        let mut audit = crate::audit::Entry::default();
        audit.record.id = Uuid::new_v4().to_string();
        audit.record.status = "success".into();
        let expired = Store::recover_with(
            dir.path(),
            Vault::default(),
            [Ok(audit.clone())],
            true,
            open,
        );
        assert!(expired.is_err());
        assert_eq!(Store::selected(dir.path())?, Some(selected));
        audit.record.time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let id = audit.record.id.clone();
        let (db, count) =
            Store::recover_with(dir.path(), Vault::default(), [Ok(audit)], true, open)?;
        assert_eq!(count, 1);
        assert!(crate::audit::get(&db, &id)?.unwrap().record.restored);
        assert_ne!(Store::selected(dir.path())?, Some(selected));
        for name in ["vault.sqlite3", "vault.sqlite3-wal", "vault.sqlite3-shm"] {
            assert_eq!(fs::read(dir.path().join(name))?, b"damaged");
        }
        Ok(())
    }

    fn host(name: &str) -> Host {
        Host {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            address: "example.org".into(),
            port: 22,
            username: "guest".into(),
            ..Default::default()
        }
    }

    #[test]
    fn ssh_settings_are_confined_to_the_verified_ssh_route() -> Result<()> {
        let mut vault = Vault::default();
        let record = Host {
            protocol: Protocol::Ftp,
            protocols: vec![
                Protocol::Ftp,
                Protocol::Ssh,
                Protocol::Serial,
                Protocol::Telnet,
            ],
            port: 21,
            auth: Auth::None,
            proxy: "example %h %p".into(),
            startup: "ssh-only".into(),
            integration: true,
            ..host("multi")
        };
        let id = record.id.clone();
        vault.edit_protocol(Edit::Host(record), None, true, Protocol::Ssh)?;
        for protocol in [Protocol::Ftp, Protocol::Serial, Protocol::Telnet] {
            let route = vault.login_for_protocol(&id, protocol)?.host;
            assert!(route.proxy.is_empty() && route.startup.is_empty() && !route.integration);
        }
        let route = vault.ssh_login(&id)?.host;
        assert_eq!(route.port, 22);
        assert_eq!(route.startup, "ssh-only");
        assert!(route.integration && !route.proxy.is_empty());
        assert!(vault.permissions(&id)?.proxy);
        let mut edited = vault.host(&id)?.clone();
        edited
            .connections
            .iter_mut()
            .find(|p| p.protocol == Protocol::Ssh)
            .unwrap()
            .port = 2222;
        vault.edit_protocol(Edit::Host(edited), None, false, Protocol::Ssh)?;
        assert!(!vault.permissions(&id)?.proxy);
        assert!(vault.ssh_login(&id).is_err());
        Ok(())
    }

    #[test]
    fn secondary_ssh_trust_uses_ssh_endpoint() -> Result<()> {
        let mut vault = Vault::default();
        let host = Host {
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ftp, Protocol::Ssh],
            port: 21,
            auth: Auth::None,
            ..host("multi")
        };
        let id = host.id.clone();
        vault.edit(Edit::Host(host), None)?;
        let ssh = vault.host(&id)?.for_protocol(Protocol::Ssh);
        assert_eq!(ssh.port, 22);
        vault.edit(
            Edit::Trust {
                id,
                username: Some(ssh.username.clone()),
                endpoint: ssh.endpoint(),
                fingerprint: crate::keys::fingerprint(b"fixture"),
            },
            None,
        )?;
        assert!(vault.catalog.known.contains_key(&ssh.endpoint()));
        vault.edit(
            Edit::Touch {
                id: ssh.id.clone(),
                endpoint: Some(ssh.endpoint()),
                banner: None,
            },
            None,
        )?;
        Ok(())
    }

    #[test]
    fn deleted_identity_clears_secondary_login() -> Result<()> {
        let mut vault = Vault::default();
        let identity = Identity {
            id: Uuid::new_v4().to_string(),
            name: "Shared".into(),
            auth: Auth::Agent,
            ..Default::default()
        };
        vault.edit(Edit::Identity(identity.clone()), None)?;
        let host = Host {
            protocol: Protocol::Ftp,
            protocols: vec![Protocol::Ftp, Protocol::Ssh],
            port: 21,
            auth: Auth::None,
            connections: vec![HostConnection {
                protocol: Protocol::Ssh,
                port: 22,
                username: Some("user".into()),
                auth: Some(Auth::Identity),
                identity: Some(identity.id.clone()),
                ..Default::default()
            }],
            ..host("multi")
        };
        let id = host.id.clone();
        vault.edit(Edit::Host(host), None)?;
        let result = vault.edit(
            Edit::RemoveIdentity {
                id: identity.id.clone(),
                name: identity.name.clone(),
                hosts: Vec::new(),
            },
            None,
        );
        assert!(result.is_err());
        let request = json!({"kind":"removeidentity", "data":{
            "id": identity.id, "name": identity.name,
            "hosts": [removal_host(vault.host(&id)?)]
        }});
        vault.edit(serde_json::from_value(request)?, None)?;
        let ssh = vault.host(&id)?.for_protocol(Protocol::Ssh);
        assert_eq!(ssh.auth, Auth::Pending);
        assert!(ssh.identity.is_empty());
        Ok(())
    }

    #[test]
    fn legacy_hosts_expose_their_default_protocol_as_a_capability() {
        let host = Host {
            protocol: Protocol::Telnet,
            ..host("legacy")
        };
        assert_eq!(host.enabled_protocols(), vec![Protocol::Telnet]);
    }

    #[test]
    fn capability_lists_keep_the_default_route_and_remove_duplicates() {
        let host = Host {
            protocol: Protocol::Ssh,
            protocols: vec![Protocol::Ftp, Protocol::Ssh, Protocol::Ftp],
            ..host("multi")
        };
        assert_eq!(host.enabled_protocols(), vec![Protocol::Ftp, Protocol::Ssh]);
    }

    #[test]
    fn protocol_profiles_apply_their_own_endpoint_and_login_fields() {
        let mut host = host("profiles");
        host.protocols = vec![Protocol::Ssh, Protocol::Telnet];
        host.connections = vec![
            HostConnection {
                protocol: Protocol::Ssh,
                port: 2222,
                folder: "/srv".into(),
                username: Some("ssh-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            },
            HostConnection {
                protocol: Protocol::Telnet,
                port: 2323,
                username: Some("telnet-user".into()),
                auth: Some(Auth::None),
                ..Default::default()
            },
        ];
        let ssh = host.for_protocol(Protocol::Ssh);
        assert_eq!(
            (ssh.port, ssh.username, ssh.folder),
            (2222, "ssh-user".into(), "/srv".into())
        );
        let telnet = host.for_protocol(Protocol::Telnet);
        assert_eq!(
            (telnet.port, telnet.username, telnet.auth),
            (2323, "telnet-user".into(), Auth::None)
        );
    }

    #[test]
    fn legacy_webdav_urls_migrate_to_address_scheme_port_and_folder() {
        let mut host = Host {
            address: "http://dav.example:5005/test".into(),
            port: 443,
            protocol: Protocol::Webdav,
            protocols: vec![Protocol::Webdav],
            ..host("dav")
        };
        host.normalize_connections();
        assert_eq!(host.address, "dav.example");
        assert_eq!(host.port, 5005);
        assert_eq!(host.folder, "/test");
        assert_eq!(
            host.connections
                .iter()
                .find(|connection| connection.protocol == Protocol::Webdav)
                .map(|connection| connection.webdav_scheme),
            Some(WebdavScheme::Http)
        );
    }

    #[test]
    fn copy_ftp_host() -> Result<()> {
        let mut vault = Vault::default();
        let mut host = host("ftp");
        host.protocol = Protocol::Ftp;
        host.protocols = vec![Protocol::Ftp];
        host.port = 1145;
        host.auth = Auth::Password;
        let id = host.id.clone();
        vault.edit_protocol(
            Edit::Host(host),
            Some(Credential {
                value: uuid::Uuid::new_v4().to_string(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ftp,
        )?;
        let copy = uuid::Uuid::new_v4().to_string();
        let request =
            serde_json::json!({"kind":"copyhost","data":{"id":id,"newId":copy,"name":"B"}});
        vault.edit(serde_json::from_value(request)?, None)?;
        assert!(vault.login_for_protocol(&copy, Protocol::Ftp).is_ok());
        Ok(())
    }

    #[test]
    fn non_ssh_passwords_are_scoped_to_the_protocol_profile() -> Result<()> {
        let mut vault = Vault::default();
        let mut host = host("ftp");
        host.protocol = Protocol::Ftp;
        host.protocols = vec![Protocol::Ftp];
        host.port = 1145;
        host.auth = Auth::Password;
        let id = host.id.clone();
        vault.edit_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "password".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ftp,
        )?;
        assert!(!vault.credentials.contains_key(&id));
        assert!(vault
            .credentials
            .contains_key(&Vault::protocol_credential_key(&id, Protocol::Ftp)));
        assert_eq!(
            vault.login_for_protocol(&id, Protocol::Ftp)?.secret.value,
            "password"
        );
        Ok(())
    }

    #[test]
    fn secondary_protocol_password_is_saved_when_ssh_uses_agent() -> Result<()> {
        let mut vault = Vault::default();
        let mut host = host("multi");
        host.auth = Auth::Agent;
        host.protocols = vec![Protocol::Ssh, Protocol::Ftp];
        host.connections = vec![HostConnection {
            protocol: Protocol::Ftp,
            port: 21,
            username: Some("ftp-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }];
        let id = host.id.clone();
        vault.edit_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "ftp-secret".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ftp,
        )?;

        assert_eq!(
            vault.host(&id)?.for_protocol(Protocol::Ftp).auth,
            Auth::Password
        );
        assert_eq!(
            vault.login_for_protocol(&id, Protocol::Ftp)?.secret.value,
            "ftp-secret"
        );
        assert_eq!(vault.host(&id)?.auth, Auth::Agent);
        Ok(())
    }

    #[test]
    fn secondary_ssh_password_uses_the_ssh_login_credential_key() -> Result<()> {
        let mut vault = Vault::default();
        let mut host = host("multi");
        host.protocol = Protocol::Ftp;
        host.protocols = vec![Protocol::Ftp, Protocol::Ssh];
        host.auth = Auth::None;
        host.connections = vec![HostConnection {
            protocol: Protocol::Ssh,
            port: 2222,
            username: Some("ssh-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }];
        let id = host.id.clone();
        vault.edit_protocol(
            Edit::Host(host),
            Some(Credential {
                value: "ssh-secret".into(),
                passphrase: String::new(),
            }),
            false,
            Protocol::Ssh,
        )?;

        assert_eq!(
            vault.login_for_protocol(&id, Protocol::Ssh)?.secret.value,
            "ssh-secret"
        );
        assert_eq!(
            vault
                .credentials
                .get(&Vault::protocol_credential_key(&id, Protocol::Ssh))
                .map(|value| value.value.as_str()),
            Some("ssh-secret")
        );
        Ok(())
    }

    fn secret() -> Credential {
        Credential {
            value: Uuid::new_v4().to_string(),
            passphrase: String::new(),
        }
    }

    fn pin(vault: &mut Vault, server: &Host) -> Result<()> {
        vault.edit(
            Edit::Pin {
                id: server.id.clone(),
                pinned: true,
            },
            None,
        )
    }

    #[test]
    fn missing_logins_cannot_be_pinned_but_can_always_be_unpinned() -> Result<()> {
        for auth in [
            Auth::Pending,
            Auth::Identity,
            Auth::Auto,
            Auth::Password,
            Auth::Key,
        ] {
            let mut v = Vault::default();
            let mut server = host("Incomplete");
            server.auth = auth;
            v.catalog.hosts.push(server.clone());
            let edit = |pinned| Edit::Pin {
                id: server.id.clone(),
                pinned,
            };
            assert!(v.edit_manual(edit(true), None, false).is_err());
            assert!(!v.host(&server.id)?.pinned);
            v.host_mut(&server.id)?.pinned = true;
            v.edit_manual(edit(false), None, false)?;
            assert!(!v.host(&server.id)?.pinned);
        }
        Ok(())
    }

    #[test]
    fn pins_restore_in_addition_order_without_reviving_revoked_hosts() -> Result<()> {
        let mut v = Vault::default();
        let (a, b) = (host("A"), host("B"));
        v.catalog.hosts = vec![a.clone(), b.clone()];
        pin(&mut v, &b)?;
        pin(&mut v, &a)?;
        let mut reopened: Vault = serde_json::from_slice(&serde_json::to_vec(&v)?)?;
        let order = reopened.clone().issued(false).pin_order;
        assert_eq!(order, [b.id.clone(), a.id.clone()]);
        assert!(serde_json::to_value(&reopened.catalog)?
            .get("pinOrder")
            .is_none());
        reopened.host_mut(&b.id)?.pinned = false;
        assert_eq!(reopened.pin_order(), std::slice::from_ref(&a.id));
        pin(&mut reopened, &b)?;
        assert_eq!(reopened.pin_order(), [a.id, b.id]);
        Ok(())
    }

    #[test]
    fn background_monitoring_requires_local_consent_for_the_same_login() -> Result<()> {
        let mut v = Vault::default();
        let mut original = host("Original");
        original.auth = Auth::Password;
        original.pinned = true;
        let credential = secret();
        v.edit(Edit::Host(original.clone()), Some(credential.clone()))?;
        assert!(!v.host(&original.id)?.pinned);
        pin(&mut v, &original)?;
        let mut renamed = original.clone();
        renamed.pinned = false;
        renamed.name = "Updated label".into();
        v.edit(Edit::Host(renamed.clone()), Some(credential))?;
        v.edit_manual(Edit::Host(renamed.clone()), None, false)?;
        assert!(v.host(&original.id)?.pinned);
        for change in 0..6 {
            let mut edited = original.clone();
            let mut replacement = None;
            match change {
                0 => edited.address = "other.test".into(),
                1 => edited.port += 1,
                2 => edited.username = "other".into(),
                3 => edited.proxy = "example %h %p".into(),
                4 => edited.auth = Auth::Agent,
                _ => replacement = Some(secret()),
            }
            let mut copy = v.clone();
            copy.edit_manual(Edit::Host(edited), replacement, false)?;
            assert!(!copy.host(&original.id)?.pinned);
        }
        let mut agent = host("Agent");
        v.edit(Edit::Host(agent.clone()), None)?;
        pin(&mut v, &agent)?;
        agent.agent_socket = "1password".into();
        v.edit(Edit::Host(agent.clone()), None)?;
        assert!(!v.host(&agent.id)?.pinned);
        pin(&mut v, &agent)?;
        agent.agent_key = crate::keys::fingerprint(b"other");
        v.edit(Edit::Host(agent.clone()), None)?;
        assert!(!v.host(&agent.id)?.pinned);
        Ok(())
    }

    #[test]
    fn changing_a_shared_secret_unpins_only_the_affected_servers() -> Result<()> {
        let mut v = Vault::default();
        let mut identity = Identity {
            id: Uuid::new_v4().to_string(),
            name: "Shared".into(),
            auth: Auth::Password,
            automatic: true,
            ..Default::default()
        };
        v.edit_manual(Edit::Identity(identity.clone()), Some(secret()), true)?;
        let mut direct = host("Direct");
        direct.auth = Auth::Identity;
        direct.identity.clone_from(&identity.id);
        let mut auto = host("Automatic");
        auto.auth = Auth::Auto;
        let other = host("Unrelated");
        for h in [&direct, &auto, &other] {
            v.edit_manual(Edit::Host(h.clone()), None, true)?;
            pin(&mut v, h)?;
        }
        identity.comment = "New comment".into();
        v.edit(Edit::Identity(identity.clone()), None)?;
        assert!(v.catalog.hosts.iter().all(|h| h.pinned));
        let identity_id = identity.id.clone();
        v.edit_manual(Edit::Identity(identity), Some(secret()), true)?;
        assert!(!v.host(&direct.id)?.pinned);
        assert!(!v.host(&auto.id)?.pinned);
        assert!(v.host(&other.id)?.pinned);
        pin(&mut v, &auto)?;
        v.edit(Edit::Delete(direct.id), None)?;
        v.edit(Edit::Delete(identity_id), None)?;
        assert!(!v.host(&auto.id)?.pinned);
        assert!(v.host(&other.id)?.pinned);
        Ok(())
    }

    #[test]
    fn catalog_responses_are_ordered_but_never_persist_the_order() -> Result<()> {
        let db = Store::memory_store()?;
        let first = db.catalog()?;
        let updated = db.update(|_| Ok(()))?;
        let (_, prepared) = db.prepare(|_| Ok(()))?;
        let committed = db.commit(prepared)?;
        let last = db.catalog()?;
        assert!(first.generation.is_some() && first.generation < updated.generation);
        assert!(
            updated.generation < committed.generation && committed.generation < last.generation
        );
        assert!(db.snapshot()?.catalog.generation.is_none());
        let supplied: Catalog = serde_json::from_value(serde_json::to_value(last)?)?;
        assert!(supplied.generation.is_none());
        assert!(serde_json::to_value(supplied)?.get("generation").is_none());
        Ok(())
    }

    #[test]
    fn old_catalog_defaults_and_device_metadata_stay_private() -> Result<()> {
        let server = host("Legacy");
        let identity = Uuid::new_v4().to_string();
        let credential = secret();
        let mut v: Vault = serde_json::from_value(json!({
            "catalog": {
                "hosts": [{"id":server.id,"name":server.name,"address":server.address,
                    "port":22,"username":"guest","auth":"identity","identity":identity}],
                "identities": [{"id":identity,"name":"Shared","group":"","auth":"password"}],
                "snippets": [{"id":Uuid::new_v4().to_string(),"name":"Test","group":"","code":"pwd"}],
                "forwards": [], "known": {}
            },
            "credentials": {&identity:&credential}
        }))?;
        assert!(v.local.is_empty() && v.catalog.activity.is_empty());
        assert!(
            !v.catalog.identities[0].automatic && v.catalog.identities[0].public_key.is_empty()
        );
        assert!(
            v.catalog.snippets[0].comment.is_empty() && v.catalog.snippets[0].symbol.is_empty()
        );
        let saved = v.host(&server.id)?;
        assert!(!saved.integration && saved.proxy.is_empty() && saved.last_used == 0);
        assert!(v.login(&server.id)?.secret == credential);
        let private_setting = Uuid::new_v4().to_string();
        v.local
            .insert("sync".into(), json!({"passphrase":private_setting}));
        let key = Aes256Gcm::generate_key(&mut OsRng);
        let reopened = decode(&key, &encode(&key, &v)?)?;
        assert!(reopened.local == v.local);
        let catalog = serde_json::to_string(&reopened.catalog)?;
        assert!(!catalog.contains(&credential.value) && !catalog.contains(&private_setting));
        assert!(catalog.contains("\"agentSocket\"") && catalog.contains("\"lastUsed\""));
        Ok(())
    }

    #[test]
    fn copying_a_server_keeps_private_credentials_private_and_shared_ones_shared() -> Result<()> {
        for shared in [false, true] {
            let mut v = Vault::default();
            let mut server = host("A");
            let id = server.id.clone();
            let copy = Uuid::new_v4().to_string();
            let credential = secret();
            server.pinned = true;
            server.last_used = 1;
            server.banner = "old".into();
            if shared {
                server.auth = Auth::Identity;
                server.identity = Uuid::new_v4().to_string();
                v.edit(
                    Edit::Identity(Identity {
                        id: server.identity.clone(),
                        name: "Shared".into(),
                        auth: Auth::Password,
                        ..Default::default()
                    }),
                    Some(credential.clone()),
                )?;
            } else {
                server.auth = Auth::Password;
            }
            v.edit(
                Edit::Host(server.clone()),
                (!shared).then(|| credential.clone()),
            )?;
            pin(&mut v, &server)?;
            let request = json!({"kind":"copyhost","data":{"id":id,"newId":copy,"name":"B"}});
            v.edit(serde_json::from_value(request.clone())?, None)?;
            assert!(v.edit(serde_json::from_value(request)?, None).is_err());
            let duplicate = v.host(&copy)?;
            assert_eq!(duplicate.name, "B");
            assert!(!duplicate.pinned);
            assert_eq!(duplicate.last_used, server.last_used);
            assert_eq!(duplicate.banner, server.banner);
            assert_eq!(duplicate.identity, server.identity);
            assert_eq!(v.catalog.identities.len(), usize::from(shared));
            assert_eq!(v.credentials.contains_key(&copy), !shared);
            assert!(!serde_json::to_string(&v.catalog)?.contains(&credential.value));
            v.edit(Edit::Delete(id), None)?;
            assert!(v.login(&copy)?.secret == credential);
            v.edit(Edit::Delete(copy), None)?;
            assert_eq!(v.credentials.len(), usize::from(shared));
        }
        Ok(())
    }

    #[test]
    fn moving_a_server_retains_history_but_not_trust_or_a_pin() -> Result<()> {
        let mut v = Vault::default();
        let mut server = host("Moved");
        server.last_used = 123;
        server.banner = "SSH-2.0-Example".into();
        v.edit(Edit::Host(server.clone()), None)?;
        pin(&mut v, &server)?;
        v.catalog
            .known
            .insert(server.endpoint(), crate::keys::fingerprint(b"old server"));
        server.address = "other.example".into();
        server.port += 1;
        server.banner.clear();
        server.last_used = 0;
        v.edit_manual(Edit::Host(server.clone()), None, false)?;
        let saved = v.host(&server.id)?;
        assert!(!saved.pinned && v.login(&server.id)?.pin.is_none());
        assert_eq!(saved.banner, "SSH-2.0-Example");
        assert_eq!(saved.last_used, 123);
        Ok(())
    }

    #[test]
    fn only_shared_identities_can_be_copied_into_the_identity_list() -> Result<()> {
        let mut v = Vault::default();
        let mut server = host("Private");
        server.auth = Auth::Password;
        v.edit(Edit::Host(server.clone()), Some(secret()))?;
        let copy = Uuid::new_v4().to_string();
        let request = |id: &str| -> Result<Edit> {
            Ok(serde_json::from_value(
                json!({"kind":"copyidentity","data":{
                    "id":id,"newId":copy,"name":"Another"
                }}),
            )?)
        };
        assert!(v.edit(request(&server.id)?, None).is_err());
        assert!(v.catalog.identities.is_empty() && !v.credentials.contains_key(&copy));
        let identity = Identity {
            id: Uuid::new_v4().to_string(),
            name: "Reusable".into(),
            auth: Auth::Password,
            automatic: true,
            ..Default::default()
        };
        let credential = secret();
        v.edit_manual(
            Edit::Identity(identity.clone()),
            Some(credential.clone()),
            true,
        )?;
        v.edit(request(&identity.id)?, None)?;
        assert!(v.catalog.identities[0].automatic && !v.catalog.identities[1].automatic);
        v.edit(Edit::Delete(identity.id), None)?;
        assert!(v.credentials[&copy] == credential);
        Ok(())
    }

    #[test]
    fn named_snippet_drafts_keep_their_group_and_blank_commands() -> Result<()> {
        let mut v = Vault::default();
        let mut draft = Snippet {
            id: Uuid::new_v4().to_string(),
            name: "Draft".into(),
            group: "  group  ".into(),
            comment: "Pending review".into(),
            ..Default::default()
        };
        for code in ["", " \r\n\t", "pwd", ""] {
            draft.code = code.into();
            v.edit(Edit::Snippet(draft.clone()), None)?;
            assert_eq!(v.catalog.snippets.len(), 1);
            assert!(v.catalog.snippets[0] == draft);
        }
        draft.name = " \t".into();
        assert!(v.edit(Edit::Snippet(draft), None).is_err());
        assert_eq!(v.catalog.snippets[0].name, "Draft");
        Ok(())
    }

    #[test]
    fn only_explicit_forward_drafts_accept_an_unset_target_port() -> Result<()> {
        let mut v = Vault::default();
        let server = host("Draft server");
        v.edit(Edit::Host(server.clone()), None)?;
        let mut draft = tunnel(&server);
        draft.port = 0;
        draft.destination = "[::1]".into();
        assert!(v.edit(Edit::Forward(draft.clone()), None).is_err());
        let edit = serde_json::from_value(json!({"kind":"forwarddraft","data":draft}))?;
        v.edit_manual(edit, None, false)?;
        let stored = &v.catalog.forwards[0];
        assert!(stored.target_address().is_none());
        assert_eq!(stored.stored_address(), Some("::1"));
        let copy = Uuid::new_v4().to_string();
        v.edit(
            Edit::CopyForward(CopyRecord {
                id: draft.id.clone(),
                new_id: copy.clone(),
                name: draft.name.clone(),
            }),
            None,
        )?;
        assert_eq!(v.catalog.forwards[1].id, copy);
        assert_eq!(v.catalog.forwards[1].port, 0);
        for destination in ["", "bad host", "bad/path", "bad\nname", "[invalid]"] {
            draft.destination = destination.into();
            assert!(v.edit(Edit::ForwardDraft(draft.clone()), None).is_err());
        }
        draft.destination = "localhost".into();
        draft.port = 8080;
        assert!(v.edit(Edit::ForwardDraft(draft.clone()), None).is_err());
        v.edit(Edit::Forward(draft), None)?;
        assert_eq!(v.catalog.forwards[0].target_address(), Some("localhost"));
        assert_eq!(v.catalog.forwards[0].port, 8080);
        assert_eq!(v.catalog.forwards.len(), 2);
        Ok(())
    }

    #[test]
    fn snippet_and_forward_copies_preserve_metadata_and_never_overwrite_other_records() -> Result<()>
    {
        let mut v = Vault::default();
        let server = host("A");
        v.edit(Edit::Host(server.clone()), None)?;
        let mut snippet = Snippet {
            id: Uuid::new_v4().to_string(),
            name: "Check".into(),
            code: "pwd".into(),
            comment: "Working directory".into(),
            symbol: "folder".into(),
            ..Default::default()
        };
        let mut rule = Forward {
            id: Uuid::new_v4().to_string(),
            name: "Tunnel".into(),
            host: server.id.clone(),
            listen: 0,
            remote: true,
            destination: "::1".into(),
            port: 443,
        };
        v.edit(Edit::Snippet(snippet.clone()), None)?;
        v.edit(Edit::Forward(rule.clone()), None)?;
        for (kind, id, name) in [
            ("copysnippet", &mut snippet.id, &mut snippet.name),
            ("copyforward", &mut rule.id, &mut rule.name),
        ] {
            let copy = Uuid::new_v4().to_string();
            let mut request = json!({"kind":kind,"data":{"id":id,"newId":server.id,"name":"Copy"}});
            assert!(v
                .edit(serde_json::from_value(request.clone())?, None)
                .is_err());
            request["data"]["newId"] = json!(copy);
            v.edit(serde_json::from_value(request)?, None)?;
            *id = copy;
            *name = "Copy".into();
        }
        assert!(v.catalog.snippets[1] == snippet);
        assert!(v.catalog.forwards[1] == rule);
        rule.destination = "[::1]".into();
        v.edit(Edit::Forward(rule.clone()), None)?;
        assert_eq!(v.catalog.forwards[1].destination, "::1");
        rule.port = 0;
        assert!(v.edit(Edit::Forward(rule), None).is_err());
        snippet.id = server.id;
        assert!(v.edit(Edit::Snippet(snippet), None).is_err());
        Ok(())
    }

    #[test]
    fn metadata_updates_and_forget_all_check_the_current_record() -> Result<()> {
        let mut v = Vault::default();
        let server = host("A");
        let id = server.id.clone();
        v.edit(Edit::Host(server.clone()), None)?;
        v.edit(
            serde_json::from_value(json!({"kind":"pin","data":{"id":id,"pinned":true}}))?,
            None,
        )?;
        v.edit(
            serde_json::from_value(json!({"kind":"touch","data":{
            "id":id,"endpoint":server.endpoint(),"banner":"SSH-2.0-Example\r\n"}}))?,
            None,
        )?;
        let saved = v.host(&id)?;
        assert!(saved.pinned && saved.last_used > 0);
        assert_eq!(saved.banner, "SSH-2.0-Example");
        let before = saved.clone();
        // The editor opened before these two independent updates.
        v.edit_manual(Edit::Host(server.clone()), None, false)?;
        assert!(*v.host(&id)? == before);
        assert!(v
            .edit(
                Edit::Touch {
                    id: id.clone(),
                    endpoint: Some("other".into()),
                    banner: None
                },
                None
            )
            .is_err());
        assert!(*v.host(&id)? == before);
        let trust = |fingerprint| Edit::Trust {
            id: id.clone(),
            endpoint: server.endpoint(),
            username: Some(server.username.clone()),
            fingerprint,
        };
        assert!(v.edit(trust("SHA256:invalid".into()), None).is_err());
        v.edit(trust(crate::keys::fingerprint(b"first")), None)?;
        assert!(v
            .edit(trust(crate::keys::fingerprint(b"second")), None)
            .is_err());
        let previous = v.catalog.known.clone();
        v.catalog.known.insert(server.endpoint(), "new".into());
        let forget: Edit = serde_json::from_value(json!({
            "kind":"forgetKey","data":{"endpoint":server.endpoint(),"fingerprint":previous[&server.endpoint()]}
        }))?;
        assert!(v.edit(forget, None).is_err());
        assert!(v.edit(Edit::ForgetAll(previous), None).is_err());
        assert_eq!(v.catalog.known[&server.endpoint()], "new");
        v.edit(
            serde_json::from_value(json!({"kind":"forgetall","data":v.catalog.known}))?,
            None,
        )?;
        assert!(v.catalog.known.is_empty());
        Ok(())
    }

    #[test]
    fn local_grants_expire_after_target_or_agent_changes_and_deletion() -> Result<()> {
        let mut v = Vault::default();
        let mut server = host("Agent");
        server.agent_socket = "1password".into();
        server.proxy = "example %h %p".into();
        let id = server.id.clone();
        v.edit(Edit::Host(server.clone()), None)?;
        assert!(v.login(&id).is_err());
        v.edit_manual(Edit::Host(server.clone()), None, false)?;
        assert!(!v.permissions(&id)?.proxy && !v.permissions(&id)?.socket);
        v.edit_manual(Edit::Host(server.clone()), None, true)?;
        assert!(v.permissions(&id)?.proxy && v.permissions(&id)?.socket);
        assert!(v.login(&id).is_ok());
        server.name = "Label".into();
        v.edit(Edit::Host(server.clone()), None)?;
        assert!(v.login(&id).is_ok());
        server.agent_key = format!("SHA256:{}", STANDARD_NO_PAD.encode([0u8; 32]));
        v.edit(Edit::Host(server.clone()), None)?;
        assert!(v.permissions(&id)?.proxy && !v.permissions(&id)?.socket);
        assert!(v.login(&id).is_err());
        v.edit_manual(Edit::Host(server.clone()), None, true)?;
        server.port += 1;
        v.edit(Edit::Host(server.clone()), None)?;
        server.port -= 1;
        v.edit(Edit::Host(server.clone()), None)?;
        assert!(!v.permissions(&id)?.proxy && !v.permissions(&id)?.socket);
        v.edit_manual(Edit::Host(server.clone()), None, true)?;
        v.local
            .insert(format!("openssh:{id}"), json!({"alias":"Imported"}));
        v.edit(Edit::Delete(id.clone()), None)?;
        assert!(v.local.is_empty());
        v.edit(Edit::Host(server), None)?;
        assert!(v.login(&id).is_err());
        Ok(())
    }

    #[test]
    fn agent_key_metadata_must_match_the_public_key_and_never_accept_private_material() -> Result<()>
    {
        let mut v = Vault::default();
        let (secret, public_key) = crate::keys::generate_ed25519(String::new())?;
        let mut identity = Identity {
            id: Uuid::new_v4().to_string(),
            name: "Pinned agent".into(),
            auth: Auth::Agent,
            public_key,
            agent_key: crate::keys::fingerprint(b"other"),
            ..Default::default()
        };
        assert!(v.edit(Edit::Identity(identity.clone()), None).is_err());
        identity.agent_key = secret.value.clone();
        assert!(v.edit(Edit::Identity(identity.clone()), None).is_err());
        identity.agent_key = crate::ssh::key_fingerprint(&identity.public_key)?.unwrap();
        v.edit(Edit::Identity(identity), None)?;
        assert_eq!(v.catalog.identities.len(), 1);
        assert!(v.credentials.is_empty());
        assert!(!serde_json::to_string(&v.catalog)?.contains("PRIVATE KEY"));
        Ok(())
    }

    #[test]
    fn automatic_authentication_needs_both_host_and_identity_consent() -> Result<()> {
        let mut v = Vault::default();
        let mut server = host("Automatic");
        server.username.clear();
        server.auth = Auth::Auto;
        let identity = Identity {
            id: Uuid::new_v4().to_string(),
            name: "Shared".into(),
            username: "example".into(),
            auth: Auth::Password,
            automatic: true,
            ..Default::default()
        };
        v.edit(Edit::Identity(identity.clone()), Some(secret()))?;
        assert!(!v.catalog.identities[0].automatic);
        v.edit_manual(Edit::Host(server.clone()), None, true)?;
        assert!(v.login(&server.id).is_err());
        assert!(v
            .edit_manual(Edit::Identity(identity.clone()), None, false)
            .is_err());
        v.edit_manual(Edit::Identity(identity.clone()), None, true)?;
        assert!(v.login(&server.id).is_ok());
        server.username = "other".into();
        v.edit(Edit::Host(server.clone()), None)?;
        assert!(v.login(&server.id).is_err());
        v.edit_manual(Edit::Host(server.clone()), None, true)?;
        assert!(v.login(&server.id).is_ok());
        v.edit(Edit::Identity(identity), Some(secret()))?;
        assert!(!v.catalog.identities[0].automatic);
        assert!(v.login(&server.id).is_err());
        Ok(())
    }

    #[test]
    fn sync_checks_revision_before_publishing_and_rolls_back_failed_publication() -> Result<()> {
        let store = Store::memory_store()?;
        assert!(store.revision()?.is_none());
        let (_, stale) = store.prepare(|v| v.edit(Edit::Host(host("Stale")), None))?;
        store.update(|v| v.edit(Edit::Host(host("Original")), None))?;
        let before = store.revision()?.unwrap();
        assert_eq!(before.len(), 12);
        assert!(store
            .commit_with(stale, || panic!("stale snapshot published"))
            .is_err());
        let (_, update) = store.prepare(|v| v.edit(Edit::Host(host("New")), None))?;
        assert!(store.commit_with(update, || bail!("file changed")).is_err());
        assert_eq!(store.revision()?.unwrap(), before);
        assert_eq!(store.snapshot()?.catalog.hosts.len(), 1);
        let (_, update) = store.prepare(|v| v.edit(Edit::Host(host("New")), None))?;
        let mut published = false;
        store.commit_with(update, || {
            published = true;
            Ok(())
        })?;
        assert!(published);
        assert_ne!(store.revision()?.unwrap(), before);
        assert_eq!(store.snapshot()?.catalog.hosts.len(), 2);
        Ok(())
    }

    #[test]
    fn prepared_private_server_edits_do_not_overwrite_a_concurrent_key_change() -> Result<()> {
        let db = Store::memory_store()?;
        let mut server = host("Private");
        server.auth = Auth::Key;
        let (original, _) = crate::keys::generate_ed25519(String::new())?;
        db.edit_manual(Edit::Host(server.clone()), Some(original), false)?;
        let stale = db.snapshot()?.prepare_host_edit(
            server.clone(),
            Some(Credential::default()),
            false,
            None,
        )?;
        let (rotated, _) = crate::keys::generate_ed25519(String::new())?;
        db.edit_manual(Edit::Host(server.clone()), Some(rotated.clone()), false)?;
        assert!(db.update(stale).is_err());
        assert!(db.snapshot()?.credentials[&server.id] == rotated);
        Ok(())
    }

    #[test]
    fn preparing_a_key_tolerates_other_edits_but_never_overwrites_a_new_secret() -> Result<()> {
        let db = Store::memory_store()?;
        let mut identity = Identity {
            id: Uuid::new_v4().to_string(),
            name: "Example".into(),
            auth: Auth::Key,
            ..Default::default()
        };
        let (first, public) = crate::keys::generate_ed25519(String::new())?;
        let catalog = db.edit_manual(Edit::Identity(identity.clone()), Some(first), false)?;
        assert!(catalog.identities[0].public_key == public);
        identity.name = "Renamed".into();
        let save = db
            .snapshot()?
            .prepare_identity_edit(identity.clone(), None, false)?;
        db.update(|v| v.edit(Edit::Host(host("New server")), None))?;
        let catalog = db.update(save)?;
        assert_eq!(catalog.hosts.len(), 1);
        assert_eq!(catalog.identities[0].name, "Renamed");
        let stale = db
            .snapshot()?
            .prepare_identity_edit(identity.clone(), None, false)?;
        // A passphrase rotation may change the stored secret without changing
        // anything displayed by the catalog.
        let changed = secret();
        db.update(|v| {
            v.credentials
                .get_mut(&identity.id)
                .unwrap()
                .passphrase
                .clone_from(&changed.value);
            Ok(())
        })?;
        assert!(db.update(stale).is_err());
        assert!(db.snapshot()?.credentials[&identity.id].passphrase == changed.value);
        Ok(())
    }

    #[test]
    fn preview_is_read_only_and_can_be_committed_only_once() -> Result<()> {
        for existing in [false, true] {
            let store = Store::memory_store()?;
            if existing {
                store.update(|v| v.edit(Edit::Host(host("Existing")), None))?;
            }
            let before = Store::encrypted(&store.db.lock().unwrap())?;
            let (count, preview) = store.prepare(|v| {
                v.edit(Edit::Host(host("Imported")), None)?;
                Ok(v.catalog.hosts.len())
            })?;
            assert_eq!(count, usize::from(existing) + 1);
            assert_eq!(Store::encrypted(&store.db.lock().unwrap())?, before);

            // Reproduce a second confirmation of the same preview.
            let replay = PreparedUpdate {
                original: preview.original.clone(),
                replacement: preview.replacement.clone(),
            };
            let saved = store.commit(preview)?;
            assert_eq!(saved.hosts.len(), count);
            let imported = saved.hosts.last().unwrap();
            assert_eq!(store.snapshot()?.host(&imported.id)?.name, "Imported");
            assert!(store.commit(replay).is_err());
            assert_eq!(store.snapshot()?.catalog.hosts.len(), count);
        }
        Ok(())
    }

    #[test]
    fn stale_preview_cannot_overwrite_an_intervening_insert_or_edit() -> Result<()> {
        for existing in [false, true] {
            let store = Store::memory_store()?;
            let mut other = host("Existing");
            if existing {
                store.update(|v| v.edit(Edit::Host(other.clone()), None))?;
            }
            let (_, preview) = store.prepare(|v| v.edit(Edit::Host(host("Imported")), None))?;
            other.name = "Newer change".into();
            store.update(|v| v.edit(Edit::Host(other.clone()), None))?;
            let latest = Store::encrypted(&store.db.lock().unwrap())?;
            assert!(store.commit(preview).is_err_and(
                |err| err.to_string() == "Your saved data changed. Preview the import again."
            ));
            assert_eq!(Store::encrypted(&store.db.lock().unwrap())?, latest);
            let saved = store.snapshot()?;
            assert_eq!(saved.catalog.hosts.len(), 1);
            assert_eq!(saved.host(&other.id)?.name, "Newer change");
        }
        Ok(())
    }

    #[test]
    fn rejected_batch_leaves_store_intact() -> Result<()> {
        let store = Store::memory_store()?;
        let record = host("Example");
        let id = record.id.clone();
        store.update(|v| v.edit(Edit::Host(record), None))?;
        assert!(store
            .update(|v| v.edit(Edit::DeleteHosts(vec![id.clone(), "missing".into()]), None))
            .is_err());
        assert!(store.snapshot()?.host(&id).is_ok());
        Ok(())
    }

    fn removal_host(host: &Host) -> serde_json::Value {
        json!({
            "id": host.id, "name": host.name,
            "username": host.username, "endpoint": host.endpoint()
        })
    }

    fn tunnel(host: &Host) -> Forward {
        Forward {
            id: Uuid::new_v4().to_string(),
            name: "Tunnel".into(),
            host: host.id.clone(),
            listen: 1234,
            destination: "localhost".into(),
            port: 80,
            ..Default::default()
        }
    }

    #[test]
    fn server_removal_rejects_stale_targets_and_rule_sets_before_deleting_anything() -> Result<()> {
        let db = Store::memory_store()?;
        let a = host("Same name");
        let mut b = host("Same name");
        b.auth = Auth::Password;
        let rule = tunnel(&b);
        db.update(|v| {
            v.edit(Edit::Host(a.clone()), None)?;
            v.edit(Edit::Host(b.clone()), Some(secret()))?;
            v.edit(Edit::Forward(rule.clone()), None)
        })?;
        let original = db.revision()?;
        let confirmed = json!({
            "hosts": [removal_host(&a), removal_host(&b)], "forwards": [rule]
        });
        let reject = |data: serde_json::Value| -> Result<()> {
            let edit = serde_json::from_value(json!({"kind":"removeservers", "data":data}))?;
            assert!(db.edit_manual(edit, None, false).is_err());
            assert_eq!(db.revision()?, original);
            Ok(())
        };
        for field in ["id", "username", "name", "endpoint"] {
            let mut request = confirmed.clone();
            request["hosts"][1][field] = json!("changed");
            reject(request)?;
        }
        for field in [
            "id",
            "name",
            "destination",
            "host",
            "remote",
            "listen",
            "port",
        ] {
            let mut request = confirmed.clone();
            request["forwards"][0][field] = match field {
                "remote" => json!(true),
                "listen" | "port" => json!(9999),
                _ => json!("changed"),
            };
            reject(request)?;
        }
        for rules in [json!([]), json!([rule, rule]), json!([rule, tunnel(&a)])] {
            reject(json!({"hosts":confirmed["hosts"],"forwards":rules}))?;
        }
        reject(json!({"hosts":[],"forwards":[]}))?;
        reject(json!({"hosts":[removal_host(&a),removal_host(&a)],"forwards":[]}))?;
        reject(json!({"hosts":[removal_host(&a)],"forwards":[rule]}))?;
        let after = db.snapshot()?;
        assert_eq!(after.catalog.hosts.len(), 2);
        assert!(after.credentials.contains_key(&b.id));
        assert!(after.catalog.forwards == [rule.clone()]);
        db.update(|v| v.edit(Edit::Delete(b.id.clone()), None))?;
        let after = db.snapshot()?;
        assert_eq!(after.catalog.hosts.len(), 1);
        assert!(!after.credentials.contains_key(&b.id));
        assert!(
            after.catalog.forwards
                == [Forward {
                    host: String::new(),
                    ..rule
                }]
        );
        Ok(())
    }

    #[test]
    fn confirmed_server_removal_preserves_other_servers_shared_logins_and_pins() -> Result<()> {
        let db = Store::memory_store()?;
        let identity = Identity {
            id: Uuid::new_v4().to_string(),
            auth: Auth::Password,
            name: "Shared".into(),
            ..Default::default()
        };
        let mut a = host("Private");
        a.auth = Auth::Password;
        let mut b = host("Shared");
        b.auth = Auth::Identity;
        b.identity.clone_from(&identity.id);
        let mut keep = host("Keep");
        keep.auth = Auth::Identity;
        keep.identity.clone_from(&identity.id);
        let (first, second, other) = (tunnel(&a), tunnel(&b), tunnel(&keep));
        let shared = secret();
        db.update(|v| {
            v.edit(Edit::Identity(identity.clone()), Some(shared.clone()))?;
            v.edit(Edit::Host(a.clone()), Some(secret()))?;
            v.edit(Edit::Host(b.clone()), None)?;
            v.edit(Edit::Host(keep.clone()), None)?;
            for rule in [&first, &second, &other] {
                v.edit(Edit::Forward(rule.clone()), None)?;
            }
            v.local.insert(format!("openssh:{}", a.id), json!({}));
            v.catalog
                .known
                .insert(a.endpoint(), crate::keys::fingerprint(b"test"));
            Ok(())
        })?;
        let request = serde_json::from_value(json!({"kind":"removeservers","data":{
            "hosts":[removal_host(&b),removal_host(&a)],"forwards":[second,first]
        }}))?;
        db.update(|v| {
            v.host_mut(&keep.id)?.name = "New label".into();
            v.edit(
                Edit::Touch {
                    id: a.id.clone(),
                    endpoint: None,
                    banner: None,
                },
                None,
            )
        })?;
        db.edit_manual(request, None, false)?;
        let saved = db.snapshot()?;
        assert_eq!(saved.catalog.hosts.len(), 1);
        assert_eq!(saved.host(&keep.id)?.name, "New label");
        assert!(
            saved.catalog.forwards
                == [
                    Forward {
                        host: String::new(),
                        ..first
                    },
                    Forward {
                        host: String::new(),
                        ..second
                    },
                    other
                ]
        );
        let remove = |hosts| {
            serde_json::from_value::<Edit>(json!({"kind":"removeidentity","data":{
                "id":identity.id,"name":identity.name,"hosts":hosts
            }}))
        };
        assert!(db.edit_manual(remove(json!([]))?, None, false).is_err());
        assert!(db.snapshot()?.login(&keep.id)?.secret == shared);
        let target = removal_host(saved.host(&keep.id)?);
        db.edit_manual(remove(json!([target]))?, None, false)?;
        let detached = db.snapshot()?;
        assert!(detached.host(&keep.id)?.auth == Auth::Pending);
        assert!(detached.host(&keep.id)?.identity.is_empty());
        assert!(detached.credentials.is_empty());
        assert!(saved.catalog.known.contains_key(&a.endpoint()));
        assert_eq!(saved.credentials.len(), 1);
        assert!(saved.login(&keep.id)?.secret == shared);
        assert!(!saved.local.contains_key(&format!("openssh:{}", a.id)));
        Ok(())
    }

    #[test]
    fn trust_can_check_the_username_shown_when_approving_a_fingerprint() -> Result<()> {
        let mut vault = Vault::default();
        let server = host("SSH");
        vault.edit(Edit::Host(server.clone()), None)?;
        let mut request = json!({"kind":"trust","data":{
            "id":server.id, "endpoint":server.endpoint(), "username":"previous",
            "fingerprint":crate::keys::fingerprint(b"test")
        }});
        assert!(vault
            .edit(serde_json::from_value(request.clone())?, None)
            .is_err());
        assert!(vault.catalog.known.is_empty());
        request["data"].as_object_mut().unwrap().remove("username");
        vault.edit(serde_json::from_value(request)?, None)?;
        assert!(vault.catalog.known.contains_key(&server.endpoint()));
        Ok(())
    }

    #[test]
    fn encrypted_roundtrip_and_edit_without_disclosure() {
        let key = Aes256Gcm::generate_key(&mut OsRng);
        let mut vault = Vault::default();
        let mut host = Host {
            id: uuid::Uuid::new_v4().to_string(),
            address: "example.org".into(),
            port: 22,
            username: "guest".into(),
            auth: Auth::Password,
            ..Default::default()
        };
        let value = uuid::Uuid::new_v4().to_string();
        vault
            .edit(
                Edit::Host(host.clone()),
                Some(Credential {
                    value: value.clone(),
                    passphrase: String::new(),
                }),
            )
            .unwrap();
        host.name = "Updated".into();
        vault.edit(Edit::Host(host.clone()), None).unwrap();
        let mut data = encode(&key, &vault).unwrap();
        assert!(!serde_json::to_string(&vault.catalog)
            .unwrap()
            .contains(&value));
        assert!(!data.windows(value.len()).any(|w| w == value.as_bytes()));
        assert!(
            decode(&key, &data)
                .unwrap()
                .login(&host.id)
                .unwrap()
                .secret
                .value
                == value
        );
        data[15] ^= 1;
        assert!(decode(&key, &data).is_err());
    }
}
