use aes_gcm::{
    aead::{Aead, AeadCore, OsRng},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, sync::Mutex};
use zeroize::Zeroizing;

#[derive(Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    #[default]
    Agent,
    Password,
    Key,
    Identity,
    None,
    Pending,
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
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
}

impl Host {
    pub fn endpoint(&self) -> String {
        format!("[{}]:{}", self.address.to_lowercase(), self.port)
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pub id: String,
    pub name: String,
    pub group: String,
    pub auth: Auth,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub group: String,
    pub code: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Forward {
    pub id: String,
    pub name: String,
    pub host: String,
    pub remote: bool,
    pub listen: u16,
    pub destination: String,
    pub port: u16,
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Catalog {
    pub hosts: Vec<Host>,
    pub identities: Vec<Identity>,
    pub snippets: Vec<Snippet>,
    pub forwards: Vec<Forward>,
    pub known: BTreeMap<String, String>,
    #[serde(default)]
    pub activity: Vec<crate::agent::Step>,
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
#[derive(Serialize, Deserialize, Default)]
pub struct Vault {
    pub catalog: Catalog,
    pub(crate) credentials: BTreeMap<String, Credential>,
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
    Forget(String),
    Trust {
        id: String,
        endpoint: String,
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
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "Invalid record ID");
    Ok(())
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
        let mut host = self.host(id)?.clone();
        ensure!(
            host.auth != Auth::Pending,
            "Choose an authentication method before connecting."
        );
        let mut key = &host.id;
        if host.auth == Auth::Identity {
            let identity = self
                .catalog
                .identities
                .iter()
                .find(|i| i.id == host.identity)
                .context("Identity not found")?;
            host.auth = identity.auth.clone();
            key = &identity.id;
        }
        let secret = self.credentials.get(key).cloned().unwrap_or_default();
        let pin = self.catalog.known.get(&host.endpoint()).cloned();
        Ok(crate::ssh::Login { host, secret, pin })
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
        match edit {
            Edit::Host(h) => {
                let id = h.id.clone();
                check_id(&id)?;
                ensure!(
                    !h.address.is_empty()
                        && !h.address.contains(['[', ']', '/', ' ', '\n', '\r', '\0'])
                        && h.port > 0
                        && !h.username.trim().is_empty(),
                    "Check the address, port and username"
                );
                ensure!(
                    !self.catalog.identities.iter().any(|i| i.id == id),
                    "Duplicate ID"
                );
                if h.auth == Auth::Identity {
                    ensure!(
                        self.catalog.identities.iter().any(|i| i.id == h.identity),
                        "Choose an identity"
                    );
                }
                self.credential(
                    &id,
                    &h.auth,
                    self.host(&id).ok().map(|h| h.auth.clone()),
                    secret,
                )?;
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
            Edit::Identity(i) => {
                let id = i.id.clone();
                check_id(&id)?;
                ensure!(
                    self.host(&id).is_err()
                        && !i.name.trim().is_empty()
                        && matches!(i.auth, Auth::Key | Auth::Password),
                    "Check identity details"
                );
                self.credential(
                    &id,
                    &i.auth,
                    self.catalog
                        .identities
                        .iter()
                        .find(|v| v.id == id)
                        .map(|v| v.auth.clone()),
                    secret,
                )?;
                upsert(&mut self.catalog.identities, i, |item| item.id == id);
            }
            Edit::Snippet(s) => {
                let id = s.id.clone();
                check_id(&id)?;
                ensure!(
                    !s.code.trim().is_empty() && !s.name.trim().is_empty(),
                    "Enter a name and command"
                );
                upsert(&mut self.catalog.snippets, s, |item| item.id == id);
            }
            Edit::Forward(f) => {
                self.host(&f.host)?;
                let id = f.id.clone();
                check_id(&id)?;
                ensure!(
                    f.port > 0 && f.listen > 0 && !f.destination.is_empty(),
                    "Check forwarding ports and destination"
                );
                upsert(&mut self.catalog.forwards, f, |item| item.id == id);
            }
            Edit::DeleteHosts(ids) => {
                // Store::update commits this batch only if every host can be removed.
                for id in ids {
                    self.host(&id)?;
                    self.edit(Edit::Delete(id), None)?;
                }
            }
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
                for h in &mut c.hosts {
                    if h.startup == id {
                        h.startup.clear();
                    }
                }
                c.identities.retain(|v| v.id != id);
                c.snippets.retain(|v| v.id != id);
                c.forwards.retain(|v| v.id != id);
                self.credentials.remove(&id);
            }
            Edit::Trust {
                id,
                endpoint,
                fingerprint,
            } => {
                ensure!(
                    self.host(&id)?.endpoint() == endpoint
                        && !self.catalog.known.contains_key(&endpoint)
                        && fingerprint.starts_with("SHA256:"),
                    "Host key changed. Check the fingerprint in Settings."
                );
                self.catalog.known.insert(endpoint, fingerprint);
            }
            Edit::Forget(endpoint) => {
                self.catalog.known.remove(&endpoint);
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
        let vault = decode(&self.key, &update.replacement)?;
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        let writes = match update.original {
            Some(old) => db.execute(
                "UPDATE vault SET data=?1 WHERE id=1 AND data=?2",
                [&update.replacement, &old],
            )?,
            None => db.execute(
                "INSERT OR IGNORE INTO vault (id, data) VALUES(1, ?1)",
                [&update.replacement],
            )?,
        };
        ensure!(
            writes == 1,
            "Your saved data changed. Preview the import again."
        );
        Ok(vault.catalog)
    }
    pub fn snapshot(&self) -> Result<Vault> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Database unavailable"))?;
        self.read(&db)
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
        Ok(vault.catalog)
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
