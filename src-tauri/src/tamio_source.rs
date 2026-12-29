//! Read the original Tamio 0.3.3 release's local store on explicit import.

use crate::tamio_import::TamioData;
use anyhow::Result;

#[cfg(not(target_os = "macos"))]
pub(crate) fn load_local(_allow_legacy: bool) -> Result<TamioData> {
    anyhow::bail!("Direct import from Tamio requires macOS.")
}

#[cfg(target_os = "macos")]
pub(crate) fn load_local(allow_legacy: bool) -> Result<TamioData> {
    use anyhow::{anyhow, ensure, Context};
    use std::io::{ErrorKind, Read};
    use zeroize::Zeroizing;

    // Never take a path or Keychain account from the webview. The Swift app
    // uses standard UserDefaults and a generic password in the login keychain.
    let path = std::env::home_dir()
        .context(local::UNREADABLE)?
        .join("Library/Preferences/sb.moe.tamio.plist");
    let file = std::fs::File::open(path).map_err(|err| match err.kind() {
        ErrorKind::NotFound => anyhow!(local::NOT_FOUND),
        _ => anyhow!(local::UNREADABLE),
    })?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!(local::UNREADABLE))?;
    ensure!(
        bytes.len() <= 32 * 1024 * 1024,
        "Tamio data is too large to import."
    );
    let loaded = local::read_selected(&bytes, allow_legacy, || {
        keyring::Entry::new("sb.moe.tamio.kcAccess", "sb.moe.tamio.MasterCrypto")
            .and_then(|entry| entry.get_secret())
            .map(Zeroizing::new)
            .map_err(|_| anyhow!("Allow access to the Tamio key in Keychain and try again."))
    })?;
    let mut data = decode(loaded.groups)?;
    data.legacy = loaded.legacy;
    data.pinned = loaded
        .pinned
        .into_iter()
        .filter_map(|id| crate::tamio_import::normalized(&id))
        .collect();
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
    use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
    use anyhow::{anyhow, ensure, Result};
    use serde::Deserialize;
    use zeroize::Zeroizing;

    pub(super) const NOT_FOUND: &str = "No local Tamio data found.";
    pub(super) const UNREADABLE: &str = "Could not read Tamio preferences.";
    const UNSUPPORTED: &str = "This Tamio data format is unsupported.";
    const UNVERIFIED: &str = "Tamio data could not be verified.";
    const PREFIX: &[u8] = b"RGCM1";
    const NONCE: usize = 12;
    const TAG: usize = 16;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Preferences {
        machine_group_encrypted: Option<plist::Data>,
        identity_group_encrypted: Option<plist::Data>,
        snippet_group_encrypted: Option<plist::Data>,
        port_forward_encrypted: Option<plist::Data>,
        #[serde(default, rename = "sb.moe.tamio.menubarMachines")]
        pinned: Vec<String>,
    }

    pub(super) type Groups = [Option<Zeroizing<Vec<u8>>>; 4];

    pub(super) struct Loaded {
        pub(super) groups: Groups,
        pub(super) legacy: bool,
        pub(super) pinned: Vec<String>,
    }

    #[cfg(test)]
    fn read_groups(
        bytes: &[u8],
        get_master: impl FnOnce() -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Groups> {
        Ok(read_selected(bytes, false, get_master)?.groups)
    }

    pub(super) fn read_selected(
        bytes: &[u8],
        allow_legacy: bool,
        get_master: impl FnOnce() -> Result<Zeroizing<Vec<u8>>>,
    ) -> Result<Loaded> {
        let prefs: Preferences = plist::from_bytes(bytes).map_err(|_| anyhow!(UNREADABLE))?;
        let mut groups = [
            prefs.machine_group_encrypted,
            prefs.identity_group_encrypted,
            prefs.snippet_group_encrypted,
            prefs.port_forward_encrypted,
        ]
        .map(|data| data.map(|d| Zeroizing::new(Vec::from(d))));

        // Don't prompt for Keychain access if there is nothing we can read.
        ensure!(groups.iter().any(Option::is_some), NOT_FOUND);
        let mut legacy = false;
        for data in groups.iter().flatten() {
            if data.starts_with(PREFIX) {
                ensure!(data.len() >= PREFIX.len() + NONCE + TAG, UNVERIFIED);
            } else {
                ensure!(
                    allow_legacy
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
        Ok(Loaded {
            groups,
            legacy,
            pinned: prefs.pinned,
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
        fn legacy_requires_opt_in_and_cannot_bypass_authenticated_records() -> Result<()> {
            let master = uuid::Uuid::new_v4().to_string().into_bytes();
            let encrypted = openssl::symm::encrypt(
                openssl::symm::Cipher::aes_256_cbc(),
                &master[..32],
                Some(&master[..16]),
                b"synthetic",
            )?;
            let bytes = preferences(&[("machineGroupEncrypted", encrypted)]);
            assert!(read_selected(&bytes, false, || panic!("unexpected key request")).is_err());
            let opened = read_selected(&bytes, true, || Ok(Zeroizing::new(master.clone())))?;
            assert!(opened.legacy && opened.pinned.is_empty());
            assert_eq!(
                opened.groups[0].as_deref().unwrap().as_slice(),
                b"synthetic"
            );

            let mut damaged = envelope(&master, b"synthesized");
            *damaged.last_mut().unwrap() ^= 1;
            let bytes = preferences(&[("machineGroupEncrypted", damaged)]);
            assert!(read_selected(&bytes, true, || Ok(Zeroizing::new(master))).is_err());
            Ok(())
        }
    }
}
