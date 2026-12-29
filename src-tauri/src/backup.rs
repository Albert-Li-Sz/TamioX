use crate::{
    blocking, store,
    store::{Catalog, Edit, Vault},
    Reply,
};
use anyhow::{ensure, Result};
use std::{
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
// Missing records only. Trust decisions stay on the machine where the fingerprint was verified.
fn restore(vault: &mut Vault, mut incoming: Vault) -> Result<()> {
    for item in incoming.catalog.identities {
        if !vault.catalog.identities.iter().any(|v| v.id == item.id) {
            let credential = incoming.credentials.remove(&item.id);
            vault.edit(Edit::Identity(item), credential)?;
        }
    }
    for item in incoming.catalog.snippets {
        if !vault.catalog.snippets.iter().any(|v| v.id == item.id) {
            vault.edit(Edit::Snippet(item), None)?;
        }
    }
    for item in incoming.catalog.hosts {
        if !vault.catalog.hosts.iter().any(|v| v.id == item.id) {
            let credential = incoming.credentials.remove(&item.id);
            vault.edit(Edit::Host(item), credential)?;
        }
    }
    for item in incoming.catalog.forwards {
        if !vault.catalog.forwards.iter().any(|v| v.id == item.id) {
            vault.edit(Edit::Forward(item), None)?;
        }
    }
    Ok(())
}
#[tauri::command]
pub async fn backup(
    app: AppHandle,
    path: PathBuf,
    password: String,
    import: bool,
) -> Reply<Catalog> {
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
            db.update(|v| restore(v, incoming))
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
            Ok(vault.catalog)
        }
    })
    .await
}
