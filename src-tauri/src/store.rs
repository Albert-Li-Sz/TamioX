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
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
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

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Host {
    pub id: String,
    pub name: String,
    pub group: String,
    pub tags: String,
    pub address: String,
    pub port: u16,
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
    pub(crate) fn target_address(&self) -> Option<&str> {
        // Older backups may contain bracketed IPv6. The native SSH and TCP
        // APIs accept the address without brackets.
        let target = self
            .destination
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|s| s.parse::<std::net::Ipv6Addr>().is_ok())
            .unwrap_or(&self.destination);
        (self.port != 0 && valid_address(target)).then_some(target)
    }
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Catalog {
    // Responses from concurrent commands may cross in transit. Only assign
    // a sequence while holding the store lock, never accept one from a file.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    pub hosts: Vec<Host>,
    pub identities: Vec<Identity>,
    pub snippets: Vec<Snippet>,
    pub forwards: Vec<Forward>,
    pub known: BTreeMap<String, String>,
    #[serde(default)]
    pub activity: Vec<crate::agent::Step>,
}
impl Catalog {
    fn issued(mut self) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.generation = Some(NEXT.fetch_add(1, Ordering::Relaxed));
        self
    }
}
#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Credential {
    pub value: String,
    pub passphrase: String,
}
impl Credential {
    pub fn import_key(&mut self, home: &Path) -> Result<()> {
        use std::io::Read;
        let input = self.value.trim();
        if input.is_empty() || input.starts_with("-----BEGIN ") {
            return Ok(());
        }
        let path = match Path::new(input).strip_prefix("~") {
            Ok(relative) => home.join(relative),
            Err(_) => Path::new(input).to_owned(),
        };
        ensure!(
            path.is_absolute() && path.is_file(),
            "Paste a private key or enter its absolute file path"
        );
        let mut contents = Zeroizing::new(String::new());
        std::fs::File::open(path)?
            .take(1024 * 1024 + 1)
            .read_to_string(&mut contents)?;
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
}
impl Drop for Credential {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.value.zeroize();
        self.passphrase.zeroize();
    }
}

// Only the catalog crosses IPC. A blank credential on edit retains the old one.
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
pub enum Edit {
    Host(Host),
    Identity(Identity),
    Snippet(Snippet),
    Forward(Forward),
    Delete(String),
    DeleteHosts(Vec<String>),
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

fn valid_fingerprint(key: &str) -> bool {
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

    fn permissions(&self, id: &str) -> Result<LocalPermissions> {
        if let Ok(host) = self.host(id) {
            Ok(LocalPermissions {
                proxy: !host.proxy.is_empty() && crate::ssh::proxy_permitted(self, host),
                socket: !host.agent_socket.is_empty()
                    && crate::ssh::agent_permitted(self, id, &host.agent_socket),
                auto: host.auth == Auth::Auto && crate::ssh::auto_permitted(self, host),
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

    fn clear_record_data(&mut self, id: &str) {
        self.credentials.remove(id);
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

        // A forward requires an existing server for sync and restore. Remove
        // only the confirmed rules and leave all shared credentials intact.
        self.catalog
            .forwards
            .retain(|f| !selected.contains_key(&f.host));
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
    pub fn edit(&mut self, edit: Edit, secret: Option<Credential>) -> Result<()> {
        self.apply(edit, secret, false)
    }

    // Only an explicit save from the editor can grant device access. The
    // importer, sync service and MCP tools all use edit(), even for updates.
    pub(crate) fn edit_manual(
        &mut self,
        mut edit: Edit,
        secret: Option<Credential>,
        trust_proxy: bool,
    ) -> Result<()> {
        if let Edit::Host(host) = &mut edit {
            // A session may have refreshed the banner while this editor was open.
            if let Ok(saved) = self.host(&host.id) {
                if host.endpoint() == saved.endpoint() {
                    host.last_used = saved.last_used;
                    host.banner.clone_from(&saved.banner);
                } else {
                    host.last_used = 0;
                    host.banner.clear();
                }
            }
        }
        if let Edit::Identity(identity) = edit {
            let save = self.prepare_identity_edit(identity, secret, trust_proxy)?;
            return save(self);
        }
        self.apply(edit, secret, trust_proxy)
    }

    fn prepare_identity_edit(
        &self,
        mut identity: Identity,
        secret: Option<Credential>,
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
        ensure!(
            !identity.automatic || approved || self.keeps_automatic(&identity, secret.as_ref()),
            "Approve automatic authentication first."
        );
        let original_secret = self.credentials.get(&identity.id).cloned();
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
        match edit {
            Edit::Host(mut h) => {
                let id = h.id.clone();
                check_id(&id)?;
                ensure!(
                    valid_address(&h.address)
                        && h.port > 0
                        && !h.username.chars().any(char::is_control)
                        && (h.auth == Auth::Auto || !h.username.trim().is_empty()),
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
                if h.auth == Auth::Agent {
                    check_agent(&h.agent_socket, &mut h.agent_key)?;
                } else {
                    h.agent_socket.clear();
                    h.agent_key.clear();
                }
                h.pinned = self.keep_pin(&h, secret.as_ref());
                let old = self.host(&id).ok();
                if old.is_none() {
                    self.check_new_id(&id)?;
                }
                let same_target = old.is_some_and(|v| {
                    v.address == h.address && v.port == h.port && v.username == h.username
                });
                let same_route = same_target && old.is_some_and(|v| v.proxy == h.proxy);
                let keep_socket = same_route
                    && old.is_some_and(|v| {
                        v.auth == Auth::Agent
                            && h.auth == Auth::Agent
                            && v.agent_socket == h.agent_socket
                            && v.agent_key == h.agent_key
                    });
                let keep_auto =
                    same_route && old.is_some_and(|v| v.auth == Auth::Auto && h.auth == Auth::Auto);
                let previous_auth = old.map(|v| v.auth.clone());
                self.credential(&id, &h.auth, previous_auth, secret)?;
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
                    if !h.proxy.is_empty() {
                        crate::ssh::permit_proxy(self, &h)?;
                    }
                    if h.auth == Auth::Agent && !h.agent_socket.is_empty() {
                        crate::ssh::permit_agent(self, &id, &h.agent_socket)?;
                    }
                    if h.auth == Auth::Auto {
                        crate::ssh::permit_auto(self, &h)?;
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
                    !i.name.trim().is_empty()
                        && !i.username.chars().any(char::is_control)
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
                ensure!(
                    !s.code.trim().is_empty() && !s.name.trim().is_empty(),
                    "Enter a name and command"
                );
                upsert(&mut self.catalog.snippets, s, |item| item.id == id);
            }
            Edit::Forward(mut f) => {
                self.host(&f.host)?;
                let id = f.id.clone();
                check_id(&id)?;
                if !self.catalog.forwards.iter().any(|v| v.id == id) {
                    self.check_new_id(&id)?;
                }
                f.destination = f
                    .target_address()
                    .context("Check forwarding ports and destination")?
                    .into();
                upsert(&mut self.catalog.forwards, f, |item| item.id == id);
            }
            Edit::CopyHost(copy) => {
                self.check_new_id(&copy.new_id)?;
                let mut host = self.host(&copy.id)?.clone();
                // A private login gets its own encrypted entry. A shared
                // identity remains shared, without exposing either to IPC.
                let secret = self.copied_secret(&copy.id, &host.auth)?;
                host.id = copy.new_id;
                host.name = copy.name;
                host.last_used = 0;
                host.banner.clear();
                host.pinned = false;
                self.edit(Edit::Host(host), secret)?;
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
                self.edit(Edit::Forward(forward), None)?;
            }
            Edit::Pin { id, pinned } => self.host_mut(&id)?.pinned = pinned,
            Edit::Touch {
                id,
                endpoint,
                banner,
            } => {
                let host = self.host_mut(&id)?;
                ensure!(
                    endpoint.is_none_or(|v| v == host.endpoint()),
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
                    !c.hosts
                        .iter()
                        .any(|h| h.identity == id && h.auth == Auth::Identity),
                    "This identity is still in use"
                );
                ensure!(
                    !c.forwards.iter().any(|f| f.host == id),
                    "Remove this server’s port forwards first"
                );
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
                let host = self.host(&id)?;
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
        Ok(())
    }
}

pub struct Store {
    db: Mutex<Connection>,
    key: Zeroizing<Vec<u8>>,
}

// A preview holds only encrypted snapshots. The original blob is the
// compare-and-swap guard, including edits made by another TamioX process.
pub(crate) struct PreparedUpdate {
    original: Option<Vec<u8>>,
    replacement: Vec<u8>,
}

impl Store {
    pub fn open(dir: &Path, service: &str) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut db = Connection::open(dir.join("vault.sqlite3"))?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS vault (id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL)")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM vault)", [], |r| r.get(0))?;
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
        Ok(Self {
            db: Mutex::new(db),
            key,
        })
    }
    fn encrypted(db: &Connection) -> Result<Option<Vec<u8>>> {
        Ok(db
            .query_row("SELECT data FROM vault WHERE id=1", [], |r| r.get(0))
            .optional()?)
    }
    fn decrypt(&self, data: Option<&[u8]>) -> Result<Vault> {
        match data {
            Some(bytes) => decode(&self.key, bytes),
            None => Ok(Vault::default()),
        }
    }
    fn read(&self, db: &Connection) -> Result<Vault> {
        self.decrypt(Self::encrypted(db)?.as_deref())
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
        finish()?;
        tx.commit()?;
        Ok(vault.catalog.issued())
    }
    pub fn catalog(&self) -> Result<Catalog> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        Ok(self.read(&db)?.catalog.issued())
    }
    pub fn snapshot(&self) -> Result<Vault> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        self.read(&db)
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
        if let Edit::Identity(
            identity @ Identity {
                auth: Auth::Key, ..
            },
        ) = edit
        {
            let save = self
                .snapshot()?
                .prepare_identity_edit(identity, secret, trust_proxy)?;
            self.update(save)
        } else {
            self.update(|vault| vault.edit_manual(edit, secret, trust_proxy))
        }
    }

    pub fn update(&self, apply: impl FnOnce(&mut Vault) -> Result<()>) -> Result<Catalog> {
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut vault = self.read(&tx)?;
        apply(&mut vault)?;
        let bytes = encode(&self.key, &vault)?;
        tx.execute("INSERT OR REPLACE INTO vault VALUES(1,?1)", [bytes])?;
        tx.commit()?;
        Ok(vault.catalog.issued())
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
            })
        }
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
            assert!(!duplicate.pinned && duplicate.last_used == 0 && duplicate.banner.is_empty());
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
        assert!(db
            .update(|v| v.edit(Edit::Delete(b.id.clone()), None))
            .is_err());
        let after = db.snapshot()?;
        assert_eq!(after.catalog.hosts.len(), 2);
        assert!(after.credentials.contains_key(&b.id));
        assert!(after.catalog.forwards == [rule]);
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
        assert!(saved.catalog.forwards == [other]);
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
