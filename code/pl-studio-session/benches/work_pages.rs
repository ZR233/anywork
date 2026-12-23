#[path = "../tests/support/history_events.rs"]
mod history_events;
use anyhow::Result;
use history_events::{make_text_event, make_tool_event};
use pl_studio_protocol::ThreadTextChannel;
use pl_studio_storage::history::{HistoryEventKind, HistoryLimits, HistoryStore};
use pl_studio_storage::resource_store::FileResourceStore;
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    const PAGE_SIZE: u32 = 32;
    let total = std::env::var("ANYWORK_WORK_SCALE_MEMBERS")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(100_000);
    anyhow::ensure!(total >= PAGE_SIZE as usize);
    let result_size = std::env::var("ANYWORK_WORK_SCALE_RESULT_BYTES")
        .ok()
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(16 * 1024 * 1024);
    let trace = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .without_time()
        .finish();
    let _subscriber = tracing::subscriber::set_default(trace);
    let directory = tempfile::tempdir()?;
    let store = HistoryStore::open(
        &directory.path().join("history.sqlite"),
        "work-scale",
        HistoryLimits::default(),
    )
    .await?;
    let resources = &FileResourceStore::new(directory.path().join("resources"));
    store
        .accept_batch(&[make_tool_event(
            "large-start",
            "large",
            "shell",
            HistoryEventKind::ToolCalled,
            "{\"command\":\"cat result.txt\"}",
            None,
            "turn",
            resources,
        )?])
        .await?;
    let lower = store
        .accept_batch(&[make_text_event(
            "open",
            HistoryEventKind::InputAccepted,
            Some(ThreadTextChannel::User),
            "start",
            "turn",
            resources,
        )?])
        .await?[0];
    let result = "x".repeat(result_size);
    store
        .accept_batch(&[make_tool_event(
            "large-completion",
            "large",
            "shell",
            HistoryEventKind::ToolCompleted,
            "{}",
            Some(&result),
            "turn",
            resources,
        )?])
        .await?;
    drop(result);
    for start in (1..total).step_by(1024) {
        let events = (start..(start + 1024).min(total))
            .map(|index| {
                make_text_event(
                    &format!("work-{index}"),
                    HistoryEventKind::ReasoningCompleted,
                    None,
                    "bounded",
                    "turn",
                    resources,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        store.accept_batch(&events).await?;
    }
    let boundary = store
        .accept_batch(&[make_text_event(
            "boundary",
            HistoryEventKind::InputAccepted,
            Some(ThreadTextChannel::User),
            "next",
            "turn",
            resources,
        )?])
        .await?[0];
    let reader = store.reader();
    use pl_studio_storage::history::{HistoryDemand, HistoryEventsQuery};
    let demand = || HistoryDemand {
        max_rows: PAGE_SIZE,
        max_bytes: 256 * 1024,
    };
    let started = std::time::Instant::now();
    let events = reader
        .events_page(HistoryEventsQuery::AllEvents, None, None, demand())
        .await?;
    let event_time = started.elapsed();
    assert_eq!(events.entries.len(), PAGE_SIZE as usize);
    assert_eq!(events.entries[0].seq, boundary);
    let started = std::time::Instant::now();
    let timeline = reader.timeline_page(None, None, demand()).await?;
    let timeline_time = started.elapsed();
    assert!(!timeline.entries.is_empty());
    println!("members={total} events={event_time:?} timeline={timeline_time:?}");
    let load = |cursor| {
        pl_studio_session::timeline::TimelineDataLayer::load_work_group_members(
            &reader,
            Some(lower),
            Some(boundary),
            cursor,
            PAGE_SIZE,
        )
    };

    let began = std::time::Instant::now();
    let mut cursor = None;
    let mut seen = 0;
    let mut pages = 0;
    let mut middle = None;
    let tail = loop {
        if middle.is_none() && seen >= total / 2 {
            middle = cursor.clone();
        }
        let page = load(cursor.clone()).await?;
        pages += 1;
        assert!(page.members.len() <= PAGE_SIZE as usize);
        for member in page.members {
            let id = if seen == 0 {
                "call:large".into()
            } else {
                format!("work-{seen}")
            };
            assert_eq!(member.id(), id);
            seen += 1;
        }
        let Some(next) = page.next else {
            break cursor;
        };
        cursor = Some(next);
    };
    assert_eq!(seen, total);
    let total_ms = began.elapsed().as_secs_f64() * 1_000.0;
    for (label, cursor) in [("first", None), ("middle", middle), ("tail", tail)] {
        let mut durations = Vec::new();
        let result = load(cursor.clone()).await?;
        let bytes = serde_json::to_vec(&result)?.len();
        for _ in 0..21 {
            let started = std::time::Instant::now();
            let page = load(cursor.clone()).await?;
            durations.push(started.elapsed().as_secs_f64() * 1_000.0);
            assert_eq!(page, result);
        }
        durations.sort_by(f64::total_cmp);
        eprintln!(
            "history_work_scale members={seen} pages={pages} body_bytes={result_size} \
            page={label} p50_ms={:.3} p95_ms={:.3} encoded_bytes={bytes} total_ms={total_ms:.3}",
            durations[10], durations[19]
        );
    }
    reader.close().await;
    store.close().await?;
    Ok(())
}
