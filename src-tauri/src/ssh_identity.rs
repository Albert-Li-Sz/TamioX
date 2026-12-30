//! Credentials and local execution grants stay in the native vault. An
//! imported host can be edited before any of its local helpers are contacted.
use super::{proxy, Login};
use crate::store::{Auth, Credential, Host, Identity, Vault};
use anyhow::{bail, ensure, Context, Result};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
    Engine,
};
use serde_json::{json, Value};
use ssh2::{Agent, Session};
use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

fn proxy_grant(host: &Host) -> Value {
    json!([host.address, host.port, host.username, host.proxy])
}

pub(crate) fn permit_proxy(vault: &mut Vault, host: &Host) -> Result<()> {
    proxy::expand(host)?;
    vault
        .local
        .insert(format!("proxy:{}", host.id), proxy_grant(host));
    Ok(())
}

pub(crate) fn proxy_permitted(vault: &Vault, host: &Host) -> bool {
    host.proxy.is_empty()
        || vault.local.get(&format!("proxy:{}", host.id)) == Some(&proxy_grant(host))
}

pub(crate) fn permit_agent(vault: &mut Vault, id: &str, socket: &str) -> Result<()> {
    agent_path(socket)?;
    vault
        .local
        .insert(format!("socket:{id}"), Value::String(socket.into()));
    Ok(())
}

pub(crate) fn agent_permitted(vault: &Vault, id: &str, socket: &str) -> bool {
    socket.is_empty()
        || vault
            .local
            .get(&format!("socket:{id}"))
            .and_then(Value::as_str)
            == Some(socket)
}

fn auto_grant(host: &Host) -> Value {
    json!([host.address, host.port, host.username])
}

pub(crate) fn permit_auto(vault: &mut Vault, host: &Host) -> Result<()> {
    ensure!(
        host.auth == Auth::Auto,
        "Choose automatic authentication first."
    );
    vault
        .local
        .insert(format!("auto:{}", host.id), auto_grant(host));
    Ok(())
}

pub(crate) fn auto_permitted(vault: &Vault, host: &Host) -> bool {
    vault.local.get(&format!("auto:{}", host.id)) == Some(&auto_grant(host))
}

#[cfg(target_os = "macos")]
const ONE_PASSWORD: &str = "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock";
#[cfg(all(unix, not(target_os = "macos")))]
const ONE_PASSWORD: &str = "~/.1password/agent.sock";
#[cfg(windows)]
const ONE_PASSWORD: &str = r"\\.\pipe\openssh-ssh-agent";

fn agent_path(socket: &str) -> Result<Option<PathBuf>> {
    if socket.is_empty() {
        return Ok(None);
    }
    let path = if socket == "1password" {
        ONE_PASSWORD
    } else {
        socket
    };
    ensure!(
        !path.chars().any(char::is_control),
        "Invalid SSH agent socket"
    );
    #[cfg(unix)]
    let path = {
        let path = PathBuf::from(path);
        let path = match path.strip_prefix("~") {
            Ok(relative) => std::env::home_dir()
                .context("Cannot find your home directory.")?
                .join(relative),
            Err(_) => path,
        };
        ensure!(
            path.is_absolute(),
            "Enter an absolute SSH agent socket path or use ~/."
        );
        path
    };
    #[cfg(windows)]
    let path = {
        // libssh2 opens this name with read/write access. Disallow regular
        // files, remote pipe servers and UNC paths.
        let name = path
            .strip_prefix(r"\\.\pipe\")
            .context("Enter a local SSH agent named pipe.")?;
        ensure!(
            !name.is_empty() && !name.contains(['/', '\\', ':']) && !matches!(name, "." | ".."),
            "Enter a local SSH agent named pipe."
        );
        PathBuf::from(path)
    };
    Ok(Some(path))
}

#[cfg(windows)]
fn check_agent_backend() -> Result<()> {
    // The Windows libssh2 backend checks Pageant before its named pipe even
    // with an explicit path. Never substitute it for the chosen agent.
    use windows_sys::{core::w, Win32::UI::WindowsAndMessaging::FindWindowW};
    let pageant = unsafe { FindWindowW(w!("Pageant"), w!("Pageant")) };
    ensure!(
        pageant.is_null(),
        "Close Pageant before choosing a specific SSH agent pipe."
    );
    Ok(())
}

pub(crate) fn connect_agent(session: &Session, socket: &str) -> Result<Agent> {
    let mut agent = session.agent()?;
    if let Some(path) = agent_path(socket)? {
        #[cfg(windows)]
        check_agent_backend()?;
        // This path belongs to a single agent handle. Mutating SSH_AUTH_SOCK
        // here could cause concurrent sessions to sign with the wrong key.
        agent.set_identity_path(&path)?;
        ensure!(
            agent.identity_path().as_deref() == Some(path.as_path()),
            "Cannot set SSH agent socket."
        );
    }
    agent
        .connect()
        .map_err(|_| anyhow::anyhow!("Cannot connect to SSH agent"))?;
    Ok(agent)
}

pub(crate) fn key_fingerprint(key: &str) -> Result<Option<String>> {
    if key.is_empty() {
        return Ok(None);
    }
    if let Some(hash) = key.strip_prefix("SHA256:") {
        ensure!(
            STANDARD_NO_PAD
                .decode(hash)
                .is_ok_and(|bytes| bytes.len() == 32),
            "Invalid SSH agent fingerprint"
        );
        return Ok(Some(key.to_owned()));
    }
    let public = crate::keys::validate_public_key(key)?;
    let encoded = public
        .split_ascii_whitespace()
        .nth(1)
        .context("Invalid SSH agent public key.")?;
    let bytes = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))?;
    Ok(Some(crate::keys::fingerprint(&bytes)))
}

fn agent_auth(session: &Session, username: &str, socket: &str, key: &str) -> Result<()> {
    let selected = key_fingerprint(key)?;
    let mut agent = connect_agent(session, socket)?;
    agent
        .list_identities()
        .map_err(|_| anyhow::anyhow!("Cannot list SSH agent keys."))?;
    let identities = agent.identities()?;
    ensure!(!identities.is_empty(), "The SSH agent has no keys.");
    let mut found = false;
    for identity in identities {
        if selected
            .as_ref()
            .is_some_and(|fp| *fp != crate::keys::fingerprint(identity.blob()))
        {
            continue;
        }
        found = true;
        // A hardware-backed agent may still be waiting for approval. Finish
        // that request before deciding whether to offer another identity.
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            match agent.userauth(username, &identity) {
                Ok(()) if session.authenticated() => return Ok(()),
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => {
                    ensure!(Instant::now() < deadline, "SSH agent approval timed out.");
                    thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
    }
    ensure!(
        found || selected.is_none(),
        "The selected key is missing from the SSH agent."
    );
    bail!("SSH agent authentication failed")
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub(super) username: String,
    pub(super) name: String,
    auth: Auth,
    socket: String,
    key: String,
    secret: Credential,
}

// Renaming an identity updates progress text. It should not discard a cached
// connection if the order and credentials of its candidates are unchanged.
impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.username == other.username
            && self.auth == other.auth
            && self.socket == other.socket
            && self.key == other.key
            && self.secret == other.secret
    }
}

impl Candidate {
    fn from_identity(vault: &Vault, identity: &Identity, host_user: &str) -> Result<Self> {
        let username = if host_user.trim().is_empty() {
            &identity.username
        } else {
            host_user
        };
        ensure!(
            !username.trim().is_empty(),
            "Enter a username for this server or identity."
        );
        ensure!(
            matches!(identity.auth, Auth::Key | Auth::Password | Auth::Agent),
            "Choose an identity"
        );
        let secret = credential(vault, &identity.id, &identity.auth, &identity.agent_socket)?;
        let key = if identity.auth == Auth::Agent && identity.agent_key.is_empty() {
            &identity.public_key
        } else {
            &identity.agent_key
        };
        Ok(Self {
            username: username.into(),
            name: identity.name.clone(),
            auth: identity.auth.clone(),
            socket: identity.agent_socket.clone(),
            key: key.clone(),
            secret,
        })
    }

    pub(super) fn authenticate(&self, session: &Session) -> Result<()> {
        authenticate(
            session,
            &self.username,
            &self.auth,
            &self.secret,
            &self.socket,
            &self.key,
        )
    }
}

fn available_credential<'a>(
    vault: &'a Vault,
    id: &str,
    auth: &Auth,
    socket: &str,
) -> Result<Option<&'a Credential>> {
    match auth {
        Auth::Agent => ensure!(
            agent_permitted(vault, id, socket),
            "Review and approve the SSH agent socket on this device first."
        ),
        Auth::Password | Auth::Key => {
            return vault
                .credentials
                .get(id)
                .filter(|credential| !credential.value.is_empty())
                .map(Some)
                .context("Enter a password or private key")
        }
        Auth::Pending => bail!("Choose an authentication method before connecting."),
        _ => {}
    }
    Ok(None)
}

fn credential(vault: &Vault, id: &str, auth: &Auth, socket: &str) -> Result<Credential> {
    Ok(available_credential(vault, id, auth, socket)?
        .cloned()
        .unwrap_or_default())
}

fn protocol_credential(
    vault: &Vault,
    host: &Host,
    auth: &Auth,
    socket: &str,
) -> Result<Credential> {
    if host.protocol == crate::store::Protocol::Ssh {
        return credential(vault, &host.id, auth, socket);
    }
    let key = format!("{}::protocol::{:?}", host.id, host.protocol);
    Ok(available_credential(vault, &key, auth, socket)?
        .cloned()
        .unwrap_or_default())
}

impl Vault {
    // The editor can supply a server username later. It needs the same ordered
    // list and device permissions as login, without copying credentials to IPC.
    pub(crate) fn automatic_identities(&self) -> Vec<&Identity> {
        let mut selected = self
            .catalog
            .identities
            .iter()
            .filter(|i| {
                i.automatic
                    && matches!(i.auth, Auth::Key | Auth::Password | Auth::Agent)
                    && available_credential(self, &i.id, &i.auth, &i.agent_socket).is_ok()
            })
            .collect::<Vec<_>>();
        selected.sort_by_key(|i| &i.name);
        selected
    }
}

impl Login {
    // Compare the same fields as Login::eq without retaining a password or
    // private key for the lifetime of a cached transport. This value is only
    // for in-process equality checks. Never persist it or send it over IPC.
    pub(crate) fn session_identity(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        use std::sync::LazyLock;
        use uuid::Uuid;
        static SALT: LazyLock<Uuid> = LazyLock::new(Uuid::new_v4);

        fn fields(hash: &mut Sha256, items: &[&str]) {
            for s in items {
                hash.update(s.len().to_le_bytes());
                hash.update(s.as_bytes());
            }
        }

        let mut hash = Sha256::new();
        hash.update(SALT.as_bytes());
        let h = &self.host;
        hash.update(h.port.to_le_bytes());
        hash.update([h.auth.clone() as u8, self.pin.is_some() as u8]);
        hash.update(self.timeout.as_nanos().to_le_bytes());
        fields(
            &mut hash,
            &[
                &h.id,
                &h.address,
                &h.username,
                &h.proxy,
                &h.identity,
                &h.agent_socket,
                &h.agent_key,
                self.pin.as_deref().unwrap_or_default(),
                &self.secret.value,
                &self.secret.passphrase,
            ],
        );
        for candidate in &self.auto {
            hash.update([candidate.auth.clone() as u8]);
            fields(
                &mut hash,
                &[
                    &candidate.username,
                    &candidate.socket,
                    &candidate.key,
                    &candidate.secret.value,
                    &candidate.secret.passphrase,
                ],
            );
        }
        hash.finalize().into()
    }

    pub(crate) fn from_vault(vault: &Vault, id: &str) -> Result<Self> {
        Self::from_host(vault, vault.host(id)?.clone())
    }

    pub(crate) fn from_vault_protocol(
        vault: &Vault,
        id: &str,
        protocol: crate::store::Protocol,
    ) -> Result<Self> {
        Self::from_host(vault, vault.host(id)?.for_protocol(protocol))
    }

    fn from_host(vault: &Vault, mut host: Host) -> Result<Self> {
        ensure!(
            proxy_permitted(vault, &host),
            "Review and approve the proxy command on this device first."
        );
        let mut auto = Vec::new();
        let secret = match host.auth {
            Auth::Identity => {
                let identity = vault
                    .catalog
                    .identities
                    .iter()
                    .find(|i| i.id == host.identity)
                    .context("Identity not found")?;
                let resolved = Candidate::from_identity(vault, identity, &host.username)?;
                host.auth = resolved.auth;
                host.username = resolved.username;
                host.agent_socket = resolved.socket;
                host.agent_key = resolved.key;
                resolved.secret
            }
            Auth::Auto => {
                ensure!(
                    auto_permitted(vault, &host),
                    "Approve automatic authentication for this server on this device first."
                );
                // Only reusable identities explicitly included by the user
                // belong in this list. Host-specific credentials stay private.
                for i in vault.automatic_identities() {
                    if let Ok(candidate) = Candidate::from_identity(vault, i, &host.username) {
                        auto.push(candidate);
                    }
                }
                ensure!(
                    !auto.is_empty(),
                    "Enable at least one usable identity for automatic authentication."
                );
                Credential::default()
            }
            _ => protocol_credential(vault, &host, &host.auth, &host.agent_socket)?,
        };
        let pin = vault.catalog.known.get(&host.endpoint()).cloned();
        if let Some(fp) = &pin {
            super::load_host_key_hint(vault, fp);
        }
        let seconds = vault
            .local
            .get("preferences")
            .and_then(|prefs| prefs.get("timeout"))
            .and_then(Value::as_u64)
            .or_else(|| vault.local.get("timeout").and_then(Value::as_u64))
            .unwrap_or(5)
            .clamp(2, 30);
        Ok(Self {
            host,
            secret,
            pin,
            auto,
            timeout: Duration::from_secs(seconds),
        })
    }
}

pub(super) fn authenticate(
    session: &Session,
    username: &str,
    auth: &Auth,
    secret: &Credential,
    socket: &str,
    key: &str,
) -> Result<()> {
    ensure!(
        !username.trim().is_empty(),
        "Enter a username for this server or identity."
    );
    match auth {
        Auth::Agent => agent_auth(session, username, socket, key)?,
        Auth::Password => session
            .userauth_password(username, &secret.value)
            .map_err(|_| anyhow::anyhow!("Password authentication failed"))?,
        Auth::Key => session
            .userauth_pubkey_memory(
                username,
                None,
                &secret.value,
                (!secret.passphrase.is_empty()).then_some(secret.passphrase.as_str()),
            )
            .map_err(|_| anyhow::anyhow!("Key authentication failed"))?,
        Auth::None => {
            // The methods list is server-controlled. Only report known SSH
            // method names, never arbitrary response text or terminal escapes.
            if let Ok(methods) = session.auth_methods(username) {
                let allowed = allowed_methods(methods);
                if !session.authenticated() && !allowed.is_empty() {
                    bail!("Authentication failed · {allowed}");
                }
            }
        }
        _ => bail!("Choose an authentication method before connecting."),
    }
    ensure!(session.authenticated(), "Authentication failed");
    Ok(())
}

fn allowed_methods(methods: &str) -> String {
    methods
        .split(',')
        .filter(|method| {
            matches!(
                *method,
                "publickey" | "password" | "keyboard-interactive" | "hostbased" | "gssapi-with-mic"
            )
        })
        .take(5)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
#[test]
fn authentication_feedback_only_contains_known_methods() {
    assert_eq!(
        allowed_methods("publickey,\x1b[31m,password,other,keyboard-interactive"),
        "publickey, password, keyboard-interactive"
    );
    assert!(allowed_methods("publickey\nother,unsupported").is_empty());
}
