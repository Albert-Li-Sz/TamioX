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
    let info = saved_public(&vault, Some(&record.id), None)?;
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
    assert!(saved_public(&db.snapshot()?, Some(&record.id), None)?.public_key == original);
    let replaced = save(true)?;
    assert!(replaced.identities.len() == 1);
    assert!(replaced.identities[0].public_key != original);
    assert!(
        saved_public(&db.snapshot()?, Some(&record.id), None)?.public_key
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
    let host = Host {
        id: Uuid::new_v4().to_string(),
        username: "test".into(),
        address: "example.org".into(),
        port: 22,
        auth: Auth::Key,
        ..Default::default()
    };
    let (secret, public) = generate_ed25519(String::new())?;
    vault.edit(Edit::Host(host.clone()), Some(secret))?;
    assert!(saved_public(&vault, None, Some(&host.id))?.public_key == public);
    assert!(saved_public(&vault, Some(&host.id), None).is_err());
    assert!(saved_public(&vault, Some(&host.id), Some(&host.id)).is_err());
    vault.catalog.hosts[0].auth = Auth::Password;
    assert!(saved_public(&vault, None, Some(&host.id)).is_err());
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
    let mut key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519)?;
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
    let info = saved_public(&vault, Some(&record.id), None)?;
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
        let passphrase = Uuid::new_v4().to_string();
        let mut encrypted = Credential {
            value: String::from_utf8(key.private_key_to_pem_pkcs8_passphrase(
                Cipher::aes_256_cbc(),
                passphrase.as_bytes(),
            )?)?,
            passphrase,
        };
        assert!(identity_public_key(&encrypted, &public)? == public);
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
