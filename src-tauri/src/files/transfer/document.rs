use super::{check_stage, Change};
use crate::files::{parent, remote_entry, transfer_panes, Browsers, Entry, Location, Pane};
use crate::{blocking, Reply};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use sha2::{Digest, Sha256};
use ssh2::{OpenFlags, OpenType};
use std::{
    io::{Read, Write},
    path::Path,
};
use tauri::{AppHandle, Manager};

const LIMIT: u64 = 1024 * 1024;
const UNSUPPORTED: &str = "Only regular UTF-8 files up to 1 MiB can be edited.";
const CHANGED: &str = "The remote file changed. Reload and review the changes.";

#[derive(Serialize)]
pub struct Document {
    pub text: String,
    pub revision: String,
}

fn check_text(text: &str) -> Result<()> {
    ensure!(
        text.len() <= LIMIT as usize
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
        UNSUPPORTED
    );
    let rest = text.replace("\r\n", "");
    ensure!(
        !rest.contains('\r') && !(text.contains("\r\n") && rest.contains('\n')),
        "Mixed or unsupported line endings."
    );
    Ok(())
}

pub(in crate::files) fn read(pane: &Pane, path: &Path, entry: &Entry) -> Result<Document> {
    let sftp = pane.remote.as_ref().context(UNSUPPORTED)?;
    ensure!(
        !entry.dir && !entry.link && entry.size <= LIMIT && entry.unavailable.is_none(),
        UNSUPPORTED
    );
    ensure!(
        sftp.realpath(path)? == path && pane.entry(path)? == *entry,
        CHANGED
    );
    let mut file = sftp.open(path)?;
    ensure!(
        remote_entry(&entry.name, &file.stat()?).as_ref() == Some(entry),
        CHANGED
    );
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == entry.size && pane.entry(path)? == *entry,
        CHANGED
    );
    let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!(UNSUPPORTED))?;
    check_text(&text)?;
    let revision = format!(
        "{}:{}",
        entry.version(),
        STANDARD.encode(Sha256::digest(text.as_bytes()))
    );
    Ok(Document { text, revision })
}

// Recheck the original bytes after moving them aside. SFTP v3 metadata alone
// cannot detect a same-size edit in the same second.
pub(in crate::files) fn save(
    pane: &Pane,
    name: &str,
    expected: &str,
    text: &str,
    check: impl Fn() -> Result<()>,
) -> Result<()> {
    check_text(text)?;
    pane.safe_name(name)?;
    let sftp = pane.remote.as_ref().context(UNSUPPORTED)?;
    let path = pane.path.join(name);
    let (entry, mode) = if expected.is_empty() {
        // Save As only creates a private file. An absent revision never grants overwrite.
        ensure!(pane.lookup(&path)?.is_none(), "Destination exists");
        (None, 0o600)
    } else {
        let entry = pane.entry(&path)?;
        ensure!(read(pane, &path, &entry)?.revision == expected, CHANGED);
        let mode = sftp.lstat(&path)?.perm.context(UNSUPPORTED)? & 0o7777;
        ensure!(mode & 0o7200 == 0o200, "Cannot safely replace this file.");
        (Some(entry), mode)
    };
    let stage = pane
        .path
        .join(format!(".tamiox-edit-{}", uuid::Uuid::new_v4()));
    let staged = stage.join("payload");
    let mut change = Change::new(staged.clone(), path, entry.clone())?;
    check()?;
    pane.mkdir(&stage)?;
    let marker = pane.entry(&stage)?;
    let result = (|| -> Result<()> {
        ensure!(sftp.realpath(&stage)? == stage, CHANGED);
        let mut file = sftp.open_mode(
            &staged,
            OpenFlags::WRITE | OpenFlags::EXCLUSIVE,
            0o600,
            OpenType::File,
        )?;
        file.write_all(text.as_bytes())?;
        file.setstat(ssh2::FileStat {
            size: None,
            uid: None,
            gid: None,
            perm: Some(mode),
            atime: None,
            mtime: None,
        })?;
        file.close()?;
        let new = pane.entry(&staged)?;
        ensure!(
            entry
                .as_ref()
                .is_none_or(|original| new.stamp == original.stamp)
                && new.unix_mode == Some(mode),
            "Cannot safely replace this file."
        );
        ensure!(
            read(pane, &staged, &new)?.text == text,
            "Incomplete transfer"
        );
        check_stage(pane, &stage, &marker)?;
        change.install(pane, &stage, 0, Some(&new), &mut |_| check())?;
        if let Some(original) = &entry {
            let old = change.backup.as_ref().context(CHANGED)?;
            ensure!(read(pane, old, original)?.revision == expected, CHANGED);
        }
        Ok(())
    })();
    check_stage(pane, &stage, &marker)
        .with_context(|| format!("Check the temporary folder.\n{}", pane.display(&stage)))?;
    if result.is_err() {
        change.undo(pane).with_context(|| {
            format!(
                "Transfer interrupted. Recover previous items from this folder.\n{}",
                pane.display(&stage)
            )
        })?;
        let _ = pane.remove_leaf(&staged, false);
    }
    if let Some(old) = change.backup {
        if result.is_ok() {
            pane.remove_leaf(&old, false)?;
        }
        pane.remove_leaf(parent(&old)?, true)?;
    }
    pane.remove_leaf(&stage, true)?;
    result
}

#[tauri::command]
pub async fn sftp_document(
    app: AppHandle,
    folder: Location,
    name: String,
    text: Option<String>,
    revision: String,
) -> Reply<Option<Document>> {
    blocking(move || {
        ensure!(folder.host.is_some(), UNSUPPORTED);
        let browsers = app.state::<Browsers>();
        let (pane, _) = transfer_panes(&app, &browsers, &folder, &folder, None, &mut Vec::new())?;
        pane.safe_name(&name)?;
        let path = pane.path.join(&name);
        if let Some(body) = text {
            save(&pane, &name, &revision, &body, || browsers.check(&folder))?;
            Ok(None)
        } else {
            let entry = pane.entry(&path)?;
            ensure!(revision.is_empty() || entry.version() == revision, CHANGED);
            let doc = read(&pane, &path, &entry)?;
            browsers.check(&folder)?;
            Ok(Some(doc))
        }
    })
    .await
}

#[test]
fn refuse_binary_oversized_and_mixed_text() {
    for input in ["x\0y", "a\r\nb\n", "a\rb", &"a".repeat(1_048_577)] {
        assert!(check_text(input).is_err());
    }
    assert!(check_text("中文\r\n\tend").is_ok());
}
