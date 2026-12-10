//! 通过 Thread 的不透明扩展访问会话笔记。
use super::*;
use any_agent::binding::{BindingError, ToolCallPolicy, decode_tool_input, prepare_registration};
use any_agent::context::OpaquePayload;
use any_agent::thread::extensions::ExtensionMutation;
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, Registration, ToolError, ToolExposure},
};

const NOTE_FORMAT: &str = "pl.tool.session-note";

/// A note operation with no mutable state outside its owning Thread.
#[derive(Debug)]
pub struct NoteTool {
    definition: pl_agent_tool::ToolDefinition,
    kind: SessionNoteToolKind,
}

/// 准备单个笔记操作，写入和补丁操作获得扩展更新权限。
///
/// 注册为 Lua 业务工具。宿主可在安装前设置授权策略。
pub fn registration(kind: SessionNoteToolKind) -> std::result::Result<Registration, BindingError> {
    let definition = kind.declaration();
    let prepared =
        prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
    let contract = match kind {
        SessionNoteToolKind::Read => "builtin.read_session_note@1",
        SessionNoteToolKind::Search => "builtin.search_session_note@1",
        SessionNoteToolKind::Write => "builtin.write_session_note@1",
        SessionNoteToolKind::ApplyPatch => "builtin.apply_session_note_patch@1",
    };
    let registration = prepared
        .attach(pl_agent_tool::ToolHandle::new(NoteTool::new(
            kind, definition,
        )))
        .with_exposure(ToolExposure::Program {
            parallel: kind.supports_parallel_tool_calls(),
        })
        .with_presentation_contract(any_agent::model::ToolPresentationContract::new(contract));
    Ok(match kind {
        SessionNoteToolKind::Read | SessionNoteToolKind::Search => registration,
        SessionNoteToolKind::Write | SessionNoteToolKind::ApplyPatch => {
            registration.with_extension_updates()
        }
    })
}

impl pl_agent_tool::Tool for NoteTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> std::result::Result<ToolOutput, ToolError> {
        self.execute_note(input, context).await
    }
}

impl NoteTool {
    /// Constructs an operation over the invocation's immutable extension snapshot.
    pub fn new(kind: SessionNoteToolKind, definition: pl_agent_tool::ToolDefinition) -> Self {
        Self { definition, kind }
    }

    async fn execute_note(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> std::result::Result<ToolOutput, ToolError> {
        if context.cancellation.is_cancelled() {
            return Err(ToolError::new(any_agent::thread::ThreadError::Cancelled));
        }
        let previous = context.extensions.get(NOTE_FORMAT);
        if previous.is_some_and(|record| {
            record.payload.format() != NOTE_FORMAT || record.payload.version() != 1
        }) {
            return Err(SessionNoteError::execution_failed(
                "unsupported saved note format or version",
            )
            .into_tool_error());
        }
        let mut note = NoteSnapshot {
            revision: previous.map_or(0, |record| record.revision),
            content: previous
                .map_or_else(String::new, |record| record.payload.content().to_owned()),
            content_hash: String::new(),
        };
        note.content_hash = any_agent::context::content_hash(note.content.as_bytes());
        let mut mutations = Vec::new();
        let result = match self.kind {
            SessionNoteToolKind::Read => {
                let args: ReadInput = decode_tool_input(&input)?;
                let output = read_note(args, &note).map_err(SessionNoteError::into_tool_error)?;
                serde_json::to_value(output).map_err(ToolError::new)?
            }
            SessionNoteToolKind::Search => {
                let args: SearchInput = decode_tool_input(&input)?;
                let output = search_note(args, &note).map_err(SessionNoteError::into_tool_error)?;
                serde_json::to_value(output).map_err(ToolError::new)?
            }
            SessionNoteToolKind::Write | SessionNoteToolKind::ApplyPatch => {
                let (content, mutated_status) = match self.kind {
                    SessionNoteToolKind::Write => {
                        let args: WriteInput = decode_tool_input(&input)?;
                        validate_expected_revision(Some(args.expected_revision), note.revision)
                            .map_err(SessionNoteError::into_tool_error)?;
                        (args.content, NoteMutationStatus::Written)
                    }
                    SessionNoteToolKind::ApplyPatch => {
                        let args: ApplyPatchInput = decode_tool_input(&input)?;
                        validate_expected_revision(Some(args.expected_revision), note.revision)
                            .map_err(SessionNoteError::into_tool_error)?;
                        let content = patch::apply(
                            (!note.content.is_empty()).then(|| note.content.clone()),
                            &args.patch,
                        )
                        .await
                        .map_err(SessionNoteError::into_tool_error)?;
                        (content, NoteMutationStatus::Patched)
                    }
                    SessionNoteToolKind::Read | SessionNoteToolKind::Search => {
                        unreachable!("write operation selected above")
                    }
                };
                if content.len() > MAX_SESSION_NOTE_BYTES {
                    return Err(SessionNoteError::invalid_argument(
                        match self.kind {
                            SessionNoteToolKind::Write => "content",
                            SessionNoteToolKind::ApplyPatch => "patch",
                            SessionNoteToolKind::Read | SessionNoteToolKind::Search => {
                                unreachable!("write operation selected above")
                            }
                        },
                        format!("session note exceeds {MAX_SESSION_NOTE_BYTES} bytes"),
                        format!(
                            "Keep the session note within {MAX_SESSION_NOTE_BYTES} UTF-8 bytes."
                        ),
                    )
                    .into_tool_error());
                }
                let status = if content != note.content {
                    note.revision = context.extension_sequence.checked_add(1).ok_or_else(|| {
                        SessionNoteError::execution_failed("note revision exhausted")
                            .into_tool_error()
                    })?;
                    note.content = content;
                    note.content_hash = any_agent::context::content_hash(note.content.as_bytes());
                    mutations.push(ExtensionMutation::Put {
                        id: NOTE_FORMAT.into(),
                        expected_revision: previous.map(|record| record.revision),
                        payload: OpaquePayload::new(NOTE_FORMAT, 1, note.content.clone()).map_err(
                            |error| {
                                SessionNoteError::execution_failed(error.to_string())
                                    .into_tool_error()
                            },
                        )?,
                    });
                    mutated_status
                } else {
                    NoteMutationStatus::Unchanged
                };
                serde_json::to_value(note_result(status, &note)).map_err(ToolError::new)?
            }
        };
        Ok(ToolOutput::json(result).with_extension_mutations(mutations))
    }
}
