//! Reader regressions: generations are counted per `gen_metadata` row, references may mix
//! model and tool steps, and an unproven owner keeps a generation pending.

use super::fixture::{self, Fixture, TEXT};
use super::*;

fn boundary(finished: bool) -> PromptBoundary {
    PromptBoundary {
        run_id: "7:1".into(),
        record_id: "acp:generation:1".into(),
        started_at: fixture::at(fixture::START),
        finished_at: finished.then(|| fixture::at(fixture::FINISH)),
        prompt: PromptMatch::LastUserText(fixture::fingerprint(TEXT)),
    }
}

async fn two_generation_turn(fixture: &mut Fixture) {
    fixture.prompt(2, 100).await;
    // A tool step of the same turn; a generation may reference it next to its model step.
    fixture.step(4, 132, 3, &[0x0a, 2, 0x08, 102]).await;
    for (model, start, counters) in [
        (3, 101, &[0x10, 50, 0x20, 10, 0x28, 30][..]),
        (5, 105, &[0x10, 20, 0x28, 60]),
    ] {
        fixture
            .model_with_counters(model, start, start + 1, 40, counters)
            .await;
    }
    // The first generation references the model step and the tool step together.
    fixture
        .generation_with_counters(0, &[3, 4], 40, None, &[0x10, 50, 0x20, 10, 0x28, 30])
        .await;
    fixture
        .generation_with_counters(1, &[5], 40, None, &[0x10, 20, 0x28, 60])
        .await;
}

#[tokio::test]
async fn generations_are_counted_per_row_and_may_reference_tool_steps() {
    let mut fixture = Fixture::new().await;
    two_generation_turn(&mut fixture).await;
    let scan = read_generations(&fixture.database, &[boundary(true)], None, &[])
        .await
        .expect("identified archive");
    assert!(scan.pending.is_empty(), "both owners are proven");
    assert!(scan.skipped.is_empty(), "both generations verify");
    assert_eq!(scan.cursor, Some(1));
    let [first, second] = scan.generations.as_slice() else {
        panic!(
            "expected exactly two generations, got {:?}",
            scan.generations
        );
    };
    assert_eq!((first.generation_index, second.generation_index), (0, 1));
    assert_eq!(first.prompt_index, 2);
    assert_eq!(second.prompt_index, 2);
    assert_eq!(first.counters.output_tokens, Some(40));
    assert_eq!(first.counters.input_tokens, Some(90));
    // 真机字段映射：字段 5 是缓存读、字段 4 是缓存写。
    assert_eq!(first.counters.cache_read_tokens, Some(30));
    assert_eq!(first.counters.cache_write_tokens, Some(10));
    assert_eq!(first.counters.total_tokens, Some(130));
    assert_eq!(second.counters.input_tokens, Some(80));
    assert_eq!(first.response_millis, 1_000);
    assert_eq!(first.ttft_millis, Some(1_000));
    assert_eq!(first.streaming_millis, Some(1_000));

    // An incremental read after the cursor returns nothing and never rescans.
    let again = read_generations(&fixture.database, &[boundary(true)], scan.cursor, &[])
        .await
        .expect("identified archive");
    assert!(again.generations.is_empty() && again.pending.is_empty());
}

#[tokio::test]
async fn a_generation_is_retried_when_its_model_step_arrives_later() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(2, 100).await;
    fixture.generation(0, &[3], 40).await;
    let early = read_generations(&fixture.database, &[boundary(false)], None, &[])
        .await
        .unwrap();
    assert_eq!(early.cursor, Some(0));
    assert_eq!(early.pending, vec![0]);
    assert!(early.generations.is_empty() && early.skipped.is_empty());
    fixture.model(3, 101, 102, 40).await;
    let ready = read_generations(
        &fixture.database,
        &[boundary(false)],
        early.cursor,
        &early.pending,
    )
    .await
    .unwrap();
    assert_eq!(ready.generations.len(), 1);
    assert_eq!(ready.generations[0].counters.output_tokens, Some(40));
    assert!(ready.pending.is_empty() && ready.skipped.is_empty());
}

#[tokio::test]
async fn a_generation_without_a_proven_owner_stays_pending() {
    let mut fixture = Fixture::new().await;
    two_generation_turn(&mut fixture).await;
    // 边界有效但与本轮文本不匹配：生成保持待定，绝不按最近一轮猜测。
    let mut foreign = boundary(true);
    foreign.prompt = PromptMatch::LastUserText(fixture::fingerprint("另一个合成问"));
    let scan = read_generations(&fixture.database, &[foreign.clone()], None, &[])
        .await
        .expect("identified archive");
    assert!(scan.generations.is_empty(), "no boundary proves an owner");
    assert_eq!(scan.pending, vec![0, 1]);
    assert!(scan.skipped.is_empty());

    // 重试同一批待定索引仍然不会被错误归属。
    let scan = read_generations(&fixture.database, &[foreign], None, &[0, 1])
        .await
        .expect("identified archive");
    assert!(scan.generations.is_empty());
    assert_eq!(scan.pending, vec![0, 1]);
}

#[tokio::test]
async fn a_wrong_archive_identity_reads_nothing() {
    let mut fixture = Fixture::new().await;
    two_generation_turn(&mut fixture).await;
    let renamed = fixture
        .directory
        .path()
        .join("0f0f0f0f-0000-4000-8000-000000000000.db");
    tokio::fs::copy(&fixture.database, &renamed)
        .await
        .expect("copy");
    assert!(
        read_generations(&renamed, &[boundary(true)], None, &[])
            .await
            .is_none(),
        "the database name must equal the trajectory identity"
    );
}

#[tokio::test]
async fn a_generation_referencing_several_model_steps_is_counted_once() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(2, 100).await;
    // 两个模型步输出相同：引用它们的那一条生成仍然只计一次，也不被整条丢弃。
    for (model, start) in [(3, 101), (4, 103)] {
        fixture
            .model_with_counters(model, start, start + 1, 40, &[0x10, 50, 0x28, 30])
            .await;
    }
    fixture
        .generation_with_counters(0, &[3, 4], 40, None, &[0x10, 50, 0x28, 30])
        .await;
    let scan = read_generations(&fixture.database, &[boundary(true)], None, &[])
        .await
        .expect("identified archive");
    assert!(
        scan.pending.is_empty() && scan.skipped.is_empty(),
        "{scan:?}"
    );
    let [only] = scan.generations.as_slice() else {
        panic!(
            "expected exactly one generation, got {:?}",
            scan.generations
        );
    };
    assert_eq!(only.generation_index, 0);
    assert_eq!(only.counters.output_tokens, Some(40));
    assert_eq!(only.counters.input_tokens, Some(80));
}

#[tokio::test]
async fn a_conflicting_model_step_keeps_the_generation_output_and_keeps_inputs_unknown() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(2, 100).await;
    // 模型步报告 40，生成自身报告 50：输出与耗时以本生成证据为准，输入侧保持未知。
    fixture
        .model_with_counters(3, 101, 102, 40, &[0x10, 50, 0x28, 30])
        .await;
    fixture
        .generation_with_counters(0, &[3], 50, None, &[])
        .await;
    let scan = read_generations(&fixture.database, &[boundary(true)], None, &[])
        .await
        .expect("identified archive");
    assert!(
        scan.pending.is_empty() && scan.skipped.is_empty(),
        "{scan:?}"
    );
    let [only] = scan.generations.as_slice() else {
        panic!(
            "expected exactly one generation, got {:?}",
            scan.generations
        );
    };
    assert_eq!(only.counters.output_tokens, Some(50));
    assert_eq!(
        only.counters.input_tokens, None,
        "没有可配对证据时输入保持未知"
    );
    assert_eq!(only.counters.cache_read_tokens, None);
    assert_eq!(only.response_millis, 1_000);
}

#[tokio::test]
async fn an_undecodable_prompt_row_neither_aborts_the_batch_nor_merges_turns() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(2, 100).await;
    // 一条无法解码的用户输入步：读取不能整批失败，它仍然把两轮隔开。
    fixture.step(4, 14, 3, &[0xff, 0xff, 0xff]).await;
    fixture.prompt(6, 104).await;
    for (model, start) in [(3, 101), (7, 105)] {
        fixture
            .model_with_counters(model, start, start + 1, 40, &[0x10, 50])
            .await;
    }
    fixture
        .generation_with_counters(0, &[3], 40, None, &[0x10, 50])
        .await;
    // 第二条生成跨越了那条未知用户步：不得归属给任何一轮。
    fixture
        .generation_with_counters(1, &[3, 7], 40, None, &[0x10, 50])
        .await;
    let mut later = boundary(true);
    later.run_id = "7:2".into();
    later.record_id = "acp:generation:2".into();
    later.started_at = fixture::at(104);
    let scan = read_generations(&fixture.database, &[boundary(true), later], None, &[])
        .await
        .expect("one invalid row must not abort the batch");
    let owners: Vec<_> = scan
        .generations
        .iter()
        .map(|usage| (usage.generation_index, usage.owner_run_id.clone()))
        .collect();
    assert_eq!(owners, vec![(0, "7:1".to_owned())], "{scan:?}");
    assert!(
        scan.skipped.contains(&1) || scan.pending.contains(&1),
        "跨轮生成不得归属：{scan:?}"
    );
}

#[tokio::test]
async fn same_text_consecutive_turns_are_attributed_by_send_order() {
    let mut fixture = Fixture::new().await;
    // 两轮文本相同、时间相邻：±slack 内互相命中，必须按发送顺序唯一归属。
    fixture.prompt(2, 100).await;
    fixture.prompt(6, 101).await;
    for (model, start) in [(3, 100), (7, 101)] {
        fixture
            .model_with_counters(model, start, start + 1, 40, &[0x10, 50])
            .await;
    }
    fixture
        .generation_with_counters(0, &[3], 40, None, &[0x10, 50])
        .await;
    fixture
        .generation_with_counters(1, &[7], 40, None, &[0x10, 50])
        .await;
    let mut second = boundary(true);
    second.run_id = "7:2".into();
    second.record_id = "acp:generation:2".into();
    second.started_at = fixture::at(101);
    let scan = read_generations(&fixture.database, &[second, boundary(true)], None, &[])
        .await
        .expect("identified archive");
    let owners: Vec<_> = scan
        .generations
        .iter()
        .map(|usage| (usage.generation_index, usage.owner_run_id.clone()))
        .collect();
    assert_eq!(
        owners,
        vec![(0, "7:1".to_owned()), (1, "7:2".to_owned())],
        "同文连续轮次按发送顺序唯一归属：{scan:?}"
    );
    assert!(
        scan.pending.is_empty() && scan.skipped.is_empty(),
        "{scan:?}"
    );
}

#[tokio::test]
async fn the_first_read_stops_at_the_older_turn() {
    let mut fixture = Fixture::new().await;
    // 旧轮次：不属于本次派发边界，首次读取不得回扫。
    fixture.prompt(2, 90).await;
    fixture
        .model_with_counters(3, 91, 92, 40, &[0x10, 50])
        .await;
    fixture
        .generation_with_counters(0, &[3], 40, None, &[0x10, 50])
        .await;
    // 当前轮次。
    fixture.prompt(6, 100).await;
    fixture
        .model_with_counters(7, 101, 102, 40, &[0x10, 50])
        .await;
    fixture
        .generation_with_counters(1, &[7], 40, None, &[0x10, 50])
        .await;
    let scan = read_generations(&fixture.database, &[boundary(true)], None, &[])
        .await
        .expect("identified archive");
    let indices: Vec<_> = scan
        .generations
        .iter()
        .map(|usage| usage.generation_index)
        .collect();
    assert_eq!(indices, vec![1], "首次读取只定位当前轮次：{scan:?}");
}
