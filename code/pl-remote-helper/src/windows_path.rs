//! Lexical Windows path rules shared by target I/O, authorization comparisons
//! and Shell-facing paths.
//!
//! `typed-path` owns cross-platform Windows syntax parsing; `dunce` remains the
//! simplification boundary for canonical paths. This module keeps only the
//! domain rules providers do not supply: extended-length construction,
//! ambiguity rejection, Shell budget and equivalent-prefix comparison.

use std::fmt;
use std::path::Path;

use typed_path::{Utf8WindowsComponent, Utf8WindowsPath, Utf8WindowsPrefix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsPathKind {
    Relative,
    DriveRelative,
    RootRelative,
    DriveAbsolute,
    Unc,
    VerbatimDrive,
    VerbatimUnc,
    VerbatimOther,
    Device,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsPathError {
    Nul,
    NotAbsolute,
    DeviceNamespace,
    IncompleteUnc,
    ForwardSlashInVerbatim,
    InvalidComponent,
    MissingVerbatimRoot,
}

impl fmt::Display for WindowsPathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Nul => "NUL in Windows path",
            Self::NotAbsolute => "Windows path must be absolute",
            Self::DeviceNamespace => "Windows device path is not a file path",
            Self::IncompleteUnc => "UNC path requires a server and share",
            Self::ForwardSlashInVerbatim => "forward slash in verbatim Windows path",
            Self::InvalidComponent => "ambiguous Windows path component",
            Self::MissingVerbatimRoot => "missing verbatim Windows root",
        })
    }
}

impl std::error::Error for WindowsPathError {}

/// Classifies a Windows path spelling without touching the filesystem.
pub fn classify(path: &str) -> WindowsPathKind {
    if path.is_empty() {
        return WindowsPathKind::Relative;
    }
    if path.starts_with(r"\??\") {
        return WindowsPathKind::Device;
    }
    let mut components = Utf8WindowsPath::new(path).components();
    let Some(first) = components.next() else {
        return WindowsPathKind::Relative;
    };
    match first {
        Utf8WindowsComponent::Prefix(prefix) => match prefix.kind() {
            Utf8WindowsPrefix::Disk(_) => match components.next() {
                Some(Utf8WindowsComponent::RootDir) => WindowsPathKind::DriveAbsolute,
                _ => WindowsPathKind::DriveRelative,
            },
            Utf8WindowsPrefix::UNC(_, _) => WindowsPathKind::Unc,
            Utf8WindowsPrefix::VerbatimDisk(_) => WindowsPathKind::VerbatimDrive,
            Utf8WindowsPrefix::VerbatimUNC(_, _) => WindowsPathKind::VerbatimUnc,
            Utf8WindowsPrefix::Verbatim(_) => WindowsPathKind::VerbatimOther,
            Utf8WindowsPrefix::DeviceNS(_) => WindowsPathKind::Device,
        },
        Utf8WindowsComponent::RootDir => WindowsPathKind::RootRelative,
        _ => WindowsPathKind::Relative,
    }
}

/// Converts an ordinary absolute drive/UNC spelling (or a valid existing
/// verbatim spelling) into the extended-length form used at Win32 I/O and
/// process-launch boundaries. Device namespaces, relative forms and ambiguous
/// components are rejected rather than rewritten into a different object.
pub fn extended_length(path: &str) -> Result<String, WindowsPathError> {
    if path.contains('\0') {
        return Err(WindowsPathError::Nul);
    }
    if path.starts_with(r"\??\") {
        return Err(WindowsPathError::DeviceNamespace);
    }
    if path
        .split(['/', '\\'])
        .any(|segment| matches!(segment, "." | ".."))
    {
        return Err(WindowsPathError::InvalidComponent);
    }
    let components: Vec<_> = Utf8WindowsPath::new(path).components().collect();
    let Some(Utf8WindowsComponent::Prefix(prefix)) = components.first() else {
        return Err(WindowsPathError::NotAbsolute);
    };
    match prefix.kind() {
        Utf8WindowsPrefix::Disk(_) => {
            if components.get(1) != Some(&Utf8WindowsComponent::RootDir) {
                return Err(WindowsPathError::NotAbsolute);
            }
            let names = checked_components(&components[2..])?;
            let drive = prefix.as_str().replace('/', "\\");
            Ok(format!(r"\\?\{}\{}", drive, names.join("\\")))
        }
        Utf8WindowsPrefix::UNC(server, share) => {
            if server.is_empty() || share.is_empty() {
                return Err(WindowsPathError::IncompleteUnc);
            }
            let names = checked_components(&components[1..])?;
            let mut result = format!(r"\\?\UNC\{server}\{share}");
            if !names.is_empty() {
                result.push('\\');
                result.push_str(&names.join("\\"));
            }
            Ok(result)
        }
        Utf8WindowsPrefix::VerbatimDisk(_) => {
            reject_verbatim_slash(path)?;
            checked_components(&components[1..])?;
            Ok(path.to_owned())
        }
        Utf8WindowsPrefix::VerbatimUNC(server, share) => {
            reject_verbatim_slash(path)?;
            if server.is_empty() || share.is_empty() {
                return Err(WindowsPathError::IncompleteUnc);
            }
            checked_components(&components[1..])?;
            Ok(path.to_owned())
        }
        Utf8WindowsPrefix::Verbatim(root) => {
            reject_verbatim_slash(path)?;
            if root.is_empty() {
                return Err(WindowsPathError::MissingVerbatimRoot);
            }
            checked_components(&components[1..])?;
            Ok(path.to_owned())
        }
        Utf8WindowsPrefix::DeviceNS(_) => Err(WindowsPathError::DeviceNamespace),
    }
}

/// Returns whether a UTF-16 path spelling fits the legacy 260-unit budget used
/// for Shell/Explorer and third-party program arguments. This is separately
/// tested from Win32 I/O extended-length support.
pub fn fits_windows_shell_length(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().count() < 260
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}

/// True for a single portable Windows filename component, including reserved
/// device names and trailing dot/space rejection. Used before projecting remote
/// POSIX names onto a Windows host path.
pub fn is_windows_file_component_name(name: &str) -> bool {
    if matches!(name, "" | "." | "..")
        || name.contains(['\\', '/', '\0'])
        || name.chars().any(char::is_control)
        || name.contains([':', '<', '>', '"', '|', '?', '*'])
        || name.ends_with([' ', '.'])
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Compares complete Windows components and volume/share identities without
/// changing I/O spellings, folding case or resolving `..`. Callers keep their
/// own absolute-path and authorization checks.
pub fn strip_windows_equivalent_prefix<'a>(path: &'a Path, base: &Path) -> Option<&'a Path> {
    use std::path::{Component, Prefix};

    let mut candidate = path.components();
    for expected in base.components() {
        let actual = candidate.next()?;
        let same = match (expected, actual) {
            (Component::Prefix(expected), Component::Prefix(actual)) => {
                match (expected.kind(), actual.kind()) {
                    (
                        Prefix::Disk(a) | Prefix::VerbatimDisk(a),
                        Prefix::Disk(b) | Prefix::VerbatimDisk(b),
                    ) => a == b,
                    (
                        Prefix::UNC(a, b) | Prefix::VerbatimUNC(a, b),
                        Prefix::UNC(c, d) | Prefix::VerbatimUNC(c, d),
                    ) => a == c && b == d,
                    (a, b) => a == b,
                }
            }
            (expected, actual) => expected == actual,
        };
        if !same {
            return None;
        }
    }
    Some(candidate.as_path())
}

/// Comparison-only Windows spelling used by workspace containment: strips the
/// verbatim prefix, normalizes separators, trims trailing separators and folds
/// ASCII case. Never pass the result to I/O or authorization identity checks.
pub fn comparable_windows_spelling(path: &Path) -> String {
    normalize_windows_verbatim_spelling(&path.to_string_lossy())
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Removes a verbatim prefix for a system boundary that requires a drive or UNC
/// display/URL spelling. Not a general path simplification.
pub fn strip_windows_verbatim_prefix(path: &str) -> String {
    normalize_windows_verbatim_spelling(path)
}

fn normalize_windows_verbatim_spelling(path: &str) -> String {
    if let Some(path) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{path}")
    } else if let Some(path) = path.strip_prefix(r"\\?\") {
        path.to_owned()
    } else {
        path.to_owned()
    }
}

fn reject_verbatim_slash(path: &str) -> Result<(), WindowsPathError> {
    if path.contains('/') {
        Err(WindowsPathError::ForwardSlashInVerbatim)
    } else {
        Ok(())
    }
}

fn checked_components<'a>(
    components: &[Utf8WindowsComponent<'a>],
) -> Result<Vec<&'a str>, WindowsPathError> {
    let mut names = Vec::new();
    let mut rooted = false;
    for component in components {
        match component {
            Utf8WindowsComponent::RootDir if !rooted => rooted = true,
            Utf8WindowsComponent::Normal(name) if valid_component(name) => names.push(*name),
            _ => return Err(WindowsPathError::InvalidComponent),
        }
    }
    Ok(names)
}

fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|character| character.is_control() || "/:<>\"|?*".contains(character))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_windows_path_kinds() {
        use WindowsPathKind::*;
        for (path, kind) in [
            (r"C:\staging\record", DriveAbsolute),
            ("c:/staging/record", DriveAbsolute),
            ("C:relative", DriveRelative),
            (r"\root-relative", RootRelative),
            (r"\\server\share\record", Unc),
            (r"\\?\C:\staging\record", VerbatimDrive),
            (r"\\?\UNC\server\share\record", VerbatimUnc),
            (r"\\?\Volume{1234}\record", VerbatimOther),
            (r"\\.\C:\device", Device),
            (r"\??\C:\device", Device),
            ("relative", Relative),
            ("", Relative),
        ] {
            assert_eq!(classify(path), kind, "{path}");
        }
    }

    #[test]
    fn extended_length_covers_drive_unc_verbatim_and_long_paths() {
        for (input, expected) in [
            (r"C:\staging\record", r"\\?\C:\staging\record"),
            ("c:/staging//record", r"\\?\c:\staging\record"),
            (
                r"\\server\share\staging\record",
                r"\\?\UNC\server\share\staging\record",
            ),
            (r"\\?\C:\staging\record", r"\\?\C:\staging\record"),
            (
                r"\\?\UNC\server\share\record",
                r"\\?\UNC\server\share\record",
            ),
            (r"\\?\Volume{1234}\record", r"\\?\Volume{1234}\record"),
        ] {
            assert_eq!(extended_length(input).unwrap(), expected, "{input}");
        }
        let root = format!(r"C:\{}", "a".repeat(165));
        assert!(root.encode_utf16().count() < 260);
        let record = format!(r"{}\{}\record-{}", root, "b".repeat(48), "c".repeat(48));
        assert!(record.encode_utf16().count() > 260);
        assert_eq!(extended_length(&record).unwrap(), format!(r"\\?\{record}"));
    }

    #[test]
    fn extended_length_rejects_ambiguous_and_device_paths() {
        for path in [
            "",
            "relative",
            r"C:relative",
            r"\root-relative",
            r"\\server",
            r"\\.\C:\device",
            r"\??\C:\device",
            r"C:\parent\..\file",
            r"C:\parent\.\file",
            r"C:\parent.\file",
            r"C:\parent \file",
            "C:\\\\file\0ignored",
            r"C:\bad:name\file",
            r"\\?\C:/file",
            r"\\?\",
            r"\\?\C:\file.",
        ] {
            assert!(extended_length(path).is_err(), "{path:?}");
        }
    }

    #[test]
    fn windows_file_components_reject_reserved_ambiguous_names() {
        for name in ["成果.txt", "report.pdf", "file name.txt"] {
            assert!(is_windows_file_component_name(name), "{name}");
        }
        for name in [
            "",
            ".",
            "..",
            "CON.pdf",
            "aux",
            "COM1.txt",
            "成果:报告.pdf",
            "a?.pdf",
            "trailing.",
            "trailing ",
            r"a\b",
            "a/b",
            "a\0b",
        ] {
            assert!(!is_windows_file_component_name(name), "{name:?}");
        }
    }

    #[test]
    fn comparable_spelling_is_comparison_only() {
        assert_eq!(
            comparable_windows_spelling(Path::new(r"\\?\C:\Work\Output\")),
            r"c:\work\output"
        );
        assert_eq!(
            comparable_windows_spelling(Path::new(r"\\?\UNC\Server\Share\Dir")),
            r"\\server\share\dir"
        );
        assert_eq!(
            comparable_windows_spelling(Path::new("C:/Work/Output")),
            r"c:\work\output"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\dir"),
            r"\\server\share\dir"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\work\dir"),
            r"C:\work\dir"
        );
    }

    #[cfg(windows)]
    #[test]
    fn equivalent_prefix_matches_regular_and_verbatim_volume_spellings() {
        let base = Path::new(r"C:\workspace\root");
        assert_eq!(
            strip_windows_equivalent_prefix(Path::new(r"\\?\C:\workspace\root\file.txt"), base)
                .unwrap()
                .as_os_str(),
            r"file.txt"
        );
        assert!(
            strip_windows_equivalent_prefix(Path::new(r"D:\workspace\root\file.txt"), base)
                .is_none()
        );
        assert!(
            strip_windows_equivalent_prefix(Path::new(r"C:\workspace\rooted\file.txt"), base)
                .is_none()
        );
    }
}
