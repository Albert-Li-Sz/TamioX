use super::{check_stage, Pulse, Report};
use crate::files::{
    local, remote_entry, transfer_panes, Browsers, Confirmation, Entry, Location, Pane,
};
use crate::{blocking, store, Reply};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::json;
use sha2::{Digest, Sha256};
use ssh2::{OpenFlags, OpenType};
use std::{
    collections::HashSet,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use tauri::{AppHandle, Manager};

const CHANGED: &str = "Source or partial file changed. Discard the partial copy and start again.";
static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

struct Lease(String);
impl Lease {
    fn acquire(id: String) -> Result<Self> {
        ensure!(
            ACTIVE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(id.clone()),
            "Transfer in progress"
        );
        Ok(Self(id))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
    }
}

pub(in crate::files) fn key(from: &Location, to: &Location, name: &str) -> Result<String> {
    let mut pair = json!([from, to, name]);
    // Sessions are ephemeral. Keep the verified endpoint, pin and effective
    // account in the key even when a fresh SSH channel replaces the old one.
    for n in 0..2 {
        if let Some(binding) = pair[n]["binding"].as_object_mut() {
            binding.remove("session");
        }
    }
    Ok(format!(
        "partial.v1:{}",
        URL_SAFE_NO_PAD.encode(Sha256::digest(serde_json::to_vec(&pair)?))
    ))
}

fn reader(pane: &Pane, path: &Path, expected: &Entry) -> Result<Box<dyn Read>> {
    ensure!(
        !expected.dir && !expected.link && expected.unavailable.is_none(),
        CHANGED
    );
    if let Some(s) = &pane.remote {
        ensure!(s.realpath(path)? == path, CHANGED);
        let mut f = s.open(path)?;
        ensure!(
            remote_entry(&expected.name, &f.stat()?).as_ref() == Some(expected),
            CHANGED
        );
        return Ok(Box::new(f));
    }
    Ok(Box::new(local::reader(path, expected)?))
}

fn folder(to: &Pane, value: &serde_json::Value) -> Result<PathBuf> {
    let id = uuid::Uuid::parse_str(value["id"].as_str().context(CHANGED)?)?;
    Ok(to.path.join(format!(".tamiox-partial-{id}")))
}

fn digest(reader: &mut dyn Read, bytes: u64, report: &mut Report) -> Result<Sha256> {
    let mut sha = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut limited = reader.take(bytes);
    while limited.limit() > 0 {
        report(Pulse::Check)?;
        let n = limited.read(&mut buffer)?;
        ensure!(n > 0, CHANGED);
        sha.update(&buffer[..n]);
    }
    Ok(sha)
}

pub(in crate::files) fn file_hash(
    pane: &Pane,
    name: &str,
    version: &str,
    mut check: impl FnMut() -> Result<()>,
) -> Result<Sha256> {
    pane.safe_name(name)?;
    let path = pane.path.join(name);
    let entry = pane.entry(&path)?;
    ensure!(entry.version() == version, "Source changed");
    ensure!(
        entry.size <= 64 * 1024 * 1024,
        "Content comparison supports files up to 64 MiB."
    );
    let mut file = reader(pane, &path, &entry)?;
    let hash = digest(&mut file, entry.size, &mut |_| check())?;
    ensure!(
        file.read(&mut [0])? == 0 && pane.entry(&path)? == entry,
        "Source changed"
    );
    Ok(hash)
}

#[tauri::command]
pub async fn compare_file_contents(
    app: AppHandle,
    from: Location,
    to: Location,
    name: String,
    source: String,
    target: String,
) -> Reply<bool> {
    blocking(move || {
        let browsers = app.state::<Browsers>();
        let (left, right) = transfer_panes(&app, &browsers, &from, &to, None, &mut Vec::new())?;
        let check = || {
            browsers.check(&from)?;
            browsers.check(&to)
        };
        let a = file_hash(&left, &name, &source, check)?;
        let b = file_hash(&right, &name, &target, check)?;
        check()?;
        ensure!(
            left.entry(&left.path.join(&name))?.version() == source,
            "Source changed"
        );
        Ok(a.finalize() == b.finalize())
    })
    .await
}

fn forget(db: &store::Store, key: &str) -> Result<()> {
    db.update(|v| {
        v.local.remove(key);
        Ok(())
    })?;
    Ok(())
}

pub(in crate::files) fn run(
    db: &store::Store,
    id: String,
    from: &Pane,
    to: &Pane,
    name: &str,
    confirmation: &Confirmation,
    report: &mut Report,
) -> Result<Option<String>> {
    let lease = Lease::acquire(id)?;
    let key = &lease.0;
    from.safe_name(name)?;
    to.safe_name(name)?;
    ensure!(
        from.remote.is_some() || to.remote.is_some(),
        "SSH required."
    );
    let source = from.path.join(name);
    let target = to.path.join(name);
    let entry = from.entry(&source)?;
    ensure!(to.lookup(&target)?.is_none(), "Destination exists");
    confirmation.check(&entry, None, super::Collision::Fail)?;
    let mut input = reader(from, &source, &entry)?;
    report(Pulse::Total(entry.size))?;
    report(Pulse::File(name))?;
    let record = db.snapshot()?.local.get(key).cloned();
    let mut new = record.is_none();
    let value = record.unwrap_or_else(
        || json!({"id":uuid::Uuid::new_v4().to_string(),"version":entry.version()}),
    );
    ensure!(value["version"] == entry.version(), CHANGED);
    let stage = folder(to, &value)?;
    if new {
        db.update(|vault| {
            ensure!(!vault.local.contains_key(key), CHANGED);
            vault.local.insert(key.clone(), value.clone());
            Ok(())
        })?;
    }
    if new || to.lookup(&stage)?.is_none() {
        to.mkdir(&stage)?;
        new = true;
    }
    let marker = to.entry(&stage)?;
    ensure!(marker.dir && !marker.link, CHANGED);
    if let Some(s) = &to.remote {
        ensure!(s.realpath(&stage)? == stage, CHANGED);
    }
    let payload = stage.join("payload");
    let existing = to.lookup(&payload)?;
    ensure!(!new || existing.is_none(), CHANGED);
    let offset = existing.as_ref().map_or(0, |e| e.size);
    ensure!(offset <= entry.size, CHANGED);
    let mut hash = digest(&mut input, offset, report)?;
    if let Some(prior) = &existing {
        let mut bytes = reader(to, &payload, prior)?;
        ensure!(
            digest(&mut bytes, offset, report)?.finalize() == hash.clone().finalize(),
            CHANGED
        );
        report(Pulse::Bytes(offset))?;
    }
    let mut append = |file: &mut dyn Write| -> Result<()> {
        let mut buffer = vec![0; 128 * 1024];
        let mut remaining = entry.size - offset;
        while remaining > 0 {
            report(Pulse::Check)?;
            let n = input.read(&mut buffer)?;
            ensure!(n > 0 && n as u64 <= remaining, CHANGED);
            file.write_all(&buffer[..n])?;
            hash.update(&buffer[..n]);
            remaining -= n as u64;
            report(Pulse::Bytes(n as u64))?;
        }
        ensure!(input.read(&mut buffer)? == 0, CHANGED);
        file.flush()?;
        Ok(())
    };
    check_stage(to, &stage, &marker)?;
    let remote_file = if let Some(s) = &to.remote {
        ensure!(s.realpath(&stage)? == stage, CHANGED);
        let mut file = if let Some(old) = existing {
            ensure!(s.realpath(&payload)? == payload, CHANGED);
            let mut f = s.open_mode(&payload, OpenFlags::WRITE, 0, OpenType::File)?;
            ensure!(remote_entry("payload", &f.stat()?) == Some(old), CHANGED);
            f.seek(SeekFrom::Start(offset))?;
            f
        } else {
            s.open_mode(
                &payload,
                OpenFlags::WRITE | OpenFlags::EXCLUSIVE,
                0o600,
                OpenType::File,
            )?
        };
        append(&mut file)?;
        Some(file)
    } else {
        let mut file = match existing {
            None => local::writer(&payload)?,
            Some(old) => local::resume_writer(&payload, &old)?,
        };
        append(&mut file)?;
        file.sync_all()?;
        None
    };
    let done = to.entry(&payload)?;
    ensure!(done.size == entry.size, CHANGED);
    let mut bytes = reader(to, &payload, &done)?;
    ensure!(
        digest(&mut bytes, done.size, report)?.finalize() == hash.finalize(),
        CHANGED
    );
    drop(bytes);
    report(Pulse::Check)?;
    check_stage(to, &stage, &marker)?;
    ensure!(
        from.entry(&source)? == entry
            && to.entry(&payload)? == done
            && to.lookup(&target)?.is_none(),
        CHANGED
    );
    // A cancelled verification must leave the partial file private and writable,
    // even when the source is read-only. Change mode on the original handle.
    if let Some(mut file) = remote_file {
        if let Some(mode) = entry.unix_mode {
            file.setstat(ssh2::FileStat {
                size: None,
                uid: None,
                gid: None,
                perm: Some(mode),
                atime: None,
                mtime: None,
            })?;
        }
        file.close()?;
        let closed = to.entry(&payload)?;
        ensure!(
            !closed.link && !closed.dir && closed.size == done.size,
            CHANGED
        );
        check_stage(to, &stage, &marker)?;
    }
    to.rename(&payload, &target)?;
    // An already published file is never offered for automatic retry.
    if to.remove_leaf(&stage, true).is_err() || forget(db, key).is_err() {
        let _ = report(Pulse::Warning(&format!(
            "Transfer complete. Previous items may remain in this folder.\n{}",
            to.display(&stage)
        )));
    }
    Ok(Some(name.to_owned()))
}

#[tauri::command]
pub async fn discard_partial(
    app: AppHandle,
    from: Location,
    to: Location,
    name: String,
) -> Reply<()> {
    blocking(move || {
        let lease = Lease::acquire(key(&from, &to, &name)?)?;
        let db = store(&app)?;
        let value = db
            .snapshot()?
            .local
            .get(&lease.0)
            .cloned()
            .context("No partial transfer was found.")?;
        let browsers = app.state::<Browsers>();
        let (_, target) = transfer_panes(&app, &browsers, &from, &to, None, &mut Vec::new())?;
        let stage = folder(&target, &value)?;
        if let Some(marker) = target.lookup(&stage)? {
            ensure!(marker.dir && !marker.link, CHANGED);
            let payload = stage.join("payload");
            browsers.check(&to)?;
            if let Some(item) = target.lookup(&payload)? {
                ensure!(!item.link && !item.dir, CHANGED);
                check_stage(&target, &stage, &marker)?;
                target.remove_leaf(&payload, false)?;
            }
            target.remove_leaf(&stage, true)?;
        }
        forget(db, &lease.0)
    })
    .await
}
