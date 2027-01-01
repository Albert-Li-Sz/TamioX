//! Private key material stays in the backend. Only public key metadata crosses IPC.
use crate::{
    blocking, snapshot, store,
    store::{Auth, Catalog, Credential, Identity, Vault},
    Reply,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use openssl::{
    bn::BigNumContext,
    ec::PointConversionForm,
    nid::Nid,
    pkey::{Id, PKey},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use ssh_key::{getrandom::SysRng, rand_core::UnwrapErr};
use ssh_key::{
    public::{EcdsaPublicKey, Ed25519PublicKey, KeyData, RsaPublicKey},
    Algorithm, Kdf, LineEnding, Mpint, PrivateKey, PublicKey,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
    sync::{mpsc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use zeroize::Zeroizing;

const PUBLIC_LIMIT: usize = 64 * 1024;
const INVALID_PUBLIC: &str = "Choose a single OpenSSH public key";
const INVALID_PRIVATE: &str = "Check the private key format and passphrase";
const DRAFT_PREFIX: &str = "tamiox-key-draft:";
const DRAFT_LIFETIME: Duration = Duration::from_secs(30 * 60);
const EXPIRED_DRAFT: &str =
    "This private key draft expired. Select the file or generate a new key.";

// An editor may inspect the same draft before saving and repeat verification
// after fingerprint confirmation. Neither operation needs the private bytes in JS.
struct KeyDraft {
    expires: Instant,
    secret: Credential,
    generated: bool,
}

static DRAFTS: Mutex<BTreeMap<String, KeyDraft>> = Mutex::new(BTreeMap::new());

#[derive(Serialize)]
pub(crate) struct DraftPreview {
    handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    info: Option<KeyInfo>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyInfo {
    public_key: String,
    fingerprint: String,
    algorithm: String,
    comment: String,
}

pub(crate) fn fingerprint(blob: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(blob)))
}

fn check_comment(comment: &str) -> bool {
    !comment.chars().any(char::is_control)
        && !comment.contains(['\u{2028}', '\u{2029}'])
        && !comment.contains("-----BEGIN ")
        && !comment.contains("PRIVATE KEY-----")
}

fn public_line(key: &PublicKey) -> Result<String> {
    // An extra line in a comment could install another key when copied to authorized_keys.
    ensure!(
        !key.key_data().is_other()
            && check_comment(
                key.comment()
                    .as_str()
                    .map_err(|_| anyhow!(INVALID_PUBLIC))?
            ),
        INVALID_PUBLIC
    );
    let line = key.to_openssh().map_err(|_| anyhow!(INVALID_PUBLIC))?;
    ensure!(line.len() <= PUBLIC_LIMIT, INVALID_PUBLIC);
    Ok(line)
}

fn parse_public(input: &str) -> Result<PublicKey> {
    ensure!(input.len() <= PUBLIC_LIMIT, INVALID_PUBLIC);
    PublicKey::from_openssh(input.trim()).map_err(|_| anyhow!(INVALID_PUBLIC))
}

pub(crate) fn validate_public_key(supplied: &str) -> Result<String> {
    public_line(&parse_public(supplied)?)
}

pub(crate) fn reject_public_input(input: &str) -> Result<()> {
    ensure!(
        !input.starts_with("-----BEGIN PUBLIC KEY-----")
            && !input.starts_with("-----BEGIN RSA PUBLIC KEY-----")
            && !input.starts_with("---- BEGIN SSH2 PUBLIC KEY ----")
            && !["ssh-", "ecdsa-", "sk-"]
                .into_iter()
                .any(|prefix| input.starts_with(prefix)),
        "This is a public key. Paste the private key instead."
    );
    Ok(())
}

// Catalog reads must not prompt, contact an agent, unlock a private key or
// expose a private-file comment. OpenSSH includes its public key in the
// unencrypted header, including when the private section is encrypted.
fn private_algorithm(secret: &Credential) -> Option<String> {
    let text = secret.value.trim();
    if text.len() > 1024 * 1024 {
        return None;
    }
    if text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let key = PrivateKey::from_openssh(text).ok()?;
        return public_algorithm(key.public_key());
    }
    if text.starts_with("-----BEGIN ENCRYPTED PRIVATE KEY-----") {
        return None;
    }
    if text.contains("Proc-Type: 4,ENCRYPTED") {
        return match text.lines().next()? {
            "-----BEGIN RSA PRIVATE KEY-----" => Some("ssh-rsa".into()),
            "-----BEGIN DSA PRIVATE KEY-----" => Some("ssh-dss".into()),
            // The curve is inside the encrypted section.
            "-----BEGIN EC PRIVATE KEY-----" => Some("ecdsa".into()),
            _ => None,
        };
    }
    if !matches!(
        text.lines().next()?,
        "-----BEGIN PRIVATE KEY-----"
            | "-----BEGIN RSA PRIVATE KEY-----"
            | "-----BEGIN EC PRIVATE KEY-----"
            | "-----BEGIN DSA PRIVATE KEY-----"
    ) || text.contains("ENCRYPTED")
    {
        return None;
    }
    let key = PKey::private_key_from_pem_callback(text.as_bytes(), |_| {
        Err(openssl::error::ErrorStack::get())
    })
    .ok()?;
    match key.id() {
        Id::ED25519 => Some("ssh-ed25519".into()),
        Id::RSA => Some("ssh-rsa".into()),
        Id::DSA => Some("ssh-dss".into()),
        Id::EC => match key.ec_key().ok()?.group().curve_name()? {
            Nid::X9_62_PRIME256V1 => Some("ecdsa-sha2-nistp256".into()),
            Nid::SECP384R1 => Some("ecdsa-sha2-nistp384".into()),
            Nid::SECP521R1 => Some("ecdsa-sha2-nistp521".into()),
            _ => None,
        },
        _ => None,
    }
}

fn public_algorithm(key: &PublicKey) -> Option<String> {
    (!key.key_data().is_other()).then(|| key.algorithm().to_string())
}

pub(crate) fn identity_algorithm(vault: &Vault, identity: &Identity) -> Option<String> {
    match identity.auth {
        Auth::Agent | Auth::Key => {
            let public = if identity.public_key.is_empty() && identity.auth == Auth::Agent {
                &identity.agent_key
            } else {
                &identity.public_key
            };
            if let Ok(key) = parse_public(public) {
                return public_algorithm(&key);
            }
            if identity.auth == Auth::Key {
                return private_algorithm(vault.credentials.get(&identity.id)?);
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn key_algorithm(vault: &Vault, id: &str) -> Option<String> {
    if let Some(i) = vault.catalog.identities.iter().find(|i| i.id == id) {
        return identity_algorithm(vault, i);
    }
    let host = vault.host(id).ok()?;
    match host.auth {
        Auth::Key => private_algorithm(vault.credentials.get(id)?),
        Auth::Agent => public_algorithm(&parse_public(&host.agent_key).ok()?),
        _ => None,
    }
}

impl KeyInfo {
    fn from_public(key: &PublicKey) -> Result<Self> {
        Ok(Self {
            public_key: public_line(key)?,
            fingerprint: fingerprint(&key.to_bytes()?),
            algorithm: key.algorithm().to_string(),
            comment: key.comment().as_str()?.to_owned(),
        })
    }
}

pub(crate) fn generate_ed25519(passphrase: String) -> Result<(Credential, String)> {
    // Credential zeroizes the passphrase and the serialized key on every exit path.
    let mut secret = Credential {
        value: String::new(),
        passphrase,
    };
    ensure!(!secret.passphrase.contains('\0'), INVALID_PRIVATE);
    let key = PrivateKey::random(&mut UnwrapErr(SysRng), Algorithm::Ed25519)?;
    let public = public_line(key.public_key())?;
    let key = if secret.passphrase.is_empty() {
        key
    } else {
        key.encrypt(&mut SysRng, secret.passphrase.as_bytes())?
    };
    secret.value = std::mem::take(&mut *key.to_openssh(LineEnding::LF)?);
    Ok((secret, public))
}

fn create_draft(path: Option<String>, comment: &str, home: &Path) -> Result<DraftPreview> {
    let (secret, info) = if let Some(path) = path {
        let mut secret = Credential::default();
        secret.read_key_file(Path::new(&path), home)?;
        (secret, None)
    } else {
        ensure!(
            comment.len() <= PUBLIC_LIMIT && check_comment(comment),
            INVALID_PUBLIC
        );
        let (secret, public) = generate_ed25519(String::new())?;
        let mut key = parse_public(&public)?;
        key.set_comment(comment.trim());
        (secret, Some(KeyInfo::from_public(&key)?))
    };
    let handle = format!("{DRAFT_PREFIX}{}", uuid::Uuid::new_v4());
    let mut drafts = DRAFTS.lock().map_err(|_| anyhow!(EXPIRED_DRAFT))?;
    let now = Instant::now();
    drafts.retain(|_, draft| draft.expires > now);
    ensure!(
        drafts.len() < 16,
        "Too many private key drafts. Close another editor and try again."
    );
    drafts.insert(
        handle.clone(),
        KeyDraft {
            expires: now + DRAFT_LIFETIME,
            secret,
            generated: info.is_some(),
        },
    );
    Ok(DraftPreview { handle, info })
}

fn remove_draft(handle: &str) {
    if let Ok(mut drafts) = DRAFTS.lock() {
        drafts.remove(handle);
    }
}

#[tauri::command]
pub(crate) async fn ssh_key_directory(app: AppHandle) -> Reply<Option<String>> {
    blocking(move || {
        let dir = app.path().home_dir()?.join(".ssh");
        if dir.is_dir() {
            Ok(dir.to_str().map(str::to_owned))
        } else {
            Ok(None)
        }
    })
    .await
}

#[tauri::command]
pub(crate) async fn draft_private_key(
    app: AppHandle,
    path: Option<String>,
    comment: Option<String>,
) -> Reply<DraftPreview> {
    let draft = blocking(move || {
        create_draft(
            path,
            comment.as_deref().unwrap_or_default(),
            &app.path().home_dir()?,
        )
    })
    .await?;
    let handle = draft.handle.clone();
    // Closing the editor normally discards the draft immediately. Expire
    // abandoned drafts even when the WebView is reloaded or stops responding.
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(DRAFT_LIFETIME).await;
        remove_draft(&handle);
    });
    Ok(draft)
}

#[tauri::command]
pub(crate) fn discard_private_key(handle: String) {
    remove_draft(&handle);
}

pub(crate) fn resolve_draft(secret: &mut Credential) -> Result<bool> {
    let handle = secret.value.trim();
    if !handle.starts_with(DRAFT_PREFIX) {
        return Ok(false);
    }
    let (mut draft, generated) = {
        let drafts = DRAFTS.lock().map_err(|_| anyhow!(EXPIRED_DRAFT))?;
        let draft = drafts
            .get(handle)
            .filter(|d| d.expires > Instant::now())
            .context(EXPIRED_DRAFT)?;
        (draft.secret.clone(), draft.generated)
    };
    ensure!(!secret.passphrase.contains('\0'), INVALID_PRIVATE);
    secret.value = if generated && !secret.passphrase.is_empty() {
        let key = PrivateKey::from_openssh(&draft.value)?;
        let encrypted = key.encrypt(&mut SysRng, secret.passphrase.as_bytes())?;
        std::mem::take(&mut *encrypted.to_openssh(LineEnding::LF)?)
    } else {
        std::mem::take(&mut draft.value)
    };
    Ok(true)
}

fn pem_public(secret: &Credential) -> Result<PublicKey> {
    // Always provide a callback, even for an empty passphrase, so OpenSSL never
    // tries to prompt on the terminal or read from an MCP client's stdin.
    let key = PKey::private_key_from_pem_callback(secret.value.as_bytes(), |buf| {
        let phrase = secret.passphrase.as_bytes();
        let dst = buf
            .get_mut(..phrase.len())
            .ok_or_else(openssl::error::ErrorStack::get)?;
        dst.copy_from_slice(phrase);
        Ok(phrase.len())
    })?;
    let data = match key.id() {
        Id::ED25519 => KeyData::Ed25519(Ed25519PublicKey::try_from(
            key.raw_public_key()?.as_slice(),
        )?),
        Id::RSA => {
            let rsa = key.rsa()?;
            ensure!(rsa.check_key()?, INVALID_PRIVATE);
            KeyData::Rsa(RsaPublicKey::new(
                Mpint::from_bytes(&rsa.e().to_vec())?,
                Mpint::from_bytes(&rsa.n().to_vec())?,
            )?)
        }
        Id::EC => {
            let ec = key.ec_key()?;
            ec.check_key()?;
            ensure!(
                matches!(
                    ec.group().curve_name(),
                    Some(Nid::X9_62_PRIME256V1 | Nid::SECP384R1 | Nid::SECP521R1)
                ),
                INVALID_PRIVATE
            );
            let mut ctx = BigNumContext::new()?;
            let point = ec.public_key().to_bytes(
                ec.group(),
                PointConversionForm::UNCOMPRESSED,
                &mut ctx,
            )?;
            KeyData::Ecdsa(EcdsaPublicKey::from_sec1_bytes(&point)?)
        }
        _ => bail!(INVALID_PRIVATE),
    };
    Ok(PublicKey::new(data, ""))
}

fn derive_public(secret: &Credential) -> Result<PublicKey> {
    let input = secret.value.trim();
    ensure!(
        input.starts_with("-----BEGIN ")
            && secret.value.len() <= 1024 * 1024
            && !secret.value.contains('\0')
            && !secret.passphrase.contains('\0'),
        INVALID_PRIVATE
    );
    if !input.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        return pem_public(secret).map_err(|_| anyhow!(INVALID_PRIVATE));
    }
    let key = PrivateKey::from_openssh(input).map_err(|_| anyhow!(INVALID_PRIVATE))?;
    let key = if key.is_encrypted() {
        // The rounds field comes from a file. Bound it before starting expensive work.
        ensure!(
            matches!(
                key.kdf(),
                Kdf::Bcrypt {
                    rounds: 1..=4096,
                    ..
                }
            ),
            INVALID_PRIVATE
        );
        key.decrypt(secret.passphrase.as_bytes())
            .map_err(|_| anyhow!(INVALID_PRIVATE))?
    } else {
        key
    };
    // A private file's comment is arbitrary text. Only copy comments explicitly
    // supplied as part of a public key into the catalog.
    Ok(PublicKey::new(key.public_key().key_data().clone(), ""))
}

fn matched_public(secret: &Credential, supplied: &str) -> Result<PublicKey> {
    let derived = derive_public(secret)?;
    if supplied.trim().is_empty() {
        return Ok(derived);
    }
    let supplied = parse_public(supplied)?;
    ensure!(
        supplied.key_data() == derived.key_data(),
        "The public key does not match the private key"
    );
    Ok(supplied)
}

pub(crate) fn identity_public_key(secret: &Credential, supplied: &str) -> Result<String> {
    public_line(&matched_public(secret, supplied)?)
}

fn save_generated(
    vault: &mut Vault,
    mut identity: Identity,
    (secret, public): (Credential, String),
    replace: bool,
    trust_proxy: bool,
) -> Result<()> {
    ensure!(identity.auth == Auth::Key, "Choose SSH key authentication");
    let exists = vault
        .catalog
        .identities
        .iter()
        .any(|item| item.id == identity.id);
    ensure!(
        exists == replace,
        "Check the identity before replacing its key"
    );
    identity.public_key = public;
    identity.agent_socket.clear();
    identity.agent_key.clear();
    vault.edit_generated(identity, secret, trust_proxy)
}

#[tauri::command]
pub(crate) async fn generate_identity(
    app: AppHandle,
    identity: Identity,
    passphrase: String,
    replace: Option<bool>,
    trust_proxy: Option<bool>,
) -> Reply<Catalog> {
    blocking(move || {
        // Perform key generation outside the database transaction.
        let pair = generate_ed25519(passphrase)?;
        let catalog = store(&app)?.update(|vault| {
            save_generated(
                vault,
                identity,
                pair,
                replace.unwrap_or(false),
                trust_proxy.unwrap_or(false),
            )
        })?;
        crate::reconcile_connections(&app, &catalog);
        Ok(catalog)
    })
    .await
}

fn saved_public(
    vault: &Vault,
    identity_id: Option<&str>,
    host_id: Option<&str>,
    mut correction: Option<Credential>,
) -> Result<KeyInfo> {
    let (id, public) = match (identity_id, host_id) {
        (Some(id), None) => {
            let identity = vault
                .catalog
                .identities
                .iter()
                .find(|i| i.id == id && i.auth == Auth::Key)
                .context("Choose a saved SSH key")?;
            (id, identity.public_key.as_str())
        }
        (None, Some(id)) => {
            ensure!(vault.host(id)?.auth == Auth::Key, "Choose a saved SSH key");
            (id, "")
        }
        _ => bail!("Choose one private key"),
    };
    let saved = vault
        .credentials
        .get(id)
        .context("Choose a saved SSH key")?;
    if let Some(key) = &mut correction {
        ensure!(key.value.is_empty(), "Choose one private key");
        key.use_saved_key(Some(saved))?;
    }
    let secret = correction.as_ref().unwrap_or(saved);
    KeyInfo::from_public(&matched_public(secret, public)?)
}

#[tauri::command]
pub(crate) async fn inspect_private_key(
    app: AppHandle,
    secret: Option<Credential>,
    identity_id: Option<String>,
    host_id: Option<String>,
) -> Reply<KeyInfo> {
    blocking(move || {
        if identity_id.is_some() || host_id.is_some() {
            return saved_public(
                snapshot(&app)?.as_ref(),
                identity_id.as_deref(),
                host_id.as_deref(),
                secret,
            );
        }
        // Only an explicit manual input may refer to a path on this machine.
        let mut secret = secret.context("Choose one private key")?;
        secret.import_key(&app.path().home_dir()?)?;
        KeyInfo::from_public(&derive_public(&secret)?)
    })
    .await
}

fn read_public(path: &Path) -> Result<KeyInfo> {
    ensure!(path.is_absolute() && path.is_file(), INVALID_PUBLIC);
    // A user may accidentally select the private half of a pair.
    let mut input = Zeroizing::new(String::new());
    File::open(path)?
        .take(PUBLIC_LIMIT as u64 + 1)
        .read_to_string(&mut input)?;
    KeyInfo::from_public(&parse_public(&input)?)
}

#[tauri::command]
pub(crate) async fn load_public_key(app: AppHandle, path: String) -> Reply<KeyInfo> {
    blocking(move || {
        let path = Path::new(&path);
        if let Ok(relative) = path.strip_prefix("~") {
            return read_public(&app.path().home_dir()?.join(relative));
        }
        read_public(path)
    })
    .await
}

fn agent_keys(socket: &str) -> Result<Vec<KeyInfo>> {
    let session = ssh2::Session::new()?;
    let mut agent = crate::ssh::connect_agent(&session, socket)?;
    agent
        .list_identities()
        .context("Cannot list SSH agent keys")?;
    let mut keys = Vec::new();
    let identities = agent.identities()?;
    for id in &identities {
        // Some agents also carry certificates or proprietary key types.
        let Ok(mut key) = PublicKey::from_bytes(id.blob()) else {
            continue;
        };
        if check_comment(id.comment()) && id.comment().len() <= 1024 {
            key.set_comment(id.comment());
        }
        if let Ok(info) = KeyInfo::from_public(&key) {
            keys.push(info);
        }
    }
    ensure!(
        identities.is_empty() || !keys.is_empty(),
        "No supported SSH agent keys"
    );
    Ok(keys)
}

fn timed_agent_keys(socket: String, timeout: Duration) -> Result<Vec<KeyInfo>> {
    // libssh2's SSH session timeout does not apply to its local agent socket.
    // Avoid accumulating threads if someone retries an unresponsive agent.
    static PENDING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let (send, receive) = mpsc::channel();
    thread::Builder::new()
        .name("ssh-agent-list".into())
        .spawn(move || {
            let query = || {
                {
                    let mut active = PENDING
                        .lock()
                        .map_err(|_| anyhow!("SSH agent unavailable"))?;
                    ensure!(
                        active.len() < 4 && active.insert(socket.clone()),
                        "An SSH agent request is already in progress"
                    );
                }
                let result = agent_keys(&socket);
                if let Ok(mut active) = PENDING.lock() {
                    active.remove(&socket);
                }
                result
            };
            let _ = send.send(query());
        })?;
    receive
        .recv_timeout(timeout)
        .map_err(|_| anyhow!("SSH agent did not respond in time"))?
}

#[tauri::command]
pub(crate) async fn list_agent_keys(socket: String) -> Reply<Vec<KeyInfo>> {
    blocking(move || timed_agent_keys(socket, Duration::from_secs(5))).await
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
