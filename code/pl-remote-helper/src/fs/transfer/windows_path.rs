//! Lexical Windows path preparation at the native rename boundary.
use std::io;

pub(super) fn extended_path(path: &str) -> io::Result<String> {
    if path.contains('\0') {
        return Err(super::storage::invalid("NUL in Windows path"));
    }
    let verbatim = path.starts_with(r"\\?\");
    if verbatim && path.contains('/') {
        return Err(super::storage::invalid(
            "forward slash in verbatim Windows path",
        ));
    }
    let normalized = if verbatim {
        path.to_owned()
    } else {
        path.replace('/', "\\")
    };
    if normalized.starts_with(r"\\.\") {
        return Err(super::storage::invalid(
            "Windows device path is not a file path",
        ));
    }
    let body = if verbatim {
        &normalized[4..]
    } else {
        &normalized
    };
    let unc = if verbatim {
        body.get(..4)
            .filter(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))
            .map(|_| &body[4..])
    } else {
        body.strip_prefix(r"\\")
    };
    let converted = if let Some(unc) = unc {
        let parts = components(unc)?;
        if parts.len() < 2 {
            return Err(super::storage::invalid(
                "UNC path requires a server and share",
            ));
        }
        format!(r"\\?\UNC\{}", parts.join("\\"))
    } else if body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && body.as_bytes().get(1) == Some(&b':')
        && body.as_bytes().get(2) == Some(&b'\\')
    {
        let parts = components(&body[3..])?;
        format!(r"\\?\{}\{}", &body[..2], parts.join("\\"))
    } else if verbatim {
        // Preserve other already-verbatim absolute namespaces (e.g. Volume
        // GUID paths); never turn an ordinary device path into one.
        let (root, rest) = body
            .split_once('\\')
            .ok_or_else(|| super::storage::invalid("relative verbatim Windows path"))?;
        if root.is_empty() {
            return Err(super::storage::invalid("missing verbatim Windows root"));
        }
        components(root)?;
        components(rest)?;
        normalized.clone()
    } else {
        return Err(super::storage::invalid(
            "Windows rename path must be absolute",
        ));
    };
    Ok(if verbatim { normalized } else { converted })
}

fn components(path: &str) -> io::Result<Vec<&str>> {
    let parts: Vec<_> = path.split('\\').filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| {
        *part == "."
            || *part == ".."
            || part.ends_with(['.', ' '])
            || part
                .chars()
                .any(|c| c.is_control() || "/:<>\"|?*".contains(c))
    }) {
        return Err(super::storage::invalid(
            "ambiguous Windows rename component",
        ));
    }
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_windows_native_rename_paths_cover_drive_unc_and_verbatim() {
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
            assert_eq!(extended_path(input).unwrap(), expected, "{input}");
        }
        let root = format!(r"C:\{}", "a".repeat(165));
        assert!(root.encode_utf16().count() < 260);
        let record = format!(r"{}\{}\record-{}", root, "b".repeat(48), "c".repeat(48));
        assert!(record.encode_utf16().count() > 260);
        assert_eq!(extended_path(&record).unwrap(), format!(r"\\?\{record}"));
    }

    #[test]
    fn review_windows_path_conversion_rejects_ambiguous_paths() {
        for path in [
            "",
            "relative",
            r"C:relative",
            r"\root-relative",
            r"\\server",
            r"\\.\C:\device",
            r"C:\parent\..\file",
            r"C:\parent\.\file",
            r"C:\parent.\file",
            "C:\\file\0ignored",
            r"\\?\C:/file",
        ] {
            assert!(extended_path(path).is_err(), "{path:?}");
        }
    }
}
