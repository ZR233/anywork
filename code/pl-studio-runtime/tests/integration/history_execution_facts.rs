use crate::support;

use anyhow::{Context, Result, ensure};
use pl_studio_runtime::{
    ChatAtomKind, ChatScope, ThreadWorkspaceMode,
    history::{
        HISTORY_SCHEMA_VERSION, HistoryBusinessRowHead, HistoryDemand, HistoryEventsQuery,
        decode_event_envelope,
    },
};
use sea_orm::{ConnectionTrait, Database, DbBackend, Statement};
use support::{Environment, completed_prompt, prompt_step, text_reply};

#[tokio::test]
async fn durable_reopen_uses_original_records_without_execution_or_run_copies() -> Result<()> {
    let mut env = Environment::new(
        vec![prompt_step(
            "facts",
            0,
            text_reply("真实原件与恢复🧭", "facts"),
        )],
        vec![],
    )
    .await?;
    let result = async {
        let started = env.start(ThreadWorkspaceMode::Worktree, "facts").await?;
        let id = &started.thread.id;
        let turn = completed_prompt(&env.runtime, id, "facts").await?;
        env.runtime.synchronize_thread_observation(id).await?;
        env.restart().await?;
        let saved = support::saved(&env.home, id).await?;

        let meta = env.runtime.thread_session_meta(id).await?;
        ensure!(
            !meta.execution_present,
            "cold SessionMeta replayed an execution"
        );
        ensure!(
            meta.active_turn.is_none(),
            "cold SessionMeta exposed an active Turn after completed history"
        );

        let demand = HistoryDemand {
            max_rows: 128,
            max_bytes: 256 * 1024,
        };
        let reader = env
            .runtime
            .sessions()
            .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
            .await?;
        let originals = reader
            .events_page(
                HistoryEventsQuery::Originals {
                    scope: ChatScope {
                        query_class: pl_studio_runtime::ChatClassFilter::All {},
                        parent_id: None,
                    },
                },
                None,
                None,
                demand,
            )
            .await?;
        let mut text_identity = None;
        let mut saw_inference = false;
        for event in originals.entries {
            let Some(original) = &event.original else {
                continue;
            };
            saw_inference |= original.original_kind == ChatAtomKind::Inference;
            let envelope = decode_event_envelope(&event)?;
            ensure!(envelope.contract == pl_studio_runtime::history::EVENT_SCHEMA);
            if original.original_kind != ChatAtomKind::Text {
                continue;
            }
            let Some(bytes) = support::public_event_material(&env.runtime, id, &envelope.fields["text"]).await? else {
                anyhow::bail!("text original has no body");
            };
            if bytes == "真实原件与恢复🧭".as_bytes() {
                ensure!(text_identity.is_none(), "text original was duplicated");
                text_identity = Some(event.event_id.clone());
            }
        }
        ensure!(saw_inference, "history lost the inference diagnostic");
        let text_identity = text_identity.context("real model text original")?;
        let page = reader.turns_page(None, None, demand).await?;
        ensure!(page.entries.iter().any(|entry| matches!(
            &entry.head,
            HistoryBusinessRowHead::Turn(head) if head.turn_id == turn.id
        )));
        let events = reader.events_page(
            HistoryEventsQuery::Turn { turn_id: turn.id.clone() },
            Some(page.cut), None, demand,
        ).await?;
        ensure!(events.entries.iter().any(|entry| entry.event_id == text_identity));
        reader.close().await;

        let db = Database::connect(format!("sqlite://{}?mode=ro", saved.path.display())).await?;
        let check = async {
            let rows = db
                .query_all_raw(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('history_items','conversation_atom_facts','conversation_items','session_checkpoint','current_context')",
                ))
                .await?;
            ensure!(rows.is_empty(), "retired execution/current tables remain");
            let identity = db
                .query_one_raw(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT schema_version,thread_id FROM history_store_meta WHERE singleton=1",
                ))
                .await?
                .context("history identity")?;
            ensure!(identity.try_get::<i64>("", "schema_version")? == i64::from(HISTORY_SCHEMA_VERSION));
            ensure!(identity.try_get::<String>("", "thread_id")?.as_str() == id.as_str());
            Ok(())
        }
        .await;
        db.close().await?;
        check
    }
    .await;
    env.finish(result).await
}
