//! Audit records live beside the vault, never in the catalog or the sync payload.
//! Encrypt metadata separately so paging through requests never loads their output.
use super::{ClearReason, Entry, Policy, Record};
use crate::store::Store;
use aes_gcm::{
    aead::{Aead, AeadCore, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const DAY: u64 = 86_400_000;
const MIB: u64 = 1024 * 1024;
const INVALID: &str = "Could not read encrypted audit data.";
const FULL: &str = "Audit storage is full.";
const RESTORE_FULL: &str = "There is not enough room for this audit history. Restore without audit records or increase the audit limit.";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// Only opaque lookup digests, ordering, cleanup deadlines and encrypted sizes
// are indexed. A NULL deadline reserves an active request against cleanup.
fn init(db: &Connection) -> Result<()> {
    if db.table_exists(None, "audit_state")? {
        let columns = db
            .prepare("PRAGMA table_info(audit_records)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !columns.iter().any(|column| column == "chain_prev") {
            db.execute(
                "ALTER TABLE audit_records ADD COLUMN chain_prev BLOB NOT NULL DEFAULT X''",
                [],
            )?;
        }
        if !columns.iter().any(|column| column == "chain_hash") {
            db.execute(
                "ALTER TABLE audit_records ADD COLUMN chain_hash BLOB NOT NULL DEFAULT X''",
                [],
            )?;
        }
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE audit_state (
            id INTEGER PRIMARY KEY CHECK(id=1), policy BLOB, bytes INTEGER NOT NULL DEFAULT 0
        );
        INSERT INTO audit_state(id) VALUES(1);
        CREATE TABLE audit_records (
            seq INTEGER PRIMARY KEY AUTOINCREMENT, tag BLOB NOT NULL UNIQUE,
            deadline INTEGER, body BLOB NOT NULL, output_size INTEGER NOT NULL,
            chain_prev BLOB NOT NULL DEFAULT X'', chain_hash BLOB NOT NULL DEFAULT X''
        );
        CREATE INDEX audit_expiry ON audit_records(deadline);
        CREATE INDEX audit_output_expiry ON audit_records(deadline) WHERE output_size>0;
        CREATE TABLE audit_outputs (
            seq INTEGER NOT NULL, slot INTEGER NOT NULL, body BLOB NOT NULL,
            PRIMARY KEY(seq,slot)
        ) WITHOUT ROWID;
        CREATE TRIGGER audit_added AFTER INSERT ON audit_records BEGIN
            UPDATE audit_state SET bytes=bytes+length(new.body)+new.output_size;
        END;
        CREATE TRIGGER audit_changed AFTER UPDATE ON audit_records BEGIN
            UPDATE audit_state SET bytes=bytes+length(new.body)+new.output_size-length(old.body)-old.output_size;
        END;
        CREATE TRIGGER audit_removed AFTER DELETE ON audit_records BEGIN
            DELETE FROM audit_outputs WHERE seq=old.seq;
            UPDATE audit_state SET bytes=bytes-length(old.body)-old.output_size;
        END;"
    )?;
    Ok(())
}

fn chain_hash(key: &[u8], previous: &[u8], seq: u64, tag: &[u8], body: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"TamioX/audit/chain/v1\0");
    hash.update(key.len().to_le_bytes());
    hash.update(key);
    hash.update(previous.len().to_le_bytes());
    hash.update(previous);
    hash.update(seq.to_le_bytes());
    hash.update(tag);
    hash.update(body.len().to_le_bytes());
    hash.update(body);
    hash.finalize().into()
}

fn rebuild_chain(db: &Connection, key: &[u8]) -> Result<()> {
    let rows = {
        let mut statement = db.prepare("SELECT seq,tag,body FROM audit_records ORDER BY seq")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let mut previous = Vec::new();
    for (seq, tag, body) in rows {
        let hash = chain_hash(key, &previous, seq, &tag, &body);
        db.execute(
            "UPDATE audit_records SET chain_prev=?1,chain_hash=?2 WHERE seq=?3",
            params![previous, hash.as_slice(), seq],
        )?;
        previous = hash.to_vec();
    }
    Ok(())
}

fn ensure_chain(db: &Connection, key: &[u8]) -> Result<()> {
    let missing: u64 = db.query_row(
        "SELECT COUNT(*) FROM audit_records WHERE length(chain_hash)=0",
        [],
        |row| row.get(0),
    )?;
    if missing > 0 {
        rebuild_chain(db, key)?;
    }
    Ok(())
}

fn verify_chain(db: &Connection, key: &[u8]) -> Result<()> {
    let mut statement =
        db.prepare("SELECT seq,tag,body,chain_prev,chain_hash FROM audit_records ORDER BY seq")?;
    let mut rows = statement.query([])?;
    let mut previous = Vec::new();
    while let Some(row) = rows.next()? {
        let seq: u64 = row.get(0)?;
        let tag: Vec<u8> = row.get(1)?;
        let body: Vec<u8> = row.get(2)?;
        let stored_previous: Vec<u8> = row.get(3)?;
        let stored_hash: Vec<u8> = row.get(4)?;
        let expected = chain_hash(key, &previous, seq, &tag, &body);
        ensure!(
            stored_previous == previous && stored_hash == expected,
            INVALID
        );
        previous = expected.to_vec();
    }
    Ok(())
}

fn transaction<T>(
    store: &Store,
    behavior: TransactionBehavior,
    run: impl FnOnce(&Connection, &[u8]) -> Result<T>,
) -> Result<T> {
    store.audit_transaction(behavior, |db, key| {
        init(db)?;
        ensure_chain(db, key)?;
        verify_chain(db, key)?;
        run(db, key)
    })
}

// Domain-separated authenticated data prevents exchanging an output, a
// policy or a vault blob with an audit record encrypted with the same key.
fn seal(key: &[u8], aad: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow::anyhow!(INVALID))?;
    let data = cipher
        .encrypt(&nonce, Payload { aad, msg })
        .map_err(|_| anyhow::anyhow!(INVALID))?;
    Ok([nonce.as_slice(), &data].concat())
}

fn open(key: &[u8], aad: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(blob.len() >= 28, INVALID);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow::anyhow!(INVALID))?;
    Ok(Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(&blob[..12]),
                Payload {
                    aad,
                    msg: &blob[12..],
                },
            )
            .map_err(|_| anyhow::anyhow!(INVALID))?,
    ))
}

fn tag(id: &str) -> [u8; 32] {
    Sha256::digest(id.as_bytes()).into()
}

fn decode(key: &[u8], locator: &[u8], body: &[u8]) -> Result<Record> {
    ensure!(locator.len() == 32, INVALID);
    let record: Record = serde_json::from_slice(&open(key, locator, body)?)?;
    ensure!(tag(&record.id) == locator, INVALID);
    Ok(record)
}

fn read_policy(db: &Connection, key: &[u8]) -> Result<Policy> {
    let data: Option<Vec<u8>> =
        db.query_row("SELECT policy FROM audit_state WHERE id=1", [], |row| {
            row.get(0)
        })?;
    match data {
        Some(blob) => Ok(serde_json::from_slice(&open(
            key,
            b"audit-policy-v1",
            &blob,
        )?)?),
        None => Ok(Policy::default()),
    }
}

fn bytes(db: &Connection) -> Result<u64> {
    Ok(
        db.query_row("SELECT bytes FROM audit_state WHERE id=1", [], |row| {
            row.get(0)
        })?,
    )
}

fn active(record: &Record) -> bool {
    matches!(record.status.as_str(), "pending" | "running")
}

fn deadline(record: &Record, p: &Policy) -> Option<u64> {
    (!active(record)).then(|| {
        record
            .time
            .saturating_add(u64::from(p.history_days) * DAY)
            .min(i64::MAX as u64)
    })
}

fn find(db: &Connection, id: &str) -> Result<Option<u64>> {
    Ok(db
        .query_row(
            "SELECT seq FROM audit_records WHERE tag=?1",
            [tag(id)],
            |r| r.get(0),
        )
        .optional()?)
}

// An output is tied to this version of the record and to its original host.
// Writing a new version generates a new nonce even for identical metadata.
fn output_aad(body: &[u8], slot: usize) -> [u8; 20] {
    let mut aad = [0; 20];
    aad[..12].copy_from_slice(&body[..12]);
    aad[12..].copy_from_slice(&(slot as u64).to_le_bytes());
    aad
}

fn save(
    db: &Connection,
    key: &[u8],
    p: &Policy,
    record: &Record,
    outputs: &[String],
) -> Result<()> {
    ensure!(
        !record.id.is_empty() && outputs.len() <= record.hosts.len(),
        INVALID
    );
    let locator = tag(&record.id);
    let mut data = record.clone();
    let mut output_size = 0u64;
    for (slot, host) in data.hosts.iter_mut().enumerate() {
        let size = outputs.get(slot).map_or(0, |s| s.len() as u64);
        if size > 0 {
            ensure!(!host.cleared, INVALID);
            output_size += size + 28;
        }
        if !host.cleared {
            host.output_bytes = size;
        }
    }
    let plain = Zeroizing::new(serde_json::to_vec(&data)?);
    let body = seal(key, &locator, &plain)?;
    let seq: u64 = db.query_row(
        "INSERT INTO audit_records(tag,deadline,body,output_size) VALUES(?1,?2,?3,?4)
         ON CONFLICT(tag) DO UPDATE SET deadline=excluded.deadline,
            body=excluded.body,output_size=excluded.output_size
         RETURNING seq",
        params![locator, deadline(&data, p), body, output_size],
        |r| r.get(0),
    )?;
    db.execute("DELETE FROM audit_outputs WHERE seq=?1", [seq])?;
    for (slot, output) in outputs.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
        let blob = seal(key, &output_aad(&body, slot), output.as_bytes())?;
        db.execute(
            "INSERT INTO audit_outputs VALUES(?1,?2,?3)",
            params![seq, slot, blob],
        )?;
    }
    Ok(())
}

fn load(db: &Connection, key: &[u8], seq: u64) -> Result<Entry> {
    let (locator, body): (Vec<u8>, Vec<u8>) = db.query_row(
        "SELECT tag,body FROM audit_records WHERE seq=?1",
        [seq],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let record = decode(key, &locator, &body)?;
    let mut outputs = vec![String::new(); record.hosts.len()];
    let mut statement = db.prepare_cached("SELECT slot,body FROM audit_outputs WHERE seq=?1")?;
    let mut rows = statement.query([seq])?;
    while let Some(row) = rows.next()? {
        let slot: usize = row.get(0)?;
        let blob: Vec<u8> = row.get(1)?;
        let msg = open(key, &output_aad(&body, slot), &blob)?;
        *outputs.get_mut(slot).context(INVALID)? = std::str::from_utf8(&msg)?.to_owned();
    }
    for (host, value) in record.hosts.iter().zip(&outputs) {
        ensure!(
            if host.cleared {
                value.is_empty()
            } else {
                value.len() as u64 == host.output_bytes
            },
            INVALID
        );
    }
    Ok(Entry { record, outputs })
}

fn clear_output(record: &mut Record, reason: ClearReason) {
    for host in &mut record.hosts {
        // Restoring an older archive must not rewrite the original reason.
        if !host.cleared && host.output_bytes > 0 {
            host.cleared = true;
            host.cleared_reason = Some(reason);
        }
    }
}

fn oldest(db: &Connection, cutoff: u64) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    Ok(db
        .query_row(
            "SELECT tag,body FROM audit_records WHERE output_size>0 AND deadline<=?1
             ORDER BY deadline,seq LIMIT 1",
            [cutoff],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

fn prune(db: &Connection, key: &[u8], p: &Policy, time: u64, limit: u64) -> Result<()> {
    db.execute("DELETE FROM audit_records WHERE deadline<=?1", [time])?;
    let output_cutoff = time + u64::from(p.history_days - p.output_days) * DAY;
    loop {
        let cutoff = if bytes(db)? > limit {
            i64::MAX as u64
        } else {
            output_cutoff
        };
        let Some((locator, body)) = oldest(db, cutoff)? else {
            break;
        };
        let mut record = decode(key, &locator, &body)?;
        let reason = if time.saturating_sub(record.time) >= u64::from(p.output_days) * DAY {
            ClearReason::Expired
        } else {
            ClearReason::Capacity
        };
        clear_output(&mut record, reason);
        save(db, key, p, &record, &[])?;
    }
    while bytes(db)? > limit {
        let removed = db.execute(
            "DELETE FROM audit_records WHERE seq=(SELECT seq FROM audit_records
             WHERE deadline IS NOT NULL ORDER BY deadline,seq LIMIT 1)",
            [],
        )?;
        ensure!(removed == 1, FULL);
    }
    Ok(())
}

pub(crate) fn write_rows(db: &Connection, key: &[u8], entries: &[Entry]) -> Result<()> {
    init(db)?;
    ensure_chain(db, key)?;
    verify_chain(db, key)?;
    let p = read_policy(db, key)?;
    for entry in entries {
        save(db, key, &p, &entry.record, &entry.outputs)?;
    }
    prune(db, key, &p, now(), u64::from(p.limit_mib) * MIB)?;
    rebuild_chain(db, key)
}

pub(crate) fn put(db: &Store, entry: &Entry) -> Result<()> {
    db.audit_transaction(TransactionBehavior::Immediate, |sql, key| {
        write_rows(sql, key, std::slice::from_ref(entry))
    })
}

pub(crate) fn get(db: &Store, id: &str) -> Result<Option<Entry>> {
    transaction(db, TransactionBehavior::Deferred, |sql, key| {
        find(sql, id)?.map(|seq| load(sql, key, seq)).transpose()
    })
}

pub(crate) fn scan(db: &Store, before: u64, limit: usize) -> Result<Vec<(u64, Record)>> {
    transaction(db, TransactionBehavior::Deferred, |sql, key| {
        let mut statement = sql.prepare_cached(
            "SELECT seq,tag,body FROM audit_records WHERE seq<?1 ORDER BY seq DESC LIMIT ?2",
        )?;
        let cursor = if before == 0 { i64::MAX as u64 } else { before };
        let mut rows = statement.query(params![cursor, limit])?;
        let mut results = Vec::new();
        while let Some(row) = rows.next()? {
            let locator: Vec<u8> = row.get(1)?;
            let body: Vec<u8> = row.get(2)?;
            results.push((row.get(0)?, decode(key, &locator, &body)?));
        }
        Ok(results)
    })
}

pub(crate) fn policy(db: &Store) -> Result<Policy> {
    transaction(db, TransactionBehavior::Deferred, read_policy)
}
pub(crate) fn usage(db: &Store) -> Result<u64> {
    transaction(db, TransactionBehavior::Deferred, |sql, _| bytes(sql))
}

// Verify the complete local chain in one read transaction. The caller uses
// the head only as a human-readable reference for an audit export or support
// report. The chain itself remains local and encrypted with the vault key.
pub(crate) fn verify(db: &Store) -> Result<(u64, Vec<u8>)> {
    transaction(db, TransactionBehavior::Deferred, |sql, _| {
        let records: u64 =
            sql.query_row("SELECT COUNT(*) FROM audit_records", [], |row| row.get(0))?;
        let head = sql
            .query_row(
                "SELECT chain_hash FROM audit_records ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()?
            .unwrap_or_default();
        Ok((records, head))
    })
}

pub(crate) fn set_policy(db: &Store, p: &Policy) -> Result<()> {
    ensure!(
        (1..=3650).contains(&p.output_days)
            && (p.output_days..=3650).contains(&p.history_days)
            && (64..=65536).contains(&p.limit_mib),
        "Invalid audit retention settings."
    );
    transaction(db, TransactionBehavior::Immediate, |sql, key| {
        let old = read_policy(sql, key)?;
        let data = seal(key, b"audit-policy-v1", &serde_json::to_vec(p)?)?;
        sql.execute("UPDATE audit_state SET policy=?1", [data])?;
        let shift = (i64::from(p.history_days) - i64::from(old.history_days)) * DAY as i64;
        if shift != 0 {
            sql.execute(
                "UPDATE audit_records SET deadline=deadline+?1 WHERE deadline IS NOT NULL",
                [shift],
            )?;
        }
        prune(sql, key, p, now(), u64::from(p.limit_mib) * MIB)?;
        rebuild_chain(sql, key)
    })
}

pub(crate) fn maintain(db: &Store) -> Result<()> {
    transaction(db, TransactionBehavior::Immediate, |sql, key| {
        let p = read_policy(sql, key)?;
        prune(sql, key, &p, now(), u64::from(p.limit_mib) * MIB)?;
        rebuild_chain(sql, key)
    })
}
pub(crate) fn clear(db: &Store) -> Result<()> {
    transaction(db, TransactionBehavior::Immediate, |sql, key| {
        sql.execute("DELETE FROM audit_records WHERE deadline IS NOT NULL", [])?;
        rebuild_chain(sql, key)
    })
}
pub(crate) fn interrupt(db: &Store) -> Result<()> {
    transaction(db, TransactionBehavior::Immediate, |sql, key| {
        let p = read_policy(sql, key)?;
        let mut query = sql.prepare("SELECT seq FROM audit_records WHERE deadline IS NULL")?;
        let pending = query
            .query_map([], |r| r.get::<_, u64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for seq in pending {
            let mut entry = load(sql, key, seq)?;
            entry.record.status = "interrupted".into();
            for h in &mut entry.record.hosts {
                if matches!(h.status.as_str(), "" | "pending" | "running") {
                    h.status = "interrupted".into();
                }
            }
            save(sql, key, &p, &entry.record, &entry.outputs)?;
        }
        rebuild_chain(sql, key)
    })
}

// Keep a consistent snapshot for the duration of a backup. Each callback only
// holds the current record, even when the archive is larger than the vault.
pub(crate) fn visit_completed(
    db: &Store,
    mut visit: impl FnMut(Entry) -> Result<()>,
) -> Result<()> {
    maintain(db)?;
    transaction(db, TransactionBehavior::Deferred, |sql, key| {
        let mut stmt =
            sql.prepare("SELECT seq FROM audit_records WHERE deadline IS NOT NULL ORDER BY seq")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            visit(load(sql, key, row.get(0)?)?)?;
        }
        Ok(())
    })
}

// The same ID in an untrusted archive cannot vouch for a local permission
// or silently join a task from another source. Correlate only within one import.
fn isolate(origin: &[u8], value: &mut String) {
    if !value.is_empty() {
        let digest = Sha256::new()
            .chain_update(origin)
            .chain_update(value.as_bytes())
            .finalize();
        *value = format!("import-{}", URL_SAFE_NO_PAD.encode(digest));
    }
}

pub(crate) fn restore_rows(
    db: &Connection,
    key: &[u8],
    entries: impl IntoIterator<Item = Result<Entry>>,
) -> Result<usize> {
    let mut entries = entries.into_iter().peekable();
    if entries.peek().is_none() {
        return Ok(0);
    }
    init(db)?;
    ensure_chain(db, key)?;
    verify_chain(db, key)?;
    let p = read_policy(db, key)?;
    let time = now();
    let origin = uuid::Uuid::new_v4();
    let mut count = 0;
    // Consume the entire iterator, including the archive's final integrity
    // check. A later error rolls back every row and the vault update together.
    for item in entries {
        let Entry {
            mut record,
            mut outputs,
        } = item?;
        ensure!(!active(&record), INVALID);
        let age = time.saturating_sub(record.time);
        if age >= u64::from(p.history_days) * DAY || find(db, &record.id)?.is_some() {
            continue;
        }
        if age >= u64::from(p.output_days) * DAY {
            for (host, output) in record.hosts.iter_mut().zip(&outputs) {
                if !host.cleared {
                    host.output_bytes = output.len() as u64;
                }
            }
            clear_output(&mut record, ClearReason::Expired);
            outputs.clear();
        }
        record.restored = true;
        isolate(origin.as_bytes(), &mut record.task_id);
        isolate(origin.as_bytes(), &mut record.grant_id);
        save(db, key, &p, &record, &outputs)?;
        ensure!(bytes(db)? <= u64::from(p.limit_mib) * MIB, RESTORE_FULL);
        count += 1;
    }
    rebuild_chain(db, key)?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::Host;

    fn entry(id: &str, days: u64, status: &str) -> Entry {
        Entry {
            record: Record {
                id: id.into(),
                task_id: "retention example".into(),
                grant_id: "audit link".into(),
                time: now() - days * DAY,
                summary: "test request".into(),
                status: status.into(),
                hosts: vec![
                    Host {
                        name: "first".into(),
                        ..Host::default()
                    },
                    Host {
                        name: "second".into(),
                        ..Host::default()
                    },
                ],
                ..Record::default()
            },
            outputs: vec!["".into(), "abcdef测试".repeat(500)],
        }
    }

    #[test]
    fn encrypted_rows_are_bound_to_calls_and_do_not_revise_the_catalog() -> Result<()> {
        let db = Store::temporary()?;
        let rev = db.revision()?;
        let first = entry("first", 0, "success");
        let second = entry("second", 0, "success");
        put(&db, &first)?;
        put(&db, &second)?;
        assert_eq!(get(&db, "first")?.unwrap().outputs, first.outputs);
        assert_eq!(db.revision()?, rev);
        assert!(get(&Store::temporary()?, "first")?.is_none());
        transaction(&db, TransactionBehavior::Immediate, |sql, _| {
            let (record, output): (Vec<u8>, Vec<u8>) = sql.query_row(
                "SELECT r.body,o.body FROM audit_records r JOIN audit_outputs o USING(seq)
                 WHERE r.tag=?1",
                [tag("first")],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert!(!record.windows(12).any(|s| s == b"test request"));
            assert!(!output.windows(6).any(|s| s == b"abcdef"));
            sql.execute("UPDATE audit_outputs SET body=?1 WHERE seq=(SELECT seq FROM audit_records WHERE tag=?2)",
                params![output,tag("second")])?;
            Ok(())
        })?;
        assert!(get(&db, "second").is_err());
        assert_eq!(scan(&db, 0, 2)?.len(), 2);
        Ok(())
    }

    #[test]
    fn verification_rejects_a_modified_chain_head() -> Result<()> {
        let db = Store::memory_store()?;
        put(&db, &entry("chain", 0, "success"))?;
        transaction(&db, TransactionBehavior::Immediate, |sql, _| {
            sql.execute(
                "UPDATE audit_records SET chain_hash=?1 WHERE seq=(SELECT MAX(seq) FROM audit_records)",
                [vec![0u8; 32]],
            )?;
            Ok(())
        })?;
        assert!(verify(&db).is_err());
        Ok(())
    }

    #[test]
    fn retention_preserves_the_decision_after_output_expires() -> Result<()> {
        let db = Store::memory_store()?;
        assert_eq!(
            policy(&db)?,
            Policy {
                output_days: 90,
                history_days: 365,
                limit_mib: 1024
            }
        );
        put(&db, &entry("old", 365, "success"))?;
        put(&db, &entry("expired", 90, "success"))?;
        put(&db, &entry("kept", 15, "success"))?;
        assert!(get(&db, "old")?.is_none());
        let expired = get(&db, "expired")?.unwrap();
        assert_eq!(expired.record.grant_id, "audit link");
        assert!(!expired.record.hosts[0].cleared && expired.record.hosts[1].cleared);
        assert_eq!(expired.record.hosts[0].cleared_reason, None);
        assert_eq!(
            expired.record.hosts[1].cleared_reason,
            Some(ClearReason::Expired)
        );
        assert_eq!(expired.record.hosts[1].output_bytes, 6000);
        assert!(expired.outputs.iter().all(String::is_empty));
        assert!(!get(&db, "kept")?.unwrap().outputs[1].is_empty());
        let before = usage(&db)?;
        let p = Policy {
            output_days: 10,
            history_days: 30,
            limit_mib: 64,
        };
        set_policy(&db, &p)?;
        assert_eq!(p, policy(&db)?);
        assert!(get(&db, "expired")?.is_none());
        assert!(get(&db, "kept")?.unwrap().record.hosts[1].cleared);
        assert!(usage(&db)? < before);
        for invalid in [
            Policy {
                output_days: 0,
                ..p
            },
            Policy { limit_mib: 63, ..p },
            Policy {
                history_days: 5,
                ..p
            },
        ] {
            assert!(set_policy(&db, &invalid).is_err());
        }
        assert_eq!(p, policy(&db)?);
        Ok(())
    }

    #[test]
    fn space_pressure_prunes_oldest_output_before_removing_history() -> Result<()> {
        let db = Store::memory_store()?;
        put(&db, &entry("newer", 1, "success"))?;
        put(&db, &entry("older", 2, "success"))?;
        put(&db, &entry("running", 400, "running"))?;
        let limit = usage(&db)? - 1;
        transaction(&db, TransactionBehavior::Immediate, |sql, key| {
            prune(sql, key, &Policy::default(), now(), limit)?;
            rebuild_chain(sql, key)
        })?;
        assert!(usage(&db)? <= limit);
        let mut older = get(&db, "older")?.unwrap();
        assert!(older.record.hosts[1].cleared);
        assert_eq!(
            older.record.hosts[1].cleared_reason,
            Some(ClearReason::Capacity)
        );
        older.record.time = now() - 91 * DAY;
        let restored = Store::memory_store()?;
        let (_, update) = restored.prepare(|_| Ok(()))?;
        restored.commit_with_audit(update, [Ok(older)])?;
        assert_eq!(
            get(&restored, "older")?.unwrap().record.hosts[1].cleared_reason,
            Some(ClearReason::Capacity)
        );
        for id in ["newer", "running"] {
            assert!(!get(&db, id)?.unwrap().outputs[1].is_empty());
        }
        let mut count = 0;
        visit_completed(&db, |_| {
            count += 1;
            Ok(())
        })?;
        assert_eq!(count, 2);
        clear(&db)?;
        assert_eq!(scan(&db, 0, 10)?.len(), 1);
        assert!(get(&db, "running")?.is_some());
        interrupt(&db)?;
        assert_eq!(get(&db, "running")?.unwrap().record.status, "interrupted");
        maintain(&db)?;
        assert_eq!(usage(&db)?, 0);
        Ok(())
    }

    #[test]
    fn updating_a_pending_call_preserves_its_cursor_and_corrects_total_bytes() -> Result<()> {
        let db = Store::memory_store()?;
        let mut request = entry("request", 0, "pending");
        request.outputs.clear();
        put(&db, &request)?;
        let cursor = scan(&db, 0, 1)?[0].0;
        put(&db, &entry("later", 0, "success"))?;
        let next = scan(&db, 0, 1)?[0].0;
        put(&db, &entry("request", 0, "success"))?;
        let older = scan(&db, next, 5)?;
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].0, cursor);
        assert_eq!(older[0].1.status, "success");
        clear(&db)?;
        assert_eq!(usage(&db)?, 0);
        Ok(())
    }

    #[test]
    fn permission_changes_and_restored_history_roll_back_together_on_error() -> Result<()> {
        let db = Store::memory_store()?;
        let change = |v: &mut crate::store::Vault| {
            v.local.insert("test".into(), true.into());
            Ok(())
        };
        let item = entry("from archive", 0, "success");
        assert!(db
            .update_with_audit(&[item.clone(), Entry::default()], change)
            .is_err());
        assert!(!db.snapshot()?.local.contains_key("test"));
        assert_eq!(usage(&db)?, 0);
        let (_, update) = db.prepare(change)?;
        let entries = [Ok(item), Err(anyhow::anyhow!("archive interrupted"))];
        assert!(db.commit_with_audit(update, entries).is_err());
        assert!(!db.snapshot()?.local.contains_key("test"));
        assert!(scan(&db, 0, 5)?.is_empty());
        Ok(())
    }

    #[test]
    fn restore_honors_expiry_deduplicates_and_isolates_imported_references() -> Result<()> {
        let db = Store::memory_store()?;
        put(&db, &entry("local", 0, "success"))?;
        let (_, update) = db.prepare(|_| Ok(()))?;
        let records = [
            Ok(entry("local", 0, "failed")),
            Ok(entry("recent", 0, "success")),
            Ok(entry("expired", 91, "success")),
            Ok(entry("gone", 366, "success")),
        ];
        let (_, count) = db.commit_with_audit(update, records)?;
        assert_eq!(count, 2);
        let local = get(&db, "local")?.unwrap().record;
        assert!(!local.restored);
        assert_eq!(local.status, "success");
        let recent = get(&db, "recent")?.unwrap().record;
        let expired = get(&db, "expired")?.unwrap().record;
        assert!(recent.restored && expired.restored);
        assert_eq!(recent.grant_id, expired.grant_id);
        assert_ne!(recent.grant_id, local.grant_id);
        assert_ne!(recent.task_id, local.task_id);
        assert!(expired.hosts[1].cleared);
        assert_eq!(expired.hosts[1].cleared_reason, Some(ClearReason::Expired));
        assert!(get(&db, "gone")?.is_none());
        Ok(())
    }
}
