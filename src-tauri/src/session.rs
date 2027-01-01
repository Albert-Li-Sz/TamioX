use crate::ssh::{self, Login};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read, Write},
    sync::{
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::ipc::Channel;

mod shell;
pub mod zmodem;

#[derive(Clone, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum Event {
    Data(String),
    Status(String),
    Banner(String),
    Account(String),
    Authentication {
        username: String,
        identity: Option<String>,
    },
    Progress(u64),
    Transfer(zmodem::Notice),
    Ready,
    End(String),
}
pub enum Input {
    Data(Vec<u8>),
    Size(u16, u16),
    Transfer(zmodem::Choice),
    Stop,
}
#[derive(Default, Clone)]
pub struct Jobs(Arc<Mutex<HashMap<String, Sender<Input>>>>);
impl Jobs {
    pub fn start(
        &self,
        id: String,
        events: Channel<Event>,
        run: impl FnOnce(&Receiver<Input>, &Channel<Event>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        {
            let mut jobs = self.0.lock().unwrap();
            ensure!(!jobs.contains_key(&id), "Session already open");
            jobs.insert(id.clone(), tx);
        }
        let jobs = self.clone();
        thread::spawn(move || {
            let end = run(&rx, &events);
            jobs.0.lock().unwrap().remove(&id);
            let _ = events.send(Event::End(
                end.err().map(|e| format!("{e:#}")).unwrap_or_default(),
            ));
        });
        Ok(())
    }
    pub fn send(&self, id: &str, msg: Input) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .context("Session closed")?
            .send(msg)
            .map_err(|_| anyhow::anyhow!("Session closed"))
    }
    pub fn close(&self) {
        for tx in self.0.lock().unwrap().values() {
            let _ = tx.send(Input::Stop);
        }
    }
}
pub fn stopped(rx: &Receiver<Input>) -> bool {
    matches!(
        rx.try_recv(),
        Ok(Input::Stop) | Err(TryRecvError::Disconnected)
    )
}
fn sample_period(seconds: u64) -> Duration {
    Duration::from_secs(match seconds {
        3..=3600 => seconds,
        _ => 3,
    })
}

pub fn monitor(
    login: Login,
    interval: u64,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
    cache: &crate::monitor::LiveMetrics,
) -> Result<()> {
    let period = sample_period(interval);
    if stopped(rx) {
        return Ok(());
    }
    let live = cache.watch(&login, period)?;
    let session = cache.connection(&login, None)?;
    events.send(Event::Banner(session.run(|ssh| Ok(ssh::banner(ssh)))?))?;
    drop(login);
    live.stream(&session, None, rx, events)
}
fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols,
        rows,
        pixel_width: 0,
        pixel_height: 0,
    }
}
pub fn local(
    cols: u16,
    rows: u16,
    home: std::path::PathBuf,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let mut cmd = CommandBuilder::new_default_prog();
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.cwd(home);
    local_pty(cmd, size(cols, rows), rx, events)
}

fn local_pty(
    cmd: CommandBuilder,
    initial: PtySize,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let mut pending = Pending::default();
    if !pending.poll(rx) {
        return Ok(());
    }
    let pair = native_pty_system().openpty(initial)?;
    #[cfg(unix)]
    {
        use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};
        // Duplicates of this descriptor share O_NONBLOCK. A full input
        // buffer or a background job holding the slave open must not keep
        // the terminal alive after its tab closes.
        let raw = pair.master.as_raw_fd().context("Missing PTY descriptor")?;
        // SAFETY: the master owns this descriptor until after this block.
        let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(raw) };
        fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    }
    let mut writer = pair.master.take_writer()?;
    let mut reader = pair.master.try_clone_reader()?;
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    #[cfg(not(unix))]
    let (write_tx, write, read) = {
        // ConPTY uses synchronous pipes. Keep both directions off the
        // control thread so a large paste cannot block cancellation.
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
        let write = thread::spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let output = events.clone();
        let read = thread::spawn(move || {
            let mut buf = [0; 16384];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0
                    || output
                        .send(Event::Data(STANDARD.encode(&buf[..n])))
                        .is_err()
                {
                    break;
                }
            }
        });
        (tx, write, read)
    };
    let result = (|| -> Result<()> {
        events.send(Event::Ready)?;
        #[cfg(unix)]
        let mut buf = [0; 16384];
        #[cfg(unix)]
        let mut draining = None;
        while pending.poll(rx) {
            let exited = child.try_wait()?.is_some();
            if let Some((cols, rows)) = pending.resize.take() {
                pair.master.resize(size(cols, rows))?;
            }
            #[cfg(unix)]
            let wrote = !exited && pending.write(&mut writer)?;
            #[cfg(unix)]
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    events.send(Event::Data(STANDARD.encode(&buf[..n])))?;
                    // Flush the shell's final output, but don't follow a
                    // background process that inherited the PTY indefinitely.
                    if !exited
                        || draining.get_or_insert_with(Instant::now).elapsed()
                            < Duration::from_millis(100)
                    {
                        continue;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
            #[cfg(not(unix))]
            let wrote = {
                if exited || read.is_finished() || write.is_finished() {
                    break;
                }
                match pending
                    .queue
                    .pop_front()
                    .map(|data| write_tx.try_send(data))
                {
                    Some(Ok(())) => true,
                    Some(Err(mpsc::TrySendError::Full(data))) => {
                        pending.queue.push_front(data);
                        false
                    }
                    Some(Err(mpsc::TrySendError::Disconnected(_))) => break,
                    None => false,
                }
            };
            #[cfg(unix)]
            if exited {
                break;
            }
            if !wrote {
                pending.wait(rx);
            }
        }
        Ok(())
    })();
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
    }
    let _ = child.wait();
    #[cfg(unix)]
    drop(writer);
    #[cfg(not(unix))]
    drop(write_tx);
    drop(pair.master);
    #[cfg(not(unix))]
    {
        let _ = read.join();
        let _ = write.join();
    }
    result
}

pub fn remote_with_options(
    login: Login,
    startup: String,
    directory: Option<String>,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let startup = shell::with_directory(directory.as_deref(), startup)?;
    remote(login, startup, cols, rows, rx, events)
}

pub fn remote(
    login: Login,
    startup: String,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let initial = shell::input(login.host.integration, &startup);
    drop(startup);
    remote_pty(login, Program::Shell(initial), cols, rows, rx, events)
}

#[cfg(test)]
fn remote_exec(
    login: Login,
    command: String,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    remote_pty(login, Program::Exec(command), cols, rows, rx, events)
}

enum Program {
    Shell(Vec<u8>),
    #[cfg(test)]
    Exec(String),
}

#[derive(Default)]
struct Pending {
    queue: VecDeque<Vec<u8>>,
    offset: usize,
    resize: Option<(u16, u16)>,
    starting: bool,
    stopped: bool,
    transferring: bool,
    choice: Option<zmodem::Choice>,
}

impl Pending {
    fn startup(&mut self, bytes: Vec<u8>) {
        self.starting = !bytes.is_empty();
        self.push(bytes);
    }

    fn push(&mut self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.queue.push_back(bytes);
        }
    }

    fn receive(&mut self, input: Input) {
        match input {
            Input::Stop => self.stopped = true,
            Input::Data(bytes) if !self.transferring => self.push(bytes),
            Input::Data(_) => {}
            Input::Transfer(choice) => self.choice = Some(choice),
            Input::Size(cols, rows) => self.resize = Some((cols, rows)),
        }
    }

    // Keep the same upper bound for checking remote output, but wake as
    // soon as the user types, resizes the terminal or closes the session.
    fn wait(&mut self, rx: &Receiver<Input>) {
        match rx.recv_timeout(Duration::from_millis(8)) {
            Ok(input) => self.receive(input),
            Err(mpsc::RecvTimeoutError::Disconnected) => self.stopped = true,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    // A tab may close during a blocking handshake. Check at each stage,
    // retaining keystrokes and the most recent size until the PTY is open.
    fn poll(&mut self, rx: &Receiver<Input>) -> bool {
        while !self.stopped {
            match rx.try_recv() {
                Ok(input) => self.receive(input),
                Err(TryRecvError::Disconnected) => self.stopped = true,
                Err(TryRecvError::Empty) => return true,
            }
        }
        false
    }

    fn write(&mut self, writer: &mut impl Write) -> io::Result<bool> {
        let Some(bytes) = self.queue.front() else {
            return Ok(false);
        };
        match writer.write(&bytes[self.offset..]) {
            Ok(n) => {
                self.offset += n;
                if self.offset == bytes.len() {
                    self.queue.pop_front();
                    self.offset = 0;
                    self.starting = false;
                }
                Ok(n > 0)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(e),
        }
    }
}

fn remote_pty(
    login: Login,
    program: Program,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let mut pending = Pending::default();
    let command = match program {
        Program::Shell(initial) => {
            pending.startup(initial);
            None
        }
        #[cfg(test)]
        Program::Exec(command) => Some(command),
    };
    let result = open_remote(login, command, (cols, rows), &mut pending, rx, events);
    finish_remote(result, &mut pending, rx, events)
}

fn open_remote(
    login: Login,
    command: Option<String>,
    initial: (u16, u16),
    pending: &mut Pending,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    if !pending.poll(rx) {
        return Ok(());
    }
    let (session, account) = login.connect_with_progress(None, |username, identity| {
        ensure!(pending.poll(rx), "Session closed");
        events.send(Event::Authentication {
            username: username.to_owned(),
            identity: identity.map(str::to_owned),
        })?;
        Ok(())
    })?;
    drop(login);
    if !pending.poll(rx) {
        return Ok(());
    }
    events.send(Event::Account(account))?;
    events.send(Event::Banner(ssh::banner(&session)))?;
    let mut channel = session.channel_session()?;
    let result = (|| -> Result<()> {
        channel.handle_extended_data(ssh2::ExtendedData::Merge)?;
        let (cols, rows) = remote_grid(pending.resize.take().unwrap_or(initial));
        channel.request_pty(
            "xterm-256color",
            None,
            Some((cols.into(), rows.into(), 0, 0)),
        )?;
        if !pending.poll(rx) {
            return Ok(());
        }
        if let Some(command) = command {
            // The loopback fixture also exercises the SSH exec channel.
            channel.exec(&command)?;
        } else {
            channel.shell()?;
        }
        session.set_blocking(false);
        if !pending.poll(rx) {
            return Ok(());
        }
        pump(&session, &mut channel, pending, rx, events)
    })();
    // libssh2's nonblocking free can return EAGAIN. Give a live peer
    // a bounded chance to acknowledge close before dropping the channel.
    session.set_timeout(250);
    session.set_blocking(true);
    let _ = channel.close();
    let _ = session.disconnect(None, "Session closed", None);
    result
}

fn remote_grid((cols, rows): (u16, u16)) -> (u16, u16) {
    if cols < 8 || rows < 8 {
        (80, 40)
    } else {
        (cols, rows)
    }
}

fn finish_remote(
    result: Result<()>,
    pending: &mut Pending,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    if let Err(ref error) = result {
        if !pending.poll(rx) {
            return Ok(());
        }
        if ssh::retryable(error) {
            let _ = events.send(Event::Status("network-error".into()));
        }
    }
    result
}

// ssh2 converts stream errors to io::Error and discards their numeric code.
// Recover it before any further SSH call can overwrite the session error.
fn stream_error(session: &ssh2::Session, error: io::Error) -> anyhow::Error {
    match ssh2::Error::last_session_error(session) {
        Some(error) => error.into(),
        None => error.into(),
    }
}

fn pump(
    session: &ssh2::Session,
    channel: &mut ssh2::Channel,
    pending: &mut Pending,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let mut buf = [0; 16384];
    let mut keepalive = Instant::now();
    let mut ready = !pending.starting;
    let mut bridge = zmodem::Bridge::default();
    if ready {
        events.send(Event::Ready)?;
    }
    while pending.poll(rx) {
        if channel.eof() {
            break;
        }
        bridge.tick(pending, &mut |event| Ok(events.send(event)?))?;
        if let Some((cols, rows)) = pending.resize {
            match channel.request_pty_size(cols.into(), rows.into(), None, None) {
                Ok(()) => pending.resize = None,
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let wrote = pending
            .write(channel)
            .map_err(|e| stream_error(session, e))?;
        // Wait for the complete shell hook and startup command to reach the
        // channel. Keep draining output while a long write is blocked.
        if !ready && !pending.starting {
            events.send(Event::Ready)?;
            ready = true;
        }
        if keepalive.elapsed() >= Duration::from_secs(25) {
            session.keepalive_send()?;
            keepalive = Instant::now();
        }
        match channel.read(&mut buf) {
            Ok(0) if channel.eof() => break,
            Ok(0) => {}
            Ok(n) => {
                bridge.feed(&buf[..n], pending, &mut |event| Ok(events.send(event)?))?;
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(stream_error(session, e)),
        }
        if !wrote {
            pending.wait(rx);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) use tests::check_loopback;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tauri::ipc::InvokeResponseBody;

    fn collect() -> (Channel<Event>, Receiver<Value>) {
        let (tx, rx) = mpsc::channel();
        let events = Channel::new(move |message| {
            let InvokeResponseBody::Json(json) = message else {
                panic!("Unexpected raw PTY message");
            };
            tx.send(serde_json::from_str(&json).unwrap()).unwrap();
            Ok(())
        });
        (events, rx)
    }

    // Called only by the opt-in SSH fixture after it has verified the host.
    pub(crate) fn check_loopback(login: &Login) {
        if std::env::var("TAMIO_TEST_ZMODEM").as_deref() == Ok("1") {
            check_zmodem(login.clone()).unwrap();
        }
        for exec in [false, true] {
            let mut login = login.clone();
            login.host.integration = true;
            let account = login.host.username.clone();
            let jobs = Jobs::default();
            let (events, output) = collect();
            jobs.start("pty".into(), events, move |rx, events| {
                if exec {
                    remote_exec(login, "printf 'exec%s\\n' ready".into(), 80, 24, rx, events)
                } else {
                    remote_with_options(
                        login,
                        "cd /tmp\n".into(),
                        Some("/".into()),
                        80,
                        24,
                        rx,
                        events,
                    )
                }
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            let next = || {
                output
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|_| {
                        jobs.close();
                        panic!("SSH PTY timed out")
                    })
            };
            let mut authenticated = next();
            while authenticated["type"] == "authentication" {
                authenticated = next();
            }
            assert_eq!(authenticated["type"], "account");
            assert!(authenticated["value"] == account);
            assert_eq!(next()["type"], "banner");
            assert_eq!(next()["type"], "ready");
            if !exec {
                let check = b"printf 'shell%s=<%s>\\n' ready \"$PWD\"\rexit\r";
                jobs.send("pty", Input::Data(check.to_vec())).unwrap();
            }
            let mut bytes = Vec::new();
            loop {
                let event = next();
                if event["type"] == "end" {
                    assert!(event["value"] == "");
                    break;
                }
                assert_eq!(event["type"], "data");
                bytes.extend(STANDARD.decode(event["value"].as_str().unwrap()).unwrap());
            }
            let text = String::from_utf8_lossy(&bytes);
            let expected = if exec { "execready" } else { "shellready=</>" };
            assert_eq!(text.matches(expected).count(), 1);
        }
    }

    // Run both commands in one real interactive shell. A direct pipe cannot
    // catch control bytes left in the PTY or input lost as lrzsz exits.
    fn check_zmodem(login: Login) -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let source = tmp.path().join("data.bin");
        let destination = tmp.path().join("return.bin");
        let bytes = (0..2_097_161).map(|n| n as u8).collect::<Vec<_>>();
        std::fs::write(&source, &bytes)?;
        let jobs = Jobs::default();
        let (events, output) = collect();
        jobs.start("pty".into(), events, move |rx, events| {
            remote(login, String::new(), 100, 30, rx, events)
        })?;
        let mut count = 0;
        let mut text = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let event = output.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
            let value = &event["value"];
            let command = match event["type"].as_str().unwrap() {
                "ready" => "./rz\r",
                "transfer" => match value["phase"].as_str().unwrap() {
                    "choose" => {
                        let upload = value["upload"].as_bool().unwrap();
                        assert_eq!(upload, count == 0);
                        let target = if upload { &source } else { &destination };
                        let choice = serde_json::from_value(
                            serde_json::json!({"token":value["token"],"paths":[target]}),
                        )?;
                        jobs.send("pty", Input::Transfer(choice))?;
                        continue;
                    }
                    "done" => {
                        count += 1;
                        if count == 1 {
                            "./sz data.bin\r"
                        } else {
                            "printf 'resum%s\\n' ed\rexit\r"
                        }
                    }
                    "progress" => continue,
                    _ => anyhow::bail!("Transfer failed"),
                },
                "data" => {
                    text.extend(STANDARD.decode(value.as_str().unwrap())?);
                    continue;
                }
                "end" => break,
                _ => continue,
            };
            jobs.send("pty", Input::Data(command.as_bytes().to_vec()))?;
        }
        assert_eq!(count, 2);
        assert!(std::str::from_utf8(&text)?.contains("resumed"));
        ensure!(
            std::fs::read(destination)? == bytes,
            "File contents changed"
        );
        Ok(())
    }

    #[test]
    fn monitor_accepts_the_refresh_presets_and_has_a_safe_default() {
        for seconds in [3, 4, 5, 7, 10, 15, 30, 60, 3600] {
            assert_eq!(sample_period(seconds).as_secs(), seconds);
        }
        for seconds in [0, 1, 2, 3601, u64::MAX] {
            assert_eq!(sample_period(seconds).as_secs(), 3);
        }
    }

    #[test]
    fn background_shell_grid_falls_back_only_below_eight() {
        assert_eq!(remote_grid((0, 0)), (80, 40));
        assert_eq!(remote_grid((120, 7)), (80, 40));
        assert_eq!(remote_grid((7, 40)), (80, 40));
        assert_eq!(remote_grid((8, 8)), (8, 8));
    }

    #[test]
    fn authentication_progress_contains_labels_only() {
        let (events, output) = collect();
        events
            .send(Event::Authentication {
                username: "alice".into(),
                identity: Some("work".into()),
            })
            .unwrap();
        assert_eq!(
            output.recv().unwrap(),
            serde_json::json!({
                "type": "authentication",
                "value": {"username": "alice", "identity": "work"}
            })
        );
    }

    #[test]
    fn idle_wakeup_keeps_input_order_and_respects_transfer_and_close() {
        let (tx, rx) = mpsc::channel();
        let mut pending = Pending::default();
        tx.send(Input::Data(vec![1])).unwrap();
        tx.send(Input::Data(vec![2])).unwrap();
        pending.wait(&rx);
        assert_eq!(pending.queue.len(), 1);
        assert!(pending.poll(&rx));
        assert_eq!(pending.queue, [vec![1], vec![2]]);
        pending.transferring = true;
        tx.send(Input::Data(vec![3])).unwrap();
        tx.send(Input::Size(90, 33)).unwrap();
        pending.wait(&rx);
        pending.wait(&rx);
        assert_eq!(pending.queue.len(), 2);
        assert_eq!(pending.resize, Some((90, 33)));
        tx.send(Input::Stop).unwrap();
        pending.wait(&rx);
        assert!(!pending.poll(&rx));
        drop(tx);
        let mut disconnected = Pending::default();
        disconnected.wait(&rx);
        assert!(disconnected.stopped);
    }

    #[test]
    fn short_and_blocked_writes_preserve_bytes_and_order() {
        struct ShortWriter(Vec<u8>, bool);
        impl Write for ShortWriter {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if self.0.len() == 1 && !self.1 {
                    self.1 = true;
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                self.0.push(data[0]);
                Ok(1)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut pending = Pending::default();
        pending.startup(b"init\r".to_vec());
        let (tx, rx) = mpsc::channel();
        tx.send(Input::Size(80, 24)).unwrap();
        tx.send(Input::Data(vec![])).unwrap();
        tx.send(Input::Size(115, 35)).unwrap();
        tx.send(Input::Data(vec![0x1b, 0xff])).unwrap();
        assert!(pending.poll(&rx));
        assert_eq!(pending.resize, Some((115, 35)));
        let mut writer = ShortWriter(Vec::new(), false);
        assert!(pending.write(&mut writer).unwrap());
        assert!(pending.starting);
        assert!(!pending.write(&mut writer).unwrap());
        assert!(pending.starting);
        while pending.starting {
            assert!(pending.write(&mut writer).unwrap());
        }
        assert_eq!(writer.0, b"init\r");
        while pending.write(&mut writer).unwrap() {}
        assert_eq!(writer.0, b"init\r\x1b\xff");
        tx.send(Input::Stop).unwrap();
        assert!(!pending.poll(&rx));
        assert!(!pending.poll(&rx));
        drop(tx);
        assert!(!pending.poll(&rx));
    }

    #[test]
    fn network_status_precedes_end_only_for_retriable_failures() {
        for (result, retry) in [
            (Ok(()), false),
            (Err(anyhow::anyhow!("Host key changed")), false),
            (
                Err(ssh2::Error::from_errno(ssh2::ErrorCode::Session(-18)).into()),
                false,
            ),
            (
                Err(ssh2::Error::from_errno(ssh2::ErrorCode::Session(-13)).into()),
                true,
            ),
            (Err(io::Error::from(io::ErrorKind::TimedOut).into()), true),
        ] {
            let jobs = Jobs::default();
            let (events, rx) = collect();
            jobs.start("test".into(), events, move |rx, events| {
                finish_remote(result, &mut Pending::default(), rx, events)
            })
            .unwrap();
            let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if retry {
                assert_eq!(
                    next(),
                    serde_json::json!({"type":"status","value":"network-error"})
                );
            }
            assert_eq!(next()["type"], "end");
            assert!(jobs.send("test", Input::Stop).is_err());
        }
    }

    #[test]
    fn explicit_close_suppresses_an_in_flight_connection_error() {
        let (tx, rx) = mpsc::channel();
        let (events, output) = collect();
        tx.send(Input::Stop).unwrap();
        let failure = Err(io::Error::from(io::ErrorKind::ConnectionReset).into());
        finish_remote(failure, &mut Pending::default(), &rx, &events).unwrap();
        assert!(output.try_recv().is_err());
    }

    #[cfg(unix)]
    fn start_local(cmd: CommandBuilder) -> (Jobs, Receiver<Value>) {
        let jobs = Jobs::default();
        let (events, output) = collect();
        jobs.start("local".into(), events, move |rx, events| {
            local_pty(cmd, size(80, 24), rx, events)
        })
        .unwrap();
        assert_eq!(
            output.recv_timeout(Duration::from_secs(5)).unwrap()["type"],
            "ready"
        );
        (jobs, output)
    }

    #[cfg(unix)]
    fn read_local(output: Receiver<Value>) -> String {
        let mut bytes = Vec::new();
        loop {
            let event = output.recv_timeout(Duration::from_secs(5)).unwrap();
            if event["type"] == "end" {
                assert_eq!(event["value"], "");
                break;
            }
            assert_eq!(event["type"], "data");
            bytes.extend(STANDARD.decode(event["value"].as_str().unwrap()).unwrap());
        }
        String::from_utf8(bytes).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn local_pty_round_trips_resizes_and_reaps_the_shell() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.env_clear();
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.args([
            "-c",
            "read -r line; printf 'reply=%s ' \"$line\"; stty size",
        ]);
        let (jobs, output) = start_local(cmd);
        jobs.send("local", Input::Size(107, 37)).unwrap();
        jobs.send("local", Input::Data(b"data\r".to_vec())).unwrap();
        assert!(read_local(output).contains("reply=data 37 107"));
        assert!(jobs.send("local", Input::Stop).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn closing_a_pty_interrupts_a_paste_into_a_full_input_buffer() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.env_clear();
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.args(["-c", "stty -echo -icanon; printf ready; exec sleep 10"]);
        let (jobs, output) = start_local(cmd);
        let ready = output.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(ready["value"], STANDARD.encode("ready"));
        jobs.send("local", Input::Data(vec![b'x'; 1_000_000]))
            .unwrap();
        thread::sleep(Duration::from_millis(50));
        jobs.close();
        assert!(read_local(output).is_empty());
        assert!(jobs.send("local", Input::Stop).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn interactive_pty_reports_the_selected_directory_and_runs_the_snippet_once() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("quoted '%20");
        std::fs::create_dir(&directory).unwrap();
        let path = directory.to_str().unwrap();
        let mut cmd = CommandBuilder::new("/bin/bash");
        cmd.env_clear();
        cmd.env("HOME", home.path());
        cmd.env("PATH", "/usr/bin:/bin");
        cmd.env("HISTFILE", "/dev/null");
        cmd.env("TERM", "xterm-256color");
        cmd.cwd(home.path());
        cmd.args(["--noprofile", "--norc", "-i"]);
        let (jobs, output) = start_local(cmd);
        let code =
            shell::with_directory(Some(path), "cd /\nprintf 'token%s\\n' 1234\n".into()).unwrap();
        jobs.send("local", Input::Data(shell::input(true, &code)))
            .unwrap();
        let check = b"printf 'final%s=<%s>\\n' path \"$PWD\"\rexit\r";
        jobs.send("local", Input::Data(check.to_vec())).unwrap();
        let text = read_local(output);
        assert_eq!(text.matches("token1234").count(), 1);
        assert!(text.contains(&format!("finalpath=<{path}>")));
        assert!(text.contains(&format!("\x1b]7;file://{}\x07", path.replace('%', "%25"))));
    }
}
