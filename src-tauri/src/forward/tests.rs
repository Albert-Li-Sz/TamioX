use super::*;
use std::sync::mpsc::TryRecvError;

fn route(id: &str, remote: bool, listen: u16) -> Arc<Route> {
    Arc::new(Route {
        rule: Forward {
            id: id.into(),
            host: "host".into(),
            remote,
            listen,
            destination: "127.0.0.1".into(),
            port: 8080,
            ..Default::default()
        },
        host: Host {
            id: "host".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "user".into(),
            ..Default::default()
        },
        pin: "SHA256:test".into(),
        identities: Vec::new(),
    })
}

pub(super) fn check_rebind(login: &ssh::Login) -> Result<()> {
    for remote in [false, true] {
        // Both ends of the disposable SSH fixture run on this machine. A real
        // occupied socket forces both local and server-side bind failures.
        let occupied = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let port = occupied.local_addr()?.port();
        let mut occupied = Some(occupied);
        let route = route("recovery", remote, port);
        let mut registry = Registry::default();
        let cancel = registry.reserve(route.clone())?;
        let (tx, rx) = mpsc::channel();
        let mut ready = Some(tx);
        let mut attempt = 0;
        run_rounds(
            &route.rule,
            &cancel,
            &mut ready,
            Duration::from_millis(10),
            || {
                attempt += 1;
                ensure!(attempt <= 3, "The released port did not recover");
                let session = match attempt {
                    1 => Err(io::Error::from(io::ErrorKind::ConnectionRefused).into()),
                    2 => login.connect(),
                    _ => {
                        drop(occupied.take());
                        login.connect()
                    }
                };
                open_round(session, &route.rule, &cancel)
            },
            |stage, port, error| {
                let status = registry.update("recovery", stage, port, error)?;
                if stage == Stage::Running {
                    drop(registry.cancel(|_| true));
                }
                Ok(status)
            },
        )?;
        assert_eq!(attempt, 3);
        assert_eq!(rx.try_recv()??.state, Stage::Reconnecting);
        let states = registry.updates.iter().map(|s| s.state).collect::<Vec<_>>();
        assert_eq!(
            states,
            [
                Stage::Starting,
                Stage::Reconnecting,
                Stage::Reconnecting,
                Stage::Running,
                Stage::Stopping
            ]
        );
        assert_eq!(registry.updates[3].port, Some(port));
        assert!(registry.updates[3].error.is_none());
        registry.finish("recovery", None);
    }
    Ok(())
}

#[test]
fn draft_route_cannot_start_until_the_target_port_is_set() -> Result<()> {
    use crate::store::Edit;
    use uuid::Uuid;

    let mut vault = Vault::default();
    let host = Host {
        id: Uuid::new_v4().to_string(),
        name: "Test".into(),
        address: "example.invalid".into(),
        username: "user".into(),
        port: 22,
        auth: Auth::None,
        ..Default::default()
    };
    vault.edit(Edit::Host(host.clone()), None)?;
    vault
        .catalog
        .known
        .insert(host.endpoint(), crate::keys::fingerprint(b"test"));
    let login = vault.login(&host.id)?;
    for remote in [false, true] {
        let mut rule = Forward {
            id: Uuid::new_v4().to_string(),
            host: host.id.clone(),
            remote,
            destination: "localhost".into(),
            ..Default::default()
        };
        vault.edit(Edit::ForwardDraft(rule.clone()), None)?;
        assert!(Route::new(&vault, rule.clone(), &login).is_err());
        rule.port = 443;
        vault.edit(Edit::Forward(rule.clone()), None)?;
        let route = Route::new(&vault, rule.clone(), &login)?;
        assert!(route.current(&vault.catalog));
        rule.port = 0;
        vault.edit(Edit::ForwardDraft(rule), None)?;
        assert!(!route.current(&vault.catalog));
    }
    Ok(())
}

#[test]
fn offline_start_and_busy_rebind_recover_without_restart() -> Result<()> {
    let occupied = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let port = occupied.local_addr()?.port();
    let route = route("retry", false, port);
    let mut registry = Registry::default();
    let cancel = registry.reserve(route.clone())?;
    let (tx, rx) = mpsc::channel();
    let mut ready = Some(tx);
    for session in [
        Err(io::Error::from(io::ErrorKind::ConnectionRefused).into()),
        Ok(Session::new()?),
    ] {
        let Round::Retry(error) = open_round(session, &route.rule, &cancel)? else {
            panic!("transient connection and bind errors should retry");
        };
        let status =
            registry.update("retry", Stage::Reconnecting, None, Some(error.to_string()))?;
        notify_start(&mut ready, status)?;
    }
    let initial = rx.try_recv()??;
    assert_eq!(initial.state, Stage::Reconnecting);
    assert!(initial.error.is_some());
    assert!(initial.port.is_none());
    assert!(matches!(rx.try_recv(), Err(TryRecvError::Disconnected)));
    assert_eq!(
        registry.entries["retry"].status.error.as_deref(),
        Some("Forwarding port already in use")
    );
    drop(occupied);
    let Round::Bound(_session, listener) = open_round(Ok(Session::new()?), &route.rule, &cancel)?
    else {
        panic!("the forwarding port should be available again");
    };
    let status = registry.update("retry", Stage::Running, Some(listener.port()), None)?;
    assert_eq!(status.port, Some(port));
    assert!(status.error.is_none());
    let wait = registry.cancel(|_| true);
    drop(listener);
    registry.finish("retry", None);
    wait_for_stop(wait)?;
    assert!(std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok());
    Ok(())
}

#[test]
fn cancelled_or_untrusted_round_never_binds_or_retries() -> Result<()> {
    let route = route("retry", false, 0);
    let (stop, cancel) = mpsc::channel();
    for error in [
        anyhow!("Host key changed"),
        anyhow!("Authentication failed"),
        io::Error::from(io::ErrorKind::PermissionDenied).into(),
    ] {
        assert!(open_round(Err(error), &route.rule, &cancel).is_err());
    }
    drop(stop);
    assert!(matches!(
        open_round(Ok(Session::new()?), &route.rule, &cancel)?,
        Round::Cancelled
    ));
    Ok(())
}

#[test]
fn mcp_retries_reuse_only_the_approved_active_route() -> Result<()> {
    let first = route("rule", false, 8080);
    let mut registry = Registry::default();
    let mut catalog = Catalog::default();
    catalog.hosts.push(first.host.clone());
    catalog.forwards.push(first.rule.clone());
    catalog
        .known
        .insert(first.host.endpoint(), first.pin.clone());
    let Reservation::New(cancel) = registry.start(first.clone(), Some(&catalog))? else {
        panic!("first start must launch a listener");
    };
    for state in [Stage::Starting, Stage::Reconnecting, Stage::Running] {
        let port = (state == Stage::Running).then_some(8080);
        let expected = registry.update("rule", state, port, None)?;
        let Reservation::Existing(status) = registry.start(first.clone(), Some(&catalog))? else {
            panic!("the same MCP start must reuse the active worker");
        };
        assert_eq!(status, expected);
        assert!(!transport::cancelled(&cancel));
        assert!(registry.start(first.clone(), None).is_err());
    }
    let mut changed = catalog.clone();
    changed.forwards[0].listen = 9191;
    assert!(registry.start(first.clone(), Some(&changed)).is_err());
    assert!(registry
        .start(route("rule", false, 9191), Some(&changed))
        .is_err());
    changed = catalog.clone();
    changed.known.clear();
    assert!(registry.start(first.clone(), Some(&changed)).is_err());
    let wait = registry.cancel(|_| true);
    assert!(registry.start(first.clone(), Some(&catalog)).is_err());
    registry.finish("rule", None);
    wait_for_stop(wait)?;
    assert!(matches!(
        registry.start(first, Some(&catalog))?,
        Reservation::New(_)
    ));
    Ok(())
}

#[test]
fn duplicate_rules_and_bound_ports_are_exclusive() {
    let mut registry = Registry::default();
    let _one = registry.reserve(route("a", false, 0)).unwrap();
    assert!(registry.reserve(route("a", false, 0)).is_err());
    let _two = registry.reserve(route("b", false, 0)).unwrap();
    let status = registry
        .update("a", Stage::Running, Some(9090), None)
        .unwrap();
    assert_eq!(status.port, Some(9090));
    assert!(registry.reserve(route("c", false, 9090)).is_err());
    let _remote = registry.reserve(route("d", true, 9090)).unwrap();
    assert!(registry.reserve(route("e", true, 9090)).is_err());
    let mut different = route("e", true, 9090);
    Arc::get_mut(&mut different).unwrap().host.address = "another.invalid".into();
    assert!(registry.reserve(different).is_ok());
}

#[test]
fn stopping_dynamic_listener_holds_its_port_until_release() -> Result<()> {
    let mut registry = Registry::default();
    let _cancel = registry.reserve(route("dynamic", false, 0))?;
    registry.update("dynamic", Stage::Running, Some(9090), None)?;
    let wait = registry.cancel(|_| true);
    assert!(registry.entries["dynamic"].status.port.is_none());
    assert!(registry.reserve(route("fixed", false, 9090)).is_err());
    registry.finish("dynamic", None);
    wait_for_stop(wait)?;
    assert!(registry.reserve(route("fixed", false, 9090)).is_ok());
    Ok(())
}

#[test]
fn stop_cannot_be_undone_by_a_late_ready_event() {
    let mut registry = Registry::default();
    let first = registry.reserve(route("a", false, 8080)).unwrap();
    let second = registry.reserve(route("b", true, 8080)).unwrap();
    let wait = registry.cancel(|route| route.rule.id == "a");
    assert!(transport::cancelled(&first));
    assert!(!transport::cancelled(&second));
    assert_eq!(registry.entries["a"].status.state, Stage::Stopping);
    assert!(registry
        .update("a", Stage::Running, Some(8080), None)
        .is_err());
    assert!(registry.reserve(route("a", false, 8080)).is_err());
    let all = registry.cancel(|_| true);
    assert!(transport::cancelled(&second));
    registry.finish("a", Some("Cancelled during startup".into()));
    assert!(wait_for_stop(wait).is_ok());
    assert_eq!(all.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(registry.updates.last().unwrap().state, Stage::Stopped);
    assert!(registry.updates.last().unwrap().error.is_none());
    registry.finish("b", None);
    assert!(wait_for_stop(all).is_ok());
    assert!(registry.entries.is_empty());
    assert!(wait_for_stop(registry.cancel(|_| true)).is_ok());
    assert!(registry.reserve(route("a", false, 8080)).is_ok());
}

#[test]
fn errors_release_reservations_and_preserve_the_reason() {
    let mut registry = Registry::default();
    let _first = registry.reserve(route("a", false, 8080)).unwrap();
    registry.finish("a", Some("Listen failed".into()));
    let failed = &registry.entries["a"].status;
    assert_eq!(failed.state, Stage::Failed);
    assert_eq!(failed.error.as_deref(), Some("Listen failed"));
    assert!(!failed.active());
    let _next = registry.reserve(route("a", false, 8080)).unwrap();
    registry
        .update("a", Stage::Reconnecting, None, Some("Disconnected".into()))
        .unwrap();
    assert!(registry.entries["a"].status.active());
    let status = registry
        .update("a", Stage::Running, Some(8080), None)
        .unwrap();
    assert_eq!(
        serde_json::to_value(status).unwrap(),
        serde_json::json!({
            "id":"a","state":"running","port":8080,"error":null
        })
    );
}

#[test]
fn application_exit_cancels_retries_and_refuses_new_requests() {
    let state = Forwards::default();
    let mut registry = state.0.lock().unwrap();
    let cancel = registry.reserve(route("a", false, 0)).unwrap();
    registry
        .update("a", Stage::Reconnecting, None, None)
        .unwrap();
    drop(registry);
    state.close();
    assert!(transport::cancelled(&cancel));
    let mut registry = state.0.lock().unwrap();
    assert!(registry.entries.is_empty());
    assert!(registry.reserve(route("a", false, 0)).is_err());
}

#[test]
fn removed_rules_changed_targets_and_revoked_trust_cancel_a_route() {
    let route = route("a", false, 0);
    let mut catalog = Catalog::default();
    catalog.hosts.push(route.host.clone());
    catalog.forwards.push(route.rule.clone());
    catalog
        .known
        .insert(route.host.endpoint(), route.pin.clone());
    assert!(route.current(&catalog));
    catalog.hosts[0].last_used = 42;
    assert!(route.current(&catalog));
    catalog.hosts[0].username.push('2');
    assert!(!route.current(&catalog));
    catalog.hosts[0] = route.host.clone();
    catalog.forwards[0].port += 1;
    assert!(!route.current(&catalog));
    catalog.forwards[0] = route.rule.clone();
    catalog.known.clear();
    assert!(!route.current(&catalog));
    catalog
        .known
        .insert(route.host.endpoint(), route.pin.clone());
    catalog.forwards.clear();
    assert!(!route.current(&catalog));
}

#[test]
fn reconnects_do_not_pick_up_new_automatic_identities() {
    let mut route = route("a", false, 0);
    Arc::get_mut(&mut route).unwrap().host.auth = Auth::Auto;
    let mut catalog = Catalog::default();
    catalog.hosts.push(route.host.clone());
    catalog.forwards.push(route.rule.clone());
    catalog
        .known
        .insert(route.host.endpoint(), route.pin.clone());
    catalog.identities.push(Identity::default());
    assert!(route.current(&catalog));
    catalog.identities[0].automatic = true;
    assert!(!route.current(&catalog));
}
