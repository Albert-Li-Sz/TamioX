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
