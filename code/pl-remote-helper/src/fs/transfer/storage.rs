//! Handle-relative paths. No operation follows a caller-controlled link.
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path},
};
#[cfg(windows)]
use std::{fs::OpenOptions, path::PathBuf};

pub(super) struct Directory {
    pub file: File,
    #[cfg(windows)]
    path: PathBuf,
    #[cfg(windows)]
    _ancestors: Vec<File>,
}

pub(super) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn random_id() -> io::Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(super) fn leaf(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 240
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "/\\:<>\"|?*".contains(c))
    {
        return Err(invalid("unsafe filename"));
    }
    let upper = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&upper.as_str())
        || upper.strip_prefix("COM").is_some_and(device_suffix)
        || upper.strip_prefix("LPT").is_some_and(device_suffix)
    {
        return Err(invalid("reserved device filename"));
    }
    Ok(())
}

fn device_suffix(value: &str) -> bool {
    matches!(
        value,
        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
    )
}

pub(super) fn public_leaf(name: &str) -> io::Result<()> {
    leaf(name)?;
    reject_private(name)
}

fn reject_private(name: &str) -> io::Result<()> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".part") || lower.contains("manifest") || lower.starts_with(".anywork-") {
        return Err(invalid("private transfer filename"));
    }
    Ok(())
}

fn native_leaf(name: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        leaf(name)
    }
    #[cfg(unix)]
    {
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
            Err(invalid("unsafe native path component"))
        } else {
            Ok(())
        }
    }
}

impl Directory {
    pub fn identity(&self) -> io::Result<String> {
        identity(&self.file)
    }

    pub fn private(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = self.file.metadata()?;
            // SAFETY: geteuid takes no arguments and has no memory preconditions.
            if metadata.mode() & 0o077 != 0 || metadata.uid() != unsafe { libc::geteuid() } {
                return Err(invalid(
                    "staging root must be owned by this user and mode 0700",
                ));
            }
        }
        Ok(())
    }
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid("transfer path must be absolute"));
        }
        #[cfg(unix)]
        {
            let mut dir = Self {
                file: File::open("/")?,
            };
            for component in path.components() {
                match component {
                    Component::RootDir => (),
                    Component::Normal(name) => {
                        let name = name
                            .to_str()
                            .ok_or_else(|| invalid("non UTF-8 directory"))?;
                        dir = dir.child(name, false)?;
                    }
                    _ => return Err(invalid("non-normal directory component")),
                }
            }
            Ok(dir)
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use std::path::Prefix;
            let mut current = PathBuf::new();
            let mut handles = Vec::new();
            for component in path.components() {
                match component {
                    Component::Prefix(prefix) => {
                        current.push(component);
                        // A verbatim disk prefix can report has_root() before its separator.
                        // Wait for RootDir; UNC share prefixes already name complete roots.
                        if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
                            continue;
                        }
                    }
                    Component::RootDir => current.push(component),
                    Component::Normal(_) if !handles.is_empty() => current.push(component),
                    _ => return Err(invalid("non-normal directory component")),
                }
                if !current.has_root() {
                    continue;
                }
                let file = OpenOptions::new()
                    .read(true)
                    .share_mode(3) // retain ancestors, disallow rename/deletion
                    .custom_flags(0x02000000 | 0x00200000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
                    .open(&current)?;
                let metadata = file.metadata()?;
                if !metadata.is_dir() || super::super::is_link_boundary(&metadata) {
                    return Err(invalid("directory is a link or reparse point"));
                }
                handles.push(file);
            }
            let file = handles.pop().ok_or_else(|| invalid("missing directory"))?;
            Ok(Self {
                file,
                path: current,
                _ancestors: handles,
            })
        }
    }

    pub fn parent(path: &str) -> io::Result<(Self, String)> {
        Self::parent_impl(path, false)
    }

    pub fn source_parent(path: &str) -> io::Result<(Self, String)> {
        Self::parent_impl(path, true)
    }

    fn parent_impl(path: &str, source: bool) -> io::Result<(Self, String)> {
        let path = Path::new(path);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("missing filename"))?;
        if source {
            native_leaf(name)?;
            reject_private(name)?;
        } else {
            public_leaf(name)?;
        }
        Ok((
            Self::open(path.parent().ok_or_else(|| invalid("missing parent"))?)?,
            name.into(),
        ))
    }

    pub fn child(&self, name: &str, create: bool) -> io::Result<Self> {
        native_leaf(name)?;
        #[cfg(unix)]
        {
            use std::os::fd::{AsRawFd, FromRawFd};
            let name = std::ffi::CString::new(name)?;
            if create {
                // SAFETY: parent handle and owned NUL-terminated name remain live.
                if unsafe { libc::mkdirat(self.file.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            // SAFETY: valid parent fd/name; successful fd ownership transfers to File once.
            let fd = unsafe {
                libc::openat(
                    self.file.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                file: unsafe { File::from_raw_fd(fd) },
            })
        }
        #[cfg(windows)]
        {
            let path = self.path.join(name);
            if create {
                std::fs::create_dir(&path)?;
            }
            Self::open(&path)
        }
    }

    pub fn open_file(&self, name: &str, write: bool, create: bool) -> io::Result<File> {
        native_leaf(name)?;
        #[cfg(unix)]
        let file = {
            use std::os::fd::{AsRawFd, FromRawFd};
            let name = std::ffi::CString::new(name)?;
            let flags = if write { libc::O_RDWR } else { libc::O_RDONLY }
                | if create {
                    libc::O_CREAT | libc::O_EXCL
                } else {
                    0
                }
                | libc::O_NOFOLLOW
                | libc::O_CLOEXEC
                | libc::O_NONBLOCK;
            // SAFETY: handle and CString are live; fd ownership is transferred only on success.
            let fd = unsafe { libc::openat(self.file.as_raw_fd(), name.as_ptr(), flags, 0o600) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            unsafe { File::from_raw_fd(fd) }
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            OpenOptions::new()
                .read(true)
                .write(write)
                .create_new(create)
                .custom_flags(0x00200000)
                .open(self.path.join(name))?
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || super::super::is_link_boundary(&metadata) {
            return Err(invalid("transfer object is not a regular file"));
        }
        Ok(file)
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        leaf(name)?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let name = std::ffi::CString::new(name)?;
            // SAFETY: live handle/name; flags=0 unlinks a leaf and never follows it.
            if unsafe { libc::unlinkat(self.file.as_raw_fd(), name.as_ptr(), 0) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            std::fs::remove_file(self.path.join(name))
        }
    }

    pub fn rename(&self, from: &str, to_dir: &Self, to: &str, replace: bool) -> io::Result<()> {
        leaf(from)?;
        leaf(to)?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let from = std::ffi::CString::new(from)?;
            let to = std::ffi::CString::new(to)?;
            let src = self.file.as_raw_fd();
            let dst = to_dir.file.as_raw_fd();
            // SAFETY: live directory descriptors and owned CStrings throughout the syscall;
            // no copy/delete fallback, so cross-volume publication fails.
            let result = unsafe {
                if replace {
                    libc::renameat(src, from.as_ptr(), dst, to.as_ptr()) as libc::c_long
                } else {
                    #[cfg(target_os = "linux")]
                    {
                        libc::syscall(
                            libc::SYS_renameat2,
                            src,
                            from.as_ptr(),
                            dst,
                            to.as_ptr(),
                            libc::RENAME_NOREPLACE,
                        )
                    }
                    #[cfg(target_os = "macos")]
                    {
                        libc::renameatx_np(src, from.as_ptr(), dst, to.as_ptr(), libc::RENAME_EXCL)
                            as libc::c_long
                    }
                }
            };
            if result == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            use windows::{
                Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW},
                core::PCWSTR,
            };
            let source_path = self.path.join(from);
            let target_path = to_dir.path.join(to);
            let source: Vec<u16> = crate::windows_path::extended_length(
                source_path
                    .to_str()
                    .ok_or_else(|| invalid("non UTF-8 rename source"))?,
            )
            .map_err(|error| invalid(&error.to_string()))?
            .encode_utf16()
            .chain(Some(0))
            .collect();
            let target: Vec<u16> = crate::windows_path::extended_length(
                target_path
                    .to_str()
                    .ok_or_else(|| invalid("non UTF-8 rename target"))?,
            )
            .map_err(|error| invalid(&error.to_string()))?
            .encode_utf16()
            .chain(Some(0))
            .collect();
            // SAFETY: owned NUL-terminated buffers outlive this synchronous call.
            // WRITE_THROUGH requests persistence; COPY_ALLOWED is deliberately absent.
            unsafe {
                MoveFileExW(
                    PCWSTR(source.as_ptr()),
                    PCWSTR(target.as_ptr()),
                    MOVE_FILE_FLAGS(8 | u32::from(replace)),
                )
            }
            .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
        }
    }

    pub fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.file.sync_all()
        }
        // Windows MoveFileEx/FlushFileBuffers and filesystem persistence have
        // distinct directory semantics; no portable directory flush exists.
        #[cfg(windows)]
        {
            Ok(())
        }
    }

    pub fn link(&self, from: &str, to: &str) -> io::Result<()> {
        leaf(from)?;
        leaf(to)?;
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let from = std::ffi::CString::new(from)?;
            let to = std::ffi::CString::new(to)?;
            // SAFETY: live parent handle and owned names; linkat does not follow the source.
            let result = unsafe {
                libc::linkat(
                    self.file.as_raw_fd(),
                    from.as_ptr(),
                    self.file.as_raw_fd(),
                    to.as_ptr(),
                    0,
                )
            };
            if result == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
        #[cfg(windows)]
        {
            std::fs::hard_link(self.path.join(from), self.path.join(to))
        }
    }

    pub fn read_json<T: serde::de::DeserializeOwned>(&self, name: &str) -> io::Result<T> {
        let mut bytes = Vec::new();
        self.open_file(name, false, false)?
            .take(64 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > 64 * 1024 {
            return Err(invalid("oversized private record"));
        }
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    }

    pub fn store<T: serde::Serialize>(
        &self,
        name: &str,
        value: &T,
        durable: bool,
    ) -> io::Result<()> {
        let temporary = format!("record-{}", random_id()?);
        let result = (|| {
            let mut file = self.open_file(&temporary, true, true)?;
            serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
            file.flush()?;
            if durable {
                file.sync_all()?;
            }
            drop(file);
            self.rename(&temporary, self, name, true)?;
            if durable {
                self.sync()?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = self.remove(&temporary);
        }
        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileVersion {
    pub identity: String,
    pub size: u64,
    pub modified_nanos: u128,
}

impl FileVersion {
    pub(super) fn of(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() || super::super::is_link_boundary(&metadata) {
            return Err(invalid("source is not a regular file"));
        }
        Ok(Self {
            identity: identity(file)?,
            size: metadata.len(),
            modified_nanos: metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_nanos(),
        })
    }
}

fn identity(file: &File) -> io::Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{
            Foundation::HANDLE,
            Storage::FileSystem::{FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx},
        };
        let mut information = FILE_ID_INFO::default();
        // SAFETY: the borrowed File owns a live handle; the initialized output
        // buffer has the exact requested size and remains live for this call.
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(file.as_raw_handle()),
                FileIdInfo,
                (&raw mut information).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))?;
        Ok(format!(
            "{}:{:02x?}",
            information.VolumeSerialNumber, information.FileId.Identifier
        ))
    }
}
