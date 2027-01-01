// ZMODEM shares the SSH PTY. Keep protocol bytes out of the terminal parser,
// and never derive a local path from anything the remote shell printed.
use super::{Event, Pending};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use zmodem2::{Action, Event as Signal, FileInfo, Receiver, Sender};

#[derive(Clone, Serialize)]
pub struct Notice {
    token: String,
    phase: &'static str,
    upload: bool,
    name: String,
    bytes: u32,
    total: Option<u32>,
    error: String,
}

#[derive(Deserialize)]
pub struct Choice {
    token: String,
    paths: Vec<PathBuf>,
}

#[derive(Default)]
pub(super) struct Bridge {
    buffer: Vec<u8>,
    last_byte: Option<Instant>,
    session: Option<Transfer>,
}

enum Peer {
    Send(Box<Sender>, std::vec::IntoIter<PathBuf>, Option<File>),
    Receive(Box<Receiver>, Option<(NamedTempFile, PathBuf)>),
}

struct Transfer {
    peer: Peer,
    info: Notice,
    activity: Instant,
    update: Instant,
    finishing: bool,
}

type Emit<'a> = dyn FnMut(Event) -> Result<()> + 'a;

fn suggested_name(raw: &[u8]) -> String {
    std::str::from_utf8(raw)
        .ok()
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .filter(|s| {
            !s.chars().any(char::is_control)
                && !s.contains(':')
                && s.len() <= 240
                && crate::files::safe_name(s).is_ok()
        })
        .unwrap_or("download.bin")
        .to_owned()
}

fn display(bytes: &[u8], emit: &mut Emit) -> Result<()> {
    if !bytes.is_empty() {
        emit(Event::Data(STANDARD.encode(bytes)))?;
    }
    Ok(())
}

// Only hold a possible ZRQINIT / ZRINIT prefix. A prompt ending in an
// asterisk must still appear even if the shell stops writing.
fn header(data: &[u8]) -> (usize, Option<bool>) {
    const PREFIX: &[u8] = b"**\x18B0";
    for (start, _) in data.iter().enumerate().filter(|(_, b)| **b == b'*') {
        let tail = &data[start..];
        if !tail.iter().zip(PREFIX).all(|(a, b)| a == b) {
            continue;
        }
        if tail.len() <= 5 {
            return (start, None);
        }
        if !matches!(tail[5], b'0' | b'1')
            || !tail[6..tail.len().min(18)]
                .iter()
                .all(u8::is_ascii_hexdigit)
        {
            continue;
        }
        if tail.len() < 20 {
            return (start, None);
        }
        if tail[18] == b'\r' && matches!(tail[19], b'\n' | 0x8a) {
            return (start, Some(tail[5] == b'1'));
        }
    }
    (data.len(), None)
}

impl Bridge {
    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        pending: &mut Pending,
        emit: &mut Emit,
    ) -> Result<()> {
        self.buffer.extend_from_slice(bytes);
        self.last_byte = Some(Instant::now());
        if self.session.is_none() {
            let (n, direction) = header(&self.buffer);
            display(&self.buffer[..n], emit)?;
            self.buffer.drain(..n);
            if let Some(upload) = direction {
                // The new codec sends its own init. Feeding it the trigger
                // again would cause a duplicate offer on some lrzsz versions.
                self.buffer.drain(..20);
                self.session = Some(Transfer::new(upload, emit)?);
                pending.transferring = true;
            }
        }
        self.tick(pending, emit)
    }

    pub(super) fn tick(&mut self, pending: &mut Pending, emit: &mut Emit) -> Result<()> {
        let choice = pending.choice.take();
        let Some(session) = &mut self.session else {
            if !self.buffer.is_empty()
                && self
                    .last_byte
                    .is_some_and(|t| t.elapsed() > Duration::from_millis(180))
            {
                display(&self.buffer, emit)?;
                self.buffer.clear();
            }
            return Ok(());
        };
        let choice = choice.filter(|c| c.token == session.info.token);
        let cancelled = choice.as_ref().is_some_and(|c| c.paths.is_empty());
        let result = if cancelled {
            Ok(true)
        } else {
            session.advance(choice, &mut self.buffer, pending, emit)
        };
        if matches!(result, Ok(false)) {
            return Ok(());
        }
        if cancelled || result.is_err() {
            pending.push([vec![0x18; 8], vec![8; 8]].concat());
            self.buffer.clear();
        }
        session.info.phase = if cancelled {
            "cancelled"
        } else if let Err(e) = result {
            session.info.error = e.to_string();
            "error"
        } else {
            "done"
        };
        emit(Event::Transfer(session.info.clone()))?;
        self.session = None;
        pending.transferring = false;
        display(&self.buffer, emit)?;
        self.buffer.clear();
        Ok(())
    }
}

impl Transfer {
    fn new(upload: bool, emit: &mut Emit) -> Result<Self> {
        let peer = if upload {
            Peer::Send(Box::new(Sender::new()?), Vec::new().into_iter(), None)
        } else {
            // Advertise a bounded receive window instead of waiting for an
            // SSH round trip on every single 1 KiB data packet.
            let mut receiver = Receiver::with_flow_control(32 * 1024, true)?;
            receiver.set_manual_file_accept(true);
            Peer::Receive(Box::new(receiver), None)
        };
        let info = Notice {
            token: uuid::Uuid::new_v4().to_string(),
            upload,
            name: String::new(),
            phase: if upload { "choose" } else { "progress" },
            bytes: 0,
            total: None,
            error: String::new(),
        };
        emit(Event::Transfer(info.clone()))?;
        Ok(Self {
            peer,
            info,
            activity: Instant::now(),
            update: Instant::now(),
            finishing: false,
        })
    }

    fn next_upload(&mut self, emit: &mut Emit) -> Result<()> {
        let Peer::Send(sender, paths, current) = &mut self.peer else {
            unreachable!()
        };
        *current = None;
        if let Some(path) = paths.next() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("Invalid filename")?;
            ensure!(suggested_name(name.as_bytes()) == name, "Invalid filename");
            let file = File::open(&path)?;
            let meta = file.metadata()?;
            ensure!(meta.is_file(), "Invalid filename");
            let size =
                u32::try_from(meta.len()).context("ZMODEM supports files smaller than 4 GiB.")?;
            sender.start_file(FileInfo::new(name.as_bytes(), Some(size.into())))?;
            self.info.name = name.to_owned();
            self.info.total = Some(size);
            self.info.bytes = 0;
            *current = Some(file);
            emit(Event::Transfer(self.info.clone()))?;
        } else {
            sender.finish()?;
        }
        Ok(())
    }

    fn accept(&mut self, choice: Choice, emit: &mut Emit) -> Result<()> {
        self.info.phase = "progress";
        self.activity = Instant::now();
        match &mut self.peer {
            Peer::Send(_, paths, _) => {
                *paths = choice.paths.into_iter();
                self.next_upload(emit)?;
            }
            Peer::Receive(receiver, file) => {
                let path = choice
                    .paths
                    .into_iter()
                    .next()
                    .context("Invalid filename")?;
                let parent = path.parent().context("Invalid filename")?;
                let tmp = NamedTempFile::new_in(parent)?;
                *file = Some((tmp, path));
                receiver.accept_file_at(0)?;
                emit(Event::Transfer(self.info.clone()))?;
            }
        }
        Ok(())
    }

    fn advance(
        &mut self,
        choice: Option<Choice>,
        buffer: &mut Vec<u8>,
        pending: &mut Pending,
        emit: &mut Emit,
    ) -> Result<bool> {
        ensure!(buffer.len() <= 256 * 1024, "ZMODEM transfer failed");
        if self.finishing {
            if !pending.queue.is_empty() {
                return Ok(false);
            }
            // The codec stops at the hex CRC. The newline may be split
            // between reads, and lrzsz sometimes sets its high bit.
            let trailer = match buffer.as_slice() {
                [b'\r', b'\n' | 0x8a, ..] => 2,
                _ => 0,
            };
            let tail = &buffer[trailer..];
            if !self.info.upload && tail.starts_with(b"OO") {
                // Let the codec consume a normal end marker.
                self.finishing = false;
            } else {
                // Some PTYs lose sz's final OO on exit. After ZFIN, preserve
                // the shell prompt instead of feeding it into the decoder.
                let waiting =
                    tail.is_empty() || tail == b"\r" || (!self.info.upload && tail == b"O");
                let grace = if self.info.upload {
                    Duration::from_millis(150)
                } else {
                    Duration::from_secs(3)
                };
                if waiting && self.activity.elapsed() < grace {
                    return Ok(false);
                }
                buffer.drain(..trailer);
                return Ok(true);
            }
        }
        if self.info.phase == "choose" {
            if let Some(choice) = choice {
                self.accept(choice, emit)?;
            } else {
                ensure!(self.activity.elapsed().as_secs() < 120, "Timed out");
                return Ok(false);
            }
        }
        ensure!(self.activity.elapsed().as_secs() < 45, "Timed out");
        // Bound both the write queue and work per tick so resize and cancel
        // still get serviced while the peer is streaming at line speed.
        for _ in 0..128 {
            if pending.queue.len() >= 8 {
                break;
            }
            let action = match &mut self.peer {
                Peer::Send(sender, _, _) => sender.poll(),
                Peer::Receive(receiver, _) => receiver.poll(),
            };
            match action {
                Action::Idle => {
                    if buffer.is_empty() {
                        break;
                    }
                    let n = match &mut self.peer {
                        Peer::Send(codec, _, _) => codec.submit_wire(buffer)?,
                        Peer::Receive(codec, _) => codec.submit_wire(buffer)?,
                    };
                    if n == 0 {
                        break;
                    }
                    buffer.drain(..n);
                }
                Action::WriteWire(data) => {
                    let len = data.len();
                    // Only trust a ZFIN response generated by our decoder
                    // after the last file has been verified and persisted.
                    let zfin = data.starts_with(b"**\x18B08");
                    pending.push(data.to_vec());
                    match &mut self.peer {
                        Peer::Send(codec, _, _) => codec.wire_written(len),
                        Peer::Receive(codec, file) => {
                            codec.wire_written(len);
                            if zfin && file.is_none() && !self.info.name.is_empty() {
                                self.finishing = true;
                                self.activity = Instant::now();
                                return Ok(false);
                            }
                        }
                    }
                }
                Action::ReadFile { offset, max_len } => {
                    let Peer::Send(codec, _, Some(file)) = &mut self.peer else {
                        bail!("ZMODEM transfer failed")
                    };
                    let mut buf = [0; 8192];
                    file.seek(SeekFrom::Start(offset.get().into()))?;
                    let n = file.read(&mut buf[..max_len.min(8192)])?;
                    codec.submit_file(&buf[..n])?;
                    self.info.bytes = offset.get().saturating_add(n as u32);
                }
                Action::WriteFile(data) => {
                    let n = data.len();
                    let bytes = self
                        .info
                        .bytes
                        .checked_add(n as u32)
                        .context("ZMODEM supports files smaller than 4 GiB.")?;
                    ensure!(
                        self.info.total.is_none_or(|size| bytes <= size),
                        "ZMODEM transfer failed"
                    );
                    let data = data.to_vec();
                    let Peer::Receive(codec, Some((file, _))) = &mut self.peer else {
                        bail!("ZMODEM transfer failed")
                    };
                    file.write_all(&data)?;
                    codec.file_written(n)?;
                    self.info.bytes = bytes;
                }
                Action::Event(Signal::FileStarted(info)) => {
                    self.info.name = suggested_name(info.name);
                    self.info.total = info.size.map(|size| size.get());
                    self.info.bytes = 0;
                    self.info.phase = "choose";
                    self.info.token = uuid::Uuid::new_v4().to_string();
                    self.activity = Instant::now();
                    emit(Event::Transfer(self.info.clone()))?;
                    return Ok(false);
                }
                Action::Event(Signal::FileCompleted) => match &mut self.peer {
                    Peer::Send(sender, _, _) => {
                        ensure!(
                            !sender.last_file_skipped(),
                            "The receiver skipped this file."
                        );
                        self.next_upload(emit)?;
                    }
                    Peer::Receive(_, file) => {
                        let (tmp, path) = file.take().context("ZMODEM transfer failed")?;
                        ensure!(
                            self.info.total.is_none_or(|n| n == self.info.bytes),
                            "ZMODEM transfer failed"
                        );
                        tmp.as_file().sync_all()?;
                        // The user chose this exact destination in a native
                        // save dialog, including the overwrite confirmation.
                        tmp.persist(path).map_err(|e| e.error)?;
                    }
                },
                Action::Event(Signal::SessionCompleted) if self.info.upload => {
                    self.finishing = true;
                    self.activity = Instant::now();
                    return Ok(false);
                }
                Action::Event(Signal::SessionCompleted) => return Ok(true),
                _ => bail!("ZMODEM transfer failed"),
            }
            self.activity = Instant::now();
            if self.update.elapsed() >= Duration::from_millis(120) {
                emit(Event::Transfer(self.info.clone()))?;
                self.update = Instant::now();
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_offer_preserves_text_and_rejects_stale_choices() -> Result<()> {
        let mut bridge = Bridge::default();
        let mut pending = Pending::default();
        let mut output = Vec::new();
        let mut emit = |event| {
            if let Event::Data(data) = event {
                output.extend(STANDARD.decode(data)?);
            }
            Ok(())
        };
        for b in b"hello**\x18B0100000023be50\r\x8a\x11" {
            bridge.feed(&[*b], &mut pending, &mut emit)?;
        }
        let token = bridge.session.as_ref().unwrap().info.token.clone();
        pending.choice = Some(Choice {
            token: "obsolete".into(),
            paths: vec![],
        });
        bridge.tick(&mut pending, &mut emit)?;
        assert!(pending.transferring);
        assert!(pending.queue.is_empty());
        pending.choice = Some(Choice {
            token,
            paths: vec![],
        });
        bridge.tick(&mut pending, &mut emit)?;
        assert!(!pending.transferring);
        assert_eq!(pending.queue[0][..8], [0x18; 8]);
        bridge.feed(b"world***\x18B02END", &mut pending, &mut emit)?;
        assert_eq!(output, b"helloworld***\x18B02END");
        Ok(())
    }

    #[test]
    fn binary_round_trip_and_cancel_keep_the_destination_atomic() -> Result<()> {
        for (cancel, omit_oo) in [(true, false), (false, false), (false, true)] {
            let dir = tempfile::tempdir()?;
            let source = dir.path().join("数据.bin");
            let target = dir.path().join("saved.bin");
            let data: Vec<u8> = (0..131_073).map(|n| n as u8).collect();
            std::fs::write(&source, &data)?;
            std::fs::write(&target, b"original")?;
            let (mut sender, mut receiver) = (Bridge::default(), Bridge::default());
            let (mut up, mut down) = (Pending::default(), Pending::default());
            let mut ignore = |_| Ok(());
            sender.feed(b"**\x18B0100000023be50\r\x8a\x11", &mut up, &mut ignore)?;
            up.choice = Some(Choice {
                token: sender.session.as_ref().unwrap().info.token.clone(),
                paths: vec![source],
            });
            for _ in 0..5000 {
                sender.tick(&mut up, &mut ignore)?;
                while let Some(bytes) = up.queue.pop_front() {
                    if bytes == b"OO" {
                        // A PTY can return to the prompt without delivering
                        // the final two bytes, or split them across reads.
                        let mut shown = Vec::new();
                        let mut collect = |event| {
                            if let Event::Data(data) = event {
                                shown.extend(STANDARD.decode(data)?);
                            }
                            Ok(())
                        };
                        if !omit_oo {
                            receiver.feed(b"O", &mut down, &mut collect)?;
                            assert!(down.transferring);
                        }
                        let last = if omit_oo { b"$ ".as_slice() } else { b"O$ " };
                        receiver.feed(last, &mut down, &mut collect)?;
                        assert!(!down.transferring);
                        assert_eq!(shown, b"$ ");
                        continue;
                    }
                    for chunk in bytes.chunks(37) {
                        receiver.feed(chunk, &mut down, &mut ignore)?;
                    }
                }
                if let Some(rx) = &receiver.session {
                    if rx.info.phase == "choose" {
                        assert_eq!(rx.info.name, "数据.bin");
                        down.choice = Some(Choice {
                            token: rx.info.token.clone(),
                            paths: vec![target.clone()],
                        });
                    } else if cancel && rx.info.bytes > 0 {
                        down.choice = Some(Choice {
                            token: rx.info.token.clone(),
                            paths: vec![],
                        });
                    }
                }
                receiver.tick(&mut down, &mut ignore)?;
                while let Some(bytes) = down.queue.pop_front() {
                    sender.feed(&bytes, &mut up, &mut ignore)?;
                }
                if sender.session.as_ref().is_some_and(|tx| tx.finishing) && !down.transferring {
                    sender.feed(b"prompt", &mut up, &mut ignore)?;
                }
                if !down.transferring && !up.transferring {
                    break;
                }
            }
            assert!(!down.transferring && !up.transferring);
            let expected = if cancel {
                b"original".as_slice()
            } else {
                &data
            };
            assert_eq!(std::fs::read(target)?.as_slice(), expected);
            assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);
        }
        Ok(())
    }

    #[test]
    fn offers_cannot_choose_a_destination() {
        for name in ["../.", "../..", "C:device", "\n", ""] {
            assert_eq!(suggested_name(name.as_bytes()), "download.bin");
        }
        assert_eq!(suggested_name(b"/etc/file"), "file");
        assert_eq!(suggested_name(b"..\\nested\\file"), "file");
    }

    #[test]
    #[ignore = "requires lrzsz rz and sz in PATH"]
    fn lrzsz_round_trip() -> Result<()> {
        use std::{
            fs,
            process::{Command, Stdio},
            sync::mpsc,
            thread,
        };
        let local = tempfile::tempdir()?;
        let remote = tempfile::tempdir()?;
        let files = [
            (
                "data.bin",
                (0..1_048_577).map(|v| v as u8).collect::<Vec<_>>(),
            ),
            ("数据.txt", b"hello".to_vec()),
            ("empty", vec![]),
        ];
        for (name, data) in &files {
            fs::write(local.path().join(name), data)?;
        }
        for upload in [true, false] {
            let mut command = Command::new(if upload { "rz" } else { "sz" });
            command.arg("-q");
            if !upload {
                for (name, _) in &files {
                    command.arg(name);
                    fs::write(local.path().join(name), "old")?;
                }
            }
            let mut child = command
                .current_dir(remote.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut input = child.stdin.take().unwrap();
            let mut output = child.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                let mut buf = [0; 8192];
                while let Ok(n) = output.read(&mut buf) {
                    if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let mut bridge = Bridge::default();
            let mut pending = Pending::default();
            let mut done = false;
            let start = Instant::now();
            while !done && start.elapsed().as_secs() < 30 {
                let bytes = rx
                    .recv_timeout(Duration::from_millis(5))
                    .unwrap_or_default();
                let mut events = vec![];
                bridge.feed(&bytes, &mut pending, &mut |e| {
                    events.push(e);
                    Ok(())
                })?;
                for event in events {
                    if let Event::Transfer(n) = event {
                        match n.phase {
                            "choose" => {
                                assert_eq!(upload, n.upload);
                                let paths = if upload {
                                    files
                                        .iter()
                                        .map(|(name, _)| local.path().join(name))
                                        .collect()
                                } else {
                                    vec![local.path().join(n.name)]
                                };
                                pending.choice = Some(Choice {
                                    token: n.token,
                                    paths,
                                });
                            }
                            "done" => done = true,
                            "error" => panic!("{}: {}", n.name, n.error),
                            _ => {}
                        }
                    }
                }
                while let Some(block) = pending.queue.pop_front() {
                    input.write_all(&block)?;
                }
            }
            if !done {
                let _ = child.kill();
            }
            drop(input);
            assert!(child.wait()?.success() && done, "upload={upload}");
            for (name, data) in &files {
                let path = if upload { remote.path() } else { local.path() };
                ensure!(&fs::read(path.join(name))? == data, "file mismatch: {name}");
            }
        }
        Ok(())
    }
}
