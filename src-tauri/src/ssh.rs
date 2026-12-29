use crate::store::{Auth, Credential, Host};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use ssh2::{HashType, Session};
use std::{
    io::Read,
    net::{TcpStream, ToSocketAddrs},
    time::Duration,
};

pub struct Login {
    pub host: Host,
    pub secret: Credential,
    pub pin: Option<String>,
}
pub fn tcp(address: &str, port: u16) -> Result<TcpStream> {
    let mut error = None;
    for addr in (address, port).to_socket_addrs()?.take(6) {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(7)) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(e) => error = Some(e),
        }
    }
    bail!(
        "{}",
        error
            .map(|e| e.to_string())
            .unwrap_or_else(|| "No addresses found".into())
    )
}
impl Login {
    fn handshake(&self) -> Result<(Session, String)> {
        let stream = tcp(&self.host.address, self.host.port)?;
        let mut session = Session::new()?;
        session.set_timeout(12000);
        session.set_tcp_stream(stream);
        session.handshake().context("SSH handshake failed")?;
        let hash = session
            .host_key_hash(HashType::Sha256)
            .context("No server fingerprint")?;
        let fingerprint = format!("SHA256:{}", STANDARD_NO_PAD.encode(hash));
        Ok((session, fingerprint))
    }
    pub fn probe(&self) -> Result<String> {
        Ok(self.handshake()?.1)
    }
    pub fn connect(&self) -> Result<Session> {
        let pin = self.pin.as_ref().context("Verify the host key first")?;
        let (session, fingerprint) = self.handshake()?;
        ensure!(
             pin == &fingerprint,
             "Host key changed. Connection refused. Verify the new fingerprint before removing the saved key in Settings."
        );
        let user = &self.host.username;
        match self.host.auth {
            Auth::Agent => {
                // ssh2's convenience method only tries the first identity.
                let mut agent = session.agent()?;
                agent.connect().context("Cannot connect to SSH agent")?;
                agent.list_identities()?;
                let mut authenticated = false;
                for identity in agent.identities()? {
                    if agent.userauth(user, &identity).is_ok() {
                        authenticated = true;
                        break;
                    }
                }
                ensure!(authenticated, "SSH agent authentication failed");
            }
            Auth::Password => session
                .userauth_password(user, &self.secret.value)
                .context("Password authentication failed")?,
            Auth::Key => session
                .userauth_pubkey_memory(
                    user,
                    None,
                    &self.secret.value,
                    (!self.secret.passphrase.is_empty()).then_some(self.secret.passphrase.as_str()),
                )
                .context("Key authentication failed")?,
            Auth::None => {
                let _ = session.auth_methods(user);
            }
            Auth::Identity => bail!("Missing identity"),
            Auth::Pending => bail!("Choose an authentication method before connecting."),
        }
        ensure!(session.authenticated(), "Authentication failed");
        session.set_keepalive(true, 25);
        Ok(session)
    }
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
  awk '{print "load="$1}' /proc/loadavg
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
  sysctl -n vm.loadavg | awk '{print "load="$2}'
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
mod tests {
    use super::*;
    #[test]
    fn metric_script_parses_on_posix_shell() {
        #[cfg(unix)]
        assert!(std::process::Command::new("/bin/sh")
            .args(["-n", "-c", METRICS])
            .status()
            .unwrap()
            .success());
    }
    #[test]
    #[ignore = "requires a disposable loopback SSH fixture"]
    fn loopback() {
        let mut login = Login {
            host: Host {
                address: "127.0.0.1".into(),
                port: std::env::var("TAMIO_TEST_PORT").unwrap().parse().unwrap(),
                username: std::env::var("TAMIO_TEST_USER").unwrap(),
                auth: Auth::Key,
                ..Default::default()
            },
            secret: Credential {
                value: std::env::var("TAMIO_TEST_KEY").unwrap(),
                passphrase: String::new(),
            },
            pin: None,
        };
        login.secret.import_key(&std::env::temp_dir()).unwrap();
        assert!(login.connect().is_err());
        let pin = login.probe().unwrap();
        login.pin = Some("SHA256:wrong".into());
        assert!(login.connect().is_err());
        login.pin = Some(pin);
        let session = login.connect().unwrap();
        assert_eq!(exec(&session, "printf 'ok'").unwrap(), "ok");
        let output = exec(&session, METRICS).unwrap();
        for k in ["cpu=", "disk=", "memory=", "os=", "rx=", "tx="] {
            assert!(output.contains(k), "Missing {k}");
        }
        let sftp = session.sftp().unwrap();
        assert!(sftp
            .realpath(std::path::Path::new("."))
            .unwrap()
            .is_absolute());
        let mut shell = session.channel_session().unwrap();
        shell.request_pty("xterm-256color", None, None).unwrap();
        shell.shell().unwrap();
        use std::io::Write;
        shell
            .write_all(b"printf 'term%s\\n' ready\nexit\n")
            .unwrap();
        let mut text = String::new();
        shell.read_to_string(&mut text).unwrap();
        assert!(text.contains("termready"));
        crate::forward::check_loopback(&login);
    }
    #[test]
    #[ignore = "requires a verified remote host and SSH agent"]
    fn verified_remote() -> Result<()> {
        let login = Login {
            host: Host {
                address: std::env::var("TAMIO_REMOTE_ADDR")?,
                port: std::env::var("TAMIO_REMOTE_PORT")?.parse()?,
                username: std::env::var("TAMIO_REMOTE_USER")?,
                auth: Auth::Agent,
                ..Default::default()
            },
            secret: Credential::default(),
            pin: Some(std::env::var("TAMIO_REMOTE_PIN")?),
        };
        let session = login.connect()?;
        let mut terminal = session.channel_session()?;
        terminal.request_pty("xterm-256color", None, None)?;
        terminal.exec("printf tamio")?;
        let mut output = String::new();
        terminal.read_to_string(&mut output)?;
        ensure!(output.trim() == "tamio", "Unexpected PTY response");
        let status = exec(&session, METRICS)?;
        for key in [
            "cpu", "memory", "disk", "load", "cores", "uptime", "rx", "tx", "ram", "capacity",
        ] {
            let value = status
                .lines()
                .find_map(|s| s.strip_prefix(&format!("{key}=")))
                .context(format!("Missing {key}"))?;
            ensure!(value.parse::<f64>()?.is_finite(), "Invalid {key}");
        }
        let sftp = session.sftp()?;
        ensure!(
            sftp.stat(std::path::Path::new("."))?.is_dir(),
            "SFTP unavailable"
        );
        Ok(())
    }
}
