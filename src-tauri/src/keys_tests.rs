use super::*;
use crate::store::{Edit, Host, Store};
use openssl::{
    ec::{EcGroup, EcKey},
    rsa::Rsa,
    symm::Cipher,
};
use std::{fs, io::Write};
use uuid::Uuid;

fn identity() -> Identity {
    Identity {
        id: Uuid::new_v4().to_string(),
        name: "Disposable key".into(),
        auth: Auth::Key,
        ..Default::default()
    }
}

fn private_host() -> Host {
    Host {
        id: Uuid::new_v4().to_string(),
        username: "test".into(),
        address: "example.org".into(),
        port: 22,
        auth: Auth::Key,
        ..Default::default()
    }
}

#[test]
fn generated_draft_previews_the_same_key_that_is_later_encrypted_and_saved() -> Result<()> {
    let db = Store::memory_store()?;
    let mut record = identity();
    let home = tempfile::tempdir()?;
    let preview = create_draft(None, &record.name, home.path())?;
    assert!(db.snapshot()?.credentials.is_empty());
    let response = serde_json::to_string(&preview)?;
    assert!(!response.contains("PRIVATE KEY") && !response.contains("passphrase"));
    let info = preview
        .info
        .context("Expected generated public information")?;
    assert!(info.comment == record.name);
    record.public_key = info.public_key;
    let mut key = Credential {
        value: preview.handle.clone(),
        passphrase: Uuid::new_v4().to_string(),
    };
    key.import_key(home.path())?;
    assert!(PrivateKey::from_openssh(&key.value)?.is_encrypted());
    let catalog = db.edit_manual(Edit::Identity(record.clone()), Some(key), false)?;
    assert!(catalog.identities[0].public_key == record.public_key);
    assert!(catalog.key_algorithms[&record.id] == "ssh-ed25519");
    let saved = saved_public(db.snapshot()?.as_ref(), Some(&record.id), None, None)?;
    assert!(saved.fingerprint == info.fingerprint);
    assert!(!serde_json::to_string(&catalog)?.contains(&preview.handle));
    remove_draft(&preview.handle);
    let mut discarded = Credential {
        value: preview.handle,
        passphrase: String::new(),
    };
    assert!(discarded
        .import_key(home.path())
        .is_err_and(|e| e.to_string() == EXPIRED_DRAFT));
    assert!(create_draft(None, "extra\nline", home.path()).is_err());
    Ok(())
}

#[test]
fn selected_key_file_is_snapshotted_and_expires_without_another_file_read() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("disposable");
    let (key, public) = generate_ed25519(String::new())?;
    fs::write(&file, &key.value)?;
    let preview = create_draft(Some(file.to_string_lossy().into()), "", dir.path())?;
    assert!(preview.info.is_none());
    fs::write(&file, &public)?;
    let public_error = "This is a public key. Paste the private key instead.";
    assert!(
        create_draft(Some(file.to_string_lossy().into()), "", dir.path())
            .is_err_and(|e| e.to_string() == public_error)
    );
    let mut pasted = Credential {
        value: public,
        passphrase: String::new(),
    };
    assert!(pasted
        .import_key(dir.path())
        .is_err_and(|e| e.to_string() == public_error));
    fs::remove_file(file)?;
    let draft = Credential {
        value: preview.handle.clone(),
        passphrase: String::new(),
    };
    for _ in 0..2 {
        let mut resolved = draft.clone();
        resolved.import_key(dir.path())?;
        assert!(resolved == key);
    }
    DRAFTS
        .lock()
        .unwrap()
        .get_mut(&preview.handle)
        .unwrap()
        .expires = Instant::now();
    assert!(draft
        .clone()
        .import_key(dir.path())
        .is_err_and(|e| e.to_string() == EXPIRED_DRAFT));
    remove_draft(&preview.handle);
    Ok(())
}

#[test]
fn both_editors_validate_and_correct_passphrases_without_replacing_saved_keys() -> Result<()> {
    let db = Store::memory_store()?;
    let mut record = identity();
    record.name.clear();
    let host = private_host();
    let key = PKey::generate_ed25519()?;
    let passphrase = Zeroizing::new(Uuid::new_v4().to_string());
    let private = Credential {
        value: String::from_utf8(
            key.private_key_to_pem_pkcs8_passphrase(Cipher::aes_256_cbc(), passphrase.as_bytes())?,
        )?,
        passphrase: String::new(),
    };
    let correction = || Credential {
        value: String::new(),
        passphrase: passphrase.to_string(),
    };
    assert!(db
        .edit_manual(Edit::Host(host.clone()), Some(private.clone()), false)
        .is_err());
    assert!(db
        .edit_manual(Edit::Identity(record.clone()), Some(private.clone()), false)
        .is_err());
    assert!(db
        .edit_manual(Edit::Host(host.clone()), Some(correction()), false)
        .is_err());
    assert!(db.snapshot()?.credentials.is_empty());
    // Imported records can carry a missing or obsolete passphrase.
    db.update(|vault| {
        vault.edit(Edit::Host(host.clone()), Some(private.clone()))?;
        vault.edit(Edit::Identity(record.clone()), Some(private.clone()))
    })?;
    let stale = db.snapshot()?;
    assert!(saved_public(&stale, Some(&record.id), None, None).is_err());
    let preview = saved_public(&stale, Some(&record.id), None, Some(correction()))?;
    assert!(
        saved_public(&stale, None, Some(&host.id), Some(correction()))?.fingerprint
            == preview.fingerprint
    );
    assert!(saved_public(&stale, None, Some(&host.id), Some(private.clone())).is_err());
    db.edit_manual(Edit::Host(host.clone()), Some(correction()), false)?;
    let updated = db.edit_manual(Edit::Identity(record.clone()), Some(correction()), false)?;
    assert!(updated.identities[0].name.is_empty());
    assert!(updated.identities[0].public_key == preview.public_key);
    assert!(!serde_json::to_string(&updated)?.contains(&*passphrase));
    for edit in [Edit::Host(host.clone()), Edit::Identity(record.clone())] {
        assert!(db
            .edit_manual(edit, Some(Credential::default()), false)
            .is_err());
    }
    let saved = db.snapshot()?;
    for id in [&record.id, &host.id] {
        assert!(saved.credentials[id].value == private.value);
        assert!(saved.credentials[id].passphrase == *passphrase);
    }
    Ok(())
}

#[test]
fn clearing_an_obsolete_saved_passphrase_requires_fresh_automatic_login_approval() -> Result<()> {
    let db = Store::memory_store()?;
    let mut record = identity();
    record.automatic = true;
    let (mut private, public) = generate_ed25519(String::new())?;
    private.passphrase = Uuid::new_v4().to_string();
    db.edit_manual(Edit::Identity(record.clone()), Some(private.clone()), true)?;
    db.edit_manual(Edit::Identity(record.clone()), None, false)?;
    assert!(db
        .edit_manual(
            Edit::Identity(record.clone()),
            Some(Credential::default()),
            false
        )
        .is_err());
    assert!(db.snapshot()?.credentials[&record.id] == private);
    let catalog = db.edit_manual(
        Edit::Identity(record.clone()),
        Some(Credential::default()),
        true,
    )?;
    assert!(catalog.identities[0].public_key == public);
    assert!(db.snapshot()?.credentials[&record.id].passphrase.is_empty());
    Ok(())
}

#[test]
fn a_password_can_never_be_reinterpreted_as_a_saved_private_key() -> Result<()> {
    let db = Store::memory_store()?;
    let mut host = private_host();
    let mut record = identity();
    let (synthetic, _) = generate_ed25519(String::new())?;
    host.auth = Auth::Password;
    record.auth = Auth::Password;
    db.edit_manual(Edit::Host(host.clone()), Some(synthetic.clone()), false)?;
    db.edit_manual(Edit::Identity(record.clone()), Some(synthetic), false)?;
    host.auth = Auth::Key;
    record.auth = Auth::Key;
    assert!(db
        .edit_manual(Edit::Host(host), Some(Credential::default()), false)
        .is_err());
    assert!(db
        .edit_manual(Edit::Identity(record), Some(Credential::default()), false)
        .is_err());
    assert!(db.catalog()?.key_algorithms.is_empty());
    Ok(())
}

#[test]
fn legacy_algorithm_hints_never_reveal_private_material_and_cannot_be_imported() -> Result<()> {
    let db = Store::memory_store()?;
    let record = identity();
    let host = private_host();
    let (mut key, _) = generate_ed25519(Uuid::new_v4().to_string())?;
    key.passphrase.clear();
    let catalog = db.update(|vault| {
        vault.edit(Edit::Host(host.clone()), Some(key.clone()))?;
        vault.edit(Edit::Identity(record.clone()), Some(key.clone()))
    })?;
    let saved = db.snapshot()?;
    assert!(key_algorithm(&saved, &record.id).as_deref() == Some("ssh-ed25519"));
    assert!(key_algorithm(&saved, &host.id).as_deref() == Some("ssh-ed25519"));
    assert!(catalog.identities[0].public_key.is_empty());
    assert!(catalog.key_algorithms[&record.id] == "ssh-ed25519");
    assert!(saved.catalog.key_algorithms.is_empty());
    let response = serde_json::to_string(&catalog)?;
    assert!(!response.contains("PRIVATE KEY") && !response.contains("passphrase"));
    let supplied: Catalog = serde_json::from_str(&response)?;
    assert!(supplied.key_algorithms.is_empty());
    Ok(())
}

#[test]
fn automatic_preview_excludes_unapproved_agents_and_missing_credentials() -> Result<()> {
    let db = Store::memory_store()?;
    let mut ordered = Vec::new();
    let catalog = db.update(|vault| {
        for name in ["Zulu", "alpha", "missing", "unapproved"] {
            let i = Identity {
                id: Uuid::new_v4().to_string(),
                name: name.to_owned(),
                automatic: true,
                username: String::new(),
                auth: if name == "missing" {
                    Auth::Password
                } else {
                    Auth::Agent
                },
                agent_socket: if name == "unapproved" {
                    "1password".into()
                } else {
                    String::new()
                },
                ..Default::default()
            };
            if matches!(name, "Zulu" | "alpha") {
                ordered.push(i.id.clone());
            }
            vault.catalog.identities.insert(0, i);
        }
        Ok(())
    })?;
    assert!(catalog.automatic_identities.as_ref() == Some(&ordered));
    let supplied: Catalog = serde_json::from_str(&serde_json::to_string(&catalog)?)?;
    assert!(supplied.automatic_identities.is_none());
    let mut vault = (*db.snapshot()?).clone();
    let mut host = private_host();
    host.auth = Auth::Auto;
    host.username.clear();
    vault.edit_manual(Edit::Host(host.clone()), None, true)?;
    assert!(vault.login(&host.id).is_err());
    host.username = "operator".into();
    vault.edit_manual(Edit::Host(host.clone()), None, true)?;
    assert!(vault.login(&host.id).is_ok());
    Ok(())
}

#[test]
fn generated_key_stays_in_the_vault_and_checks_the_passphrase() -> Result<()> {
    let db = Store::memory_store()?;
    let record = identity();
    let phrase = Zeroizing::new(Uuid::new_v4().to_string());
    let (secret, public) = generate_ed25519(phrase.to_string())?;
    assert!(PrivateKey::from_openssh(&secret.value)?.is_encrypted());
    let catalog =
        db.update(|v| save_generated(v, record.clone(), (secret, public.clone()), false, false))?;
    let vault = db.snapshot()?;
    let info = saved_public(&vault, Some(&record.id), None, None)?;
    assert!(catalog.identities[0].public_key == public && info.public_key == public);
    assert!(info.algorithm == "ssh-ed25519");
    assert!(
        info.fingerprint
            == parse_public(&public)?
                .fingerprint(ssh_key::HashAlg::Sha256)
                .to_string()
    );
    let response = serde_json::to_string(&(catalog, info))?;
    assert!(!response.contains("PRIVATE KEY") && !response.contains(&*phrase));
    assert!(!response.contains("passphrase") && !response.contains("credentials"));
    let mut invalid = vault.credentials[&record.id].clone();
    invalid.passphrase.push('!');
    assert!(identity_public_key(&invalid, "").is_err_and(|e| e.to_string() == INVALID_PRIVATE));
    Ok(())
}

#[test]
fn replacement_requires_confirmation_and_an_existing_identity() -> Result<()> {
    let db = Store::memory_store()?;
    let record = identity();
    let save = |replace| {
        let pair = generate_ed25519(String::new())?;
        db.update(|v| save_generated(v, record.clone(), pair, replace, false))
    };
    assert!(save(true).is_err());
    let original = save(false)?.identities[0].public_key.clone();
    assert!(save(false).is_err());
    assert!(
        saved_public(db.snapshot()?.as_ref(), Some(&record.id), None, None)?.public_key == original
    );
    let replaced = save(true)?;
    assert!(replaced.identities.len() == 1);
    assert!(replaced.identities[0].public_key != original);
    assert!(
        saved_public(db.snapshot()?.as_ref(), Some(&record.id), None, None)?.public_key
            == replaced.identities[0].public_key
    );
    Ok(())
}

#[test]
fn automatic_authentication_needs_explicit_device_permission() -> Result<()> {
    let mut vault = Vault::default();
    let mut record = identity();
    record.automatic = true;
    let pair = generate_ed25519(String::new())?;
    assert!(save_generated(&mut vault, record.clone(), pair, false, false).is_err());
    assert!(vault.credentials.is_empty() && vault.catalog.identities.is_empty());
    let pair = generate_ed25519(String::new())?;
    save_generated(&mut vault, record, pair, false, true)?;
    assert!(vault.catalog.identities[0].automatic);
    Ok(())
}

#[test]
fn inspect_only_the_requested_host_key() -> Result<()> {
    let mut vault = Vault::default();
    let host = private_host();
    let (secret, public) = generate_ed25519(String::new())?;
    vault.edit(Edit::Host(host.clone()), Some(secret))?;
    assert!(saved_public(&vault, None, Some(&host.id), None)?.public_key == public);
    assert!(saved_public(&vault, Some(&host.id), None, None).is_err());
    assert!(saved_public(&vault, Some(&host.id), Some(&host.id), None).is_err());
    vault.catalog.hosts[0].auth = Auth::Password;
    assert!(saved_public(&vault, None, Some(&host.id), None).is_err());
    Ok(())
}

#[test]
fn public_input_must_be_one_matching_key() -> Result<()> {
    let (mut secret, public) = generate_ed25519(String::new())?;
    let (_, other) = generate_ed25519(String::new())?;
    let annotated = format!("{public} 用户@work");
    assert!(identity_public_key(&secret, &annotated)? == annotated);
    assert!(identity_public_key(&secret, &other).is_err());
    assert!(validate_public_key(&secret.value).is_err());
    assert!(validate_public_key(&format!("{public}\n{other}")).is_err());
    assert!(validate_public_key(&format!("{public} -----BEGIN PRIVATE KEY-----")).is_err());
    assert!(validate_public_key(&format!("{public} a\0b")).is_err());
    assert!(validate_public_key(&format!("{public} {}", "a".repeat(PUBLIC_LIMIT))).is_err());
    secret.value = secret.value.replace('\n', "\r\n");
    assert!(identity_public_key(&secret, "")? == public);
    Ok(())
}

#[test]
fn only_explicit_public_comments_survive_inspection() -> Result<()> {
    let mut vault = Vault::default();
    let mut key = PrivateKey::random(&mut UnwrapErr(SysRng), Algorithm::Ed25519)?;
    key.set_comment("internal-note");
    let secret = Credential {
        value: std::mem::take(&mut *key.to_openssh(LineEnding::LF)?),
        passphrase: String::new(),
    };
    let mut record = identity();
    let public = identity_public_key(&secret, "")?;
    assert!(!public.contains("internal-note"));
    record.public_key = format!("{public} shared-note");
    vault.edit_manual(Edit::Identity(record.clone()), Some(secret), false)?;
    let info = saved_public(&vault, Some(&record.id), None, None)?;
    assert!(info.public_key == record.public_key && info.comment == "shared-note");
    Ok(())
}

#[test]
fn explicitly_selected_public_file_is_checked_before_display() -> Result<()> {
    let file = std::env::temp_dir().join(format!("{}.pub", Uuid::new_v4()));
    let (_, public) = generate_ed25519(String::new())?;
    let mut output = File::create_new(&file)?;
    writeln!(output, "{public} test")?;
    drop(output);
    let info = read_public(&file);
    fs::remove_file(file)?;
    let info = info?;
    assert!(info.public_key == format!("{public} test") && info.comment == "test");
    assert!(read_public(Path::new("relative.pub")).is_err());
    Ok(())
}

#[test]
fn encrypted_and_plain_pem_yield_the_same_ssh_key() -> Result<()> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
    for (key, expected) in [
        (PKey::generate_ed25519()?, "ssh-ed25519"),
        (PKey::from_rsa(Rsa::generate(2048)?)?, "ssh-rsa"),
        (
            PKey::from_ec_key(EcKey::generate(&group)?)?,
            "ecdsa-sha2-nistp256",
        ),
    ] {
        let plain = Credential {
            value: String::from_utf8(key.private_key_to_pem_pkcs8()?)?,
            passphrase: String::new(),
        };
        let public = identity_public_key(&plain, "")?;
        assert!(public.starts_with(expected));
        assert!(private_algorithm(&plain).as_deref() == Some(expected));
        let passphrase = Uuid::new_v4().to_string();
        let mut encrypted = Credential {
            value: String::from_utf8(key.private_key_to_pem_pkcs8_passphrase(
                Cipher::aes_256_cbc(),
                passphrase.as_bytes(),
            )?)?,
            passphrase,
        };
        assert!(identity_public_key(&encrypted, &public)? == public);
        // Encrypted PKCS#8 has no algorithm hint until a manual unlock.
        assert!(private_algorithm(&encrypted).is_none());
        encrypted.passphrase.clear();
        assert!(
            identity_public_key(&encrypted, "").is_err_and(|e| e.to_string() == INVALID_PRIVATE)
        );
    }
    Ok(())
}

// Use an explicitly bound disposable socket. Tests never consult SSH_AUTH_SOCK.
#[cfg(unix)]
fn query_disposable_agent(response: Option<Vec<u8>>) -> Result<Vec<KeyInfo>> {
    use std::os::unix::net::UnixListener;
    use std::time::Instant;

    let dir = tempfile::tempdir()?;
    let path = dir.path().join("agent");
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    let limit = Duration::from_secs(3);
    let timeout = if response.is_some() {
        limit
    } else {
        Duration::from_millis(200)
    };
    let query =
        thread::spawn(move || timed_agent_keys(path.to_string_lossy().into_owned(), timeout));
    let start = Instant::now();
    let mut client = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && start.elapsed() < limit =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    };
    client.set_read_timeout(Some(limit))?;
    let mut request = [0; 5];
    client.read_exact(&mut request)?;
    // SSH_AGENTC_REQUEST_IDENTITIES, with no signature or other operation.
    assert_eq!(request, [0, 0, 0, 1, 11]);
    if let Some(bytes) = response {
        client.write_all(&(bytes.len() as u32).to_be_bytes())?;
        client.write_all(&bytes)?;
    }
    query.join().unwrap()
}

#[cfg(unix)]
#[test]
fn agent_listing_returns_only_public_metadata() -> Result<()> {
    let (_, public) = generate_ed25519(String::new())?;
    let blob = parse_public(&public)?.to_bytes()?;
    let mut response = vec![12, 0, 0, 0, 1]; // SSH_AGENT_IDENTITIES_ANSWER
    for field in [blob.as_slice(), b"disposable"] {
        response.extend_from_slice(&(field.len() as u32).to_be_bytes());
        response.extend_from_slice(field);
    }
    let keys = query_disposable_agent(Some(response))?;
    assert!(keys.len() == 1);
    assert!(keys[0].fingerprint == fingerprint(&blob));
    assert!(keys[0].public_key == format!("{public} disposable"));
    assert!(query_disposable_agent(Some(vec![12, 0, 0, 0, 0]))?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn agent_listing_expires_if_agent_stops_responding() {
    assert!(query_disposable_agent(None)
        .is_err_and(|e| e.to_string() == "SSH agent did not respond in time"));
}
