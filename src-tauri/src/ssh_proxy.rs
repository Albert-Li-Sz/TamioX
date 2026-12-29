//! The SSH session owns the proxy transport. Failed handshakes and the last
//! channel closing must both tear down the command and its descendants.
use crate::store::Host;
use anyhow::{bail, ensure, Context, Result};
use std::process::{Child, Command, Stdio};

pub(super) fn expand(host: &Host) -> Result<String> {
    // %h may occur inside quotes or next to an option. Only allow characters
    // that keep their meaning in both POSIX shell and Windows cmd arguments.
    ensure!(
        !host.address.is_empty()
            && !host.address.starts_with('-')
            && host
                .address
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
            && host.port != 0,
        "Check the proxy destination address and port."
    );
    ensure!(
        !host.proxy.trim().is_empty()
            && host.proxy.len() <= 32768
            && !host.proxy.contains("PRIVATE KEY-----")
            && !host.proxy.contains(['\0', '\n', '\r']),
        "Enter a single-line proxy command."
    );
    let mut chars = host.proxy.chars();
    let mut result = String::with_capacity(host.proxy.len());
    while let Some(ch) = chars.next() {
        if ch != '%' {
            result.push(ch);
            continue;
        }
        match chars.next() {
            Some('h') => result.push_str(&host.address),
            Some('p') => result.push_str(&host.port.to_string()),
            Some('%') => result.push('%'),
            _ => bail!("Only %h, %p and %% are supported in proxy commands."),
        }
    }
    Ok(result)
}

pub(super) fn open(host: &Host) -> Result<platform::Proxy> {
    if let Some(route) = host.proxy.strip_prefix("tamiox-ssh-jump ") {
        #[cfg(windows)]
        {
            let (child, dir) = crate::openssh::windows_route(route, &host.address, host.port)?;
            return platform::spawn_child(child, Some(dir))
                .context("Could not start the proxy command.");
        }
        #[cfg(unix)]
        {
            let _ = route;
            bail!("Import this Windows jump route again on this device.");
        }
    }
    platform::spawn(&expand(host)?).context("Could not start the proxy command.")
}

pub(crate) use platform::shutdown_proxies;

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        collections::BTreeSet,
        env,
        net::Shutdown,
        os::unix::{
            io::{AsRawFd, OwnedFd, RawFd},
            net::UnixStream,
            process::CommandExt,
        },
        sync::Mutex,
    };

    static GROUPS: Mutex<Option<BTreeSet<u32>>> = Mutex::new(Some(BTreeSet::new()));

    pub struct Proxy {
        socket: UnixStream,
        child: Child,
    }

    impl AsRawFd for Proxy {
        fn as_raw_fd(&self) -> RawFd {
            self.socket.as_raw_fd()
        }
    }

    #[cfg(test)]
    impl std::os::unix::io::AsFd for Proxy {
        fn as_fd(&self) -> std::os::unix::io::BorrowedFd<'_> {
            self.socket.as_fd()
        }
    }

    fn stop_group(id: u32) {
        // The shell is the leader of a dedicated process group. Its PID is
        // reserved until wait(), so this cannot signal a reused group ID.
        if let Ok(pid) = libc::pid_t::try_from(id) {
            if pid > 1 {
                unsafe { libc::killpg(pid, libc::SIGKILL) };
            }
        }
    }

    pub(crate) fn shutdown_proxies() {
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ids) = groups.take() {
            for id in ids {
                stop_group(id);
            }
        }
    }

    impl Drop for Proxy {
        fn drop(&mut self) {
            let _ = self.socket.shutdown(Shutdown::Both);
            stop_group(self.child.id());
            if let Some(groups) = GROUPS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                groups.remove(&self.child.id());
            }
            let _ = self.child.wait();
        }
    }

    pub(super) fn spawn(command: &str) -> Result<Proxy> {
        // Use a kernel socket pair so no port is exposed and a blocked proxy
        // cannot leave user-space I/O threads behind.
        let (socket, peer) = UnixStream::pair()?;
        let mut shell = Command::new("/bin/sh");
        shell
            .arg("-c")
            .arg(command)
            .process_group(0)
            .stdin(OwnedFd::from(peer.try_clone()?))
            .stdout(OwnedFd::from(peer))
            .stderr(Stdio::null());
        let base = env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        let mut paths = env::split_paths(&base)
            .filter(|p| p.is_absolute())
            .collect::<Vec<_>>();
        paths.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
        if let Some(home) = env::home_dir() {
            paths.push(home.join(".local/bin"));
        }
        shell.env("PATH", env::join_paths(paths)?);
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        let active = groups.as_mut().context("Application is closing.")?;
        let child = shell.spawn()?;
        active.insert(child.id());
        Ok(Proxy { socket, child })
    }

    #[cfg(test)]
    #[test]
    fn the_last_session_handle_stops_and_reaps_the_proxy() -> Result<()> {
        let stream = spawn("exec /bin/sleep 12")?;
        let pid = stream.child.id();
        let mut session = ssh2::Session::new()?;
        session.set_tcp_stream(stream);
        let last = session.clone();
        drop(session);
        assert!(GROUPS.lock().unwrap().as_ref().unwrap().contains(&pid));
        drop(last);
        assert!(!GROUPS.lock().unwrap().as_ref().unwrap().contains(&pid));
        // A stopped but unreaped process would still be returned by waitpid.
        let waited =
            unsafe { libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG) };
        assert_eq!(waited, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) use platform::{process_job, start_child};

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        io,
        mem::size_of,
        net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
        os::windows::{
            io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle, RawSocket},
            process::CommandExt,
        },
        path::PathBuf,
        ptr::null,
        thread,
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
                THREADENTRY32,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Threading::{
                OpenThread, ResumeThread, CREATE_NO_WINDOW, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
            },
        },
    };

    pub struct Proxy {
        socket: TcpStream,
        child: Child,
        job: Option<OwnedHandle>,
        _route: Option<tempfile::TempDir>,
    }

    impl AsRawSocket for Proxy {
        fn as_raw_socket(&self) -> RawSocket {
            self.socket.as_raw_socket()
        }
    }

    // Windows closes the last job handle on process exit.
    pub(crate) fn shutdown_proxies() {}

    impl Drop for Proxy {
        fn drop(&mut self) {
            let _ = self.socket.shutdown(Shutdown::Both);
            drop(self.job.take());
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // Each caller passes a newly created and uniquely owned handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub(crate) fn process_job() -> io::Result<OwnedHandle> {
        let job = owned(unsafe { CreateJobObjectW(null(), null()) })?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let result = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(crate) fn start_child(job: &OwnedHandle, child: &Child) -> io::Result<()> {
        // Spawn suspended to prevent a fast shell from creating descendants
        // outside the job. Only resume a thread that belongs to our child.
        unsafe {
            if AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let snapshot = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut found = Thread32First(snapshot.as_raw_handle(), &mut entry);
            while found != 0 {
                if entry.th32OwnerProcessID == child.id() {
                    let thread = owned(OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID))?;
                    if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
                found = Thread32Next(snapshot.as_raw_handle(), &mut entry);
            }
        }
        Err(io::Error::last_os_error())
    }

    fn socket_pair() -> Result<(TcpStream, TcpStream)> {
        // libssh2 needs a Winsock socket. Accept only our own connection,
        // checking the ephemeral source port before attaching the proxy.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let socket =
            TcpStream::connect_timeout(&listener.local_addr()?, std::time::Duration::from_secs(1))?;
        let (peer, source) = listener.accept()?;
        ensure!(source == socket.local_addr()?, "Unexpected proxy peer.");
        socket.set_nodelay(true)?;
        peer.set_nodelay(true)?;
        Ok((socket, peer))
    }

    pub(super) fn spawn(command: &str) -> Result<Proxy> {
        let system = std::env::var_os("SystemRoot").context("Missing Windows system directory.")?;
        let mut shell = Command::new(PathBuf::from(system).join("System32").join("cmd.exe"));
        shell.raw_arg(format!("/d /s /c \"{command}\""));
        spawn_child(shell, None)
    }

    pub(super) fn spawn_child(
        mut command: Command,
        route: Option<tempfile::TempDir>,
    ) -> Result<Proxy> {
        let (socket, mut peer) = socket_pair()?;
        let mut outgoing = peer.try_clone()?;
        let job = process_job()?;
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let proxy = Proxy {
            socket,
            child,
            job: Some(job),
            _route: route,
        };
        start_child(proxy.job.as_ref().unwrap(), &proxy.child)?;
        thread::Builder::new().spawn(move || {
            let _ = io::copy(&mut outgoing, &mut stdin);
            let _ = outgoing.shutdown(Shutdown::Read);
        })?;
        thread::Builder::new().spawn(move || {
            let _ = io::copy(&mut stdout, &mut peer);
            let _ = peer.shutdown(Shutdown::Write);
        })?;
        Ok(proxy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(command: &str) -> Host {
        Host {
            address: "example.test".into(),
            port: 2200,
            proxy: command.into(),
            ..Default::default()
        }
    }

    #[test]
    fn tokens_are_expanded_in_one_pass() {
        assert_eq!(
            expand(&host("ssh -W '%h:%p' %%h %%p %%")).unwrap(),
            "ssh -W 'example.test:2200' %h %p %"
        );
        for command in ["", "abc\ndef", "cmd\r", "abc\0", "%", "%n", "%r"] {
            assert!(expand(&host(command)).is_err());
        }
    }

    #[test]
    fn rejects_shell_syntax_and_options_in_host_substitutions() {
        let mut server = host("nc %h %p");
        for address in ["", "a&b", "a b", "x'abc", "x\ny", "-V", "$(date)", "%PATH%"] {
            server.address = address.to_string();
            assert!(expand(&server).is_err());
        }
        server.address = "::1".into();
        assert_eq!(expand(&server).unwrap(), "nc ::1 2200");
    }

    #[cfg(unix)]
    #[test]
    fn proxy_round_trip_uses_a_private_socket() -> Result<()> {
        use std::{
            io::{Read, Write},
            os::unix::{io::AsFd, net::UnixStream},
            time::Duration,
        };
        let proxy = open(&host("/bin/cat"))?;
        let mut stream = UnixStream::from(proxy.as_fd().try_clone_to_owned()?);
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.write_all(b"test\0data")?;
        let mut response = [0; 9];
        stream.read_exact(&mut response)?;
        assert_eq!(&response, b"test\0data");
        Ok(())
    }
}
