use crate::{
    store::{Auth, Catalog, Credential, Edit, Host, Store},
    Reply,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use ssh2::{HashType, Session};
use std::{
    io::{self, Read},
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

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
        && a.username == b.username
        && a.proxy == b.proxy
        && a.auth == b.auth
        && a.identity == b.identity
        && a.agent_socket == b.agent_socket
        && a.agent_key == b.agent_key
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
        Ok((session, fingerprint))
    }

    pub fn probe(&self) -> Result<String> {
        Ok(self.handshake()?.1)
    }

    fn verified_session(&self) -> Result<Session> {
        let pin = self.pin.as_ref().context("Verify the host key first")?;
        let (session, fingerprint) = self.handshake()?;
        ensure!(pin == &fingerprint, CHANGED_KEY);
        Ok(session)
    }

    pub fn connect(&self) -> Result<Session> {
        self.connect_as(None).map(|(session, _)| session)
    }

    pub(crate) fn connect_as(&self, required: Option<&str>) -> Result<(Session, String)> {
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
                if candidate.authenticate(&session).is_ok() {
                    authenticated = Some(&candidate.username);
                    break;
                }
            }
            authenticated.context("Automatic authentication failed.")?
        } else {
            identity::authenticate(
                &session,
                &self.host.username,
                &self.host.auth,
                &self.secret,
                &self.host.agent_socket,
                &self.host.agent_key,
            )?;
            &self.host.username
        };
        // Connection preferences must not shorten ordinary command and SFTP
        // operation timeouts once authentication has succeeded.
        session.set_timeout(millis(self.timeout).max(12_000));
        session.set_keepalive(true, 25);
        Ok((session, username.clone()))
    }

    fn verify(&self) -> Result<(String, String)> {
        if let Some(pin) = &self.pin {
            let session = self.connect()?;
            Ok((pin.clone(), banner(&session)))
        } else {
            let (session, fingerprint) = self.handshake()?;
            Ok((fingerprint, banner(&session)))
        }
    }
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
                login.pin.as_ref().is_none_or(|saved| *saved == pin),
                CHANGED_KEY
            );
            login.pin = Some(pin);
        }
        let (fingerprint, banner) = verify(&login)?;
        let Some(expected) = login.pin else {
            return Ok((fingerprint, banner, false));
        };
        ensure!(expected == fingerprint, CHANGED_KEY);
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
) -> Reply<Verification> {
    crate::blocking(move || {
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
            Login::verify,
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

// One channel per sample, with field names so a missing utility never shifts columns.
pub const METRICS: &str = r#"
export LC_ALL=C
case "$(uname -s)" in
Linux)
  if [ -r /etc/os-release ]; then . /etc/os-release; fi
  echo "os=${PRETTY_NAME:-Linux}"
  awk '/^MemTotal:/{t=$2}/^MemAvailable:/{a=$2}/^(Cached|Buffers|SReclaimable):/{c+=$2} END{if(t)print "cache="100*c/t "\nmemory="100*(t-a)/t "\nram="t}' /proc/meminfo
  awk '{print "load=" $1 "\nload5=" $2 "\nload15=" $3}' /proc/loadavg
  awk '{print "uptime="int($1)}' /proc/uptime
  awk '/^cpu[0-9]/{n++}END{print "cores="n}' /proc/stat
  awk 'NR>2 && $1!="lo:" {i+=$2;o+=$10}END{printf "rx=%.0f\ntx=%.0f\n",i,o}' /proc/net/dev
  cpu(){ awk 'NR==1 {printf "%.0f %.0f\n",$2+$3+$4+$5+$6+$7+$8+$9,$5+$6;exit}' /proc/stat; }
  set -- $(cpu); old=$1; idle=$2; sleep 1; set -- $(cpu)
  awk -v t="$(($1-old))" -v i="$(($2-idle))" 'BEGIN{if(t>0)print "cpu="100*(t-i)/t}'
  ;;
Darwin)
  echo "os=macOS $(sw_vers -productVersion)"
  echo "cores=$(sysctl -n hw.ncpu)"
  sysctl -n vm.loadavg | awk '{print "load=" $2 "\nload5=" $3 "\nload15=" $4}'
  sysctl -n kern.boottime | awk -v n="$(date +%s)" '{print "uptime="n-$4}'
  vm_stat | awk -v t="$(sysctl -n hw.memsize)" 'NR==1{p=$8}/Pages free|Pages inactive|Pages speculative/{f+=$NF}END{print "ram="t/1024 "\nmemory="100*(1-f*p/t)}'
  netstat -ibn | awk '$3~/^<Link/ && $1!~/^lo/ {i+=$7;o+=$10}END{printf "rx=%.0f\ntx=%.0f\n",i,o}'
  top -l 2 -s 1 -n 0 | awk '/CPU usage/{idle=$7}END{print "cpu="100-idle}'
  ;;
*) echo "Unsupported server OS"; exit 1 ;;
esac
df -Pk / | awk 'NR==2{print "disk="int($5) "\ncapacity="$2}'
"#;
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
