//! Handle-relative Windows directory creation and private staging DACL verification.
use std::{
    ffi::{OsStr, c_void},
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf},
    ptr,
};

use super::directories::Mode;
use anyhow::{Result, ensure};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_IF,
            FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::{
        Foundation::{LocalFree, RtlNtStatusToDosError, UNICODE_STRING},
        Security::{
            ACL,
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
            PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_TRAVERSE, FileDispositionInfo, READ_CONTROL, SYNCHRONIZE,
            SetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

struct Descriptor(PSECURITY_DESCRIPTOR);
impl Drop for Descriptor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the descriptor was allocated by a Windows security API using LocalAlloc.
            unsafe { LocalFree(self.0.cast::<c_void>()) };
        }
    }
}

fn open_existing(anchor: &Path) -> Result<File> {
    let mut parts = anchor.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        anyhow::bail!("missing transfer volume");
    };
    ensure!(
        parts.next() == Some(Component::RootDir),
        "transfer owner path must be absolute"
    );
    let mut volume = PathBuf::from(prefix.as_os_str());
    volume.push(r"\");
    let mut current = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(volume)?;
    verify_directory(&current)?;
    for part in parts {
        current = open_child(&current, part, false, None)?;
    }
    Ok(current)
}

pub(super) fn prepare_directories(anchor: &Path, relative: &Path, mode: Mode) -> Result<()> {
    let mut current = open_existing(anchor)?;
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let private = parts.peek().is_none() && matches!(mode, Mode::Private);
        let descriptor = private.then(private_descriptor).transpose()?;
        current = open_child(&current, part, true, descriptor.as_ref())?;
        if let Some(descriptor) = descriptor {
            verify_private(&current, &descriptor)?;
        }
    }
    Ok(())
}

pub(super) fn remove_proof(path: &Path) -> Result<()> {
    let directory = open_existing(path)?;
    let proof = open_entry(
        &directory,
        Component::Normal(OsStr::new("proof")),
        false,
        None,
        true,
    )?;
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: proof owns the non-reparse file handle, and info is the correct initialized layout.
    if unsafe {
        SetFileInformationByHandle(
            proof.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

fn open_child(
    parent: &File,
    part: Component<'_>,
    create: bool,
    acl: Option<&Descriptor>,
) -> Result<File> {
    open_entry(parent, part, create, acl, false)
}

fn open_entry(
    parent: &File,
    part: Component<'_>,
    create: bool,
    acl: Option<&Descriptor>,
    deletion: bool,
) -> Result<File> {
    let Component::Normal(name) = part else {
        anyhow::bail!("invalid transfer directory component");
    };
    let mut units: Vec<u16> = OsStr::encode_wide(name).collect();
    ensure!(
        !units.iter().any(|&unit| matches!(unit, 0 | 58 | 92 | 47)),
        "invalid transfer directory name"
    );
    let length = u16::try_from(units.len().checked_mul(2).expect("UTF-16 vector size"))?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: units.as_mut_ptr(),
    };
    // OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE, documented OBJECT_ATTRIBUTES flags.
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        ObjectName: &name,
        RootDirectory: parent.as_raw_handle(),
        Attributes: 0x1040,
        SecurityDescriptor: acl.map_or(ptr::null(), |acl| acl.0.cast()),
        SecurityQualityOfService: ptr::null(),
    };
    let mut handle = ptr::null_mut();
    let mut io_status = IO_STATUS_BLOCK::default();
    let access = FILE_READ_ATTRIBUTES
        | SYNCHRONIZE
        | if deletion { DELETE } else { FILE_TRAVERSE }
        | if acl.is_some() { READ_CONTROL } else { 0 };
    let kind = if deletion {
        FILE_NON_DIRECTORY_FILE
    } else {
        FILE_DIRECTORY_FILE
    };
    // SAFETY: the parent is a live directory. The counted UTF-16 name, optional ACL,
    // attributes and writable outputs all remain live for the synchronous call.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut io_status,
            ptr::null(),
            FILE_ATTRIBUTE_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            if create { FILE_OPEN_IF } else { FILE_OPEN },
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            ptr::null(),
            0,
        )
    };
    if status < 0 {
        // SAFETY: converts a value returned by NtCreateFile without dereferencing memory.
        return Err(
            io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32).into(),
        );
    }
    // SAFETY: a successful call returns a fresh owned handle, transferred only here.
    let directory = unsafe { File::from_raw_handle(handle) };
    if deletion {
        let metadata = directory.metadata()?;
        ensure!(
            metadata.is_file() && !pl_tool::workspace::path_safety::is_link_or_reparse(&metadata),
            "invalid transfer proof"
        );
    } else {
        verify_directory(&directory)?;
    }
    Ok(directory)
}

fn verify_directory(directory: &File) -> Result<()> {
    let metadata = directory.metadata()?;
    ensure!(
        metadata.is_dir() && !pl_tool::workspace::path_safety::is_link_or_reparse(&metadata),
        "transfer directory is not a normal directory"
    );
    Ok(())
}

fn private_descriptor() -> Result<Descriptor> {
    let sddl: Vec<u16> = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)\0"
        .encode_utf16()
        .collect();
    let mut expected = Descriptor(ptr::null_mut());
    // SAFETY: sddl is terminated and the out pointer belongs to an initialized Descriptor.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut expected.0,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok(expected)
}

fn verify_private(directory: &File, expected: &Descriptor) -> Result<()> {
    let mut actual = Descriptor(ptr::null_mut());
    // SAFETY: the directory handle and descriptor output remain live. Other outputs are optional and omitted.
    let status = unsafe {
        GetSecurityInfo(
            directory.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut actual.0,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32).into());
    }
    let mut control = 0;
    let mut revision = 0;
    // SAFETY: actual is the live descriptor returned by the successful query, with writable outputs.
    if unsafe { GetSecurityDescriptorControl(actual.0, &mut control, &mut revision) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        control & SE_DACL_PROTECTED != 0 && dacl(&actual)? == dacl(expected)?,
        "private transfer directory does not have the owner-only ACL"
    );
    Ok(())
}

fn dacl(descriptor: &Descriptor) -> Result<&[u8]> {
    let mut present = 0;
    let mut defaulted = 0;
    let mut acl: *mut ACL = ptr::null_mut();
    // SAFETY: descriptor owns a live, initialized OS descriptor and outputs are valid for writes.
    if unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted) }
        == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    ensure!(
        present != 0 && !acl.is_null(),
        "private transfer DACL missing"
    );
    // SAFETY: on success, the non-null ACL and its recorded size describe initialized memory
    // inside the live descriptor. The resulting borrow ends before Descriptor frees it.
    Ok(unsafe { std::slice::from_raw_parts(acl.cast::<u8>(), usize::from((*acl).AclSize)) })
}
