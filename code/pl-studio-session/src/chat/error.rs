//! Timeline 内容源的类型化失败。
//!
//! 分类只由类型决定，调用方不解析错误文本：非法参数与游标、预算耗尽与存储故障彼此独立，
//! 损坏、迁移失败与空库不会被压成同一种“到头”。

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    /// One identity or one completion sequence was published with a different payload.
    ///
    /// A sealed record is immutable: the same identity with the same payload is idempotent, and any
    /// other combination — a different body at the same identity, or two identities at one sequence —
    /// is a contract error, never an overwrite.
    #[error("chat completion has a conflicting identity or payload: {0}")]
    Conflict(String),
    /// A request carried an unsupported identity, cursor, ceiling or content offset.
    ///
    /// The rejected input is reported instead of being silently clamped, so a caller never believes
    /// it read a wider page or a larger block than it asked for.
    #[error("invalid chat request: {0}")]
    InvalidArgument(String),
    #[error("invalid chat read demand: {0}")]
    InvalidDemand(String),
    #[error("chat content generation is stale")]
    StaleContent,
    /// A history port returned more items or encoded bytes than its reserved demand allowed.
    #[error("chat history exceeds the reserved read budget: {0}")]
    Overloaded(String),
    #[error("chat history failed: {0}")]
    History(#[source] Box<dyn std::error::Error + Send + Sync>),
}
