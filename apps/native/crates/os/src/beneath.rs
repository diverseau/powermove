//! Opens by folder handle (`openat` on Windows): a rename or a link swapped
//! in above the folder cannot lead later opens elsewhere, and a link where a
//! file or folder is expected is refused rather than followed.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, GENERIC_READ, GetLastError, HANDLE, OBJ_CASE_INSENSITIVE,
    RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, GetFileInformationByHandleEx,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

/// Opens the folder `path` itself, not what a link there leads to, as the
/// starting point of [`open_beneath`].
pub fn open_dir(path: &Path) -> io::Result<File> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    refuse_links(&dir)?;
    if !dir.metadata()?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, "not a folder"));
    }
    Ok(dir)
}

/// Opens `name` (one path component) inside the open folder `dir`.
/// `directory` asks for a folder; with `create` a missing folder is made.
pub fn open_beneath(dir: &File, name: &OsStr, directory: bool, create: bool) -> io::Result<File> {
    let wide: Vec<u16> = name.encode_wide().collect();
    let separator = |c: &u16| *c == u16::from(b'\\') || *c == u16::from(b'/') || *c == 0;
    if wide.is_empty() || wide.iter().any(separator) || name == "." || name == ".." {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a single path component",
        ));
    }
    let unicode = UNICODE_STRING {
        Length: (wide.len() * 2) as u16,
        MaximumLength: (wide.len() * 2) as u16,
        Buffer: wide.as_ptr() as *mut u16,
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.as_raw_handle(),
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: an all-zero IO_STATUS_BLOCK is valid output storage.
    let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    let kind = if directory {
        FILE_DIRECTORY_FILE
    } else {
        FILE_NON_DIRECTORY_FILE
    };
    let disposition = if create && directory {
        FILE_OPEN_IF
    } else {
        FILE_OPEN
    };
    // SAFETY: every pointer is to live local storage for the call; the
    // handle is owned by the File made from it below.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            // Synchronous I/O needs SYNCHRONIZE asked for by name.
            GENERIC_READ | SYNCHRONIZE,
            &attributes,
            &mut status_block,
            std::ptr::null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            disposition,
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 {
        // SAFETY: a plain conversion of a status code.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    // SAFETY: NtCreateFile succeeded, so the handle is open and ours.
    let file = unsafe { File::from_raw_handle(handle as _) };
    refuse_links(&file)?;
    Ok(file)
}

/// Opens the absolute `path` one component at a time from its volume's root,
/// each beneath the last, refusing links along the way.
pub fn open_path(path: &Path, directory: bool) -> io::Result<File> {
    use std::path::Component;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "absolute path required");
    let mut components = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
        (components.next(), components.next())
    else {
        return Err(invalid());
    };
    let mut root = prefix.as_os_str().to_owned();
    root.push("\\");
    let parts = components.collect::<Vec<_>>();
    let mut current = open_dir(Path::new(&root))?;
    for (i, part) in parts.iter().enumerate() {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        let is_dir = i + 1 < parts.len() || directory;
        current = open_beneath(&current, name, is_dir, false)?;
    }
    Ok(current)
}

/// One name in a folder: what it is (a link is neither file nor folder) and
/// its length in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub file: bool,
    pub directory: bool,
    pub bytes: u64,
}

/// The names in the open folder `dir` (not `.` or `..`) and whether each is
/// a folder, read through the handle without resolving its path again. A
/// link to a folder is not a folder here, as `d_type` says.
pub fn list_dir(dir: &File) -> io::Result<Vec<(String, bool)>> {
    Ok(entries(dir)?
        .into_iter()
        .map(|e| (e.name, e.directory))
        .collect())
}

/// [`list_dir`] with each entry's kind and length.
pub fn entries(dir: &File) -> io::Result<Vec<Entry>> {
    // u64 storage keeps the records aligned.
    let mut buffer = vec![0u64; 8192];
    let mut out = Vec::new();
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is writable for its stated length in bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
            )
        };
        if ok == 0 {
            // SAFETY: reads the calling thread's last error.
            if unsafe { GetLastError() } == ERROR_NO_MORE_FILES {
                break;
            }
            return Err(io::Error::last_os_error());
        }
        class = FileFullDirectoryInfo;
        let base = buffer.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        loop {
            // SAFETY: the system wrote whole records chained by
            // NextEntryOffset within the buffer; each name is
            // FileNameLength bytes long.
            let (next, name, attributes, bytes) = unsafe {
                let entry = base.add(offset).cast::<FILE_FULL_DIR_INFO>();
                let name = std::slice::from_raw_parts(
                    std::ptr::addr_of!((*entry).FileName).cast::<u16>(),
                    (*entry).FileNameLength as usize / 2,
                );
                (
                    (*entry).NextEntryOffset,
                    String::from_utf16_lossy(name),
                    (*entry).FileAttributes,
                    (*entry).EndOfFile.max(0) as u64,
                )
            };
            if name != "." && name != ".." {
                let link = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                let folder = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                out.push(Entry {
                    name,
                    file: !link && !folder,
                    directory: !link && folder,
                    bytes,
                });
            }
            if next == 0 {
                break;
            }
            offset += next as usize;
        }
    }
    Ok(out)
}

/// Fails for a link (any reparse point), as `O_NOFOLLOW` does.
fn refuse_links(file: &File) -> io::Result<()> {
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        // ERROR_STOPPED_ON_SYMLINK, std's FilesystemLoop (ELOOP).
        return Err(io::Error::from_raw_os_error(681));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn opens_and_lists_beneath_a_folder_handle() {
        let root = std::env::temp_dir().join(format!("pm-os-beneath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/file.txt"), b"x").unwrap();
        let dir = open_dir(&root).unwrap();
        let a = open_beneath(&dir, "a".as_ref(), true, false).unwrap();
        let mut names = list_dir(&a).unwrap();
        names.sort();
        assert_eq!(names, vec![("file.txt".to_string(), false)]);
        let made = open_beneath(&a, "new".as_ref(), true, true).unwrap();
        assert!(made.metadata().unwrap().is_dir());
        assert!(open_beneath(&dir, "..".as_ref(), true, false).is_err());
        assert!(open_beneath(&a, "file.txt".as_ref(), false, false).is_ok());
        assert!(open_beneath(&a, "file.txt".as_ref(), true, false).is_err());
        let canonical = std::fs::canonicalize(root.join("a/file.txt")).unwrap();
        let canonical = canonical.to_str().unwrap();
        let plain = PathBuf::from(canonical.strip_prefix(r"\\?\").unwrap_or(canonical));
        assert!(plain.to_str().unwrap().as_bytes()[1] == b':', "{plain:?}");
        assert!(
            open_path(&plain, false)
                .unwrap()
                .metadata()
                .unwrap()
                .is_file()
        );
        drop((a, made, dir));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
