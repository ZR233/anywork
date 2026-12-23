#[expect(
    dead_code,
    reason = "shared isolated fixtures also serve other integration test binaries"
)]
#[path = "../tests/support/mod.rs"]
mod support;

use anyhow::{Context, Result, ensure};
use pl_studio_runtime::ThreadWorkspaceMode;
use support::{Environment, prompt_step};
#[path = "../tests/support/history_read.rs"]
mod history_read;
use history_read::*;
#[tokio::main]
async fn main() -> Result<()> {
    const ITEMS: usize = 2_000;
    const OUTPUT_BYTES: u64 =
        (pl_provider_fixture::GUI_STREAMING_OUTPUT_REFERENCE_TOKENS * 2) as u64;
    let prompt = "current-history-scale";
    let mut env = Environment::new(
        vec![prompt_step(
            prompt,
            0,
            pl_provider_fixture::gui_streaming_output_reply(ITEMS, 1),
        )],
        vec![],
    )
    .await?;
    let result = async {
        let thread = env.start(ThreadWorkspaceMode::Worktree, prompt).await?;
        let id = &thread.thread.id;
        let history = env
            .runtime
            .sessions()
            .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        history
            .capture()
            .await
            .context("scale History could not capture its initial cut")?;
        let terminal = support::completed_prompt(&env.runtime, id, prompt).await?;
        ensure!(matches!(
            terminal.state,
            pl_studio_runtime::TurnState::Completed(_)
        ));
        let started = std::time::Instant::now();
        let published = public_history(&env.runtime, id, &history).await?;
        let conn_events = connection_boundaries(&history).await?;
        ensure!(
            output_shape(&published) == (ITEMS, OUTPUT_BYTES)
                && published.recoveries.is_empty()
                && conn_events.is_empty(),
            "scale output changed: shape={:?}, conn_events={}",
            output_shape(&published),
            conn_events.len()
        );
        println!(
            "history items={ITEMS} read_ms={}",
            started.elapsed().as_millis()
        );
        history.close().await;

        env.runtime.synchronize_thread_observation(id).await?;
        env.restart().await?;
        let restored = env
            .runtime
            .sessions()
            .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        ensure!(
            public_history(&env.runtime, id, &restored).await? == published,
            "cold History changed scale identities, order or bytes"
        );
        restored.close().await;
        ensure!(
            env.root_provider.recorded().len() == 1,
            "scale fixture made more than one provider request"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}
