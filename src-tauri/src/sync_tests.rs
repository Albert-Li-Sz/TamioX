use super::*;
use crate::{
    agent::{RunResult, Step},
    store::{Auth, Credential, Edit, Forward, Host, HostConnection, Identity, Protocol, Snippet},
};
use serde_json::json;
use std::{fs, io::Write};
use uuid::Uuid;

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn host(name: &str) -> Host {
    Host {
        id: id(),
        name: name.into(),
        address: format!("{name}.test"),
        username: "tester".into(),
        port: 22,
        auth: Auth::None,
        ..Host::default()
    }
}

fn secret() -> Credential {
    Credential {
        value: id(),
        passphrase: String::new(),
    }
}

fn populated() -> Result<Vault> {
    let mut vault = Vault::default();
    let identity = Identity {
        id: id(),
        name: "Shared".into(),
        auth: Auth::Password,
        ..Default::default()
    };
    let snippet = Snippet {
        id: id(),
        name: "Welcome".into(),
        code: "echo welcome".into(),
        ..Default::default()
    };
    let shared = Host {
        auth: Auth::Identity,
        identity: identity.id.clone(),
        startup: snippet.id.clone(),
        ..host("alpha")
    };
    let direct = Host {
        auth: Auth::Password,
        ..host("beta")
    };
    let route = Forward {
        id: id(),
        name: "Web".into(),
        host: shared.id.clone(),
        listen: 8080,
        destination: "localhost".into(),
        port: 80,
        ..Default::default()
    };
    vault.edit(Edit::Identity(identity), Some(secret()))?;
    vault.edit(Edit::Snippet(snippet), None)?;
    vault
        .catalog
        .known
        .insert(shared.endpoint(), crate::keys::fingerprint(b"verified"));
    vault.edit(Edit::Host(shared), None)?;
    vault.edit(Edit::Host(direct), Some(secret()))?;
    vault.edit(Edit::Forward(route), None)?;
    vault.catalog.activity.push(Step {
        id: id(),
        time: 1,
        device: "Desktop".into(),
        task: "Inspect".into(),
        outcome: "OK".into(),
        results: vec![RunResult {
            tail: "界".repeat(900),
            ..Default::default()
        }],
        ..Default::default()
    });
    vault.local.insert("preferences".into(), json!({
        "theme":"dark","timeout":5,"monitor":true,"clipboardWrite":true,"redact":"none",
        "terminal":{"cursor-style":"bar","keybind":"private-binding","enquiry-response":"private-answer",
            "clipboard-paste-protection":"false"}
    }));
    vault
        .local
        .insert("mcp".into(), json!({"grants":["device-only"]}));
    Ok(vault)
}

#[test]
fn sync_third_protocol_preserves_ftp() -> Result<()> {
    let mut source = Vault::default();
    let host = Host {
        id: id(),
        name: "Mixed protocol".into(),
        address: "files.example".into(),
        username: "ssh-user".into(),
        port: 22,
        auth: Auth::Agent,
        protocols: vec![Protocol::Ssh, Protocol::Ftp, Protocol::Nfs],
        connections: vec![
            HostConnection {
                protocol: Protocol::Ftp,
                port: 21,
                username: Some("ftp-user".into()),
                auth: Some(Auth::Password),
                ..Default::default()
            },
            HostConnection {
                protocol: Protocol::Nfs,
                port: 2049,
                auth: Some(Auth::None),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let host_id = host.id.clone();
    source.edit_protocol(
        Edit::Host(host.clone()),
        Some(secret()),
        false,
        Protocol::Ftp,
    )?;
    let all = Kinds::default();
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    let mut received = Vault::default();
    document.merge(&mut source, &mut source_state, all, 1)?;
    let file = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&file)?;
    document.merge(&mut received, &mut receiving_state, all, 2)?;

    assert_eq!(
        received.host(&host_id)?.for_protocol(Protocol::Ftp).auth,
        Auth::Password
    );
    assert!(received.login_for_protocol(&host_id, Protocol::Ftp).is_ok());
    Ok(())
}

#[test]
fn sync_moves_secondary_protocol_password_with_identities_enabled() -> Result<()> {
    let mut source = Vault::default();
    let host = Host {
        id: id(),
        name: "Mixed protocol".into(),
        address: "files.example".into(),
        username: "ssh-user".into(),
        port: 22,
        auth: Auth::Agent,
        protocols: vec![Protocol::Ssh, Protocol::Ftp],
        connections: vec![HostConnection {
            protocol: Protocol::Ftp,
            port: 21,
            username: Some("ftp-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host_id = host.id.clone();
    source.edit_protocol(
        Edit::Host(host.clone()),
        Some(secret()),
        false,
        Protocol::Ftp,
    )?;
    let all = Kinds::default();
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    let mut received = Vault::default();
    document.merge(&mut source, &mut source_state, all, 1)?;
    let file = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&file)?;
    document.merge(&mut received, &mut receiving_state, all, 2)?;

    assert_eq!(
        received.host(&host_id)?.for_protocol(Protocol::Ftp).auth,
        Auth::Password
    );
    assert_eq!(
        received
            .login_for_protocol(&host_id, Protocol::Ftp)?
            .secret
            .value,
        source
            .login_for_protocol(&host_id, Protocol::Ftp)?
            .secret
            .value
    );
    Ok(())
}

#[test]
fn sync_keeps_secondary_credentials_local_when_identities_are_not_selected() -> Result<()> {
    let mut source = Vault::default();
    let host = Host {
        id: id(),
        name: "Mixed protocol".into(),
        address: "files.example".into(),
        username: "ssh-user".into(),
        port: 22,
        auth: Auth::Agent,
        protocols: vec![Protocol::Ssh, Protocol::Ftp],
        connections: vec![HostConnection {
            protocol: Protocol::Ftp,
            port: 21,
            username: Some("ftp-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host_id = host.id.clone();
    source.edit_protocol(Edit::Host(host), Some(secret()), false, Protocol::Ftp)?;
    let selected = Kinds {
        identities: false,
        ..Default::default()
    };
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    let mut received = Vault::default();
    document.merge(&mut source, &mut source_state, selected, 1)?;
    let encoded = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&encoded)?;
    document.merge(&mut received, &mut receiving_state, selected, 2)?;

    assert_eq!(
        received.host(&host_id)?.for_protocol(Protocol::Ftp).auth,
        Auth::Pending
    );
    assert!(!received
        .credentials
        .contains_key(&Vault::protocol_credential_key(&host_id, Protocol::Ftp)));
    Ok(())
}

#[test]
fn sync_preserves_secondary_no_secret_authentication() -> Result<()> {
    let mut source = Vault::default();
    let host = Host {
        id: id(),
        name: "NFS server".into(),
        address: "files.example".into(),
        username: "ssh-user".into(),
        port: 22,
        auth: Auth::Agent,
        protocols: vec![Protocol::Ssh, Protocol::Nfs],
        connections: vec![HostConnection {
            protocol: Protocol::Nfs,
            port: 2049,
            username: Some("nfs-user".into()),
            auth: Some(Auth::None),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host_id = host.id.clone();
    source.edit_protocol(Edit::Host(host), None, false, Protocol::Nfs)?;
    let all = Kinds::default();
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    let mut received = Vault::default();
    document.merge(&mut source, &mut source_state, all, 1)?;
    let encoded = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&encoded)?;
    document.merge(&mut received, &mut receiving_state, all, 2)?;

    assert_eq!(
        received.host(&host_id)?.for_protocol(Protocol::Nfs).auth,
        Auth::None
    );
    Ok(())
}

#[test]
fn sync_moves_secondary_ssh_credentials_with_identities_enabled() -> Result<()> {
    let mut source = Vault::default();
    let host = Host {
        id: id(),
        name: "FTP with SSH".into(),
        address: "files.example".into(),
        username: "ftp-user".into(),
        port: 21,
        protocol: Protocol::Ftp,
        protocols: vec![Protocol::Ftp, Protocol::Ssh],
        auth: Auth::None,
        connections: vec![HostConnection {
            protocol: Protocol::Ssh,
            port: 2222,
            username: Some("ssh-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host_id = host.id.clone();
    source.edit_protocol(Edit::Host(host), Some(secret()), false, Protocol::Ssh)?;
    let selected = Kinds::default();
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    let mut received = Vault::default();
    document.merge(&mut source, &mut source_state, selected, 1)?;
    let encoded = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&encoded)?;
    document.merge(&mut received, &mut receiving_state, selected, 2)?;

    assert_eq!(
        received.host(&host_id)?.for_protocol(Protocol::Ssh).auth,
        Auth::Password
    );
    assert_eq!(
        received
            .login_for_protocol(&host_id, Protocol::Ssh)?
            .secret
            .value,
        source
            .login_for_protocol(&host_id, Protocol::Ssh)?
            .secret
            .value
    );
    Ok(())
}

#[test]
fn sync_without_identities_preserves_a_matching_secondary_ssh_login() -> Result<()> {
    let host = Host {
        id: id(),
        name: "FTP with local SSH login".into(),
        address: "files.example".into(),
        username: "ftp-user".into(),
        port: 21,
        protocol: Protocol::Ftp,
        protocols: vec![Protocol::Ftp, Protocol::Ssh],
        auth: Auth::None,
        connections: vec![HostConnection {
            protocol: Protocol::Ssh,
            port: 2222,
            username: Some("ssh-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host_id = host.id.clone();
    let mut source = Vault::default();
    source.edit_protocol(
        Edit::Host(host.clone()),
        Some(secret()),
        false,
        Protocol::Ssh,
    )?;
    let mut received = Vault::default();
    received.edit_protocol(
        Edit::Host(host),
        Some(Credential {
            value: "local-only-secret".into(),
            passphrase: String::new(),
        }),
        false,
        Protocol::Ssh,
    )?;
    let selected = Kinds {
        identities: false,
        ..Default::default()
    };
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    document.merge(&mut source, &mut source_state, selected, 1)?;
    let encoded = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&encoded)?;
    document.merge(&mut received, &mut receiving_state, selected, 2)?;

    assert_eq!(
        received
            .login_for_protocol(&host_id, Protocol::Ssh)?
            .secret
            .value,
        "local-only-secret"
    );
    Ok(())
}

#[test]
fn sync_without_identities_leaves_a_new_secondary_ssh_login_pending() -> Result<()> {
    let host = Host {
        id: id(),
        name: "FTP with pending SSH login".into(),
        address: "files.example".into(),
        username: "ftp-user".into(),
        port: 21,
        protocol: Protocol::Ftp,
        protocols: vec![Protocol::Ftp, Protocol::Ssh],
        auth: Auth::None,
        connections: vec![HostConnection {
            protocol: Protocol::Ssh,
            port: 2222,
            username: Some("ssh-user".into()),
            auth: Some(Auth::Password),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host_id = host.id.clone();
    let mut source = Vault::default();
    source.edit_protocol(Edit::Host(host), Some(secret()), false, Protocol::Ssh)?;
    let selected = Kinds {
        identities: false,
        ..Default::default()
    };
    let mut document = Document::default();
    let mut source_state = State::default();
    let mut receiving_state = State::default();
    let mut received = Vault::default();
    document.merge(&mut source, &mut source_state, selected, 1)?;
    let encoded = serde_json::to_vec(&document)?;
    document = serde_json::from_slice(&encoded)?;
    document.merge(&mut received, &mut receiving_state, selected, 2)?;

    assert_eq!(
        received.host(&host_id)?.for_protocol(Protocol::Ssh).auth,
        Auth::Pending
    );
    assert!(!received.credentials.contains_key(&host_id));
    Ok(())
}

#[test]
fn all_categories_keep_device_data_and_permissions_private() -> Result<()> {
    let mut document = Document::default();
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let shared = a.catalog.hosts[0].id.clone();
    a.catalog.hosts[0].last_used = 123;
    a.catalog.hosts[0].banner = "private-banner".into();
    a.catalog.identities[0].automatic = true;
    b.local.insert(
        "preferences".into(),
        json!({
            "theme":"light","clipboardWrite":false,"redact":"all","terminal":{"keybind":"local"}
        }),
    );
    assert!(
        document
            .merge(&mut a, &mut left, Kinds::default(), 5)?
            .upload
    );
    let serialized = serde_json::to_string(&document)?;
    for private in [
        "private-banner",
        "private-binding",
        "private-answer",
        "device-only",
        "clipboardWrite",
        "redact",
        "clipboard-paste-protection",
    ] {
        assert!(!serialized.contains(private));
    }
    let first = document.merge(&mut b, &mut right, Kinds::default(), 10)?;
    assert!(first.catalog && first.preferences.is_some() && !first.upload);
    assert!(b.credentials == a.credentials);
    assert!(b.host(&shared)?.auth == Auth::Identity);
    assert!(b.host(&shared)?.startup.is_empty());
    assert!(b.host(&shared)?.banner.is_empty());
    assert_eq!(b.host(&shared)?.last_used, 0);
    assert!(!b.catalog.identities[0].automatic);
    assert!(b.catalog.snippets == a.catalog.snippets);
    assert!(b.catalog.forwards == a.catalog.forwards);
    assert_eq!(b.catalog.known, a.catalog.known);
    assert_eq!(b.catalog.activity[0].results[0].tail.chars().count(), 600);
    assert_eq!(a.catalog.activity[0].results[0].tail.chars().count(), 900);
    assert_eq!(b.local["preferences"]["theme"], "dark");
    assert_eq!(b.local["preferences"]["redact"], "all");
    assert_eq!(b.local["preferences"]["clipboardWrite"], false);
    assert_eq!(b.local["preferences"]["terminal"]["keybind"], "local");
    assert_eq!(b.local["preferences"]["terminal"]["cursor-style"], "bar");
    assert!(!b.local.contains_key("mcp"));
    let unchanged = document.merge(&mut b, &mut right, Kinds::default(), 11)?;
    assert!(!unchanged.upload && !unchanged.catalog && unchanged.preferences.is_none());

    // A remote edit keeps this machine's activity metadata, but changing
    // the code of a startup snippet invalidates its local approval.
    let mut server = b.host(&shared)?.clone();
    server.name = "Updated".into();
    b.edit(Edit::Host(server), None)?;
    b.catalog.snippets[0].code = "echo new".into();
    document.merge(&mut b, &mut right, Kinds::default(), 12)?;
    let arrived = document.merge(&mut a, &mut left, Kinds::default(), 13)?;
    assert!(arrived.catalog && !arrived.upload);
    assert_eq!(a.host(&shared)?.name, "Updated");
    assert_eq!(a.host(&shared)?.last_used, 123);
    assert_eq!(a.host(&shared)?.banner, "private-banner");
    assert!(a.host(&shared)?.startup.is_empty());
    assert!(a.catalog.identities[0].automatic);
    Ok(())
}

#[test]
fn turning_categories_off_does_not_publish_secrets_or_remove_cloud_data() -> Result<()> {
    let mut document = Document::default();
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let partial = Kinds {
        servers: true,
        identities: false,
        snippets: false,
        layouts: false,
        forwards: false,
        known: false,
        activity: false,
        settings: false,
        terminal_input: false,
    };
    document.merge(&mut a, &mut left, partial, 1)?;
    let data = serde_json::to_string(&document)?;
    for credential in a.credentials.values() {
        assert!(!data.contains(&credential.value));
    }
    document.merge(&mut b, &mut right, partial, 2)?;
    assert!(b.catalog.hosts.iter().all(|h| h.auth == Auth::Pending));
    assert!(
        b.credentials.is_empty()
            && b.catalog.identities.is_empty()
            && b.catalog.known.is_empty()
            && b.catalog.activity.is_empty()
            && b.catalog.forwards.is_empty()
            && b.catalog.snippets.is_empty()
            && b.local.is_empty()
    );

    let all = Kinds::default();
    left.configure(partial, all);
    document.merge(&mut a, &mut left, all, 3)?;
    right.configure(partial, all);
    document.merge(&mut b, &mut right, all, 4)?;
    assert!(b.credentials == a.credentials);
    right.configure(all, partial);
    b.catalog.snippets.clear();
    b.catalog.hosts[0].name = "Local edit".into();
    document.merge(&mut b, &mut right, partial, 5)?;
    document.merge(&mut a, &mut left, all, 6)?;
    assert_eq!(a.catalog.snippets.len(), 1);
    right.configure(partial, all);
    document.merge(&mut b, &mut right, all, 7)?;
    assert_eq!(b.catalog.snippets.len(), 1);
    Ok(())
}

#[test]
fn concurrent_edits_converge_and_deletions_expire() -> Result<()> {
    let mut document = Document::default();
    let (mut a, mut b) = (Vault::default(), Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let first = host("alpha");
    let key = first.id.clone();
    a.edit(Edit::Host(first), None)?;
    b.edit(Edit::Host(host("beta")), None)?;
    let all = Kinds::default();
    document.merge(&mut a, &mut left, all, 1)?;
    document.merge(&mut b, &mut right, all, 2)?;
    document.merge(&mut a, &mut left, all, 3)?;
    assert_eq!(a.catalog.hosts.len(), 2);
    for (vault, name) in [(&mut a, "One"), (&mut b, "Two")] {
        let mut item = vault.host(&key)?.clone();
        item.name = name.into();
        vault.edit(Edit::Host(item), None)?;
    }
    document.merge(&mut a, &mut left, all, 100_000)?;
    document.merge(&mut b, &mut right, all, 100_000)?;
    document.merge(&mut a, &mut left, all, 100_001)?;
    assert!(a.host(&key)? == b.host(&key)?);
    assert!(!document.merge(&mut b, &mut right, all, 100_002)?.upload);
    // The slower clock still dates a deletion after the last observed edit.
    b.edit(Edit::Delete(key.clone()), None)?;
    document.merge(&mut b, &mut right, all, 20)?;
    document.merge(&mut a, &mut left, all, 21)?;
    assert!(a.host(&key).is_err());
    assert!(!document.merge(&mut a, &mut left, all, 22)?.upload);
    assert!(
        document
            .merge(&mut a, &mut left, all, 181 * 86_400_000)?
            .upload
    );
    assert!(!document.merge(&mut b, &mut right, all, 23)?.upload);
    assert!(b.host(&key).is_err());
    Ok(())
}

#[test]
fn preference_fields_merge_and_cleared_activity_stays_cleared() -> Result<()> {
    let mut document = Document::default();
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let all = Kinds::default();
    a.catalog.activity.push(Step {
        id: id(),
        outcome: "Pending".into(),
        time: 2,
        ..Default::default()
    });
    document.merge(&mut a, &mut left, all, 1)?;
    document.merge(&mut b, &mut right, all, 2)?;
    assert_eq!(b.catalog.activity.len(), 1);
    b.catalog.activity.clear();
    b.local.insert("activityClearedAt".into(), json!(3));
    b.local.get_mut("preferences").unwrap()["theme"] = json!("light");
    a.local.get_mut("preferences").unwrap()["timeout"] = json!(10);
    a.catalog.activity.push(Step {
        id: id(),
        time: 4,
        outcome: "OK".into(),
        task: "New".into(),
        ..Default::default()
    });
    document.merge(&mut a, &mut left, all, 5)?;
    document.merge(&mut b, &mut right, all, 6)?;
    document.merge(&mut a, &mut left, all, 7)?;
    assert_eq!(b.catalog.activity.len(), 1);
    assert_eq!(b.catalog.activity[0].task, "New");
    assert_eq!(a.catalog.activity.len(), 3);
    assert_eq!(a.local["preferences"]["theme"], "light");
    assert_eq!(b.local["preferences"]["timeout"], 10);
    Ok(())
}

fn request(action: Action, directory: &Path, revision: &str, passphrase: &str) -> Request {
    Request {
        action,
        directory: matches!(action, Action::Enable | Action::Replace | Action::Delete)
            .then(|| directory.to_string_lossy().into_owned()),
        kinds: matches!(action, Action::Enable | Action::Replace).then(Kinds::default),
        revision: revision.into(),
        passphrase: passphrase.into(),
        approval: None,
    }
}

fn command(engine: &mut Engine, db: &Store, root: &Path, request: Request) -> Result<SyncStatus> {
    Ok(engine.run(db, Some(root), &request, |_| ())?.0)
}

fn failure(result: Result<SyncStatus>) -> Issue {
    Issue::from(&result.err().expect("The operation must be rejected"))
}

#[test]
fn encrypted_folder_lifecycle_and_passphrase_rotation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("TamioX");
    let file = path.join("TamioX.sync");
    let (db, peer) = (Store::memory_store()?, Store::memory_store()?);
    let (mut first, mut second) = (Engine::default(), Engine::default());
    db.update(|v| {
        *v = populated()?;
        Ok(())
    })?;
    let phrase = sync_generate();
    let next = sync_generate();
    assert!(phrase.len() >= 12 && phrase != next);
    let disabled = first.preview(&Profile::default(), None, Some(&path));
    assert!(disabled.is_icloud && !disabled.enabled && disabled.revision.is_empty());
    let preview = first.preview(&Profile::default(), Some(""), Some(&path));
    assert_eq!(preview.revision, file::ABSENT);
    assert!(!path.exists());
    assert_eq!(
        failure(command(
            &mut first,
            &db,
            &path,
            request(Action::Enable, &path, file::ABSENT, "short")
        )),
        Issue::Passphrase
    );
    assert!(!path.exists());

    let status = command(
        &mut first,
        &db,
        &path,
        request(Action::Enable, &path, file::ABSENT, &phrase),
    )?;
    assert_eq!(status.status, "synced");
    assert!(status.enabled && status.exists && status.last_sync > 0);
    let original = fs::read(&file)?;
    let local = db.snapshot()?;
    for text in [
        "alpha.test",
        "echo welcome",
        &phrase,
        &local.credentials.values().next().unwrap().value,
    ] {
        assert!(!original.windows(text.len()).any(|w| w == text.as_bytes()));
        assert!(!serde_json::to_string(&status)?.contains(text));
    }
    let saved = db.revision()?;
    command(&mut first, &db, &path, Request::default())?;
    assert_eq!(db.revision()?, saved);
    assert_eq!(fs::read(&file)?, original);
    let wrong = request(Action::Enable, &path, &status.revision, &next);
    assert_eq!(
        failure(command(&mut second, &peer, &path, wrong)),
        Issue::Locked
    );
    assert!(!Profile::load(peer.snapshot()?.as_ref())?.enabled());
    assert!(peer.snapshot()?.credentials.is_empty());
    assert_eq!(fs::read(&file)?, original);
    command(
        &mut second,
        &peer,
        &path,
        request(Action::Enable, &path, &status.revision, &phrase),
    )?;
    assert!(peer.snapshot()?.credentials == local.credentials);
    peer.update(|vault| vault.edit(Edit::Host(host("new")), None))?;
    let edited = command(&mut second, &peer, &path, Request::default())?;
    let stale = request(Action::Change, &path, &status.revision, &next);
    assert_eq!(
        failure(command(&mut first, &db, &path, stale)),
        Issue::Changed
    );
    let rotate = request(Action::Change, &path, &edited.revision, &next);
    let changed = command(&mut first, &db, &path, rotate)?;
    assert_eq!(db.snapshot()?.catalog.hosts.len(), 3);
    assert_ne!(changed.revision, edited.revision);
    let version = peer.revision()?;
    let locked = command(&mut second, &peer, &path, Request::default())?;
    assert_eq!(locked.status, "locked");
    assert_eq!(peer.revision()?, version);
    let unlock = request(Action::Enable, &path, &locked.revision, &next);
    command(&mut second, &peer, &path, unlock)?;
    let deleted = command(
        &mut first,
        &db,
        &path,
        request(Action::Delete, &path, &changed.revision, ""),
    )?;
    assert!(!deleted.enabled && !file.exists());
    assert_eq!(db.snapshot()?.catalog.hosts.len(), 3);
    assert_eq!(
        command(&mut second, &peer, &path, Request::default())?.status,
        "missing"
    );
    assert!(!file.exists());
    command(
        &mut second,
        &peer,
        &path,
        request(Action::Disable, &path, "", ""),
    )?;
    assert!(second.key.is_none());
    assert!(!Profile::load(peer.snapshot()?.as_ref())?.enabled());
    let accidental = request(Action::Enable, &path, file::ABSENT, &phrase);
    assert_eq!(
        failure(command(&mut second, &peer, &path, accidental)),
        Issue::Missing
    );
    let replace = request(Action::Replace, &path, file::ABSENT, &phrase);
    assert!(command(&mut second, &peer, &path, replace)?.enabled && file.exists());
    Ok(())
}

#[test]
fn corrupted_files_and_other_formats_are_never_automatically_replaced() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let file = path.join("TamioX.sync");
    let db = Store::memory_store()?;
    let mut engine = Engine::default();
    let phrase = sync_generate();
    let enable = request(Action::Enable, path, file::ABSENT, &phrase);
    let original = command(&mut engine, &db, path, enable)?;
    let valid = fs::read(&file)?;
    let nonce = db.revision()?;
    let mut damaged = valid.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let mut newer = valid.clone();
    newer[b"TamioXSync".len()] += 1;
    for (bytes, expected) in [
        (vec![], "unreadable"),
        (b"other format".to_vec(), "unreadable"),
        (damaged, "locked"),
        (newer, "newer"),
    ] {
        fs::write(&file, &bytes)?;
        let status = command(&mut engine, &db, path, Request::default())?;
        assert_eq!(status.status, expected);
        assert!(status.enabled && status.exists && !status.revision.is_empty());
        let replace = request(Action::Replace, path, &original.revision, &phrase);
        assert_eq!(
            failure(command(&mut engine, &db, path, replace)),
            Issue::Changed
        );
        if expected == "newer" {
            let replace = request(Action::Replace, path, &status.revision, &phrase);
            assert_eq!(
                failure(command(&mut engine, &db, path, replace)),
                Issue::Newer
            );
        }
        assert_eq!(fs::read(&file)?, bytes);
        assert_eq!(db.revision()?, nonce);
    }
    fs::File::create(&file)?.set_len(32 * 1024 * 1024 + 1)?;
    let status = command(&mut engine, &db, path, Request::default())?;
    assert_eq!(status.error, Issue::TooLarge.message());
    assert_eq!(db.revision()?, nonce);
    Ok(())
}

#[test]
fn publishing_checks_both_revisions_and_cleans_up_staged_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let cloud = Folder::select(&path.to_string_lossy(), None)?;
    let file = path.join("TamioX.sync");
    let db = Store::memory_store()?;
    let (_, stale) = db.prepare(|v| v.edit(Edit::Host(host("stale")), None))?;
    let finish = cloud.prepare_publish(file::ABSENT, Change::Replace(cloud.stage(b"one")?))?;
    db.update(|v| v.edit(Edit::Host(host("newer")), None))?;
    assert!(db.commit_with(stale, finish).is_err());
    assert!(!file.exists());

    let (_, update) = db.prepare(|v| v.edit(Edit::Host(host("incoming")), None))?;
    let finish = cloud.prepare_publish(file::ABSENT, Change::Replace(cloud.stage(b"two")?))?;
    // Model a cloud provider replacing the file after the local version check.
    fs::write(&file, b"one")?;
    assert!(db.commit_with(update, finish).is_err());
    assert_eq!(db.snapshot()?.catalog.hosts.len(), 1);
    let rev = cloud.read()?.revision;
    assert_eq!(fs::read(&file)?, b"one");
    fs::write(&file, b"new")?;
    assert!(cloud.prepare_publish(&rev, Change::Delete).is_err());
    assert_eq!(fs::read(&file)?, b"new");
    assert!(fs::read_dir(path)?.all(|f| !f
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".tmp")));
    Ok(())
}

#[test]
fn polling_ignores_idle_vault_and_detects_local_and_cloud_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let db = Store::memory_store()?;
    let mut engine = Engine::default();
    assert!(!engine.poll(&db, None)?);
    assert_eq!(fs::read_dir(path)?.count(), 0);
    let enable = request(Action::Enable, path, file::ABSENT, &sync_generate());
    command(&mut engine, &db, path, enable)?;
    assert!(engine.poll(&db, None)?);
    assert!(!engine.poll(&db, None)?);
    engine.observed.as_mut().unwrap().checked -= Duration::from_secs(31);
    assert!(engine.poll(&db, None)?);
    assert!(!engine.poll(&db, None)?);
    db.update(|v| v.edit(Edit::Host(host("updated")), None))?;
    assert!(engine.poll(&db, None)?);
    assert!(!engine.poll(&db, None)?);
    fs::OpenOptions::new()
        .append(true)
        .open(path.join("TamioX.sync"))?
        .write_all(b"x")?;
    assert!(engine.poll(&db, None)?);
    Ok(())
}

#[test]
fn remote_alias_cannot_reuse_an_approved_socket_or_replace_an_ssh_pin() -> Result<()> {
    let mut document = Document::default();
    let (mut a, mut b) = (Vault::default(), Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let all = Kinds::default();
    let identity = Identity {
        id: id(),
        name: "External agent".into(),
        auth: Auth::Agent,
        agent_socket: "1password".into(),
        ..Default::default()
    };
    let server = Host {
        auth: Auth::Identity,
        identity: identity.id.clone(),
        proxy: "unapproved local command".into(),
        ..host("routed")
    };
    let alias = identity.id.clone();
    for vault in [&mut a, &mut b] {
        vault.edit(Edit::Identity(identity.clone()), None)?;
    }
    b.local
        .insert(format!("socket:{alias}"), json!("1password"));
    a.edit(Edit::Host(server.clone()), None)?;
    a.catalog
        .known
        .insert(server.endpoint(), crate::keys::fingerprint(b"verified"));
    document.merge(&mut a, &mut left, all, 1)?;
    document.merge(&mut b, &mut right, all, 2)?;
    let arrived = b.host(&server.id)?;
    assert!(arrived.auth == Auth::Pending && arrived.identity.is_empty());
    assert_eq!(arrived.proxy, server.proxy);
    assert!(!crate::ssh::proxy_permitted(&b, arrived));
    assert!(!document.merge(&mut b, &mut right, all, 3)?.upload);
    let prior = crate::keys::fingerprint(b"different");
    b.catalog.known.insert(server.endpoint(), prior.clone());
    let rejected = document.merge(&mut b, &mut right, all, 4);
    assert_eq!(Issue::from(&rejected.err().unwrap()), Issue::HostKey);
    assert!(b.catalog.known[&server.endpoint()] == prior);
    b.catalog.known.clear();
    document.merge(&mut b, &mut right, all, 5)?;
    document.merge(&mut a, &mut left, all, 6)?;
    assert!(a.catalog.known.is_empty());
    Ok(())
}

#[test]
fn incompatible_login_and_forward_bindings_never_follow_a_different_target() -> Result<()> {
    let mut document = Document::default();
    let mut a = populated()?;
    let mut b = Vault::default();
    let all = Kinds::default();
    let mut left = State::default();
    let mut right = State::default();
    let original = a.catalog.hosts[0].clone();
    let direct = a.catalog.hosts[1].id.clone();
    document.merge(&mut a, &mut left, all, 1)?;
    // A device sharing only server addresses changes one of them. It must
    // not be able to associate another device's password with that address.
    let partial = Kinds {
        identities: false,
        forwards: false,
        ..all
    };
    left.configure(all, partial);
    a.catalog.hosts[0].address = "other.test".into();
    a.catalog.hosts[1].address = "other.test".into();
    document.merge(&mut a, &mut left, partial, 2)?;
    document.merge(&mut b, &mut right, all, 3)?;
    assert!(b.host(&direct)?.auth == Auth::Pending);
    assert!(b.host(&original.id)?.auth == Auth::Pending);
    assert!(!b.credentials.contains_key(&direct));
    assert!(b.catalog.forwards.is_empty());
    assert!(!document.merge(&mut b, &mut right, all, 4)?.upload);
    Ok(())
}

#[test]
fn malformed_authenticated_records_cannot_reuse_an_existing_password() -> Result<()> {
    let mut document = Document::default();
    let mut a = populated()?;
    let mut b = Vault::default();
    let all = Kinds::default();
    document.merge(&mut a, &mut State::default(), all, 1)?;
    let item = a.catalog.identities[0].clone();
    let secret = secret();
    b.edit(Edit::Identity(item.clone()), Some(secret.clone()))?;
    let mut value = serde_json::to_value(&document)?;
    value["identities"][&item.id]["value"][1] = serde_json::Value::Null;
    let mut malformed: Document = serde_json::from_value(value)?;
    let result = malformed.merge(&mut b, &mut State::default(), all, 2);
    assert_eq!(Issue::from(&result.err().unwrap()), Issue::Unreadable);
    assert!(b.credentials.get(&item.id) == Some(&secret));
    Ok(())
}

#[test]
fn unavailable_folders_and_locked_writers_fail_without_changing_anything() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let missing = temp.path().join("absent").join("TamioX");
    let cloud = Folder::select("", Some(&missing))?;
    assert!(cloud.stage(b"unavailable").is_err());
    assert!(!missing.exists());
    let path = temp.path();
    let folder = Folder::select(&path.to_string_lossy(), None)?;
    let placeholder = path.join(".TamioX.sync.icloud");
    fs::write(&placeholder, b"placeholder")?;
    assert!(folder.read().is_err());
    fs::remove_file(placeholder)?;
    let lock = fs::File::create(path.join(".TamioX.sync.lock"))?;
    lock.try_lock()?;
    let upload = folder.stage(b"new")?;
    let result = folder.prepare_publish(file::ABSENT, Change::Replace(upload));
    assert_eq!(Issue::from(&result.err().unwrap()), Issue::Changed);
    assert!(!path.join("TamioX.sync").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_symlink_cannot_redirect_the_sync_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let other = path.join("untouched");
    fs::write(&other, b"other")?;
    std::os::unix::fs::symlink(&other, path.join("TamioX.sync"))?;
    let folder = Folder::select(&path.to_string_lossy(), None)?;
    assert!(folder.read().is_err());
    let upload = folder.stage(b"new")?;
    assert!(folder
        .prepare_publish(file::ABSENT, Change::Replace(upload))
        .is_err());
    assert_eq!(fs::read(&other)?, b"other");
    Ok(())
}

#[test]
fn incomplete_entries_are_not_interpreted_as_deletion_requests() -> Result<()> {
    let mut a = populated()?;
    let mut document = Document::default();
    document.merge(&mut a, &mut State::default(), Kinds::default(), 1)?;
    let mut json = serde_json::to_value(&document)?;
    let key = a.catalog.hosts[0].id.clone();
    json["servers"][&key]
        .as_object_mut()
        .unwrap()
        .remove("value");
    assert!(serde_json::from_value::<Document>(json).is_err());
    Ok(())
}

#[test]
fn identity_rotation_clears_device_only_automation_and_startup() -> Result<()> {
    let mut document = Document::default();
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let all = Kinds::default();
    a.catalog.identities[0].automatic = true;
    let target = a.catalog.hosts[0].id.clone();
    let shared = a.catalog.identities[0].id.clone();
    document.merge(&mut a, &mut left, all, 1)?;
    document.merge(&mut b, &mut right, all, 2)?;
    let updated = secret();
    b.edit(
        Edit::Identity(b.catalog.identities[0].clone()),
        Some(updated.clone()),
    )?;
    document.merge(&mut b, &mut right, all, 3)?;
    document.merge(&mut a, &mut left, all, 4)?;
    assert!(a.credentials[&shared] == updated);
    assert!(a.host(&target)?.auth == Auth::Identity);
    assert!(a.host(&target)?.startup.is_empty());
    assert!(!a.catalog.identities[0].automatic);
    assert!(!document.merge(&mut a, &mut left, all, 5)?.upload);
    Ok(())
}

#[test]
fn activity_sync_keeps_the_latest_completed_steps_and_filters_sensitive_output() -> Result<()> {
    let mut document = Document::default();
    let all = Kinds::default();
    let (mut a, mut b) = (populated()?, Vault::default());
    let mut left = State::default();
    let mut right = State::default();
    let private = a.credentials.values().next().unwrap().value.clone();
    for time in 2..=230 {
        a.catalog.activity.push(Step {
            id: id(),
            time,
            device: "Synthetic".into(),
            task: format!("Check {time}"),
            outcome: if time == 230 { "Pending" } else { "Done" }.into(),
            results: vec![RunResult {
                tail: private.clone(),
                ..Default::default()
            }],
            ..Default::default()
        });
    }
    document.merge(&mut a, &mut left, all, 1)?;
    document.merge(&mut b, &mut right, all, 2)?;
    assert_eq!(a.catalog.activity.len(), 230);
    assert_eq!(b.catalog.activity.len(), 200);
    assert_eq!(b.catalog.activity.first().unwrap().time, 30);
    assert_eq!(b.catalog.activity.last().unwrap().time, 229);
    assert!(!serde_json::to_string(&b.catalog.activity)?.contains(&private));
    assert!(!document.merge(&mut b, &mut right, all, 3)?.upload);
    Ok(())
}

#[test]
fn monitoring_pins_never_travel_and_only_survive_same_connection_updates() -> Result<()> {
    let (mut a, mut b) = (Vault::default(), Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let mut document = Document::default();
    let all = Kinds::default();
    let mut server = host("monitor");
    let key = server.id.clone();
    let pin = |pinned| Edit::Pin {
        id: key.clone(),
        pinned,
    };
    a.edit(Edit::Host(server.clone()), None)?;
    a.edit(pin(true), None)?;
    document.merge(&mut a, &mut left, all, 1)?;
    let mut legacy = serde_json::to_value(&document)?;
    assert!(legacy["servers"][&key]["value"].get("pinned").is_none());
    a.edit(pin(false), None)?;
    assert!(!document.merge(&mut a, &mut left, all, 2)?.upload);

    // An old or modified document cannot opt this machine into monitoring.
    legacy["servers"][&key]["value"]["pinned"] = json!(true);
    let mut paused: Document = serde_json::from_value(legacy.clone())?;
    let no_servers = Kinds {
        servers: false,
        ..all
    };
    let skipped = paused.merge(&mut b, &mut right, no_servers, 3)?;
    assert!(!skipped.catalog && !skipped.upload && b.catalog.hosts.is_empty());
    assert!(serde_json::to_value(&paused)?["servers"][&key]["value"]
        .get("pinned")
        .is_none());
    document = serde_json::from_value(legacy)?;
    let incoming = document.merge(&mut b, &mut right, all, 3)?;
    assert!(incoming.upload && !b.host(&key)?.pinned);
    assert!(serde_json::to_value(&document)?["servers"][&key]["value"]
        .get("pinned")
        .is_none());
    b.edit(pin(true), None)?;
    assert!(!document.merge(&mut b, &mut right, all, 4)?.upload);

    server.name = "Renamed".into();
    a.edit(Edit::Host(server.clone()), None)?;
    document.merge(&mut a, &mut left, all, 5)?;
    document.merge(&mut b, &mut right, all, 6)?;
    assert_eq!(b.host(&key)?.name, "Renamed");
    assert!(b.host(&key)?.pinned);

    server.address = "other.test".into();
    a.edit(Edit::Host(server), None)?;
    document.merge(&mut a, &mut left, all, 7)?;
    document.merge(&mut b, &mut right, all, 8)?;
    assert_eq!(b.host(&key)?.address, "other.test");
    assert!(!b.host(&key)?.pinned);
    Ok(())
}

#[test]
fn synced_credential_changes_revoke_a_local_monitoring_pin() -> Result<()> {
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let mut document = Document::default();
    let all = Kinds::default();
    document.merge(&mut a, &mut left, all, 1)?;
    document.merge(&mut b, &mut right, all, 2)?;
    for server in &a.catalog.hosts {
        b.edit(
            Edit::Pin {
                id: server.id.clone(),
                pinned: true,
            },
            None,
        )?;
    }
    assert!(b.catalog.hosts.iter().all(|h| h.pinned));
    let direct = a.catalog.hosts[1].clone();
    let shared = a.catalog.identities[0].clone();
    a.edit(Edit::Host(direct), Some(secret()))?;
    a.edit(Edit::Identity(shared), Some(secret()))?;
    document.merge(&mut a, &mut left, all, 3)?;
    document.merge(&mut b, &mut right, all, 4)?;
    assert!(a.credentials == b.credentials);
    assert!(b.catalog.hosts.iter().all(|h| !h.pinned));
    Ok(())
}

#[test]
fn server_links_require_review_and_reject_stale_vault_or_file() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let (first, second) = (Store::memory_store()?, Store::memory_store()?);
    let (mut sender, mut receiver) = (Engine::default(), Engine::default());
    let data = populated()?;
    let host = data.catalog.hosts[0].clone();
    let identity = data.catalog.identities[0].clone();
    let code = data.catalog.snippets[0].code.clone();
    second.update(|v| v.edit(Edit::Identity(identity), Some(secret())))?;
    first.update(|v| {
        *v = data;
        Ok(())
    })?;
    let phrase = sync_generate();
    let partial = Kinds {
        identities: false,
        ..Kinds::default()
    };
    let mut enable = request(Action::Enable, root, file::ABSENT, &phrase);
    enable.kinds = Some(partial);
    let created = command(&mut sender, &first, root, enable)?;
    let mut join = request(Action::Enable, root, &created.revision, &phrase);
    join.kinds = Some(partial);
    let pending = command(&mut receiver, &second, root, join)?;
    assert_eq!(pending.status, "pending");
    assert_eq!(pending.last_sync, 0);
    assert!(!serde_json::to_string(&pending)?.contains(&code));
    let snapshot = second.snapshot()?;
    assert!(snapshot.host(&host.id)?.auth == Auth::Pending);
    assert!(snapshot.host(&host.id)?.startup.is_empty());
    assert_eq!(
        Engine::default()
            .preview(&Profile::load(&snapshot)?, None, Some(root))
            .status,
        "pending"
    );
    let approve = |choice, revision: &str| -> Result<Request> {
        let mut action = request(Action::Approve, root, revision, "");
        action.approval = Some(Approval {
            revision: review_revision(&second, &choice)?,
            choice,
        });
        Ok(action)
    };
    let bind = Choice::Identity(host.id.clone());
    let startup = Choice::Startup(host.id.clone());
    let stale = approve(bind.clone(), &pending.revision)?;
    second.update(|v| {
        v.catalog
            .hosts
            .iter_mut()
            .find(|item| item.id == host.id)
            .unwrap()
            .name = "Local rename".into();
        Ok(())
    })?;
    assert_eq!(
        failure(command(&mut receiver, &second, root, stale)),
        Issue::Changed
    );
    assert!(second.snapshot()?.host(&host.id)?.auth == Auth::Pending);
    let renamed = command(&mut receiver, &second, root, Request::default())?;
    let bound = command(
        &mut receiver,
        &second,
        root,
        approve(bind, &renamed.revision)?,
    )?;
    let snapshot = second.snapshot()?;
    assert!(snapshot.host(&host.id)?.auth == Auth::Identity);
    assert!(snapshot.host(&host.id)?.startup.is_empty());
    let review = Profile::load(&snapshot)?.state.review(
        &snapshot,
        startup.clone(),
        review_revision(&second, &startup)?,
    )?;
    assert!(serde_json::to_string(&review)?.contains(&code));
    let stale = approve(startup.clone(), &bound.revision)?;
    first.update(|v| {
        v.catalog.snippets[0].code = "echo revised".into();
        Ok(())
    })?;
    command(&mut sender, &first, root, Request::default())?;
    assert_eq!(
        failure(command(&mut receiver, &second, root, stale)),
        Issue::Changed
    );
    let revised = command(&mut receiver, &second, root, Request::default())?;
    assert!(second.snapshot()?.host(&host.id)?.startup.is_empty());
    let done = command(
        &mut receiver,
        &second,
        root,
        approve(startup, &revised.revision)?,
    )?;
    assert_eq!(done.status, "synced");
    assert_eq!(second.snapshot()?.host(&host.id)?.startup, host.startup);
    assert_eq!(second.snapshot()?.catalog.snippets[0].code, "echo revised");
    assert_eq!(done.revision, revised.revision);
    Ok(())
}

#[test]
fn unresolved_forwards_and_deletions_remain_pending_until_dependencies_change() -> Result<()> {
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let mut doc = Document::default();
    let all = Kinds::default();
    doc.merge(&mut a, &mut left, all, 1)?;
    let forwards_only = Kinds {
        servers: false,
        identities: false,
        ..all
    };
    doc.merge(&mut b, &mut right, forwards_only, 2)?;
    assert!(b.catalog.forwards.is_empty());
    assert!(right
        .pending
        .iter()
        .any(|p| p.kind == "forward" && p.item == "Web"));
    right.configure(forwards_only, all);
    doc.merge(&mut b, &mut right, all, 3)?;
    assert_eq!(b.catalog.forwards.len(), 1);
    assert!(!right.pending.iter().any(|p| p.kind == "forward"));
    let no_forwards = Kinds {
        forwards: false,
        ..all
    };
    right.configure(all, no_forwards);
    let removed = a.catalog.hosts[0].id.clone();
    a.catalog.forwards.clear();
    a.edit(Edit::Delete(removed.clone()), None)?;
    a.edit(Edit::Delete(a.catalog.identities[0].id.clone()), None)?;
    doc.merge(&mut a, &mut left, all, 4)?;
    for time in [5, 181 * 86_400_000] {
        doc.merge(&mut b, &mut right, no_forwards, time)?;
        assert!(b.host(&removed).is_ok());
        assert!(right
            .pending
            .iter()
            .any(|p| p.kind == "server" && p.item == "alpha"));
        assert!(right
            .pending
            .iter()
            .any(|p| p.kind == "identity" && p.item == "Shared"));
    }
    b.catalog.forwards.clear();
    doc.merge(&mut b, &mut right, no_forwards, 182 * 86_400_000)?;
    assert!(right.pending.is_empty());
    assert!(b.host(&removed).is_err());
    assert!(b.catalog.identities.is_empty());
    Ok(())
}

#[test]
fn forward_draft_syncs_and_can_be_completed_on_another_device() -> Result<()> {
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let mut doc = Document::default();
    let mut draft = a.catalog.forwards[0].clone();
    draft.port = 0;
    a.edit(Edit::ForwardDraft(draft.clone()), None)?;
    doc.merge(&mut a, &mut left, Kinds::default(), 1)?;
    doc.merge(&mut b, &mut right, Kinds::default(), 2)?;
    assert!(b.catalog.forwards[0] == draft);
    assert!(b.catalog.forwards[0].target_address().is_none());
    draft.port = 443;
    b.edit(Edit::Forward(draft.clone()), None)?;
    doc.merge(&mut b, &mut right, Kinds::default(), 3)?;
    doc.merge(&mut a, &mut left, Kinds::default(), 4)?;
    assert!(a.catalog.forwards[0] == draft);
    assert_eq!(a.catalog.forwards[0].target_address(), Some("localhost"));
    Ok(())
}

#[test]
fn detached_forwards_sync_without_selecting_a_replacement_server() -> Result<()> {
    let (mut a, mut b) = (populated()?, Vault::default());
    let mut doc = Document::default();
    let kinds = Kinds {
        servers: false,
        ..Kinds::default()
    };
    a.catalog.forwards[0].host.clear();
    doc.merge(&mut a, &mut State::default(), kinds, 1)?;
    let mut right = State::default();
    doc.merge(&mut b, &mut right, kinds, 2)?;
    assert!(b.catalog.hosts.is_empty());
    assert!(b.catalog.forwards[0].host.is_empty());
    assert!(right.pending.is_empty());
    Ok(())
}

#[test]
fn terminal_inputs_require_opt_in_and_review_while_language_and_glass_stay_local() -> Result<()> {
    let (mut a, mut b) = (Vault::default(), Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let mut doc = Document::default();
    let plain = Kinds::default();
    let with_input = Kinds {
        terminal_input: true,
        ..plain
    };
    a.local.insert(
        "preferences".into(),
        json!({
            "language":"zh","glass":true,"clipboardWrite":true,
            "terminal":{"keybind":"ctrl+a=text:review", "clipboard-paste-protection":"false",
            "title":"Shared title", "clipboard-trim-trailing-spaces":"false"}
        }),
    );
    b.local.insert(
        "preferences".into(),
        json!({
            "language":"en","glass":false,"terminal":{"keybind":"ctrl+a=select_all"}
        }),
    );
    doc.merge(&mut a, &mut left, plain, 1)?;
    let serialized = serde_json::to_string(&doc)?;
    for key in [
        "language",
        "glass",
        "clipboardWrite",
        "keybind",
        "clipboard-paste-protection",
    ] {
        assert!(!serialized.contains(key));
    }
    left.configure(plain, with_input);
    doc.merge(&mut a, &mut left, with_input, 2)?;
    doc.merge(&mut b, &mut right, plain, 3)?;
    assert_eq!(b.local["preferences"]["language"], "en");
    assert_eq!(b.local["preferences"]["glass"], false);
    assert_eq!(b.local["preferences"]["terminal"]["title"], "Shared title");
    assert_eq!(
        b.local["preferences"]["terminal"]["clipboard-trim-trailing-spaces"],
        "false"
    );
    assert!(right.pending.is_empty());
    right.configure(plain, with_input);
    for time in [4, 5] {
        let changes = doc.merge(&mut b, &mut right, with_input, time)?;
        assert!(!changes.upload);
        assert_eq!(right.pending.len(), 2);
        assert_eq!(
            b.local["preferences"]["terminal"]["keybind"],
            "ctrl+a=select_all"
        );
        assert!(b.local["preferences"]["terminal"]["clipboard-paste-protection"].is_null());
    }
    right.approve(&mut b, &Choice::Terminal("terminal.keybind".into()))?;
    assert!(!doc.merge(&mut b, &mut right, with_input, 6)?.upload);
    assert_eq!(
        b.local["preferences"]["terminal"]["keybind"],
        "ctrl+a=text:review"
    );
    assert_eq!(right.pending.len(), 1);
    right.configure(with_input, plain);
    assert!(!doc.merge(&mut b, &mut right, plain, 7)?.upload);
    assert!(right.pending.is_empty());
    assert!(serde_json::to_string(&doc)?.contains("ctrl+a=text:review"));
    Ok(())
}

#[test]
fn activity_limit_counts_completed_tasks_with_up_to_a_hundred_steps_each() -> Result<()> {
    let (mut a, mut b) = (Vault::default(), Vault::default());
    for task in 0..205 {
        for step in 0..if task == 204 { 125 } else { 2 } {
            a.catalog.activity.push(Step {
                time: task * 200 + step + 1,
                task: format!("Task {task}"),
                id: id(),
                outcome: if step == 124 { "Pending" } else { "Done" }.into(),
                ..Default::default()
            });
        }
    }
    let mut doc = Document::default();
    doc.merge(&mut a, &mut State::default(), Kinds::default(), 1)?;
    doc.merge(&mut b, &mut State::default(), Kinds::default(), 2)?;
    let received = &b.catalog.activity;
    let groups = Step::groups(received);
    assert_eq!(groups.len(), 200);
    assert_eq!(groups.last().unwrap().len(), 100);
    assert_eq!(received.len(), 199 * 2 + 100);
    assert_eq!(received[0].task, "Task 5");
    assert_eq!(received.last().unwrap().time, 204 * 200 + 124);
    assert!(received.iter().all(|s| s.outcome != "Pending"));
    Ok(())
}

#[test]
fn provider_conflict_copies_pause_writes_without_opening_other_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = Folder::select(&temp.path().to_string_lossy(), None)?;
    fs::write(temp.path().join("TamioX.sync.bak"), b"unrelated")?;
    assert!(!folder.read()?.exists());
    for name in [
        "TamioX (conflicted copy).sync",
        "TamioX.sync (2)",
        "TamioX.sync-conflict-1.sync",
    ] {
        let path = temp.path().join(name);
        fs::write(&path, b"untouched")?;
        assert_eq!(Issue::from(&folder.read().err().unwrap()), Issue::Conflict);
        assert!(folder
            .prepare_publish(file::ABSENT, Change::Replace(folder.stage(b"new")?))
            .is_err());
        assert!(!temp.path().join("TamioX.sync").exists());
        assert_eq!(fs::read(&path)?, b"untouched");
        fs::remove_file(path)?;
    }
    Ok(())
}

#[test]
fn generated_sync_passphrases_use_unambiguous_groups() {
    let phrase = sync_generate();
    let groups: Vec<_> = phrase.split('-').collect();
    assert_eq!(groups.len(), 13);
    assert!(groups.iter().all(|g| g.len() == 4
        && g.chars()
            .all(|c| "abcdefghjkmnpqrstuvwxyz23456789".contains(c))));
}

#[test]
fn legacy_language_and_glass_are_preserved_in_the_file_but_do_not_apply() -> Result<()> {
    let mut data = serde_json::to_value(Document::default())?;
    data["settings"]["language"] = json!({ "value":"en", "modified":1 });
    data["settings"]["glass"] = json!({ "value":false, "modified":1 });
    let mut doc: Document = serde_json::from_value(data.clone())?;
    let mut vault = Vault::default();
    let local = json!({ "language":"zh", "glass":true });
    vault.local.insert("preferences".into(), local.clone());
    let mut state = State::default();
    for now in [2, 3] {
        let changes = doc.merge(&mut vault, &mut state, Kinds::default(), now)?;
        assert!(changes.preferences.is_none());
        assert!(!changes.upload);
        assert_eq!(vault.local["preferences"], local);
        assert_eq!(serde_json::to_value(&doc)?, data);
    }
    Ok(())
}

#[test]
fn server_only_identity_change_does_not_reuse_the_old_login() -> Result<()> {
    let (mut a, mut b) = (populated()?, Vault::default());
    let (mut left, mut right) = (State::default(), State::default());
    let mut document = Document::default();
    let all = Kinds::default();
    document.merge(&mut a, &mut left, all, 1)?;
    let mut next = a.catalog.identities[0].clone();
    next.id = id();
    let host_id = a.catalog.hosts[0].id.clone();
    a.edit(Edit::Identity(next.clone()), Some(secret()))?;
    a.catalog.hosts[0].identity = next.id;
    let partial = Kinds {
        identities: false,
        ..all
    };
    left.configure(all, partial);
    document.merge(&mut a, &mut left, partial, 2)?;
    document.merge(&mut b, &mut right, all, 3)?;
    assert!(b.host(&host_id)?.auth == Auth::Pending);
    assert!(right.pending.iter().any(|p| p.kind == "loginMissing"));
    assert!(!document.merge(&mut b, &mut right, all, 4)?.upload);
    Ok(())
}

#[test]
fn a_shortcut_containing_a_saved_credential_neither_uploads_nor_deletes_the_prior_value(
) -> Result<()> {
    let mut vault = populated()?;
    let mut state = State::default();
    let mut doc = Document::default();
    let kinds = Kinds {
        identities: false,
        terminal_input: true,
        ..Kinds::default()
    };
    let secret = vault.credentials.values().next().unwrap().value.clone();
    doc.merge(&mut vault, &mut state, kinds, 1)?;
    vault.local.get_mut("preferences").unwrap()["terminal"]["keybind"] =
        json!(format!("ctrl+a=text:{secret}"));
    for now in [2, 3] {
        assert!(!doc.merge(&mut vault, &mut state, kinds, now)?.upload);
        assert!(state
            .pending
            .iter()
            .any(|p| p.kind == "sensitive" && p.review.is_none()));
        let data = serde_json::to_string(&doc)?;
        assert!(!data.contains(&secret));
        assert!(data.contains("private-binding"));
    }
    Ok(())
}

#[test]
fn synced_workspaces_are_opt_in_and_have_no_local_execution_state() -> Result<()> {
    let mut document = Document::default();
    let (mut left, mut right) = (State::default(), State::default());
    let (mut a, mut b) = (Vault::default(), Vault::default());
    let host_id = id();
    a.local.insert("workspaces.v1".into(), json!({"version":1,"saved":[{
        "key": id(), "name":"work", "active":"private-id", "windows":[
        {"id":"private-id","tool":"terminal","protocol":"ssh","host": host_id,"tmux":"private-command"},
        {"id":"two","host":host_id,"protocol":"ssh","tool":"files","remote":"/private-path","local":"private-dir"}],
        "split":{"first":"private-id","second":"two","stacked":true,"ratio":65}
    }]}));
    document.merge(&mut a, &mut left, Kinds::default(), 1)?;
    assert!(!serde_json::to_string(&document)?.contains("layouts"));
    let kinds = Kinds {
        layouts: true,
        ..Default::default()
    };
    document.merge(&mut a, &mut left, kinds, 2)?;
    assert!(!serde_json::to_string(&document)?.contains("private-"));
    document.merge(&mut b, &mut right, kinds, 3)?;
    assert_eq!(right.received.len(), 1);
    let layout = right.received.values().next().unwrap();
    assert_eq!(layout["active"], "pane-0");
    assert_eq!(layout["split"]["ratio"], 65);
    assert!(!b.local.contains_key("workspaces.v1"));
    assert!(!document.merge(&mut b, &mut right, kinds, 4)?.upload);
    a.local.get_mut("workspaces.v1").unwrap()["saved"] = json!([]);
    document.merge(&mut a, &mut left, kinds, 5)?;
    document.merge(&mut b, &mut right, kinds, 6)?;
    assert!(right.received.is_empty());
    Ok(())
}
