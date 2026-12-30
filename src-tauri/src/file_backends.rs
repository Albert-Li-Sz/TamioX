//! Cross-platform file backends used by non-SSH hosts.
//!
//! SSH/SFTP keeps its established host-key binding and connection pool in
//! `files.rs`. Other protocols use the remotefs contract here so the desktop
//! can share safe path handling and metadata conversion without bringing
//! protocol-specific credentials into the renderer.

use crate::store::{Credential, FtpSecurity, Host, Protocol};
use anyhow::{bail, Context, Result};
use remotefs::{
    fs::{
        Capabilities, File, FileType, Metadata, ReadOptions, ReadStream, RemoteError,
        RemoteErrorType, SetMetadata, UnixPex, WriteOptions, WriteStream,
    },
    RemoteFs,
};
use std::{
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: u64,
    pub modified: Option<i64>,
    pub mode: Option<u32>,
}

struct NfsFs {
    client: Mutex<nfs::v3::blocking::Client>,
    connected: bool,
}

impl NfsFs {
    fn path(path: &Path) -> Result<String, RemoteError> {
        let value = path.to_string_lossy().replace('\\', "/");
        if !value.starts_with('/') || value.contains("..") {
            return Err(RemoteError::with_message(
                RemoteErrorType::InvalidPath,
                "NFS paths must be absolute and stay within the export",
            ));
        }
        Ok(if value.is_empty() { "/".into() } else { value })
    }

    fn error(error: nfs::Error) -> RemoteError {
        RemoteError::with_source(RemoteErrorType::IoError, error)
    }

    fn time(value: nfs::v3::NfsTime) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + std::time::Duration::new(u64::from(value.seconds), value.nseconds)
    }

    fn metadata(path: &Path, value: nfs::v3::FileAttr) -> File {
        let kind = match value.file_type {
            nfs::v3::FileType::Directory => FileType::Directory,
            nfs::v3::FileType::Symlink => FileType::Symlink,
            _ => FileType::File,
        };
        let mut metadata = Metadata::default()
            .file_type(kind)
            .size(value.size)
            .modified(Self::time(value.mtime))
            .accessed(Self::time(value.atime))
            .created(Self::time(value.ctime))
            .uid(value.uid)
            .gid(value.gid)
            .mode(UnixPex::from(value.mode));
        if kind == FileType::Symlink {
            metadata = metadata.symlink(path);
        }
        File::new(path, metadata)
    }

    fn entry(parent: &Path, value: nfs::v3::DirEntry) -> Result<File, RemoteError> {
        let path = parent.join(&value.name);
        let metadata = value.attributes.ok_or_else(|| {
            RemoteError::with_message(RemoteErrorType::IoError, "NFS omitted directory metadata")
        })?;
        Ok(Self::metadata(&path, metadata))
    }
}

impl RemoteFs for NfsFs {
    fn connect(&mut self) -> remotefs::RemoteResult<()> {
        self.connected = true;
        Ok(())
    }

    fn disconnect(&mut self) -> remotefs::RemoteResult<()> {
        self.connected = false;
        Ok(())
    }

    fn is_connected(&self) -> bool {
        self.connected
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::STREAM_READ
            | Capabilities::STREAM_WRITE
            | Capabilities::RANGE_READ
            | Capabilities::POSIX_MODE
    }

    fn list_dir(&self, path: &Path) -> remotefs::RemoteResult<Vec<File>> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client
            .read_dir(&path)
            .map_err(Self::error)?
            .into_iter()
            .map(|entry| Self::entry(Path::new(&path), entry))
            .collect()
    }

    fn stat(&self, path: &Path) -> remotefs::RemoteResult<File> {
        let path_value = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client
            .metadata(&path_value)
            .map(|metadata| Self::metadata(path, metadata))
            .map_err(Self::error)
    }

    fn exists(&self, path: &Path) -> remotefs::RemoteResult<bool> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client.exists(&path).map_err(Self::error)
    }

    fn set_metadata(&self, _path: &Path, _metadata: &SetMetadata) -> remotefs::RemoteResult<()> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn create_dir(&self, path: &Path, mode: Option<UnixPex>) -> remotefs::RemoteResult<()> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client
            .mkdir(&path, mode.map(u32::from).unwrap_or(0o755))
            .map_err(Self::error)
    }

    fn remove_file(&self, path: &Path) -> remotefs::RemoteResult<()> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client.remove(&path).map_err(Self::error)
    }

    fn remove_dir(&self, path: &Path) -> remotefs::RemoteResult<()> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client.rmdir(&path).map_err(Self::error)
    }

    fn rename(&self, source: &Path, target: &Path) -> remotefs::RemoteResult<()> {
        let source = Self::path(source)?;
        let target = Self::path(target)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client.rename(&source, &target).map_err(Self::error)
    }

    fn copy(&self, _source: &Path, _target: &Path) -> remotefs::RemoteResult<()> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn symlink(&self, _path: &Path, _target: &Path) -> remotefs::RemoteResult<()> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn open(&self, _path: &Path, _opts: &ReadOptions) -> remotefs::RemoteResult<ReadStream> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn create(&self, _path: &Path, _opts: &WriteOptions) -> remotefs::RemoteResult<WriteStream> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn append(&self, _path: &Path, _opts: &WriteOptions) -> remotefs::RemoteResult<WriteStream> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn read_file(
        &self,
        path: &Path,
        _opts: &ReadOptions,
        dest: &mut (dyn Write + Send),
    ) -> remotefs::RemoteResult<u64> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client.read_to_writer(&path, dest).map_err(Self::error)
    }

    fn write_file(
        &self,
        path: &Path,
        _opts: &WriteOptions,
        src: &mut (dyn Read + Send),
    ) -> remotefs::RemoteResult<u64> {
        let path = Self::path(path)?;
        let mut data = Vec::new();
        src.read_to_end(&mut data).map_err(RemoteError::from)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        client.write(&path, &data).map_err(Self::error)?;
        Ok(data.len() as u64)
    }

    fn exec(&self, _cmd: &str) -> remotefs::RemoteResult<remotefs::fs::ExecOutput> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }
}

pub(crate) struct Client {
    fs: Mutex<Box<dyn RemoteFs>>,
    // WebDAV's blocking adapter runs futures on this runtime. Keep it alive
    // for the lifetime of the client instead of leaking a runtime globally.
    runtime: Option<tokio::runtime::Runtime>,
}

pub(crate) type Shared = Arc<Client>;

impl Client {
    fn new(fs: Box<dyn RemoteFs>, runtime: Option<tokio::runtime::Runtime>) -> Shared {
        Arc::new(Self {
            fs: Mutex::new(fs),
            runtime,
        })
    }

    fn with<T>(&self, run: impl FnOnce(&mut dyn RemoteFs) -> Result<T>) -> Result<T> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        run(fs.as_mut())
    }

    pub(crate) fn list(&self, path: &Path) -> Result<Vec<Entry>> {
        self.with(|fs| {
            let mut entries = Vec::new();
            for file in fs.list_dir(path)? {
                entries.push(convert_entry(file));
            }
            Ok(entries)
        })
    }

    pub(crate) fn stat(&self, path: &Path) -> Result<Entry> {
        self.with(|fs| Ok(convert_entry(fs.stat(path)?)))
    }

    #[allow(dead_code)]
    pub(crate) fn exists(&self, path: &Path) -> Result<bool> {
        self.with(|fs| Ok(fs.exists(path)?))
    }

    pub(crate) fn mkdir(&self, path: &Path) -> Result<()> {
        self.with(|fs| Ok(fs.create_dir(path, None)?))
    }

    pub(crate) fn rename(&self, source: &Path, target: &Path) -> Result<()> {
        self.with(|fs| Ok(fs.rename(source, target)?))
    }

    pub(crate) fn remove(&self, path: &Path, dir: bool) -> Result<()> {
        self.with(|fs| {
            if dir {
                fs.remove_dir_all(path)?
            } else {
                fs.remove_file(path)?
            }
            Ok(())
        })
    }

    #[allow(dead_code)]
    pub(crate) fn read(&self, path: &Path, output: &mut Vec<u8>) -> Result<u64> {
        self.with(|fs| Ok(fs.read_file(path, &Default::default(), output)?))
    }

    #[allow(dead_code)]
    pub(crate) fn write(&self, path: &Path, input: &mut (dyn std::io::Read + Send)) -> Result<u64> {
        self.with(|fs| Ok(fs.write_file(path, &Default::default(), input)?))
    }

    #[allow(dead_code)]
    pub(crate) fn capabilities(&self) -> remotefs::fs::Capabilities {
        self.fs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .capabilities()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Ok(mut fs) = self.fs.lock() {
            let _ = fs.disconnect();
        }
        // Explicitly touch the runtime so its drop order remains after the
        // filesystem adapter, which may still own futures backed by it.
        let _ = self.runtime.as_ref();
    }
}

fn convert_entry(file: File) -> Entry {
    let metadata = file.metadata();
    Entry {
        name: file.name(),
        dir: file.is_dir(),
        link: file.is_symlink(),
        size: metadata.size.unwrap_or_default(),
        modified: metadata.modified.and_then(|time| {
            time.duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs() as i64)
        }),
        mode: metadata.mode.map(u32::from),
    }
}

fn user(host: &Host) -> &str {
    host.username.trim()
}

fn password(secret: &Credential) -> &str {
    secret.value.as_str()
}

fn webdav_url(host: &Host) -> String {
    let address = host.address.trim();
    if address.starts_with("http://") || address.starts_with("https://") {
        if host.port == 0 {
            return address.to_owned();
        }
        if let Ok(mut url) = reqwest::Url::parse(address) {
            if url.port().is_none() {
                let _ = url.set_port(Some(host.port));
            }
            return url.to_string();
        }
        address.to_owned()
    } else {
        if host.port == 0 {
            format!("https://{address}")
        } else {
            format!("https://{address}:{port}", port = host.port)
        }
    }
}

pub(crate) fn connect(host: &Host, secret: &Credential) -> Result<Shared> {
    match host.protocol {
        Protocol::Ftp => {
            let mut fs = remotefs_ftp::FtpFs::new(&host.address, host.port)
                .username(user(host))
                .password(password(secret));
            match host.ftp_security {
                FtpSecurity::Plain => {}
                FtpSecurity::Required => {
                    fs = fs.secure();
                }
                FtpSecurity::Preferred => {
                    fs = fs.secure();
                }
            }
            if let Err(error) = fs.connect() {
                if host.ftp_security == FtpSecurity::Preferred {
                    let mut plain = remotefs_ftp::FtpFs::new(&host.address, host.port)
                        .username(user(host))
                        .password(password(secret));
                    plain.connect().map_err(|fallback| {
                        anyhow::anyhow!(
                            "FTPS failed and plain FTP fallback failed: {error}; {fallback}"
                        )
                    })?;
                    return Ok(Client::new(Box::new(plain), None));
                }
                return Err(error.into());
            }
            Ok(Client::new(Box::new(fs), None))
        }
        Protocol::Webdav => {
            let auth = if user(host).is_empty() {
                remotefs_webdav::Auth::None
            } else {
                remotefs_webdav::Auth::basic(user(host), password(secret))
            };
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()
                .context("Could not start the WebDAV runtime")?;
            let fs = remotefs_webdav::WebDAVFs::new(&webdav_url(host), auth)?
                .into_blocking(runtime.handle().clone());
            let mut boxed: Box<dyn RemoteFs> = Box::new(fs);
            boxed.connect()?;
            Ok(Client::new(boxed, Some(runtime)))
        }
        Protocol::Smb => connect_smb(host, secret),
        Protocol::Nfs => {
            let export = host.folder.trim();
            if !export.starts_with('/') {
                bail!("NFS needs an absolute export path in the folder field.");
            }
            let client =
                nfs::v3::blocking::Client::connect(&format!("{}:{}", host.address.trim(), export))
                    .context("Could not connect to the NFS export")?;
            Ok(Client::new(
                Box::new(NfsFs {
                    client: Mutex::new(client),
                    connected: true,
                }),
                None,
            ))
        }
        _ => bail!("This protocol does not provide a file backend."),
    }
}

fn connect_smb(_host: &Host, _secret: &Credential) -> Result<Shared> {
    // The SMB adapter is isolated here because macOS and Linux distributions
    // ship different native SMB stacks. The pure-Rust SMB2/3 adapter will be
    // selected in the next backend slice without changing the file contract.
    bail!("SMB support is enabled in the catalog but its file adapter is not available in this build.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Auth, DevicePreset, Protocol};

    #[test]
    fn webdav_url_is_https_by_default() {
        let host = Host {
            protocol: Protocol::Webdav,
            port: 443,
            address: "dav.example".into(),
            ..Host::default()
        };
        assert_eq!(webdav_url(&host), "https://dav.example:443");
    }

    #[test]
    fn webdav_url_preserves_a_path_when_adding_a_port() {
        let host = Host {
            protocol: Protocol::Webdav,
            port: 8443,
            address: "https://dav.example/files".into(),
            ..Host::default()
        };
        assert_eq!(webdav_url(&host), "https://dav.example:8443/files");
    }

    #[test]
    fn protocol_fields_are_safe_defaults() {
        let host = Host {
            auth: Auth::Password,
            preset: DevicePreset::Nas,
            ..Host::default()
        };
        assert_eq!(host.protocol, Protocol::Ssh);
        assert_eq!(host.preset, DevicePreset::Nas);
    }
}
