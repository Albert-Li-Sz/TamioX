use super::Store;
use crate::{blocking, store, Reply};
use aes_gcm::{
    aead::{Aead, AeadCore, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, ensure, Result};
use hmac::{Hmac, Mac};
use rusqlite::{params, OptionalExtension};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::AppHandle;

type Peaks = [Option<u8>; 3];
const WINDOW: u64 = 7 * 24 * 12;
const LIMIT: usize = 120_000;

impl Store {
    // Keep peaks outside the sync revision. The index identifies a machine
    // only within this vault. Bind each encrypted sample to its time slot.
    fn peaks(
        &self,
        host: &str,
        now: u64,
        samples: Vec<(u64, Peaks)>,
        clear: bool,
        read: bool,
    ) -> Result<Vec<(u64, Peaks)>> {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&self.key)?;
        mac.update(b"TamioX/monitor/v1\0");
        mac.update(host.as_bytes());
        let id: [u8; 32] = mac.finalize().into_bytes().into();
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| anyhow!("Invalid key"))?;
        let aad = |slot: u64| [id.as_slice(), &slot.to_be_bytes()].concat();
        let decode = |slot, data: Vec<u8>| -> Result<Peaks> {
            let (nonce, msg) = data
                .split_at_checked(12)
                .ok_or_else(|| anyhow!("Invalid sample"))?;
            let bytes = cipher
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg,
                        aad: &aad(slot),
                    },
                )
                .map_err(|_| anyhow!("Invalid sample"))?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow!("Database unavailable"))?;
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS peaks_v1 (host BLOB NOT NULL,slot INTEGER NOT NULL,data BLOB NOT NULL, PRIMARY KEY (host,slot));
        CREATE INDEX IF NOT EXISTS peaks_by_time ON peaks_v1(slot)")?;
        let start = now.saturating_sub(WINDOW - 1);
        if clear {
            tx.execute("DELETE FROM peaks_v1 WHERE host=?1", [id.as_slice()])?;
        }
        if !samples.is_empty() {
            tx.execute("DELETE FROM peaks_v1 WHERE slot < ?1", [start])?;
            for (slot, mut values) in samples {
                ensure!(
                    (start..=now).contains(&slot) && values.iter().flatten().all(|v| *v <= 100),
                    "Invalid sample"
                );
                let old: Option<Vec<u8>> = tx
                    .query_row(
                        "SELECT data FROM peaks_v1 WHERE host=?1 AND slot=?2",
                        params![id.as_slice(), slot],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(peak) = old.and_then(|v| decode(slot, v).ok()) {
                    for (target, prior) in values.iter_mut().zip(peak) {
                        *target = (*target).max(prior);
                    }
                }
                let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
                let sealed = cipher
                    .encrypt(
                        &nonce,
                        Payload {
                            msg: &serde_json::to_vec(&values)?,
                            aad: &aad(slot),
                        },
                    )
                    .map_err(|_| anyhow!("Could not encrypt sample"))?;
                tx.execute(
                    "INSERT OR REPLACE INTO peaks_v1 VALUES (?1,?2,?3)",
                    params![id.as_slice(), slot, [nonce.as_slice(), &sealed].concat()],
                )?;
            }
            let count: usize = tx.query_row("SELECT count(*) FROM peaks_v1", [], |r| r.get(0))?;
            if count > LIMIT {
                tx.execute("DELETE FROM peaks_v1 WHERE rowid IN (SELECT rowid FROM peaks_v1 ORDER BY slot LIMIT ?1)", [count-LIMIT])?;
            }
        }
        let mut out = vec![];
        if read {
            let mut stmt = tx.prepare("SELECT slot,data FROM peaks_v1 WHERE host=?1 AND slot BETWEEN ?2 AND ?3 ORDER BY slot")?;
            let mut rows = stmt.query(params![id.as_slice(), start, now])?;
            while let Some(row) = rows.next()? {
                let slot = row.get(0)?;
                if let Ok(peaks) = decode(slot, row.get(1)?) {
                    out.push((slot, peaks));
                }
            }
        }
        tx.commit()?;
        Ok(out)
    }
}

#[tauri::command]
pub async fn monitor_peaks(
    app: AppHandle,
    host: String,
    samples: Vec<(u64, Peaks)>,
    clear: bool,
    read: bool,
) -> Reply<Vec<(u64, Peaks)>> {
    blocking(move || {
        ensure!(
            host.len() <= 256 && samples.len() <= WINDOW as usize && (!clear || samples.is_empty()),
            "Invalid sample"
        );
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / 300;
        store(&app)?.peaks(&host, now, samples, clear, read)
    })
    .await
}

#[test]
fn peaks_keep_gaps_and_separate_hosts_without_touching_sync() -> Result<()> {
    let store = Store::memory_store()?;
    store.update(|_| Ok(()))?;
    let revision = store.revision()?;
    let one = [Some(92), None, Some(22)];
    let two = [Some(80), Some(55), None];
    store.peaks("a", 1, vec![(1, one)], false, false)?;
    store.peaks("b", 1, vec![(1, two)], false, false)?;
    let rows = store.peaks("a", 4, vec![(1, two), (4, two)], false, true)?;
    assert_eq!(rows, vec![(1, [Some(92), Some(55), Some(22)]), (4, two)]);
    assert!(store.peaks("a", 4, vec![], true, true)?.is_empty());
    assert_eq!(store.peaks("b", 4, vec![], false, true)?.len(), 1);
    assert!(store
        .peaks("b", WINDOW + 1, vec![], false, true)?
        .is_empty());
    assert!(store.revision()? == revision);
    Ok(())
}
