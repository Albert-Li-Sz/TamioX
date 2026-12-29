use crate::{
    blocking, store,
    store::{Auth, Catalog, Edit, Vault},
    Reply,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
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
    pending_local: usize,
    disabled_automatic: usize,
    disabled_startup: usize,
    skipped_forwards: usize,
}

#[derive(Serialize)]
pub(crate) struct BackupResult {
    catalog: Option<Catalog>,
    review: Review,
}

fn portable(mut vault: Vault) -> Vault {
    // Device approvals, credentials for sync and MCP client permissions
    // must stay in the encrypted database on the device that issued them.
    vault.local.clear();
    vault.catalog.known.clear();
    vault.catalog.activity.clear();
    for host in &mut vault.catalog.hosts {
        host.pinned = false;
    }
    // A stale entry from a previous version must not carry a deleted login
    // to another device. Only include credentials referenced by live records.
    let required: HashSet<_> = vault
        .catalog
        .hosts
        .iter()
        .filter(|h| matches!(h.auth, Auth::Password | Auth::Key))
        .map(|h| &h.id)
        .chain(
            vault
                .catalog
                .identities
                .iter()
                .filter(|i| matches!(i.auth, Auth::Password | Auth::Key))
                .map(|i| &i.id),
        )
        .collect();
    vault.credentials.retain(|id, _| required.contains(id));
    vault
}

fn read_backup(path: &Path, password: &str) -> Result<Vault> {
    let mut input = Vec::new();
    fs::File::open(path)?
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() <= LIMIT && input.starts_with(FORMAT) && input.len() > FORMAT.len() + 16,
        "Invalid desktop backup"
    );
    let (salt, bytes) = input[FORMAT.len()..].split_at(16);
    let key = derive(password, salt);
    store::decode(&*key, bytes)
}

fn write_backup(path: &Path, password: &str, vault: Vault) -> Result<()> {
    let vault = portable(vault);
    let salt = uuid::Uuid::new_v4();
    let key = derive(password, salt.as_bytes());
    let data = store::encode(&*key, &vault)?;
    ensure!(data.len() + FORMAT.len() + 16 <= LIMIT, "Backup too large");
    // Publish only complete data at the chosen path. A failed write leaves
    // no partial destination and cannot overwrite a previous backup.
    let directory = path
        .parent()
        .context("Enter an absolute backup file path")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(FORMAT)?;
    file.write_all(salt.as_bytes())?;
    file.write_all(&data)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

// The same UUID may have diverged on two devices. Only reuse a reference
// when its meaning still matches the copy in the backup.
fn restore(vault: &mut Vault, mut incoming: Vault) -> Result<Review> {
    let mut review = Review::default();
    let catalog = &incoming.catalog;
    let mut ids = HashSet::new();
    for id in catalog
        .hosts
        .iter()
        .map(|h| &h.id)
        .chain(catalog.identities.iter().map(|i| &i.id))
        .chain(catalog.snippets.iter().map(|s| &s.id))
        .chain(catalog.forwards.iter().map(|f| &f.id))
    {
        ensure!(ids.insert(id), "Invalid desktop backup");
    }
    let mut identities = HashSet::new();
    let mut custom_agents = HashSet::new();
    for mut item in incoming.catalog.identities {
        let credential = incoming.credentials.remove(&item.id);
        if let Some(local) = vault.catalog.identities.iter().find(|v| v.id == item.id) {
            // Reusing an approved custom socket would authorize a restored
            // server to use a resource on this computer without confirmation.
            let same_login = match item.auth {
                Auth::Agent => {
                    item.agent_socket.is_empty()
                        && local.agent_socket.is_empty()
                        && local.agent_key == item.agent_key
                        && local.public_key == item.public_key
                }
                Auth::Password | Auth::Key => {
                    credential.is_some() && vault.credentials.get(&local.id) == credential.as_ref()
                }
                _ => false,
            };
            if local.auth == item.auth && local.username == item.username && same_login {
                identities.insert(item.id);
            }
        } else {
            review.disabled_automatic += usize::from(item.automatic);
            item.automatic = false;
            if item.auth == Auth::Agent && !item.agent_socket.is_empty() {
                custom_agents.insert(item.id.clone());
            }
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
        // A menu bar pin opts this device into background monitoring.
        item.pinned = false;
        if let Some(local) = vault.catalog.hosts.iter().find(|v| v.id == item.id) {
            if local.endpoint() == item.endpoint()
                && local.username == item.username
                && local.proxy == item.proxy
            {
                hosts.insert(item.id);
            }
            continue;
        }
        if item.auth == Auth::Identity && !identities.contains(&item.identity) {
            item.auth = Auth::Pending;
            item.identity.clear();
        }
        review.pending_auth += usize::from(item.auth == Auth::Pending);
        let pending_local = !item.proxy.is_empty()
            || item.auth == Auth::Auto
            || (item.auth == Auth::Agent && !item.agent_socket.is_empty())
            || (item.auth == Auth::Identity && custom_agents.contains(&item.identity));
        review.pending_local += usize::from(pending_local);
        if !item.startup.is_empty()
            && (item.auth == Auth::Pending || pending_local || !snippets.contains(&item.startup))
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
        if hosts.contains(&item.host) && item.target_address().is_some() {
            vault.edit(Edit::Forward(item), None)?;
        } else {
            // Earlier versions accepted any nonempty destination. Skip an
            // unusable rule without hiding an ID collision in another list.
            vault.check_new_id(&item.id)?;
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
            let incoming = read_backup(&path, &password)?;
            let mut review = Review::default();
            let catalog = db.update(|v| {
                review = restore(v, incoming)?;
                Ok(())
            })?;
            crate::reconcile_connections(&app, &catalog);
            Ok(BackupResult {
                catalog: Some(catalog),
                review,
            })
        } else {
            write_backup(&path, &password, db.snapshot()?)?;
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
            ..Default::default()
        };
        let snippet = Snippet {
            id: id(),
            name: "Welcome".into(),
            group: String::new(),
            code: "echo ready".into(),
            ..Default::default()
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
    fn portable_backups_exclude_device_secrets_history_and_trust() -> Result<()> {
        let mut src = source()?;
        let marker = id();
        src.credentials.insert(
            id(),
            Credential {
                value: marker.clone(),
                passphrase: String::new(),
            },
        );
        src.local
            .insert("sync".into(), serde_json::json!({"passphrase": marker}));
        src.catalog
            .known
            .insert("example.test".into(), marker.clone());
        src.catalog
            .activity
            .push(serde_json::from_value(serde_json::json!({
                "id": id(), "time": 1, "client":"test", "task":"test", "hosts":[],
                "tool":"list_hosts", "detail":marker, "outcome":"ok"
            }))?);
        let exported = portable(src);
        let json = serde_json::to_string(&exported)?;
        assert!(!json.contains(&marker));
        assert!(!json.contains("\"local\":"));
        assert!(exported.catalog.known.is_empty() && exported.catalog.activity.is_empty());
        assert_eq!(exported.credentials.len(), 1);
        Ok(())
    }

    #[test]
    fn restoring_servers_preserves_local_pins_and_ignores_incoming_pins() -> Result<()> {
        let mut src = source()?;
        src.catalog.hosts[0].pinned = true;
        let id = src.catalog.hosts[0].id.clone();
        let portable = portable(src.clone());
        assert!(!portable.host(&id)?.pinned);
        assert!(serde_json::to_value(portable.host(&id)?)?
            .get("pinned")
            .is_none());
        let mut dest = Vault::default();
        restore(&mut dest, src)?;
        assert!(!dest.host(&id)?.pinned);
        dest.edit(
            Edit::Pin {
                id: id.clone(),
                pinned: true,
            },
            None,
        )?;
        restore(&mut dest, portable)?;
        assert!(dest.host(&id)?.pinned);
        Ok(())
    }

    #[test]
    fn encrypted_backup_round_trip_refuses_overwrites_and_wrong_passwords() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.backup");
        let mut src = source()?;
        let private = Host {
            id: id(),
            address: "private.test".into(),
            username: "test".into(),
            port: 22,
            auth: Auth::Password,
            ..Default::default()
        };
        src.edit(
            Edit::Host(private),
            Some(Credential {
                value: id(),
                passphrase: String::new(),
            }),
        )?;
        src.local
            .insert("sync".into(), serde_json::json!({"passphrase":id()}));
        let password = Zeroizing::new(id());
        write_backup(&path, &password, src.clone())?;
        let first = fs::read(&path)?;
        assert!(first.starts_with(b"TamioDesktop\x01"));
        assert!(write_backup(&path, &password, Vault::default()).is_err());
        assert!(fs::read(&path)? == first);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        assert!(read_backup(&path, &id()).is_err());
        let incoming = read_backup(&path, &password)?;
        assert!(incoming.local.is_empty());
        let mut dest = Vault::default();
        restore(&mut dest, incoming)?;
        assert_eq!(dest.credentials.len(), 2);
        assert!(src.credentials == dest.credentials);
        assert!(src.catalog.hosts == dest.catalog.hosts);
        Ok(())
    }

    #[test]
    fn restore_ignores_forged_local_permissions_and_disables_auto_enrollment() -> Result<()> {
        for auth in [Auth::Auto, Auth::Agent, Auth::Identity, Auth::Password] {
            let mut src = source()?;
            let mut identity = src.catalog.identities[0].clone();
            identity.automatic = true;
            identity.username = "example".into();
            let mut host = src.catalog.hosts[0].clone();
            host.auth = auth.clone();
            match auth {
                Auth::Auto => host.username.clear(),
                Auth::Agent => host.agent_socket = "1password".into(),
                Auth::Identity => {
                    identity.auth = Auth::Agent;
                    identity.agent_socket = "1password".into();
                }
                Auth::Password => host.proxy = "example %h %p".into(),
                _ => unreachable!(),
            }
            src.edit_manual(Edit::Identity(identity.clone()), None, true)?;
            let private = (auth == Auth::Password).then(|| Credential {
                value: id(),
                passphrase: String::new(),
            });
            src.edit_manual(Edit::Host(host.clone()), private, true)?;
            assert!(src.login(&host.id).is_ok());
            assert!(!src.local.is_empty());
            let mut dest = Vault::default();
            dest.local.insert("timeout".into(), 9.into());
            let local = dest.local.clone();
            // Pass the actual source vault, including valid authorization
            // records, to simulate a backup crafted outside the app.
            let review = restore(&mut dest, src)?;
            assert_eq!(review.pending_local, 1);
            assert_eq!(review.disabled_startup, 1);
            assert_eq!(review.disabled_automatic, 1);
            assert!(dest.local == local);
            assert!(!dest.catalog.identities[0].automatic);
            assert!(dest.login(&host.id).is_err());
            let restored = dest.host(&host.id)?.clone();
            assert_eq!(restored.proxy, host.proxy);
            assert_eq!(restored.agent_socket, host.agent_socket);
            if matches!(auth, Auth::Identity | Auth::Auto) {
                dest.edit_manual(Edit::Identity(identity), None, true)?;
            }
            dest.edit_manual(Edit::Host(restored), None, true)?;
            assert!(dest.login(&host.id).is_ok());
        }
        Ok(())
    }

    #[test]
    fn restored_server_cannot_borrow_an_existing_custom_agent_permission() -> Result<()> {
        let mut src = source()?;
        let mut identity = src.catalog.identities[0].clone();
        identity.auth = Auth::Agent;
        identity.agent_socket = "1password".into();
        src.edit(Edit::Identity(identity.clone()), None)?;
        let mut dest = Vault::default();
        dest.edit_manual(Edit::Identity(identity), None, true)?;
        let local = dest.local.clone();
        let review = restore(&mut dest, src)?;
        assert_eq!(review.pending_auth, 1);
        assert!(dest.catalog.hosts[0].auth == Auth::Pending);
        assert!(dest.catalog.hosts[0].identity.is_empty());
        assert!(dest.local == local);
        Ok(())
    }

    #[test]
    fn duplicate_backup_ids_fail_before_adding_any_secret() -> Result<()> {
        let mut src = source()?;
        src.catalog.snippets[0]
            .id
            .clone_from(&src.catalog.identities[0].id);
        let mut dest = Vault::default();
        assert!(restore(&mut dest, src).is_err());
        assert!(dest.catalog.hosts.is_empty() && dest.credentials.is_empty());
        Ok(())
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

    #[test]
    fn invalid_legacy_forward_does_not_block_valid_servers_or_ipv6_rules() -> Result<()> {
        let mut src = source()?;
        let mut other = src.catalog.forwards[0].clone();
        src.catalog.forwards[0].destination = "invalid destination".into();
        other.id = id();
        other.destination = "[::1]".into();
        src.catalog.forwards.push(other);
        let mut dest = Vault::default();
        let review = restore(&mut dest, src)?;
        assert_eq!(review.skipped_forwards, 1);
        assert_eq!(dest.catalog.hosts.len(), 1);
        assert_eq!(dest.credentials.len(), 1);
        assert_eq!(dest.catalog.forwards.len(), 1);
        assert_eq!(dest.catalog.forwards[0].destination, "::1");
        Ok(())
    }
}
