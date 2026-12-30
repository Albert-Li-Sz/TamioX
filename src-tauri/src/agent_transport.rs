//! Only the desktop owns the vault. The stdio helper and desktop verify
//! each other's OS identity before exchanging any client data.
use super::{changed, protocol, Agent, Origin, Settings};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
    task::JoinSet,
};

#[cfg(windows)]
#[path = "agent_windows.rs"]
mod platform;

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use tokio::net::{UnixListener, UnixStream};

    pub(super) fn directory(base: PathBuf) -> Result<PathBuf> {
        // sockaddr_un has room for only 104 bytes on macOS. A long home
        // folder must not make two applications share a truncated address.
        let directory = if base.as_os_str().len() > 96 {
            let name = digest(base.as_os_str().as_encoded_bytes());
            Path::new("/tmp").join(format!("tamiox-{}-{}", uid(), &name[..24]))
        } else {
            base
        };
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)?;
        let info = fs::symlink_metadata(&directory)?;
        ensure!(
            info.is_dir() && info.uid() == uid() && info.mode() & 0o077 == 0,
            "MCP requires a private directory"
        );
        Ok(directory)
    }

    fn uid() -> u32 {
        // SAFETY: geteuid has no arguments or preconditions.
        unsafe { libc::geteuid() }
    }

    pub(super) struct Listener(UnixListener, PathBuf);
    impl Listener {
        pub(super) fn bind(dir: &Path) -> Result<Self> {
            let path = dir.join("mcp");
            // The owner lock is held for the whole lifetime of this listener.
            // Only a socket left over from a previous process may be removed.
            if let Ok(info) = fs::symlink_metadata(&path) {
                ensure!(info.file_type().is_socket() && info.uid() == uid());
                fs::remove_file(&path)?;
            }
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            Ok(Self(listener, path))
        }

        pub(super) async fn accept(&mut self) -> Result<Option<(UnixStream, u32)>> {
            let (stream, _) = self.0.accept().await?;
            Ok(peer(&stream).ok().map(|pid| (stream, pid)))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.1);
        }
    }

    fn peer(stream: &UnixStream) -> Result<u32> {
        let cred = stream.peer_cred()?;
        ensure!(cred.uid() == uid(), "Unexpected MCP user");
        Ok(cred
            .pid()
            .filter(|id| *id > 0)
            .context("Missing MCP peer")? as u32)
    }

    pub(super) async fn connect(dir: &Path) -> Result<UnixStream> {
        let stream = UnixStream::connect(dir.join("mcp")).await?;
        verify_helper(peer(&stream)?)?;
        Ok(stream)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn image(pid: u32) -> Result<PathBuf> {
        Ok(fs::read_link(format!("/proc/{pid}/exe"))?)
    }
    #[cfg(target_os = "linux")]
    pub(super) fn parent(pid: u32) -> Result<u32> {
        let stat = fs::read(format!("/proc/{pid}/stat"))?;
        // The process name in parentheses can contain spaces and ')' itself.
        let end = stat
            .iter()
            .rposition(|c| *c == b')')
            .context("Missing process")?;
        let fields = std::str::from_utf8(&stat[end + 1..])?;
        Ok(fields
            .split_whitespace()
            .nth(1)
            .context("Missing parent")?
            .parse()?)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn image(pid: u32) -> Result<PathBuf> {
        use std::os::unix::ffi::OsStringExt;
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is writable for the supplied length.
        let n =
            unsafe { libc::proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
        ensure!(n > 0, "Missing process image");
        path.truncate(n as usize);
        Ok(PathBuf::from(std::ffi::OsString::from_vec(path)))
    }
    #[cfg(target_os = "macos")]
    pub(super) fn parent(pid: u32) -> Result<u32> {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: the fixed-size output is read only on complete success.
        unsafe {
            ensure!(
                libc::proc_pidinfo(
                    pid as i32,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    size
                ) == size
            );
            Ok(info.assume_init().pbi_ppid)
        }
    }

    pub(super) fn hostname() -> Option<String> {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is writable for the specified length.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
            return None;
        }
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf8_lossy(&buf[..n]).into_owned())
    }
}

pub(super) fn device() -> String {
    platform::hostname()
        .map(|s| s.trim_end_matches(".local").to_string())
        .filter(|s| !s.is_empty() && super::label(s))
        .unwrap_or_else(|| env::consts::OS.to_string())
}

fn digest(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(data))
}

fn fingerprint(path: &Path) -> Result<String> {
    ensure!(fs::metadata(path)?.is_file());
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    ensure!(file.metadata()?.is_file());
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(URL_SAFE_NO_PAD.encode(hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

fn verify_helper(pid: u32) -> Result<()> {
    let image = platform::image(pid)?;
    let current = env::current_exe()?;
    if image.canonicalize()? != current.canonicalize()? {
        // Two launches of the same Linux AppImage have different mount paths.
        // A different binary with the same filename must never be accepted.
        ensure!(
            fs::metadata(&image)?.len() == fs::metadata(&current)?.len()
                && fingerprint(&image)? == fingerprint(&current)?,
            "Unexpected MCP executable"
        );
    }
    Ok(())
}

// A staged Windows updater must be a copy of its actual parent's image.
// Reuse the same account and binary checks as the desktop transport.
#[cfg(windows)]
pub(crate) fn verified_parent(pid: u32) -> Result<PathBuf> {
    ensure!(pid > 1 && platform::parent(std::process::id())? == pid);
    verify_helper(pid)?;
    Ok(platform::image(pid)?.canonicalize()?)
}

fn origin(pid: u32) -> Result<Origin> {
    verify_helper(pid)?;
    let Some(path) = platform::parent(pid)
        .ok()
        .filter(|p| *p > 1)
        .and_then(|p| platform::image(p).ok())
        .and_then(|p| p.canonicalize().ok())
    else {
        return Ok(Origin::default());
    };
    let Some(source) = path.to_str().filter(|s| super::label(s)) else {
        return Ok(Origin::default());
    };
    // Generic interpreters cannot provide a binary fingerprint for the script
    // that launched them. They still receive an explicit, path-scoped grant so
    // the user can choose once, one hour or permanent access. A later client
    // version with a real executable fingerprint supersedes this weaker grant.
    let fingerprint = grant_fingerprint(&path, source);
    Ok(Origin {
        source: display_path(source),
        fingerprint,
    })
}

fn reusable(path: &Path) -> bool {
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    !name.is_empty()
        && !matches!(
            name.as_str(),
            "sh" | "dash"
                | "bash"
                | "zsh"
                | "ksh"
                | "tcsh"
                | "fish"
                | "busybox"
                | "cmd"
                | "powershell"
                | "pwsh"
                | "wscript"
                | "cscript"
                | "osascript"
                | "node"
                | "nodejs"
                | "bun"
                | "deno"
                | "ruby"
                | "perl"
                | "php"
                | "java"
                | "javaw"
                | "dotnet"
                | "lua"
                | "rscript"
                | "env"
                | "launchd"
                | "systemd"
                | "explorer"
                | "init"
        )
        && !name.starts_with("python")
}

fn grant_fingerprint(path: &Path, source: &str) -> Option<String> {
    if reusable(path) {
        fingerprint(path).ok()
    } else {
        Some(format!("path:{}", digest(source.as_bytes())))
    }
}

fn display_path(path: &str) -> String {
    #[cfg(windows)]
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return format!(r"\\{unc}");
        }
        return rest.to_owned();
    }
    path.to_owned()
}

fn program() -> Result<PathBuf> {
    let path = env::current_exe()?;
    #[cfg(target_os = "linux")]
    if let (Some(mount), Some(image)) = (env::var_os("APPDIR"), env::var_os("APPIMAGE")) {
        let image = PathBuf::from(image);
        if image.is_absolute() && image.is_file() && path.starts_with(mount) {
            return Ok(image);
        }
    }
    Ok(path)
}

pub(super) fn executable() -> String {
    program()
        .ok()
        .and_then(|p| p.to_str().filter(|s| super::label(s)).map(display_path))
        .unwrap_or_default()
}

fn directory(identifier: &str) -> Result<PathBuf> {
    let base = dirs::data_local_dir().context("Missing application directory")?;
    platform::directory(base.join(identifier).join("mcp"))
}

fn lock(dir: &Path, name: &str) -> Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(dir.join(name))?;
    ensure!(file.metadata()?.is_file());
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

fn launch() -> Result<()> {
    let mut command = Command::new(program()?);
    command
        .arg("--mcp-host")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()?;
    Ok(())
}

async fn bridge(identifier: &str) -> Result<()> {
    let dir = directory(identifier)?;
    let mut starting = None;
    let mut attempts = 0;
    let stream = loop {
        if let Ok(stream) = platform::connect(&dir).await {
            break stream;
        }
        ensure!(!dir.join("disabled").exists(), "MCP disabled");
        ensure!(attempts < 150, "MCP unavailable");
        if starting.is_none() {
            if let Some(guard) = lock(&dir, "launch")? {
                // Recheck while holding the launch lock. The server keeps
                // its own lock even when the user stops the listener.
                let free = lock(&dir, "host")?.is_some();
                if free {
                    launch()?;
                }
                starting = Some(guard);
            }
        }
        attempts += 1;
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    drop(starting);
    let (mut input, mut output) = tokio::io::split(stream);
    let send = async {
        tokio::io::copy(&mut tokio::io::stdin(), &mut output).await?;
        // Named pipes have no half-close. A reserved delimiter distinguishes
        // a completed batch on stdin from a crash of the forwarding process.
        output.write_all(b"\n\0\n").await?;
        output.flush().await?;
        std::future::pending::<io::Result<()>>().await
    };
    let receive = async {
        let mut stdout = tokio::io::stdout();
        let mut buf = [0u8; 16384];
        loop {
            let n = input.read(&mut buf).await?;
            if n == 0 {
                return io::Result::Ok(());
            }
            stdout.write_all(&buf[..n]).await?;
            stdout.flush().await?;
        }
    };
    tokio::select! {
        sent = send => sent?,
        received = receive => received?,
    }
    Ok(())
}

pub fn stdio(identifier: &str) -> bool {
    if !env::args_os().skip(1).any(|arg| arg == "--mcp") {
        return false;
    }
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map(|runtime| {
            let result = runtime.block_on(bridge(identifier));
            // The stdin reader can still be blocked after the server shuts down.
            runtime.shutdown_background();
            result
        });
    match result {
        Ok(Ok(())) => return true,
        Ok(Err(err)) if err.to_string() == "MCP disabled" => {
            eprintln!("TamioX MCP is disabled. Open TamioX and turn it on in Settings → MCP.");
        }
        _ => eprintln!("TamioX MCP is unavailable. Open TamioX and check Settings → MCP."),
    }
    std::process::exit(1);
}

pub fn setup(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if host(&app).await.is_err() {
            let state = app.state::<Agent>();
            let mut live = state.lock();
            live.stop();
            live.error = Some("MCP server unavailable");
            drop(live);
            changed(&app);
        }
    });
}

async fn host(app: &AppHandle) -> Result<()> {
    let dir = directory(&app.config().identifier)?;
    let _owner = lock(&dir, "host")?.context("MCP is already running")?;
    let agent = app.state::<Agent>();
    let mut changes = agent.changed.subscribe();
    let handle = app.clone();
    let settings =
        tokio::task::spawn_blocking(move || Settings::start(crate::store(&handle)?)).await?;
    {
        let mut live = agent.lock();
        if live.settings.is_none() {
            match settings {
                Ok(settings) => live.settings = Some(settings),
                Err(_) => live.error = Some(
                    "Unlock your system keyring to open TamioX. The database was left untouched.",
                ),
            }
        }
    }
    loop {
        let generation = *changes.borrow_and_update();
        let enabled = {
            let live = agent.lock();
            if live.terminating {
                return Ok(());
            }
            live.settings.as_ref().map(|s| s.enabled)
        };
        if enabled == Some(true) {
            let _ = fs::remove_file(dir.join("disabled"));
            let result = serve(&dir, app, generation, changes.clone()).await;
            if result.is_err() {
                let mut live = agent.lock();
                if live.generation == generation {
                    live.stop();
                    live.error = Some("MCP server unavailable");
                }
                drop(live);
                changed(app);
            }
        } else {
            // This marker only suppresses unnecessary background launches.
            // Authorization always comes from the encrypted local settings.
            if enabled == Some(false) {
                let _ = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(dir.join("disabled"));
            }
            changed(app);
        }
        if changes.changed().await.is_err() {
            return Ok(());
        }
    }
}

async fn serve(
    dir: &Path,
    app: &AppHandle,
    generation: u64,
    mut stop: watch::Receiver<u64>,
) -> Result<()> {
    let mut listener = tokio::select! {
        biased;
        _ = stop.changed() => return Ok(()),
        listener = bind(dir) => listener?,
    };
    {
        let state = app.state::<Agent>();
        let mut live = state.lock();
        if live.generation != generation || !live.enabled() {
            return Ok(());
        }
        live.running = true;
        live.error = None;
    }
    changed(app);
    let mut clients = JoinSet::new();
    // Expiry must also appear in the audit when no client is connected.
    // Grant::active checks the actual deadline on every use independently.
    let mut expiry = tokio::time::interval(Duration::from_secs(10));
    expiry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result = loop {
        let accepted = tokio::select! {
            biased;
            _ = stop.changed() => break Ok(()),
            _ = expiry.tick() => {
                let handle = app.clone();
                tokio::task::spawn_blocking(move || {
                    if let Ok(db) = crate::store(&handle) {
                        let updated = handle.state::<Agent>().lock().expire(db);
                        if matches!(updated, Ok(true)) {
                            changed(&handle);
                        }
                    }
                });
                continue;
            }
            _ = clients.join_next(), if !clients.is_empty() => continue,
            accepted = listener.accept() => accepted,
        };
        let (stream, pid) = match accepted {
            Ok(Some(accepted)) => accepted,
            Ok(None) => continue,
            Err(err)
                if err
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::Interrupted) =>
            {
                continue
            }
            Err(err) => break Err(err),
        };
        if clients.len() >= 32 {
            continue;
        }
        let app = app.clone();
        clients.spawn(async move {
            let handle = app.clone();
            let verified = tokio::task::spawn_blocking(move || -> Result<Origin> {
                let source = origin(pid)?;
                let agent = handle.state::<Agent>();
                let mut live = agent.lock();
                ensure!(live.serving(generation), "MCP unavailable");
                let updated = live.observe_origin(crate::store(&handle)?, &source);
                drop(live);
                if !matches!(updated, Ok(false)) {
                    changed(&handle);
                }
                updated?;
                Ok(source)
            })
            .await;
            if let Ok(Ok(source)) = verified {
                let _ = protocol::serve(stream, app, generation, source).await;
            }
        });
    };
    // A subsequent Windows listener must be the first instance of its pipe.
    // Wait for the previous sessions to release their handles before rebinding.
    drop(listener);
    clients.shutdown().await;
    result
}

async fn bind(dir: &Path) -> Result<platform::Listener> {
    #[cfg(windows)]
    for _ in 0..20 {
        match platform::Listener::bind(dir) {
            // Windows may still be completing cancellation of overlapped I/O.
            // Retain the exclusive host lock and the first-instance requirement.
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::PermissionDenied) =>
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            result => return result,
        }
    }
    platform::Listener::bind(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_programs_use_path_scoped_grants() {
        for path in [
            "bash",
            "cmd.exe",
            "node",
            "Python3.13",
            "powershell.exe",
            "env",
        ] {
            assert!(!reusable(Path::new(path)));
            let fingerprint = grant_fingerprint(Path::new(path), &format!("/usr/bin/{path}"));
            assert!(fingerprint.is_some());
            assert!(fingerprint.unwrap().starts_with("path:"));
        }
        assert!(reusable(Path::new("client.exe")));
    }

    #[test]
    fn operating_system_identifies_the_process_and_its_parent() -> Result<()> {
        let pid = std::process::id();
        verify_helper(pid)?;
        assert!(platform::parent(pid)? > 0);
        Ok(())
    }

    #[test]
    fn only_one_listener_can_own_the_private_directory() -> Result<()> {
        let path = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = platform::directory(path)?;
        let guard = lock(&dir, "host")?.unwrap();
        assert!(lock(&dir, "host")?.is_none());
        drop(guard);
        assert!(lock(&dir, "host")?.is_some());
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn private_transport_verifies_both_processes_before_exchanging_data() -> Result<()> {
        let path = env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = platform::directory(path)?;
        let mut listener = bind(&dir).await?;
        #[cfg(windows)]
        assert!(platform::Listener::bind(&dir).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
            assert_eq!(
                fs::metadata(dir.join("mcp"))?.permissions().mode() & 0o777,
                0o600
            );
        }
        let round_trip = async {
            let client = async {
                let mut stream = platform::connect(&dir).await?;
                stream.write_all(b"ping").await?;
                let mut reply = [0u8; 4];
                stream.read_exact(&mut reply).await?;
                ensure!(&reply == b"pong");
                Ok::<_, anyhow::Error>(())
            };
            let server = async {
                let (mut stream, pid) = listener.accept().await?.context("Missing peer")?;
                ensure!(pid == std::process::id());
                verify_helper(pid)?;
                let mut payload = [0u8; 4];
                stream.read_exact(&mut payload).await?;
                ensure!(&payload == b"ping");
                stream.write_all(b"pong").await?;
                Ok::<_, anyhow::Error>(())
            };
            tokio::try_join!(server, client)
        };
        tokio::time::timeout(Duration::from_secs(5), round_trip).await??;
        drop(listener);
        drop(bind(&dir).await?);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
