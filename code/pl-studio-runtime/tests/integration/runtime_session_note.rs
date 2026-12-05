use crate::support;
use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Step};
use pl_studio_runtime::ThreadWorkspaceMode;
use serde_json::json;

#[tokio::test]
async fn deferred_session_note_rejects_stale_writer_and_survives_restart() -> Result<()> {
    let mut env = support::Environment::new(
        vec![
            support::prompt_step(
                "write-note",
                0,
                support::tool_reply(
                    "discover_tools",
                    "select-writer",
                    json!({"op":"details","ids":["write_session_note"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "select-writer",
                "write_session_note",
                1,
                support::program_reply(
                    "write_session_note",
                    "write-once",
                    json!({"expectedRevision":0,"content":"kept"}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "write-once",
                "revision",
                2,
                support::program_error_reply(
                    "write_session_note",
                    "stale-writer",
                    json!({"expectedRevision":0,"content":"lost update"}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "stale-writer",
                "session note revision mismatch",
                3,
                support::text_reply("done", "written"),
            ),
            support::prompt_step(
                "read-note",
                4,
                support::tool_reply(
                    "discover_tools",
                    "select-reader",
                    json!({"op":"details","ids":["read_session_note"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "select-reader",
                "read_session_note",
                5,
                support::program_reply("read_session_note", "read-again", json!({})),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "read-again",
                "kept",
                6,
                support::text_reply("done", "restored"),
            ),
        ],
        Vec::new(),
    )
    .await?;
    let result = async {
        let thread = env
            .start(ThreadWorkspaceMode::Local, "write-note")
            .await?
            .thread
            .id;
        support::completed(&env, &thread, "write-note").await?;
        let written = support::receipt(&env.root_provider, "write-once")?;
        let revision = written["revision"]
            .as_u64()
            .context("accepted write revision")?;
        ensure!(revision > 0);
        ensure!(
            support::tool_output(&env.root_provider, "stale-writer")?
                .contains("session note revision mismatch")
        );
        env.restart().await?;
        support::submit(&env, &thread, "read-note").await?;
        let restored = support::receipt(&env.root_provider, "read-again")?;
        ensure!(restored["text"] == "kept" && restored["revision"] == revision);
        Ok(())
    }
    .await;
    env.finish(result).await
}
