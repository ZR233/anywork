use std::sync::Arc;

pub type LspResult<T> = Result<T, LspRuntimeError>;

#[derive(Debug, thiserror::Error)]
pub enum LspRuntimeError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("LSP server error {code}: {message}")]
    Server { code: i64, message: String },
    #[error("LSP request timed out: {0}")]
    Timeout(String),
    #[error("LSP server unavailable: {0}")]
    Unavailable(String),
    #[error("invalid LSP query: {0}")]
    InvalidQuery(String),
    #[error("LSP routing failed: {0}")]
    Routing(#[from] LspRoutingError),
    /// All resources in the shutdown scope were released. `issues` preserves
    /// the individual errors encountered along the way.
    #[error("LSP released with issues: {}", format_issues(.issues))]
    ReleasedWithIssues { issues: Vec<Arc<LspRuntimeError>> },
    /// At least one owner has not confirmed release. The errors include
    /// diagnostics from both released and unconfirmed parts of the shutdown.
    #[error("LSP release not confirmed: {}", format_issues(.issues))]
    ReleaseUnconfirmed { issues: Vec<Arc<LspRuntimeError>> },
    #[error("{step}: {source}")]
    ShutdownStep {
        step: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl LspRuntimeError {
    pub(crate) fn shutdown_step(
        step: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::ShutdownStep {
            step,
            source: Box::new(source),
        }
    }
}

fn format_issues(issues: &[Arc<LspRuntimeError>]) -> String {
    issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Clone, Default)]
pub(super) struct ShutdownOutcome {
    pub(super) issues: Vec<Arc<LspRuntimeError>>,
    unconfirmed: bool,
}

impl ShutdownOutcome {
    pub(super) fn record(&mut self, result: LspResult<()>) {
        match result {
            Ok(()) => {}
            Err(LspRuntimeError::ReleasedWithIssues { issues }) => self.record_issues(issues),
            Err(LspRuntimeError::ReleaseUnconfirmed { issues }) => {
                self.unconfirmed = true;
                self.record_issues(issues);
            }
            Err(error) => {
                self.unconfirmed = true;
                self.issues.push(Arc::new(error));
            }
        }
    }

    pub(super) fn record_issues(&mut self, issues: Vec<Arc<LspRuntimeError>>) {
        for issue in issues {
            if !self.issues.iter().any(|seen| Arc::ptr_eq(seen, &issue)) {
                self.issues.push(issue);
            }
        }
    }

    pub(super) fn released(&self) -> bool {
        !self.unconfirmed
    }

    pub(super) fn into_result(self) -> LspResult<()> {
        if self.unconfirmed {
            Err(LspRuntimeError::ReleaseUnconfirmed {
                issues: self.issues,
            })
        } else if self.issues.is_empty() {
            Ok(())
        } else {
            Err(LspRuntimeError::ReleasedWithIssues {
                issues: self.issues,
            })
        }
    }
}

/// languageId 与文件扩展名路由的 typed 拒绝。
///
/// 同一目标被多个 server 声明且都匹配当前 workspace 时不按注册顺序猜测，
/// 而是把候选列表作为可恢复错误返回给调用方。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LspRoutingError {
    #[error("ambiguous language `{language_id}`: multiple LSP servers declare it: {servers:?}")]
    AmbiguousLanguage {
        language_id: String,
        servers: Vec<String>,
    },
    #[error("ambiguous file extension `{extension}`: multiple LSP servers declare it: {servers:?}")]
    AmbiguousPath {
        extension: String,
        servers: Vec<String>,
    },
}
