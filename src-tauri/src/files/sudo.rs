// An elevation offer belongs to one failed directory read. Only the requesting
// pane receives its random ID. Active clients never enter the shared pool.
use super::*;
use ssh2::Session;
use std::io::{Read, Write};
use zeroize::Zeroizing;

pub(super) const ENDED: &str = "Sudo session ended.";
const UNAVAILABLE: &str = "This account cannot start SFTP with sudo.";
const FAILED: &str = "Sudo authentication failed.";
const PROMPT: &str = "TamioX-sudo-password:";
const PASSWORD: &str = "Sudo password required.";
const REQUEST_TTL: Duration = Duration::from_secs(120);

pub(super) fn denied(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ssh2::Error>()
        .is_some_and(|e| e.code() == ErrorCode::SFTP(3))
}

enum State {
    Offer(Instant, bool),
    Connecting,
    Active(Arc<Sftp>),
}
struct Grant {
    location: Location,
    identity: [u8; 32],
    state: State,
}
impl Drop for Grant {
    fn drop(&mut self) {
        if let State::Active(client) = &self.state {
            client.revoke();
        }
    }
}
#[derive(Default)]
pub(super) struct Sessions(HashMap<String, Grant>);
impl Sessions {
    pub(super) fn retain(&mut self, keep: impl Fn(&str, &Binding) -> bool) {
        let stale: Vec<_> = self
            .0
            .extract_if(|_, g| {
                let valid = g
                    .location
                    .host
                    .as_deref()
                    .zip(g.location.binding.as_ref())
                    .is_some_and(|(id, b)| keep(id, b));
                !valid || matches!(g.state,State::Offer(since,_) if since.elapsed()>REQUEST_TTL)
            })
            .map(|(_, g)| g)
            .collect();
        if !stale.is_empty() {
            for g in &stale {
                if let State::Active(client) = &g.state {
                    client.revoke();
                }
            }
            std::thread::spawn(move || drop(stale));
        }
    }
    pub(super) fn clear(&mut self, host: Option<&str>) {
        self.retain(|id, _| host.is_some_and(|h| h != id));
    }
    pub(super) fn check(&self, token: &str, location: &Location) -> Result<()> {
        let grant = self.0.get(token).context(ENDED)?;
        ensure!(
            grant.location.host == location.host
                && grant.location.binding == location.binding
                && matches!(grant.state, State::Active(_)),
            ENDED
        );
        Ok(())
    }
    fn claim(&mut self, token: &str, with_password: bool) -> Result<(Location, [u8; 32])> {
        let grant = self.0.get_mut(token).context(ENDED)?;
        ensure!(
            matches!(grant.state,State::Offer(since,password) if since.elapsed()<=REQUEST_TTL && password==with_password),
            ENDED
        );
        grant.state = State::Connecting;
        Ok((grant.location.clone(), grant.identity))
    }
}

impl Browsers {
    pub(super) fn offer_sudo(
        &self,
        location: &Location,
        binding: Binding,
        identity: [u8; 32],
    ) -> anyhow::Error {
        let mut pool = self.0.lock().unwrap();
        let mut bound = location.clone();
        bound.binding = Some(binding);
        let token = uuid::Uuid::new_v4().to_string();
        if pool.sudo.0.len() >= 128 {
            return anyhow::anyhow!(UNAVAILABLE);
        }
        pool.sudo.0.insert(
            token.clone(),
            Grant {
                location: bound,
                identity,
                state: State::Offer(Instant::now(), false),
            },
        );
        anyhow::anyhow!("SFTP directory permission denied.\n{token}")
    }
    pub(super) fn elevated(
        &self,
        location: &Location,
        identity: [u8; 32],
    ) -> Result<Option<Arc<Sftp>>> {
        let Some(token) = &location.sudo else {
            return Ok(None);
        };
        let pool = self.0.lock().unwrap();
        pool.sudo.check(token, location)?;
        let grant = pool.sudo.0.get(token).context(ENDED)?;
        ensure!(grant.identity == identity, ENDED);
        let State::Active(s) = &grant.state else {
            bail!(ENDED)
        };
        Ok(Some(s.clone()))
    }
    fn release(&self, token: &str) {
        let grant = self.0.lock().unwrap().sudo.0.remove(token);
        drop(grant);
    }
}

// Only a fixed executable may be passed to sudo. File names, paths and the
// password never enter the command. -k ignores and does not update timestamps.
fn start(session: &Session, password: Option<Zeroizing<String>>) -> Result<Sftp> {
    let with_password = password.is_some();
    let options = if with_password {
        format!("-S -p '{PROMPT}'")
    } else {
        "-n".to_string()
    };
    let cmd = format!(
        r#"export LC_ALL=C
for p in /usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server /usr/lib/ssh/sftp-server /usr/libexec/sftp-server; do
    if [ -x "$p" ]; then exec /usr/bin/sudo -k {options} -- "$p"; fi
done
exit 127"#
    );
    let timeout = session.timeout();
    session.set_timeout(6000);
    let mut channel = session
        .channel_session()
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    channel
        .exec(&cmd)
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    if let Some(password) = password {
        ensure!(
            !password.is_empty()
                && password.len() <= 1024
                && !password.contains(['\0', '\n', '\r']),
            FAILED
        );
        // Do not write any secret until sudo itself requests input.
        let mut marker = [0u8; PROMPT.len()];
        ensure!(
            channel.stderr().read_exact(&mut marker).is_ok() && marker == PROMPT.as_bytes(),
            FAILED
        );
        channel
            .write_all(password.as_bytes())
            .map_err(|_| anyhow::anyhow!(FAILED))?;
        drop(password);
        channel
            .write_all(b"\n")
            .map_err(|_| anyhow::anyhow!(FAILED))?;
    }
    // SFTP v3 INIT / VERSION. Never interpret stderr as a protocol packet,
    // or expose the server's authentication output to the webview or logs.
    let mut header = [0; 9];
    if channel.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3]).is_err()
        || channel.read_exact(&mut header).is_err()
    {
        if with_password {
            bail!(FAILED);
        }
        let mut reason = Vec::new();
        let _ = channel.stderr().take(4096).read_to_end(&mut reason);
        if String::from_utf8_lossy(&reason).contains("a password is required") {
            bail!(PASSWORD);
        }
        bail!(UNAVAILABLE);
    }
    let length = u32::from_be_bytes(header[..4].try_into().unwrap());
    ensure!(
        (5..=65536).contains(&length) && header[4..] == [2, 0, 0, 0, 3],
        UNAVAILABLE
    );
    let mut extensions = vec![0; length as usize - 5];
    channel
        .read_exact(&mut extensions)
        .map_err(|_| anyhow::anyhow!(UNAVAILABLE))?;
    session.set_timeout(timeout);
    Ok(Sftp::elevated(channel))
}

fn open(
    browsers: &Browsers,
    token: &str,
    password: Option<Zeroizing<String>>,
    get: impl Fn(&Location) -> Result<Remote>,
) -> Result<Option<Listing>> {
    let (location, identity) = browsers
        .0
        .lock()
        .unwrap()
        .sudo
        .claim(token, password.is_some())?;
    let attempt = || -> Result<Option<Listing>> {
        let verify = || -> Result<Remote> {
            let remote = get(&location)?;
            ensure!(
                remote.login.host.protocol == Protocol::Ssh
                    && remote.login.pin.is_some()
                    && remote.account.is_some()
                    && remote.login.session_identity() == identity,
                ENDED
            );
            browsers.check(&location)?;
            let pool = browsers.0.lock().unwrap();
            ensure!(pool.sudo.0.contains_key(token), ENDED);
            Ok(remote)
        };
        let remote = verify()?;
        let (session, _) = remote.login.connect_as(remote.account.as_deref())?;
        verify()?;
        let client = match start(&session, password) {
            Ok(s) => Arc::new(s),
            Err(e) if e.to_string() == PASSWORD => {
                browsers
                    .0
                    .lock()
                    .unwrap()
                    .sudo
                    .0
                    .get_mut(token)
                    .context(ENDED)?
                    .state = State::Offer(Instant::now(), true);
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let mut listing =
            Pane::remote(client.clone(), &location.path, &remote.login.host.folder)?.listing()?;
        verify()?;
        listing.binding = location.binding;
        browsers
            .0
            .lock()
            .unwrap()
            .sudo
            .0
            .get_mut(token)
            .context(ENDED)?
            .state = State::Active(client);
        Ok(Some(listing))
    };
    let result = attempt();
    if result.is_err() {
        browsers.release(token);
    }
    result
}

#[tauri::command]
pub async fn sudo_browse(
    app: AppHandle,
    token: String,
    password: Option<String>,
) -> Reply<Option<Listing>> {
    let password = password.map(Zeroizing::new);
    blocking(move || {
        let browsers = app.state::<Browsers>();
        open(&browsers, &token, password, |location| {
            let vault = snapshot(&app)?;
            browsers.reconcile(&vault.catalog);
            browsers
                .authorize(Some(&vault), location, false)?
                .context(ENDED)
        })
    })
    .await
}
#[tauri::command]
pub async fn release_sudo(app: AppHandle, token: String) -> Reply<()> {
    blocking(move || {
        app.state::<Browsers>().release(&token);
        Ok(())
    })
    .await
}

#[test]
fn only_sftp_denials_can_offer_elevation() {
    for code in [
        ssh2::ErrorCode::SFTP(3),
        ssh2::ErrorCode::SFTP(2),
        ssh2::ErrorCode::Session(-18),
    ] {
        assert_eq!(
            denied(&ssh2::Error::from_errno(code).into()),
            code == ssh2::ErrorCode::SFTP(3)
        );
    }
    assert!(!denied(&anyhow::anyhow!("Permission denied")));
    assert!(Sessions::default().claim("unknown", false).is_err());
}

#[cfg(unix)]
#[test]
#[ignore = "requires the disposable sudo fixture, restricted directory and verified host key"]
fn sudo_fixture() -> Result<()> {
    use crate::store::{Auth, Vault};
    use std::{env, fs};
    let host = Host {
        id: uuid::Uuid::new_v4().to_string(),
        address: "127.0.0.1".into(),
        username: env::var("TAMIOX_FILE_USER")?,
        port: env::var("TAMIOX_FILE_PORT")?.parse()?,
        auth: Auth::Key,
        ..Default::default()
    };
    ensure!(host.port > 1024 && host.username == "demo", "Fixture only");
    let mut vault = Vault::default();
    vault
        .catalog
        .known
        .insert(host.endpoint(), env::var("TAMIOX_FILE_PIN")?);
    vault.credentials.insert(
        host.id.clone(),
        Credential {
            value: fs::read_to_string(env::var("TAMIOX_FILE_KEY")?)?,
            passphrase: String::new(),
        },
    );
    vault.catalog.hosts.push(host.clone());
    let pool = Browsers::default();
    let mut loc: Location = serde_json::from_value(
        serde_json::json!({"host":host.id,"path":"/srv/limited","binding":{
          "host":host.id,"endpoint":host.endpoint(),"username":host.username,"fingerprint":vault.catalog.known[&host.endpoint()]
        }}),
    )?;
    let original = pool.authorize(Some(&vault), &loc, true)?.unwrap();
    let identity = original.login.session_identity();
    let (regular, user) = original.connect()?;
    loc.binding = Some(pool.bind(&host, &vault.catalog, &loc, &user)?);
    let ordinary = Pane::remote(regular, &loc.path, "")?;
    assert!(denied(
        &ordinary
            .listing()
            .err()
            .context("Directory should be protected")?
    ));
    let offer = || {
        let error = pool.offer_sudo(&loc, loc.binding.clone().unwrap(), identity);
        error.to_string().split_once('\n').unwrap().1.to_owned()
    };
    let get = |location: &Location| {
        pool.authorize(Some(&vault), location, false)?
            .context(ENDED)
    };
    let canceled = offer();
    pool.release(&canceled);
    assert!(open(&pool, &canceled, None, get).is_err());
    let token = offer();
    assert!(open(&pool, &token, Some(Zeroizing::new("premature".into())), get).is_err());
    let mut listing = open(&pool, &token, None, get)?;
    let password = env::var_os("TAMIOX_SUDO_PROOF");
    assert_eq!(listing.is_none(), password.is_some());
    if let Some(path) = password {
        let wrong = offer();
        assert!(open(&pool, &wrong, None, get)?.is_none());
        assert_eq!(
            open(
                &pool,
                &wrong,
                Some(Zeroizing::new(uuid::Uuid::new_v4().to_string())),
                get
            )
            .err()
            .context("Wrong password accepted")?
            .to_string(),
            FAILED
        );
        assert!(open(&pool, &wrong, None, get).is_err());
        let mut secret = Zeroizing::new(fs::read_to_string(path)?);
        while secret.ends_with('\n') {
            secret.pop();
        }
        listing = open(&pool, &token, Some(secret), get)?;
    }
    assert!(listing.is_some());
    assert!(open(&pool, &token, None, get).is_err());
    let mut elevated = loc.clone();
    elevated.sudo = Some(token.clone());
    let mut other = elevated.clone();
    other.host = Some("elsewhere".into());
    assert!(pool.elevated(&other, identity).is_err());
    assert!(pool.elevated(&elevated, [0; 32]).is_err());
    assert!(pool.elevated(&loc, identity)?.is_none());
    let s = pool.elevated(&elevated, identity)?.unwrap();
    let pane = Pane::remote(s.clone(), &loc.path, "")?;
    let folder = pane.path.join(uuid::Uuid::new_v4().to_string());
    pane.mkdir(&folder)?;
    let file = folder.join("sample 中文 $' file");
    let target = folder.join("renamed");
    let mut out = s.open_mode(
        &file,
        ssh2::OpenFlags::WRITE | ssh2::OpenFlags::EXCLUSIVE,
        0o600,
        ssh2::OpenType::File,
    )?;
    let data = vec![77; 75000];
    out.write_all(&data)?;
    out.close()?;
    assert_eq!(pane.entry(&file)?.size, 75000);
    pane.rename(&file, &target)?;
    let mut input = s.open(&target)?;
    assert_eq!(input.stat()?.size, Some(75000));
    let mut copy = Vec::new();
    input.read_to_end(&mut copy)?;
    ensure!(copy == data);
    input.close()?;
    assert_eq!(pane.contents(&folder, true)?.len(), 1);
    pane.remove_tree(&folder, 0)?;
    assert!(ordinary.listing().is_err());
    assert!(pool.0.lock().unwrap().idle.is_empty());
    pool.disconnect(Some("elsewhere"));
    pool.check(&elevated)?;
    if env::var_os("TAMIOX_SUDO_PROOF").is_some() {
        pool.release(&token);
    } else {
        pool.disconnect(Some(&host.id));
    }
    assert!(pool.check(&elevated).is_err());
    assert!(pane.listing().is_err());
    assert!(ordinary.listing().is_err());
    Ok(())
}
