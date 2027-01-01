// Distribution builds pin an Ed25519 key at compile time. A missing signature
// must never downgrade those builds to trusting GitHub's digest alone.
use crate::{blocking, Reply};
use anyhow::{anyhow, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use openssl::{
    pkey::{Id, PKey},
    sign::Verifier,
};
use reqwest::{blocking::Client, redirect::Policy, StatusCode, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};
use tauri::{ipc::Channel, AppHandle, Manager};

const LATEST: &str = "https://api.github.com/repos/Albert-Li-Sz/TamioX/releases/latest";
const CHANNELS: &str = "https://api.github.com/repos/Albert-Li-Sz/TamioX/releases?per_page=30";
const ASSETS: &str = "https://github.com/Albert-Li-Sz/TamioX/releases/download";
const MAX_METADATA: u64 = 2 * 1024 * 1024;
const MAX_CHECKSUMS: u64 = 128 * 1024;
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const UPDATE_KEY: Option<&str> = option_env!("TAMIOX_UPDATE_PUBLIC_KEY");
const SIGNATURE: &str = "The update signature is missing or invalid.";
#[cfg(target_os = "macos")]
const INSTALL: &str =
    "Could not install this update. Check the Applications folder permissions and try again.";
const PREPARE: &str =
    "Could not prepare this update for installation. Check your permissions and try again.";
const MANUAL: &str = "This package cannot be installed automatically. Open the verified download to install it manually.";
const BUSY: &str = "An update operation is already in progress.";
const IDENTIFIER: &str = "com.albertli.tamiox";

const NETWORK: &str =
    "Could not fetch the update from GitHub. Check your connection and try again.";
const INVALID: &str = "The GitHub release metadata is invalid.";
const NO_HASH: &str = "GitHub did not provide a valid SHA-256 checksum for this package.";
const CORRUPT: &str = "The package failed verification. Download it again before opening it.";
const STALE: &str = "Check for updates again before downloading or opening this package.";
const STORAGE: &str = "Could not save the update. Check your storage space and folder permissions.";
#[cfg(any(target_os = "macos", windows))]
const ORIGIN: &str = "Could not mark this file as downloaded from the Internet.";
const CANCELLED: &str = "Download cancelled.";

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Msi,
    Dmg,
    #[serde(rename = "tar.gz")]
    MacArchive,
    Deb,
    AppImage,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Package {
    name: String,
    format: Format,
    size: u64,
    sha256: String,
    ready: bool,
    can_install: bool,
}

// Retain the exact signed bytes in native memory so an offline installation
// can verify the publisher again, even after the original process has quit.
#[derive(Clone, Serialize, Deserialize)]
struct SignedManifest {
    contents: String,
    json: bool,
    signature: Vec<u8>,
}

#[derive(Deserialize)]
struct ReleaseFiles {
    id: String,
    version: String,
    files: Vec<ReleaseFile>,
}

#[derive(Deserialize)]
struct ReleaseFile {
    name: String,
    size: u64,
    sha256: String,
}

impl SignedManifest {
    fn expected_hash(&self, name: &str, size: u64, format: Format) -> Result<String> {
        if !self.json {
            ensure!(format != Format::MacArchive, SIGNATURE);
            return checksum_for(&self.contents, name);
        }
        let release: ReleaseFiles =
            serde_json::from_str(&self.contents).map_err(|_| anyhow!(INVALID))?;
        let version = Version::parse(&release.version).map_err(|_| anyhow!(INVALID))?;
        ensure!(
            release.id == IDENTIFIER && name.starts_with(&format!("TamioX_{version}_")),
            INVALID
        );
        let mut entries = release.files.iter().filter(|f| f.name == name);
        let entry = entries.next().ok_or_else(|| anyhow!(INVALID))?;
        ensure!(entries.next().is_none() && entry.size == size, INVALID);
        checksum(&entry.sha256)
    }

    fn verify(&self, key: &str, item: &Package) -> Result<()> {
        ensure!(self.contents.len() <= MAX_CHECKSUMS as usize, SIGNATURE);
        verify_signature(key, self.contents.as_bytes(), &self.signature)?;
        ensure!(
            self.expected_hash(&item.name, item.size, item.format)? == item.sha256,
            CORRUPT
        );
        Ok(())
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    version: String,
    notes: String,
    notes_truncated: bool,
    packages: Vec<Package>,
    signed: bool,
    #[serde(skip)]
    manifest: Option<SignedManifest>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum InstallState {
    Installed,
    Cancelled,
    Failed,
    Unknown,
    RestartFailed,
    RolledBack,
    RebootRequired,
}

#[derive(Debug, Serialize, Deserialize)]
struct InstallOutcome {
    version: String,
    state: InstallState,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    current: String,
    automatic: bool,
    release: Option<Update>,
    can_install: bool,
    outcome: Option<InstallOutcome>,
}

// A webview may select an offered file by name. Native metadata determines
// its URL, verified checksum and local path, even for a remembered update.
#[derive(Default)]
pub struct UpdateCenter {
    release: Mutex<Option<Update>>,
    cancellation: AtomicUsize,
    prepared: Mutex<Option<handoff::Prepared>>,
}

impl UpdateCenter {
    fn lock(&self) -> Result<MutexGuard<'_, Option<Update>>> {
        let guard = self.release.try_lock().map_err(|_| anyhow!(BUSY))?;
        ensure!(
            self.prepared.lock().map_err(|_| anyhow!(BUSY))?.is_none(),
            BUSY
        );
        Ok(guard)
    }
}

fn allowed_redirect(previous: &[Url], next: &Url) -> bool {
    // The metadata endpoint must respond directly. Only downloads may cross
    // over to GitHub's signed, short-lived asset storage URLs.
    previous.len() <= 3
        && previous.first().is_some_and(|url| {
            url.as_str()
                .strip_prefix(ASSETS)
                .is_some_and(|tail| tail.starts_with('/'))
        })
        && next.scheme() == "https"
        && next.username().is_empty()
        && next.password().is_none()
        && next.port().is_none()
        && matches!(
            next.host_str(),
            Some(
                "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            )
        )
}

fn client() -> Result<Client> {
    Client::builder()
        .user_agent(concat!("TamioX/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .referer(false)
        .redirect(Policy::custom(|attempt| {
            if allowed_redirect(attempt.previous(), attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| anyhow!(NETWORK))
}

fn fetch(client: &Client, url: &str, limit: u64) -> Result<Vec<u8>> {
    // Never surface a redirected URL to the UI. It may contain a temporary
    // credential, even for a public asset.
    let response = client.get(url).send().map_err(|_| anyhow!(NETWORK))?;
    ensure!(response.status() == StatusCode::OK, NETWORK);
    let mut body = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut body)
        .map_err(|_| anyhow!(NETWORK))?;
    ensure!(body.len() as u64 <= limit, INVALID);
    Ok(body)
}

fn packages(os: &str, arch: &str, appimage: bool) -> Vec<(Format, &'static str)> {
    use Format::*;
    match (os, arch) {
        ("windows", "x86_64") => vec![(Msi, "x64_en-US.msi")],
        ("windows", "aarch64") => vec![(Msi, "arm64_en-US.msi")],
        ("macos", "aarch64") => vec![(MacArchive, "aarch64.tar.gz"), (Dmg, "aarch64.dmg")],
        ("macos", "x86_64") => vec![(MacArchive, "x64.tar.gz"), (Dmg, "x64.dmg")],
        ("linux", "x86_64" | "aarch64") => {
            let mut choices = if arch == "x86_64" {
                vec![(Deb, "amd64.deb"), (AppImage, "amd64.AppImage")]
            } else {
                vec![(Deb, "arm64.deb"), (AppImage, "aarch64.AppImage")]
            };
            if appimage {
                choices.reverse();
            }
            choices
        }
        _ => vec![],
    }
}

fn asset<'a>(release: &'a GitHubRelease, name: &str, limit: u64) -> Result<Option<&'a Asset>> {
    let mut matches = release.assets.iter().filter(|a| a.name == name);
    let Some(file) = matches.next() else {
        return Ok(None);
    };
    ensure!(
        matches.next().is_none()
            && file.state == "uploaded"
            && (1..=limit).contains(&file.size)
            && file.browser_download_url == format!("{ASSETS}/{}/{name}", release.tag_name),
        INVALID
    );
    Ok(Some(file))
}

fn checksum(value: &str) -> Result<String> {
    ensure!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        NO_HASH
    );
    Ok(value.to_ascii_lowercase())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut text, "{byte:02x}").expect("writing to a string cannot fail");
    }
    text
}

fn digest(asset: &Asset) -> Result<Option<String>> {
    asset
        .digest
        .as_deref()
        .map(|value| {
            checksum(
                value
                    .strip_prefix("sha256:")
                    .ok_or_else(|| anyhow!(NO_HASH))?,
            )
        })
        .transpose()
}

fn checksum_for(sums: &str, name: &str) -> Result<String> {
    let mut entries = sums.lines().filter_map(|line| {
        let (hash, path) = line.split_once(' ')?;
        matches!(path.as_bytes().first(), Some(b' ' | b'*'))
            .then(|| path[1..].strip_prefix("./").unwrap_or(&path[1..]))
            .filter(|path| *path == name)
            .map(|_| hash)
    });
    let hash = entries.next().ok_or_else(|| anyhow!(NO_HASH))?;
    ensure!(entries.next().is_none(), NO_HASH);
    checksum(hash)
}

fn verify_signature(key: &str, manifest: &[u8], signature: &[u8]) -> Result<()> {
    let der = STANDARD.decode(key).map_err(|_| anyhow!(SIGNATURE))?;
    let public = PKey::public_key_from_der(&der).map_err(|_| anyhow!(SIGNATURE))?;
    ensure!(
        public.id() == Id::ED25519 && signature.len() == 64,
        SIGNATURE
    );
    let mut verifier = Verifier::new_without_digest(&public).map_err(|_| anyhow!(SIGNATURE))?;
    ensure!(
        verifier
            .verify_oneshot(signature, manifest)
            .unwrap_or(false),
        SIGNATURE
    );
    Ok(())
}

fn load_manifest(
    release: &GitHubRelease,
    key: Option<&str>,
    fetch_asset: &mut impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<SignedManifest> {
    // An advertised JSON manifest must verify. Never retry with the legacy
    // manifest on a bad signature, a partial upload or an invalid entry.
    let json = key.is_some()
        && release
            .assets
            .iter()
            .any(|asset| matches!(asset.name.as_str(), "latest.json" | "latest.json.sig"));
    let name = if json { "latest.json" } else { "SHA256SUMS" };
    let manifest = asset(release, name, MAX_CHECKSUMS)?.ok_or_else(|| anyhow!(NO_HASH))?;
    let data = fetch_asset(&manifest.browser_download_url)?;
    ensure!(
        data.len() as u64 == manifest.size && manifest.size <= MAX_CHECKSUMS,
        NO_HASH
    );
    if let Some(hash) = digest(manifest)? {
        ensure!(hex(&Sha256::digest(&data)) == hash, NO_HASH);
    }
    let signature = if let Some(key) = key {
        let signature = asset(release, &format!("{name}.sig"), 64)?
            .filter(|file| file.size == 64)
            .ok_or_else(|| anyhow!(SIGNATURE))?;
        let signature = fetch_asset(&signature.browser_download_url)?;
        verify_signature(key, &data, &signature)?;
        signature
    } else {
        Vec::new()
    };
    Ok(SignedManifest {
        contents: String::from_utf8(data).map_err(|_| anyhow!(INVALID))?,
        signature,
        json,
    })
}

fn release_version(release: &GitHubRelease) -> Option<Version> {
    let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
    // An ordinary numeric tag may be a GitHub prerelease. This lets all
    // platforms, including Windows Installer, test the same release build.
    (!release.draft && version.build.is_empty() && (release.prerelease || version.pre.is_empty()))
        .then_some(version)
}

fn channel_release(data: &[u8], preview: bool) -> Result<GitHubRelease> {
    if !preview {
        let release: GitHubRelease = serde_json::from_slice(data).map_err(|_| anyhow!(INVALID))?;
        ensure!(
            !release.prerelease && release_version(&release).is_some(),
            INVALID
        );
        return Ok(release);
    }
    // GitHub sorts by publication time. Pick the newest semantic version,
    // including stable releases, even if an older patch was published later.
    serde_json::from_slice::<Vec<GitHubRelease>>(data)
        .map_err(|_| anyhow!(INVALID))?
        .into_iter()
        .filter_map(|release| Some((release_version(&release)?, release)))
        .max_by(|a, b| a.0.cmp_precedence(&b.0))
        .map(|(_, r)| r)
        .ok_or_else(|| anyhow!(INVALID))
}

fn select_release(
    release: GitHubRelease,
    current: &Version,
    targets: Vec<(Format, &str)>,
    key: Option<&str>,
    mut fetch_sums: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Option<Update>> {
    let latest = release_version(&release).ok_or_else(|| anyhow!(INVALID))?;
    let version = latest.to_string();
    if !latest.cmp_precedence(current).is_gt() {
        return Ok(None);
    }

    let mut packages = Vec::new();
    let mut manifest = None;
    for (format, suffix) in targets {
        if format == Format::MacArchive && key.is_none() {
            continue;
        }
        let name = format!("TamioX_{version}_{suffix}");
        let Some(file) = asset(&release, &name, MAX_PACKAGE)? else {
            continue;
        };
        let api_hash = digest(file)?;
        let sha256 = if key.is_some() || api_hash.is_none() {
            // Bind the checksum to this exact version and platform. Even a
            // valid API digest cannot override the publisher's manifest.
            if manifest.is_none() {
                manifest = Some(load_manifest(&release, key, &mut fetch_sums)?);
            }
            let hash = manifest
                .as_ref()
                .ok_or_else(|| anyhow!(NO_HASH))?
                .expected_hash(&name, file.size, format)?;
            ensure!(api_hash.is_none_or(|api| api == hash), NO_HASH);
            hash
        } else {
            api_hash.ok_or_else(|| anyhow!(NO_HASH))?
        };
        packages.push(Package {
            name,
            format,
            size: file.size,
            sha256,
            ready: false,
            can_install: false,
        });
    }
    let body = release.body.unwrap_or_default();
    let notes: String = body.chars().take(32_768).collect();
    Ok(Some(Update {
        version: version.to_owned(),
        notes_truncated: notes.len() < body.len(),
        notes,
        signed: key.is_some() && manifest.is_some(),
        manifest: manifest.filter(|_| key.is_some()),
        packages,
    }))
}

fn cache_dir(app: &AppHandle) -> Result<PathBuf> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|_| anyhow!(STORAGE))?
        .join("updates");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(&dir)
        .map_err(|_| anyhow!(STORAGE))?;
    ensure!(private_cache(&dir), STORAGE);
    Ok(dir)
}

fn private_cache(dir: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid takes no arguments and has no failure mode.
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            == 0
    }
}

impl Package {
    fn copy_verified(
        &self,
        mut input: impl Read,
        mut output: impl Write,
        mut progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        let mut hash = Sha256::new();
        let mut buf = [0; 64 * 1024];
        let mut total = 0;
        progress(0)?;
        loop {
            let n = input.read(&mut buf).map_err(|_| anyhow!(NETWORK))?;
            if n == 0 {
                break;
            }
            total += n as u64;
            ensure!(total <= self.size, CORRUPT);
            if total < self.size {
                progress(total)?;
            }
            hash.update(&buf[..n]);
            output.write_all(&buf[..n]).map_err(|_| anyhow!(STORAGE))?;
        }
        ensure!(
            total == self.size && hex(&hash.finalize()) == self.sha256,
            CORRUPT
        );
        progress(total)?;
        Ok(())
    }

    fn open_file(path: &Path) -> Result<File> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            };
            options
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path).map_err(|_| anyhow!(CORRUPT))?;
        let meta = file.metadata().map_err(|_| anyhow!(CORRUPT))?;
        ensure!(meta.is_file(), CORRUPT);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    == 0,
                CORRUPT
            );
        }
        Ok(file)
    }

    fn verified(&self, path: &Path) -> Result<File> {
        let mut file = Self::open_file(path)?;
        ensure!(file.metadata()?.len() == self.size, CORRUPT);
        self.copy_verified(&mut file, io::sink(), |_| Ok(()))
            .map_err(|_| anyhow!(CORRUPT))?;
        Ok(file)
    }

    fn partial(&self, dir: &Path) -> PathBuf {
        dir.join(format!(".partial-{}", self.sha256))
    }

    fn resume(&self, dir: &Path) -> Option<(File, u64)> {
        let file = Self::open_file(&self.partial(dir)).ok()?;
        let offset = file.metadata().ok()?.len();
        (0 < offset && offset < self.size).then_some((file, offset))
    }

    fn response_offset(
        &self,
        status: StatusCode,
        range: Option<&str>,
        length: Option<u64>,
        requested: u64,
    ) -> Result<u64> {
        let offset = match status {
            StatusCode::OK => 0,
            StatusCode::PARTIAL_CONTENT if requested > 0 && requested < self.size => {
                let expected = format!("bytes {requested}-{}/{}", self.size - 1, self.size);
                ensure!(range == Some(&expected), CORRUPT);
                requested
            }
            _ => anyhow::bail!(NETWORK),
        };
        ensure!(length.is_none_or(|n| n == self.size - offset), CORRUPT);
        Ok(offset)
    }

    fn download(
        &self,
        dir: &Path,
        version: &str,
        progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        use reqwest::header::{CONTENT_RANGE, RANGE};
        let client = client()?;
        let url = format!("{ASSETS}/v{version}/{}", self.name);
        let partial = self.resume(dir);
        let mut offset = partial.as_ref().map_or(0, |(_, n)| *n);
        let mut request = client.get(&url);
        if offset > 0 {
            request = request.header(RANGE, format!("bytes={offset}-"));
        }
        let mut response = request.send().map_err(|_| anyhow!(NETWORK))?;
        if offset > 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            offset = 0;
            response = client.get(&url).send().map_err(|_| anyhow!(NETWORK))?;
        }
        let start = self.response_offset(
            response.status(),
            response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            response.content_length(),
            offset,
        )?;
        if let Some((prefix, _)) = partial.filter(|_| start > 0) {
            // Hash the cached prefix and the network suffix in the same pass.
            // Neither partial content nor a server ignoring Range can be trusted.
            self.store(dir, prefix.take(start).chain(response), progress)
        } else {
            self.store(dir, response, progress)
        }
    }

    fn store(
        &self,
        dir: &Path,
        input: impl Read,
        progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        // Keep incomplete files private and extensionless. Publish the final
        // name only after the entire response matches the release.
        let mut staged = tempfile::NamedTempFile::new_in(dir).map_err(|_| anyhow!(STORAGE))?;
        if let Err(error) = self.copy_verified(input, &mut staged, progress) {
            if matches!(error.to_string().as_str(), NETWORK | CANCELLED) {
                if staged
                    .as_file()
                    .metadata()
                    .is_ok_and(|m| m.len() > 0 && m.len() < self.size)
                {
                    let _ = staged.persist(self.partial(dir));
                }
            } else if error.to_string() == CORRUPT {
                let _ = fs::remove_file(self.partial(dir));
            }
            return Err(error);
        }
        mark_download(staged.as_file(), staged.path())?;
        staged.as_file().sync_all().map_err(|_| anyhow!(STORAGE))?;
        staged
            .persist(dir.join(&self.name))
            .map_err(|_| anyhow!(STORAGE))?;
        let _ = fs::remove_file(self.partial(dir));
        Ok(())
    }
}

// A native HTTP client does not set the download markers that a browser adds.
// Preserve Gatekeeper and Windows Internet zone checks on our downloads too.
#[cfg(target_os = "macos")]
fn mark_download(file: &File, _: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    use std::time::{SystemTime, UNIX_EPOCH};
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let value = format!("0081;{time:x};TamioX;{}", uuid::Uuid::new_v4());
    // SAFETY: The file stays open and the attribute name and value live
    // through the call. The value length excludes any trailing NUL.
    let result = unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    ensure!(result == 0, ORIGIN);
    Ok(())
}

#[cfg(windows)]
fn mark_download(_: &File, path: &Path) -> Result<()> {
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n").map_err(|_| anyhow!(ORIGIN))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn mark_download(_: &File, _: &Path) -> Result<()> {
    Ok(())
}

fn package<'a>(release: &'a mut Option<Update>, name: &str) -> Result<(&'a str, &'a mut Package)> {
    let release = release.as_mut().ok_or_else(|| anyhow!(STALE))?;
    let file = release
        .packages
        .iter_mut()
        .find(|item| item.name == name)
        .ok_or_else(|| anyhow!(STALE))?;
    Ok((&release.version, file))
}

fn automatic_updates(app: &AppHandle) -> bool {
    !cfg!(debug_assertions)
        && app.config().identifier == IDENTIFIER
        && !std::env::args_os().any(|arg| arg == "--mcp" || arg == "--mcp-host")
}

fn can_install(app: &AppHandle, format: Format) -> bool {
    if UPDATE_KEY.is_none() || !automatic_updates(app) {
        return false;
    }
    platform::supported(format)
}

#[tauri::command]
pub async fn update_status(app: AppHandle) -> Reply<Status> {
    blocking(move || {
        let center = app.state::<UpdateCenter>();
        let release = {
            let active = center.lock()?;
            if automatic_updates(&app) && UPDATE_KEY.is_some() && active.is_none() {
                if let Ok(cache) = cache_dir(&app) {
                    maintenance::prune(
                        &cache,
                        &app.package_info().version,
                        std::time::SystemTime::now(),
                    );
                }
            }
            active.clone()
        };
        let can_install = packages(std::env::consts::OS, std::env::consts::ARCH, false)
            .iter()
            .any(|(format, _)| can_install(&app, *format));
        let outcome = automatic_updates(&app).then(handoff::take_result).flatten();
        Ok(Status {
            current: app.package_info().version.to_string(),
            automatic: automatic_updates(&app),
            can_install,
            release,
            outcome,
        })
    })
    .await
}

#[tauri::command]
pub async fn check_for_updates(app: AppHandle, preview: Option<bool>) -> Reply<Option<Update>> {
    blocking(move || {
        let center = app.state::<UpdateCenter>();
        let mut active = center.lock()?;
        *active = None;
        let client = client()?;
        let preview = preview.unwrap_or(false);
        let data = fetch(
            &client,
            if preview { CHANNELS } else { LATEST },
            MAX_METADATA,
        )?;
        let release = channel_release(&data, preview)?;
        let targets = packages(
            std::env::consts::OS,
            std::env::consts::ARCH,
            std::env::var_os("APPIMAGE").is_some(),
        );
        let mut latest = select_release(
            release,
            &app.package_info().version,
            targets,
            UPDATE_KEY,
            |url| fetch(&client, url, MAX_CHECKSUMS),
        )?;
        if let Some(update) = latest.as_mut() {
            // Keep the disk image available for a manual installation when
            // the running app cannot safely be exchanged in its own folder.
            update
                .packages
                .retain(|item| item.format != Format::MacArchive || can_install(&app, item.format));
            let dir = cache_dir(&app)?;
            for item in &mut update.packages {
                item.can_install = update.signed && can_install(&app, item.format);
                item.ready = item.verified(&dir.join(&item.name)).is_ok();
            }
        }
        *active = latest.clone();
        Ok(latest)
    })
    .await
}

#[cfg(target_os = "macos")]
#[path = "updates_mac.rs"]
mod platform;

#[cfg(target_os = "macos")]
pub(crate) use platform::confirm_launch;

#[path = "updates_maintenance.rs"]
mod maintenance;

#[path = "updates_handoff.rs"]
mod handoff;
#[cfg(windows)]
#[path = "updates_windows.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "updates_linux.rs"]
mod platform;

pub fn run_helper(identifier: &str) -> bool {
    #[cfg(target_os = "macos")]
    if identifier == IDENTIFIER
        && !cfg!(debug_assertions)
        && UPDATE_KEY.is_some()
        && platform::recovery::bootstrap()
    {
        return true;
    }
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new("--update-helper")) {
        return false;
    }
    if identifier == IDENTIFIER && !cfg!(debug_assertions) && std::env::args_os().len() == 2 {
        if let Some(key) = UPDATE_KEY {
            let _ = handoff::run(key);
        }
    }
    true
}

// An unexpected exit or a reload must not turn a prepared update into consent.
pub fn finish_exit(app: &AppHandle) {
    if app
        .state::<crate::desktop::Desktop>()
        .closing
        .load(Ordering::Acquire)
    {
        let center = app.state::<UpdateCenter>();
        let prepared = center.prepared.lock().ok().and_then(|mut slot| slot.take());
        if let Some(prepared) = prepared {
            prepared.commit();
        }
    }
}

impl Update {
    fn verified_selection(
        &self,
        name: &str,
        expected: Option<&str>,
        key: Option<&str>,
    ) -> Result<&Package> {
        let item = self
            .packages
            .iter()
            .find(|item| item.name == name)
            .ok_or_else(|| anyhow!(STALE))?;
        ensure!(
            item.ready && expected.is_none_or(|hash| hash == item.sha256),
            STALE
        );
        match (&self.manifest, key) {
            (Some(proof), Some(key)) if self.signed => proof.verify(key, item)?,
            (None, None) if !self.signed => (),
            _ => anyhow::bail!(SIGNATURE),
        }
        Ok(item)
    }
}

#[tauri::command]
pub async fn preflight_update(app: AppHandle, name: String, expected: String) -> Reply<()> {
    blocking(move || {
        let center = app.state::<UpdateCenter>();
        let active = center.lock()?;
        let update = active.as_ref().ok_or_else(|| anyhow!(STALE))?;
        let item = update.verified_selection(&name, Some(&expected), UPDATE_KEY)?;
        ensure!(
            update.signed && item.can_install && can_install(&app, item.format),
            MANUAL
        );
        let cache = cache_dir(&app)?;
        maintenance::writable(&cache, 0)?;
        let path = cache.join(&name);
        item.verified(&path)?;
        platform::preflight(item, &path, &update.version)
    })
    .await
}

#[tauri::command]
pub async fn install_update_on_quit(
    app: AppHandle,
    name: String,
    expected: String,
    restart: Option<bool>,
) -> Reply<()> {
    let generation = app
        .state::<UpdateCenter>()
        .cancellation
        .load(Ordering::Acquire);
    blocking(move || {
        let center = app.state::<UpdateCenter>();
        let mut active = center.lock()?;
        let update = active.as_ref().ok_or_else(|| anyhow!(STALE))?;
        let item = update.verified_selection(&name, Some(&expected), UPDATE_KEY)?;
        ensure!(update.signed && can_install(&app, item.format), MANUAL);
        let cache = cache_dir(&app)?;
        let path = cache.join(&item.name);
        if let Err(err) = item.verified(&path) {
            package(&mut active, &name)?.1.ready = false;
            return Err(err);
        }
        ensure!(item.can_install, MANUAL);
        let prepared = handoff::prepare(&cache, update, item, restart.unwrap_or(false))
            .map_err(|_| anyhow!(PREPARE))?;
        let mut slot = center.prepared.lock().map_err(|_| anyhow!(BUSY))?;
        ensure!(
            center.cancellation.load(Ordering::Acquire) == generation,
            CANCELLED
        );
        *slot = Some(prepared);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn download_update(app: AppHandle, name: String, progress: Channel<u64>) -> Reply<()> {
    // Capture the counter before queuing the worker so a quick cancellation
    // cannot be lost while waiting for a blocking thread.
    let generation = app
        .state::<UpdateCenter>()
        .cancellation
        .load(Ordering::Acquire);
    blocking(move || {
        let center = app.state::<UpdateCenter>();
        let cancelled = || center.cancellation.load(Ordering::Acquire) != generation;
        let mut active = center.lock()?;
        let (version, item) = package(&mut active, &name)?;
        ensure!(!cancelled(), CANCELLED);
        let dir = cache_dir(&app)?;
        item.ready = item.verified(&dir.join(&item.name)).is_ok();
        if !item.ready {
            // Resuming still requires space for a new, fully verified file.
            maintenance::writable(&dir, item.size)?;
            let start = Instant::now();
            // The client bounds each stalled read. Limit the whole transfer
            // separately so a slow response cannot hold the updater forever.
            let mut sent = 0;
            let stored = item.download(&dir, version, |total| {
                ensure!(!cancelled(), CANCELLED);
                ensure!(start.elapsed() < Duration::from_secs(15 * 60), NETWORK);
                let percent = total * 100 / item.size;
                if percent > sent {
                    progress.send(total).map_err(|_| anyhow!(CANCELLED))?;
                    sent = percent;
                }
                Ok(())
            });
            ensure!(stored.is_ok() || !cancelled(), CANCELLED);
            stored?;
            item.ready = true;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn cancel_update(app: AppHandle) {
    let center = app.state::<UpdateCenter>();
    center.cancellation.fetch_add(1, Ordering::AcqRel);
    if let Ok(mut slot) = center.prepared.lock() {
        *slot = None;
    };
}

#[tauri::command]
pub async fn open_update(app: AppHandle, name: String, reveal: bool) -> Reply<()> {
    blocking(move || {
        let center = app.state::<UpdateCenter>();
        let mut active = center.lock()?;
        let update = active.as_ref().ok_or_else(|| anyhow!(STALE))?;
        update.verified_selection(&name, None, UPDATE_KEY)?;
        let (_, item) = package(&mut active, &name)?;
        let path = cache_dir(&app)?.join(&item.name);
        item.ready = false;
        let file = item.verified(&path)?;
        mark_download(&file, &path)?;
        item.ready = true;
        // AppImages are programs. Neither package format on Linux should be
        // run by the updater, even if a desktop file association would do so.
        if reveal
            || matches!(
                item.format,
                Format::Deb | Format::AppImage | Format::MacArchive
            )
        {
            tauri_plugin_opener::reveal_item_in_dir(&path)
        } else {
            tauri_plugin_opener::open_path(&path, None::<&str>)
        }
        .map_err(|_| anyhow!("The operating system could not open the downloaded package."))
    })
    .await
}

#[cfg(test)]
#[path = "updates_tests.rs"]
mod tests;
