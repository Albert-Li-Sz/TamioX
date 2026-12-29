//! Native OpenSSH resolution is an explicit, one-shot operation. Run on a
//! private copy of the scanned files. Never reopen original Include patterns.
use super::*;
use std::{
    io::{self, Write},
    process::{Child, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

const TRUST: &str = "Review and trust all local SSH configuration files first.";
const FAILED: &str = "OpenSSH could not resolve this server. Check the local configuration.";
const UNAVAILABLE: &str = "The system OpenSSH client is unavailable.";
const STOPPED: &str = "OpenSSH resolution was cancelled or reached the time limit.";
const JUMP: &str =
    "This jump host has settings that cannot be safely frozen. Review the route manually.";
const OUTPUT: usize = 8 * MAX_FILE;

enum Entry {
    Text(Zeroizing<String>),
    Include(usize),
}

#[derive(Default)]
pub(super) struct Snapshot(Vec<Vec<Entry>>);

impl Snapshot {
    pub(super) fn begin(&mut self) {
        self.0.push(Vec::new());
    }

    pub(super) fn push(&mut self, index: usize, line: &str) {
        self.0[index].push(Entry::Text(Zeroizing::new(line.to_owned())));
    }

    pub(super) fn include(&mut self, index: usize, child: usize) {
        self.0[index].push(Entry::Include(child));
    }

    fn write(&self) -> Result<tempfile::TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("tamiox-ssh-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir()?;
        ensure!(local_path(dir.path()), FAILED);
        let path = dir.path().to_str().context(FAILED)?;
        #[cfg(windows)]
        let path = path.replace('\\', "/");
        ensure!(
            !path.contains(['%', '$', '*', '?', '[', ']', '"', '\\']),
            FAILED
        );
        for (index, lines) in self.0.iter().enumerate() {
            let mut output = OpenOptions::new();
            output.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                output.mode(0o600);
            }
            let mut output = io::BufWriter::new(output.open(dir.path().join(index.to_string()))?);
            for line in lines {
                match line {
                    Entry::Text(text) => writeln!(output, "{}", text.as_str())?,
                    Entry::Include(child) => {
                        ensure!(*child > index && *child < self.0.len(), FAILED);
                        writeln!(output, "Include \"{path}/{child}\"")?;
                    }
                }
            }
            output.flush()?;
        }
        Ok(dir)
    }
}

struct Process {
    child: Child,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl Process {
    fn start(mut command: Command) -> io::Result<Self> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("SSH_ASKPASS_REQUIRE", "never");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
            Ok(Self {
                child: command.spawn()?,
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            let job = crate::ssh::process_job()?;
            let process = Self {
                child: command
                    .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
                    .spawn()?,
                job: Some(job),
            };
            crate::ssh::start_child(process.job.as_ref().unwrap(), &process.child)?;
            Ok(process)
        }
    }

    #[cfg(unix)]
    fn exited(&mut self) -> io::Result<bool> {
        // Retain the child's PID until Drop has killed the process group. An
        // exec rule may leave children running after the parent exits.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let code = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id() as libc::id_t,
                &mut info,
                libc::WNOHANG | libc::WEXITED | libc::WNOWAIT,
            )
        };
        if code < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(err);
        }
        if unsafe { info.si_pid() } == 0 {
            return Ok(false);
        }
        if info.si_code != libc::CLD_EXITED || unsafe { info.si_status() } != 0 {
            return Err(io::Error::other(FAILED));
        }
        Ok(true)
    }

    #[cfg(windows)]
    fn exited(&mut self) -> io::Result<bool> {
        match self.child.try_wait()? {
            Some(code) if code.success() => Ok(true),
            Some(_) => Err(io::Error::other(FAILED)),
            None => Ok(false),
        }
    }

    fn collect(mut self, cancelled: &AtomicBool, deadline: Instant) -> Result<Zeroizing<Vec<u8>>> {
        let mut stdout = self.child.stdout.take().context(FAILED)?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let fd = stdout.as_raw_fd();
            let current = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            ensure!(
                current >= 0
                    && unsafe { libc::fcntl(fd, libc::F_SETFL, current | libc::O_NONBLOCK) } >= 0,
                FAILED
            );
        }
        let mut output = Zeroizing::new(Vec::new());
        let mut chunk = Zeroizing::new([0; 16_384]);
        let mut exited = false;
        loop {
            ensure!(
                !cancelled.load(Ordering::Acquire) && Instant::now() < deadline,
                STOPPED
            );
            let read = read_available(&mut stdout, &mut *chunk).map_err(|_| anyhow!(FAILED))?;
            if read != 0 {
                ensure!(output.len() + read <= MAX_FILE, LIMIT);
                output.extend_from_slice(&chunk[..read]);
            } else if exited {
                return Ok(output);
            } else {
                exited = self.exited().map_err(|_| anyhow!(FAILED))?;
                if !exited {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
            if pid > 1 {
                unsafe { libc::killpg(pid, libc::SIGKILL) };
            }
        }
        #[cfg(windows)]
        drop(self.job.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_available(stdout: &mut ChildStdout, buffer: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    {
        use std::{os::windows::io::AsRawHandle, ptr::null_mut};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let mut available = 0;
        let code = unsafe {
            PeekNamedPipe(
                stdout.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        };
        if code == 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::BrokenPipe {
                return Ok(0);
            }
            return Err(error);
        }
        if available == 0 {
            return Ok(0);
        }
    }
    match stdout.read(buffer) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(0)
        }
        result => result,
    }
}

fn system_path() -> Result<PathBuf> {
    #[cfg(unix)]
    let path = PathBuf::from("/usr/bin/ssh");
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
        let mut buffer = [0u16; 32768];
        let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        ensure!(len > 0 && len < buffer.len(), UNAVAILABLE);
        PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]))
            .join("OpenSSH")
            .join("ssh.exe")
    };
    ensure!(local_path(&path), UNAVAILABLE);
    Ok(path)
}

pub(super) fn proxy_binary() -> Result<String> {
    quoted(system_path()?.to_str().context(UNAVAILABLE)?)
}

struct Resolved {
    config: Config,
    jump: Option<String>,
    identity_none: bool,
}

fn parse(output: &[u8]) -> Result<Resolved> {
    let text = std::str::from_utf8(output).map_err(|_| anyhow!(FAILED))?;
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    let mut jump = None;
    let mut identity_none = false;
    for raw in text.lines().filter(|s| !s.is_empty()) {
        let (name, value) = raw.split_once([' ', '\t']).context(FAILED)?;
        let value = value.trim_start();
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "hostname"
            | "user"
            | "port"
            | "proxycommand"
            | "proxyjump"
            | "identityfile"
            | "identityagent"
            | "identitiesonly"
            | "proxyusefdpass"
            | "certificatefile"
            | "pkcs11provider"
            | "securitykeyprovider" => (),
            _ => continue,
        }
        ensure!(
            value.len() <= 32768
                && !value.chars().any(char::is_control)
                && !value.contains("PRIVATE KEY-----"),
            FAILED
        );
        if matches!(name.as_str(), "proxycommand" | "proxyjump")
            && value.eq_ignore_ascii_case("none")
        {
            continue;
        }
        if name == "securitykeyprovider" && value == "$SSH_SK_PROVIDER" {
            continue;
        }
        if name == "identityfile" {
            identity_none |= value.eq_ignore_ascii_case("none");
        } else {
            ensure!(seen.insert(name.clone()), FAILED);
        }
        if name == "proxyjump" {
            jump = Some(value.to_owned());
        } else {
            lines.push(Line::Option(name, value.to_owned()));
        }
    }
    ensure!(
        seen.contains("hostname")
            && seen.contains("user")
            && seen.contains("port")
            && !(jump.is_some() && seen.contains("proxycommand")),
        FAILED
    );
    Ok(Resolved {
        config: Config {
            sources: vec![lines],
            local_user: std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" })
                .unwrap_or_default(),
            final_pass: false,
            resolutions: Cell::new(1024),
        },
        jump,
        identity_none,
    })
}

struct Jump {
    address: String,
    username: String,
    port: u16,
    args: Vec<String>,
}

fn quoted(value: &str) -> Result<String> {
    ensure!(
        !value.chars().any(char::is_control) && !value.contains('%'),
        JUMP
    );
    if value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"._-:/=".contains(&b))
    {
        return Ok(value.into());
    }
    #[cfg(unix)]
    {
        Ok(format!("'{}'", value.replace('\'', "'\\''")))
    }
    #[cfg(windows)]
    {
        ensure!(
            !value.contains(['"', '&', '|', '!', '^', '<', '>', '(', ')'])
                && !value.ends_with('\\'),
            JUMP
        );
        Ok(format!("\"{value}\""))
    }
}

impl Jump {
    fn freeze(alias: &str, resolved: &Resolved) -> Result<Self> {
        let options = resolved.config.resolve(alias);
        let address = options.address(alias);
        let port = options
            .get("port")
            .context(JUMP)?
            .parse::<u16>()
            .map_err(|_| anyhow!(JUMP))?;
        let username = options.get("user").context(JUMP)?.to_owned();
        ensure!(
            safe_address(&address)
                && safe_address(&username)
                && !username.contains(':')
                && port != 0,
            JUMP
        );
        ensure!(
            options.error.is_none()
                && resolved.jump.is_none()
                && !options.enabled("proxycommand")
                && !options.enabled("proxyusefdpass")
                && !options.enabled("certificatefile")
                && !options.enabled("pkcs11provider")
                && (!options.enabled("securitykeyprovider")
                    || options.get("securitykeyprovider") == Some("internal")),
            JUMP
        );
        let mut args = Vec::new();
        let expand = |raw: &str| -> Result<String> {
            let path = identity_hint(
                raw,
                &address,
                alias,
                &username,
                port,
                &resolved.config.local_user,
            )
            .context(JUMP)?;
            ensure!(
                local_path(Path::new(&path)) && !path.contains(['%', '$', '"']),
                JUMP
            );
            Ok(path)
        };
        if resolved.identity_none {
            ensure!(options.files.is_empty(), JUMP);
            args.push("-o IdentityFile=none".into());
        }
        if !options.files.is_empty() {
            // Preserve the whole list even when it resembles the defaults.
            // Dropping some of it could offer keys that the user excluded.
            for file in &options.files {
                let path = expand(file)?;
                ensure!(!path.ends_with("-cert.pub"), JUMP);
                args.push(format!("-i {}", quoted(&path)?));
            }
            // If every explicit -i file has since been removed, OpenSSH
            // should not silently replace the selection with default keys.
            args.push("-o IdentityFile=none".into());
        }
        if options.enabled("identitiesonly") {
            args.push("-o IdentitiesOnly=yes".into());
        }
        if let Some(agent) = options.get("identityagent") {
            match agent {
                "SSH_AUTH_SOCK" | "$SSH_AUTH_SOCK" | "${SSH_AUTH_SOCK}" => {}
                "none" => args.push("-o IdentityAgent=none".into()),
                _ => {
                    let path = expand(agent)?;
                    #[cfg(unix)]
                    let arg = format!("IdentityAgent=\"{path}\"");
                    #[cfg(windows)]
                    let arg = {
                        ensure!(!path.chars().any(char::is_whitespace), JUMP);
                        format!("IdentityAgent={}", path.replace('\\', "/"))
                    };
                    args.push(format!("-o {}", quoted(&arg)?));
                }
            }
        }
        Ok(Self {
            address,
            username,
            port,
            args,
        })
    }

    fn host(&self) -> String {
        if self.address.contains(':') {
            format!("[{}]", self.address)
        } else {
            self.address.clone()
        }
    }
}

fn frozen_command(hops: &[Jump], target: &str) -> Result<String> {
    ensure!(!hops.is_empty() && safe_address(target), JUMP);
    let binary = proxy_binary()?;
    let last = hops.len() - 1;
    let simple = hops[..last].iter().all(|hop| hop.args.is_empty());
    // For non-default intermediate logins, freeze each hop in a nested
    // ProxyCommand. Windows cmd cannot safely re-quote arbitrary nested paths.
    ensure!(simple || cfg!(unix), JUMP);
    let mut proxy = String::new();
    for (index, hop) in hops.iter().enumerate().skip(if simple { last } else { 0 }) {
        let mut command = format!("{binary} -F none -o BatchMode=yes -o StrictHostKeyChecking=yes");
        for arg in &hop.args {
            command.push(' ');
            command.push_str(arg);
        }
        if simple && last > 0 {
            let list = hops[..last]
                .iter()
                .map(|j| format!("{}@{}:{}", j.username, j.host(), j.port))
                .collect::<Vec<_>>()
                .join(",");
            command.push_str(&format!(" -J {}", quoted(&list)?));
        } else if !proxy.is_empty() {
            let arg = quoted(&format!("ProxyCommand={proxy}"))?;
            command.push_str(&format!(" -o {arg}"));
        }
        let forwarding = if let Some(next) = hops.get(index + 1) {
            quoted(&format!("{}:{}", next.host(), next.port))?
        } else if target.contains(':') {
            "\"[%h]:%p\"".to_owned()
        } else {
            "%h:%p".to_owned()
        };
        command.push_str(&format!(
            " -W {forwarding} -l {} -p {} -- {}",
            hop.username, hop.port, hop.address
        ));
        ensure!(valid_proxy(&command, target), JUMP);
        proxy = command;
    }
    Ok(proxy)
}

type Request = (String, Option<String>, Option<String>);
struct Resolver<F> {
    run: F,
    cache: HashMap<Request, Option<Resolved>>,
    deadline: Instant,
    total: usize,
    cancelled: Arc<AtomicBool>,
}

impl<F: FnMut(&Request, Instant) -> Result<Zeroizing<Vec<u8>>>> Resolver<F> {
    fn lookup(&mut self, key: Request) -> Result<&Resolved> {
        ensure!(
            Instant::now() < self.deadline && !self.cancelled.load(Ordering::Acquire),
            STOPPED
        );
        if !self.cache.contains_key(&key) {
            ensure!(self.cache.len() < 1024 && self.total < OUTPUT, LIMIT);
            let parsed = (self.run)(&key, self.deadline).ok().and_then(|bytes| {
                self.total += bytes.len();
                if bytes.len() > MAX_FILE || self.total > OUTPUT {
                    return None;
                }
                parse(&bytes).ok()
            });
            self.cache.insert(key.clone(), parsed);
        }
        self.cache
            .get(&key)
            .and_then(Option::as_ref)
            .context(FAILED)
    }

    fn route(&mut self, value: &str, target: &str) -> Result<(String, bool)> {
        let mut hops = Vec::new();
        for hop in value.split(',') {
            ensure!(hops.len() < 32, JUMP);
            let (alias, user, port) = parse_jump(hop)?;
            let resolved = self.lookup((
                alias.to_owned(),
                user.map(str::to_owned),
                port.map(str::to_owned),
            ))?;
            hops.push(Jump::freeze(alias, resolved)?);
        }
        Ok((
            frozen_command(&hops, target)?,
            hops.iter().any(|jump| !jump.args.is_empty()),
        ))
    }

    fn candidate(
        &mut self,
        previous: &Candidate,
        source: &str,
        vault: &Vault,
    ) -> Result<Candidate> {
        let resolved = self.lookup((previous.alias.clone(), None, None))?;
        let mut item = Candidate::plan(
            &resolved.config,
            previous.alias.clone(),
            previous.location.clone(),
            source,
            vault,
        );
        if let Some(value) = resolved.jump.clone().filter(|_| item.error.is_none()) {
            match self.route(&value, &item.address) {
                Ok((command, needs_review)) => {
                    item.proxy = command;
                    item.jump_credentials = needs_review;
                }
                Err(_) => item.error = Some(JUMP),
            }
        }
        Ok(item)
    }
}

// Only the trust check below can create a resolver request. The pending scan
// loses its copy so repeated IPC calls cannot reuse a previous approval.
pub(crate) struct TrustedScan(Scan);

impl Scan {
    pub(crate) fn take_snapshot(&mut self, trusted: bool) -> Result<TrustedScan> {
        ensure!(
            trusted
                && !self.native
                && !self.source.is_empty()
                && !self.native_files.is_empty()
                && !self.cancelled.load(Ordering::Acquire),
            TRUST
        );
        let snapshot = self.snapshot.take().context(TRUST)?;
        let mut scan = self.clone();
        scan.snapshot = Some(snapshot);
        Ok(TrustedScan(scan))
    }
}

impl TrustedScan {
    pub(crate) fn resolve_native(self, vault: &Vault) -> Result<Scan> {
        let mut scan = self.0;
        ensure!(scan.revision == revision(vault)?, STALE);
        let dir = scan
            .snapshot
            .take()
            .context(TRUST)?
            .write()
            .map_err(|_| anyhow!(FAILED))?;
        let binary = system_path()?;
        ensure!(binary.is_file(), UNAVAILABLE);
        let cancelled = Arc::clone(&scan.cancelled);
        scan.resolve_using(vault, |(alias, user, port), deadline| {
            ensure!(safe_address(alias), FAILED);
            let mut command = Command::new(&binary);
            command.args(["-G", "-F"]).arg(dir.path().join("0"));
            if let Some(user) = user {
                command.arg("-l").arg(user);
            }
            if let Some(port) = port {
                command.arg("-p").arg(port);
            }
            command.arg("--").arg(alias);
            Process::start(command)
                .map_err(|_| anyhow!(FAILED))?
                .collect(
                    &cancelled,
                    deadline.min(Instant::now() + Duration::from_secs(5)),
                )
        })
    }
}

impl Scan {
    fn resolve_using(
        mut self,
        vault: &Vault,
        run: impl FnMut(&Request, Instant) -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Self> {
        let mut resolver = Resolver {
            run,
            cache: HashMap::new(),
            total: 0,
            deadline: Instant::now() + Duration::from_secs(60),
            cancelled: Arc::clone(&self.cancelled),
        };
        self.warnings.remove(MATCH_INFO);
        self.warnings.remove(EXEC_INFO);
        self.warnings.remove(JUMP_INFO);
        self.native = true;
        self.snapshot = None;
        self.token = Uuid::new_v4().to_string();
        let mut size = 0;
        for item in &mut self.hosts {
            match resolver.candidate(item, &self.source, vault) {
                Ok(resolved) => *item = resolved,
                Err(_) => item.error = Some(FAILED),
            }
            ensure!(
                !self.cancelled.load(Ordering::Acquire) && Instant::now() < resolver.deadline,
                STOPPED
            );
            size += serde_json::to_vec(&item)?.len();
            ensure!(resolver.total <= OUTPUT && size <= MAX_TOTAL, LIMIT);
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(dir: &Path, v: &Vault) -> Result<Scan> {
        let path = dir.join("config");
        let child = dir.join("jump.conf");
        fs::write(
            &path,
            "Include jump.conf\nHost final\n User demo\n ProxyJump relay\n",
        )?;
        fs::write(
            &child,
            "Host relay\n HostName relay.test\n User gw\n Port 2222\n",
        )?;
        scan(Some(path), String::new(), vec![child], false, v)
    }

    #[test]
    fn only_explicit_trust_can_resolve_a_frozen_local_snapshot() -> Result<()> {
        let vault = Vault::default();
        let dir = tempfile::tempdir()?;
        let mut inspected = review(dir.path(), &vault)?;
        let mut paste = scan(
            None,
            "Host example\n User demo".into(),
            vec![],
            false,
            &vault,
        )?;
        assert!(paste.take_snapshot(true).is_err());
        assert!(inspected.take_snapshot(false).is_err());
        let pending = inspected.take_snapshot(true)?;
        assert!(inspected.take_snapshot(true).is_err());
        fs::write(dir.path().join("jump.conf"), "Host unexpected\n User new\n")?;
        fs::write(dir.path().join("config"), "Host unrelated\n")?;
        let frozen = pending.0.snapshot.as_ref().unwrap().write()?;
        let root = fs::read_to_string(frozen.path().join("0"))?;
        let child = fs::read_to_string(frozen.path().join("1"))?;
        assert!(root.contains("Host final") && !root.contains("jump.conf"));
        assert!(child.contains("relay.test") && !child.contains("unexpected"));
        assert!(!serde_json::to_string(&pending.0)?.contains("Host final"));
        Ok(())
    }

    #[test]
    fn native_results_are_scoped_and_preserve_jump_login_without_reloading_the_file() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let mut v = Vault::default();
        let mut source = review(dir.path(), &v)?;
        let trusted = source.take_snapshot(true)?;
        let key_path = dir.path().join("test key");
        let mut runs = 0;
        let resolved = trusted.0.resolve_using(&v, |(host,_,_),_| {
            runs += 1;
            let text = match host.as_str() {
                "final" => "hostname final.test\nuser deploy\nport 2300\nproxyjump relay\nsecuritykeyprovider $SSH_SK_PROVIDER\nlocalcommand hidden command\n".to_owned(),
                "relay" => format!("hostname relay.test\nuser gw\nport 2222\nidentityfile {}\nidentityagent none\nidentitiesonly yes\n",key_path.display()),
                _ => bail!(FAILED),
            };
            Ok(Zeroizing::new(text.into_bytes()))
        })?;
        assert_eq!(runs, 2);
        assert!(resolved.native && resolved.token != source.token);
        let server = resolved.hosts.iter().find(|h| h.alias == "final").unwrap();
        assert!(server.error.is_none() && server.jump_credentials);
        let proxy = &server.proxy;
        assert!(proxy.contains(" -F none ") && proxy.contains("test key"));
        assert!(proxy.contains(" -o IdentitiesOnly=yes") && proxy.contains("IdentityAgent=none"));
        assert!(proxy.ends_with("-l gw -p 2222 -- relay.test"));
        assert!(
            !proxy.contains("config")
                && !serde_json::to_string(&resolved)?.contains("hidden command")
        );
        let choose = |approved| {
            let mut selected = Selection::default();
            selected.credential = "pending".into();
            selected.alias = "final".into();
            selected.reviewed = true;
            selected.approve_jump_credentials = approved;
            selected
        };
        assert!(resolved.merge(vec![choose(false)], &mut v).is_err());
        assert!(v.catalog.hosts.is_empty());
        let summary = resolved.merge(vec![choose(true)], &mut v)?;
        assert!(summary.requires_review());
        assert!(!crate::ssh::proxy_permitted(&v, &v.catalog.hosts[0]));
        Ok(())
    }

    #[test]
    fn multi_hop_keys_stay_bound_to_their_own_jump() -> Result<()> {
        let first = Jump {
            address: "relay.test".into(),
            username: "gateway".into(),
            port: 22,
            args: vec!["-i /test/relay".into()],
        };
        let second = Jump {
            address: "2001:db8::2".into(),
            username: "ops".into(),
            port: 2201,
            args: vec!["-o IdentityAgent=none".into()],
        };
        let command = frozen_command(&[first, second], "server.test");
        #[cfg(unix)]
        {
            let command = command?;
            assert!(command.starts_with("/usr/bin/ssh -F none"));
            assert!(command.contains("ProxyCommand=/usr/bin/ssh -F none"));
            assert!(command.contains(" -i /test/relay -W "));
            assert!(command.contains("[2001:db8::2]:2201"));
            assert!(command.ends_with("-W %h:%p -l ops -p 2201 -- 2001:db8::2"));
        }
        #[cfg(windows)]
        assert!(command.is_err());
        assert!(quoted("path%h").is_err());
        assert!(quoted("line\nbreak").is_err());
        assert!(parse_jump("unsafe@-arg").is_err());
        Ok(())
    }

    #[test]
    fn native_errors_and_cancellation_never_fall_back_to_static_routes() -> Result<()> {
        let v = Vault::default();
        let dir = tempfile::tempdir()?;
        let mut source = review(dir.path(), &v)?;
        let trusted = source.take_snapshot(true)?;
        let resolved = trusted.0.resolve_using(&v, |_, _| {
            Ok(Zeroizing::new(b"hostname lost.test\nport 22".to_vec()))
        })?;
        assert!(resolved.hosts.iter().all(|host| host.error == Some(FAILED)));
        let mut source = review(dir.path(), &v)?;
        let trusted = source.take_snapshot(true)?;
        source.cancel();
        assert!(trusted
            .0
            .resolve_using(&v, |_, _| panic!("cancelled before launch"))
            .is_err());
        assert!(parse(
            b"hostname host\nuser alice\nport 22\nproxyjump relay\nproxycommand nc %h %p"
        )
        .is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_resolver_process_is_bounded_and_reaped_on_timeout() -> Result<()> {
        let cancel = AtomicBool::new(false);
        let mut echo = Command::new("/bin/echo");
        echo.arg("synthetic");
        let body =
            Process::start(echo)?.collect(&cancel, Instant::now() + Duration::from_secs(2))?;
        assert_eq!(body.as_slice(), b"synthetic\n");
        let mut wait = Command::new("/bin/sleep");
        wait.arg("5");
        let child = Process::start(wait)?;
        let pid = child.child.id() as libc::pid_t;
        let started = Instant::now();
        assert!(child
            .collect(&cancel, started + Duration::from_millis(40))
            .is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn native_client_reads_only_generated_fixture_after_review() -> Result<()> {
        if !Path::new("/usr/bin/ssh").is_file() {
            return Ok(());
        }
        let v = Vault::default();
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config");
        fs::write(
            &path,
            concat!(
            "Host *\n IdentityAgent none\n IdentityFile none\n CanonicalizeHostname no\n",
            " UserKnownHostsFile /dev/null\n GlobalKnownHostsFile /dev/null\n",
            "Host fixture\n HostName fixture.invalid\n User tester\n Port 2211\n ProxyJump relay\n",
            "Host relay\n HostName relay.invalid\n User demo\n Port 2299\n",
        ),
        )?;
        let mut source = scan(Some(path.clone()), String::new(), vec![], false, &v)?;
        let trusted = source.take_snapshot(true)?;
        fs::remove_file(path)?;
        let resolved = trusted.resolve_native(&v)?;
        let item = &resolved.hosts[0];
        assert!(item.error.is_none(), "{:?}", item.error);
        assert_eq!(item.address, "fixture.invalid");
        assert_eq!(item.port, 2211);
        assert_eq!(item.username, "tester");
        assert!(item.proxy.ends_with("-l demo -p 2299 -- relay.invalid"));
        Ok(())
    }
}
