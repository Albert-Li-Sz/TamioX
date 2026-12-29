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

#[derive(Clone, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "lowercase")]
pub enum Event {
    Data(String),
    Status(String),
    Progress(u64),
    Ready,
    End(String),
}
pub enum Input {
    Data(Vec<u8>),
    Size(u16, u16),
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
pub fn monitor(login: Login, rx: &Receiver<Input>, events: &Channel<Event>) -> Result<()> {
    let session = login.connect()?;
    loop {
        let reading = ssh::exec(&session, ssh::METRICS)?;
        events.send(Event::Status(reading))?;
        if !matches!(
            rx.recv_timeout(Duration::from_secs(4)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
    }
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
    let pair = native_pty_system().openpty(size(cols, rows))?;
    let mut cmd = CommandBuilder::new_default_prog();
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.cwd(home);
    let mut child = pair.slave.spawn_command(cmd)?;
    drop(pair.slave);
    let mut writer = pair.master.take_writer()?;
    let mut reader = pair.master.try_clone_reader()?;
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
    let result = (|| -> Result<()> {
        events.send(Event::Ready)?;
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Input::Data(bytes)) => {
                    writer.write_all(&bytes)?;
                    writer.flush()?;
                }
                Ok(Input::Size(c, r)) => pair.master.resize(size(c, r))?,
                Ok(Input::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if child.try_wait()?.is_some() || read.is_finished() {
                break;
            }
        }
        Ok(())
    })();
    if child.try_wait()?.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    drop(writer);
    drop(pair.master);
    let _ = read.join();
    result
}

pub fn remote(
    login: Login,
    startup: String,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let session = login.connect()?;
    let mut channel = session.channel_session()?;
    channel.request_pty(
        "xterm-256color",
        None,
        Some((cols.into(), rows.into(), 0, 0)),
    )?;
    channel.shell()?;
    if !startup.is_empty() {
        writeln!(channel, "{startup}")?;
    }
    session.set_blocking(false);
    let mut buf = [0; 16384];
    let mut queue = VecDeque::<Vec<u8>>::new();
    let mut resize = None;
    let mut offset = 0;
    let mut keepalive = Instant::now();
    events.send(Event::Ready)?;
    loop {
        for msg in rx.try_iter() {
            match msg {
                Input::Stop => return Ok(()),
                Input::Data(bytes) if !bytes.is_empty() => queue.push_back(bytes),
                Input::Size(c, r) => resize = Some((c, r)),
                _ => {}
            }
        }
        if let Some((c, r)) = resize {
            match channel.request_pty_size(c.into(), r.into(), None, None) {
                Ok(()) => resize = None,
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(bytes) = queue.front() {
            match channel.write(&bytes[offset..]) {
                Ok(n) => {
                    offset += n;
                    if offset == bytes.len() {
                        queue.pop_front();
                        offset = 0;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        if keepalive.elapsed() > Duration::from_secs(25) {
            let _ = session.keepalive_send();
            keepalive = Instant::now();
        }
        match channel.read(&mut buf) {
            Ok(0) if channel.eof() => return Ok(()),
            Ok(0) => {}
            Ok(n) => {
                events.send(Event::Data(STANDARD.encode(&buf[..n])))?;
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        thread::sleep(Duration::from_millis(8));
    }
}
