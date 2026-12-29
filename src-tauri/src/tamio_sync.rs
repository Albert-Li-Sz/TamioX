//! Import a local copy of the encrypted sync.v1 value written by Tamio 0.3.3.
use crate::tamio_import::{decode_sync, TamioData};
use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{Decompress, FlushDecompress, Status};
use serde::Deserialize;
use std::{fs::File, io::Read, path::Path};
use unicode_normalization::UnicodeNormalization;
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

pub(crate) fn load_file(path: &Path, password: &str) -> Result<TamioData> {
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
    decode_sync(&plain)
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
