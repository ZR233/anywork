use crate::PureError;
use crate::{StudioError, StudioErrorCode};
use pl_studio_update::{StudioUpdateError, StudioUpdateErrorCode};
use std::sync::Arc;

use crate::ConfigRuntimeError;
use crate::StudioDatabaseError;

/// Maps an internal runtime failure to the shared, redacted Studio API error.
///
/// Classification is based exclusively on typed error sources. Unclassified
/// failures are logged for diagnostics and cross the adapter boundary only as
/// a redacted internal error.
pub fn studio_error_from_anyhow(error: anyhow::Error) -> StudioError {
    studio_error_from_ref(&error)
}

/// Borrowing variant used by diagnostics that must keep the original error chain.
pub fn studio_error_from_anyhow_ref(error: &anyhow::Error) -> StudioError {
    studio_error_from_ref(error)
}

/// Transfers a retained failure without cloning its text or losing its typed classification.
///
/// `anyhow::Error` is not cloneable. The observation owner keeps the original `Arc`; each reader
/// receives a borrowing error adapter that this mapper unwraps before applying the existing rules.
pub(crate) fn shared_runtime_error(error: Arc<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(SharedRuntimeError(error))
}

#[derive(Debug)]
struct SharedRuntimeError(Arc<anyhow::Error>);

impl std::fmt::Display for SharedRuntimeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self.0.as_ref(), formatter)
    }
}

impl std::error::Error for SharedRuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

fn studio_error_from_ref(error: &anyhow::Error) -> StudioError {
    let mut error = error;
    loop {
        if let Some(shared) = error.downcast_ref::<SharedRuntimeError>() {
            error = shared.0.as_ref();
        } else if let Some(shared) = error.downcast_ref::<
            pl_studio_session::conversation_store::ProjectionInitializationError,
        >() {
            error = shared.original();
        } else {
            break;
        }
    }
    if let Some(error) = error.downcast_ref::<StudioError>() {
        return error.clone();
    }
    if let Some(error) = error.chain().find_map(|cause| {
        use crate::thread_assembler::ThreadAssemblyError;
        cause
            .downcast_ref::<ThreadAssemblyError>()?
            .acp_close_error()
    }) {
        return error.clone();
    }
    if let Some(error) = crate::studio::session_data_error::SessionDataError::find(error) {
        return StudioError::new(
            StudioErrorCode::Storage,
            error.to_string(),
            error.retryable(),
        );
    }
    if let Some(error) = error.chain().find_map(|cause| {
        cause.downcast_ref::<pl_studio_session::thread_projection::SavedPlanProjectionError>()
    }) {
        return StudioError::new(StudioErrorCode::Storage, error.to_string(), false);
    }
    if let Some(error) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::agent::worktree::WorktreeError>())
    {
        return worktree_error(error);
    }
    if let Some(startup) = error.downcast_ref::<crate::StudioStartupError>() {
        return startup_error(startup, error);
    }
    if let Some(error) = error.downcast_ref::<any_agent::thread::current::CurrentError>() {
        return current_error(error);
    }
    if let Some(error) = error.downcast_ref::<crate::history::HistoryError>() {
        return history_error(error);
    }
    if error.downcast_ref::<StudioDatabaseError>().is_some() {
        return StudioError::storage();
    }
    if let Some(error) = error.downcast_ref::<crate::chat::ChatError>() {
        return chat_error(error);
    }
    if let Some(error) = error.downcast_ref::<ConfigRuntimeError>() {
        return config_runtime_error(error);
    }
    if error.downcast_ref::<serde_json::Error>().is_some() {
        return StudioError::new(
            StudioErrorCode::Protocol,
            "Studio received incompatible protocol data",
            false,
        );
    }
    if let Some(error) = error.downcast_ref::<StudioUpdateError>() {
        return update_error(error);
    }
    // A malformed product interaction identity is a caller mistake, not a runtime failure: it must
    // stay a typed rejection on every entry that decodes one, including the decision path.
    if error
        .downcast_ref::<crate::thread_assembler::InteractionKeyError>()
        .is_some()
    {
        return StudioError::invalid_argument(
            "The interaction identity is not a Studio interaction id",
        );
    }
    if let Some(error) = error.downcast_ref::<any_agent::thread::ThreadError>()
        && let Some(studio_error) = thread_error(error)
    {
        return studio_error;
    }
    if let Some(error) = error.downcast_ref::<pl_tool::remote::SshError>() {
        return remote_client_error(error);
    }
    if let Some(error) = error.downcast_ref::<crate::McpDocumentError>() {
        return mcp_document_error(error);
    }
    if let Some(error) = error.downcast_ref::<PureError>() {
        return pure_error(error);
    }

    // Factory and activation errors retain IO causes through Error::source. Classify those
    // causes after the domain errors above so their more specific public meanings win.
    if error
        .chain()
        .any(|cause| cause.downcast_ref::<std::io::Error>().is_some())
    {
        return StudioError::storage();
    }

    let studio_error = StudioError::internal();
    tracing::error!(
        correlation_id = %studio_error.correlation_id,
        operation = "studioRuntime",
        error_code = "internal",
        diagnostic_bytes = error.to_string().len(),
        "unclassified Studio runtime failure"
    );
    studio_error
}

fn worktree_error(error: &crate::agent::worktree::WorktreeError) -> StudioError {
    use crate::agent::worktree::WorktreeError;
    let (code, retryable) = match error {
        WorktreeError::IdentityMismatch(_) => (StudioErrorCode::Conflict, false),
        WorktreeError::InvalidResource(_) | WorktreeError::MissingHead => {
            (StudioErrorCode::InvalidArgument, false)
        }
        WorktreeError::Missing => (StudioErrorCode::Unavailable, true),
        WorktreeError::Target { .. } => (StudioErrorCode::Unavailable, true),
        WorktreeError::GitExited { .. }
        | WorktreeError::GitStatusUnknown { .. }
        | WorktreeError::Execution { .. }
        | WorktreeError::Download { .. }
        | WorktreeError::File { .. } => (StudioErrorCode::Unavailable, true),
    };
    StudioError::new(code, error.safe_diagnostic(), retryable)
}

fn startup_error(startup: &crate::StudioStartupError, error: &anyhow::Error) -> StudioError {
    let config_error = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ConfigRuntimeError>());
    if let Some(error @ ConfigRuntimeError::MaintenanceRequired(_)) = config_error {
        return config_runtime_error(error).with_details(
            serde_json::json!({"startupStep": startup.step, "startupKind": "RecoveryRequired"}),
        );
    }
    if error
        .chain()
        .any(|cause| cause.is::<crate::studio::startup::PendingStartupRecovery>())
    {
        return StudioError::new(
            StudioErrorCode::Unavailable,
            if cfg!(feature = "config-document-migration") {
                "上次启动恢复尚未完成。请使用支持交互恢复的宿主继续，原始材料已保留。"
            } else {
                "上次启动恢复尚未完成。请换用完整构建，并在支持交互恢复的宿主中继续，原始材料已保留。"
            },
            false,
        )
        .with_details(
            serde_json::json!({"startupStep": startup.step, "startupKind": "RecoveryRequired"}),
        );
    }
    if let Some(ConfigRuntimeError::ModeDefinitions(cause)) = config_error {
        return StudioError::new(
            StudioErrorCode::InvalidArgument,
            format!("工作模式配置加载失败，原文件已保留：{cause:#}"),
            false,
        )
        .with_details(
            serde_json::json!({"startupStep": startup.step, "startupKind": "ModeDefinitions"}),
        );
    }
    if startup.kind == crate::StudioStartupErrorKind::Migration {
        if error
            .chain()
            .any(|cause| cause.is::<crate::studio::AccountUsageCacheMigrationError>())
        {
            return StudioError::new(
                StudioErrorCode::InvalidArgument,
                "账号用量缓存升级失败，原记录已保留。请使用支持该数据版本的应用重试。",
                false,
            )
            .with_details(
                serde_json::json!({"startupStep": startup.step, "startupKind": "Migration"}),
            );
        }
        return StudioError::new(
            StudioErrorCode::InvalidArgument,
            "配置迁移失败，原文件已保留。请检查模型标识与配置声明后重新启动。",
            false,
        )
        .with_details(
            serde_json::json!({"startupStep": startup.step, "startupKind": "Migration"}),
        );
    }
    if let Some(original) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<StudioError>())
    {
        return original.clone();
    }
    let (code, retryable) = match startup.kind {
        crate::StudioStartupErrorKind::Configuration => (StudioErrorCode::InvalidArgument, false),
        crate::StudioStartupErrorKind::RecoveryRequired => (StudioErrorCode::Unavailable, false),
        crate::StudioStartupErrorKind::PersistentData => (StudioErrorCode::Storage, false),
        crate::StudioStartupErrorKind::Environment => (StudioErrorCode::Storage, true),
        crate::StudioStartupErrorKind::Cancelled => (StudioErrorCode::Cancelled, true),
        crate::StudioStartupErrorKind::Internal => (StudioErrorCode::Internal, false),
        crate::StudioStartupErrorKind::Migration => (StudioErrorCode::InvalidArgument, false),
    };
    let mut message = format!("应用初始化失败（{}，{:?}）", startup.step, startup.kind);
    let mut details = serde_json::json!({
        "startupStep": startup.step,
        "startupKind": format!("{:?}", startup.kind),
    });
    if let Some(io) = error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .last()
    {
        let kind = format!("{:?}", io.kind());
        details["startupIoKind"] = kind.clone().into();
        details["startupOsCode"] = serde_json::json!(io.raw_os_error());
        message.push_str(&format!("；I/O 错误类型：{kind}"));
        if let Some(code) = io.raw_os_error() {
            message.push_str(&format!("，系统码：{code}"));
        }
    }
    if let Some(cause) = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<keyring::Error>())
    {
        // Only the dependency's typed variant name crosses the redacted boundary.
        // Backend messages and variant payloads may contain protected material.
        let kind = match cause {
            keyring::Error::PlatformFailure(_) => "platformFailure",
            keyring::Error::NoStorageAccess(_) => "noStorageAccess",
            keyring::Error::NoEntry => "noEntry",
            keyring::Error::BadEncoding(_) => "badEncoding",
            keyring::Error::BadDataFormat(_, _) => "badDataFormat",
            keyring::Error::BadStoreFormat(_) => "badStoreFormat",
            keyring::Error::TooLong(_, _) => "tooLong",
            keyring::Error::Invalid(_, _) => "invalid",
            keyring::Error::Ambiguous(_) => "ambiguous",
            keyring::Error::NoDefaultStore => "noDefaultStore",
            keyring::Error::NotSupportedByStore(_) => "notSupportedByStore",
            _ => "unclassified",
        };
        details["startupCredentialErrorKind"] = kind.into();
        message.push_str(&format!("；系统凭据错误类型：{kind}"));
    }
    StudioError::new(code, message, retryable).with_details(details)
}

fn config_runtime_error(error: &ConfigRuntimeError) -> StudioError {
    match error {
        ConfigRuntimeError::RequiredConfiguration { source } => StudioError::invalid_argument("required config.toml could not be read")
            .with_details(serde_json::json!({"ioKind": format!("{:?}", source.kind()), "rawOsError": source.raw_os_error()})),
        ConfigRuntimeError::AcpDefinition(error) => {
            use crate::config::AcpDefinitionError;
            match error {
                AcpDefinitionError::StaleDocument | AcpDefinitionError::StaleConnection => {
                    StudioError::new(StudioErrorCode::StaleRevision, error.to_string(), true)
                }
                AcpDefinitionError::Unavailable => {
                    StudioError::new(StudioErrorCode::NotFound, error.to_string(), false)
                }
                AcpDefinitionError::Invalid(_) => {
                    StudioError::invalid_argument(error.to_string())
                }
                AcpDefinitionError::Io(source) => {
                    StudioError::storage().with_details(serde_json::json!({
                        "ioKind": format!("{:?}", source.kind()),
                        "rawOsError": source.raw_os_error(),
                    }))
                }
            }
        }
        ConfigRuntimeError::ModelDiscoveryUnsupported => {
            StudioError::invalid_argument("Model discovery is unsupported").with_reason(
                crate::StudioErrorReason::AccountModelDiscoveryUnsupported,
                serde_json::json!({}),
            )
        }
        ConfigRuntimeError::StaleRevision { expected, actual } => StudioError::new(
            StudioErrorCode::StaleRevision,
            "Studio data changed; reload and try again",
            true,
        )
        .with_details(serde_json::json!({
            "expectedRevision": expected,
            "actualRevision": actual,
        })),
        ConfigRuntimeError::ProfileConflict(_) => StudioError::new(StudioErrorCode::StaleRevision, error.to_string(), false),
        ConfigRuntimeError::Core(error) => pure_error(error),
        ConfigRuntimeError::BundledAgentCatalog(_) => StudioError::internal(),
        ConfigRuntimeError::ModeDefinitions(error) => StudioError::new(
            StudioErrorCode::InvalidArgument,
            format!("工作模式配置无效，原文件已保留：{error:#}"),
            false,
        ),
        ConfigRuntimeError::MaintenanceRequired(_) => StudioError::new(
            StudioErrorCode::InvalidArgument,
            if cfg!(feature = "config-document-migration") {
                "配置需要启动维护。请重启 Studio 以完成维护，原文件已保留。"
            } else {
                "配置需要启动维护。请换用支持配置迁移的完整构建，原文件已保留。"
            },
            false,
        ),
        ConfigRuntimeError::Migration(_) => StudioError::new(
            StudioErrorCode::InvalidArgument,
            "配置迁移失败，原文件已保留。请检查模型标识与配置声明。",
            false,
        ),
    }
}

fn mcp_document_error(error: &crate::McpDocumentError) -> StudioError {
    use crate::McpDocumentError;
    match error {
        McpDocumentError::NotFound(msg) => {
            StudioError::new(StudioErrorCode::NotFound, msg.clone(), false)
        }
        McpDocumentError::Conflict(msg) => {
            StudioError::new(StudioErrorCode::Conflict, msg.clone(), false)
        }
        McpDocumentError::ValidationFailed(msg) => {
            StudioError::new(StudioErrorCode::InvalidArgument, msg.clone(), false)
        }
        McpDocumentError::Io(msg) => StudioError::new(StudioErrorCode::Storage, msg.clone(), true),
    }
}

fn remote_client_error(error: &pl_tool::remote::SshError) -> StudioError {
    use pl_tool::remote::SshError;

    match error {
        SshError::AuthenticationFailed(failure) => {
            let mut details = serde_json::json!({
                "sshErrorKind": "authenticationFailed",
            });
            if let Some(offered) = failure.password_offered() {
                details["sshPasswordOffered"] = serde_json::Value::Bool(offered);
            }
            StudioError::new(
                StudioErrorCode::PermissionDenied,
                format!("SSH authentication required or failed: {failure}"),
                true,
            )
            .with_details(details)
        }
        SshError::HostIo(error) => StudioError::new(
            StudioErrorCode::Unavailable,
            format!("SSH 宿主资源访问失败：{:?}", error.kind()),
            true,
        ),
        SshError::Removal(_) => StudioError::new(
            StudioErrorCode::Unavailable,
            "删除结果未确认，已保留清理责任",
            true,
        ),
        SshError::Execution(_) => StudioError::new(
            StudioErrorCode::Unavailable,
            "执行器操作失败，已保留现有结果",
            true,
        ),
        SshError::Disconnected | SshError::Cancelled | SshError::ManagerClosing => {
            StudioError::new(StudioErrorCode::Unavailable, error.to_string(), true)
        }
        SshError::Protocol(reason) => {
            StudioError::new(StudioErrorCode::InvalidArgument, reason.clone(), false)
        }
        SshError::Remote { code, message, .. } => StudioError::new(
            StudioErrorCode::Unavailable,
            format!("{code:?}: {message}"),
            false,
        ),
    }
}

/// Maps an opaque conversation read failure to its public category.
///
/// The classification comes from the typed variant; no error text is parsed. Messages stay generic
/// and the structured details carry only identities, field keys and sizes — never content.
fn current_error(error: &any_agent::thread::current::CurrentError) -> StudioError {
    use any_agent::thread::current::CurrentError as Current;
    match error {
        Current::Cancelled | Current::Closed => StudioError::new(
            StudioErrorCode::Cancelled,
            "Current observation is closed",
            false,
        ),
        Current::CaptureTimedOut => StudioError::new(
            StudioErrorCode::Busy,
            "Current capture did not complete in time",
            true,
        ),
        Current::PendingInteraction | Current::PendingPermission | Current::NotPaused => {
            StudioError::new(
                StudioErrorCode::Conflict,
                "Current state requires an explicit decision before execution",
                false,
            )
        }
        Current::Final(error) => current_error(error),
        Current::Owner(error) => thread_error(error).unwrap_or_else(StudioError::internal),
        Current::Schema(_)
        | Current::ThreadIdentity(_)
        | Current::InvalidEpoch
        | Current::InvalidIdentity
        | Current::RecordConflict(_)
        | Current::RevisionExhausted
        | Current::ClockRange
        | Current::InvalidToolPreview
        | Current::MissingStream
        | Current::Context(_)
        | Current::Model(_)
        | Current::Encoding(_)
        | Current::Resource(_) => StudioError::new(
            StudioErrorCode::Storage,
            "Current snapshot cannot be recovered",
            false,
        ),
    }
}

fn history_error(error: &crate::history::HistoryError) -> StudioError {
    use crate::StudioErrorReason;
    use crate::history::HistoryError as History;
    match error {
        History::InvalidDemand(_) => {
            StudioError::invalid_argument("History demand cannot fit a complete response")
                .with_reason(StudioErrorReason::InvalidDemand, serde_json::Value::Null)
        }
        History::InvalidCursor => StudioError::new(
            StudioErrorCode::StaleRevision,
            "History cursor no longer belongs to this read scope",
            false,
        )
        .with_reason(StudioErrorReason::StaleReadScope, serde_json::Value::Null),
        History::NotFound(_) => StudioError::new(
            StudioErrorCode::NotFound,
            "History object is unavailable",
            false,
        ),
        History::Closed => StudioError::new(
            StudioErrorCode::Cancelled,
            "History reader is closed",
            false,
        ),
        History::Capacity => StudioError::new(
            StudioErrorCode::Overloaded,
            "History pending capacity is exhausted",
            true,
        ),
        History::InvalidEvent(_) => {
            StudioError::invalid_argument("History identity or request is invalid")
        }
        History::Conflict(_) => StudioError::new(
            StudioErrorCode::Conflict,
            "History identity conflicts with an existing object",
            false,
        ),
        History::Integrity(_)
        | History::Database(_)
        | History::Json(_)
        | History::Io(_)
        | History::Storage(_) => StudioError::storage(),
    }
}

fn chat_error(error: &crate::chat::ChatError) -> StudioError {
    use crate::chat::ChatError as Chat;
    match error {
        Chat::InvalidArgument(reason) => StudioError::new(
            StudioErrorCode::InvalidArgument,
            "Studio received an invalid timeline request",
            false,
        )
        .with_details(serde_json::json!({ "reason": reason })),
        Chat::InvalidDemand(_) => StudioError::new(
            StudioErrorCode::InvalidArgument,
            "The requested demand cannot fit a bounded conversation envelope",
            false,
        )
        .with_reason(
            crate::StudioErrorReason::InvalidDemand,
            serde_json::Value::Null,
        ),
        Chat::StaleContent => StudioError::new(
            StudioErrorCode::StaleRevision,
            "The requested content owner or generation is no longer current",
            false,
        )
        .with_reason(
            crate::StudioErrorReason::StaleContent,
            serde_json::Value::Null,
        ),
        Chat::NotFound(identity) => StudioError::new(
            StudioErrorCode::NotFound,
            "The requested timeline content is not available",
            false,
        )
        .with_details(serde_json::json!({ "identity": identity })),
        Chat::EpochMismatch { cursor, session } => StudioError::new(
            StudioErrorCode::StaleRevision,
            "The conversation read scope no longer matches its original source",
            false,
        )
        .with_reason(
            crate::StudioErrorReason::StaleReadScope,
            serde_json::json!({
                "requestedEpoch": cursor.as_str(),
                "timelineEpoch": session.as_str(),
            }),
        ),
        Chat::Cancelled => StudioError::new(
            StudioErrorCode::Cancelled,
            "The timeline content observation is closed",
            false,
        ),
        Chat::Overloaded(reason) => StudioError::new(
            StudioErrorCode::Overloaded,
            "Timeline content exceeds the display budget",
            false,
        )
        .with_details(serde_json::json!({ "reason": reason })),
        Chat::Conflict(identity) => StudioError::new(
            StudioErrorCode::Conflict,
            "Timeline content conflicts with the fact this Thread already holds",
            false,
        )
        .with_details(serde_json::json!({ "identity": identity })),
        Chat::History(_) => StudioError::storage(),
        Chat::SeqExhausted => StudioError::new(
            StudioErrorCode::Overloaded,
            "The timeline completion sequence is exhausted",
            false,
        ),
    }
}

/// Maps the prompt-admission failures of a Thread to their public category.
///
/// Only variants with a distinct, actionable meaning are classified; every
/// other variant returns `None` so the caller keeps the redacted internal
/// fallback. Messages never embed the source error text or any caller context.
fn thread_error(error: &any_agent::thread::ThreadError) -> Option<StudioError> {
    match error {
        any_agent::thread::ThreadError::CurrentResume(error) => Some(current_error(error)),
        any_agent::thread::ThreadError::PendingInteraction => Some(StudioError::new(
            StudioErrorCode::Conflict,
            "Resolve the pending Studio interaction before sending another prompt",
            false,
        )),
        any_agent::thread::ThreadError::StoragePressure => Some(StudioError::new(
            StudioErrorCode::Busy,
            "Studio is still persisting earlier work; retry shortly",
            true,
        )),
        any_agent::thread::ThreadError::StorageRecoveryPending { .. } => Some(StudioError::new(
            StudioErrorCode::Busy,
            "Studio has not saved the recovered history yet; retry saving before continuing",
            true,
        )),
        any_agent::thread::ThreadError::StorageRecoveryUnverified { .. } => Some(StudioError::new(
            StudioErrorCode::Busy,
            "Studio has not verified that this save fault recovered; retry saving before continuing",
            true,
        )),
        any_agent::thread::ThreadError::Storage(_) => Some(StudioError::storage()),
        any_agent::thread::ThreadError::InvalidControlInput => Some(StudioError::new(
            StudioErrorCode::InvalidArgument,
            "Historical continuation controls cannot be submitted as messages",
            false,
        )),
        any_agent::thread::ThreadError::Closed => Some(StudioError::new(
            StudioErrorCode::RuntimeStopped,
            "Studio runtime stopped; restart the runtime to continue",
            false,
        )),
        _ => None,
    }
}

fn pure_error(error: &PureError) -> StudioError {
    match error {
        PureError::PermissionDenied(_) | PureError::SandboxError(_) => StudioError::new(
            StudioErrorCode::PermissionDenied,
            "Studio does not have permission to complete this operation",
            false,
        ),
        PureError::ConfigError(_) => StudioError::new(
            StudioErrorCode::InvalidArgument,
            "Studio received invalid configuration",
            false,
        ),
        PureError::SerdeJson(_) | PureError::Protocol(_) => StudioError::new(
            StudioErrorCode::Protocol,
            "Studio received incompatible protocol data",
            false,
        ),
        PureError::Io(_) | PureError::MemoryError(_) => StudioError::storage(),
        PureError::HttpError(_) | PureError::ProviderCapacity { .. } | PureError::Provider(_) => {
            StudioError::new(
                StudioErrorCode::Unavailable,
                "A required Studio service is unavailable",
                true,
            )
        }
        PureError::LlmError(_)
        | PureError::ContextOverflow(_)
        | PureError::ToolNotFound(_)
        | PureError::ToolExecutionFailed { .. }
        | PureError::AgentLimitReached { .. }
        | PureError::AgentDepthLimitReached { .. } => StudioError::internal(),
    }
}

fn update_error(error: &StudioUpdateError) -> StudioError {
    let code = error.code();
    let retryable = matches!(
        code,
        StudioUpdateErrorCode::Network
            | StudioUpdateErrorCode::InstallInProgress
            | StudioUpdateErrorCode::Io
    );
    let studio_code = match code {
        StudioUpdateErrorCode::InstallInProgress => StudioErrorCode::Busy,
        StudioUpdateErrorCode::Cancelled => StudioErrorCode::Cancelled,
        StudioUpdateErrorCode::CancellationTooLate => StudioErrorCode::CancellationTooLate,
        StudioUpdateErrorCode::Network => StudioErrorCode::Unavailable,
        StudioUpdateErrorCode::InvalidManifest
        | StudioUpdateErrorCode::UnsupportedPlatform
        | StudioUpdateErrorCode::DownloadTooLarge
        | StudioUpdateErrorCode::DownloadIncomplete
        | StudioUpdateErrorCode::HashMismatch
        | StudioUpdateErrorCode::SignatureInvalid
        | StudioUpdateErrorCode::InstallerOutcomeUnknown
        | StudioUpdateErrorCode::InstallerLaunchFailed
        | StudioUpdateErrorCode::Io => StudioErrorCode::Update,
    };
    StudioError::new(
        studio_code,
        format!("Studio update could not be completed: {error}"),
        retryable,
    )
}

#[cfg(test)]
mod typed_mapping_tests {
    use super::*;
    use crate::agent::worktree::WorktreeError;
    use crate::{StudioStartupError, StudioStartupErrorKind};

    #[test]
    fn nested_io_keeps_storage_classification_without_overriding_domain_errors() {
        use crate::thread_assembler::ThreadAssemblyError;

        let private = "private-workspace-path";
        for (failure, code, retryable) in [
            (
                anyhow::Error::new(ThreadAssemblyError::ActivationFailed(Arc::new(
                    ThreadAssemblyError::Resource {
                        operation: "workspace physical usage admission",
                        source: Box::new(std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            private,
                        )),
                    },
                ))),
                StudioErrorCode::Storage,
                true,
            ),
            (
                anyhow::Error::new(ConfigRuntimeError::RequiredConfiguration {
                    source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, private),
                }),
                StudioErrorCode::InvalidArgument,
                false,
            ),
        ] {
            let mapped = studio_error_from_anyhow(failure.context(private));
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.retryable, retryable);
            assert!(!serde_json::to_string(&mapped).unwrap().contains(private));
        }
    }

    #[test]
    fn worktree_causes_keep_priority_codes_and_redaction_through_startup() {
        let private = "private-diagnostic-payload";
        for (cause, code, retryable) in [
            (
                WorktreeError::IdentityMismatch("registration missing".into()),
                StudioErrorCode::Conflict,
                false,
            ),
            (
                WorktreeError::MissingHead,
                StudioErrorCode::InvalidArgument,
                false,
            ),
            (
                WorktreeError::InvalidResource(private.into()),
                StudioErrorCode::InvalidArgument,
                false,
            ),
            (WorktreeError::Missing, StudioErrorCode::Unavailable, true),
            (
                WorktreeError::GitExited {
                    args: "worktree add".into(),
                    exit_code: 128,
                    stderr: private.into(),
                },
                StudioErrorCode::Unavailable,
                true,
            ),
        ] {
            let source =
                StudioStartupError::new("workspace", StudioStartupErrorKind::Internal, cause);
            let mapped = studio_error_from_anyhow(anyhow::Error::new(source).context(private));
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.retryable, retryable);
            assert!(!serde_json::to_string(&mapped).unwrap().contains(private));
        }
    }

    #[test]
    fn startup_and_config_keep_distinct_typed_details() {
        let mapped = studio_error_from_anyhow(
            ConfigRuntimeError::StaleRevision {
                expected: 7,
                actual: 9,
            }
            .into(),
        );
        assert_eq!(mapped.code, StudioErrorCode::StaleRevision);
        assert!(mapped.retryable);
        assert_eq!(
            mapped.details.as_deref(),
            Some(&serde_json::json!({"expectedRevision": 7, "actualRevision": 9}))
        );

        let mapped = studio_error_from_anyhow(
            StudioStartupError::new(
                "config",
                StudioStartupErrorKind::Configuration,
                ConfigRuntimeError::RequiredConfiguration {
                    source: std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "private-file-path",
                    ),
                },
            )
            .into(),
        );
        assert_eq!(mapped.code, StudioErrorCode::InvalidArgument);
        assert!(!mapped.retryable);
        let details = mapped.details.as_deref().unwrap();
        assert_eq!(details["startupStep"], "config");
        assert_eq!(details["startupKind"], "Configuration");
        assert_eq!(details["startupIoKind"], "PermissionDenied");
        assert!(
            !serde_json::to_string(&mapped)
                .unwrap()
                .contains("private-file-path")
        );
    }
}

#[cfg(test)]
mod conversation_read_tests {
    use super::*;
    use crate::chat::ChatError;

    #[test]
    fn independent_read_failures_keep_recovery_and_cursor_meaning_without_exposing_payloads() {
        use crate::history::HistoryError;
        use any_agent::thread::{ThreadError, current::CurrentError};
        let private = "private-body-material";
        for (failure, code, retryable, reason) in [
            (
                anyhow::Error::new(CurrentError::ThreadIdentity(private.into())),
                StudioErrorCode::Storage,
                false,
                None,
            ),
            (
                anyhow::Error::new(ThreadError::CurrentResume(Arc::new(
                    CurrentError::ThreadIdentity(private.into()),
                ))),
                StudioErrorCode::Storage,
                false,
                None,
            ),
            (
                anyhow::Error::new(CurrentError::CaptureTimedOut),
                StudioErrorCode::Busy,
                true,
                None,
            ),
            (
                anyhow::Error::new(HistoryError::Integrity(private.into())),
                StudioErrorCode::Storage,
                true,
                None,
            ),
            (
                anyhow::Error::new(HistoryError::InvalidDemand(private.into())),
                StudioErrorCode::InvalidArgument,
                false,
                Some("invalidDemand"),
            ),
            (
                anyhow::Error::new(HistoryError::InvalidCursor),
                StudioErrorCode::StaleRevision,
                false,
                Some("staleReadScope"),
            ),
        ] {
            let mapped = studio_error_from_anyhow(failure.context(private));
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.retryable, retryable);
            assert_eq!(mapped.reason(), reason);
            assert!(!serde_json::to_string(&mapped).unwrap().contains(private));
        }
    }

    #[test]
    fn retained_shared_failure_preserves_typed_mapping_and_original_identity() {
        let original = StudioError::new(
            StudioErrorCode::StaleRevision,
            "The original owner failed",
            false,
        )
        .with_reason(
            crate::StudioErrorReason::StaleReadScope,
            serde_json::json!({"owner": "original"}),
        );
        let expected = serde_json::to_value(&original).unwrap();
        let retained = Arc::new(anyhow::Error::new(original).context("private-owner-diagnostic"));
        let transferred =
            shared_runtime_error(retained.clone()).context("private-reader-diagnostic");
        let adapter = transferred.downcast_ref::<SharedRuntimeError>().unwrap();
        assert!(Arc::ptr_eq(&adapter.0, &retained));
        assert_eq!(
            serde_json::to_value(studio_error_from_anyhow_ref(&transferred)).unwrap(),
            expected
        );
        assert_eq!(
            serde_json::to_value(studio_error_from_anyhow(transferred)).unwrap(),
            expected
        );

        for original in [
            anyhow::Error::new(ChatError::StaleContent),
            anyhow::Error::new(std::io::Error::other("private-io-diagnostic")),
        ] {
            let expected = studio_error_from_anyhow_ref(&original);
            let transferred =
                shared_runtime_error(Arc::new(original.context("private-owner-diagnostic")))
                    .context("private-reader-diagnostic");
            let mapped = studio_error_from_anyhow(transferred);
            assert_eq!(mapped.code, expected.code);
            assert_eq!(mapped.reason(), expected.reason());
            assert_eq!(mapped.retryable, expected.retryable);
            assert!(!serde_json::to_string(&mapped).unwrap().contains("private-"));
        }
    }

    #[test]
    fn demand_and_stale_content_keep_distinct_reasons_without_exposing_bodies() {
        for (failure, code, reason) in [
            (
                ChatError::InvalidDemand("private-body-material".into()),
                StudioErrorCode::InvalidArgument,
                "invalidDemand",
            ),
            (
                ChatError::StaleContent,
                StudioErrorCode::StaleRevision,
                "staleContent",
            ),
        ] {
            let mapped = studio_error_from_anyhow(
                anyhow::Error::new(failure).context("private-body-material"),
            );
            assert_eq!(mapped.code, code);
            assert_eq!(mapped.reason(), Some(reason));
            assert!(!mapped.retryable);
            assert!(
                !serde_json::to_string(&mapped)
                    .unwrap()
                    .contains("private-body-material")
            );
        }
        let missing_chunk = ChatError::History(Box::new(std::io::Error::other(
            "missing chunk with private-body-material",
        )));
        let mapped = studio_error_from_anyhow(anyhow::Error::new(missing_chunk));
        assert_eq!(mapped.code, StudioErrorCode::Storage);
        assert_ne!(mapped.reason(), Some("staleContent"));
        assert!(
            !serde_json::to_string(&mapped)
                .unwrap()
                .contains("private-body-material")
        );
    }
}
