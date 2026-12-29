//! The folder provider only sees an authenticated TamioX envelope. It never
//! receives a local vault, a passphrase, or a file in Tamio's import format.
use super::{merge::Document, Issue};
use aes_gcm::{
    aead::{rand_core::RngCore, Aead, AeadCore, OsRng, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
use tempfile::{Builder, TempPath};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

const FILE: &str = "TamioX.sync";
const MAGIC: &[u8] = b"TamioXSync";
const VERSION: u8 = 1;
const SALT: usize = 16;
const HEADER: usize = MAGIC.len() + 1 + SALT;
const LIMIT: usize = 32 * 1024 * 1024;
pub(super) const ABSENT: &str = "absent";

pub(super) fn digest(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(bytes))
}

pub(super) struct Key {
    salt: [u8; SALT],
    passphrase: Zeroizing<String>,
    bytes: Zeroizing<[u8; 32]>,
}

impl Key {
    fn derive(passphrase: &str, salt: [u8; SALT]) -> Self {
        let normalized = Zeroizing::new(passphrase.nfc().collect::<String>());
        let bytes = Zeroizing::new(pbkdf2::pbkdf2_hmac_array::<Sha256, 32>(
            normalized.as_bytes(),
            &salt,
            600_000,
        ));
        Self {
            salt,
            passphrase: Zeroizing::new(passphrase.to_owned()),
            bytes,
        }
    }

    pub(super) fn fresh(passphrase: &str) -> Self {
        let mut salt = [0u8; SALT];
        OsRng.fill_bytes(&mut salt);
        Self::derive(passphrase, salt)
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new((&*self.bytes).into())
    }

    pub(super) fn seal(&self, document: &Document) -> Result<Vec<u8>> {
        let plain = Zeroizing::new(serde_json::to_vec(document)?);
        ensure!(plain.len() + HEADER + 28 <= LIMIT, Issue::TooLarge);
        let mut data = [MAGIC, &[VERSION], &self.salt].concat();
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let sealed = self
            .cipher()
            .encrypt(
                &nonce,
                Payload {
                    msg: &plain,
                    aad: &data,
                },
            )
            .map_err(|_| Issue::Failed)?;
        data.extend_from_slice(&nonce);
        data.extend(sealed);
        Ok(data)
    }
}

pub(super) struct Remote {
    pub(super) revision: String,
    data: Vec<u8>,
}

impl Remote {
    fn absent() -> Self {
        Self {
            revision: ABSENT.into(),
            data: vec![],
        }
    }

    pub(super) fn exists(&self) -> bool {
        self.revision != ABSENT
    }

    pub(super) fn inspect(&self) -> Result<()> {
        ensure!(self.exists(), Issue::Missing);
        ensure!(self.data.starts_with(MAGIC), Issue::Unreadable);
        let version = *self.data.get(MAGIC.len()).context(Issue::Unreadable)?;
        ensure!(version <= VERSION, Issue::Newer);
        ensure!(
            version == VERSION && self.data.len() >= HEADER + 28,
            Issue::Unreadable
        );
        Ok(())
    }

    pub(super) fn open(&self, passphrase: &str, cache: &mut Option<Key>) -> Result<Document> {
        self.inspect()?;
        let (header, rest) = self.data.split_at(HEADER);
        let salt = header[HEADER - SALT..].try_into()?;
        let (nonce, ciphertext) = rest.split_at(12);
        let cached = cache
            .as_ref()
            .filter(|key| key.salt == salt && key.passphrase.as_str() == passphrase);
        let fresh = cached.is_none().then(|| Key::derive(passphrase, salt));
        let key = cached.or(fresh.as_ref()).context(Issue::Failed)?;
        let plain = Zeroizing::new(
            key.cipher()
                .decrypt(
                    Nonce::from_slice(nonce),
                    Payload {
                        msg: ciphertext,
                        aad: header,
                    },
                )
                .map_err(|_| Issue::Locked)?,
        );
        let document = serde_json::from_slice(&plain).context(Issue::Unreadable)?;
        if fresh.is_some() {
            *cache = fresh;
        }
        Ok(document)
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Marker {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
}

#[derive(Clone)]
pub(super) struct Folder {
    path: PathBuf,
    icloud: bool,
}

fn regular_file(path: PathBuf, options: &mut OpenOptions) -> Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).context(Issue::Unavailable)?;
    ensure!(file.metadata()?.is_file(), Issue::Unavailable);
    Ok(file)
}

impl Folder {
    pub(super) fn select(directory: &str, default: Option<&Path>) -> Result<Self> {
        let path = if directory.is_empty() {
            default.context(Issue::ChooseFolder)?.to_owned()
        } else {
            PathBuf::from(directory)
        };
        ensure!(path.is_absolute(), Issue::ChooseFolder);
        let icloud = Some(path.as_path()) == default;
        Ok(Self { path, icloud })
    }

    fn ready(&self, create: bool) -> Result<bool> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.is_dir() => Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound && self.icloud => {
                // Never manufacture an iCloud Drive tree on a Mac with the
                // provider disabled. Only our own child folder may be created.
                ensure!(
                    self.path.parent().is_some_and(Path::is_dir),
                    Issue::Unavailable
                );
                if create {
                    fs::create_dir(&self.path).context(Issue::Unavailable)?;
                }
                Ok(create)
            }
            _ => Err(Issue::Unavailable.into()),
        }
    }

    pub(super) fn marker(&self) -> Result<Option<Marker>> {
        if !self.ready(false)? {
            return Ok(None);
        }
        match fs::symlink_metadata(self.path.join(FILE)) {
            Ok(meta) => {
                ensure!(meta.is_file(), Issue::Unavailable);
                ensure!(meta.len() <= LIMIT as u64, Issue::TooLarge);
                Ok(Some(Marker {
                    size: meta.len(),
                    modified: meta.modified().context(Issue::Unavailable)?,
                    #[cfg(unix)]
                    identity: {
                        use std::os::unix::fs::MetadataExt;
                        (meta.dev(), meta.ino())
                    },
                }))
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                // Older iCloud Drive clients expose an evicted file as a
                // hidden placeholder. Creating a new file could replace it.
                ensure!(
                    !self
                        .path
                        .join(format!(".{FILE}.icloud"))
                        .try_exists()
                        .context(Issue::Unavailable)?,
                    Issue::Unavailable
                );
                Ok(None)
            }
            _ => Err(Issue::Unavailable.into()),
        }
    }

    pub(super) fn read(&self) -> Result<Remote> {
        let marker = self.marker()?;
        if !self.icloud {
            self.check_conflicts()?;
        }
        if marker.is_none() {
            return Ok(Remote::absent());
        }
        let mut data = Vec::new();
        regular_file(self.path.join(FILE), OpenOptions::new().read(true))?
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut data)
            .context(Issue::Unavailable)?;
        ensure!(data.len() <= LIMIT, Issue::TooLarge);
        Ok(Remote {
            revision: digest(&data),
            data,
        })
    }

    fn check_conflicts(&self) -> Result<()> {
        // Providers use several names for divergent copies. Never read or
        // merge another file without the user's consent, even if it looks
        // like our format. Pause writes until the copies have been reviewed.
        for entry in fs::read_dir(&self.path).context(Issue::Unavailable)? {
            let name = entry.context(Issue::Unavailable)?.file_name();
            let name = name.to_string_lossy().to_ascii_lowercase();
            let Some(extra) = name.strip_prefix("tamiox") else {
                continue;
            };
            let possible_copy = extra != ".sync"
                && (extra.ends_with(".sync") && extra.starts_with([' ', '(', '-', '_', '.'])
                    || extra.starts_with(".sync (")
                    || extra.starts_with(".sync.sync-conflict"));
            ensure!(!possible_copy, Issue::Conflict);
        }
        Ok(())
    }

    pub(super) fn stage(&self, bytes: &[u8]) -> Result<TempPath> {
        self.ready(true)?;
        let mut file = Builder::new()
            .prefix(".TamioX.sync.")
            .suffix(".tmp")
            .tempfile_in(&self.path)
            .context(Issue::Unavailable)?;
        file.write_all(bytes).context(Issue::Unavailable)?;
        file.as_file().sync_all().context(Issue::Unavailable)?;
        Ok(file.into_temp_path())
    }

    // A stable lock file protects separate local processes across renames.
    // Cloud providers don't share locks, so also recheck the complete
    // ciphertext before publishing, including same-size file replacements.
    pub(super) fn prepare_publish(
        &self,
        expected: &str,
        change: Change,
    ) -> Result<impl FnOnce() -> Result<()> + '_> {
        ensure!(self.ready(false)?, Issue::Unavailable);
        let lock_path = self.path.join(".TamioX.sync.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(meta) => ensure!(meta.is_file(), Issue::Unavailable),
            Err(err) if err.kind() == ErrorKind::NotFound => (),
            _ => return Err(Issue::Unavailable.into()),
        }
        let lock = regular_file(
            lock_path,
            OpenOptions::new().write(true).create(true).truncate(false),
        )?;
        lock.try_lock().context(Issue::Changed)?;
        let marker = self.marker()?;
        ensure!(self.read()?.revision == expected, Issue::Changed);
        let target = self.path.join(FILE);
        Ok(move || {
            // This closure runs inside the vault's compare-and-swap. Avoid
            // another potentially slow provider download under that lock.
            let _lock = lock;
            ensure!(self.marker()? == marker, Issue::Changed);
            match change {
                Change::Replace(staged) if marker.is_none() => {
                    staged.persist_noclobber(target).context(Issue::Changed)?;
                }
                Change::Replace(staged) => staged.persist(target).context(Issue::Unavailable)?,
                Change::Delete => fs::remove_file(target).context(Issue::Unavailable)?,
                Change::Check => (),
            }
            Ok(())
        })
    }
}

pub(super) enum Change {
    Replace(TempPath),
    Delete,
    Check,
}
