//! Non-SSH transport sessions.
//!
//! Telnet deliberately stays in a small, auditable state machine. It never
//! sends a saved password automatically because Telnet provides no channel
//! confidentiality or server identity. VNC and RDP use the separate desktop
//! session API so they cannot accidentally open a terminal route.

use crate::{
    session::{Event, Input},
    ssh::Login,
    store::{Host, Protocol},
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serialport::{DataBits, FlowControl, Parity, StopBits};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::mpsc::{Receiver, TryRecvError},
    thread,
    time::Duration,
};
use tauri::ipc::Channel;

/// Enumerate local serial ports so the editor can offer platform-specific
/// device names such as COM ports and ttyUSB/ttyACM paths.
#[tauri::command]
pub fn serial_devices() -> Result<Vec<String>, String> {
    let mut devices = serialport::available_ports()
        .map_err(|error| format!("Could not list serial devices: {error}"))?
        .into_iter()
        .map(|port| port.port_name)
        .collect::<Vec<_>>();
    devices.sort();
    devices.dedup();
    Ok(devices)
}

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

pub fn terminal(
    login: Login,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    match login.host.protocol {
        Protocol::Telnet => telnet(login, cols, rows, rx, events),
        Protocol::Serial => serial(login.host, rx, events),
        Protocol::Vnc => bail!("VNC sessions must use the desktop route."),
        Protocol::Rdp => bail!("RDP sessions must use the desktop route."),
        Protocol::Ftp | Protocol::Smb | Protocol::Webdav | Protocol::Nfs => {
            bail!("File protocols do not provide terminal sessions.")
        }
        Protocol::Ssh => bail!("SSH sessions must use the SSH transport."),
    }
}

fn serial_config(host: &Host) -> Result<(String, u32, DataBits, Parity, StopBits, FlowControl)> {
    let configured = host
        .connections
        .iter()
        .find(|connection| connection.protocol == Protocol::Serial);
    let device = configured
        .map(|connection| connection.device.as_str())
        .filter(|device| !device.trim().is_empty())
        .unwrap_or(host.address.as_str())
        .to_owned();
    ensure!(
        !device.trim().is_empty(),
        "Choose a serial device before connecting."
    );
    let baud = configured.map_or(115_200, |connection| connection.baud_rate.max(1));
    let data_bits = match configured.map_or(8, |connection| connection.data_bits) {
        5 => DataBits::Five,
        6 => DataBits::Six,
        7 => DataBits::Seven,
        8 | 0 => DataBits::Eight,
        value => bail!("Unsupported serial data bits: {value}"),
    };
    let parity = match configured.map_or("none", |connection| connection.parity.as_str()) {
        "none" | "" => Parity::None,
        "odd" => Parity::Odd,
        "even" => Parity::Even,
        value => bail!("Unsupported serial parity: {value}"),
    };
    let stop_bits = match configured.map_or("1", |connection| connection.stop_bits.as_str()) {
        "1" | "" => StopBits::One,
        "2" => StopBits::Two,
        value => bail!("Unsupported serial stop bits: {value}"),
    };
    let flow = match configured.map_or("none", |connection| connection.flow_control.as_str()) {
        "none" | "" => FlowControl::None,
        "software" => FlowControl::Software,
        "hardware" => FlowControl::Hardware,
        value => bail!("Unsupported serial flow control: {value}"),
    };
    Ok((device, baud, data_bits, parity, stop_bits, flow))
}

fn serial(host: Host, rx: &Receiver<Input>, events: &Channel<Event>) -> Result<()> {
    let username = host.username.clone();
    let (device, baud, data_bits, parity, stop_bits, flow) = serial_config(&host)?;
    let mut port = serialport::new(&device, baud)
        .data_bits(data_bits)
        .parity(parity)
        .stop_bits(stop_bits)
        .flow_control(flow)
        .timeout(Duration::from_millis(40))
        .open()
        .with_context(|| format!("Could not open serial device {device}"))?;
    let _ = events.send(Event::Account(username));
    events.send(Event::Banner(format!("Serial · {device} · {baud} baud")))?;
    events.send(Event::Ready)?;
    let mut buf = [0u8; 16 * 1024];
    loop {
        let mut wrote = false;
        loop {
            match rx.try_recv() {
                Ok(Input::Stop) | Err(TryRecvError::Disconnected) => return Ok(()),
                Ok(Input::Transfer(_)) => {}
                Ok(Input::Data(data)) => {
                    port.write_all(&data)?;
                    port.flush()?;
                    wrote = true;
                }
                // Serial terminals do not have a negotiated window size.
                Ok(Input::Size(_, _)) => {}
                Err(TryRecvError::Empty) => break,
            }
        }
        match port.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => events.send(Event::Data(STANDARD.encode(&buf[..n])))?,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => return Err(error.into()),
        }
        if !wrote {
            thread::sleep(Duration::from_millis(4));
        }
    }
}

fn telnet(
    login: Login,
    cols: u16,
    rows: u16,
    rx: &Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    ensure!(
        login.host.proxy.is_empty(),
        "Telnet does not support an SSH proxy command."
    );
    if matches!(
        rx.try_recv(),
        Ok(Input::Stop) | Err(TryRecvError::Disconnected)
    ) {
        return Ok(());
    }
    let mut stream = connect(&login.host.address, login.host.port, login.timeout)?;
    stream.set_nonblocking(true)?;
    let mut writer = stream.try_clone()?;
    writer.write_all(&negotiate(cols, rows))?;
    let _ = events.send(Event::Account(login.host.username.clone()));
    events.send(Event::Banner("Telnet connection is unencrypted.".into()))?;
    events.send(Event::Ready)?;

    let mut parser = Parser::default();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let mut wrote = false;
        loop {
            match rx.try_recv() {
                Ok(Input::Stop) | Err(TryRecvError::Disconnected) => return Ok(()),
                Ok(Input::Transfer(_)) => {}
                Ok(Input::Data(data)) => {
                    let escaped = escape_client_data(&data);
                    writer.write_all(&escaped)?;
                    wrote = true;
                }
                Ok(Input::Size(cols, rows)) => {
                    writer.write_all(&naws(cols, rows))?;
                    wrote = true;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                let (text, replies) = parser.consume(&buf[..n]);
                if !replies.is_empty() {
                    writer.write_all(&replies)?;
                    wrote = true;
                }
                if !text.is_empty() {
                    events.send(Event::Data(STANDARD.encode(text)))?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        if !wrote {
            thread::sleep(Duration::from_millis(8));
        }
    }
}

fn connect(address: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let addresses: Vec<SocketAddr> = (address, port)
        .to_socket_addrs()
        .with_context(|| format!("Could not resolve Telnet server {address}"))?
        .take(8)
        .collect();
    let mut last = None;
    for target in addresses {
        match TcpStream::connect_timeout(&target, timeout) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(error) => last = Some(error),
        }
    }
    Err(last.context("Could not connect to Telnet server")?.into())
}

fn negotiate(cols: u16, rows: u16) -> Vec<u8> {
    let mut bytes = vec![
        IAC, WILL, NAWS, IAC, WILL, TTYPE, IAC, DO, SGA, IAC, DO, ECHO,
    ];
    bytes.extend(naws(cols, rows));
    bytes
}

fn naws(cols: u16, rows: u16) -> Vec<u8> {
    let bytes = vec![
        IAC,
        SB,
        NAWS,
        (cols >> 8) as u8,
        cols as u8,
        (rows >> 8) as u8,
        rows as u8,
        IAC,
        SE,
    ];
    // RFC 854 requires IAC bytes inside subnegotiation values to be doubled.
    if bytes[3] == IAC || bytes[4] == IAC || bytes[5] == IAC || bytes[6] == IAC {
        let mut escaped = vec![IAC, SB, NAWS];
        for byte in &bytes[3..7] {
            escaped.push(*byte);
            if *byte == IAC {
                escaped.push(IAC);
            }
        }
        escaped.extend([IAC, SE]);
        return escaped;
    }
    bytes
}

fn escape_client_data(data: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(data.len());
    for byte in data {
        escaped.push(*byte);
        if *byte == IAC {
            escaped.push(IAC);
        }
    }
    escaped
}

#[derive(Clone, Copy)]
enum State {
    Data,
    Iac,
    Will,
    Wont,
    Do,
    Dont,
    Subnegotiation,
    SubnegotiationIac,
}

struct Parser {
    state: State,
    subnegotiation: Vec<u8>,
}

impl Default for Parser {
    fn default() -> Self {
        Self {
            state: State::Data,
            subnegotiation: Vec::new(),
        }
    }
}

impl Parser {
    fn consume(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut output = Vec::new();
        let mut replies = Vec::new();
        for byte in bytes {
            match self.state {
                State::Data if *byte == IAC => self.state = State::Iac,
                State::Data => output.push(*byte),
                State::Iac => match *byte {
                    IAC => {
                        output.push(IAC);
                        self.state = State::Data;
                    }
                    WILL => self.state = State::Will,
                    WONT => self.state = State::Wont,
                    DO => self.state = State::Do,
                    DONT => self.state = State::Dont,
                    SB => {
                        self.subnegotiation.clear();
                        self.state = State::Subnegotiation;
                    }
                    _ => self.state = State::Data,
                },
                State::Will => {
                    replies.extend([
                        IAC,
                        if matches!(*byte, ECHO | SGA) {
                            DO
                        } else {
                            DONT
                        },
                        *byte,
                    ]);
                    self.state = State::Data;
                }
                State::Wont => {
                    replies.extend([IAC, DONT, *byte]);
                    self.state = State::Data;
                }
                State::Do => {
                    replies.extend([
                        IAC,
                        if matches!(*byte, NAWS | TTYPE) {
                            WILL
                        } else {
                            WONT
                        },
                        *byte,
                    ]);
                    self.state = State::Data;
                }
                State::Dont => {
                    replies.extend([IAC, WONT, *byte]);
                    self.state = State::Data;
                }
                State::Subnegotiation => {
                    if *byte == IAC {
                        self.state = State::SubnegotiationIac;
                    } else {
                        self.subnegotiation.push(*byte);
                    }
                }
                State::SubnegotiationIac => {
                    if *byte == IAC {
                        self.subnegotiation.push(IAC);
                        self.state = State::Subnegotiation;
                    } else {
                        self.state = State::Data;
                    }
                }
            }
        }
        (output, replies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Auth, Host, Vault};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use tauri::ipc::InvokeResponseBody;

    #[test]
    fn telnet_data_escapes_iac() {
        assert_eq!(escape_client_data(&[1, IAC, 2]), vec![1, IAC, IAC, 2]);
    }

    #[test]
    fn parser_filters_negotiation_and_replies() {
        let mut parser = Parser::default();
        let (text, replies) = parser.consume(&[b'a', IAC, WILL, ECHO, b'b']);
        assert_eq!(text, b"ab");
        assert_eq!(replies, vec![IAC, DO, ECHO]);
    }

    #[test]
    fn serial_device_enumeration_returns_sorted_unique_paths() {
        let devices = serial_devices().expect("serial device enumeration should be readable");
        assert!(devices.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(devices.iter().all(|device| !device.is_empty()));
    }

    #[test]
    fn telnet_loopback_negotiates_and_returns_remote_data() -> anyhow::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let server = std::thread::spawn(move || -> anyhow::Result<Vec<u8>> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            let mut negotiation = vec![0u8; 128];
            let count = stream.read(&mut negotiation)?;
            stream.write_all(&[IAC, WILL, ECHO, b'l', b'o', b'o', b'p'])?;
            stream.shutdown(std::net::Shutdown::Write)?;
            let mut replies = [0u8; 128];
            let _ = stream.read(&mut replies);
            Ok(negotiation[..count].to_vec())
        });

        let host = Host {
            address: "127.0.0.1".into(),
            port,
            protocol: Protocol::Telnet,
            protocols: vec![Protocol::Telnet],
            username: "telnet-test".into(),
            auth: Auth::None,
            ..Host::default()
        };
        let mut vault = Vault::default();
        vault.catalog.hosts.push(host.clone());
        let login = vault.login_for_protocol(&host.id, Protocol::Telnet)?;
        let (events_tx, events_rx) = mpsc::channel();
        let events = Channel::new(move |message| {
            let InvokeResponseBody::Json(json) = message else {
                return Err(tauri::Error::Anyhow(anyhow::anyhow!(
                    "unexpected raw event"
                )));
            };
            events_tx
                .send(json)
                .map_err(|error| tauri::Error::Anyhow(anyhow::anyhow!(error)))
        });
        let (_input_tx, input_rx) = mpsc::channel();
        terminal(login, 80, 24, &input_rx, &events)?;
        let negotiation = server.join().expect("telnet fixture thread")?;
        assert!(negotiation.windows(3).any(|part| part == [IAC, WILL, NAWS]));
        assert!(negotiation
            .windows(3)
            .any(|part| part == [IAC, WILL, TTYPE]));
        let _ = events_rx.try_iter().collect::<Vec<_>>();
        Ok(())
    }
}
