//! A manual snippet run uses a fresh exec channel for each reviewed server.
//! It never opens a shell, runs a startup snippet or asks an agent to execute.

use crate::{
    session::{stopped, Event, Input, Jobs},
    store::{Auth, Host, Identity, Snippet, Vault},
    Reply,
};
use anyhow::{ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use ssh2::{ExtendedData, Session};
use std::{
    io::{self, Read},
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use tauri::{ipc::Channel, AppHandle, Manager, WebviewWindow};

#[derive(Deserialize)]
pub(crate) struct Run {
    host: Host,
    identities: Vec<Identity>,
    fingerprint: String,
    snippet: Snippet,
}

const CHANGED: &str = "The command, server or host key changed. Review this run again.";

impl Run {
    // A queued server can be edited, removed or re-pinned while another one runs.
    // Check against the same vault snapshot that will supply the credentials.
    fn validate(&self, vault: &Vault) -> Result<()> {
        ensure!(
            !self.snippet.code.trim().is_empty() && !self.snippet.code.contains('\0'),
            "This snippet has no valid command to run."
        );
        let host = vault.host(&self.host.id)?;
        ensure!(
            host.name == self.host.name
                && host.address == self.host.address
                && host.port == self.host.port
                && host.username == self.host.username
                && host.proxy == self.host.proxy
                && host.auth == self.host.auth
                && host.auth != Auth::Pending
                && host.identity == self.host.identity
                && host.agent_socket == self.host.agent_socket
                && host.agent_key == self.host.agent_key
                && !self.fingerprint.is_empty()
                && vault.catalog.known.get(&host.endpoint()) == Some(&self.fingerprint)
                && vault
                    .catalog
                    .snippets
                    .iter()
                    .any(|s| s.id == self.snippet.id
                        && s.name == self.snippet.name
                        && s.code == self.snippet.code),
            CHANGED
        );
        // Automatic and shared identities can supply the effective SSH username.
        let identities = vault
            .catalog
            .identities
            .iter()
            .filter(|identity| match host.auth {
                Auth::Identity => host.identity == identity.id,
                Auth::Auto => identity.automatic,
                _ => false,
            });
        ensure!(identities.eq(&self.identities), CHANGED);
        Ok(())
    }
}

#[tauri::command]
pub(crate) fn batch_snippet(
    window: WebviewWindow,
    app: AppHandle,
    id: String,
    request: Run,
    events: Channel<Event>,
) -> Reply<()> {
    if window.label() != "main" {
        return Err("Run snippets in the desktop window.".into());
    }
    let jobs = app.state::<Jobs>().inner().clone();
    jobs.start(id, events, move |rx, events| {
        let vault = crate::snapshot(&app)?;
        request.validate(&vault)?;
        if stopped(rx) {
            return Ok(());
        }
        let login = vault.login(&request.host.id)?;
        drop(vault);
        let session = login.connect()?;
        execute(&session, &request.snippet.code, rx, |event| {
            events.send(event)?;
            Ok(())
        })
    })
    .map_err(crate::message)
}

fn execute(
    session: &Session,
    command: &str,
    rx: &Receiver<Input>,
    mut emit: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    if stopped(rx) {
        return Ok(());
    }
    let mut channel = session.channel_session()?;
    channel.handle_extended_data(ExtendedData::Merge)?;
    if stopped(rx) {
        return Ok(());
    }
    channel.exec(command)?;
    // This read-only result pane has no stdin. Let commands waiting for input exit.
    channel.send_eof()?;
    emit(Event::Ready)?;
    session.set_blocking(false);
    let mut keepalive = Instant::now();
    let mut buf = [0; 32768];
    loop {
        if stopped(rx) {
            let _ = channel.close();
            return Ok(());
        }
        if keepalive.elapsed() >= Duration::from_secs(25) {
            match session.keepalive_send() {
                Ok(_) => keepalive = Instant::now(),
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => {}
                Err(e) => return Err(e.into()),
            }
        }
        match channel.read(&mut buf) {
            Ok(0) if channel.eof() => match channel.wait_close() {
                Ok(()) => break,
                Err(e) if e.code() == ssh2::ErrorCode::Session(-37) => {}
                Err(e) => return Err(e.into()),
            },
            Ok(0) => {}
            Ok(n) => emit(Event::Data(STANDARD.encode(&buf[..n])))?,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        // Bound IPC traffic from fast writers while still waking promptly on Stop.
        if matches!(
            rx.recv_timeout(Duration::from_millis(12)),
            Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected)
        ) {
            let _ = channel.close();
            return Ok(());
        }
    }
    ensure!(
        channel.exit_signal()?.exit_signal.is_none(),
        "The remote command ended on a signal."
    );
    emit(Event::Status(channel.exit_status()?.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Vault, Run) {
        let mut vault = Vault::default();
        let host = Host {
            id: "host".into(),
            address: "host.test".into(),
            port: 22,
            username: "guest".into(),
            auth: Auth::Identity,
            identity: "login".into(),
            ..Default::default()
        };
        let snippet = Snippet {
            id: "snippet".into(),
            code: "printf hello\n".into(),
            ..Default::default()
        };
        let fingerprint = "SHA256:example".to_string();
        vault
            .catalog
            .known
            .insert(host.endpoint(), fingerprint.clone());
        vault.catalog.hosts.push(host.clone());
        vault.catalog.snippets.push(snippet.clone());
        vault.catalog.identities.push(Identity {
            id: "login".into(),
            ..Default::default()
        });
        let request = Run {
            host,
            identities: vault.catalog.identities.clone(),
            fingerprint,
            snippet,
        };
        (vault, request)
    }

    #[test]
    fn only_the_reviewed_command_and_login_are_accepted() {
        let (mut vault, request) = fixture();
        vault.catalog.hosts[0].last_used = 1;
        request.validate(&vault).unwrap();
        let rejected = |edit: fn(&mut Vault)| {
            let mut changed = vault.clone();
            edit(&mut changed);
            assert!(request.validate(&changed).is_err());
        };
        rejected(|v| v.catalog.snippets[0].code.push(' '));
        rejected(|v| v.catalog.snippets.clear());
        rejected(|v| v.catalog.hosts[0].username.push('x'));
        rejected(|v| v.catalog.hosts[0].proxy = "other".into());
        rejected(|v| v.catalog.hosts[0].port = 2222);
        rejected(|v| v.catalog.hosts.clear());
        rejected(|v| v.catalog.identities[0].username.push('x'));
        rejected(|v| v.catalog.known.clear());
        rejected(|v| v.catalog.known.values_mut().next().unwrap().push('x'));
    }

    #[test]
    fn changes_to_the_automatic_login_list_require_review() {
        let (mut vault, mut request) = fixture();
        request.host.auth = Auth::Auto;
        vault.catalog.hosts[0] = request.host.clone();
        request.identities[0].automatic = true;
        vault.catalog.identities = request.identities.clone();
        request.validate(&vault).unwrap();
        vault.catalog.identities[0].automatic = false;
        assert!(request.validate(&vault).is_err());
    }

    #[test]
    fn reject_empty_and_nul_commands_even_when_saved() {
        for code in [" \n", "echo ok\0echo more"] {
            let (mut vault, mut request) = fixture();
            request.snippet.code = code.into();
            vault.catalog.snippets[0].code = code.into();
            assert!(request.validate(&vault).is_err());
        }
    }

    #[test]
    #[ignore = "requires a disposable loopback SSH fixture"]
    fn loopback_batch_exit_output_and_stop() -> Result<()> {
        use crate::store::Credential;
        use std::sync::mpsc;
        let (mut vault, mut request) = fixture();
        let host = &mut request.host;
        host.address = "127.0.0.1".into();
        host.port = std::env::var("TAMIO_TEST_PORT")?.parse()?;
        host.username = std::env::var("TAMIO_TEST_USER")?;
        host.auth = Auth::Key;
        host.identity.clear();
        request.identities.clear();
        vault.catalog.hosts[0] = host.clone();
        let mut credential = Credential {
            value: std::env::var("TAMIO_TEST_KEY")?,
            passphrase: String::new(),
        };
        credential.import_key(&std::env::temp_dir())?;
        vault.credentials.insert(host.id.clone(), credential);
        request.fingerprint = vault.login(&host.id)?.probe()?;
        vault
            .catalog
            .known
            .insert(host.endpoint(), request.fingerprint.clone());
        for (code, expected) in [
            ("cat; printf ok; printf err >&2; exit 7", Some("7")),
            ("printf ok; printf err >&2", Some("0")),
            ("sleep 5", None),
        ] {
            request.snippet.code = code.into();
            vault.catalog.snippets[0] = request.snippet.clone();
            request.validate(&vault)?;
            let session = vault.login(&request.host.id)?.connect()?;
            let (tx, rx) = mpsc::channel();
            let mut output = Vec::new();
            let mut status = None;
            let started = Instant::now();
            execute(&session, code, &rx, |event| {
                match event {
                    Event::Ready if expected.is_none() => tx.send(Input::Stop).unwrap(),
                    Event::Status(value) => status = Some(value),
                    Event::Data(data) => output.extend(STANDARD.decode(data)?),
                    _ => {}
                }
                Ok(())
            })?;
            assert_eq!(status.as_deref(), expected);
            if expected.is_some() {
                // SSH transports stdout and stderr separately. Either may arrive first.
                assert!(output == b"okerr" || output == b"errok");
            } else {
                assert!(started.elapsed() < Duration::from_secs(3));
            }
        }
        Ok(())
    }
}
