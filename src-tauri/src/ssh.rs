use crate::{
    store::{Auth, Catalog, Credential, Edit, Host, Store, Vault},
    Reply,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use ssh2::{HashType, MethodType, Session};
use std::{
    collections::BTreeMap,
    io::{self, Read},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::{mpsc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

#[path = "ssh_identity.rs"]
mod identity;
#[path = "ssh_proxy.rs"]
mod proxy;

pub(crate) use identity::{
    agent_permitted, auto_permitted, connect_agent, key_fingerprint, permit_agent, permit_auto,
    permit_proxy, proxy_permitted,
};
pub(crate) use proxy::shutdown_proxies;
#[cfg(windows)]
pub(crate) use proxy::{process_job, start_child};

const CHANGED_KEY: &str = "Host key changed. Connection refused. Verify the new fingerprint before removing the saved key in Settings.";
const CHANGED_ACCOUNT: &str = "The SSH account changed. Reopen the connection.";

// A probe and the subsequent trust decision use different vault snapshots.
// Index by fingerprint so neither an unapproved probe nor a reused address
// can change the algorithm preference for a different key.
const KEY_HINTS: &str = "host-key-algorithms";
static OBSERVED_KEYS: LazyLock<Mutex<BTreeMap<String, String>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn key_family(method: &str) -> &str {
    match method {
        "rsa-sha2-512" | "rsa-sha2-256" => "ssh-rsa",
        "rsa-sha2-512-cert-v01@openssh.com" | "rsa-sha2-256-cert-v01@openssh.com" => {
            "ssh-rsa-cert-v01@openssh.com"
        }
        _ => method,
    }
}

fn valid_method(method: &str) -> bool {
    !method.is_empty()
        && method.len() <= 96
        && method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.@+".contains(&b))
}

fn observe_key(fingerprint: &str, method: &str) {
    if !valid_method(method) {
        return;
    }
    let mut keys = OBSERVED_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    if keys.len() >= 4096 && !keys.contains_key(fingerprint) {
        keys.pop_first();
    }
    keys.insert(fingerprint.to_owned(), key_family(method).to_owned());
}

pub(crate) fn import_host_key_hint(vault: &mut Vault, fingerprint: &str, method: &str) {
    // Import previews can be discarded, so do not change the live preference
    // until a committed vault is read back by Login::from_vault.
    if !valid_method(method) || !vault.catalog.known.values().any(|pin| pin == fingerprint) {
        return;
    }
    let hints = vault
        .local
        .entry(KEY_HINTS.into())
        .or_insert_with(|| serde_json::json!({}));
    if let Some(keys) = hints.as_object_mut() {
        keys.insert(fingerprint.into(), key_family(method).into());
    }
}

fn key_hint(fingerprint: &str) -> Option<String> {
    OBSERVED_KEYS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(fingerprint)
        .cloned()
}

fn load_host_key_hint(vault: &Vault, fingerprint: &str) {
    if let Some(method) = vault
        .local
        .get(KEY_HINTS)
        .and_then(|keys| keys.get(fingerprint))
        .and_then(serde_json::Value::as_str)
    {
        observe_key(fingerprint, method);
    }
}

pub(crate) fn persist_host_key_hints(vault: &mut Vault) {
    // Keep the public catalog and older fingerprint-only records compatible.
    // Only pins currently trusted by this vault acquire a durable hint.
    let old = vault.local.get(KEY_HINTS);
    let observed = OBSERVED_KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let mut hints = serde_json::Map::new();
    for pin in vault.catalog.known.values() {
        if let Some(kind) = observed
            .get(pin)
            .map(String::as_str)
            .or_else(|| old?.get(pin)?.as_str())
        {
            hints.insert(pin.clone(), kind.into());
        }
    }
    drop(observed);
    if hints.is_empty() {
        vault.local.remove(KEY_HINTS);
    } else {
        vault.local.insert(KEY_HINTS.into(), hints.into());
    }
}

fn prefer_key(mut methods: Vec<&str>, family: &str) -> Option<String> {
    // Reorder the library's own list. Never add a signature method that this
    // build excluded, or treat a certificate as the corresponding plain key.
    if !methods.iter().any(|method| key_family(method) == family) {
        return None;
    }
    methods.sort_by_key(|method| match *method {
        _ if key_family(method) != family => 3,
        "rsa-sha2-512" | "rsa-sha2-512-cert-v01@openssh.com" => 0,
        "rsa-sha2-256" | "rsa-sha2-256-cert-v01@openssh.com" => 1,
        _ => 2,
    });
    Some(methods.join(","))
}

fn diagnostic_text(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                )
        })
        .take(512)
        .collect()
}

fn changed_key(host: &Host, expected: &str, offered: &str, kind: Option<&str>) -> anyhow::Error {
    if ![expected, offered]
        .into_iter()
        .all(|fp| fp.starts_with("SHA256:") && key_fingerprint(fp).is_ok())
    {
        return anyhow::anyhow!(CHANGED_KEY);
    }
    let endpoint = diagnostic_text(&host.endpoint());
    let old = key_hint(expected);
    let new = kind
        .map(key_family)
        .map(str::to_owned)
        .or_else(|| key_hint(offered));
    let describe = |key: &str, algorithm: Option<String>| {
        if let Some(name) = algorithm {
            format!("{name} · {key}")
        } else {
            key.to_owned()
        }
    };
    let old = describe(expected, old);
    let new = describe(offered, new);
    anyhow::anyhow!("{CHANGED_KEY}\n{endpoint}\nSaved fingerprint · {old}\nReceived fingerprint · {new}\nAn unexpected change may mean someone is intercepting this connection.")
}

fn login_failure(host: &Host, username: &str, error: anyhow::Error) -> anyhow::Error {
    let advice = match host.auth {
        Auth::Password => "Check the username and password and confirm the server allows password login.",
        Auth::Key => "Check the username and key passphrase. Install the matching public key in this account’s authorized_keys file.",
        Auth::None => "Check the username. If this account requires credentials, select a password, SSH key or agent.",
        Auth::Auto => "Check the last account tried and the identities enabled for automatic login.",
        Auth::Agent => "Check the username and confirm the selected agent key is authorized for this account.",
        _ => return error,
    };
    let endpoint = diagnostic_text(&host.endpoint());
    let username = diagnostic_text(username);
    anyhow::anyhow!("{error}\n{username}@{endpoint}\n{advice}")
}

#[derive(Clone, Deserialize)]
pub(crate) struct Expected {
    pub host: String,
    pub endpoint: String,
    pub username: String,
    pub pin: String,
    account: Option<String>,
}

impl Expected {
    pub(crate) fn check(&self, login: &Login) -> Result<()> {
        // A blank automatic username is part of the original configuration.
        // A session may also be bound to an actual account after first login.
        ensure!(
            self.host == login.host.id
                && self.endpoint == login.host.endpoint()
                && self.username == login.host.username
                && !self.pin.is_empty()
                && login.pin.as_deref() == Some(self.pin.as_str()),
            "The server, username or host key changed. Reopen the connection."
        );
        Ok(())
    }

    pub(crate) fn bind(&self, mut login: Login) -> Result<Login> {
        self.check(&login)?;
        // A reconnect, SFTP directory or container belongs to a specific
        // account. Never fall back to another automatic login for these.
        if let Some(user) = self.account.as_deref() {
            ensure!(!user.trim().is_empty(), CHANGED_ACCOUNT);
            if login.host.auth == Auth::Auto {
                login.auto.retain(|candidate| candidate.username == user);
                ensure!(!login.auto.is_empty(), CHANGED_ACCOUNT);
            } else {
                ensure!(login.host.username == user, CHANGED_ACCOUNT);
            }
        }
        Ok(login)
    }
}

#[derive(Clone)]
pub struct Login {
    pub host: Host,
    pub secret: Credential,
    pub pin: Option<String>,
    pub(crate) timeout: Duration,
    auto: Vec<identity::Candidate>,
}

// A cached transport survives a display-name change or a "last used" update,
// but never a change of destination, route, trust or available credentials.
pub(crate) fn same_connection(a: &Host, b: &Host) -> bool {
    a.id == b.id
        && a.address == b.address
        && a.port == b.port
        && a.protocol == b.protocol
        && a.enabled_protocols() == b.enabled_protocols()
        && a.username == b.username
        && a.proxy == b.proxy
        && a.auth == b.auth
        && a.identity == b.identity
        && a.agent_socket == b.agent_socket
        && a.agent_key == b.agent_key
        && a.connections == b.connections
        && a.ftp_security == b.ftp_security
}

impl PartialEq for Login {
    fn eq(&self, other: &Self) -> bool {
        same_connection(&self.host, &other.host)
            && self.secret == other.secret
            && self.auto == other.auto
            && self.pin == other.pin
            && self.timeout == other.timeout
    }
}

pub(crate) fn retryable(error: &anyhow::Error) -> bool {
    use io::ErrorKind as Kind;
    if let Some(e) = error.downcast_ref::<io::Error>() {
        return matches!(
            e.kind(),
            Kind::TimedOut
                | Kind::ConnectionRefused
                | Kind::ConnectionReset
                | Kind::ConnectionAborted
                | Kind::NotConnected
                | Kind::BrokenPipe
                | Kind::NetworkUnreachable
                | Kind::HostUnreachable
                | Kind::NetworkDown
                | Kind::UnexpectedEof
        );
    }
    // libssh2 banner, send, receive, timeout and disconnected socket errors.
    // Never retry authentication, host-key or local permission failures.
    error.downcast_ref::<ssh2::Error>().is_some_and(|e| {
        matches!(
            e.code(),
            ssh2::ErrorCode::Session(-2 | -3 | -7 | -9 | -13 | -30 | -43 | -45)
        )
    })
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "SSH connection timed out.")
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(timed_out)
}

fn resolve(address: &str, port: u16, deadline: Instant) -> Result<Vec<SocketAddr>> {
    if let Ok(ip) = address.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    // System DNS may block longer than the configured connection timeout.
    // A late response cannot open a connection or retain a credential.
    let (tx, rx) = mpsc::sync_channel(1);
    let name = address.to_owned();
    thread::Builder::new().spawn(move || {
        let result = (name.as_str(), port)
            .to_socket_addrs()
            .map(|addrs| addrs.take(6).collect::<Vec<_>>());
        let _ = tx.send(result);
    })?;
    let addresses = rx
        .recv_timeout(remaining(deadline)?)
        .map_err(|_| timed_out())?
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::HostUnreachable,
                "Could not resolve the SSH server address.",
            )
        })?;
    ensure!(!addresses.is_empty(), "No addresses found");
    Ok(addresses)
}

fn tcp_until(address: &str, port: u16, deadline: Instant) -> Result<TcpStream> {
    let addresses = resolve(address, port, deadline)?;
    let mut error = None;
    for (i, addr) in addresses.iter().enumerate() {
        // Give IPv4 a chance if the preferred IPv6 route does not answer.
        let slice = remaining(deadline)? / (addresses.len() - i) as u32;
        match TcpStream::connect_timeout(addr, slice.max(Duration::from_millis(1))) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(e) => error = Some(e),
        }
    }
    Err(error.context("No addresses found")?.into())
}

pub(crate) fn banner(session: &Session) -> String {
    session
        .banner()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect()
}

fn millis(duration: Duration) -> u32 {
    duration.as_millis().clamp(1, u32::MAX as u128) as u32
}

impl Login {
    fn handshake(&self) -> Result<(Session, String)> {
        let deadline = Instant::now() + self.timeout;
        let mut session = Session::new()?;
        if let Some(kind) = self.pin.as_deref().and_then(key_hint) {
            if let Some(methods) = prefer_key(session.supported_algs(MethodType::HostKey)?, &kind) {
                session.method_pref(MethodType::HostKey, &methods)?;
            }
        }
        if self.host.proxy.is_empty() {
            session.set_tcp_stream(tcp_until(&self.host.address, self.host.port, deadline)?);
        } else {
            session.set_tcp_stream(proxy::open(&self.host)?);
        }
        session.set_timeout(millis(remaining(deadline)?));
        if self.host.proxy.is_empty() {
            session.handshake().context("SSH handshake failed")?;
        } else {
            // A failing local command must not trigger unattended retries or
            // expose its stderr (which may contain secrets) to the WebView.
            session
                .handshake()
                .map_err(|_| anyhow::anyhow!("SSH handshake failed through the proxy command."))?;
        }
        session.set_timeout(millis(self.timeout));
        let hash = session
            .host_key_hash(HashType::Sha256)
            .context("No server fingerprint")?;
        let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(hash));
        let method = session.methods(MethodType::HostKey);
        if let Some(pin) = &self.pin {
            if *pin != fingerprint {
                return Err(changed_key(&self.host, pin, &fingerprint, method));
            }
        }
        if let Some(method) = method {
            observe_key(&fingerprint, method);
        }
        Ok((session, fingerprint))
    }

    pub fn probe(&self) -> Result<String> {
        Ok(self.handshake()?.1)
    }

    fn verified_session(&self) -> Result<Session> {
        self.pin.as_ref().context("Verify the host key first")?;
        self.handshake().map(|(session, _)| session)
    }

    pub fn connect(&self) -> Result<Session> {
        self.connect_as(None).map(|(session, _)| session)
    }

    pub(crate) fn connect_as(&self, required: Option<&str>) -> Result<(Session, String)> {
        self.connect_with_progress(required, |_, _| Ok(()))
    }

    pub(crate) fn connect_with_progress(
        &self,
        required: Option<&str>,
        mut progress: impl FnMut(&str, Option<&str>) -> Result<()>,
    ) -> Result<(Session, String)> {
        self.connect_inner(
            required,
            |username, identity| {
                if identity.is_some() || self.host.auth == Auth::None {
                    progress(username, identity)?;
                }
                Ok(())
            },
            |_, error| error,
        )
    }

    fn connect_inner(
        &self,
        required: Option<&str>,
        mut before_auth: impl FnMut(&str, Option<&str>) -> Result<()>,
        failure: impl FnOnce(&str, anyhow::Error) -> anyhow::Error,
    ) -> Result<(Session, String)> {
        // An SFTP path belongs to a specific account. Check that the account
        // is still available before launching a proxy or opening a socket.
        if let Some(user) = required {
            let available = if self.host.auth == Auth::Auto {
                self.auto.iter().any(|candidate| candidate.username == user)
            } else {
                self.host.username == user
            };
            ensure!(!user.trim().is_empty() && available, CHANGED_ACCOUNT);
        }
        let mut session = self.verified_session()?;
        let username = if self.host.auth == Auth::Auto {
            let mut previous = None;
            let mut authenticated = None;
            for candidate in &self.auto {
                if required.is_some_and(|user| candidate.username != user) {
                    continue;
                }
                if previous.is_some_and(|username| username != candidate.username.as_str()) {
                    // SSH authentication is scoped to one user. A new
                    // transport must pass the same pin check before reuse.
                    session = self.verified_session()?;
                }
                previous = Some(candidate.username.as_str());
                before_auth(&candidate.username, Some(&candidate.name))?;
                if candidate.authenticate(&session).is_ok() {
                    authenticated = Some(&candidate.username);
                    break;
                }
            }
            authenticated.ok_or_else(|| {
                failure(
                    previous.unwrap_or(&self.host.username),
                    anyhow::anyhow!("Automatic authentication failed."),
                )
            })?
        } else {
            before_auth(&self.host.username, None)?;
            identity::authenticate(
                &session,
                &self.host.username,
                &self.host.auth,
                &self.secret,
                &self.host.agent_socket,
                &self.host.agent_key,
            )
            .map_err(|error| failure(&self.host.username, error))?;
            &self.host.username
        };
        // Connection preferences must not shorten ordinary command and SFTP
        // operation timeouts once authentication has succeeded.
        session.set_timeout(millis(self.timeout).max(12_000));
        session.set_keepalive(true, 25);
        Ok((session, username.clone()))
    }

    fn verify(&self, request: &VerificationRequest) -> Result<(String, String)> {
        request.check()?;
        if let Some(pin) = &self.pin {
            // Account details belong in the editor, not in background job
            // errors or MCP results.
            let (session, _) = self.connect_inner(
                None,
                |_, _| request.check(),
                |user, error| login_failure(&self.host, user, error),
            )?;
            Ok((pin.clone(), banner(&session)))
        } else {
            let (session, fingerprint) = self.handshake()?;
            Ok((fingerprint, banner(&session)))
        }
    }
}

// Cancellation and the start of a commit must be mutually exclusive. An
// outstanding SSH operation may finish after the editor has been dismissed,
// but a successful cancellation must never save the server or its host key.
enum VerificationState {
    Pending,
    Cancelled,
    Finishing,
}
static VERIFYING: Mutex<BTreeMap<Uuid, VerificationState>> = Mutex::new(BTreeMap::new());
const CANCELLED: &str = "Server verification cancelled.";

#[derive(Default)]
struct VerificationRequest(Option<Uuid>);

impl VerificationRequest {
    fn register(request_id: Option<String>) -> Result<Self> {
        let Some(raw) = request_id else {
            return Ok(Self::default());
        };
        let id = Uuid::parse_str(&raw).context("Invalid verification request.")?;
        let mut pending = VERIFYING.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            !pending.contains_key(&id),
            "Server verification already in progress."
        );
        pending.insert(id, VerificationState::Pending);
        Ok(Self(Some(id)))
    }

    fn check(&self) -> Result<()> {
        if let Some(id) = self.0 {
            let pending = VERIFYING.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                matches!(pending.get(&id), Some(VerificationState::Pending)),
                CANCELLED
            );
        }
        Ok(())
    }

    fn finish(&self) -> Result<()> {
        if let Some(id) = self.0 {
            let mut pending = VERIFYING.lock().unwrap_or_else(|e| e.into_inner());
            let state = pending.get_mut(&id).context(CANCELLED)?;
            ensure!(matches!(state, VerificationState::Pending), CANCELLED);
            *state = VerificationState::Finishing;
        }
        Ok(())
    }
}

impl Drop for VerificationRequest {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            VERIFYING
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
    }
}

#[tauri::command]
pub(crate) fn cancel_verify_host(request_id: String) -> bool {
    let Ok(id) = Uuid::parse_str(&request_id) else {
        return false;
    };
    let mut pending = VERIFYING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(state @ VerificationState::Pending) = pending.get_mut(&id) {
        *state = VerificationState::Cancelled;
        return true;
    }
    false
}

#[derive(Serialize)]
pub(crate) struct Verification {
    fingerprint: String,
    banner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog: Option<Catalog>,
}

fn verify_and_save(
    store: &Store,
    host: Host,
    secret: Option<Credential>,
    trust_proxy: bool,
    supplied: Option<String>,
    request: &VerificationRequest,
    verify: impl FnOnce(&Login) -> Result<(String, String)>,
) -> Result<Verification> {
    let id = host.id.clone();
    let endpoint = host.endpoint();
    // Prepare takes a private snapshot without holding the database lock
    // during DNS, host-key exchange or authentication. Commit only if the
    // same snapshot is still current, including any shared identity or pin.
    let ((fingerprint, banner, save), update) = store.prepare(|vault| {
        vault.edit_manual(Edit::Host(host), secret, trust_proxy)?;
        let mut login = vault.login(&id)?;
        let known = login.pin.is_some();
        if let Some(pin) = supplied {
            ensure!(
                pin.starts_with("SHA256:") && key_fingerprint(&pin).is_ok(),
                CHANGED_KEY
            );
            if let Some(saved) = login.pin.as_ref().filter(|saved| **saved != pin) {
                return Err(changed_key(&login.host, saved, &pin, None));
            }
            login.pin = Some(pin);
        }
        let (fingerprint, banner) = verify(&login)?;
        let Some(expected) = login.pin else {
            return Ok((fingerprint, banner, false));
        };
        if expected != fingerprint {
            return Err(changed_key(&login.host, &expected, &fingerprint, None));
        }
        if !known {
            vault.edit(
                Edit::Trust {
                    username: None,
                    id: id.clone(),
                    endpoint: endpoint.clone(),
                    fingerprint: expected,
                },
                None,
            )?;
        }
        vault.edit(
            Edit::Touch {
                id,
                endpoint: Some(endpoint),
                banner: Some(banner.clone()),
            },
            None,
        )?;
        Ok((fingerprint, banner, true))
    })?;
    request.finish()?;
    let catalog = if save {
        Some(store.commit(update).map_err(|_| {
            anyhow::anyhow!("Could not save the verified server. Check for changes and try again.")
        })?)
    } else {
        None
    };
    Ok(Verification {
        fingerprint,
        banner,
        catalog,
    })
}

#[tauri::command]
pub(crate) async fn verify_host(
    app: AppHandle,
    host: Host,
    secret: Option<Credential>,
    trust_proxy: Option<bool>,
    fingerprint: Option<String>,
    request_id: Option<String>,
) -> Reply<Verification> {
    let request = VerificationRequest::register(request_id).map_err(crate::message)?;
    crate::blocking(move || {
        request.check()?;
        let mut secret = secret;
        if host.auth == Auth::Key {
            if let Some(key) = &mut secret {
                key.import_key(&app.path().home_dir()?)?;
            }
        }
        let result = verify_and_save(
            crate::store(&app)?,
            host,
            secret,
            trust_proxy.unwrap_or(false),
            fingerprint,
            &request,
            |login| login.verify(&request),
        )?;
        if let Some(catalog) = &result.catalog {
            crate::reconcile_connections(&app, catalog);
        }
        Ok(result)
    })
    .await
}

pub fn exec(session: &Session, command: &str) -> Result<String> {
    let mut channel = session.channel_session()?;
    channel.handle_extended_data(ssh2::ExtendedData::Merge)?;
    channel.exec(command)?;
    let mut data = Vec::new();
    (&mut channel).take(512 * 1024).read_to_end(&mut data)?;
    ensure!(data.len() < 512 * 1024, "Output exceeded 512 KB");
    channel.wait_close()?;
    let output = String::from_utf8_lossy(&data).into_owned();
    ensure!(
        channel.exit_status()? == 0,
        "{}",
        if output.trim().is_empty() {
            "Remote command failed"
        } else {
            output.trim()
        }
    );
    Ok(output)
}

pub fn inspect(session: &Session, view: &str) -> Result<String> {
    let command = match view {
        "processes" => "export LC_ALL=C; (ps -A -o pid,pcpu,rss,comm --sort=-pcpu 2>/dev/null || ps -A -o pid,pcpu,rss,comm -r) | head -51",
        "containers" => "docker ps -a --format '{{.Names}}  {{.Image}}  {{.Status}}'",
        _ => bail!("Unknown view"),
    };
    exec(session, command)
}

#[cfg(test)]
#[path = "ssh_tests.rs"]
mod tests;
