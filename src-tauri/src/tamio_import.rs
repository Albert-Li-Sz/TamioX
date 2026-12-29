//! Map Tamio 0.3.3's Swift records onto a private, uncommitted vault snapshot.
use crate::store::{Auth, Credential, Edit, Forward, Host, Identity, Snippet, Vault};
use anyhow::{anyhow, ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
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
    attachment: Attributes,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    id: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    group: String,
    password: String,
    public_key: String,
    private_key: String,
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

#[derive(Default)]
pub(crate) struct TamioData {
    machines: Vec<Machine>,
    identities: Vec<Login>,
    snippets: Vec<Snippet>,
    forwards: Vec<Rule>,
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
        snippets: Option<Vec<Snippet>>,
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
    })
}

#[derive(Deserialize)]
struct Entry<T> {
    value: Option<T>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct SyncDocument {
    machines: BTreeMap<String, Entry<Machine>>,
    identities: BTreeMap<String, Entry<Login>>,
    snippets: BTreeMap<String, Entry<Snippet>>,
    port_forwards: BTreeMap<String, Entry<Rule>>,
}

fn normalized(id: &str) -> Option<String> {
    Uuid::parse_str(id)
        .ok()
        .filter(|v| !v.is_nil())
        .map(|v| v.to_string())
}

pub(crate) fn decode_sync(plain: &[u8]) -> Result<TamioData> {
    fn live<T>(entries: BTreeMap<String, Entry<T>>, id: impl Fn(&T) -> &str) -> Result<Vec<T>> {
        let mut items = Vec::new();
        for (key, entry) in entries {
            // Deletion markers must never delete or recreate a local item.
            if let Some(value) = entry.value {
                let key = normalized(&key).ok_or_else(|| anyhow!(INVALID))?;
                ensure!(normalized(id(&value)).as_ref() == Some(&key), INVALID);
                items.push(value);
            }
        }
        Ok(items)
    }
    let d: SyncDocument = serde_json::from_slice(plain).map_err(|_| anyhow!(INVALID))?;
    Ok(TamioData {
        machines: live(d.machines, |v| &v.id)?,
        identities: live(d.identities, |v| &v.id)?,
        snippets: live(d.snippets, |v| &v.id)?,
        forwards: live(d.port_forwards, |v| &v.id)?,
    })
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    hosts: usize,
    identities: usize,
    snippets: usize,
    forwards: usize,
    duplicates: usize,
    skipped: usize,
    disabled_startup: usize,
    skipped_proxy: usize,
    skipped_auth: usize,
    pending_auth: usize,
}

impl Summary {
    pub(crate) fn additions(&self) -> usize {
        self.hosts + self.identities + self.snippets + self.forwards
    }
    fn unsupported_auth(&mut self) {
        self.skipped += 1;
        self.skipped_auth += 1;
    }
}

enum Method {
    Agent,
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
        let method = if let Some(socket) = self.attachment.get("agent.socket") {
            if socket.trim().is_empty() && self.public_key.is_empty() {
                Method::Agent
            } else {
                // Offering all agent keys would broaden the original login.
                Method::Unsupported
            }
        } else if let Some((auth, secret)) = self.credentials() {
            if secret.value.len() > 1024 * 1024 {
                Method::Unsupported
            } else if private {
                Method::Private(auth, secret)
            } else if ids.contains(&self.id) {
                counts.duplicates += 1;
                // A UUID collision must not bind a new server to an unrelated local secret.
                if let Some(existing) = dest.catalog.identities.iter().find(|i| {
                    normalized(&i.id).as_ref() == Some(&self.id)
                        && i.auth == auth
                        && dest.credentials.get(&i.id).is_some_and(|s| {
                            s.value == secret.value && s.passphrase == secret.passphrase
                        })
                }) {
                    Method::Shared(existing.id.clone())
                } else {
                    Method::Unsupported
                }
            } else {
                let name = self
                    .attachment
                    .get("name")
                    .map(String::as_str)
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
                    auth,
                };
                dest.edit(Edit::Identity(item), Some(secret))?;
                counts.identities += 1;
                Method::Shared(self.id.clone())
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
    fn validate(&mut self) -> Result<()> {
        let total =
            self.identities.len() + self.machines.len() + self.snippets.len() + self.forwards.len();
        ensure!(total > 0, "No Tamio records found.");
        ensure!(total <= 10_000, "Tamio data is too large to import.");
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
        Ok(())
    }

    pub(crate) fn merge(mut self, dest: &mut Vault) -> Result<Summary> {
        self.validate()?;
        let mut counts = Summary::default();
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
        let mut endpoints: HashSet<_> = c
            .hosts
            .iter()
            .map(|h| (h.username.clone(), h.endpoint()))
            .collect();
        let mut logins = HashMap::new();
        for login in self.identities {
            logins.insert(login.id.clone(), login.import(dest, &ids, &mut counts)?);
        }
        for item in self.snippets {
            if ids.contains(&item.id) {
                counts.duplicates += 1;
            } else if item.name.trim().is_empty() || item.code.trim().is_empty() {
                counts.skipped += 1;
            } else {
                dest.edit(Edit::Snippet(item), None)?;
                counts.snippets += 1;
            }
        }
        let mut allowed_hosts = HashMap::new();
        for machine in self.machines {
            let attr = &machine.attachment;
            let no_auth = attr.get("auth").is_some_and(|s| s == "none");
            let login = machine
                .associated_identity
                .as_deref()
                .filter(|_| !no_auth)
                .and_then(normalized)
                .and_then(|key| logins.get(&key));
            let username = attr
                .get("username")
                .filter(|s| !s.is_empty())
                .or_else(|| login.map(|l| &l.username).filter(|s| !s.is_empty()))
                .cloned()
                .unwrap_or_else(|| "root".to_owned());
            let addr = machine.remote_address.trim();
            let mut host = Host {
                id: machine.id,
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
            if attr
                .get("proxy.command")
                .is_some_and(|s| !s.trim().is_empty())
            {
                counts.skipped += 1;
                counts.skipped_proxy += 1;
                continue;
            }
            let endpoint = (host.username.clone(), host.endpoint());
            if ids.contains(&host.id) || endpoints.contains(&endpoint) {
                counts.duplicates += 1;
                if let Some(existing) = dest.catalog.hosts.iter().find(|h| {
                    h.id.eq_ignore_ascii_case(&host.id)
                        && h.username == host.username
                        && h.endpoint() == endpoint.1
                }) {
                    allowed_hosts.insert(host.id, existing.id.clone());
                }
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
                    Some(Method::Agent) => host.auth = Auth::Agent,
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
            if host.username.contains(['\0', '\r', '\n'])
                || dest.edit(Edit::Host(host), secret).is_err()
            {
                counts.skipped += 1;
                continue;
            }
            endpoints.insert(endpoint);
            allowed_hosts.insert(id.clone(), id);
            counts.hosts += 1;
            counts.pending_auth += usize::from(pending);
            counts.disabled_startup += usize::from(startup);
        }
        for rule in self.forwards {
            if ids.contains(&rule.id) {
                counts.duplicates += 1;
                continue;
            }
            let Some(host) = rule
                .using_machine
                .as_deref()
                .and_then(normalized)
                .and_then(|id| allowed_hosts.get(&id).cloned())
            else {
                counts.skipped += 1;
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
            let item = Forward {
                id: rule.id,
                host,
                name: format!(
                    "{} → {}:{}",
                    rule.bind_port, rule.target_host, rule.target_port
                ),
                remote,
                listen: rule.bind_port.try_into().unwrap_or_default(),
                destination: rule.target_host,
                port: rule.target_port.try_into().unwrap_or_default(),
            };
            if item.destination.chars().any(char::is_whitespace)
                || item.destination.contains('\0')
                || dest.edit(Edit::Forward(item), None).is_err()
            {
                counts.skipped += 1;
            } else {
                counts.forwards += 1;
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
            (3, 2, 1)
        );
        assert!(v.login(&a.to_lowercase()).is_err() && v.login(&d.to_lowercase()).is_err());
        assert!(v.host(&c.to_lowercase()).is_err());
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
}
