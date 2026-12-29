use crate::{
    blocking, store,
    store::{Auth, Catalog, Edit, Vault},
    Reply,
};
use anyhow::{ensure, Result};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::PathBuf,
};
use tauri::AppHandle;
use zeroize::Zeroizing;

const FORMAT: &[u8] = b"TamioDesktop\x01";
const LIMIT: usize = 32 * 1024 * 1024;
fn derive(password: &str, salt: &[u8]) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(pbkdf2::pbkdf2_hmac_array::<sha2::Sha256, 32>(
        password.as_bytes(),
        salt,
        600_000,
    ))
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Review {
    pending_auth: usize,
    disabled_startup: usize,
    skipped_forwards: usize,
}

#[derive(Serialize)]
pub(crate) struct BackupResult {
    catalog: Option<Catalog>,
    review: Review,
}

// The same UUID may have diverged on two devices. Only reuse a reference
// when its meaning still matches the copy in the backup.
fn restore(vault: &mut Vault, mut incoming: Vault) -> Result<Review> {
    let mut review = Review::default();
    let mut identities = HashSet::new();
    for item in incoming.catalog.identities {
        let credential = incoming.credentials.remove(&item.id);
        if let Some(local) = vault.catalog.identities.iter().find(|v| v.id == item.id) {
            if local.auth == item.auth
                && credential.is_some()
                && vault.credentials.get(&local.id) == credential.as_ref()
            {
                identities.insert(item.id);
            }
        } else {
            identities.insert(item.id.clone());
            vault.edit(Edit::Identity(item), credential)?;
        }
    }
    let mut snippets = HashSet::new();
    for item in incoming.catalog.snippets {
        if let Some(local) = vault.catalog.snippets.iter().find(|v| v.id == item.id) {
            if local.code == item.code {
                snippets.insert(item.id);
            }
        } else {
            snippets.insert(item.id.clone());
            vault.edit(Edit::Snippet(item), None)?;
        }
    }
    let mut hosts = HashSet::new();
    for mut item in incoming.catalog.hosts {
        if let Some(local) = vault.catalog.hosts.iter().find(|v| v.id == item.id) {
            if local.endpoint() == item.endpoint() && local.username == item.username {
                hosts.insert(item.id);
            }
            continue;
        }
        if item.auth == Auth::Identity && !identities.contains(&item.identity) {
            item.auth = Auth::Pending;
            item.identity.clear();
        }
        review.pending_auth += usize::from(item.auth == Auth::Pending);
        if !item.startup.is_empty()
            && (item.auth == Auth::Pending || !snippets.contains(&item.startup))
        {
            item.startup.clear();
            review.disabled_startup += 1;
        }
        hosts.insert(item.id.clone());
        let credential = incoming.credentials.remove(&item.id);
        vault.edit(Edit::Host(item), credential)?;
    }
    for item in incoming.catalog.forwards {
        if vault.catalog.forwards.iter().any(|v| v.id == item.id) {
            continue;
        }
        if hosts.contains(&item.host) {
            vault.edit(Edit::Forward(item), None)?;
        } else {
            review.skipped_forwards += 1;
        }
    }
    Ok(review)
}
#[tauri::command]
pub async fn backup(
    app: AppHandle,
    path: PathBuf,
    password: String,
    import: bool,
) -> Reply<BackupResult> {
    let password = Zeroizing::new(password);
    blocking(move || {
        ensure!(path.is_absolute(), "Enter an absolute backup file path");
        ensure!(
            password.chars().count() >= 12,
            "Use at least 12 characters."
        );
        let db = store(&app)?;
        if import {
            let mut input = vec![];
            fs::File::open(path)?
                .take((LIMIT + 1) as u64)
                .read_to_end(&mut input)?;
            ensure!(
                input.len() <= LIMIT
                    && input.starts_with(FORMAT)
                    && input.len() > FORMAT.len() + 16,
                "Invalid desktop backup"
            );
            let (salt, bytes) = input[FORMAT.len()..].split_at(16);
            let key = derive(&password, salt);
            let incoming = store::decode(&*key, bytes)?;
            let mut review = Review::default();
            let catalog = db.update(|v| {
                review = restore(v, incoming)?;
                Ok(())
            })?;
            Ok(BackupResult {
                catalog: Some(catalog),
                review,
            })
        } else {
            let mut vault = db.snapshot()?;
            // Backups contain only records the desktop importer restores.
            vault.catalog.known.clear();
            vault.catalog.activity.clear();
            let salt = uuid::Uuid::new_v4();
            let key = derive(&password, salt.as_bytes());
            let data = store::encode(&*key, &vault)?;
            ensure!(data.len() + FORMAT.len() + 16 <= LIMIT, "Backup too large");
            let mut file = fs::File::create_new(&path)?;
            file.write_all(FORMAT)?;
            file.write_all(salt.as_bytes())?;
            file.write_all(&data)?;
            file.sync_all()?;
            Ok(BackupResult {
                catalog: None,
                review: Review::default(),
            })
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Credential, Forward, Host, Identity, Snippet};
    use uuid::Uuid;

    fn id() -> String {
        Uuid::new_v4().to_string()
    }

    fn source() -> Result<Vault> {
        let mut vault = Vault::default();
        let identity = Identity {
            id: id(),
            name: "Login".into(),
            group: String::new(),
            auth: Auth::Password,
        };
        let snippet = Snippet {
            id: id(),
            name: "Welcome".into(),
            group: String::new(),
            code: "echo ready".into(),
        };
        let host = Host {
            id: id(),
            address: "one.test".into(),
            username: "user".into(),
            port: 22,
            auth: Auth::Identity,
            identity: identity.id.clone(),
            startup: snippet.id.clone(),
            ..Host::default()
        };
        let forward = Forward {
            id: id(),
            name: "Local".into(),
            host: host.id.clone(),
            remote: false,
            listen: 2345,
            destination: "localhost".into(),
            port: 80,
        };
        vault.edit(
            Edit::Identity(identity),
            Some(Credential {
                value: id(),
                passphrase: String::new(),
            }),
        )?;
        vault.edit(Edit::Snippet(snippet), None)?;
        vault.edit(Edit::Host(host), None)?;
        vault.edit(Edit::Forward(forward), None)?;
        Ok(vault)
    }

    #[test]
    fn restore_keeps_compatible_references_and_leaves_local_trust_alone() -> Result<()> {
        for existing in [false, true] {
            let mut src = source()?;
            let mut dest = Vault::default();
            let host = src.catalog.hosts[0].clone();
            let secret = src.credentials[&host.identity].clone();
            if existing {
                dest.edit(
                    Edit::Identity(src.catalog.identities[0].clone()),
                    Some(secret.clone()),
                )?;
                dest.edit(Edit::Snippet(src.catalog.snippets[0].clone()), None)?;
            }
            src.catalog.known.insert(host.endpoint(), id());
            let review = restore(&mut dest, src)?;
            assert_eq!(
                (
                    review.pending_auth,
                    review.disabled_startup,
                    review.skipped_forwards
                ),
                (0, 0, 0)
            );
            let login = dest.login(&host.id)?;
            assert!(login.secret == secret && login.pin.is_none());
            assert_eq!(login.host.startup, host.startup);
            assert_eq!(dest.catalog.forwards.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn restore_never_binds_a_different_local_secret_or_command() -> Result<()> {
        for change_secret in [false, true] {
            let src = source()?;
            let mut dest = Vault::default();
            let host = src.catalog.hosts[0].clone();
            let mut secret = src.credentials[&host.identity].clone();
            if change_secret {
                secret.value = id();
            }
            dest.edit(
                Edit::Identity(src.catalog.identities[0].clone()),
                Some(secret.clone()),
            )?;
            let mut snippet = src.catalog.snippets[0].clone();
            snippet.code = "echo different".into();
            dest.edit(Edit::Snippet(snippet), None)?;
            let review = restore(&mut dest, src)?;
            assert_eq!(review.pending_auth, usize::from(change_secret));
            assert_eq!(review.disabled_startup, 1);
            assert!(dest.host(&host.id)?.startup.is_empty());
            assert!(dest.credentials[&host.identity] == secret);
            assert_eq!(dest.login(&host.id).is_err(), change_secret);
            if change_secret {
                let restored = dest.host(&host.id)?;
                assert!(restored.auth == Auth::Pending && restored.identity.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn restore_skips_forwards_when_the_existing_host_changed() -> Result<()> {
        let src = source()?;
        let mut dest = Vault::default();
        let existing = Host {
            id: src.catalog.hosts[0].id.clone(),
            address: "other.test".into(),
            port: 22,
            username: "user".into(),
            ..Host::default()
        };
        dest.edit(Edit::Host(existing), None)?;
        let review = restore(&mut dest, src)?;
        assert_eq!(review.skipped_forwards, 1);
        assert!(dest.catalog.forwards.is_empty());
        assert_eq!(dest.catalog.hosts[0].address, "other.test");
        Ok(())
    }
}
