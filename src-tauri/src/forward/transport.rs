use crate::store::Forward;
use anyhow::{anyhow, ensure, Context, Result};
use ssh2::{Channel, ErrorCode, Session};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, Shutdown, TcpListener, TcpStream},
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const AGAIN: ErrorCode = ErrorCode::Session(-37);
const POLL: Duration = Duration::from_millis(8);
const BACKLOG: usize = 64;
// Pending remote requests and established streams have separate budgets. Keep
// at most 2 MiB of application buffers per listener, including both directions.
const BUFFER_SIZE: usize = 8192;
const MAX_CHANNELS: usize = (2 * 1024 * 1024) / (2 * BUFFER_SIZE);

pub(super) fn cancelled(cancel: &Receiver<()>) -> bool {
    !matches!(cancel.try_recv(), Err(TryRecvError::Empty))
}

#[derive(Default)]
struct Pipe {
    bytes: Vec<u8>,
    offset: usize,
    end: usize,
    closed: bool,
}

impl Pipe {
    fn pump(&mut self, src: &mut impl Read, dst: &mut impl Write) -> io::Result<bool> {
        if self.closed {
            return Ok(false);
        }
        if self.offset == self.end {
            self.bytes.resize(BUFFER_SIZE, 0);
            match src.read(&mut self.bytes) {
                Ok(0) => {
                    self.closed = true;
                    return Ok(false);
                }
                Ok(n) => {
                    self.offset = 0;
                    self.end = n;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(false)
                }
                Err(e) => return Err(e),
            }
        }
        match dst.write(&self.bytes[self.offset..self.end]) {
            Ok(0) => Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                self.offset += n;
                Ok(true)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

struct Bridge {
    socket: TcpStream,
    channel: Channel,
    up: Pipe,
    down: Pipe,
    sent_eof: bool,
}

impl Bridge {
    fn step(&mut self) -> Result<bool> {
        let mut progress = self.up.pump(&mut self.socket, &mut self.channel)?;
        if self.up.closed && !self.sent_eof {
            match self.channel.send_eof() {
                Ok(()) => self.sent_eof = true,
                Err(e) if e.code() == AGAIN => {}
                Err(e) => return Err(e.into()),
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

enum Source {
    Local {
        listener: TcpListener,
        pending: Option<(TcpStream, Instant)>,
    },
    Remote {
        listener: ssh2::Listener,
        pending: Option<(Channel, oneshot::Receiver<TcpStream>)>,
    },
}

pub(super) struct Listener {
    port: u16,
    source: Source,
}

enum Incoming {
    Pending,
    Connected(TcpStream, Channel),
    Refused(Option<Channel>),
}

impl Listener {
    pub(super) fn bind(session: &Session, rule: &Forward) -> Result<Self> {
        if rule.remote {
            let (listener, port) = session
                .channel_forward_listen(rule.listen, Some("127.0.0.1"), Some(BACKLOG as u32))
                .context("Could not open the remote forwarding port")?;
            ensure!(port != 0, "The server did not assign a forwarding port");
            Ok(Self {
                port,
                source: Source::Remote {
                    listener,
                    pending: None,
                },
            })
        } else {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, rule.listen)).map_err(|e| {
                let message = match e.kind() {
                    io::ErrorKind::AddrInUse => "Forwarding port already in use",
                    io::ErrorKind::PermissionDenied => {
                        "Permission denied for the local forwarding port"
                    }
                    _ => "Could not open the local forwarding port",
                };
                anyhow!(e).context(message)
            })?;
            listener.set_nonblocking(true)?;
            Ok(Self {
                port: listener.local_addr()?.port(),
                source: Source::Local {
                    listener,
                    pending: None,
                },
            })
        }
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    fn accept(&mut self, session: &Session, rule: &Forward) -> Result<Incoming> {
        match &mut self.source {
            Source::Local { listener, pending } => {
                // libssh2 resumes the same direct-tcpip request on EAGAIN. Do not
                // accept a second socket or block the other clients in the meantime.
                let (socket, since) = match pending.take() {
                    Some(request) => request,
                    None => match listener.accept() {
                        Ok((socket, _)) => (socket, Instant::now()),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            return Ok(Incoming::Pending)
                        }
                        Err(e) => return Err(e.into()),
                    },
                };
                match session.channel_direct_tcpip(&rule.destination, rule.port, None) {
                    Ok(channel) => Ok(Incoming::Connected(socket, channel)),
                    Err(e) if e.code() == AGAIN => {
                        ensure!(
                            since.elapsed()
                                < Duration::from_millis(session.timeout().max(1000).into()),
                            "Forwarding destination timed out"
                        );
                        *pending = Some((socket, since));
                        Ok(Incoming::Pending)
                    }
                    // A refused destination affects this client, not the listener.
                    Err(e) if matches!(e.code(), ErrorCode::Session(-21 | -22 | -32)) => {
                        Ok(Incoming::Refused(None))
                    }
                    Err(e) => Err(e).context("SSH connection interrupted"),
                }
            }
            Source::Remote { listener, pending } => {
                if let Some((channel, mut result)) = pending.take() {
                    return match result.try_recv() {
                        Ok(socket) => Ok(Incoming::Connected(socket, channel)),
                        Err(oneshot::error::TryRecvError::Closed) => {
                            Ok(Incoming::Refused(Some(channel)))
                        }
                        Err(oneshot::error::TryRecvError::Empty) => {
                            *pending = Some((channel, result));
                            Ok(Incoming::Pending)
                        }
                    };
                }
                let channel = match listener.accept() {
                    Ok(channel) => channel,
                    Err(e) if e.code() == AGAIN => return Ok(Incoming::Pending),
                    Err(e) => return Err(e).context("SSH connection interrupted"),
                };
                // Keep existing clients moving during DNS and TCP setup. Dropping
                // the listener cancels the pending connection through done.closed().
                let (mut done, result) = oneshot::channel();
                let destination = rule.destination.clone();
                let port = rule.port;
                let timeout = Duration::from_millis(session.timeout().max(1000).into());
                tauri::async_runtime::spawn(async move {
                    let connect = tokio::net::TcpStream::connect((destination, port));
                    tokio::select! {
                        _ = done.closed() => {}
                        socket = tokio::time::timeout(timeout, connect) => {
                            if let Ok(Ok(socket)) = socket {
                                if let Ok(stream) = socket.into_std() {
                                    let _ = done.send(stream);
                                }
                            }
                        }
                    }
                });
                *pending = Some((channel, result));
                Ok(Incoming::Pending)
            }
        }
    }

    pub(super) fn run(
        mut self,
        session: &Session,
        rule: &Forward,
        cancel: &Receiver<()>,
        mut report: impl FnMut(Option<String>),
    ) -> Result<()> {
        session.set_blocking(false);
        let mut pipes = Vec::new();
        let mut closing = Vec::new();
        let mut keepalive = Instant::now();
        let result = (|| {
            while !cancelled(cancel) {
                if keepalive.elapsed() >= Duration::from_secs(25) {
                    session
                        .keepalive_send()
                        .context("SSH connection interrupted")?;
                    keepalive = Instant::now();
                }
                let mut active = false;
                if pipes.len() + closing.len() < MAX_CHANNELS {
                    match self.accept(session, rule)? {
                        Incoming::Connected(socket, channel) => {
                            socket.set_nonblocking(true)?;
                            socket.set_nodelay(true)?;
                            pipes.push(Bridge {
                                socket,
                                channel,
                                up: Pipe::default(),
                                down: Pipe::default(),
                                sent_eof: false,
                            });
                            report(None);
                        }
                        Incoming::Refused(channel) => {
                            if let Some(channel) = channel {
                                closing.push((channel, Instant::now()));
                            }
                            report(Some(
                                "Could not connect to the forwarding destination".into(),
                            ));
                        }
                        Incoming::Pending => {}
                    }
                }
                let mut i = 0;
                while i < pipes.len() {
                    let pipe = &mut pipes[i];
                    match pipe.step() {
                        Ok(moved) => {
                            active |= moved;
                            if !pipe.sent_eof || !pipe.down.closed {
                                i += 1;
                                continue;
                            }
                        }
                        Err(_) => report(Some("Forwarded connection interrupted".into())),
                    }
                    closing.push((pipes.swap_remove(i).channel, Instant::now()));
                }
                // Channel::drop cannot retry a nonblocking close. Wait for its
                // acknowledgement without delaying traffic on other channels.
                closing.retain_mut(
                    |(channel, _)| matches!(channel.close(), Err(e) if e.code() == AGAIN),
                );
                ensure!(
                    closing
                        .iter()
                        .all(|(_, since)| since.elapsed() < Duration::from_secs(30)),
                    "Timed out closing a forwarded connection"
                );
                if !active && !matches!(cancel.recv_timeout(POLL), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
            Ok(())
        })();
        // Restore blocking mode before releasing libssh2 listeners and channels.
        session.set_timeout(500);
        session.set_blocking(true);
        drop(self);
        let _ = session.disconnect(None, "Port forward stopped", None);
        result
    }
}

#[cfg(test)]
pub fn check_loopback(login: &crate::ssh::Login) {
    use std::{sync::mpsc, thread};
    const WAIT: Duration = Duration::from_secs(6);
    for remote in [false, true] {
        let destination = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let rule = Forward {
            remote,
            listen: 0,
            destination: "127.0.0.1".into(),
            port: destination.local_addr().unwrap().port(),
            ..Default::default()
        };
        let session = login.connect().unwrap();
        let listener = Listener::bind(&session, &rule).unwrap();
        let port = listener.port();
        assert_ne!(port, 0);
        let target = destination.local_addr().unwrap();
        drop(destination);
        let (stop, cancel) = mpsc::channel();
        let (report, updates) = mpsc::channel();
        let worker = thread::spawn(move || {
            listener.run(&session, &rule, &cancel, |error| {
                let _ = report.send(error);
            })
        });
        // A destination may start after its tunnel. The first rejected client
        // should surface a warning, then the next client should recover.
        let rejected = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        assert!(updates.recv_timeout(WAIT).unwrap().is_some());
        drop(rejected);
        let destination = TcpListener::bind(target).unwrap();
        let (accepted, peer) = mpsc::channel();
        // Keep earlier clients open until we have exceeded the old 64-channel
        // cap. The remote request queue must not limit established connections.
        let count = BACKLOG + 1;
        let acceptor = thread::spawn(move || {
            for _ in 0..count {
                let _ = accepted.send(destination.accept().unwrap().0);
            }
        });
        let mut clients = Vec::new();
        for _ in 0..count {
            let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            client.set_read_timeout(Some(WAIT)).unwrap();
            assert_eq!(updates.recv_timeout(WAIT).unwrap(), None);
            let server = peer.recv_timeout(WAIT).unwrap();
            server.set_read_timeout(Some(WAIT)).unwrap();
            clients.push((client, server));
        }
        acceptor.join().unwrap();
        for (mut client, mut server) in clients {
            let data = vec![42; 32769];
            client.write_all(&data).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            let mut received = Vec::new();
            server.read_to_end(&mut received).unwrap();
            assert!(data == received);
            server.write_all(b"ack").unwrap();
            server.shutdown(Shutdown::Write).unwrap();
            let mut reply = Vec::new();
            client.read_to_end(&mut reply).unwrap();
            assert_eq!(reply, b"ack");
        }
        drop(stop);
        worker.join().unwrap().unwrap();
        assert!(updates.try_iter().all(|update| update.is_none()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_dynamic_listener_is_exclusive_and_released_on_drop() {
        let session = Session::new().unwrap();
        let mut rule = Forward::default();
        let listener = Listener::bind(&session, &rule).unwrap();
        let Source::Local {
            listener: socket, ..
        } = &listener.source
        else {
            panic!()
        };
        let address = socket.local_addr().unwrap();
        assert!(address.ip().is_loopback());
        assert_eq!(address.port(), listener.port());
        assert_ne!(listener.port(), 0);
        rule.listen = listener.port();
        assert!(Listener::bind(&session, &rule).is_err());
        drop(listener);
        assert!(Listener::bind(&session, &rule).is_ok());
    }

    #[test]
    fn partial_writes_and_backpressure_preserve_all_bytes() {
        #[derive(Default)]
        struct SlowWriter {
            blocked: bool,
            bytes: Vec<u8>,
        }
        impl Write for SlowWriter {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.blocked = !self.blocked;
                if self.blocked {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                let n = data.len().min(113);
                self.bytes.extend_from_slice(&data[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let data = (0..=255u8).cycle().take(65537).collect::<Vec<_>>();
        let mut input = data.as_slice();
        let mut output = SlowWriter::default();
        let mut pipe = Pipe::default();
        while !pipe.closed {
            pipe.pump(&mut input, &mut output).unwrap();
        }
        assert_eq!(output.bytes, data);
    }
}
