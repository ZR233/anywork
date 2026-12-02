#![recursion_limit = "256"]
#[path = "integration/chat_detail.rs"]
mod chat_detail;
#[path = "integration/chat_page.rs"]
mod chat_page;
#[path = "integration/chat_performance.rs"]
mod chat_performance;
#[path = "integration/chat_producer.rs"]
mod chat_producer;
#[path = "integration/chat_tail.rs"]
mod chat_tail;
#[path = "integration/delegation_models.rs"]
mod delegation_models;
#[path = "integration/history_execution_facts.rs"]
mod history_execution_facts;
#[path = "integration/history_store.rs"]
mod history_store;
#[path = "integration/runtime_composer.rs"]
mod runtime_composer;
#[path = "integration/runtime_file_display.rs"]
mod runtime_file_display;
#[path = "integration/runtime_live_tool_skill.rs"]
mod runtime_live_tool_skill;
#[cfg(target_os = "linux")]
#[path = "integration/runtime_lsp_configuration.rs"]
mod runtime_lsp_configuration;
#[path = "integration/runtime_mcp_refresh.rs"]
mod runtime_mcp_refresh;
#[path = "integration/runtime_model_handoff.rs"]
mod runtime_model_handoff;
#[path = "integration/runtime_session_note.rs"]
mod runtime_session_note;
#[path = "integration/runtime_skill_resident_prompt.rs"]
mod runtime_skill_resident_prompt;
#[path = "integration/runtime_worktree_identity.rs"]
mod runtime_worktree_identity;
#[expect(dead_code, reason = "shared isolated runtime fixtures")]
mod support;
#[path = "support/timeline.rs"]
mod timeline_support;
#[path = "integration/workflow_plan_restart_recovery.rs"]
mod workflow_plan_restart_recovery;
#[path = "integration/worktree_lifecycle.rs"]
mod worktree_lifecycle;
