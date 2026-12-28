//! An ordered, loopback-only provider wire fixture shared by integration tests and GUI runs.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

pub mod agent_definitions;
mod context_replay_recovery;
pub mod delegation;
mod lua;
pub use lua::catalogue as callable_tool_names;
pub use lua::{lua_string, program_source as lua_program_source, source_with_args};
mod model_catalog;
mod provider_usage;
mod question_history;
mod skill_activity;
pub mod timeline_concept;
mod tool_directory;
mod wait_events;
mod web_search;
pub use context_replay_recovery::{
    ReplayExpectation, gui_context_replay_recovery_script, replay_output, replay_tool_arguments,
};
pub use provider_usage::{
    BalanceFixtureEntry, BalanceFixtureState, CONTROL_PATH as PROVIDER_USAGE_CONTROL_PATH,
    DENIED_QUOTA_CATEGORY, DENIED_QUOTA_KEY, FAST_QUOTA_KEY,
    FAST_RATE_LIMITED_CATEGORY as PROVIDER_USAGE_FAST_RATE_LIMITED_CATEGORY,
    FAST_TRANSIENT_CATEGORY as PROVIDER_USAGE_FAST_TRANSIENT_CATEGORY,
    INITIAL_MODELS_KEYLESS_CATEGORY as PROVIDER_USAGE_INITIAL_MODELS_KEYLESS_CATEGORY,
    MCP_KEY as PROVIDER_USAGE_MCP_KEY, MCP_PATH as PROVIDER_USAGE_MCP_PATH,
    MCP_TOOL_NAME as PROVIDER_USAGE_MCP_TOOL_NAME,
    PLAN_EXPIRED_CATEGORY as PROVIDER_USAGE_PLAN_EXPIRED_CATEGORY, PLAN_QUOTA_KEY,
    PLAN_RATE_LIMITED_CATEGORY as PROVIDER_USAGE_PLAN_RATE_LIMITED_CATEGORY,
    PLAN_TRANSIENT_CATEGORY as PROVIDER_USAGE_PLAN_TRANSIENT_CATEGORY, PlanQuotaFixtureState,
    PlanQuotaWindowFixture, PlanQuotaWindowKind, ProviderUsageControl, ProviderUsageLiveState,
    RELEASE_PATH as PROVIDER_USAGE_RELEASE_PATH, SLOW_QUOTA_KEY,
    STATE_PATH as PROVIDER_USAGE_STATE_PATH, is_provider_usage_owned_reject,
};
pub use question_history::{
    GUI_QUESTION_HISTORY_LABEL_ANSWER, GUI_QUESTION_HISTORY_LABEL_ID,
    GUI_QUESTION_HISTORY_NOTES_ANSWER, GUI_QUESTION_HISTORY_NOTES_ID, GUI_QUESTION_HISTORY_PROMPT,
    GUI_QUESTION_HISTORY_STYLE_ANSWER, GUI_QUESTION_HISTORY_STYLE_ID,
    gui_question_history_answers_json, gui_question_history_script,
};
pub use skill_activity::{
    ANSWER_FIRST as SKILL_ACTIVITY_ANSWER_FIRST, ANSWER_MIXED as SKILL_ACTIVITY_ANSWER_MIXED,
    ANSWER_RELOAD as SKILL_ACTIVITY_ANSWER_RELOAD, ANSWER_REOPEN as SKILL_ACTIVITY_ANSWER_REOPEN,
    BODY_MARKER_LONG as SKILL_ACTIVITY_BODY_LONG, BODY_MARKER_SHORT as SKILL_ACTIVITY_BODY_SHORT,
    COMPACTION_PROMPT as SKILL_ACTIVITY_COMPACTION_PROMPT,
    DYNAMIC_DELETED as SKILL_ACTIVITY_DYNAMIC_DELETED,
    DYNAMIC_INVALID as SKILL_ACTIVITY_DYNAMIC_INVALID,
    DYNAMIC_INVALID_MARKER as SKILL_ACTIVITY_DYNAMIC_INVALID_MARKER,
    EXEC_MARKER as SKILL_ACTIVITY_EXEC_MARKER, PROMPT_CANCEL as SKILL_ACTIVITY_PROMPT_CANCEL,
    PROMPT_FIRST as SKILL_ACTIVITY_PROMPT_FIRST, PROMPT_MIXED as SKILL_ACTIVITY_PROMPT_MIXED,
    PROMPT_RELOAD as SKILL_ACTIVITY_PROMPT_RELOAD, PROMPT_REOPEN as SKILL_ACTIVITY_PROMPT_REOPEN,
    SKILL_LONG as SKILL_ACTIVITY_LONG_NAME, SKILL_MISSING as SKILL_ACTIVITY_MISSING_NAME,
    SKILL_SHORT as SKILL_ACTIVITY_SHORT_NAME, SUPPORT_FILE as SKILL_ACTIVITY_SUPPORT_FILE,
    SUPPORT_MARKER as SKILL_ACTIVITY_SUPPORT_MARKER, script as skill_activity_script,
};
pub use wait_events::{MARK_PROCESS_CLOSE, MARK_PROCESS_START, gui_wait_events_script};
pub use web_search::{
    CHILD_PROFILE_ID, DEEPSEEK_FETCH_PATH, DEEPSEEK_SEARCH_KEY, DEEPSEEK_SEARCH_PATH,
    MARK_CHILD_SEARCH, MARK_DEEPSEEK_SEARCH, MARK_EXPECT_NO_SEARCH_TOOLS, MARK_EXPECT_SEARCH_TOOLS,
    MARK_MCP_SEARCH, MARK_OPENAI_SEARCH, MARK_SLOW_RESPONSE, MARK_SPAWN_CHILD, MCP_KEY, MCP_PATH,
    MCP_SERVER_ID, MCP_TOOL_NAME, OPENAI_SEARCH_KEY, OPENAI_SEARCH_PATH, WebSearchFault,
    WebSearchOptions, gui_web_search_script,
};

mod mcp_stdio;
pub use mcp_stdio::{McpStdioOptions, run_mcp_stdio};

mod stdio_peer;
pub use stdio_peer::proc_start_ticks;

mod lsp_stdio;
pub use lsp_stdio::{LspStdioOptions, run_lsp_stdio};

pub mod harbor;
pub mod markdown_layout;

mod tool_peer;
pub use tool_peer::{ToolPeerOptions, run_tool_peer};

/// Isolated loopback Feishu HTTP/WebSocket peer for native bot acceptance.
///
/// Canonical namespace: [`feishu`]. This crate owns the environment only and
/// does not import production bot adapters or decide product authorization,
/// Thread mapping, or send-operation outcomes.
pub mod feishu;

pub use model_catalog::kick_hang_probes as model_catalog_kick_hang_probes;
pub use model_catalog::self_check as model_catalog_self_check;
pub use model_catalog::{
    CONTROL_FILE_NAME as MODEL_CATALOG_CONTROL_FILE_NAME,
    CONTROL_PATH as MODEL_CATALOG_CONTROL_PATH, DEEPSEEK_MODELS_CAPTURE,
    DEEPSEEK_PATH as MODEL_CATALOG_DEEPSEEK_PATH, MIMO_MEDIA_MODEL_IDS,
    MIMO_PATH as MODEL_CATALOG_MIMO_PATH, ModelCatalogControl, ModelCatalogProviderControl,
    ModelCatalogRequestReport, OPENAI_PATH as MODEL_CATALOG_OPENAI_PATH,
    OPENAI_SECOND_PATH as MODEL_CATALOG_OPENAI_SECOND_PATH,
};

mod diagnostics;
pub mod fault;
pub mod protocol;
pub mod providers;
mod scenario;
mod scenes;
mod server;
mod transport;
pub use diagnostics::*;
pub use protocol::*;
pub use scenario::*;
pub use scenes::*;
pub use server::*;
use transport::*;

#[cfg(test)]
mod tests;
