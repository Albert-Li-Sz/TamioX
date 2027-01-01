//! Remote desktop sessions.
//!
//! The session owns the protocol client and emits small JSON status packets
//! over the existing Tauri event channel. Keeping the transport here leaves
//! the React surface independent from VNC or RDP details.

use crate::{
    session::Event,
    snapshot,
    ssh::Login,
    store::{Auth, Protocol},
    Reply,
};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use ironrdp::{
    client::{
        config::{ConfigBuilder, Destination},
        output_channel::output_channel,
        rdp::{RdpClient, RdpInputEvent, RdpOutputEvent},
    },
    pdu::input::{
        fast_path::{FastPathInputEvent, KeyboardFlags},
        mouse::{MousePdu, PointerFlags},
    },
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};
use tauri::{ipc::Channel, AppHandle, Manager};
use vnc::{
    client::AuthChoice, client::AuthMethod, client::Event as VncEvent, Client, Encoding, Rect,
};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Input {
    Key { down: bool, key: u32 },
    Pointer { buttons: u8, x: u16, y: u16 },
    Clipboard { text: String },
    Resize { width: u16, height: u16 },
    Stop,
}

#[derive(Default, Clone)]
pub struct Sessions(Arc<Mutex<HashMap<String, mpsc::Sender<Input>>>>);

impl Sessions {
    fn start(
        &self,
        id: String,
        events: Channel<Event>,
        run: impl FnOnce(mpsc::Receiver<Input>, &Channel<Event>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        {
            let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(!sessions.contains_key(&id), "Desktop session already open");
            sessions.insert(id.clone(), tx);
        }
        let sessions = self.clone();
        thread::spawn(move || {
            let result = run(rx, &events);
            sessions
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let _ = events.send(Event::End(
                result
                    .err()
                    .map(|error| format!("{error:#}"))
                    .unwrap_or_default(),
            ));
        });
        Ok(())
    }

    fn send(&self, id: &str, input: Input) -> Result<()> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .context("Desktop session closed")?
            .send(input)
            .map_err(|_| anyhow::anyhow!("Desktop session closed"))
    }

    pub fn close(&self) {
        for sender in self.0.lock().unwrap_or_else(|e| e.into_inner()).values() {
            let _ = sender.send(Input::Stop);
        }
    }
}

#[tauri::command]
pub fn desktop_start(
    app: AppHandle,
    id: String,
    host: String,
    protocol: Protocol,
    width: u16,
    height: u16,
    events: Channel<Event>,
) -> Reply<()> {
    let sessions = app.state::<Sessions>().inner().clone();
    let session_id = id;
    sessions
        .start(session_id, events, move |rx, events| {
            let vault = snapshot(&app)?;
            let login = vault.login_for_protocol(&host, protocol)?;
            drop(vault);
            match protocol {
                Protocol::Vnc => vnc(login, width, height, rx, events),
                Protocol::Rdp => rdp(login, width, height, rx, events),
                _ => bail!("This is not a desktop protocol."),
            }
        })
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn desktop_input(app: AppHandle, id: String, input: Input) -> Reply<()> {
    app.state::<Sessions>()
        .inner()
        .send(&id, input)
        .map_err(|error| error.to_string())
}

fn resolve(address: &str, port: u16) -> Result<Vec<SocketAddr>> {
    Ok((address, port)
        .to_socket_addrs()
        .with_context(|| format!("Could not resolve desktop server {address}"))?
        .take(8)
        .collect())
}

fn connect(login: &Login) -> Result<TcpStream> {
    let addresses = resolve(&login.host.address, login.host.port)?;
    let mut last = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, DEFAULT_TIMEOUT) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(error) => last = Some(error),
        }
    }
    Err(last.context("Could not connect to desktop server")?.into())
}

fn password_choice(methods: &[AuthMethod], secret: &str) -> Option<AuthChoice> {
    if methods
        .iter()
        .any(|method| matches!(method, AuthMethod::None))
    {
        return Some(AuthChoice::None);
    }
    if !methods
        .iter()
        .any(|method| matches!(method, AuthMethod::Password))
    {
        return None;
    }
    let mut password = [0_u8; 8];
    for (slot, byte) in password.iter_mut().zip(secret.as_bytes()) {
        *slot = *byte;
    }
    Some(AuthChoice::Password(password))
}

fn pixel_channel(value: u32, maximum: u16) -> u8 {
    if maximum == 0 {
        return 0;
    }
    ((value.saturating_mul(255) / u32::from(maximum)).min(255)) as u8
}

fn rgba_pixels(format: vnc::PixelFormat, pixels: &[u8]) -> Result<Vec<u8>> {
    ensure!(
        format.true_colour,
        "VNC palette pixel formats are not supported"
    );
    let bytes = usize::from(format.bits_per_pixel / 8);
    ensure!(matches!(bytes, 2 | 4), "Unsupported VNC pixel format");
    ensure!(
        pixels.len().is_multiple_of(bytes),
        "Incomplete VNC framebuffer update"
    );
    let mut output = Vec::with_capacity(pixels.len() / bytes * 4);
    // Avoid three integer divisions per pixel for the standard 8-bit true-color layout.
    if bytes == 4 && format.red_max == 255 && format.green_max == 255 && format.blue_max == 255 {
        for &chunk in pixels.as_chunks::<4>().0 {
            let value = if format.big_endian {
                u32::from_be_bytes(chunk)
            } else {
                u32::from_le_bytes(chunk)
            };
            output.extend([
                ((value >> format.red_shift) & 0xff) as u8,
                ((value >> format.green_shift) & 0xff) as u8,
                ((value >> format.blue_shift) & 0xff) as u8,
                255,
            ]);
        }
        return Ok(output);
    }
    for chunk in pixels.chunks_exact(bytes) {
        let value = if bytes == 2 {
            let mut raw = [0_u8; 2];
            raw.copy_from_slice(chunk);
            if format.big_endian {
                u16::from_be_bytes(raw) as u32
            } else {
                u16::from_le_bytes(raw) as u32
            }
        } else {
            let mut raw = [0_u8; 4];
            raw.copy_from_slice(chunk);
            if format.big_endian {
                u32::from_be_bytes(raw)
            } else {
                u32::from_le_bytes(raw)
            }
        };
        output.extend([
            pixel_channel(
                (value >> format.red_shift) & u32::from(format.red_max),
                format.red_max,
            ),
            pixel_channel(
                (value >> format.green_shift) & u32::from(format.green_max),
                format.green_max,
            ),
            pixel_channel(
                (value >> format.blue_shift) & u32::from(format.blue_max),
                format.blue_max,
            ),
            255,
        ]);
    }
    Ok(output)
}

fn send_status(events: &Channel<Event>, value: serde_json::Value) -> Result<()> {
    events
        .send(Event::Status(value.to_string()))
        .map_err(Into::into)
}

fn vnc(
    login: Login,
    width: u16,
    height: u16,
    rx: mpsc::Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    let stream = connect(&login)?;
    let secret = login.secret.value.clone();
    let mut client = Client::from_tcp_stream(stream, true, move |methods| {
        password_choice(methods, &secret)
    })
    .map_err(|error| anyhow::anyhow!("VNC handshake failed: {error}"))?;
    let format = client.format();
    client
        .set_encodings(&[
            Encoding::Zrle,
            Encoding::Raw,
            Encoding::CopyRect,
            Encoding::DesktopSize,
        ])
        .map_err(|error| anyhow::anyhow!("Could not configure VNC encodings: {error}"))?;
    let (server_width, server_height) = client.size();
    send_status(
        events,
        serde_json::json!({
            "kind": "ready",
            "width": server_width,
            "height": server_height,
            "name": client.name(),
            "requestedWidth": width,
            "requestedHeight": height,
        }),
    )?;
    events.send(Event::Banner(format!("VNC · {}", client.name())))?;
    events.send(Event::Ready)?;
    client.request_update(
        Rect {
            left: 0,
            top: 0,
            width: server_width,
            height: server_height,
        },
        false,
    )?;
    loop {
        while let Ok(input) = rx.try_recv() {
            match input {
                Input::Stop => return Ok(()),
                Input::Key { down, key } => client.send_key_event(down, key)?,
                Input::Pointer { buttons, x, y } => client.send_pointer_event(buttons, x, y)?,
                Input::Clipboard { text } => client.update_clipboard(&text)?,
                // The core VNC protocol has no portable resize request. The
                // server's DesktopSize event remains authoritative.
                Input::Resize { width, height } => {
                    let _ = (width, height);
                }
            }
        }
        let mut received = false;
        while let Some(event) = client.poll_event() {
            received = true;
            match event {
                VncEvent::PutPixels(rect, pixels) => {
                    let rgba = rgba_pixels(format, &pixels)?;
                    send_status(
                        events,
                        serde_json::json!({
                            "kind": "frame",
                            "left": rect.left,
                            "top": rect.top,
                            "width": rect.width,
                            "height": rect.height,
                            "data": STANDARD.encode(rgba),
                        }),
                    )?;
                }
                VncEvent::CopyPixels { src, dst } => send_status(
                    events,
                    serde_json::json!({
                        "kind": "copy",
                        "source": { "left": src.left, "top": src.top, "width": src.width, "height": src.height },
                        "destination": { "left": dst.left, "top": dst.top },
                    }),
                )?,
                VncEvent::Resize(new_width, new_height) => send_status(
                    events,
                    serde_json::json!({ "kind": "resize", "width": new_width, "height": new_height }),
                )?,
                VncEvent::Clipboard(text) => send_status(
                    events,
                    serde_json::json!({ "kind": "clipboard", "text": text }),
                )?,
                VncEvent::EndOfFrame => {
                    let (current_width, current_height) = client.size();
                    client.request_update(
                        Rect {
                            left: 0,
                            top: 0,
                            width: current_width,
                            height: current_height,
                        },
                        true,
                    )?;
                }
                VncEvent::Disconnected(error) => {
                    return Err(anyhow::anyhow!(
                        "VNC connection closed{}",
                        error
                            .map(|value| format!(": {value:?}"))
                            .unwrap_or_default()
                    ))
                }
                VncEvent::SetColourMap { .. } | VncEvent::SetCursor { .. } | VncEvent::Bell => {}
            }
        }
        if !received {
            thread::sleep(Duration::from_millis(8));
        }
    }
}

fn rdp(
    login: Login,
    width: u16,
    height: u16,
    rx: mpsc::Receiver<Input>,
    events: &Channel<Event>,
) -> Result<()> {
    ensure!(width > 0 && height > 0, "RDP desktop size must be positive");
    ensure!(
        !login.host.username.trim().is_empty(),
        "RDP needs a username"
    );
    ensure!(
        login.host.auth == Auth::Password,
        "RDP currently supports password authentication only"
    );
    ensure!(
        !login.secret.value.is_empty(),
        "RDP needs a password credential"
    );

    let domain = login
        .host
        .connections
        .iter()
        .find(|connection| connection.protocol == Protocol::Rdp)
        .map(|connection| connection.workgroup.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let mut builder = ConfigBuilder::new()
        .with_destination(Destination::from_parts(
            login.host.address.clone(),
            login.host.port,
        ))
        .with_username(login.host.username.clone())
        .with_password(login.secret.value.clone())
        .with_desktop_width(width)
        .with_desktop_height(height)
        .with_autologon(true)
        .with_graphics_pipeline(true);
    if let Some(domain) = domain {
        builder = builder.with_domain(domain);
    }
    let config = builder
        .with_certificate_validation(ironrdp_tls::CertificateValidation::Strict)
        .build()
        .context("Could not prepare the RDP connection")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Could not start the RDP runtime")?;
    let stop = Arc::new(AtomicBool::new(false));
    let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel();
    let stop_bridge = Arc::clone(&stop);
    let bridge = thread::spawn(move || {
        while !stop_bridge.load(Ordering::Acquire) {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(input) => {
                    if input_tx.send(input).is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    let result = runtime.block_on(async {
        let (output_tx, mut output_rx) = output_channel(64);
        let client = RdpClient::new(config, output_tx).with_auto_reconnect(3);
        let sender = client.input_sender();
        let mut run = Box::pin(client.run());
        let mut buttons = 0;
        let mut result = Ok(());
        loop {
            tokio::select! {
                _ = &mut run => break,
                output = output_rx.recv() => {
                    match output {
                        Some(RdpOutputEvent::Authentication { certificate, .. }) => {
                            send_status(events, serde_json::json!({
                                "kind": "security",
                                "certificate": certificate,
                            }))?;
                        }
                        Some(RdpOutputEvent::Connected) => {
                            send_status(events, serde_json::json!({
                                "kind": "ready",
                                "width": width,
                                "height": height,
                                "name": login.host.name,
                            }))?;
                            events.send(Event::Banner("RDP".into()))?;
                            events.send(Event::Ready)?;
                        }
                        Some(RdpOutputEvent::DesktopSize(size)) => {
                            send_status(events, serde_json::json!({
                                "kind": "resize",
                                "width": size.width,
                                "height": size.height,
                            }))?;
                        }
                        Some(RdpOutputEvent::Image { buffer, width, height }) => {
                            let rgba = rdp_rgba(buffer);
                            send_status(events, serde_json::json!({
                                "kind": "frame",
                                "left": 0,
                                "top": 0,
                                "width": width.get(),
                                "height": height.get(),
                                "data": STANDARD.encode(rgba),
                            }))?;
                        }
                        Some(RdpOutputEvent::DesktopUpdate(update)) => {
                            let (buffer, _width, _height, region) = update.into_parts();
                            let region_width = usize::from(region.right - region.left + 1);
                            let region_height = usize::from(region.bottom - region.top + 1);
                            ensure!(buffer.len() == region_width * region_height, "Invalid RDP desktop update");
                            let rgba = rdp_rgba(buffer);
                            send_status(events, serde_json::json!({
                                "kind": "frame",
                                "left": region.left,
                                "top": region.top,
                                "width": region_width,
                                "height": region_height,
                                "data": STANDARD.encode(rgba),
                            }))?;
                        }
                        Some(RdpOutputEvent::PointerPosition { x, y }) => {
                            send_status(events, serde_json::json!({
                                "kind": "pointer",
                                "x": x,
                                "y": y,
                            }))?;
                        }
                        Some(RdpOutputEvent::ConnectionFailure(error)) => {
                            result = Err(anyhow::anyhow!("RDP connection failed: {error}"));
                            break;
                        }
                        Some(RdpOutputEvent::Terminated(Ok(_))) | None => break,
                        Some(RdpOutputEvent::Terminated(Err(error))) => {
                            result = Err(anyhow::anyhow!("RDP session failed: {error:?}"));
                            break;
                        }
                        Some(_) => {}
                    }
                }
                input = input_rx.recv() => {
                    match input {
                        Some(Input::Stop) | None => {
                            sender.request_close();
                            break;
                        }
                        Some(input) => send_rdp_input(&sender, input, &mut buttons)?,
                    }
                }
            }
        }
        sender.request_close();
        result
    });
    stop.store(true, Ordering::Release);
    let _ = bridge.join();
    result
}

fn rdp_rgba(buffer: Vec<u32>) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(buffer.len() * 4);
    for pixel in buffer {
        rgba.extend([
            ((pixel >> 16) & 0xff) as u8,
            ((pixel >> 8) & 0xff) as u8,
            (pixel & 0xff) as u8,
            0xff,
        ]);
    }
    rgba
}

// VNC sends a button mask on every move. RDP needs a separate transition
// for each button, with DOWN omitted on release.
fn rdp_pointer_events(previous: u8, buttons: u8, x: u16, y: u16) -> Vec<FastPathInputEvent> {
    let event = |flags| {
        FastPathInputEvent::MouseEvent(MousePdu {
            flags,
            number_of_wheel_rotation_units: 0,
            x_position: x,
            y_position: y,
        })
    };
    let mut events = vec![event(PointerFlags::MOVE)];
    for (mask, flag) in [
        (1, PointerFlags::LEFT_BUTTON),
        (2, PointerFlags::MIDDLE_BUTTON_OR_WHEEL),
        (4, PointerFlags::RIGHT_BUTTON),
    ] {
        if (previous ^ buttons) & mask != 0 {
            events.push(event(if buttons & mask != 0 {
                flag | PointerFlags::DOWN
            } else {
                flag
            }));
        }
    }
    events
}

fn send_rdp_input(
    sender: &ironrdp::client::rdp::RdpInputSender,
    input: Input,
    previous: &mut u8,
) -> Result<()> {
    match input {
        Input::Key { down, key } => {
            let event = rdp_key_event(down, key)?;
            sender
                .try_send(RdpInputEvent::FastPath(vec![event].into()))
                .map_err(|error| anyhow::anyhow!("Could not send RDP keyboard input: {error}"))?;
        }
        Input::Pointer { buttons, x, y } => {
            let events = rdp_pointer_events(*previous, buttons, x, y);
            sender
                .try_send(RdpInputEvent::FastPath(events.into()))
                .map_err(|error| anyhow::anyhow!("Could not send RDP pointer input: {error}"))?;
            *previous = buttons;
        }
        Input::Resize { width, height } => {
            sender
                .try_send(RdpInputEvent::Resize {
                    width,
                    height,
                    scale_factor: 100,
                    physical_size: None,
                })
                .map_err(|error| anyhow::anyhow!("Could not resize the RDP desktop: {error}"))?;
        }
        Input::Clipboard { .. } => {}
        Input::Stop => sender.request_close(),
    }
    Ok(())
}

fn rdp_key_event(down: bool, key: u32) -> Result<FastPathInputEvent> {
    if (0x20..=0xffff).contains(&key) && key < 0xff00 {
        let mut flags = KeyboardFlags::empty();
        if !down {
            flags |= KeyboardFlags::RELEASE;
        }
        return Ok(FastPathInputEvent::UnicodeKeyboardEvent(flags, key as u16));
    }
    let (scan_code, extended) = match key {
        0xff08 => (0x0e, false),
        0xff09 => (0x0f, false),
        0xff0d => (0x1c, false),
        0xff1b => (0x01, false),
        0xffff => (0x53, true),
        0xff50 => (0x47, true),
        0xff57 => (0x4f, true),
        0xff55 => (0x49, true),
        0xff56 => (0x51, true),
        0xff51 => (0x4b, true),
        0xff52 => (0x48, true),
        0xff53 => (0x4d, true),
        0xff54 => (0x50, true),
        0xff63 => (0x52, true),
        0xffe1 | 0xffe2 => (0x2a, false),
        0xffe3 | 0xffe4 => (0x1d, false),
        0xffe9 | 0xffea => (0x38, false),
        0xffeb | 0xffec => (0x5b, true),
        0xffbe => (0x3b, false),
        0xffbf => (0x3c, false),
        0xffc0 => (0x3d, false),
        0xffc1 => (0x3e, false),
        0xffc2 => (0x3f, false),
        0xffc3 => (0x40, false),
        0xffc4 => (0x41, false),
        0xffc5 => (0x42, false),
        0xffc6 => (0x43, false),
        0xffc7 => (0x44, false),
        0xffc8 => (0x57, false),
        0xffc9 => (0x58, false),
        _ => bail!("Unsupported RDP key input"),
    };
    let mut flags = KeyboardFlags::empty();
    if !down {
        flags |= KeyboardFlags::RELEASE;
    }
    if extended {
        flags |= KeyboardFlags::EXTENDED;
    }
    Ok(FastPathInputEvent::KeyboardEvent(flags, scan_code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdp_drag_releases_the_pressed_button_once() {
        let flags = |previous, buttons| {
            rdp_pointer_events(previous, buttons, 40, 50)
                .into_iter()
                .map(|event| {
                    let FastPathInputEvent::MouseEvent(mouse) = event else {
                        panic!("expected pointer input")
                    };
                    mouse.flags
                })
                .collect::<Vec<_>>()
        };
        use PointerFlags as F;
        assert_eq!(flags(0, 1), [F::MOVE, F::LEFT_BUTTON | F::DOWN]);
        assert_eq!(flags(1, 1), [F::MOVE]);
        assert_eq!(flags(1, 0), [F::MOVE, F::LEFT_BUTTON]);
        assert_eq!(flags(5, 0), [F::MOVE, F::LEFT_BUTTON, F::RIGHT_BUTTON]);
    }

    #[test]
    fn converts_little_endian_rgb565_pixels() {
        let format = vnc::PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            big_endian: false,
            true_colour: true,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
        };
        assert_eq!(
            rgba_pixels(format, &[0xff, 0xff]).unwrap(),
            vec![255, 255, 255, 255]
        );
    }

    #[test]
    fn converts_32bit_true_color_fast_path_pixels() {
        let format = vnc::PixelFormat {
            bits_per_pixel: 32,
            depth: 24,
            big_endian: false,
            true_colour: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        };
        assert_eq!(
            rgba_pixels(format, &[0x56, 0x34, 0x12, 0x00]).unwrap(),
            vec![0x12, 0x34, 0x56, 255]
        );
    }

    #[test]
    fn converts_rdp_rgb_pixels_to_rgba() {
        assert_eq!(
            rdp_rgba(vec![0x0012_3456, 0x00ff_0000]),
            vec![0x12, 0x34, 0x56, 0xff, 0xff, 0x00, 0x00, 0xff,]
        );
    }

    #[test]
    fn maps_rdp_printable_and_extended_keys() {
        assert!(matches!(
            rdp_key_event(true, u32::from('A')).unwrap(),
            FastPathInputEvent::UnicodeKeyboardEvent(flags, code)
                if flags.is_empty() && code == u16::from(b'A')
        ));
        assert!(matches!(
            rdp_key_event(false, 0xff51).unwrap(),
            FastPathInputEvent::KeyboardEvent(flags, 0x4b)
                if flags.contains(KeyboardFlags::RELEASE | KeyboardFlags::EXTENDED)
        ));
    }
}
