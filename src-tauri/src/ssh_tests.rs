use super::*;
use crate::store::{Identity, Vault};
use serde_json::json;

#[test]
fn metric_script_parses_on_posix_shell() {
    #[cfg(unix)]
    assert!(std::process::Command::new("/bin/sh")
        .args(["-n", "-c", METRICS])
        .status()
        .unwrap()
        .success());
}
#[test]
#[ignore = "requires a disposable loopback SSH fixture"]
fn loopback() {
    let mut login = Login {
        host: Host {
            address: "127.0.0.1".into(),
            port: std::env::var("TAMIO_TEST_PORT").unwrap().parse().unwrap(),
            username: std::env::var("TAMIO_TEST_USER").unwrap(),
            auth: Auth::Key,
            ..Default::default()
        },
        secret: Credential {
            value: std::env::var("TAMIO_TEST_KEY").unwrap(),
            passphrase: String::new(),
        },
        pin: None,
        auto: Vec::new(),
        timeout: Duration::from_secs(12),
    };
    login.secret.import_key(&std::env::temp_dir()).unwrap();
    assert!(login.connect().is_err());
    let pin = login.probe().unwrap();
    login.pin = Some("SHA256:wrong".into());
    assert!(login.connect().is_err());
    login.pin = Some(pin);
    let session = login.connect().unwrap();
    assert_eq!(exec(&session, "printf 'ok'").unwrap(), "ok");
    let output = exec(&session, METRICS).unwrap();
    for k in ["cpu=", "disk=", "memory=", "os=", "rx=", "tx="] {
        assert!(output.contains(k), "Missing {k}");
    }
    let sftp = session.sftp().unwrap();
    assert!(sftp
        .realpath(std::path::Path::new("."))
        .unwrap()
        .is_absolute());
    let mut shell = session.channel_session().unwrap();
    shell.request_pty("xterm-256color", None, None).unwrap();
    shell.shell().unwrap();
    use std::io::Write;
    shell
        .write_all(b"printf 'term%s\\n' ready\nexit\n")
        .unwrap();
    let mut text = String::new();
    shell.read_to_string(&mut text).unwrap();
    assert!(text.contains("termready"));
    crate::session::check_loopback(&login);
    crate::agent_tools::check_loopback(&login);
    crate::forward::check_loopback(&login);
}
#[test]
#[ignore = "requires a verified remote host and SSH agent"]
fn verified_remote() -> Result<()> {
    let login = Login {
        host: Host {
            address: std::env::var("TAMIO_REMOTE_ADDR")?,
            port: std::env::var("TAMIO_REMOTE_PORT")?.parse()?,
            username: std::env::var("TAMIO_REMOTE_USER")?,
            auth: Auth::Agent,
            ..Default::default()
        },
        secret: Credential::default(),
        pin: Some(std::env::var("TAMIO_REMOTE_PIN")?),
        auto: Vec::new(),
        timeout: Duration::from_secs(12),
    };
    let session = login.connect()?;
    let mut terminal = session.channel_session()?;
    terminal.request_pty("xterm-256color", None, None)?;
    terminal.exec("printf tamio")?;
    let mut output = String::new();
    terminal.read_to_string(&mut output)?;
    ensure!(output.trim() == "tamio", "Unexpected PTY response");
    let status = exec(&session, METRICS)?;
    for key in [
        "cpu", "memory", "disk", "load", "cores", "uptime", "rx", "tx", "ram", "capacity",
    ] {
        let value = status
            .lines()
            .find_map(|s| s.strip_prefix(&format!("{key}=")))
            .context(format!("Missing {key}"))?;
        ensure!(value.parse::<f64>()?.is_finite(), "Invalid {key}");
    }
    crate::monitor::verify_read_only(&session)?;
    let report = crate::monitor::metrics(&session)?;
    for key in ["cpu", "memory", "ram", "capacity"] {
        ensure!(report[key].is_number(), "Missing detailed metric {key}");
    }
    for key in ["interfaces", "disks", "gpus", "coreUsage"] {
        ensure!(report[key].is_array(), "Missing detailed collection {key}");
    }
    let sftp = session.sftp()?;
    ensure!(
        sftp.stat(std::path::Path::new("."))?.is_dir(),
        "SFTP unavailable"
    );
    Ok(())
}

fn sample(auth: Auth) -> Host {
    Host {
        id: uuid::Uuid::new_v4().to_string(),
        name: "Synthetic".into(),
        username: "test".into(),
        address: "example.test".into(),
        port: 2200,
        auth,
        ..Default::default()
    }
}

fn synthetic_credential() -> Credential {
    Credential {
        value: uuid::Uuid::new_v4().to_string(),
        passphrase: String::new(),
    }
}

#[test]
fn retries_are_limited_to_transport_errors() {
    for code in [-2, -3, -7, -9, -13, -30, -43, -45] {
        let error = ssh2::Error::from_errno(ssh2::ErrorCode::Session(code));
        assert!(retryable(
            &anyhow::Error::from(error).context("SSH handshake failed")
        ));
    }
    for code in [-10, -18, -19, -42, -48] {
        assert!(!retryable(
            &ssh2::Error::from_errno(ssh2::ErrorCode::Session(code)).into()
        ));
    }
    assert!(!retryable(&anyhow::anyhow!(CHANGED_KEY)));
    assert!(retryable(&timed_out().into()));
}

#[test]
fn timeout_preference_is_bounded_and_includes_dns_and_tcp() -> Result<()> {
    let mut vault = Vault::default();
    let host = sample(Auth::None);
    vault.edit(Edit::Host(host.clone()), None)?;
    assert_eq!(vault.login(&host.id)?.timeout, Duration::from_secs(5));
    vault.local.insert("timeout".into(), json!(19));
    assert_eq!(vault.login(&host.id)?.timeout, Duration::from_secs(19));
    for (requested, seconds) in [(1, 2), (12, 12), (100, 30)] {
        vault
            .local
            .insert("preferences".into(), json!({"timeout":requested}));
        assert_eq!(vault.login(&host.id)?.timeout, Duration::from_secs(seconds));
    }
    let fixture = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    let deadline = Instant::now();
    assert!(
        tcp_until("127.0.0.1", fixture.local_addr()?.port(), deadline)
            .is_err_and(|e| retryable(&e))
    );
    Ok(())
}

#[test]
fn local_grants_do_not_travel_with_hosts_or_survive_a_target_change() -> Result<()> {
    let mut vault = Vault::default();
    let mut host = sample(Auth::Agent);
    host.agent_socket = "1password".into();
    host.proxy = "echo %h %p".into();
    vault.edit(Edit::Host(host.clone()), None)?;
    assert!(vault.login(&host.id).is_err());
    permit_proxy(&mut vault, &host)?;
    assert!(vault.login(&host.id).is_err());
    permit_agent(&mut vault, &host.id, &host.agent_socket)?;
    let login = vault.login(&host.id)?;
    assert!(login.pin.is_none());
    // No host key means even an approved proxy must not run during connect.
    assert!(login
        .connect()
        .is_err_and(|e| e.to_string() == "Verify the host key first"));
    let mut moved = vault.clone();
    moved.local.clear();
    assert!(moved.login(&host.id).is_err());
    host.port += 1;
    vault.edit(Edit::Host(host.clone()), None)?;
    assert!(!proxy_permitted(&vault, &host));
    assert!(!agent_permitted(&vault, &host.id, &host.agent_socket));
    assert!(vault.login(&host.id).is_err());
    Ok(())
}

#[test]
fn auto_uses_only_approved_shared_identities_in_name_order() -> Result<()> {
    let mut vault = Vault::default();
    let mut host = sample(Auth::Auto);
    host.username.clear();
    vault.edit(Edit::Host(host.clone()), None)?;
    assert!(vault.login(&host.id).is_err());
    permit_auto(&mut vault, &host)?;
    vault.edit(
        Edit::Host(sample(Auth::Password)),
        Some(synthetic_credential()),
    )?;
    assert!(vault.login(&host.id).is_err());
    for (name, enabled) in [("zulu", true), ("bravo", false), ("alpha", true)] {
        let identity = Identity {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.into(),
            username: name.into(),
            auth: Auth::Password,
            automatic: enabled,
            ..Default::default()
        };
        vault.edit_manual(Edit::Identity(identity), Some(synthetic_credential()), true)?;
    }
    let login = vault.login(&host.id)?;
    assert_eq!(
        login
            .auto
            .iter()
            .map(|i| i.username.as_str())
            .collect::<Vec<_>>(),
        ["alpha", "zulu"]
    );
    host.username = "server-user".into();
    vault.edit(Edit::Host(host.clone()), None)?;
    assert!(vault.login(&host.id).is_err());
    permit_auto(&mut vault, &host)?;
    let login = vault.login(&host.id)?;
    assert!(login.auto.iter().all(|i| i.username == host.username));
    let mut changed = vault.clone();
    changed.catalog.hosts[0].last_used = 12345;
    changed.catalog.hosts[0].banner = "SSH-2.0-Example".into();
    assert!(changed.login(&host.id)? == login);
    changed.catalog.identities[0].automatic = false;
    assert!(changed.login(&host.id)? != login);
    Ok(())
}

#[test]
fn editor_probes_before_auth_and_saves_only_the_verified_snapshot() -> Result<()> {
    let store = Store::memory_store()?;
    let mut host = sample(Auth::Password);
    host.proxy = "echo %h %p".into();
    let secret = synthetic_credential();
    let pin = crate::keys::fingerprint(b"test key");
    let verify = |login: &Login| -> Result<(String, String)> {
        assert!(login.pin.is_none());
        Ok((pin.clone(), "SSH-2.0-Example".into()))
    };
    let probe = verify_and_save(
        &store,
        host.clone(),
        Some(secret.clone()),
        true,
        None,
        verify,
    )?;
    assert!(probe.catalog.is_none() && probe.fingerprint == pin);
    assert!(store.revision()?.is_none());
    let failed = verify_and_save(
        &store,
        host.clone(),
        Some(secret.clone()),
        true,
        Some(pin.clone()),
        |login| {
            assert!(login.pin.as_ref() == Some(&pin));
            bail!("Authentication failed")
        },
    );
    assert!(failed.is_err() && store.revision()?.is_none());
    let verified = verify_and_save(
        &store,
        host.clone(),
        Some(secret.clone()),
        true,
        Some(pin.clone()),
        |login| {
            assert!(login.pin.as_ref() == Some(&pin) && login.secret == secret);
            Ok((pin.clone(), "SSH-2.0-Example".into()))
        },
    )?;
    let reply = serde_json::to_string(&verified)?;
    assert!(!reply.contains(&secret.value));
    let catalog = verified.catalog.unwrap();
    assert!(catalog.known.get(&host.endpoint()) == Some(&pin));
    assert_eq!(catalog.hosts[0].banner, "SSH-2.0-Example");
    assert!(catalog.hosts[0].last_used > 0);
    assert!(store.snapshot()?.login(&host.id)?.secret == secret);
    let revision = store.revision()?;
    let wrong = crate::keys::fingerprint(b"different");
    let changed = verify_and_save(&store, host, None, false, Some(wrong), |_| unreachable!());
    assert!(changed.is_err() && store.revision()? == revision);
    Ok(())
}

#[test]
fn concurrent_edits_prevent_verified_snapshot_from_overwriting_new_data() -> Result<()> {
    let store = Store::memory_store()?;
    let host = sample(Auth::None);
    let pin = crate::keys::fingerprint(b"key");
    let result = verify_and_save(&store, host.clone(), None, false, Some(pin.clone()), |_| {
        store.update(|vault| vault.edit(Edit::Host(sample(Auth::None)), None))?;
        Ok((pin, String::new()))
    });
    assert!(result.is_err());
    let saved = store.snapshot()?;
    assert!(saved.host(&host.id).is_err());
    assert_eq!(saved.catalog.hosts.len(), 1);
    assert!(saved.catalog.known.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_stalled_proxy_expires_without_triggering_reconnect() -> Result<()> {
    let mut vault = Vault::default();
    let mut host = sample(Auth::None);
    host.proxy = "exec /bin/sleep 12".into();
    vault.edit_manual(Edit::Host(host.clone()), None, true)?;
    let mut login = vault.login(&host.id)?;
    login.timeout = Duration::from_millis(150);
    let start = Instant::now();
    assert!(login.probe().is_err_and(|e| !retryable(&e)));
    assert!(start.elapsed() < Duration::from_secs(5));
    Ok(())
}

#[test]
fn expected_connection_requires_the_original_target_user_and_saved_pin() -> Result<()> {
    let mut vault = Vault::default();
    let host = sample(Auth::None);
    vault.edit(Edit::Host(host.clone()), None)?;
    let pin = crate::keys::fingerprint(b"bound target");
    let expected: Expected = serde_json::from_value(json!({
        "host": host.id, "endpoint": host.endpoint(), "username": host.username, "pin": pin,
    }))?;
    let mut login = vault.login(&host.id)?;
    assert!(expected.check(&login).is_err());
    login.pin = Some(pin);
    expected.check(&login)?;
    for change in ["host", "address", "port", "username", "pin"] {
        let mut edited = login.clone();
        match change {
            "host" => edited.host.id = uuid::Uuid::new_v4().to_string(),
            "address" => edited.host.address = "elsewhere.test".into(),
            "port" => edited.host.port += 1,
            "username" => edited.host.username.push_str("-different"),
            _ => edited.pin = Some(crate::keys::fingerprint(b"changed")),
        }
        assert!(
            expected.check(&edited).is_err_and(|e| !retryable(&e)),
            "{change}"
        );
    }
    Ok(())
}

#[test]
fn a_bound_user_is_checked_before_any_authentication_attempt() -> Result<()> {
    let mut vault = Vault::default();
    let mut host = sample(Auth::None);
    vault.edit(Edit::Host(host.clone()), None)?;
    let login = vault.login(&host.id)?;
    for user in ["", "TEST", "another"] {
        assert!(login
            .connect_as(Some(user))
            .is_err_and(|e| e.to_string() == CHANGED_ACCOUNT));
    }
    host.auth = Auth::Auto;
    host.username.clear();
    let identity = Identity {
        id: uuid::Uuid::new_v4().to_string(),
        name: "Automatic".into(),
        username: "test".into(),
        auth: Auth::Password,
        automatic: true,
        ..Default::default()
    };
    vault.edit_manual(Edit::Identity(identity), Some(synthetic_credential()), true)?;
    vault.edit_manual(Edit::Host(host.clone()), None, true)?;
    let mut login = vault.login(&host.id)?;
    for user in ["", "TEST", "another"] {
        assert!(login
            .connect_as(Some(user))
            .is_err_and(|e| e.to_string() == CHANGED_ACCOUNT));
    }
    // Matching the actual identity still requires a pin. No network is used.
    assert!(login
        .connect_as(Some("test"))
        .is_err_and(|e| e.to_string() == "Verify the host key first"));
    let pin = crate::keys::fingerprint(b"automatic");
    login.pin = Some(pin.clone());
    let mut expected = Expected {
        endpoint: host.endpoint(),
        host: host.id,
        username: String::new(),
        pin,
        account: None,
    };
    expected.check(&login)?;
    let mut different = login.auto[0].clone();
    different.username = "another".into();
    login.auto.insert(0, different);
    expected.account = Some("test".into());
    let bound = expected.bind(login.clone())?;
    assert!(bound.auto.len() == 1 && bound.auto[0].username == "test");
    for unavailable in ["", "unconfigured"] {
        expected.account = Some(unavailable.into());
        assert!(expected.bind(login.clone()).is_err_and(|e| !retryable(&e)));
    }
    expected.username = "test".into();
    assert!(expected.check(&login).is_err());
    Ok(())
}
