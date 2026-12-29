//! Import a local copy of the encrypted sync.v1 value written by Tamio 0.3.3.
use crate::{
    store::{Edit, Vault},
    tamio_import::{decode_sync, normalized, swift_ms, ImportOptions, Summary, TamioData},
};
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{Decompress, FlushDecompress, Status};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::Read,
    path::Path,
};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use zeroize::Zeroizing;

const FILE_LIMIT: usize = 4 * 1024 * 1024;
const DOCUMENT_LIMIT: usize = 32 * 1024 * 1024;
const UNREADABLE: &str = "Could not read the Tamio sync file.";
const INVALID: &str = "Invalid or unsupported Tamio sync file.";
const TOO_LARGE: &str = "Tamio sync file is too large.";
const BAD_AUTH: &str = "Incorrect sync passphrase or damaged file.";

#[derive(Deserialize)]
struct Envelope {
    version: u32,
    rounds: u32,
    salt: String,
    sealed: String,
}

#[cfg(test)]
fn load_file(path: &Path, password: &str) -> Result<TamioData> {
    load_selected(path, password, &ImportOptions::default())
}

pub(crate) fn load_selected(
    path: &Path,
    password: &str,
    options: &ImportOptions,
) -> Result<TamioData> {
    // A Windows UNC path can initiate network authentication just by being opened.
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(
            matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "Enter an absolute path to a Tamio sync file."
        );
    }
    ensure!(
        path.is_absolute(),
        "Enter an absolute path to a Tamio sync file."
    );
    ensure!(!password.is_empty(), "Enter the Tamio sync passphrase.");
    ensure!(path.is_file(), UNREADABLE);
    let file = File::open(path).map_err(|_| anyhow!(UNREADABLE))?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take((FILE_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!(UNREADABLE))?;
    ensure!(bytes.len() <= FILE_LIMIT, TOO_LARGE);
    let plain = open_envelope(&bytes, password)?;
    if options.groups().iter().all(|v| *v)
        && options.known_hosts
        && options.preferences
        && options.activity
    {
        return decode_sync(&plain);
    }
    // Verify the envelope first, then isolate malformed, unselected categories
    // before the stricter Swift record decoders see the document.
    let mut root: Value = serde_json::from_slice(&plain).map_err(|_| anyhow!(INVALID))?;
    let doc = root.as_object_mut().ok_or_else(|| anyhow!(INVALID))?;
    let [hosts, identities, snippets, forwards] = options.groups();
    for (key, enabled) in [
        ("machines", hosts),
        ("identities", identities),
        ("snippets", snippets),
        ("portForwards", forwards),
        ("knownHosts", options.known_hosts),
        ("preferences", options.preferences),
        ("activity", options.activity),
    ] {
        if !enabled {
            doc.remove(key);
        }
    }
    decode_sync(&Zeroizing::new(serde_json::to_vec(&root)?))
}

fn open_envelope(bytes: &[u8], password: &str) -> Result<Zeroizing<Vec<u8>>> {
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| anyhow!(INVALID))?;
    ensure!((1..=2).contains(&envelope.version), INVALID);
    ensure!((100_000..=10_000_000).contains(&envelope.rounds), INVALID);
    let salt = STANDARD
        .decode(envelope.salt)
        .map_err(|_| anyhow!(INVALID))?;
    ensure!((8..=64).contains(&salt.len()), INVALID);
    let sealed = STANDARD
        .decode(envelope.sealed)
        .map_err(|_| anyhow!(INVALID))?;
    ensure!(sealed.len() > 12 + 16, INVALID);
    let (nonce, ciphertext) = sealed.split_at(12);

    // Swift normalizes to NFC before converting the passphrase to UTF-8.
    let password = Zeroizing::new(password.nfc().collect::<String>());
    let key = Zeroizing::new(pbkdf2::pbkdf2_hmac_array::<sha2::Sha256, 32>(
        password.as_bytes(),
        &salt,
        envelope.rounds,
    ));
    let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| anyhow!(INVALID))?;
    let packed = Zeroizing::new(
        cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad: b"sb.moe.tamio.sync.v1",
                },
            )
            .map_err(|_| anyhow!(BAD_AUTH))?,
    );
    unpack(&packed, DOCUMENT_LIMIT)
}

fn unpack(packed: &[u8], limit: usize) -> Result<Zeroizing<Vec<u8>>> {
    // Foundation's NSData.compressed(using: .zlib) emits raw DEFLATE.
    let mut decoder = Decompress::new(false);
    let mut plain = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0u8; 8192]);
    loop {
        let start = decoder.total_in() as usize;
        let status = decoder
            .decompress(&packed[start..], chunk.as_mut(), FlushDecompress::None)
            .map_err(|_| anyhow!(INVALID))?;
        let size = decoder.total_out() as usize;
        ensure!(size <= limit, TOO_LARGE);
        let added = size - plain.len();
        plain.extend_from_slice(&chunk[..added]);
        let end = decoder.total_in() as usize;
        if status == Status::StreamEnd {
            ensure!(end == packed.len(), INVALID);
            return Ok(plain);
        }
        // A truncated stream can run out of bytes before reporting StreamEnd.
        ensure!(end > start || added > 0, INVALID);
    }
}

// Optional local categories use the same representation as a sync document.
// Permissions, startup commands, keyboard actions and clipboard settings are
// deliberately absent. Deleted or unknown entries never change local data.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Extras {
    pub(crate) known_hosts: BTreeMap<String, Value>,
    pub(crate) preferences: BTreeMap<String, Value>,
    pub(crate) activity: Vec<Value>,
}

fn live(entries: BTreeMap<String, Value>) -> impl Iterator<Item = Value> {
    entries.into_iter().filter_map(|(id, mut entry)| {
        let value = entry.get_mut("value")?.take();
        (normalized(value.get("id")?.as_str()?)? == normalized(&id)?).then_some(value)
    })
}

fn terminal_styles(raw: &Value) -> Option<BTreeMap<String, Value>> {
    let encoded = raw["data"]["_0"].as_str()?;
    if encoded.len() > 512 * 1024 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    let document: Value = serde_json::from_slice(&bytes).ok()?;
    let mut map = BTreeMap::new();
    for (key, list) in document["overrides"].as_object()? {
        let Some(list) = list.as_array() else {
            continue;
        };
        let mut settings = Vec::new();
        for item in list.iter().take(256) {
            let Some(s) = item.as_str() else { continue };
            if s.is_empty()
                || s.len() > 256
                || s.chars().any(char::is_control)
                || s.contains("PRIVATE KEY-----")
            {
                continue;
            }
            let valid = match key.as_str() {
                "theme"
                | "font-family"
                | "font-family-bold"
                | "font-family-italic"
                | "font-family-bold-italic"
                | "font-style"
                | "font-style-italic"
                | "font-style-bold"
                | "font-style-bold-italic" => s
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_.,:+()".contains(c)),
                "selection-background"
                | "selection-foreground"
                | "cursor-color"
                | "cursor-text"
                | "bold-color"
                    if matches!(
                        s,
                        "cell-foreground"
                            | "cell-background"
                            | "foreground"
                            | "background"
                            | "bright"
                    ) =>
                {
                    true
                }
                "background"
                | "foreground"
                | "selection-background"
                | "selection-foreground"
                | "cursor-color"
                | "cursor-text"
                | "bold-color" => {
                    let color = s.strip_prefix('#').unwrap_or(s);
                    color.len() == 6 && color.bytes().all(|c| c.is_ascii_hexdigit())
                }
                "palette" => s.split_once('=').is_some_and(|(idx, color)| {
                    let color = color.trim_start_matches('#');
                    idx.parse::<u8>().is_ok()
                        && color.len() == 6
                        && color.bytes().all(|c| c.is_ascii_hexdigit())
                }),
                "font-size" => s.parse::<f64>().is_ok_and(|n| (4.0..=144.0).contains(&n)),
                "minimum-contrast" => s.parse::<f64>().is_ok_and(|n| (1.0..=21.0).contains(&n)),
                "font-thicken-strength" => s.parse::<u8>().is_ok(),
                "font-feature"
                | "font-variation"
                | "font-variation-bold"
                | "font-variation-italic"
                | "font-variation-bold-italic"
                | "font-synthetic-style"
                | "font-codepoint-map" => s
                    .chars()
                    .all(|c| c.is_alphanumeric() || " -_.,:+()=\"'".contains(c)),
                "adjust-cell-width"
                | "adjust-cell-height"
                | "adjust-font-baseline"
                | "adjust-underline-position"
                | "adjust-underline-thickness"
                | "adjust-strikethrough-position"
                | "adjust-strikethrough-thickness"
                | "adjust-overline-position"
                | "adjust-overline-thickness"
                | "adjust-box-thickness"
                | "adjust-cursor-thickness"
                | "adjust-cursor-height" => s
                    .strip_suffix('%')
                    .unwrap_or(s)
                    .parse::<i16>()
                    .is_ok_and(|n| (-1000..=1000).contains(&n)),
                "grapheme-width-method" => matches!(s, "unicode" | "legacy" | "widen"),
                "window-padding-color" => matches!(s, "background" | "extend" | "extend-always"),
                "mouse-shift-capture" => matches!(s, "always" | "never" | "true" | "false"),
                "mouse-scroll-multiplier" => s.split(',').all(|p| {
                    p.trim()
                        .trim_start_matches("precision:")
                        .trim_start_matches("discrete:")
                        .parse::<f64>()
                        .is_ok_and(|n| (0.0..=10000.0).contains(&n))
                }),
                "scrollback-limit" | "image-storage-limit" => {
                    s.parse::<u64>().is_ok_and(|n| n <= 1_000_000_000)
                }
                "cursor-opacity" | "background-opacity" => {
                    s.parse::<f64>().is_ok_and(|n| (0.0..=1.0).contains(&n))
                }
                "cursor-style" => matches!(s, "block" | "bar" | "underline" | "block_hollow"),
                "font-thicken"
                | "cursor-style-blink"
                | "background-opacity-cells"
                | "window-padding-balance"
                | "selection-clear-on-copy"
                | "selection-clear-on-typing"
                | "cursor-click-to-move"
                | "link-url"
                | "clipboard-trim-trailing-spaces"
                | "mouse-hide-while-typing" => matches!(s, "true" | "false"),
                "window-padding-x" | "window-padding-y" => {
                    s.split(',').count() <= 2
                        && s.split(',').all(|v| v.trim().parse::<u8>().is_ok())
                }
                _ => false,
            };
            if valid {
                settings.push(s);
            }
        }
        if !settings.is_empty() {
            map.insert(key.clone(), Value::String(settings.join("\n")));
        }
    }
    Some(map)
}

fn merge_preferences(
    dest: &mut Vault,
    entries: BTreeMap<String, Value>,
    counts: &mut Summary,
    replace: bool,
) {
    let mut current = dest
        .local
        .get("preferences")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let Some(prefs) = current.as_object_mut() else {
        return;
    };
    let mut styles = BTreeMap::new();
    let mut font = None;
    for item in live(entries) {
        let Some(key) = item["key"]
            .as_str()
            .and_then(|s| s.strip_prefix("sb.moe.tamio."))
        else {
            continue;
        };
        let v = &item["value"];
        let int = v["int"]["_0"].as_i64();
        let boolean = v["bool"]["_0"].as_bool();
        let (key, value, default) = match key {
            "appearance"
                if matches!(
                    v["string"]["_0"].as_str(),
                    Some("system" | "light" | "dark")
                ) =>
            {
                ("theme", v["string"]["_0"].clone(), json!("system"))
            }
            "monitorInterval" if matches!(int, Some(3..=3600)) => {
                ("interval", json!(int), json!(3))
            }
            "timeout" if matches!(int, Some(2..=30)) => ("timeout", json!(int), json!(5)),
            "files.showsHidden" if boolean.is_some() => {
                ("hiddenFiles", json!(boolean), json!(false))
            }
            "openInterfaceAutomatically" if boolean.is_some() => {
                ("openSession", json!(boolean), json!(true))
            }
            "disableConformation" if boolean.is_some() => {
                ("confirmClose", json!(boolean == Some(false)), json!(true))
            }
            "liveStatus" if boolean.is_some() => ("monitor", json!(boolean), json!(true)),
            "terminalFontSize" if matches!(int, Some(4..=144)) => {
                font = int;
                continue;
            }
            "ghosttyConfiguration" => {
                if let Some(items) = terminal_styles(v) {
                    styles.extend(items);
                }
                continue;
            }
            _ => continue,
        };
        // The app writes the complete set of defaults on a clean install.
        let old = prefs.get(key).unwrap_or(&default);
        if (replace || *old == default) && value != *old {
            counts.preferences.insert(key.to_owned(), value.clone());
            prefs.insert(key.to_owned(), value);
        }
    }
    if let Some(number) = font {
        styles
            .entry("font-size".into())
            .or_insert_with(|| json!(number.to_string()));
    }
    for (key, value) in styles {
        let size = if key == "font-size" {
            if !replace && prefs.get("font").is_some_and(|v| *v != json!(14)) {
                continue;
            }
            value.as_str().and_then(|s| s.parse::<f64>().ok())
        } else {
            None
        };
        let Some(terminal) = prefs
            .entry("terminal")
            .or_insert_with(|| json!({}))
            .as_object_mut()
        else {
            continue;
        };
        if terminal
            .get(&key)
            .is_some_and(|old| !replace || old == &value)
        {
            continue;
        }
        counts
            .preferences
            .insert(format!("terminal.{key}"), value.clone());
        terminal.insert(key, value);
        if let Some(size) = size {
            prefs.insert("font".to_owned(), json!(size));
        }
    }
    if !counts.preferences.is_empty() {
        dest.local.insert("preferences".into(), current);
    }
}

fn host_key(entry: &Value) -> Option<(&str, String, String)> {
    let name = entry["name"].as_str()?;
    let (address, port) = name.strip_prefix('[')?.rsplit_once("]:")?;
    let port = port.parse::<u16>().ok()?;
    if port == 0
        || address.is_empty()
        || address.len() > 255
        || address.contains(['[', ']', '/'])
        || address.chars().any(|c| c.is_whitespace() || c.is_control())
        || format!("[{}]:{port}", address.to_lowercase()) != name
    {
        return None;
    }
    let line = entry["line"].as_str()?;
    let key = crate::keys::validate_public_key(line).ok()?;
    let mut parts = key.split_whitespace();
    let algorithm = parts.next()?.to_owned();
    let blob = STANDARD.decode(parts.next()?).ok()?;
    Some((name, crate::keys::fingerprint(&blob), algorithm))
}

fn string(value: &Value, key: &str, limit: usize) -> String {
    value[key]
        .as_str()
        .filter(|s| s.len() <= limit && !s.chars().any(char::is_control))
        .unwrap_or_default()
        .to_owned()
}

fn merge_activity(
    dest: &mut Vault,
    activity: Vec<Value>,
    hosts: &HashMap<String, String>,
    counts: &mut Summary,
    details: bool,
    redactions: &Vault,
) {
    let mut ids = dest
        .catalog
        .activity
        .iter()
        .map(|s| s.id.clone())
        .collect::<HashSet<_>>();
    let cleared = dest
        .local
        .get("activityClearedAt")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    // A grouped task can repeat long host lists on each individual step.
    let mut remaining = (16 * 1024 * 1024usize)
        .saturating_sub(serde_json::to_vec(&dest.catalog.activity).map_or(usize::MAX, |v| v.len()));
    let mut tasks = crate::agent::Step::groups(&dest.catalog.activity).len();
    for entry in activity.into_iter().rev() {
        let Some(entry_id) = entry["id"].as_str().and_then(normalized) else {
            continue;
        };
        let client = string(&entry, "client", 256);
        let device = string(&entry, "device", 256);
        let task = string(&entry, "task", 1024);
        let targets = entry["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .take(256)
            .enumerate()
            .filter_map(|(index, id)| {
                let id = id
                    .as_str()
                    .and_then(normalized)
                    .and_then(|id| hosts.get(&id))?;
                let name = entry["hostNames"][index]
                    .as_str()
                    .filter(|name| name.len() <= 256 && !name.chars().any(char::is_control))
                    .unwrap_or_default();
                Some((id, name))
            })
            .collect::<Vec<_>>();
        if targets.is_empty() || client.is_empty() {
            continue;
        }
        let steps = entry["steps"]
            .as_array()
            .filter(|v| !v.is_empty())
            .map_or_else(|| std::slice::from_ref(&entry), Vec::as_slice);
        let task_time = swift_ms(&entry["date"]);
        let mut started = ids.contains(&entry_id);
        if steps.len() > crate::agent::Step::STEP_LIMIT {
            counts.activity_limited = true;
        }
        for (offset, step) in steps
            .iter()
            .enumerate()
            .rev()
            .take(crate::agent::Step::STEP_LIMIT)
        {
            let time = swift_ms(&step["date"]);
            let tool = string(step, "tool", 64);
            let outcome = string(step, "outcome", 1024);
            if time <= cleared
                || tool.is_empty()
                || !tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || outcome.is_empty()
                || outcome.eq_ignore_ascii_case("pending")
            {
                continue;
            }
            let id = if offset == 0 {
                entry_id.clone()
            } else {
                let digest = Sha256::digest(format!("tamio:{entry_id}:{offset}:{time}"));
                let mut bytes = [0; 16];
                bytes.copy_from_slice(&digest[..16]);
                Uuid::from_bytes(bytes).to_string()
            };
            if !ids.insert(id.clone()) {
                continue;
            }
            if !started && tasks >= 5000 {
                counts.activity_limited = true;
                break;
            }
            // Tamio stores a group-wide list of IDs, but each run identifies
            // its individual servers by name. Keep only unambiguous matches.
            let runs = step["results"].as_array().filter(|v| !v.is_empty());
            let mut applied = Vec::new();
            let mut results = Vec::new();
            if let Some(runs) = runs.filter(|_| tool.starts_with("run_")) {
                for run in runs.iter().take(256) {
                    let Some(name) = run["host"].as_str().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let mut matches = targets.iter().filter(|(_, target)| *target == name);
                    let Some(target) = matches.next() else {
                        continue;
                    };
                    if matches.next().is_some() || applied.contains(target) {
                        continue;
                    }
                    applied.push(*target);
                    results.push(crate::agent::RunResult {
                        host: target.0.clone(),
                        exit_code: run["exitCode"].as_i64().and_then(|n| n.try_into().ok()),
                        tail: history_text(run, "tail", details),
                    });
                }
                if applied.is_empty() {
                    continue;
                }
            } else {
                applied.extend_from_slice(&targets);
            }
            // Raw output is off by default. Redact before taking the suffix so
            // a truncated credential cannot evade the vault's activity filter.
            let mut step = crate::agent::Step {
                id,
                time,
                client: client.clone(),
                device: device.clone(),
                task: task.clone(),
                task_id: if task.is_empty() {
                    String::new()
                } else {
                    entry_id.clone()
                },
                task_time: if task_time == 0 { time } else { task_time },
                hosts: applied.iter().map(|(id, _)| (*id).clone()).collect(),
                host_names: applied.iter().map(|(_, name)| (*name).into()).collect(),
                results,
                tool,
                summary: string(step, "summary", 1024),
                detail: history_text(step, "detail", details),
                outcome,
                ..Default::default()
            };
            crate::agent::scrub_activity(redactions, &mut step);
            for result in &mut step.results {
                if let Some((offset, _)) = result.tail.char_indices().rev().nth(599) {
                    result.tail.drain(..offset);
                }
            }
            let size = serde_json::to_vec(&step).map_or(remaining + 1, |v| v.len());
            let Some(left) = remaining.checked_sub(size) else {
                counts.activity_limited = true;
                return;
            };
            remaining = left;
            if !started {
                tasks += 1;
                started = true;
            }
            dest.catalog.activity.push(step);
            counts.activity += 1;
        }
    }
}

fn history_text(item: &Value, key: &str, details: bool) -> String {
    if !details {
        return String::new();
    }
    item[key]
        .as_str()
        .filter(|s| {
            s.len() <= 64 * 1024
                && !s
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        })
        .unwrap_or_default()
        .to_owned()
}

impl Extras {
    pub(crate) fn len(&self) -> usize {
        self.known_hosts.len() + self.preferences.len() + self.activity.len()
    }

    pub(crate) fn apply(
        self,
        dest: &mut Vault,
        options: &ImportOptions,
        counts: &mut Summary,
        hosts: &HashMap<String, String>,
        redactions: &Vault,
    ) -> Result<()> {
        if options.known_hosts {
            let endpoints: HashMap<_, _> = dest
                .catalog
                .hosts
                .iter()
                .filter(|h| hosts.contains_key(&h.id.to_ascii_lowercase()))
                .map(|h| (h.endpoint(), h.id.clone()))
                .collect();
            for value in live(self.known_hosts) {
                let Some((name, fingerprint, algorithm)) = host_key(&value) else {
                    counts.skipped += 1;
                    continue;
                };
                if let Some(saved) = dest.catalog.known.get(name) {
                    if saved != &fingerprint {
                        counts
                            .conflicting_keys
                            .insert(name.into(), (saved.clone(), fingerprint));
                        counts.skipped += 1;
                    } else {
                        counts.duplicates += 1;
                    }
                    continue;
                }
                if let Some(id) = endpoints.get(name) {
                    dest.edit(
                        Edit::Trust {
                            username: None,
                            id: id.clone(),
                            endpoint: name.into(),
                            fingerprint: fingerprint.clone(),
                        },
                        None,
                    )?;
                } else if options.unpaired_keys {
                    // Like sync, the address can precede its profile. Still require
                    // an explicit fingerprint review and never replace a local pin.
                    dest.catalog.known.insert(name.into(), fingerprint.clone());
                } else {
                    counts.skipped += 1;
                    continue;
                }
                crate::ssh::import_host_key_hint(dest, &fingerprint, &algorithm);
                counts.known_hosts.insert(name.into(), fingerprint);
            }
        }
        if options.preferences {
            merge_preferences(dest, self.preferences, counts, options.replace_preferences);
        }
        if options.activity {
            merge_activity(
                dest,
                self.activity,
                hosts,
                counts,
                options.activity_details,
                redactions,
            );
            if counts.activity > 0 {
                dest.catalog.activity.sort_by_key(|step| step.time);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tamio 0.3.3's Swift SyncCipher.seal on an empty, synthetic SyncDocument.
    const SWIFT: &str = r#"{"version":2,"salt":"AAECAwQFBgcICQoLDA0ODw==","rounds":100000,"sealed":"UO7QV6dD\/pMdvEFozHhwF7nMtaONaLDdvAJ5675HOEVknHfvr+zU8NfX5M8r7TUX+CdTOD8Eq7z0+BL1ykQ1rMC7RRj8hj5PJjHI1uDF"}"#;

    #[test]
    fn opens_swift_sync_with_canonically_equivalent_passphrase() -> Result<()> {
        let data = open_envelope(SWIFT.as_bytes(), "cafe\u{301}")?;
        assert_eq!(
            &**data,
            br#"{"machines":{},"identities":{},"snippets":{},"portForwards":{}}"#
        );
        Ok(())
    }

    #[test]
    fn sync_file_is_read_only_and_size_limited() -> Result<()> {
        use std::{fs, io::Write};

        let path = std::env::temp_dir().join(format!("tamiox-{}.json", uuid::Uuid::new_v4()));
        let mut fixture = File::create_new(&path)?;
        fixture.write_all(SWIFT.as_bytes())?;
        let rejected = load_file(&path, "wrong").err();
        let unchanged = fs::read_to_string(&path)? == SWIFT;
        fixture.set_len((FILE_LIMIT + 1) as u64)?;
        drop(fixture);
        let oversized = load_file(&path, "unused").err();
        fs::remove_file(path)?;
        assert!(unchanged);
        assert_eq!(rejected.unwrap().to_string(), BAD_AUTH);
        assert_eq!(oversized.unwrap().to_string(), TOO_LARGE);
        Ok(())
    }

    #[test]
    fn rejects_wrong_passphrase_and_modified_payload() {
        let changed = SWIFT.replace("1uDF", "1uDG");
        for (data, password) in [(SWIFT, "wrong"), (changed.as_str(), "café")] {
            let err = open_envelope(data.as_bytes(), password).unwrap_err();
            assert_eq!(err.to_string(), BAD_AUTH);
        }
    }

    #[test]
    fn validates_envelope_before_derivation() {
        for bad in [
            SWIFT.replace("100000", "99999"),
            SWIFT.replace("100000", "10000001"),
            SWIFT.replace("version\":2", "version\":3"),
            SWIFT.replace("AAECAwQFBgcICQoLDA0ODw==", "AA=="),
            SWIFT.replace("UO7Q", "!O7Q"),
        ] {
            let err = open_envelope(bad.as_bytes(), "unused").unwrap_err();
            assert_eq!(err.to_string(), INVALID);
        }
    }

    #[test]
    fn rejects_oversized_truncated_and_trailing_deflate_data() -> Result<()> {
        use flate2::{write::DeflateEncoder, Compression};
        use std::io::Write;

        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        let document = vec![b'x'; 20_000];
        encoder.write_all(&document)?;
        let mut packed = encoder.finish()?;
        assert_eq!(&*unpack(&packed, document.len())?, &document);
        assert_eq!(
            unpack(&packed, document.len() - 1).unwrap_err().to_string(),
            TOO_LARGE
        );
        assert!(unpack(&packed[..packed.len() / 2], DOCUMENT_LIMIT).is_err());
        packed.push(0);
        assert!(unpack(&packed, DOCUMENT_LIMIT).is_err());
        Ok(())
    }
}
