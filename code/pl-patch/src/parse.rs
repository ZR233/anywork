//! Codex 风格 patch 文本到 hunk 的解析。

use crate::error::{PATCH_RETRY_GUIDANCE, PatchError, PatchResult};

const BEGIN_PATCH: &str = "*** Begin Patch";
const END_PATCH: &str = "*** End Patch";
const ADD_FILE: &str = "*** Add File: ";
const UPDATE_FILE: &str = "*** Update File: ";
const DELETE_FILE: &str = "*** Delete File: ";
const MOVE_TO: &str = "*** Move to: ";
const DOMAIN_HEADER: &str = "*** Domain:";
const OBSOLETE_HEADER: &str = "*** Environment ID:";
const MAX_DOMAIN_LEN: usize = 64;
const EOF_MARKER: &str = "*** End of File";
const VALID_HUNK_HEADERS: &str = "valid hunk headers are '*** Add File: {path}', '*** Delete File: {path}', '*** Update File: {path}'";

pub const APPLY_PATCH_LARK_GRAMMAR: &str = r#"start: begin_patch domain_header? hunk+ end_patch
begin_patch: "*** Begin Patch" LF
domain_header: "*** Domain: " domain_id LF
domain_id: /[A-Za-z0-9][A-Za-z0-9_.-]{0,63}/
end_patch: "*** End Patch" LF?

hunk: add_hunk | delete_hunk | update_hunk
add_hunk: "*** Add File: " filename LF add_line+
delete_hunk: "*** Delete File: " filename LF
update_hunk: "*** Update File: " filename LF change_move? change?

filename: /(.+)/
add_line: "+" /.+/? LF -> line

change_move: "*** Move to: " filename LF
change: (change_context | change_line)+ eof_line?
change_context: ("@@" | "@@ " /(.+)/) LF
change_line: ("+" | "-" | " ") /.+/? LF
eof_line: "*** End of File" LF

%import common.LF
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Hunk {
    Add {
        path: String,
        content: String,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_path: Option<String>,
        chunks: Vec<UpdateChunk>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UpdateChunk {
    pub(crate) context: Option<String>,
    pub(crate) old_lines: Vec<String>,
    pub(crate) new_lines: Vec<String>,
    pub(crate) context_line_indices: Vec<(usize, usize)>,
    pub(crate) eof: bool,
}

#[derive(Clone, Copy)]
enum DomainHeader {
    Extract,
    Reject,
}

/// Validates one patch and extracts its optional execution domain.
///
/// Returns the requested domain (`None` when omitted) and the complete patch
/// with any supported wrapper and the routing line removed. The caller resolves
/// the domain and retains the original input for history and presentation.
pub fn split_patch_domain(patch: &str) -> PatchResult<(Option<String>, String)> {
    let (domain, block) = parse_patch_input(patch, DomainHeader::Extract)?;
    parse_hunks(block, domain.is_some())?;
    let stripped = if domain.is_some() {
        let mut lines = block.splitn(3, '\n');
        let begin = lines.next().expect("validated begin line");
        let body = lines.nth(1).expect("validated patch body");
        format!("{begin}\n{body}")
    } else {
        block.to_owned()
    };
    Ok((domain.map(str::to_owned), stripped))
}

pub(crate) fn parse_patch(patch: &str) -> PatchResult<Vec<Hunk>> {
    let (_, block) = parse_patch_input(patch, DomainHeader::Reject)?;
    parse_hunks(block, false)
}

fn parse_hunks(patch: &str, has_domain: bool) -> PatchResult<Vec<Hunk>> {
    let lines: Vec<&str> = patch.lines().collect();
    let mut hunks = Vec::new();
    let mut index = if has_domain { 2 } else { 1 };
    while index + 1 < lines.len() {
        let line = lines[index].trim();
        if let Some(path) = line.strip_prefix(ADD_FILE) {
            let mut content = String::new();
            index += 1;
            while index + 1 < lines.len() {
                let line = lines[index];
                let Some(added) = line.strip_prefix('+') else {
                    break;
                };
                content.push_str(added);
                content.push('\n');
                index += 1;
            }
            hunks.push(Hunk::Add {
                path: path.to_string(),
                content,
            });
        } else if let Some(path) = line.strip_prefix(DELETE_FILE) {
            hunks.push(Hunk::Delete {
                path: path.to_string(),
            });
            index += 1;
        } else if let Some(path) = line.strip_prefix(UPDATE_FILE) {
            index += 1;
            let move_path = lines
                .get(index)
                .and_then(|line| line.trim().strip_prefix(MOVE_TO))
                .map(ToOwned::to_owned);
            if move_path.is_some() {
                index += 1;
            }
            let mut chunks = Vec::new();
            while index + 1 < lines.len() {
                let line = lines[index];
                if line.trim().is_empty() {
                    index += 1;
                    continue;
                }
                if line.trim().starts_with("*** ") {
                    break;
                }
                let (chunk, consumed) =
                    parse_update_chunk(&lines[index..lines.len() - 1], index + 1)?;
                chunks.push(chunk);
                index += consumed;
            }
            if chunks.is_empty() && move_path.is_none() {
                return Err(PatchError::new(format!(
                    "update hunk for '{path}' is empty"
                )));
            }
            hunks.push(Hunk::Update {
                path: path.to_string(),
                move_path,
                chunks,
            });
        } else if line.is_empty() {
            index += 1;
        } else {
            return Err(invalid_hunk_header(line, index + 1));
        }
    }

    if hunks.is_empty() {
        return Err(PatchError::new("patch does not contain any hunks"));
    }
    Ok(hunks)
}

fn parse_patch_input(
    patch: &str,
    domain_header: DomainHeader,
) -> PatchResult<(Option<&str>, &str)> {
    let patch = patch.trim_start();
    let mut offset = 0;
    let mut begin = None;
    let mut end = None;
    let mut domain = None;
    for raw_line in patch.split_inclusive('\n') {
        let start = offset;
        offset += raw_line.len();
        let line = raw_line.lines().next().unwrap_or_default();
        let duplicate_marker = match line.trim() {
            BEGIN_PATCH => begin.replace((start, offset)).is_some(),
            END_PATCH => end.replace((start, offset)).is_some(),
            _ => false,
        };
        if duplicate_marker {
            return Err(PatchError::new(
                "patch input contains multiple patch blocks; send exactly one *** Begin Patch block",
            ));
        }
        let header = line.trim_start();
        if header.starts_with(OBSOLETE_HEADER) {
            return Err(PatchError::new(
                "'*** Environment ID:' is obsolete; remove it from the patch",
            ));
        }
        if header.starts_with(DOMAIN_HEADER) {
            if matches!(domain_header, DomainHeader::Reject) {
                return Err(PatchError::new(
                    "a single-target patch cannot contain a '*** Domain:' routing header; select the domain before applying the patch",
                ));
            }
            if domain.replace((start, line)).is_some() {
                return Err(PatchError::new(
                    "patch contains more than one '*** Domain:' header",
                ));
            }
        }
    }

    let first = patch.lines().next().unwrap_or_default().trim();
    let heredoc = matches!(first, "<<EOF" | "<<'EOF'" | "<<\"EOF\"");
    if heredoc && patch.trim_end().lines().last().map(str::trim_end) != Some("EOF") {
        return Err(PatchError::new(
            "missing closing EOF marker for apply_patch heredoc",
        ));
    }
    let Some((begin_start, begin_end)) = begin.filter(|_| heredoc || !first.starts_with("<<"))
    else {
        return Err(PatchError::new(format!(
            "first line must be '*** Begin Patch'. {PATCH_RETRY_GUIDANCE}"
        )));
    };
    let Some((_, end_end)) = end.filter(|(end_start, _)| *end_start >= begin_end) else {
        return Err(PatchError::new(format!(
            "last line must be '*** End Patch'; send the complete patch including the closing marker. {PATCH_RETRY_GUIDANCE}"
        )));
    };
    if heredoc && (patch[..begin_start].trim() != first || patch[end_end..].trim_end() != "EOF") {
        return Err(PatchError::new(
            "apply_patch heredoc must contain only the patch block followed by EOF",
        ));
    }
    let requested_domain = match domain {
        Some((start, line)) if start == begin_end => Some(parse_domain(line)?),
        Some(_) => {
            return Err(PatchError::new(
                "'*** Domain:' must appear immediately after '*** Begin Patch'",
            ));
        }
        None => None,
    };
    Ok((requested_domain, &patch[begin_start..end_end]))
}

fn parse_domain(line: &str) -> PatchResult<&str> {
    let Some(domain) = line
        .strip_prefix(DOMAIN_HEADER)
        .and_then(|line| line.strip_prefix(' '))
    else {
        return Err(PatchError::new("expected '*** Domain: <domain>'"));
    };
    if domain.is_empty() {
        return Err(PatchError::new("'*** Domain:' cannot be empty"));
    }
    if domain.len() > MAX_DOMAIN_LEN
        || !domain.as_bytes()[0].is_ascii_alphanumeric()
        || !domain
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(PatchError::new(
            "domain must be 1–64 ASCII letters, digits, '_', '-', or '.', starting with a letter or digit",
        ));
    }
    Ok(domain)
}

fn invalid_hunk_header(line: &str, line_number: usize) -> PatchError {
    let lower = line.to_ascii_lowercase();
    let guidance = if line.starts_with("--- ") || line.starts_with("+++ ") {
        "standard unified diff headers are not supported; use '*** Update File: <path>' with @@ chunks instead"
    } else if line.starts_with("*** File:") {
        "'*** File:' metadata headers are not supported; use one of the file operation headers"
    } else if lower.starts_with("insert ")
        || lower.starts_with("replace ")
        || lower.starts_with("delete ")
    {
        "natural-language edit instructions are not supported; express the edit as an Add/Delete/Update file hunk"
    } else {
        "unsupported patch hunk header"
    };
    PatchError::new(format!(
        "invalid hunk header at line {line_number}: '{line}'. {guidance}; {VALID_HUNK_HEADERS}. {PATCH_RETRY_GUIDANCE}"
    ))
}

fn parse_update_chunk(lines: &[&str], line_number: usize) -> PatchResult<(UpdateChunk, usize)> {
    let mut index = 0;
    let context = match lines.first().copied() {
        Some("@@") => {
            index = 1;
            None
        }
        Some(line) if line.starts_with("@@ -") => {
            return Err(PatchError::new(format!(
                "invalid update hunk at line {line_number}: unified diff hunk ranges are not supported; use '@@' or '@@ <search context>'"
            )));
        }
        Some(line) if line.starts_with("@@ ") => {
            index = 1;
            Some(line.trim_start_matches("@@ ").to_string())
        }
        Some(_) => None,
        None => {
            return Err(PatchError::new(format!(
                "update chunk at line {line_number} is empty"
            )));
        }
    };

    let mut old_lines = Vec::new();
    let mut new_lines = Vec::new();
    let mut context_line_indices = Vec::new();
    let mut eof = false;
    while index < lines.len() {
        let line = lines[index];
        if line.trim() == EOF_MARKER {
            eof = true;
            index += 1;
            break;
        }
        if line.trim().starts_with("*** ") || line.starts_with("@@") {
            break;
        }
        match line.chars().next() {
            Some('+') => new_lines.push(line[1..].to_string()),
            Some('-') => old_lines.push(line[1..].to_string()),
            _ => {
                // 宽松解析的空行、无前缀行也具有明确的上下文身份。
                let line = line.strip_prefix(' ').unwrap_or(line);
                context_line_indices.push((old_lines.len(), new_lines.len()));
                old_lines.push(line.to_string());
                new_lines.push(line.to_string());
            }
        }
        index += 1;
    }

    if old_lines.is_empty() && new_lines.is_empty() {
        return Err(PatchError::new(format!(
            "update chunk at line {line_number} does not contain changes"
        )));
    }

    Ok((
        UpdateChunk {
            context,
            old_lines,
            new_lines,
            context_line_indices,
            eof,
        },
        index,
    ))
}
