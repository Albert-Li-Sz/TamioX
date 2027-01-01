use super::{Store, Vault};
use aes_gcm::{
    aead::{Aead, AeadCore, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, ensure, Result};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OptionalExtension};
use sha2::Sha256;
use std::{
    net::IpAddr,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

// Serialize misses for an address across WebViews without holding the vault
// or database lock while waiting on the network.
static GATES: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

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

    pub(crate) fn resolve_region(
        &self,
        ip: IpAddr,
        fetch: impl FnOnce() -> Result<String>,
    ) -> Result<String> {
        let key = ip.to_canonical().to_string();
        let index = usize::from(self.region_id(&key)?[0]) % GATES.len();
        let _gate = GATES[index].lock().unwrap_or_else(|e| e.into_inner());
        let vault = self.snapshot()?;
        if !vault.allow_region_lookup() {
            return Ok(String::new());
        }
        if let Some(code) = self.region(&key)? {
            return Ok(code);
        }
        if !vault.catalog.hosts.iter().any(|host| {
            let address = host.address.trim();
            let literal = address
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(address);
            crate::region_target(literal) == Some(ip.to_canonical())
        }) {
            return Ok(String::new());
        }
        drop(vault);
        let code = fetch()?;
        self.remember_region(&key, &code)?;
        Ok(code)
    }

    fn region(&self, ip: &str) -> Result<Option<String>> {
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
        // Keep reading the original encrypted format. Its timestamp no
        // longer schedules a refresh of an unchanged address.
        let Some((_, code)) = value.split_first_chunk::<8>() else {
            return Ok(None);
        };
        if code.len() != 2 || !code.iter().all(u8::is_ascii_uppercase) {
            return Ok(None);
        }
        Ok(Some(std::str::from_utf8(code)?.to_owned()))
    }

    fn remember_region(&self, ip: &str, code: &str) -> Result<()> {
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
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow!("Database unavailable"))?;
        table(&db)?;
        db.execute(
            "INSERT OR REPLACE INTO regions (ip,code) VALUES (?1,?2)",
            rusqlite::params![id.as_slice(), [nonce.as_slice(), &sealed].concat()],
        )?;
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
    fn entries_persist_without_changing_sync_or_exposing_addresses() -> Result<()> {
        let store = Store::memory_store()?;
        store.update(|_| Ok(()))?;
        let revision = store.revision()?;
        store.remember_region("8.8.8.8", "US")?;
        assert_eq!(store.region("8.8.8.8")?.as_deref(), Some("US"));
        let other = store.region_id("1.1.1.1")?;
        {
            let db = store.db.lock().unwrap();
            let id: Vec<u8> = db.query_row("SELECT ip FROM regions", [], |row| row.get(0))?;
            assert_eq!(id, store.region_id("8.8.8.8")?);
            assert_ne!(id, Store::memory_store()?.region_id("8.8.8.8")?);
            db.execute("UPDATE regions SET ip=?1", [other.as_slice()])?;
        }
        assert_eq!(store.region("1.1.1.1")?, None);
        for n in 0..=1024 {
            store.remember_region(&format!("1.1.{}.{}", n / 256, n % 256), "DE")?;
        }
        assert_eq!(store.region("1.1.0.0")?.as_deref(), Some("DE"));
        assert_eq!(store.region("1.1.4.0")?.as_deref(), Some("DE"));
        assert_eq!(store.revision()?, revision);
        Ok(())
    }

    #[test]
    fn one_online_lookup_across_concurrent_calls_and_database_reopens() -> Result<()> {
        use super::super::Host;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("regions.db");
        let store = Store::memory_store()?;
        {
            let mut db = store.db.lock().unwrap();
            *db = Connection::open(&file)?;
            db.execute_batch("CREATE TABLE vault (id INTEGER PRIMARY KEY, data BLOB NOT NULL)")?;
        }
        let ip: IpAddr = "8.8.8.8".parse()?;
        let next: IpAddr = "1.1.1.1".parse()?;
        store.update(|v| {
            v.catalog.hosts.push(Host {
                id: uuid::Uuid::new_v4().to_string(),
                address: ip.to_string(),
                username: "demo".into(),
                port: 22,
                ..Default::default()
            });
            Ok(())
        })?;
        let calls = AtomicUsize::new(0);
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| {
                    let code = store
                        .resolve_region(ip, || {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Ok("US".into())
                        })
                        .unwrap();
                    assert_eq!(code, "US");
                });
            }
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        store.update(|v| {
            let host = &mut v.catalog.hosts[0];
            host.name = "renamed".into();
            host.group = "moved".into();
            host.port = 2022;
            Ok(())
        })?;
        let key = store.key.clone();
        drop(store);
        let reopened = Store {
            db: Mutex::new(Connection::open(file)?),
            key,
            temporary: false,
            cache: Mutex::new(None),
        };
        let never = || panic!("unexpected network lookup");
        assert_eq!(
            reopened.resolve_region("::ffff:8.8.8.8".parse()?, never)?,
            "US"
        );
        assert_eq!(reopened.resolve_region(next, never)?, "");
        reopened.update(|v| {
            v.catalog.hosts[0].address = next.to_string();
            v.local
                .insert("preferences".into(), json!({"regionFlags":false}));
            Ok(())
        })?;
        assert_eq!(reopened.resolve_region(next, never)?, "");
        reopened.update(|v| {
            v.local.remove("preferences");
            Ok(())
        })?;
        assert_eq!(reopened.resolve_region(next, || Ok("AU".into()))?, "AU");
        assert_eq!(reopened.resolve_region(next, never)?, "AU");
        Ok(())
    }
}
