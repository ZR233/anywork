use any_agent::{
    Agent, AgentHost,
    model::DynModelSession,
    thread::{EventReadError, RuntimeFact},
};
use std::{num::NonZeroUsize, time::Duration};

use crate::support::text;

#[tokio::test]
async fn memory_agent_keeps_recent_commits_and_reports_explicit_gaps() {
    let agent = Agent::start_without_model("observation".into()).unwrap();
    assert_retention_gap(agent.host()).await;
    agent.close().await.unwrap();
}

#[tokio::test]
async fn attempt_id_format_does_not_disable_history_eviction() {
    let (model, _) = crate::support::ScriptedModel::new(&[]);
    let host = AgentHost::start("legacy-observation".into(), DynModelSession::new(model)).unwrap();
    assert_retention_gap(&host).await;
    host.close().await.unwrap();
}

async fn assert_retention_gap(host: &AgentHost) {
    let (snapshot, mut observer) = host.observe();
    let after = snapshot.cursor;
    assert_eq!(after, snapshot.view.commit_sequence);
    for index in 0..530 {
        host.patch_runtime_facts(vec![RuntimeFact {
            source_id: "runtime".into(),
            content: vec![text(&format!("fact {index}"))],
        }])
        .await
        .unwrap();
    }
    let future = host.snapshot().commit_sequence + 1;
    assert_eq!(
        host.committed_after(future, NonZeroUsize::MIN).unwrap_err(),
        EventReadError::FutureCursor {
            after: future,
            published: future - 1,
        }
    );
    let next_available = match host.committed_after(after, NonZeroUsize::MIN).unwrap_err() {
        EventReadError::EventGap {
            after: cursor,
            next_available,
        } => {
            assert_eq!(after, cursor);
            assert!(next_available > after + 1);
            next_available
        }
        error => panic!("expected a retention gap, got {error}"),
    };

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observer.next())
            .await
            .unwrap()
            .unwrap_err(),
        EventReadError::EventGap {
            after,
            next_available,
        },
    );
    observer.seek(next_available - 1);
    let first = tokio::time::timeout(Duration::from_secs(2), observer.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.sequence(), next_available);
    assert_eq!(
        first.effect.runtime_facts.as_ref().unwrap()[0].source_id,
        "runtime"
    );
    let next = observer.next().await.unwrap().unwrap();
    assert_eq!(next.sequence(), next_available + 1);
    assert!(!host.snapshot().persistence.pressure_paused);
}
