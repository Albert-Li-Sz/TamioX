use super::{local, name_of, parent, remote_entry, safe_name, Entry, Pane, Trash};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use ssh2::{OpenFlags, OpenType};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Collision {
    #[default]
    Fail,
    Skip,
    KeepBoth,
    Replace,
    Merge,
}

pub(super) enum Pulse<'a> {
    Check,
    File(&'a str),
    Total(u64),
    Bytes(u64),
}

type Report<'a> = dyn FnMut(Pulse<'_>) -> Result<()> + 'a;

fn numbered(name: &str, dir: bool, number: u32) -> String {
    if !dir {
        if let Some((stem, ext)) = name.rsplit_once('.') {
            if !stem.is_empty() && !ext.is_empty() {
                return format!("{stem} {number}.{ext}");
            }
        }
    }
    format!("{name} {number}")
}

struct Tree {
    entry: Entry,
    children: Vec<Tree>,
}

impl Tree {
    fn scan(
        pane: &Pane,
        file: &Path,
        entry: Entry,
        depth: usize,
        total: &mut u64,
        report: &mut Report,
    ) -> Result<Self> {
        report(Pulse::Check)?;
        ensure!(depth < 64, "Too many nested folders");
        ensure!(
            !entry.link,
            "Symbolic links cannot be transferred\n{}",
            pane.display(file)
        );
        let mut children = Vec::new();
        if entry.dir {
            for item in pane.contents(file, true)? {
                let path = file.join(&item.name);
                children.push(Self::scan(pane, &path, item, depth + 1, total, report)?);
            }
        } else {
            *total = total.saturating_add(entry.size);
        }
        Ok(Self { entry, children })
    }

    fn copy(
        &self,
        from: &Pane,
        to: &Pane,
        source: &Path,
        staged: &Path,
        report: &mut Report,
    ) -> Result<()> {
        report(Pulse::File(&self.entry.name))?;
        if self.entry.dir {
            ensure!(from.entry(source)? == self.entry, "Source folder changed");
            to.mkdir(staged)?;
            for child in &self.children {
                let name = &child.entry.name;
                child.copy(from, to, &source.join(name), &staged.join(name), report)?;
            }
        } else {
            let mut reader: Box<dyn Read> = if let Some(s) = &from.remote {
                ensure!(
                    s.realpath(source)? == source && from.entry(source)? == self.entry,
                    "Source changed"
                );
                let mut file = s.open(source)?;
                ensure!(
                    remote_entry(&self.entry.name, &file.stat()?).as_ref() == Some(&self.entry),
                    "Source changed"
                );
                Box::new(file)
            } else {
                Box::new(local::reader(source, &self.entry)?)
            };
            let mut copy = |writer: &mut dyn Write| -> Result<()> {
                let mut buffer = vec![0_u8; 128 * 1024];
                let mut remaining = self.entry.size;
                loop {
                    report(Pulse::Check)?;
                    let n = reader.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    remaining = remaining
                        .checked_sub(n as u64)
                        .context("Source grew during transfer")?;
                    writer.write_all(&buffer[..n])?;
                    report(Pulse::Bytes(n as u64))?;
                }
                ensure!(remaining == 0, "Incomplete transfer");
                writer.flush()?;
                Ok(())
            };
            if let Some(s) = &to.remote {
                ensure!(
                    s.realpath(parent(staged)?)? == parent(staged)?,
                    "Folder changed"
                );
                let mut out = s.open_mode(
                    staged,
                    OpenFlags::WRITE | OpenFlags::EXCLUSIVE,
                    0o600,
                    OpenType::File,
                )?;
                copy(&mut out)?;
                // ssh2's flush is a no-op. Propagate a server-side close failure.
                out.close()?;
            } else {
                let mut out = local::writer(staged)?;
                copy(&mut out)?;
                out.sync_data()?;
            }
        }
        ensure!(
            from.entry(source)? == self.entry,
            "Source changed during transfer"
        );
        Ok(())
    }
}

// Plan all merge conflicts before copying. Whole non-conflicting subtrees
// require just one rename, and unrelated destination files stay in place.
struct Change {
    incoming: PathBuf,
    target: PathBuf,
    expected: Option<Entry>,
    backup: Option<PathBuf>,
    installed: Option<Entry>,
}

impl Change {
    fn new(incoming: PathBuf, target: PathBuf, expected: Option<Entry>) -> Result<Self> {
        ensure!(
            !expected.as_ref().is_some_and(|e| e.link),
            "Cannot overwrite a symbolic link"
        );
        Ok(Self {
            incoming,
            target,
            expected,
            backup: None,
            installed: None,
        })
    }

    fn merge(
        to: &Pane,
        tree: &Tree,
        staged: &Path,
        folder: &Path,
        changes: &mut Vec<Self>,
        report: &mut Report,
    ) -> Result<()> {
        for child in &tree.children {
            report(Pulse::Check)?;
            let target = folder.join(&child.entry.name);
            let incoming = staged.join(&child.entry.name);
            let expected = to.lookup(&target)?;
            if child.entry.dir && expected.as_ref().is_some_and(|item| item.dir) {
                Self::merge(to, child, &incoming, &target, changes, report)?;
            } else {
                changes.push(Self::new(incoming, target, expected)?);
            }
        }
        Ok(())
    }

    fn install(
        &mut self,
        to: &Pane,
        stage: &Path,
        n: usize,
        original: Option<&Entry>,
        report: &mut Report,
    ) -> Result<()> {
        report(Pulse::Check)?;
        let mut incoming = to.entry(&self.incoming)?;
        ensure!(!incoming.link, "Source changed");
        ensure!(
            original.is_none_or(|item| item == &incoming),
            "Source changed"
        );
        incoming.name = name_of(&self.target)?.to_owned();
        incoming.hidden |= incoming.name.starts_with('.');
        let existing = to.lookup(&self.target)?;
        ensure!(
            existing == self.expected,
            "Destination changed, refresh and try again"
        );
        if existing.is_some() {
            let folder = stage.join(format!("old-{n}"));
            to.mkdir(&folder)?;
            let backup = folder.join(&incoming.name);
            // The server may commit the rename even if its reply is lost.
            // Record the recovery path before issuing that request.
            self.backup = Some(backup.clone());
            to.rename(&self.target, &backup)?;
            ensure!(to.lookup(&backup)? == self.expected, "Destination changed");
            report(Pulse::Check)?;
            if let Some(original) = original {
                ensure!(to.entry(&self.incoming)? == *original, "Source changed");
            }
        }
        to.rename(&self.incoming, &self.target)?;
        self.installed = Some(incoming);
        Ok(())
    }

    fn undo(&mut self, to: &Pane) -> Result<()> {
        if self.installed.is_some() {
            ensure!(
                to.lookup(&self.target)? == self.installed,
                "Destination changed during rollback"
            );
            to.rename(&self.target, &self.incoming)?;
        }
        if let Some(old) = &self.backup {
            if to.lookup(old)?.is_some() {
                to.rename(old, &self.target)?;
            } else {
                ensure!(
                    to.lookup(&self.target)? == self.expected,
                    "Previous item unavailable"
                );
            }
        }
        Ok(())
    }
}

fn check_stage(to: &Pane, stage: &Path, marker: &Entry) -> Result<()> {
    let current = to.entry(stage)?;
    ensure!(
        current.dir && current.stamp.0 == marker.stamp.0,
        "Temporary folder changed"
    );
    Ok(())
}

fn keep_both(
    to: &Pane,
    source: &Path,
    entry: &Entry,
    moving: bool,
    report: &mut Report,
) -> Result<String> {
    for n in 1..=u32::MAX {
        report(Pulse::Check)?;
        let name = if n == 1 {
            entry.name.clone()
        } else {
            numbered(&entry.name, entry.dir, n)
        };
        let target = to.path.join(&name);
        if to.lookup(&target)?.is_some() {
            continue;
        }
        let incoming = to.entry(source)?;
        ensure!(
            !incoming.link && (!moving || &incoming == entry),
            "Source changed"
        );
        match to.rename(source, &target) {
            Ok(()) => return Ok(name),
            // Another job won this name during publication. Retry without
            // ever using an overwriting rename.
            Err(_) if to.lookup(&target)?.is_some() => continue,
            Err(e) => return Err(e),
        }
    }
    bail!("No available filename")
}

pub(super) fn run(
    from: &Pane,
    to: &Pane,
    name: &str,
    collision: Collision,
    moving: bool,
    trash: &Trash,
    report: &mut Report,
) -> Result<Option<String>> {
    safe_name(name)?;
    let same = match (&from.remote, &to.remote) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    };
    ensure!(!moving || same, "Moves require the same server");
    ensure!(
        !moving || collision != Collision::Merge,
        "Moves cannot merge folders"
    );
    report(Pulse::Check)?;
    let source = from.path.join(name);
    let target = to.path.join(name);
    let entry = from.entry(&source)?;
    ensure!(!entry.link, "Symbolic links cannot be transferred");
    if moving && !entry.dir {
        report(Pulse::Total(entry.size))?;
    }
    let existing = to.lookup(&target)?;
    if existing.is_some() {
        match collision {
            Collision::Skip => return Ok(None),
            Collision::Fail => bail!("Destination exists"),
            Collision::Merge => ensure!(
                entry.dir && existing.as_ref().is_some_and(|e| e.dir),
                "Only folders can be merged"
            ),
            _ => (),
        }
    }
    if same {
        ensure!(!to.path.starts_with(&source), "Cannot copy into itself");
        if collision != Collision::KeepBoth {
            ensure!(
                !source.starts_with(&target),
                "Cannot replace the source or its parent"
            );
        }
    }
    if moving && (existing.is_none() || collision == Collision::KeepBoth) {
        report(Pulse::Check)?;
        if collision == Collision::KeepBoth {
            return Ok(Some(keep_both(to, &source, &entry, true, report)?));
        }
        ensure!(from.entry(&source)? == entry, "Source changed");
        to.rename(&source, &target)?;
        return Ok(Some(name.to_owned()));
    }

    let mut total = 0;
    let (original, tree) = if moving {
        (Some(entry), None)
    } else {
        let tree = Tree::scan(from, &source, entry, 0, &mut total, report)?;
        report(Pulse::Total(total))?;
        (None, Some(tree))
    };
    let stage = to
        .path
        .join(format!(".tamiox-transfer-{}", uuid::Uuid::new_v4()));
    let staged = if moving {
        source.clone()
    } else {
        stage.join("payload")
    };
    let mut changes = Vec::new();
    if collision == Collision::Merge && existing.is_some() {
        Change::merge(
            to,
            tree.as_ref().context("Missing source folder")?,
            &staged,
            &target,
            &mut changes,
            report,
        )?;
    } else if collision != Collision::KeepBoth {
        changes.push(Change::new(staged.clone(), target, existing)?);
    }

    // Keep the original and all replacements on the destination volume.
    // Cancellation, failed reads and full disks leave the original untouched.
    report(Pulse::Check)?;
    to.mkdir(&stage)?;
    let marker = to.entry(&stage)?;
    let mut preserve = false;
    let result = (|| -> Result<Option<String>> {
        if let Some(tree) = &tree {
            tree.copy(from, to, &source, &staged, report)?;
            check_stage(to, &stage, &marker)?;
            if collision == Collision::KeepBoth {
                return Ok(Some(keep_both(to, &staged, &tree.entry, false, report)?));
            }
        }
        for (n, change) in changes.iter_mut().enumerate() {
            change.install(to, &stage, n, original.as_ref(), report)?;
        }
        report(Pulse::Check)?;
        Ok(Some(name.to_owned()))
    })();

    check_stage(to, &stage, &marker)
        .with_context(|| format!("Check the temporary folder.\n{}", to.display(&stage)))?;
    if result.is_err() {
        // Attempt every reversal even if one of them fails. Never discard an
        // old copy if its original location could not be restored.
        for change in changes.iter_mut().rev() {
            if change.undo(to).is_err() {
                preserve = true;
            }
        }
    } else if to.remote.is_none() {
        let old: Vec<_> = changes
            .iter()
            .filter_map(|change| change.backup.clone())
            .collect();
        if !old.is_empty() {
            trash(&old).with_context(|| {
                format!(
                    "Transfer complete. Previous items may remain in this folder.\n{}",
                    to.display(&stage)
                )
            })?;
        }
    }
    if preserve {
        bail!(
            "Transfer interrupted. Recover previous items from this folder.\n{}",
            to.display(&stage)
        );
    }
    // Clean only the payload and backups we own. Unexpected files inside
    // the workspace must make rmdir fail, never get recursively deleted.
    let clean = || -> Result<()> {
        if !moving && to.lookup(&staged)?.is_some() {
            to.remove_tree(&staged, 0)?;
        }
        for change in &changes {
            if let Some(backup) = &change.backup {
                if result.is_ok() && to.remote.is_some() {
                    ensure!(
                        to.lookup(backup)? == change.expected,
                        "Previous item changed"
                    );
                    to.remove_tree(backup, 0)?;
                }
                to.remove_leaf(parent(backup)?, true)?;
            }
        }
        to.remove_leaf(&stage, true)
    };
    clean().with_context(|| format!("Check the temporary folder.\n{}", to.display(&stage)))?;
    result
}
