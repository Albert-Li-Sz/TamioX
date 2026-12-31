//! Cross-platform file backends used by non-SSH hosts.
//!
//! SSH/SFTP keeps its established host-key binding and connection pool in
//! `files.rs`. Other protocols use the remotefs contract here so the desktop
//! can share safe path handling and metadata conversion without bringing
//! protocol-specific credentials into the renderer.

use crate::store::{Credential, FtpSecurity, Host, Protocol, WebdavScheme};
use anyhow::{bail, ensure, Context, Result};
use quick_xml::{events::Event, Reader};
use remotefs::{
    fs::{
        Capabilities, File, FileType, Metadata, ReadOptions, ReadStream, RemoteError,
        RemoteErrorType, SetMetadata, UnixPex, WriteOptions, WriteStream,
    },
    RemoteFs,
};
use std::{
    io::{Read, Write},
    net::Ipv6Addr,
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

struct SmbState {
    client: smb2::SmbClient,
    tree: smb2::Tree,
    root: String,
    connected: bool,
}

struct SmbFs {
    state: Mutex<SmbState>,
    // Keep the runtime after the client state so the connection drops before
    // the executor shuts down.
    runtime: tokio::runtime::Runtime,
}

impl SmbFs {
    fn path(&self, path: &Path) -> Result<String, RemoteError> {
        let value = path.to_string_lossy().replace('\\', "/");
        if !value.starts_with('/') || value.contains('\0') {
            return Err(RemoteError::with_message(
                RemoteErrorType::InvalidPath,
                "SMB paths must be absolute",
            ));
        }
        let suffix = value.trim_start_matches('/');
        if !suffix.is_empty()
            && suffix
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(RemoteError::with_message(
                RemoteErrorType::InvalidPath,
                "Invalid SMB path",
            ));
        }
        let root = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .root
            .clone();
        if suffix.is_empty() {
            Ok(root)
        } else if root.is_empty() {
            Ok(suffix.to_owned())
        } else {
            Ok(format!("{root}/{suffix}"))
        }
    }

    fn metadata(path: &Path, info: &smb2::FileInfo) -> File {
        let kind = if info.is_link() {
            FileType::Symlink
        } else if info.is_directory {
            FileType::Directory
        } else {
            FileType::File
        };
        let mut metadata = Metadata::default().file_type(kind).size(info.size);
        if let Some(time) = info.modified.to_system_time() {
            metadata = metadata.modified(time);
        }
        if info.is_link() {
            metadata = metadata.symlink(path);
        }
        File::new(path, metadata)
    }

    fn metadata_entry(path: &Path, entry: &smb2::DirectoryEntry) -> File {
        let kind = if entry.is_link() {
            FileType::Symlink
        } else if entry.is_directory {
            FileType::Directory
        } else {
            FileType::File
        };
        let mut metadata = Metadata::default().file_type(kind).size(entry.size);
        if let Some(time) = entry.modified.to_system_time() {
            metadata = metadata.modified(time);
        }
        if entry.is_link() {
            metadata = metadata.symlink(path);
        }
        File::new(path, metadata)
    }

    fn error(error: smb2::Error) -> RemoteError {
        let kind = match error.kind() {
            smb2::ErrorKind::AuthRequired | smb2::ErrorKind::GuestSessionRefused => {
                RemoteErrorType::AuthenticationFailed
            }
            smb2::ErrorKind::AccessDenied | smb2::ErrorKind::SigningRequired => {
                RemoteErrorType::PermissionDenied
            }
            smb2::ErrorKind::NotFound => RemoteErrorType::NoSuchFileOrDirectory,
            smb2::ErrorKind::AlreadyExists => RemoteErrorType::AlreadyExists,
            smb2::ErrorKind::IsADirectory | smb2::ErrorKind::NotADirectory => {
                RemoteErrorType::BadFile
            }
            smb2::ErrorKind::InvalidName => RemoteErrorType::InvalidPath,
            smb2::ErrorKind::Unsupported => RemoteErrorType::UnsupportedFeature,
            smb2::ErrorKind::ConnectionLost
            | smb2::ErrorKind::TimedOut
            | smb2::ErrorKind::HostLookupFailed => RemoteErrorType::ConnectionError,
            _ => RemoteErrorType::IoError,
        };
        RemoteError::with_source(kind, error)
    }

    fn address(host: &Host) -> String {
        if host.address.parse::<Ipv6Addr>().is_ok() {
            format!("[{}]:{}", host.address.trim(), host.port)
        } else {
            format!("{}:{}", host.address.trim(), host.port)
        }
    }
}

fn smb_share_root(folder: &str) -> Result<(String, String)> {
    let folder = folder.trim().trim_matches('/');
    let (share, root) = folder
        .split_once('/')
        .map_or((folder, ""), |(share, root)| {
            (share, root.trim_matches('/'))
        });
    ensure!(
        !share.is_empty(),
        "SMB needs a share name in the folder field."
    );
    ensure!(
        !share.chars().any(|c| c.is_control() || c == '\\'),
        "Invalid SMB share name"
    );
    ensure!(
        !root.chars().any(|c| c.is_control() || c == '\\'),
        "Invalid SMB folder"
    );
    Ok((share.to_owned(), root.to_owned()))
}

enum NfsClient {
    V3(nfs::v3::blocking::Client),
    V4(nfs::v4::blocking::Client),
}

struct NfsFs {
    client: Mutex<NfsClient>,
    connected: bool,
}

impl NfsFs {
    fn path(path: &Path) -> Result<String, RemoteError> {
        let value = path.to_string_lossy().replace('\\', "/");
        if !value.starts_with('/')
            || value.contains('\0')
            || value.split('/').any(|part| matches!(part, "." | ".."))
        {
            return Err(RemoteError::with_message(
                RemoteErrorType::InvalidPath,
                "NFS paths must be absolute and stay within the export",
            ));
        }
        Ok(if value.is_empty() { "/".into() } else { value })
    }

    fn error(error: nfs::Error) -> RemoteError {
        if error.to_string().contains("NoEnt") {
            return RemoteError::with_message(
                RemoteErrorType::NoSuchFileOrDirectory,
                "NFS path was not found. Use an exported NFSv3 path from showmount -e, or the NFSv4 pseudo-filesystem path.",
            );
        }
        RemoteError::with_source(RemoteErrorType::IoError, error)
    }

    fn time(seconds: i64, nanoseconds: u32) -> std::time::SystemTime {
        if seconds >= 0 {
            std::time::UNIX_EPOCH + std::time::Duration::new(seconds as u64, nanoseconds)
        } else {
            std::time::UNIX_EPOCH - std::time::Duration::new(seconds.unsigned_abs(), nanoseconds)
        }
    }

    fn metadata_v3(path: &Path, value: nfs::v3::FileAttr) -> File {
        let kind = match value.file_type {
            nfs::v3::FileType::Directory => FileType::Directory,
            nfs::v3::FileType::Symlink => FileType::Symlink,
            _ => FileType::File,
        };
        let mut metadata = Metadata::default()
            .file_type(kind)
            .size(value.size)
            .modified(Self::time(
                i64::from(value.mtime.seconds),
                value.mtime.nseconds,
            ))
            .accessed(Self::time(
                i64::from(value.atime.seconds),
                value.atime.nseconds,
            ))
            .created(Self::time(
                i64::from(value.ctime.seconds),
                value.ctime.nseconds,
            ))
            .uid(value.uid)
            .gid(value.gid)
            .mode(UnixPex::from(value.mode));
        if kind == FileType::Symlink {
            metadata = metadata.symlink(path);
        }
        File::new(path, metadata)
    }

    fn metadata_v4(path: &Path, value: nfs::v4::BasicAttributes) -> File {
        let kind = match value.file_type {
            Some(nfs::v4::FileType::Directory) => FileType::Directory,
            Some(nfs::v4::FileType::Symlink) => FileType::Symlink,
            _ => FileType::File,
        };
        let mut metadata = Metadata::default().file_type(kind);
        if let Some(size) = value.size {
            metadata = metadata.size(size);
        }
        if let Some(time) = value.modify_time {
            metadata = metadata.modified(Self::time(time.seconds, time.nseconds));
        }
        if let Some(time) = value.access_time {
            metadata = metadata.accessed(Self::time(time.seconds, time.nseconds));
        }
        if let Some(time) = value.metadata_time {
            metadata = metadata.created(Self::time(time.seconds, time.nseconds));
        }
        if let Some(mode) = value.mode {
            metadata = metadata.mode(UnixPex::from(mode));
        }
        if kind == FileType::Symlink {
            metadata = metadata.symlink(path);
        }
        File::new(path, metadata)
    }

    fn entry_v3(
        client: &mut nfs::v3::blocking::Client,
        parent: &Path,
        value: nfs::v3::DirEntry,
    ) -> Result<File, RemoteError> {
        let path = parent.join(&value.name);
        let metadata = match value.attributes {
            Some(metadata) => metadata,
            // READDIRPLUS is optional. Servers that fall back to READDIR omit
            // attributes, so fetch them with GETATTR before rendering the row.
            None => {
                let path_value = path.to_string_lossy();
                client.metadata(path_value.as_ref()).map_err(Self::error)?
            }
        };
        Ok(Self::metadata_v3(&path, metadata))
    }

    fn entry_v4(parent: &Path, value: nfs::v4::DirEntry) -> Result<File, RemoteError> {
        let path = parent.join(&value.name);
        Ok(Self::metadata_v4(&path, value.attributes))
    }
}

fn nfs_target(address: &str, export: &str) -> String {
    if address.parse::<Ipv6Addr>().is_ok() {
        format!("[{address}]:{export}")
    } else {
        format!("{address}:{export}")
    }
}

fn connect_nfs_client(address: &str, export: &str) -> Result<NfsClient> {
    let target = nfs_target(address, export);
    match nfs::v3::blocking::Client::connect(&target) {
        Ok(client) => Ok(NfsClient::V3(client)),
        Err(v3_error) => match nfs::v4::blocking::Client::connect(address) {
            Ok(client) => Ok(NfsClient::V4(client)),
            Err(v4_error) => Err(anyhow::anyhow!(
                "Could not connect to NFS export {export}. NFSv3 failed: {v3_error}; NFSv4 failed: {v4_error}. Enter an exported path from showmount -e {address}, or an NFSv4 pseudo-filesystem path."
            )),
        },
    }
}

pub(crate) fn nfs_space(host: &Host) -> Result<(u64, u64)> {
    ensure!(
        host.auth == crate::store::Auth::None,
        "NFS account/password authentication requires Kerberos and is not supported by this transport."
    );
    let export = host.folder.trim();
    ensure!(
        export.starts_with('/'),
        "NFS needs an absolute export path in the folder field."
    );
    let mut client = connect_nfs_client(host.address.trim(), export)?;
    let (total, available) = match &mut client {
        NfsClient::V3(client) => {
            let stat = client
                .fsstat("/")
                .with_context(|| format!("Could not read NFS capacity for {export}"))?;
            (stat.total_bytes, stat.available_bytes)
        }
        NfsClient::V4(client) => {
            let stat = client
                .fsstat(export)
                .with_context(|| format!("Could not read NFS capacity for {export}"))?;
            (
                stat.total_bytes
                    .context("NFS server omitted total filesystem capacity")?,
                stat.available_bytes
                    .context("NFS server omitted available filesystem capacity")?,
            )
        }
    };
    Ok((total, total.saturating_sub(available)))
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
        match &mut *client {
            NfsClient::V3(client) => client
                .read_dir(&path)
                .map_err(Self::error)?
                .into_iter()
                .filter(|entry| !matches!(entry.name.as_str(), "." | ".."))
                .map(|entry| Self::entry_v3(client, Path::new(&path), entry))
                .collect(),
            NfsClient::V4(client) => client
                .read_dir(&path)
                .map_err(Self::error)?
                .into_iter()
                .filter(|entry| !matches!(entry.name.as_str(), "." | ".."))
                .map(|entry| Self::entry_v4(Path::new(&path), entry))
                .collect(),
        }
    }

    fn stat(&self, path: &Path) -> remotefs::RemoteResult<File> {
        let path_value = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *client {
            NfsClient::V3(client) => client
                .metadata(&path_value)
                .map(|metadata| Self::metadata_v3(path, metadata))
                .map_err(Self::error),
            NfsClient::V4(client) => client
                .metadata(&path_value)
                .map(|metadata| Self::metadata_v4(path, metadata))
                .map_err(Self::error),
        }
    }

    fn exists(&self, path: &Path) -> remotefs::RemoteResult<bool> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *client {
            NfsClient::V3(client) => client.exists(&path).map_err(Self::error),
            NfsClient::V4(client) => client.exists(&path).map_err(Self::error),
        }
    }

    fn set_metadata(&self, _path: &Path, _metadata: &SetMetadata) -> remotefs::RemoteResult<()> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn create_dir(&self, path: &Path, mode: Option<UnixPex>) -> remotefs::RemoteResult<()> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *client {
            NfsClient::V3(client) => client
                .mkdir(&path, mode.map(u32::from).unwrap_or(0o755))
                .map_err(Self::error),
            NfsClient::V4(client) => client
                .mkdir(&path, mode.map(u32::from).unwrap_or(0o755))
                .map_err(Self::error),
        }
    }

    fn remove_file(&self, path: &Path) -> remotefs::RemoteResult<()> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *client {
            NfsClient::V3(client) => client.remove(&path).map_err(Self::error),
            NfsClient::V4(client) => client.remove(&path).map_err(Self::error),
        }
    }

    fn remove_dir(&self, path: &Path) -> remotefs::RemoteResult<()> {
        let path = Self::path(path)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *client {
            NfsClient::V3(client) => client.rmdir(&path).map_err(Self::error),
            NfsClient::V4(client) => client.rmdir(&path).map_err(Self::error),
        }
    }

    fn rename(&self, source: &Path, target: &Path) -> remotefs::RemoteResult<()> {
        let source = Self::path(source)?;
        let target = Self::path(target)?;
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *client {
            NfsClient::V3(client) => client.rename(&source, &target).map_err(Self::error),
            NfsClient::V4(client) => client.rename(&source, &target).map_err(Self::error),
        }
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
        match &mut *client {
            NfsClient::V3(client) => client.read_to_writer(&path, dest).map_err(Self::error),
            NfsClient::V4(client) => client.read_to_writer(&path, dest).map_err(Self::error),
        }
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
        match &mut *client {
            NfsClient::V3(client) => client.write(&path, &data).map_err(Self::error)?,
            NfsClient::V4(client) => client.write(&path, &data).map_err(Self::error)?,
        }
        Ok(data.len() as u64)
    }

    fn exec(&self, _cmd: &str) -> remotefs::RemoteResult<remotefs::fs::ExecOutput> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }
}

impl RemoteFs for SmbFs {
    fn connect(&mut self) -> remotefs::RemoteResult<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.connected {
            return Err(RemoteError::new(RemoteErrorType::AlreadyConnected));
        }
        state.connected = true;
        Ok(())
    }

    fn disconnect(&mut self) -> remotefs::RemoteResult<()> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.connected {
            return Err(RemoteError::new(RemoteErrorType::NotConnected));
        }
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime
            .block_on(async { client.disconnect_share(&*tree).await })
            .map_err(Self::error)?;
        state.connected = false;
        Ok(())
    }

    fn is_connected(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connected
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::STREAM_READ | Capabilities::STREAM_WRITE
    }

    fn list_dir(&self, path: &Path) -> remotefs::RemoteResult<Vec<File>> {
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime.block_on(async {
            client
                .list_directory(tree, &path)
                .await
                .map(|entries| {
                    entries
                        .into_iter()
                        .map(|entry| {
                            Self::metadata_entry(&Path::new(&path).join(&entry.name), &entry)
                        })
                        .collect()
                })
                .map_err(Self::error)
        })
    }

    fn stat(&self, path: &Path) -> remotefs::RemoteResult<File> {
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime
            .block_on(async { client.stat(tree, &path).await })
            .map(|info| Self::metadata(Path::new(&path), &info))
            .map_err(Self::error)
    }

    fn exists(&self, path: &Path) -> remotefs::RemoteResult<bool> {
        match self.stat(path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == RemoteErrorType::NoSuchFileOrDirectory => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn set_metadata(&self, _path: &Path, _metadata: &SetMetadata) -> remotefs::RemoteResult<()> {
        Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
    }

    fn create_dir(&self, path: &Path, _mode: Option<UnixPex>) -> remotefs::RemoteResult<()> {
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime
            .block_on(async { client.create_directory(&*tree, &path).await })
            .map_err(Self::error)
    }

    fn remove_file(&self, path: &Path) -> remotefs::RemoteResult<()> {
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime
            .block_on(async { client.delete_file(&*tree, &path).await })
            .map_err(Self::error)
    }

    fn remove_dir(&self, path: &Path) -> remotefs::RemoteResult<()> {
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime
            .block_on(async { client.delete_directory(&*tree, &path).await })
            .map_err(Self::error)
    }

    fn rename(&self, source: &Path, target: &Path) -> remotefs::RemoteResult<()> {
        let source = self.path(source)?;
        let target = self.path(target)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime
            .block_on(async { client.rename(&*tree, &source, &target).await })
            .map_err(Self::error)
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
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        self.runtime.block_on(async {
            let reader = client
                .open_file_reader(tree, &path)
                .await
                .map_err(Self::error)?;
            let size = reader.size();
            let mut offset = 0u64;
            const CHUNK: u64 = 1024 * 1024;
            let result = async {
                while offset < size {
                    let data = reader
                        .read_at(offset, (size - offset).min(CHUNK))
                        .await
                        .map_err(Self::error)?;
                    if data.is_empty() {
                        break;
                    }
                    dest.write_all(&data).map_err(RemoteError::from)?;
                    offset += data.len() as u64;
                }
                Ok::<u64, RemoteError>(offset)
            }
            .await;
            let close = reader.close().await.map_err(Self::error);
            result.and(close.map(|_| ())).map(|_| offset)
        })
    }

    fn write_file(
        &self,
        path: &Path,
        _opts: &WriteOptions,
        src: &mut (dyn Read + Send),
    ) -> remotefs::RemoteResult<u64> {
        let path = self.path(path)?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let SmbState { client, tree, .. } = &mut *state;
        let mut next = || {
            let mut chunk = vec![0u8; 1024 * 1024];
            match src.read(&mut chunk) {
                Ok(0) => None,
                Ok(size) => {
                    chunk.truncate(size);
                    Some(Ok(chunk))
                }
                Err(error) => Some(Err(error)),
            }
        };
        self.runtime
            .block_on(async { client.write_file_streamed(&*tree, &path, &mut next).await })
            .map_err(Self::error)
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

    pub(crate) fn read_to(&self, path: &Path, output: &mut (dyn Write + Send)) -> Result<u64> {
        self.with(|fs| Ok(fs.read_file(path, &Default::default(), output)?))
    }

    #[allow(dead_code)]
    pub(crate) fn write(&self, path: &Path, input: &mut (dyn std::io::Read + Send)) -> Result<u64> {
        self.with(|fs| Ok(fs.write_file(path, &Default::default(), input)?))
    }

    pub(crate) fn write_from(&self, path: &Path, input: &mut (dyn Read + Send)) -> Result<u64> {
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

#[cfg(test)]
pub(crate) fn test_client() -> Shared {
    struct PoolTestFs;

    impl RemoteFs for PoolTestFs {
        fn connect(&mut self) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn disconnect(&mut self) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn is_connected(&self) -> bool {
            true
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities::empty()
        }

        fn list_dir(&self, _path: &Path) -> remotefs::RemoteResult<Vec<File>> {
            Ok(Vec::new())
        }

        fn stat(&self, _path: &Path) -> remotefs::RemoteResult<File> {
            Err(RemoteError::new(RemoteErrorType::NoSuchFileOrDirectory))
        }

        fn exists(&self, _path: &Path) -> remotefs::RemoteResult<bool> {
            Ok(false)
        }

        fn set_metadata(
            &self,
            _path: &Path,
            _metadata: &SetMetadata,
        ) -> remotefs::RemoteResult<()> {
            Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
        }

        fn create_dir(&self, _path: &Path, _mode: Option<UnixPex>) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn remove_file(&self, _path: &Path) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn remove_dir(&self, _path: &Path) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn rename(&self, _src: &Path, _dest: &Path) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn copy(&self, _src: &Path, _dest: &Path) -> remotefs::RemoteResult<()> {
            Ok(())
        }

        fn symlink(&self, _path: &Path, _target: &Path) -> remotefs::RemoteResult<()> {
            Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
        }

        fn open(&self, _path: &Path, _opts: &ReadOptions) -> remotefs::RemoteResult<ReadStream> {
            Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
        }

        fn create(
            &self,
            _path: &Path,
            _opts: &WriteOptions,
        ) -> remotefs::RemoteResult<WriteStream> {
            Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
        }

        fn append(
            &self,
            _path: &Path,
            _opts: &WriteOptions,
        ) -> remotefs::RemoteResult<WriteStream> {
            Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
        }

        fn exec(&self, _cmd: &str) -> remotefs::RemoteResult<remotefs::fs::ExecOutput> {
            Err(RemoteError::new(RemoteErrorType::UnsupportedFeature))
        }
    }

    Client::new(Box::new(PoolTestFs), None)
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

fn webdav_scheme(host: &Host) -> &'static str {
    host.connections
        .iter()
        .find(|connection| connection.protocol == Protocol::Webdav)
        .map(|connection| match connection.webdav_scheme {
            WebdavScheme::Http => "http",
            WebdavScheme::Https => "https",
        })
        .unwrap_or("https")
}

fn webdav_url(host: &Host) -> String {
    let address = host.address.trim();
    let address = if address.parse::<Ipv6Addr>().is_ok() {
        format!("[{address}]")
    } else {
        address.to_owned()
    };
    let scheme = webdav_scheme(host);
    let port = if host.port == 0 {
        match scheme {
            "http" => 80,
            _ => 443,
        }
    } else {
        host.port
    };
    format!("{scheme}://{address}:{port}")
}

fn webdav_folder_url(host: &Host) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(&webdav_url(host))?;
    let folder = host.folder.trim();
    if !folder.is_empty() {
        ensure!(
            folder.starts_with('/'),
            "WebDAV start folder must be absolute"
        );
        url.set_path(folder);
    }
    Ok(url)
}

fn webdav_quota_value(body: &str, wanted: &[&str]) -> Option<u64> {
    let mut reader = Reader::from_str(body);
    reader.config_mut().trim_text(true);
    let mut active = false;
    let mut value = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => {
                active = wanted.iter().any(|name| tag.local_name().as_ref() == *name);
            }
            Ok(Event::Text(text)) if active => {
                value = text.as_ref().trim().parse().ok();
                active = false;
            }
            Ok(Event::End(_)) => active = false,
            Ok(Event::Eof) => return value,
            Err(_) => return None,
            _ => {}
        }
    }
}

pub(crate) fn webdav_space(host: &Host, secret: &Credential) -> Result<(u64, u64)> {
    let url = webdav_folder_url(host)?;
    let body = r#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:prop><D:quota-used-bytes/><D:quota-available-bytes/></D:prop></D:propfind>"#;
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .context("Could not start the WebDAV capacity client")?;
    let mut request = client
        .request(reqwest::Method::from_bytes(b"PROPFIND")?, url)
        .header("Depth", "0")
        .header("Content-Type", "application/xml; charset=utf-8")
        .body(body.to_owned());
    if !user(host).is_empty() {
        request = request.basic_auth(user(host), Some(password(secret)));
    }
    let response = request.send().context("Could not query WebDAV capacity")?;
    let status = response.status();
    let text = response
        .text()
        .context("Could not read the WebDAV capacity response")?;
    ensure!(
        status.is_success(),
        "WebDAV capacity query failed with HTTP {status}"
    );
    let used = webdav_quota_value(&text, &["quota-used-bytes"])
        .context("WebDAV server did not provide capacity metadata.")?;
    let available = webdav_quota_value(&text, &["quota-available-bytes"])
        .context("WebDAV server did not provide capacity metadata.")?;
    Ok((used.saturating_add(available), used))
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
            ensure!(
                host.auth == crate::store::Auth::None,
                "NFS account/password authentication requires Kerberos and is not supported by this transport."
            );
            let export = host.folder.trim();
            if !export.starts_with('/') {
                bail!("NFS needs an absolute export path in the folder field.");
            }
            let client = connect_nfs_client(host.address.trim(), export)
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

fn connect_smb(host: &Host, secret: &Credential) -> Result<Shared> {
    let root = smb_share_root(&host.folder)?.1;
    let (runtime, client, tree) = connect_smb_parts(host, secret)?;
    Ok(Client::new(
        Box::new(SmbFs {
            state: Mutex::new(SmbState {
                client,
                tree,
                root,
                connected: true,
            }),
            runtime,
        }),
        None,
    ))
}

fn connect_smb_parts(
    host: &Host,
    secret: &Credential,
) -> Result<(tokio::runtime::Runtime, smb2::SmbClient, smb2::Tree)> {
    let (share, _) = smb_share_root(&host.folder)?;
    let workgroup = host
        .connections
        .iter()
        .find(|connection| connection.protocol == Protocol::Smb)
        .map(|connection| connection.workgroup.trim())
        .unwrap_or_default()
        .to_owned();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .context("Could not start the SMB runtime")?;
    let config = smb2::ClientConfig {
        addr: SmbFs::address(host),
        username: user(host).to_owned(),
        password: password(secret).to_owned(),
        domain: workgroup,
        auto_reconnect: true,
        ..smb2::ClientConfig::default()
    };
    let (client, tree) = runtime.block_on(async {
        let mut client = smb2::SmbClient::connect(config)
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let tree = client
            .connect_share(&share)
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok::<_, anyhow::Error>((client, tree))
    })?;
    Ok((runtime, client, tree))
}

pub(crate) fn smb_space(host: &Host, secret: &Credential) -> Result<(u64, u64)> {
    let (runtime, mut client, mut tree) = connect_smb_parts(host, secret)?;
    let info = runtime
        .block_on(async { client.fs_info(&mut tree).await })
        .context("Could not read SMB share capacity")?;
    Ok((
        info.total_bytes,
        info.total_bytes.saturating_sub(info.free_bytes),
    ))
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
    fn webdav_url_uses_the_profile_scheme_and_port() {
        let host = Host {
            protocol: Protocol::Webdav,
            port: 8443,
            address: "dav.example".into(),
            connections: vec![crate::store::HostConnection {
                protocol: Protocol::Webdav,
                webdav_scheme: WebdavScheme::Http,
                ..Default::default()
            }],
            ..Host::default()
        };
        assert_eq!(webdav_url(&host), "http://dav.example:8443");
    }

    #[test]
    fn webdav_url_brackets_ipv6_addresses() {
        let host = Host {
            protocol: Protocol::Webdav,
            port: 5005,
            address: "2001:db8::37".into(),
            ..Host::default()
        };
        assert_eq!(webdav_url(&host), "https://[2001:db8::37]:5005");
    }

    #[test]
    fn nfs_password_auth_is_rejected_before_network_io() {
        let host = Host {
            protocol: Protocol::Nfs,
            auth: Auth::Password,
            address: "127.0.0.1".into(),
            folder: "/export".into(),
            ..Host::default()
        };
        let error = nfs_space(&host).expect_err("NFS password auth must be explicit");
        assert!(error.to_string().contains("Kerberos"));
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

    #[test]
    fn smb_folder_separates_share_and_initial_directory() {
        assert_eq!(
            smb_share_root("/Documents/projects/").unwrap(),
            ("Documents".into(), "projects".into())
        );
        assert!(smb_share_root("Documents\\projects").is_err());
        assert!(smb_share_root("/").is_err());
    }

    #[test]
    fn nfs_paths_reject_parent_components_but_keep_normal_names() {
        assert_eq!(
            NfsFs::path(Path::new("/fs/1000/nfs")).unwrap(),
            "/fs/1000/nfs"
        );
        assert!(NfsFs::path(Path::new("/..")).is_err());
        assert!(NfsFs::path(Path::new("/fs/../nfs")).is_err());
        assert!(NfsFs::path(Path::new("/release..notes")).is_ok());
    }
}
