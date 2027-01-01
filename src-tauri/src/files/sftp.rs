// libssh2 can open the "sftp" subsystem but cannot attach its SFTP client to
// an exec channel. Keep the normal client and share the pane's filename,
// conflict, staging and transfer checks with a small SFTP v3 exec client.
use ssh2::{Channel, Error, ErrorCode, FileStat, OpenFlags, OpenType, RenameFlags};
use std::{
    collections::VecDeque,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
type Result<T> = std::result::Result<T, Error>;
type Row = (PathBuf, FileStat);
const LIMIT: usize = 1024 * 1024;
const BLOCK: usize = 32 * 1024;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;

fn invalid() -> Error {
    Error::new(ErrorCode::SFTP(5), "Invalid SFTP response.")
}
fn ended() -> Error {
    Error::new(ErrorCode::SFTP(7), "Sudo session ended.")
}

#[derive(Default)]
struct Request(Vec<u8>);
impl Request {
    fn number(&mut self, n: u32) {
        self.0.extend(n.to_be_bytes());
    }
    fn string(&mut self, bytes: &[u8]) {
        self.number(bytes.len() as u32);
        self.0.extend(bytes);
    }
    fn path(&mut self, path: &Path) -> Result<()> {
        let text = path.to_str().ok_or_else(invalid)?;
        if text.contains('\0') || text.len() > LIMIT / 2 {
            return Err(invalid());
        }
        #[cfg(windows)]
        let text = text.replace('\\', "/");
        self.string(text.as_bytes());
        Ok(())
    }
    fn mode(&mut self, mode: u32) {
        self.number(4);
        self.number(mode);
    }
}

struct Response<'a>(&'a [u8]);
impl<'a> Response<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or_else(invalid)?;
        self.0 = b;
        Ok(a)
    }
    fn number(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<&'a [u8]> {
        let n = self.number()?;
        self.bytes(n as usize)
    }
    fn attrs(&mut self) -> Result<FileStat> {
        let flags = self.number()?;
        if flags & !0x8000000f != 0 {
            return Err(invalid());
        }
        let mut stat = FileStat {
            size: None,
            uid: None,
            gid: None,
            perm: None,
            atime: None,
            mtime: None,
        };
        if flags & 1 != 0 {
            stat.size = Some(u64::from_be_bytes(self.bytes(8)?.try_into().unwrap()));
        }
        if flags & 2 != 0 {
            stat.uid = Some(self.number()?);
            stat.gid = Some(self.number()?);
        }
        if flags & 4 != 0 {
            stat.perm = Some(self.number()?);
        }
        if flags & 8 != 0 {
            stat.atime = Some(self.number()?.into());
            stat.mtime = Some(self.number()?.into());
        }
        if flags & 0x80000000 != 0 {
            for _ in 0..self.number()? {
                self.string()?;
                self.string()?;
            }
        }
        Ok(stat)
    }
    fn names(&mut self) -> Result<VecDeque<Row>> {
        let count = self.number()? as usize;
        if count == 0 || count > self.0.len() / 12 {
            return Err(invalid());
        }
        let mut names = VecDeque::new();
        for _ in 0..count {
            let name = self.string()?;
            if name.contains(&0) || (cfg!(windows) && name.contains(&b'\\')) {
                return Err(invalid());
            }
            #[cfg(unix)]
            let path =
                PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name));
            #[cfg(not(unix))]
            let path = PathBuf::from(std::str::from_utf8(name).map_err(|_| invalid())?);
            self.string()?; // long name is display-only
            names.push_back((path, self.attrs()?));
        }
        Ok(names)
    }
}

pub(super) struct Admin {
    channel: Mutex<(Channel, u32)>,
    revoked: AtomicBool,
}
impl Admin {
    fn exchange(&self, kind: u8, payload: Request, expect: u8) -> Result<Vec<u8>> {
        let mut lock = self.channel.lock().map_err(|_| ended())?;
        if self.revoked.load(Ordering::Acquire) {
            return Err(ended());
        }
        let (channel, id) = &mut *lock;
        *id = id.wrapping_add(1);
        let mut packet = Vec::with_capacity(payload.0.len() + 9);
        packet.extend(((payload.0.len() + 5) as u32).to_be_bytes());
        packet.push(kind);
        packet.extend(id.to_be_bytes());
        packet.extend(payload.0);
        // A broken frame or a mismatched ID makes all subsequent replies
        // ambiguous. Never reconnect or retry an elevated operation.
        let mut read = || -> Result<Vec<u8>> {
            channel.write_all(&packet).map_err(|_| ended())?;
            let mut header = [0; 9];
            channel.read_exact(&mut header).map_err(|_| ended())?;
            let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
            if !(5..=LIMIT).contains(&len)
                || header[5..] != id.to_be_bytes()
                || (header[4] != expect && header[4] != STATUS)
            {
                return Err(invalid());
            }
            let mut response = vec![0; len - 5];
            channel.read_exact(&mut response).map_err(|_| ended())?;
            if self.revoked.load(Ordering::Acquire) {
                return Err(ended());
            }
            if header[4] == STATUS {
                let code = Response(&response).number()?;
                if !(0..=31).contains(&code) || (code == 0 && expect != STATUS) {
                    return Err(invalid());
                }
                if code != 0 {
                    return Err(Error::from_errno(ErrorCode::SFTP(code as i32)));
                }
            }
            Ok(response)
        };
        let result = read();
        if result
            .as_ref()
            .is_err_and(|e| matches!(e.code(), ErrorCode::SFTP(5..=7)))
        {
            self.revoked.store(true, Ordering::Release);
        }
        result
    }
    fn status(&self, kind: u8, payload: Request) -> Result<()> {
        self.exchange(kind, payload, STATUS).map(|_| ())
    }
    fn handle(self: &Arc<Self>, kind: u8, payload: Request) -> Result<File> {
        let bytes = self.exchange(kind, payload, HANDLE)?;
        let value = Response(&bytes).string()?;
        if value.len() > 256 {
            return Err(invalid());
        }
        Ok(File::Elevated(Handle {
            admin: self.clone(),
            value: Some(value.to_vec()),
            offset: 0,
            rows: VecDeque::new(),
        }))
    }
}

pub(super) enum Sftp {
    Normal(ssh2::Sftp),
    Elevated(Arc<Admin>),
}
impl From<ssh2::Sftp> for Sftp {
    fn from(s: ssh2::Sftp) -> Self {
        Self::Normal(s)
    }
}
impl Sftp {
    pub(super) fn elevated(channel: Channel) -> Self {
        Self::Elevated(Arc::new(Admin {
            channel: Mutex::new((channel, 0)),
            revoked: AtomicBool::new(false),
        }))
    }
    pub(super) fn revoke(&self) {
        if let Self::Elevated(admin) = self {
            admin.revoked.store(true, Ordering::Release);
        }
    }
    pub(super) fn open(&self, p: &Path) -> Result<File> {
        self.open_mode(p, OpenFlags::READ, 0, OpenType::File)
    }
    pub(super) fn open_mode(
        &self,
        p: &Path,
        flags: OpenFlags,
        mode: i32,
        ty: OpenType,
    ) -> Result<File> {
        match self {
            Self::Normal(s) => s.open_mode(p, flags, mode, ty).map(File::Normal),
            Self::Elevated(s) => {
                if !matches!(ty, OpenType::File) {
                    return Err(invalid());
                }
                let mut args = Request::default();
                args.path(p)?;
                // libssh2 exposes platform-sized unsigned long flags, but
                // SFTP always uses the same 32-bit wire constants.
                let bits = if flags == OpenFlags::READ {
                    0x01
                } else if flags == (OpenFlags::WRITE | OpenFlags::EXCLUSIVE) {
                    0x02 | 0x08 | 0x20
                } else {
                    return Err(invalid());
                };
                args.number(bits);
                if flags.contains(OpenFlags::CREATE) {
                    args.mode(mode as u32);
                } else {
                    args.number(0);
                }
                s.handle(3, args)
            }
        }
    }
    pub(super) fn opendir(&self, p: &Path) -> Result<File> {
        match self {
            Self::Normal(s) => s.opendir(p).map(File::Normal),
            Self::Elevated(s) => {
                let mut args = Request::default();
                args.path(p)?;
                s.handle(11, args)
            }
        }
    }
    pub(super) fn realpath(&self, p: &Path) -> Result<PathBuf> {
        match self {
            Self::Normal(s) => s.realpath(p),
            Self::Elevated(s) => {
                let mut args = Request::default();
                args.path(p)?;
                let mut rows = Response(&s.exchange(16, args, NAME)?).names()?;
                if rows.len() != 1 {
                    return Err(invalid());
                }
                Ok(rows.pop_front().unwrap().0)
            }
        }
    }
    pub(super) fn lstat(&self, p: &Path) -> Result<FileStat> {
        match self {
            Self::Normal(s) => s.lstat(p),
            Self::Elevated(s) => {
                let mut args = Request::default();
                args.path(p)?;
                Response(&s.exchange(7, args, ATTRS)?).attrs()
            }
        }
    }
    pub(super) fn rename(&self, a: &Path, b: &Path, flags: Option<RenameFlags>) -> Result<()> {
        match self {
            Self::Normal(s) => s.rename(a, b, flags),
            Self::Elevated(s) => {
                if !flags.is_some_and(|f| f.is_empty()) {
                    return Err(invalid());
                }
                let mut args = Request::default();
                args.path(a)?;
                args.path(b)?;
                s.status(18, args)
            }
        }
    }
    pub(super) fn unlink(&self, p: &Path) -> Result<()> {
        match self {
            Self::Normal(s) => s.unlink(p),
            Self::Elevated(s) => {
                let mut args = Request::default();
                args.path(p)?;
                s.status(13, args)
            }
        }
    }
    pub(super) fn mkdir(&self, p: &Path, mode: i32) -> Result<()> {
        match self {
            Self::Normal(s) => s.mkdir(p, mode),
            Self::Elevated(s) => {
                let mut args = Request::default();
                args.path(p)?;
                args.mode(mode as u32);
                s.status(14, args)
            }
        }
    }
    pub(super) fn rmdir(&self, p: &Path) -> Result<()> {
        match self {
            Self::Normal(s) => s.rmdir(p),
            Self::Elevated(s) => {
                let mut args = Request::default();
                args.path(p)?;
                s.status(15, args)
            }
        }
    }
}

pub(super) struct Handle {
    admin: Arc<Admin>,
    value: Option<Vec<u8>>,
    offset: u64,
    rows: VecDeque<Row>,
}
impl Handle {
    fn args(&self) -> Result<Request> {
        let mut args = Request::default();
        args.string(self.value.as_deref().ok_or_else(ended)?);
        Ok(args)
    }
    fn close(&mut self) -> Result<()> {
        if let Some(value) = self.value.take() {
            let mut args = Request::default();
            args.string(&value);
            self.admin.status(4, args)?;
        }
        Ok(())
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
pub(super) enum File {
    Normal(ssh2::File),
    Elevated(Handle),
}
impl File {
    pub(super) fn close(&mut self) -> Result<()> {
        match self {
            Self::Normal(f) => f.close(),
            Self::Elevated(f) => f.close(),
        }
    }
    pub(super) fn stat(&mut self) -> Result<FileStat> {
        match self {
            Self::Normal(f) => f.stat(),
            Self::Elevated(f) => Response(&f.admin.exchange(8, f.args()?, ATTRS)?).attrs(),
        }
    }
    pub(super) fn setstat(&mut self, stat: FileStat) -> Result<()> {
        match self {
            Self::Normal(f) => f.setstat(stat),
            Self::Elevated(f) => {
                let mut args = f.args()?;
                args.mode(stat.perm.ok_or_else(invalid)?);
                f.admin.status(10, args)
            }
        }
    }
    pub(super) fn readdir(&mut self) -> Result<Row> {
        match self {
            Self::Normal(f) => f.readdir(),
            Self::Elevated(f) => {
                if f.rows.is_empty() {
                    match f.admin.exchange(12, f.args()?, NAME) {
                        Ok(bytes) => f.rows = Response(&bytes).names()?,
                        Err(e) if e.code() == ErrorCode::SFTP(1) => {
                            return Err(Error::from_errno(ErrorCode::Session(-16)))
                        }
                        Err(e) => return Err(e),
                    }
                }
                f.rows.pop_front().ok_or_else(invalid)
            }
        }
    }
}
impl Read for File {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Normal(f) => f.read(out),
            Self::Elevated(f) => {
                let length = out.len().min(BLOCK);
                if length == 0 {
                    return Ok(0);
                }
                let mut args = f.args()?;
                args.0.extend(f.offset.to_be_bytes());
                args.number(length as u32);
                match f.admin.exchange(5, args, DATA) {
                    Ok(bytes) => {
                        let data = Response(&bytes).string()?;
                        if data.is_empty() || data.len() > length {
                            return Err(invalid().into());
                        }
                        out[..data.len()].copy_from_slice(data);
                        f.offset += data.len() as u64;
                        Ok(data.len())
                    }
                    Err(e) if e.code() == ErrorCode::SFTP(1) => Ok(0),
                    Err(e) => Err(e.into()),
                }
            }
        }
    }
}
impl Write for File {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::Normal(f) => f.write(bytes),
            Self::Elevated(f) => {
                let n = bytes.len().min(BLOCK);
                let mut args = f.args()?;
                args.0.extend(f.offset.to_be_bytes());
                args.string(&bytes[..n]);
                f.admin.status(6, args)?;
                f.offset += n as u64;
                Ok(n)
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Normal(f) => f.flush(),
            Self::Elevated(_) => Ok(()),
        }
    }
}
impl Seek for File {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Normal(f) => f.seek(pos),
            Self::Elevated(f) => {
                if let SeekFrom::Start(n) = pos {
                    f.offset = n;
                    Ok(n)
                } else {
                    Err(io::ErrorKind::Unsupported.into())
                }
            }
        }
    }
}

#[test]
fn reject_truncated_or_unbounded_sftp_replies() {
    assert!(Response(&[255; 4]).names().is_err());
    assert!(Response(&[255; 4]).string().is_err());
    assert!(Response(&[0, 0, 0, 1, 0, 0, 0, 1]).attrs().is_err());
    assert!(Response(&[0, 0, 0, 16]).attrs().is_err());
}
