//! patch 解析与应用失败的统一错误类型和重试指引文案。

pub type PatchResult<T> = Result<T, PatchError>;

pub const PATCH_RETRY_GUIDANCE: &str = "Recovery: read the target file again, then retry with a smaller Codex-style patch built from the current file contents. Do not repeat the same failed patch.";

pub const CODEX_PATCH_FORMAT_GUIDANCE: &str = "Submit a complete Codex-style patch from *** Begin Patch through *** End Patch, each on its own line. Use *** Add File: <path>, *** Delete File: <path>, or *** Update File: <path>. In update hunks, prefix context lines with a single space, deleted lines with `-`, and added lines with `+`. Preserve any leading `-` or `+` that belongs to the content. Do not use unified diff headers (---/+++), *** File: metadata, or natural-language edit instructions.";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct PatchError {
    message: String,
    failure: Option<crate::PatchFailure>,
}

impl PatchError {
    pub fn new(message: impl std::fmt::Display) -> Self {
        Self {
            message: message.to_string(),
            failure: None,
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn into_message(self) -> String {
        self.message
    }

    pub fn failure(&self) -> Option<&crate::PatchFailure> {
        self.failure.as_ref()
    }

    pub(crate) fn from_failure(failure: crate::PatchFailure) -> Self {
        Self {
            message: failure.diagnostic.clone(),
            failure: Some(failure),
        }
    }
}
