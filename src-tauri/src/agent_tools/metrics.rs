//! MCP observes the desktop's monitor sessions. Only the monitor service may
//! start a temporary session, and only while live status is enabled.
use super::{
    records::timestamp,
    runner::{parallel, Batch},
};
use crate::{
    monitor::{live_metrics, monitor_enabled},
    ssh::Login,
    store::{Host, Vault},
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

const DISABLED: &str =
    "Live status is off. Open a monitor for this server or enable live status in Settings.";
const CHANGED: &str = "The server or its login changed. Request metrics again.";
const UNAVAILABLE: &str =
    "No recent reading is available. Open the server monitor in TamioX and check its connection.";
const UNVERIFIED: &str =
    "Verify this server's SSH fingerprint in TamioX before requesting live metrics.";
const NO_LOGIN: &str = "Check the server's login and local permissions in TamioX.";

pub(super) fn description(vault: &Vault) -> &'static str {
    if monitor_enabled(vault) {
        "Read live metrics over SSH"
    } else {
        "Live status is off in Settings."
    }
}

fn status(mut sample: Value, measured: u64) -> Option<Value> {
    if !(sample["cpu"].is_number()
        || sample["memory"].is_number()
        || sample["disks"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty()))
    {
        return None;
    }
    for (name, key) in [
        ("cpuPercent", "cpu"),
        ("memoryPercent", "memory"),
        ("uptimeSeconds", "uptime"),
        ("rootDiskPercent", "disk"),
        ("trafficSinceBootUpBytes", "tx"),
        ("trafficSinceBootDownBytes", "rx"),
    ] {
        sample[name] = sample[key].clone();
    }
    for (name, key) in [
        ("memoryUsedBytes", "ramUsed"),
        ("memoryTotalBytes", "ram"),
        ("swapUsedBytes", "swapUsed"),
    ] {
        sample[name] = json!(sample[key].as_f64().map(|n| n * 1024.0));
    }
    sample["load"] = json!([sample["load"], sample["load5"], sample["load15"]]);
    // Reading a cached sample must not make its timestamp appear newer.
    sample["updated"] = Value::String(timestamp(measured)?);
    Some(sample)
}

type Reading = std::result::Result<Value, &'static str>;

fn read(
    approved: &Vault,
    current: &Vault,
    h: &Host,
    lookup: impl FnOnce(&Login, bool) -> Option<(Value, u64)>,
) -> Reading {
    // Enabling monitoring after the approval dialog opened must never
    // broaden a cache-only request into permission to start a connection.
    let background = monitor_enabled(approved) && monitor_enabled(current);
    let login = current
        .login(&h.id)
        .map_err(|_| if background { NO_LOGIN } else { DISABLED })?;
    if login.pin.as_deref().is_none_or(str::is_empty) {
        return Err(if background { UNVERIFIED } else { DISABLED });
    }
    if approved.login(&h.id).ok().as_ref() != Some(&login) {
        return Err(CHANGED);
    }
    // The monitor rechecks this login and the live preference before and
    // after waiting for a sample, including queued requests on large fleets.
    let (sample, measured) =
        lookup(&login, background).ok_or(if background { UNAVAILABLE } else { DISABLED })?;
    status(sample, measured).ok_or(UNAVAILABLE)
}

fn add_reading(host: &mut Value, reading: Reading) {
    match reading {
        Ok(data) => host["status"] = data,
        Err(hint) => {
            host["status"] = Value::Null;
            host["statusHint"] = Value::String(hint.into());
        }
    }
}

fn for_server(reading: Reading) -> Value {
    reading.unwrap_or_else(|hint| json!({"status":null,"statusHint":hint}))
}

fn named_readings(vault: &Vault, hosts: &[&Host], samples: Vec<Value>) -> Value {
    // A display name can also be another server's ID. Reserve those IDs
    // so a duplicate name can always fall back to its own unique key.
    let ids: HashSet<_> = hosts.iter().map(|h| h.id.as_str()).collect();
    let mut result = serde_json::Map::new();
    for (h, sample) in hosts.iter().zip(samples) {
        let key = if ids.contains(h.name.as_str())
            || result.contains_key(&h.name)
            || !crate::agent::safe_field(vault, &Value::Null, &h.name)
        {
            &h.id
        } else {
            &h.name
        };
        result.insert(key.clone(), sample);
    }
    Value::Object(result)
}

impl Batch<'_> {
    fn reading(&self, approved: &Vault, h: &Host) -> Reading {
        if !(self.active)() {
            return Err(UNAVAILABLE);
        }
        read(approved, self.vault, h, |login, background| {
            live_metrics(self.app, login, background, self.active)
        })
    }

    pub(super) fn add_status(&self, approved: &Vault, h: &Host, host: &mut Value) -> Result<()> {
        let reading = self.reading(approved, h);
        ensure!((self.active)(), "Cancelled");
        add_reading(host, reading);
        Ok(())
    }

    pub(super) fn metrics_for(&self, approved: &Vault, hosts: &[&Host]) -> Result<Value> {
        let samples = parallel(hosts, 8, |h| for_server(self.reading(approved, h)))?;
        ensure!((self.active)(), "Cancelled");
        Ok(named_readings(self.vault, hosts, samples))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent_tools::prepare, store::Auth};

    fn fixture(enabled: bool) -> Vault {
        let mut v = Vault::default();
        let server = Host {
            id: "host-1".into(),
            name: "Demo".into(),
            address: "example.invalid".into(),
            port: 22,
            username: "user".into(),
            auth: Auth::None,
            ..Host::default()
        };
        v.catalog
            .known
            .insert(server.endpoint(), crate::keys::fingerprint(b"fixture"));
        v.catalog.hosts.push(server);
        v.local
            .insert("preferences".into(), json!({"monitor":enabled}));
        v
    }

    #[test]
    fn disabled_without_a_monitor_returns_a_hint_for_each_tool() {
        let v = fixture(false);
        let h = &v.catalog.hosts[0];
        let unavailable = read(&v, &v, h, |login, allow_background| {
            assert_eq!(login.host.username, "user");
            assert!(!allow_background);
            None
        });
        let mut single = json!({"id":h.id});
        add_reading(&mut single, unavailable.clone());
        let many = for_server(unavailable);
        assert_eq!(single["id"], h.id);
        assert_eq!(single["statusHint"], DISABLED);
        assert!(single["status"].is_null());
        assert_eq!(many["statusHint"], DISABLED);
        assert!(many["status"].is_null());
    }

    #[test]
    fn disabled_reuses_an_open_monitor_and_preserves_its_time() {
        let v = fixture(false);
        let h = &v.catalog.hosts[0];
        let data = read(&v, &v, h, |_, allow_background| {
            assert!(!allow_background);
            Some((
                json!({"load":1,"load5":2,"load15":3,"ram":1024,"ramUsed":100,"cpu":25}),
                1000,
            ))
        })
        .unwrap();
        assert_eq!(data["load"], json!([1, 2, 3]));
        assert_eq!(data["cpuPercent"], 25);
        assert_eq!(data["memoryTotalBytes"], 1048576.0);
        assert_eq!(data["memoryUsedBytes"], 102400.0);
        assert_eq!(data["updated"], "1970-01-01T00:00:01Z");
        let mut single = json!({});
        add_reading(&mut single, Ok(data.clone()));
        assert_eq!(single["status"], for_server(Ok(data)));
        assert!(single.get("statusHint").is_none());
    }

    #[test]
    fn a_monitor_switch_cannot_expand_a_pending_request() -> Result<()> {
        for (at_approval, now) in [(false, true), (true, false), (true, true)] {
            let v = fixture(at_approval);
            let h = &v.catalog.hosts[0];
            let result = read(&v, &fixture(now), h, |_, allow_background| {
                assert_eq!(allow_background, at_approval && now);
                None
            });
            let expected = if at_approval && now {
                UNAVAILABLE
            } else {
                DISABLED
            };
            assert_eq!(result, Err(expected));
        }
        let mut disabled = fixture(false);
        disabled.catalog.hosts[0].proxy = "proxy %h %p".into();
        for (tool, args) in [
            ("get_host", json!({"host":"Demo"})),
            ("get_metrics", json!({})),
        ] {
            let plan = prepare(&disabled, tool, &args)?;
            assert_eq!(plan.detail, "Live status is off in Settings.");
            assert!(!plan.targets[0].contains("ProxyCommand"));
        }
        Ok(())
    }

    #[test]
    fn changed_or_unverified_sources_cannot_reuse_an_old_sample() {
        let v = fixture(true);
        let h = &v.catalog.hosts[0];
        let mut changed_user = v.clone();
        changed_user.catalog.hosts[0].username = "other".into();
        let mut changed_pin = v.clone();
        changed_pin
            .catalog
            .known
            .insert(h.endpoint(), crate::keys::fingerprint(b"other"));
        let mut unverified = v.clone();
        unverified.catalog.known.clear();
        for changed in [changed_user, changed_pin, unverified] {
            let result = read(&v, &changed, h, |_, _| {
                panic!("No monitor lookup was expected")
            });
            assert!(matches!(result, Err(CHANGED | UNVERIFIED)));
        }
    }

    #[test]
    fn no_status_when_the_monitor_rejects_or_returns_a_malformed_sample() {
        let v = fixture(true);
        for sample in [
            None,
            Some((json!({"cpu":5}), 0)),
            Some((json!([{"pid":123}]), 123)),
        ] {
            let result = read(&v, &v, &v.catalog.hosts[0], |_, _| sample);
            assert_eq!(result, Err(UNAVAILABLE));
        }
    }

    #[test]
    fn batch_keeps_each_hosts_reading_or_hint_when_labels_collide() {
        let mut v = fixture(false);
        for (id, name) in [("host-2", "host-3"), ("host-3", "Demo")] {
            v.catalog.hosts.push(Host {
                id: id.into(),
                name: name.into(),
                ..Host::default()
            });
        }
        let hosts: Vec<_> = v.catalog.hosts.iter().collect();
        let samples = vec![
            json!({"cpu":1}),
            for_server(Err(DISABLED)),
            json!({"cpu":3}),
        ];
        let result = named_readings(&v, &hosts, samples);
        assert_eq!(result["Demo"]["cpu"], 1);
        assert_eq!(result["host-2"]["statusHint"], DISABLED);
        assert_eq!(result["host-3"]["cpu"], 3);
    }
}
