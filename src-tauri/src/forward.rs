use crate::{
    session::{self, Event, Jobs},
    snapshot, ssh, Reply,
};
use anyhow::{Context, Result};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    thread,
    time::Duration,
};
use tauri::{ipc::Channel, AppHandle, Manager};

#[derive(Default)]
struct Pipe {
    bytes: Vec<u8>,
    offset: usize,
    closed: bool,
}
impl Pipe {
    fn pump(&mut self, src: &mut impl Read, dst: &mut impl Write) -> io::Result<bool> {
        if self.closed {
            return Ok(false);
        }
        if self.bytes.len() == self.offset {
            self.bytes.resize(16384, 0);
            self.offset = 0;
            match src.read(&mut self.bytes) {
                Ok(0) => {
                    self.closed = true;
                    return Ok(false);
                }
                Ok(n) => self.bytes.truncate(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    self.bytes.clear();
                    return Ok(false);
                }
                Err(e) => return Err(e),
            }
        }
        match dst.write(&self.bytes[self.offset..]) {
            Ok(0) => Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                self.offset += n;
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(e),
        }
    }
}
struct Bridge {
    socket: TcpStream,
    channel: ssh2::Channel,
    up: Pipe,
    down: Pipe,
}
impl Bridge {
    fn step(&mut self) -> Result<bool> {
        let mut progress = false;
        if !self.up.closed {
            progress |= self.up.pump(&mut self.socket, &mut self.channel)?;
            if self.up.closed {
                self.channel.send_eof()?;
            }
        }
        if !self.down.closed {
            progress |= self.down.pump(&mut self.channel, &mut self.socket)?;
            if self.down.closed {
                self.socket.shutdown(Shutdown::Write)?;
            }
        }
        Ok(progress)
    }
}

#[tauri::command]
pub fn forward(app: AppHandle, id: String, rule: String, events: Channel<Event>) -> Reply<()> {
    app.state::<Jobs>()
        .inner()
        .clone()
        .start(id, events, move |rx, events| {
            let vault = snapshot(&app)?;
            let f = vault
                .catalog
                .forwards
                .iter()
                .find(|v| v.id == rule)
                .context("Missing port forward")?
                .clone();
            let session = vault.login(&f.host)?.connect()?;
            drop(vault);
            run(session, &f, rx, |_| {
                events.send(Event::Ready)?;
                Ok(())
            })
        })
        .map_err(crate::message)
}

fn run(
    session: ssh2::Session,
    f: &crate::store::Forward,
    rx: &std::sync::mpsc::Receiver<session::Input>,
    ready: impl FnOnce(u16) -> Result<()>,
) -> Result<()> {
    let mut remote = None;
    let mut local = None;
    if f.remote {
        let (listener, port) = session.channel_forward_listen(f.listen, Some("127.0.0.1"), None)?;
        remote = Some(listener);
        ready(port)?;
    } else {
        let listener = TcpListener::bind(("127.0.0.1", f.listen))?;
        listener.set_nonblocking(true)?;
        ready(listener.local_addr()?.port())?;
        local = Some(listener);
    }
    session.set_blocking(false);
    let mut pipes: Vec<Bridge> = Vec::new();
    let mut keepalive = std::time::Instant::now();
    while !session::stopped(rx) {
        if keepalive.elapsed() >= Duration::from_secs(25) {
            session.keepalive_send()?;
            keepalive = std::time::Instant::now();
        }
        let mut active = false;
        let pair = if let Some(listener) = local.as_ref() {
            match listener.accept() {
                Ok((socket, _)) => {
                    session.set_blocking(true);
                    let opened = session.channel_direct_tcpip(&f.destination, f.port, None);
                    session.set_blocking(false);
                    Some((socket, opened?))
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => None,
                Err(e) => return Err(e.into()),
            }
        } else {
            match remote.as_mut().unwrap().accept() {
                Ok(channel) => Some((ssh::tcp(&f.destination, f.port)?, channel)),
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => None,
                Err(e) => return Err(e.into()),
            }
        };
        if let Some((socket, channel)) = pair {
            socket.set_nonblocking(true)?;
            pipes.push(Bridge {
                socket,
                channel,
                up: Pipe::default(),
                down: Pipe::default(),
            });
        }
        pipes.retain_mut(|p| {
            if let Ok(moved) = p.step() {
                active |= moved;
                !(p.up.closed && p.down.closed)
            } else {
                false
            }
        });
        if !active {
            thread::sleep(Duration::from_millis(8));
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn check_loopback(login: &ssh::Login) {
    use std::sync::mpsc;
    const WAIT: Duration = Duration::from_secs(6);
    for remote in [false, true] {
        let destination = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let rule = crate::store::Forward {
            id: String::new(),
            host: String::new(),
            name: String::new(),
            remote,
            listen: 0,
            destination: "127.0.0.1".into(),
            port: destination.local_addr().unwrap().port(),
        };
        let session = login.connect().unwrap();
        let (ready, port) = mpsc::channel();
        let (stop, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            run(session, &rule, &rx, |p| {
                ready.send(p)?;
                Ok(())
            })
        });
        let (accepted, peer) = mpsc::channel();
        thread::spawn(move || {
            let _ = accepted.send(destination.accept().unwrap().0);
        });
        let port = port.recv_timeout(WAIT).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        let mut server = peer.recv_timeout(WAIT).unwrap();
        server.set_read_timeout(Some(WAIT)).unwrap();
        let data = vec![42; 32769];
        client.write_all(&data).unwrap();
        let mut received = vec![0; data.len()];
        server.read_exact(&mut received).unwrap();
        assert!(data == received);
        server.write_all(b"ack").unwrap();
        let mut reply = [0; 3];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ack");
        stop.send(session::Input::Stop).unwrap();
        worker.join().unwrap().unwrap();
    }
}
