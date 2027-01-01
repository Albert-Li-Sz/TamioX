use super::{Store, Vault};
use aes_gcm::{
    aead::{Aead, AeadCore, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, ensure, Result};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};

const LIMIT: usize = 1024;
const TTL: u64 = 30 * 24 * 60 * 60;

impl Vault {
    pub(crate) fn allow_region_lookup(&self) -> bool {
        let Some(prefs) = self.local.get("preferences") else {
            return true;
        };
        prefs.is_object()
            && prefs.get("regionFlags").is_none_or(|flag| flag == true)
            && prefs.get("redact").is_none_or(|mode| mode == "none")
    }
}

// A separate cache avoids changing the sync revision or invalidating an
// import preview. Never write the address itself or a public hash of it.
fn table(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS regions (ip BLOB PRIMARY KEY, code BLOB NOT NULL)",
    )?;
    Ok(())
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

impl Store {
    fn region_id(&self, ip: &str) -> Result<[u8; 32]> {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&self.key)?;
        mac.update(b"TamioX/region/v1\0");
        mac.update(ip.as_bytes());
        Ok(mac.finalize().into_bytes().into())
    }

    pub(crate) fn region(&self, ip: &str) -> Result<Option<String>> {
        self.region_at(ip, now()?)
    }

    fn region_at(&self, ip: &str, time: u64) -> Result<Option<String>> {
        let id = self.region_id(ip)?;
        let data: Option<Vec<u8>> = {
            let db = self
                .db
                .lock()
                .map_err(|_| anyhow!("Database unavailable"))?;
            table(&db)?;
            db.query_row(
                "SELECT code FROM regions WHERE ip=?1",
                [id.as_slice()],
                |row| row.get(0),
            )
            .optional()?
        };
        let Some(data) = data else { return Ok(None) };
        let Some((nonce, sealed)) = data.split_at_checked(12) else {
            return Ok(None);
        };
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| anyhow!("Invalid key"))?;
        // A damaged or misplaced cache entry should behave like a miss.
        let Ok(value) = cipher.decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: sealed,
                aad: &id,
            },
        ) else {
            return Ok(None);
        };
        let Some((timestamp, code)) = value.split_first_chunk::<8>() else {
            return Ok(None);
        };
        let saved = u64::from_be_bytes(*timestamp);
        if !matches!(time.checked_sub(saved), Some(age) if age < TTL)
            || code.len() != 2
            || !code.iter().all(u8::is_ascii_uppercase)
        {
            return Ok(None);
        }
        Ok(Some(std::str::from_utf8(code)?.to_owned()))
    }

    pub(crate) fn remember_region(&self, ip: &str, code: &str) -> Result<()> {
        ensure!(
            code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()),
            "Invalid region"
        );
        let id = self.region_id(ip)?;
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let value = [now()?.to_be_bytes().as_slice(), code.as_bytes()].concat();
        let sealed = Aes256Gcm::new_from_slice(&self.key)
            .map_err(|_| anyhow!("Invalid key"))?
            .encrypt(
                &nonce,
                Payload {
                    msg: &value,
                    aad: &id,
                },
            )
            .map_err(|_| anyhow!("Could not encrypt the region cache"))?;
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow!("Database unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        table(&tx)?;
        tx.execute(
            "INSERT OR REPLACE INTO regions (ip,code) VALUES (?1,?2)",
            rusqlite::params![id.as_slice(), [nonce.as_slice(), &sealed].concat()],
        )?;
        tx.execute("DELETE FROM regions WHERE rowid <= (SELECT rowid FROM regions ORDER BY rowid DESC LIMIT 1 OFFSET ?1)", [LIMIT])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stored_preferences_gate_lookups() {
        let mut vault = Vault::default();
        assert!(vault.allow_region_lookup());
        for prefs in [
            json!("malformed"),
            json!({"regionFlags":false}),
            json!({"redact":"sensitive"}),
            json!({"regionFlags":true,"redact":"all"}),
        ] {
            vault.local.insert("preferences".into(), prefs);
            assert!(!vault.allow_region_lookup());
        }
    }

    #[test]
    fn entries_expire_without_changing_sync_or_exposing_addresses() -> Result<()> {
        let store = Store::memory_store()?;
        store.update(|_| Ok(()))?;
        let revision = store.revision()?;
        store.remember_region("8.8.8.8", "US")?;
        assert_eq!(store.region("8.8.8.8")?.as_deref(), Some("US"));
        assert_eq!(store.region_at("8.8.8.8", now()? + TTL)?, None);
        let other = store.region_id("1.1.1.1")?;
        {
            let db = store.db.lock().unwrap();
            let id: Vec<u8> = db.query_row("SELECT ip FROM regions", [], |row| row.get(0))?;
            assert_eq!(id, store.region_id("8.8.8.8")?);
            assert_ne!(id, Store::memory_store()?.region_id("8.8.8.8")?);
            db.execute("UPDATE regions SET ip=?1", [other.as_slice()])?;
        }
        assert_eq!(store.region("1.1.1.1")?, None);
        for n in 0..=LIMIT {
            store.remember_region(&format!("1.1.{}.{}", n / 256, n % 256), "DE")?;
        }
        assert_eq!(store.region("1.1.0.0")?, None);
        assert_eq!(store.region("1.1.4.0")?.as_deref(), Some("DE"));
        assert_eq!(store.revision()?, revision);
        Ok(())
    }
}
