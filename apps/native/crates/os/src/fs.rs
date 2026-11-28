//! Files: identity, stamps, advisory locks, positioned reads, owner-only
//! modes and opens that refuse links.
//!
//! A file's identity (`dev`, `ino`) comes from [`identity`] or
//! [`file_identity`], never from a `Metadata`: Windows keeps a file's index
//! out of the metadata std returns.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(unix)]
pub use std::os::unix::fs::{DirBuilderExt, FileExt, PermissionsExt};

/// A file's modification and status-change times, as Unix seconds and
/// nanoseconds. Windows has no status-change time in its metadata: the
/// last write stands for both.
pub trait MetadataExt {
    fn mtime(&self) -> i64;
    fn mtime_nsec(&self) -> i64;
    fn ctime(&self) -> i64;
    fn ctime_nsec(&self) -> i64;
}

#[cfg(unix)]
impl MetadataExt for std::fs::Metadata {
    fn mtime(&self) -> i64 {
        std::os::unix::fs::MetadataExt::mtime(self)
    }
    fn mtime_nsec(&self) -> i64 {
        std::os::unix::fs::MetadataExt::mtime_nsec(self)
    }
    fn ctime(&self) -> i64 {
        std::os::unix::fs::MetadataExt::ctime(self)
    }
    fn ctime_nsec(&self) -> i64 {
        std::os::unix::fs::MetadataExt::ctime_nsec(self)
    }
}

#[cfg(windows)]
impl MetadataExt for std::fs::Metadata {
    fn mtime(&self) -> i64 {
        unix_time(std::os::windows::fs::MetadataExt::last_write_time(self)).0
    }
    fn mtime_nsec(&self) -> i64 {
        unix_time(std::os::windows::fs::MetadataExt::last_write_time(self)).1
    }
    fn ctime(&self) -> i64 {
        self.mtime()
    }
    fn ctime_nsec(&self) -> i64 {
        self.mtime_nsec()
    }
}

/// A FILETIME (100 ns ticks since 1601) as Unix seconds and nanoseconds.
#[cfg(windows)]
fn unix_time(ticks: u64) -> (i64, i64) {
    const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    let since = ticks as i64 - UNIX_EPOCH_TICKS;
    (
        since.div_euclid(10_000_000),
        since.rem_euclid(10_000_000) * 100,
    )
}

/// Owner-only modes and opens that refuse links, for `OpenOptions`.
pub trait OpenOptionsExt {
    /// The mode a new file is made with (Unix; Windows files inherit their
    /// folder's access).
    fn mode(&mut self, mode: u32) -> &mut Self;
    /// Opens the link itself rather than what it leads to (`O_NOFOLLOW`).
    fn nofollow(&mut self) -> &mut Self;
    /// Does not wait for a pipe or device to open (`O_NONBLOCK`).
    fn nonblock(&mut self) -> &mut Self;
}

impl OpenOptionsExt for OpenOptions {
    #[cfg(unix)]
    fn mode(&mut self, mode: u32) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::mode(self, mode)
    }
    #[cfg(windows)]
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
    #[cfg(unix)]
    fn nofollow(&mut self) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::custom_flags(self, libc::O_NOFOLLOW)
    }
    #[cfg(windows)]
    fn nofollow(&mut self) -> &mut Self {
        std::os::windows::fs::OpenOptionsExt::custom_flags(
            self,
            windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
        )
    }
    #[cfg(unix)]
    fn nonblock(&mut self) -> &mut Self {
        std::os::unix::fs::OpenOptionsExt::custom_flags(self, libc::O_NONBLOCK)
    }
    #[cfg(windows)]
    fn nonblock(&mut self) -> &mut Self {
        self
    }
}

/// Unix permission bits. On Windows a read-only file reads as `0o444`, any
/// other as `0o666`.
#[cfg(windows)]
pub trait PermissionsExt {
    fn mode(&self) -> u32;
}

#[cfg(windows)]
impl PermissionsExt for std::fs::Permissions {
    fn mode(&self) -> u32 {
        if self.readonly() { 0o444 } else { 0o666 }
    }
}

/// The mode a new folder is made with (Unix only).
#[cfg(windows)]
pub trait DirBuilderExt {
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[cfg(windows)]
impl DirBuilderExt for DirBuilder {
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
}

/// Reads and writes at an offset, without moving a shared cursor.
#[cfg(windows)]
pub trait FileExt {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize>;
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
                Ok(0) => break,
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if buf.is_empty() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "failed to fill whole buffer",
            ))
        }
    }
    fn write_all_at(&self, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.write_at(buf, offset) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    buf = &buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
impl FileExt for File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(self, buf, offset)
    }
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_write(self, buf, offset)
    }
}

/// Sets `path`'s permission bits (Unix; nothing on Windows, where files
/// inherit their folder's access).
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    return std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    #[cfg(windows)]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// [`set_mode`] for an open file.
pub fn set_file_mode(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    return file.set_permissions(std::fs::Permissions::from_mode(mode));
    #[cfg(windows)]
    {
        let _ = (file, mode);
        Ok(())
    }
}

/// The device and file number of what `path` names (a link itself, not its
/// target): equal for two names of one file, different once it is replaced.
pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
    identity_of(path, false)
}

fn identity_of(path: &Path, follow: bool) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = if follow {
            std::fs::metadata(path)?
        } else {
            std::fs::symlink_metadata(path)?
        };
        Ok((m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let flags = if follow {
            FILE_FLAG_BACKUP_SEMANTICS
        } else {
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        };
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(flags)
            .open(path)?;
        file_identity(&file)
    }
}

/// A file's metadata with its device and file number, for comparing what a
/// name leads to over time. Reads as the `Metadata` it holds.
#[derive(Clone, Debug)]
pub struct Stat {
    meta: std::fs::Metadata,
    dev: u64,
    ino: u64,
    nlink: u64,
    blocks: u64,
}

impl Stat {
    pub fn dev(&self) -> u64 {
        self.dev
    }
    pub fn ino(&self) -> u64 {
        self.ino
    }
    /// How many names the file has (hard links).
    pub fn nlink(&self) -> u64 {
        self.nlink
    }
    /// The space the file takes on disk, in 512-byte blocks.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }
}

impl std::ops::Deref for Stat {
    type Target = std::fs::Metadata;
    fn deref(&self) -> &std::fs::Metadata {
        &self.meta
    }
}

/// [`Stat`] of what `path` names, the link itself rather than its target
/// (`lstat`).
pub fn lstat(path: &Path) -> io::Result<Stat> {
    stat_of(path, false)
}

/// [`Stat`] of the file `path` leads to (`stat`).
pub fn stat(path: &Path) -> io::Result<Stat> {
    stat_of(path, true)
}

fn stat_of(path: &Path, follow: bool) -> io::Result<Stat> {
    #[cfg(unix)]
    {
        let meta = if follow {
            std::fs::metadata(path)?
        } else {
            std::fs::symlink_metadata(path)?
        };
        Ok(unix_stat(meta))
    }
    #[cfg(windows)]
    {
        let meta = if follow {
            std::fs::metadata(path)?
        } else {
            std::fs::symlink_metadata(path)?
        };
        let file = open_attributes(path, follow)?;
        windows_stat(meta, &file)
    }
}

#[cfg(unix)]
fn unix_stat(meta: std::fs::Metadata) -> Stat {
    use std::os::unix::fs::MetadataExt;
    Stat {
        dev: meta.dev(),
        ino: meta.ino(),
        nlink: meta.nlink(),
        blocks: meta.blocks(),
        meta,
    }
}

#[cfg(windows)]
fn open_attributes(path: &Path, follow: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    let flags = if follow {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(flags)
        .open(path)
}

/// The volume, file index and link count of an open file, and the space it
/// takes on disk (its allocation size, in 512-byte blocks as `st_blocks`).
#[cfg(windows)]
fn windows_stat(meta: std::fs::Metadata, file: &File) -> io::Result<Stat> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_STANDARD_INFO, FileStandardInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let mut standard: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle and storage of the sizes given for the answers.
    unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), &mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        if GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            &mut standard as *mut _ as *mut _,
            size_of::<FILE_STANDARD_INFO>() as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(Stat {
        meta,
        dev: u64::from(info.dwVolumeSerialNumber),
        ino: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        nlink: u64::from(info.nNumberOfLinks),
        blocks: (standard.AllocationSize.max(0) as u64).div_ceil(512),
    })
}

/// [`Stat`] of an open file (`fstat`).
pub fn fstat(file: &File) -> io::Result<Stat> {
    let meta = file.metadata()?;
    #[cfg(unix)]
    return Ok(unix_stat(meta));
    #[cfg(windows)]
    windows_stat(meta, file)
}

/// [`identity`] for an open file.
pub fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata()?;
        Ok((m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a live handle and storage for the answer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        ))
    }
}

/// Takes the advisory exclusive lock on the open file without waiting; held
/// until [`unlock`] or the last handle to this open closes. Another holder
/// is an error of kind `WouldBlock`. Like `flock`, it belongs to the open
/// file, so a second open in this process does not share it.
///
/// Windows locks a byte range far past any content, so reads and writes of
/// the file through other handles still go through.
pub fn try_lock(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a live descriptor; flock has no other preconditions.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_LOCK_VIOLATION};
        use windows_sys::Win32::Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        };
        let mut overlapped = lock_range();
        // SAFETY: a live handle; the OVERLAPPED outlives the call, which
        // returns at once (FAIL_IMMEDIATELY).
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return Err(match e.raw_os_error().map(|c| c as u32) {
                Some(ERROR_LOCK_VIOLATION | ERROR_IO_PENDING) => {
                    io::Error::new(io::ErrorKind::WouldBlock, e)
                }
                _ => e,
            });
        }
        Ok(())
    }
}

/// Releases [`try_lock`]'s lock.
pub fn unlock(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        loop {
            // SAFETY: a live descriptor.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) } == 0 {
                return Ok(());
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
        let mut overlapped = lock_range();
        // SAFETY: a live handle and the range try_lock took.
        if unsafe { UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut overlapped) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// The one byte [`try_lock`] locks, past the end of any real file.
#[cfg(windows)]
fn lock_range() -> windows_sys::Win32::System::IO::OVERLAPPED {
    let mut overlapped: windows_sys::Win32::System::IO::OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.Offset = 0xFFFF_FFFE;
    overlapped.Anonymous.Anonymous.OffsetHigh = 0x7FFF_FFFF;
    overlapped
}

/// Hides `path` from the file browser (Finder's hidden flag; Windows' hidden
/// attribute). A failure leaves it visible.
pub fn hide(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) {
            // SAFETY: a valid C path.
            unsafe { libc::chflags(c.as_ptr(), libc::UF_HIDDEN) };
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
        };
        let wide = wide(path);
        // SAFETY: a NUL-terminated wide path.
        unsafe {
            let attributes = GetFileAttributesW(wide.as_ptr());
            if attributes != INVALID_FILE_ATTRIBUTES {
                SetFileAttributesW(wide.as_ptr(), attributes | FILE_ATTRIBUTE_HIDDEN);
            }
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// `path` as a NUL-terminated wide string.
#[cfg(windows)]
pub(crate) fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Whether `meta` describes something this user owns that nobody else can
/// read or write. Windows grants access by ACL, not mode bits; a folder in
/// the user's profile is theirs alone, so it answers yes.
pub fn owned_privately(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
    }
    #[cfg(windows)]
    {
        let _ = meta;
        true
    }
}

/// Makes `dir` and its parents, readable by its owner only (Unix).
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;
    set_mode(dir, 0o700)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_excludes_a_second_open_and_not_reads() {
        let path = std::env::temp_dir().join(format!("pm-os-lock-{}", std::process::id()));
        std::fs::write(&path, b"record").unwrap();
        let a = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let b = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        try_lock(&a).unwrap();
        assert_eq!(try_lock(&b).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(std::fs::read(&path).unwrap(), b"record");
        unlock(&a).unwrap();
        try_lock(&b).unwrap();
        drop((a, b));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn identity_follows_the_file_not_the_name() {
        let dir = std::env::temp_dir().join(format!("pm-os-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, b"1").unwrap();
        std::fs::write(&b, b"2").unwrap();
        let first = identity(&a).unwrap();
        assert_eq!(first, file_identity(&File::open(&a).unwrap()).unwrap());
        assert_ne!(first, identity(&b).unwrap());
        std::fs::rename(&b, &a).unwrap();
        assert_ne!(first, identity(&a).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Where the open file or folder is now: its path follows renames and moves
/// on its volume, as the handle does.
pub fn handle_path(file: &File) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = [0u8; 1024];
        // SAFETY: F_GETPATH writes at most MAXPATHLEN bytes to this live buffer.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, bytes.as_mut_ptr()) } != 0 {
            return None;
        }
        let end = bytes.iter().position(|b| *b == 0)?;
        Some(std::ffi::OsString::from_vec(bytes[..end].to_vec()).into())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::fd::AsRawFd;
        std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
        let mut name = vec![0u16; 1024];
        // SAFETY: a live handle and a buffer of the length given.
        let len = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), name.len() as u32, 0)
        } as usize;
        if len == 0 || len >= name.len() {
            return None;
        }
        let path = String::from_utf16_lossy(&name[..len]);
        // `\?\C:\…` back to `C:\…`; a UNC share stays verbatim.
        let path = path
            .strip_prefix(r"\?\")
            .filter(|p| !p.starts_with("UNC"))
            .unwrap_or(&path);
        Some(path.into())
    }
}

/// Makes `path` (a file or a folder) durable, as `File::open(path)?.sync_all()`
/// does on Unix. Windows flushes only a file opened for writing (a read-only
/// handle is refused), and NTFS journals a folder's entries itself (a folder
/// cannot be opened as a file), so a folder is durable once its rename or
/// creation returned.
pub fn sync_path(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref();
    #[cfg(windows)]
    {
        if path.is_dir() {
            return Ok(());
        }
        match std::fs::OpenOptions::new().write(true).open(path) {
            Ok(file) => file.sync_all(),
            // A read-only file holds no writes of ours to flush.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(()),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(windows))]
    {
        std::fs::File::open(path)?.sync_all()
    }
}
