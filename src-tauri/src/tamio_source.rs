//! Read the original Tamio 0.3.3 release's local store on explicit import.

use crate::tamio_import::{ImportOptions, TamioData};
use anyhow::Result;

#[cfg(not(target_os = "macos"))]
pub(crate) fn load_local(_options: &ImportOptions) -> Result<TamioData> {
    anyhow::bail!("Direct import from Tamio requires macOS.")
}

#[cfg(target_os = "macos")]
pub(crate) fn load_local(options: &ImportOptions) -> Result<TamioData> {
    use anyhow::{anyhow, ensure, Context};
    use std::io::{ErrorKind, Read};
    use zeroize::Zeroizing;

    // Never take a path or Keychain account from the webview. The Swift app
    // uses standard UserDefaults and a generic password in the login keychain.
    let home = std::env::home_dir().context(local::UNREADABLE)?;
    let read = |path: &str, limit: usize| -> Result<Option<Zeroizing<Vec<u8>>>> {
        let path = home.join(path);
        let metadata = match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(metadata) if metadata.is_file() => metadata,
            _ => anyhow::bail!(local::UNREADABLE),
        };
        ensure!(
            metadata.len() <= limit as u64,
            "Tamio data is too large to import."
        );
        let mut bytes = Zeroizing::new(Vec::new());
        std::fs::File::open(path)
            .and_then(|f| f.take((limit + 1) as u64).read_to_end(&mut bytes))
            .map_err(|_| anyhow!(local::UNREADABLE))?;
        ensure!(bytes.len() <= limit, "Tamio data is too large to import.");
        Ok(Some(bytes))
    };
    let mut data = if options.groups().contains(&true) || options.known_hosts || options.preferences
    {
        // UserDefaults can include several independently encrypted groups and
        // old recovery copies. Only decrypt the groups selected for this batch.
        let bytes = read("Library/Preferences/sb.moe.tamio.plist", 128 * 1024 * 1024)?
            .context(local::NOT_FOUND)?;
        let loaded = local::read_selected(&bytes, options, || {
            keyring::Entry::new("sb.moe.tamio.kcAccess", "sb.moe.tamio.MasterCrypto")
                .and_then(|entry| entry.get_secret())
                .map(Zeroizing::new)
                .map_err(|_| anyhow!("Allow access to the Tamio key in Keychain and try again."))
        })?;
        let mut data = decode(loaded.groups)?;
        data.legacy = loaded.legacy;
        data.extras = loaded.extras;
        data.pinned = loaded
            .pinned
            .into_iter()
            .filter_map(|id| crate::tamio_import::normalized(&id))
            .collect();
        data
    } else {
        TamioData::default()
    };
    if options.activity && !data.legacy {
        if let Some(bytes) = read(
            "Library/Application Support/sb.moe.tamio/agent-activity.json",
            32 * 1024 * 1024,
        )? {
            data.extras.activity = serde_json::from_slice(&bytes).map_err(|_| anyhow!("Could not read Tamio activity. Deselect activity to import the other categories."))?;
        }
    }
    Ok(data)
}

#[cfg(target_os = "macos")]
fn decode(groups: local::Groups) -> Result<TamioData> {
    let [machines, identities, snippets, forwards] = groups
        .each_ref()
        .map(|group| group.as_ref().map(|v| v.as_slice()));
    crate::tamio_import::decode_groups(machines, identities, snippets, forwards)
        .map_err(|_| anyhow::anyhow!(local::UNREADABLE))
}

#[cfg(any(target_os = "macos", test))]
mod local {
    use crate::{tamio_import::ImportOptions, tamio_sync::Extras};
    use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
    use anyhow::{anyhow, ensure, Result};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::{json, Value};
    use zeroize::Zeroizing;

    pub(super) const NOT_FOUND: &str = "No local Tamio data found.";
    pub(super) const UNREADABLE: &str = "Could not read Tamio preferences.";
    const UNSUPPORTED: &str = "This Tamio data format is unsupported.";
    const UNVERIFIED: &str = "Tamio data could not be verified.";
    const PREFIX: &[u8] = b"RGCM1";
    const NONCE: usize = 12;
    const TAG: usize = 16;

    pub(super) type Groups = [Option<Zeroizing<Vec<u8>>>; 4];

    pub(super) struct Loaded {
        pub(super) groups: Groups,
        pub(super) legacy: bool,
        pub(super) pinned: Vec<String>,
        pub(super) extras: Extras,
    }

    // Adapt the local defaults to the same narrow preference allowlist and
    // key validation used for a user-supplied sync file.
    fn extra_records(prefs: &plist::Dictionary, options: &ImportOptions) -> Result<Extras> {
        let mut extras = Extras::default();
        if options.known_hosts {
            if let Some(keys) = prefs.get("sb.moe.tamio.knownHosts") {
                for (name, line) in keys.as_dictionary().ok_or_else(|| anyhow!(UNREADABLE))? {
                    let id = uuid::Uuid::new_v4().to_string();
                    extras.known_hosts.insert(
                        id.clone(),
                        json!({"value":{"id":id,"name":name,"line":line.as_string()}}),
                    );
                }
            }
        }
        if options.preferences {
            for suffix in [
                "appearance",
                "terminalFontSize",
                "disableConformation",
                "files.showsHidden",
                "timeout",
                "liveStatus",
                "monitorInterval",
                "ghosttyConfiguration.v1",
            ] {
                let Some(v) = prefs.get(&format!("sb.moe.tamio.{suffix}")) else {
                    continue;
                };
                let value = match suffix {
                    "appearance" => json!({"string":{"_0":v.as_string()}}),
                    "terminalFontSize" | "timeout" | "monitorInterval" => {
                        json!({"int":{"_0":v.as_signed_integer()}})
                    }
                    "ghosttyConfiguration.v1" => {
                        let bytes = v
                            .as_data()
                            .filter(|b| b.len() <= 512 * 1024)
                            .ok_or_else(|| anyhow!(UNREADABLE))?;
                        let storage: Value =
                            serde_json::from_slice(bytes).map_err(|_| anyhow!(UNREADABLE))?;
                        ensure!(
                            storage["version"] == 1 && storage["document"]["overrides"].is_object(),
                            UNREADABLE
                        );
                        json!({"data":{"_0":STANDARD.encode(serde_json::to_vec(&storage["document"])?)}})
                    }
                    _ => json!({"bool":{"_0":v.as_boolean()}}),
                };
                add_setting(&mut extras, suffix.trim_end_matches(".v1"), value);
            }
        }
        Ok(extras)
    }

    fn add_setting(extras: &mut Extras, suffix: &str, value: Value) {
        let id = uuid::Uuid::new_v4().to_string();
        extras.preferences.insert(
            id.clone(),
            json!({"value":{"id":id,"key":format!("sb.moe.tamio.{suffix}"),"value":value}}),
        );
    }

    #[cfg(test)]
    fn read_groups(
        bytes: &[u8],
        get_master: impl FnOnce() -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Groups> {
        Ok(read_selected(bytes, &ImportOptions::default(), get_master)?.groups)
    }

    pub(super) fn read_selected(
        bytes: &[u8],
        options: &ImportOptions,
        get_master: impl FnOnce() -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Loaded> {
        let mut prefs = plist::Value::from_reader(std::io::Cursor::new(bytes))
            .ok()
            .and_then(plist::Value::into_dictionary)
            .ok_or_else(|| anyhow!(UNREADABLE))?;
        let mut extras = extra_records(&prefs, options)?;
        let pinned = prefs
            .remove("sb.moe.tamio.menubarMachines")
            .and_then(plist::Value::into_array)
            .unwrap_or_default()
            .into_iter()
            .filter_map(plist::Value::into_string)
            .collect();
        let mut groups: [Option<Zeroizing<Vec<u8>>>; 5] = Default::default();
        let [hosts, identities, snippets, forwards] = options.groups();
        for (slot, (selected, key)) in groups.iter_mut().zip([
            (hosts, "machineGroupEncrypted"),
            (identities, "identityGroupEncrypted"),
            (snippets, "snippetGroupEncrypted"),
            (forwards, "portForwardEncrypted"),
            (options.preferences, "openInterfaceAutomatically"),
        ]) {
            if !selected {
                continue;
            }
            if let Some(value) = prefs.remove(key) {
                let bytes = value.into_data().ok_or_else(|| anyhow!(UNREADABLE))?;
                ensure!(
                    bytes.len() <= 32 * 1024 * 1024,
                    "Tamio data is too large to import. Select fewer categories."
                );
                *slot = Some(Zeroizing::new(bytes));
            }
        }

        // Don't prompt for Keychain access if there is nothing we can read.
        if groups.iter().all(Option::is_none) {
            ensure!(extras.len() > 0 || options.activity, NOT_FOUND);
            return Ok(Loaded {
                groups: Default::default(),
                legacy: false,
                pinned,
                extras,
            });
        }
        let mut legacy = false;
        for data in groups.iter().flatten() {
            if data.starts_with(PREFIX) {
                ensure!(data.len() >= PREFIX.len() + NONCE + TAG, UNVERIFIED);
            } else {
                ensure!(
                    options.allow_legacy
                        && !data.starts_with(b"RGCM")
                        && !data.is_empty()
                        && data.len().is_multiple_of(16),
                    UNSUPPORTED
                );
                legacy = true;
            }
        }

        // Tamio's AES.swift takes the first 32 characters of its UUID string,
        // repeating shorter ASCII material until it reaches that length.
        let master = get_master()?;
        ensure!(master.is_ascii() && master.len() >= 16, UNVERIFIED);
        let mut key = Zeroizing::new([0u8; 32]);
        for (dst, byte) in key.iter_mut().zip(master.iter().cycle()) {
            *dst = *byte;
        }
        let cipher = Aes256Gcm::new_from_slice(&*key).map_err(|_| anyhow!(UNVERIFIED))?;
        for group in groups.iter_mut().flatten() {
            // The legacy release used CBC with PKCS#7 padding. Read it only
            // when explicitly requested. Never retry a failed GCM record as CBC.
            let plain = if let Some(body) = group.strip_prefix(PREFIX) {
                let (nonce, sealed) = body.split_at(NONCE);
                cipher
                    .decrypt(Nonce::from_slice(nonce), sealed)
                    .map_err(|_| anyhow!(UNVERIFIED))?
            } else {
                openssl::symm::decrypt(
                    openssl::symm::Cipher::aes_256_cbc(),
                    &*key,
                    Some(&key[..16]),
                    group,
                )
                .map_err(|_| anyhow!(UNVERIFIED))?
            };
            *group = Zeroizing::new(plain);
        }
        let [hosts, identities, snippets, forwards, open] = groups;
        if let Some(open) = open {
            let enabled: bool = plist::from_bytes(&open).map_err(|_| anyhow!(UNREADABLE))?;
            add_setting(
                &mut extras,
                "openInterfaceAutomatically",
                json!({"bool":{"_0":enabled}}),
            );
        }
        Ok(Loaded {
            groups: [hosts, identities, snippets, forwards],
            legacy,
            pinned,
            extras,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use aes_gcm::aead::{AeadCore, OsRng};

        fn envelope(master: &[u8], plain: &[u8]) -> Vec<u8> {
            let mut result = PREFIX.to_vec();
            let cipher = Aes256Gcm::new_from_slice(&master[..32]).unwrap();
            let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
            result.extend(nonce);
            result.extend(cipher.encrypt(&nonce, plain).unwrap());
            result
        }

        fn preferences(fields: &[(&str, Vec<u8>)]) -> Vec<u8> {
            let mut dictionary = plist::Dictionary::new();
            for (field, data) in fields {
                dictionary.insert((*field).into(), plist::Value::Data(data.clone()));
            }
            let mut bytes = Vec::new();
            plist::Value::Dictionary(dictionary)
                .to_writer_binary(&mut bytes)
                .unwrap();
            bytes
        }

        #[test]
        fn reads_only_present_groups_in_swift_store_order() {
            let master = uuid::Uuid::new_v4().to_string().into_bytes();
            let bytes = preferences(&[
                ("portForwardEncrypted", envelope(&master, b"forwards")),
                ("recentRecordEncrypted", vec![0]),
                ("machineGroupEncrypted", envelope(&master, b"hosts")),
                ("identityGroupEncrypted", envelope(&master, b"identities")),
            ]);
            let [hosts, identities, snippets, forwards] =
                read_groups(&bytes, || Ok(Zeroizing::new(master))).unwrap();
            assert_eq!(hosts.unwrap().as_slice(), b"hosts");
            assert_eq!(identities.unwrap().as_slice(), b"identities");
            assert!(snippets.is_none());
            assert_eq!(forwards.unwrap().as_slice(), b"forwards");
        }

        #[test]
        fn empty_or_unrecognized_data_never_requests_keychain_access() {
            for (bytes, expected) in [
                (vec![], UNREADABLE),
                (preferences(&[]), NOT_FOUND),
                (
                    preferences(&[("snippetGroupEncrypted", vec![0])]),
                    UNSUPPORTED,
                ),
                (
                    preferences(&[("machineGroupEncrypted", PREFIX.to_vec())]),
                    UNVERIFIED,
                ),
            ] {
                let err = read_groups(&bytes, || panic!("unexpected key request")).unwrap_err();
                assert_eq!(err.to_string(), expected);
            }
        }

        #[test]
        fn rejects_all_groups_if_any_one_fails_authentication() {
            let master = uuid::Uuid::new_v4().to_string().into_bytes();
            let mut damaged = envelope(&master, b"snippets");
            *damaged.last_mut().unwrap() ^= 1;
            let bytes = preferences(&[
                ("machineGroupEncrypted", envelope(&master, b"hosts")),
                ("snippetGroupEncrypted", damaged),
            ]);
            let err = read_groups(&bytes, || Ok(Zeroizing::new(master))).unwrap_err();
            assert_eq!(err.to_string(), UNVERIFIED);
        }

        #[test]
        fn batch_selection_skips_unreadable_groups_without_keychain_access() -> Result<()> {
            let mut prefs = plist::Dictionary::new();
            prefs.insert("identityGroupEncrypted".into(), "damaged".into());
            prefs.insert(
                "machineGroupEncrypted".into(),
                plist::Value::Data(PREFIX.to_vec()),
            );
            prefs.insert("sb.moe.tamio.disableConformation".into(), true.into());
            prefs.insert("sb.moe.tamio.appearance".into(), "dark".into());
            prefs.insert("sb.moe.tamio.ghosttyConfiguration.v1".into(), plist::Value::Data(serde_json::to_vec(&json!({
                "version":1,"document":{"overrides":{"font-size":["15.5"], "keybind":["ctrl+q=quit"], "minimum-contrast":["3.5"]}}
            }))?));
            let mut keys = plist::Dictionary::new();
            let (_, public) = crate::keys::generate_ed25519(String::new())?;
            keys.insert("[sample.test]:22".into(), public.into());
            prefs.insert("sb.moe.tamio.knownHosts".into(), keys.into());
            let mut bytes = Vec::new();
            plist::Value::Dictionary(prefs).to_writer_binary(&mut bytes)?;
            let options = ImportOptions {
                hosts: Some(false),
                identities: Some(false),
                known_hosts: true,
                unpaired_keys: true,
                preferences: true,
                ..Default::default()
            };
            let loaded = read_selected(&bytes, &options, || panic!("unexpected key request"))?;
            let mut data = crate::tamio_import::TamioData::default();
            data.extras = loaded.extras;
            let mut vault = crate::store::Vault::default();
            let summary = data.merge_selected(&mut vault, &options)?;
            assert!(
                summary.requires_review() && summary.known_hosts.contains_key("[sample.test]:22")
            );
            assert_eq!(summary.preferences["theme"], "dark");
            assert_eq!(summary.preferences["confirmClose"], false);
            assert_eq!(summary.preferences["terminal.minimum-contrast"], "3.5");
            assert_eq!(summary.preferences["terminal.font-size"], "15.5");
            assert!(!summary.preferences.contains_key("terminal.keybind"));
            Ok(())
        }

        #[test]
        fn deselecting_a_damaged_group_does_not_bypass_selected_group_checks() -> Result<()> {
            let master = uuid::Uuid::new_v4().to_string().into_bytes();
            let bytes = preferences(&[
                ("machineGroupEncrypted", envelope(&master, b"valid")),
                ("identityGroupEncrypted", PREFIX.to_vec()),
            ]);
            let options = ImportOptions {
                identities: Some(false),
                ..Default::default()
            };
            let loaded = read_selected(&bytes, &options, || Ok(Zeroizing::new(master)))?;
            assert!(loaded.groups[1].is_none());
            assert_eq!(loaded.groups[0].as_ref().unwrap().as_slice(), b"valid");
            assert!(read_selected(&bytes, &ImportOptions::default(), || panic!(
                "unexpected key request"
            ))
            .is_err());
            Ok(())
        }

        #[test]
        fn legacy_requires_opt_in_and_cannot_bypass_authenticated_records() -> Result<()> {
            let master = uuid::Uuid::new_v4().to_string().into_bytes();
            let encrypted = openssl::symm::encrypt(
                openssl::symm::Cipher::aes_256_cbc(),
                &master[..32],
                Some(&master[..16]),
                b"synthetic",
            )?;
            let bytes = preferences(&[("machineGroupEncrypted", encrypted)]);
            assert!(read_selected(&bytes, &ImportOptions::default(), || panic!(
                "unexpected key request"
            ))
            .is_err());
            let options = ImportOptions {
                allow_legacy: true,
                ..Default::default()
            };
            let opened = read_selected(&bytes, &options, || Ok(Zeroizing::new(master.clone())))?;
            assert!(opened.legacy && opened.pinned.is_empty());
            assert_eq!(
                opened.groups[0].as_deref().unwrap().as_slice(),
                b"synthetic"
            );

            let mut damaged = envelope(&master, b"synthesized");
            *damaged.last_mut().unwrap() ^= 1;
            let bytes = preferences(&[("machineGroupEncrypted", damaged)]);
            assert!(read_selected(&bytes, &options, || Ok(Zeroizing::new(master))).is_err());
            Ok(())
        }
    }
}
