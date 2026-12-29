//! Optional v2 backup. Each frame is authenticated independently so even a
//! large audit history only needs one completed request in memory at a time.
use super::{derive, LIMIT};
use crate::{
    agent::scrub_audit,
    audit::{self, Entry, Record},
    store::{Store, Vault},
};
use aes_gcm::{
    aead::{AeadCore, AeadInPlace, OsRng},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};
use zeroize::Zeroizing;

pub(super) const FORMAT: &[u8] = b"TamioDesktop\x02";
const INVALID: &str = "Invalid desktop backup";
const UNLOCK: &str = "Incorrect backup passphrase or damaged file.";
const FRAME_OVERHEAD: usize = 12 + 16;
const MAX_OUTPUT: usize = 32 * 1024 * 1024;

#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Summary {
    pub count: usize,
    bytes: u64,
    from: u64,
    to: u64,
    devices: Vec<String>,
    more_devices: bool,
}

impl Summary {
    fn include(&mut self, entry: &Entry, incoming: &Vault, local: &Vault) {
        let record = &entry.record;
        self.from = if self.count == 0 {
            record.time
        } else {
            self.from.min(record.time)
        };
        self.to = self.to.max(record.time);
        self.count += 1;
        // Only the device label may reach the preview. Treat it like any
        // other field from an untrusted backup, including embedded secrets.
        let mut label = Entry::default();
        label.record.device.clone_from(&record.device);
        scrub_audit(incoming, &mut label);
        scrub_audit(local, &mut label);
        let device = label.record.device;
        if !device.is_empty() && !self.devices.contains(&device) {
            if self.devices.len() < 5 {
                self.devices.push(device);
            } else {
                self.more_devices = true;
            }
        }
    }
}

// Frame 0 carries the portable vault. Each following record is followed by
// one frame per host. The authenticated empty record marks the end. Binding
// the ordinal to each frame detects reordered and missing data.
struct Frames {
    cipher: Aes256Gcm,
    ordinal: u64,
}

impl Frames {
    fn new(key: &[u8; 32], ordinal: u64) -> Self {
        Self {
            cipher: Aes256Gcm::new(key.into()),
            ordinal,
        }
    }

    fn aad(&mut self) -> [u8; FORMAT.len() + 8] {
        let mut aad = [0; FORMAT.len() + 8];
        aad[..FORMAT.len()].copy_from_slice(FORMAT);
        aad[FORMAT.len()..].copy_from_slice(&self.ordinal.to_be_bytes());
        self.ordinal += 1;
        aad
    }

    fn write(&mut self, file: &mut File, bytes: Vec<u8>) -> Result<()> {
        let mut bytes = Zeroizing::new(bytes);
        ensure!(bytes.len() <= LIMIT, "Backup too large");
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let aad = self.aad();
        self.cipher
            .encrypt_in_place(&nonce, &aad, &mut *bytes)
            .map_err(|_| anyhow::anyhow!("Could not encrypt database"))?;
        file.write_all(&(bytes.len() as u32).to_be_bytes())?;
        file.write_all(&nonce)?;
        file.write_all(&bytes)?;
        Ok(())
    }

    fn read(&mut self, file: &mut File, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
        let mut length = [0; 4];
        file.read_exact(&mut length).context(INVALID)?;
        let len = u32::from_be_bytes(length) as usize;
        ensure!((16..=limit + 16).contains(&len), INVALID);
        let mut nonce = Nonce::default();
        file.read_exact(&mut nonce).context(INVALID)?;
        let mut bytes = Zeroizing::new(vec![0; len]);
        file.read_exact(&mut bytes).context(INVALID)?;
        let aad = self.aad();
        self.cipher
            .decrypt_in_place(&nonce, &aad, &mut *bytes)
            .map_err(|_| anyhow::anyhow!(UNLOCK))?;
        Ok(bytes)
    }
}

pub(super) fn write(
    file: &mut File,
    password: &str,
    db: &Store,
    vault: &Vault,
    portable: &Vault,
) -> Result<()> {
    let salt = uuid::Uuid::new_v4();
    let key = derive(password, salt.as_bytes());
    let mut frames = Frames::new(&key, 0);
    file.write_all(FORMAT)?;
    file.write_all(salt.as_bytes())?;
    frames.write(file, serde_json::to_vec(portable)?)?;
    audit::visit_completed(db, |mut entry| {
        scrub_audit(vault, &mut entry);
        validate(&entry.record)?;
        ensure!(entry.outputs.len() <= entry.record.hosts.len(), INVALID);
        ensure!(
            entry.outputs.iter().map(String::len).sum::<usize>() <= MAX_OUTPUT,
            INVALID
        );
        frames.write(file, serde_json::to_vec(&entry.record)?)?;
        let mut outputs = entry.outputs.into_iter();
        for _ in &entry.record.hosts {
            frames.write(file, outputs.next().unwrap_or_default().into_bytes())?;
        }
        Ok(())
    })?;
    frames.write(file, Vec::new())
}

fn validate(record: &Record) -> Result<()> {
    let finished = |status: &str| {
        matches!(
            status,
            "success"
                | "partial"
                | "failed"
                | "denied"
                | "cancelled"
                | "timeout"
                | "interrupted"
                | "revoked"
                | "invalid"
                | "granted"
                | "expired"
                | "superseded"
                | "disabled"
        )
    };
    ensure!(
        uuid::Uuid::parse_str(&record.id).is_ok_and(|id| !id.is_nil())
            && record.device.len() <= 1024
            && crate::agent::readable(&record.device)
            && (1..=8_640_000_000_000_000).contains(&record.time)
            && matches!(
                record.decision.as_str(),
                "" | "issued" | "reused" | "once" | "denied"
            )
            && matches!(record.scope.as_str(), "" | "hour" | "always" | "once")
            && finished(&record.status)
            && record
                .hosts
                .iter()
                .all(|host| host.status.is_empty() || finished(&host.status)),
        INVALID
    );
    Ok(())
}

// Keep the open archive, never a plaintext copy on disk. Recheck the entire
// reviewed audit stream inside the same transaction as the vault changes.
pub(super) struct Archive {
    file: File,
    offset: u64,
    key: Zeroizing<[u8; 32]>,
    digest: [u8; 32],
    pub summary: Summary,
}

impl Archive {
    pub(super) fn open(mut file: File, password: &str, local: &Vault) -> Result<(Vault, Self)> {
        let mut salt = [0; 16];
        file.read_exact(&mut salt).context(INVALID)?;
        let key = derive(password, &salt);
        let bytes = Frames::new(&key, 0).read(&mut file, LIMIT)?;
        let incoming: Vault = serde_json::from_slice(&bytes).context(INVALID)?;
        drop(bytes);
        let offset = file.stream_position()?;
        let mut stream = Stream::new(file, &key);
        let mut summary = Summary::default();
        while let Some(entry) = stream.read_entry()? {
            summary.include(&entry, &incoming, local);
        }
        summary.bytes = stream.file.stream_position()? - offset - (4 + FRAME_OVERHEAD) as u64;
        let digest = stream.digest.finalize().into();
        Ok((
            incoming,
            Self {
                file: stream.file,
                offset,
                key,
                digest,
                summary,
            },
        ))
    }

    pub(super) fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>>> {
        let mut file = self.file.try_clone()?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut stream = Stream::new(file, &self.key);
        let expected = self.digest;
        let mut finished = false;
        Ok(std::iter::from_fn(move || {
            if finished {
                return None;
            }
            match stream.read_entry() {
                Ok(Some(entry)) => Some(Ok(entry)),
                Ok(None) => {
                    finished = true;
                    let actual: [u8; 32] = stream.digest.finalize_reset().into();
                    (actual != expected).then(|| Err(anyhow::anyhow!(INVALID)))
                }
                Err(error) => {
                    finished = true;
                    Some(Err(error))
                }
            }
        }))
    }
}

struct Stream {
    file: File,
    frames: Frames,
    digest: Sha256,
}

impl Stream {
    fn new(file: File, key: &[u8; 32]) -> Self {
        Self {
            file,
            frames: Frames::new(key, 1),
            digest: Sha256::new(),
        }
    }
    fn frame(&mut self, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
        let bytes = self.frames.read(&mut self.file, limit)?;
        self.digest.update((bytes.len() as u64).to_be_bytes());
        self.digest.update(&bytes);
        Ok(bytes)
    }
    fn read_entry(&mut self) -> Result<Option<Entry>> {
        let bytes = self.frame(LIMIT)?;
        if bytes.is_empty() {
            ensure!(self.file.read(&mut [0; 1])? == 0, INVALID);
            return Ok(None);
        }
        let record: Record = serde_json::from_slice(&bytes).context(INVALID)?;
        drop(bytes);
        validate(&record)?;
        let mut remaining = MAX_OUTPUT;
        let mut outputs = Vec::with_capacity(record.hosts.len());
        for _ in &record.hosts {
            let mut bytes = self.frame(remaining)?;
            remaining -= bytes.len();
            outputs.push(String::from_utf8(std::mem::take(&mut *bytes)).context(INVALID)?);
        }
        Ok(Some(Entry { record, outputs }))
    }
}
