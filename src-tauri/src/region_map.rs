use super::{blocking, snapshot, store, Reply};
use anyhow::{ensure, Context, Result};
use std::{collections::BTreeMap, fs, io::Write, net::IpAddr, sync::Mutex, time::UNIX_EPOCH};
use tauri::{AppHandle, Manager};

// The imported map contains public networks only, never the addresses queried.
const MAX: usize = 16 * 1024 * 1024;
const INVALID: &str = "Invalid region file. Use one network and country code per line.";
const FILE: &str = "regions-v1.csv";
pub const ONLINE: &str = "allowOnlineRegion";
static INDEX: Mutex<Option<RegionMap>> = Mutex::new(None);

#[derive(Default)]
struct RegionMap {
    entries: BTreeMap<(bool, u8, u128), String>,
}

fn network(ip: IpAddr, prefix: u8) -> (bool, u8, u128) {
    let (bits, value) = match ip {
        IpAddr::V4(v) => (32, u128::from(u32::from(v))),
        IpAddr::V6(v) => (128, u128::from(v)),
    };
    (
        ip.is_ipv6(),
        prefix,
        value
            .checked_shr(bits - u32::from(prefix))
            .unwrap_or_default(),
    )
}

impl RegionMap {
    fn parse(csv: &str) -> Result<Self> {
        ensure!(csv.len() <= MAX, INVALID);
        let mut index = Self::default();
        for line in csv.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty()
                || line.starts_with('#')
                || line.eq_ignore_ascii_case("network,country")
            {
                continue;
            }
            let (range, code) = line.split_once(',').context(INVALID)?;
            let (address, prefix) = range.trim().split_once('/').context(INVALID)?;
            let ip: IpAddr = address.parse().map_err(|_| anyhow::anyhow!(INVALID))?;
            let prefix: u8 = prefix.parse().map_err(|_| anyhow::anyhow!(INVALID))?;
            let code = code.trim().to_ascii_uppercase();
            ensure!(
                prefix > 0 && prefix <= if ip.is_ipv4() { 32 } else { 128 },
                INVALID
            );
            ensure!(
                code.len() == 2 && code.bytes().all(|c| c.is_ascii_uppercase()),
                INVALID
            );
            ensure!(
                index.entries.len() < 500_000
                    && index.entries.insert(network(ip, prefix), code).is_none(),
                INVALID
            );
        }
        ensure!(!index.entries.is_empty(), INVALID);
        Ok(index)
    }
    fn lookup(&self, ip: IpAddr) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let bits = if ip.is_ipv4() { 32 } else { 128 };
        (1..=bits)
            .rev()
            .find_map(|prefix| self.entries.get(&network(ip, prefix)).cloned())
    }
}

pub fn lookup(app: &AppHandle, ip: IpAddr) -> Result<Option<String>> {
    let mut map = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    if map.is_none() {
        let path = app.path().app_data_dir()?.join(FILE);
        *map = Some(if path.try_exists()? {
            ensure!(path.metadata()?.len() <= MAX as u64, INVALID);
            RegionMap::parse(&fs::read_to_string(path)?)?
        } else {
            RegionMap::default()
        });
    }
    Ok(map.as_ref().and_then(|m| m.lookup(ip)))
}

#[tauri::command]
pub async fn region_settings(
    app: AppHandle,
    csv: Option<String>,
    online: Option<bool>,
) -> Reply<(bool, u64)> {
    blocking(move || {
        let db = store(&app)?;
        let dir = app.path().app_data_dir()?;
        let path = dir.join(FILE);
        if let Some(text) = csv {
            let next = RegionMap::parse(&text)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            temp.write_all(text.as_bytes())?;
            temp.as_file().sync_all()?;
            let mut map = INDEX.lock().unwrap_or_else(|e| e.into_inner());
            temp.persist(&path)?;
            *map = Some(next);
        }
        if let Some(allow) = online {
            db.update(|v| {
                v.local.insert(ONLINE.into(), allow.into());
                Ok(())
            })?;
        }
        let date = path
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|v| v.duration_since(UNIX_EPOCH).ok())
            .map(|v| v.as_secs())
            .unwrap_or_default();
        Ok((
            snapshot(&app)?
                .local
                .get(ONLINE)
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            date,
        ))
    })
    .await
}

#[test]
fn longest_network_wins_and_import_is_all_or_nothing() -> Result<()> {
    let map = RegionMap::parse("network,country\n8.0.0.0/8,US\n8.8.8.0/24,ca\n2606:4700::/32,AU")?;
    for (addr, code) in [
        ("8.8.8.8", "CA"),
        ("8.1.2.3", "US"),
        ("2606:4700::1", "AU"),
        ("1.1.1.1", ""),
    ] {
        assert_eq!(map.lookup(addr.parse()?).unwrap_or_default(), code);
    }
    for invalid in [
        "",
        "::/0,US",
        "::/129,XX",
        "8.0.0.0/33,AU",
        "x/1,UK",
        "::/64,42",
        "::/64,AU\n::1/64,NA",
    ] {
        assert!(RegionMap::parse(invalid).is_err());
    }
    Ok(())
}
