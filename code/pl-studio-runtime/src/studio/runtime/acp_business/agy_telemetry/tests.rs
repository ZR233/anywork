use sea_orm::sqlx::query;

use super::fixture::{FINISH, Fixture, START, TEXT, at, fingerprint, usage};
use super::{PromptMatch, TurnUsage, read_turn};

#[tokio::test]
async fn a_missing_step_or_disputed_counter_does_not_create_a_full_prompt_total() {
    for (step_counters, gen_counters, cache_read, cache_write) in [
        // The second generation has no input-side counters at all.
        (&[][..], &[][..], None, None),
        // The copies disagree on cache reads; known cache writes still sum.
        (
            &[0x10, 70, 0x28, 20][..],
            &[0x10, 70, 0x28, 21][..],
            None,
            Some(0),
        ),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.prompt(2, 100).await;
        // Only the generation copy carries the first call's input breakdown.
        fixture.model(3, 101, 103, 40).await;
        fixture
            .generation_with_counters(0, &[3], 40, None, &[0x10, 30, 0x28, 50])
            .await;
        fixture
            .model_with_counters(4, 105, 107, 60, step_counters)
            .await;
        fixture
            .generation_with_counters(1, &[4], 60, None, gen_counters)
            .await;
        let observed = fixture
            .read()
            .await
            .expect("both output pairs still verify");
        assert_eq!(observed.calls, 2);
        assert_eq!(observed.response_millis, 4_000);
        assert_eq!(observed.counters.output_tokens, Some(100));
        assert_eq!(observed.counters.reasoning_tokens, Some(20));
        assert_eq!(observed.counters.cache_read_tokens, cache_read);
        assert_eq!(observed.counters.cache_write_tokens, cache_write);
        assert_eq!(observed.counters.input_tokens, None);
        assert_eq!(observed.counters.total_tokens, None);
    }
}

impl Fixture {
    async fn read(&self) -> Option<TurnUsage> {
        self.read_prompt(PromptMatch::LastUserText(fingerprint(TEXT)))
            .await
    }

    async fn read_prompt(&self, prompt: PromptMatch) -> Option<TurnUsage> {
        read_turn(&self.database, at(START), at(FINISH), prompt).await
    }
}

#[tokio::test]
async fn aggregates_only_current_models_using_total_generation_time() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(0, 91).await;
    fixture.model(1, 92, 95, 40).await;
    fixture.generation(0, &[1], 40).await;
    fixture.prompt(2, 100).await;
    fixture.set_prompt_payload(2, "  一个合成请求\n", &[]).await;
    fixture.model(3, 101, 107, 60).await;
    fixture.step(4, 21, 3, &[]).await;
    fixture.generation(1, &[3, 4], 60).await;
    fixture.model(5, 108, 113, 30).await;
    fixture.generation(2, &[5], 30).await;
    fixture.prompt(6, 116).await;
    fixture.model(7, 117, 121, 80).await;
    fixture.generation(3, &[7], 80).await;

    assert_eq!(
        fixture.read().await,
        Some(usage(90, 11_000, 2, 2)),
        "the prompt index is the user-input step that opened the measured turn",
    );
}

#[tokio::test]
async fn reports_only_a_concrete_model_shared_by_all_current_steps() {
    let neon = b"gemini-4-neon".as_slice();
    for (model, expected) in [
        (Some(neon), Some("gemini-4-neon")),
        (Some(b"gemini-other".as_slice()), None),
        (Some(b"gemini-default".as_slice()), None),
        (Some(b"\xff".as_slice()), None),
        (None, None),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.prompt(0, 91).await;
        fixture.model(1, 92, 95, 40).await;
        fixture
            .generation_with_model(0, &[1], 40, Some(b"older-model"))
            .await;
        fixture.prompt(2, 100).await;
        fixture.model(3, 101, 105, 60).await;
        fixture.model(4, 106, 110, 30).await;
        fixture.generation_with_model(1, &[3], 60, Some(neon)).await;
        fixture.generation_with_model(2, &[4], 30, model).await;
        assert_eq!(
            fixture.read().await,
            Some(TurnUsage {
                reported_model: expected.map(str::to_owned),
                ..usage(90, 8_000, 2, 2)
            }),
            "optional model bytes: {model:?}",
        );
    }
}

#[tokio::test]
async fn rejects_unattributable_and_incompatible_turns() {
    for (scenario, mutation) in [
        (
            "historical prompt only",
            "UPDATE steps SET metadata = x'0a02085b' WHERE idx = 0",
        ),
        (
            "two current prompts",
            "INSERT INTO steps (idx, step_type, status, metadata) VALUES (2, 14, 3, x'0a02086c')",
        ),
        ("canceled model", "UPDATE steps SET status = 6 WHERE idx = 1"),
        (
            "completion after the end of ACP",
            "UPDATE steps SET metadata = x'0a0208653a020869420208744a061828480a501e' WHERE idx = 1",
        ),
        (
            "disagreeing output tokens",
            "UPDATE gen_metadata SET data = x'0a1022061829480a501f5a02080162020801120101'",
        ),
        (
            "duplicate generation reference",
            "INSERT INTO gen_metadata SELECT 1, data FROM gen_metadata WHERE idx = 0",
        ),
        (
            "generation references model step 1 and missing step 9999",
            "UPDATE gen_metadata SET data = x'0a1022061828480a501e5a020801620208011203018f4e'",
        ),
        (
            "five seconds of streaming exceeds four seconds of generation",
            "UPDATE gen_metadata SET data = x'0a1022061828480a501e5a02080162020805120101'",
        ),
        ("missing generation", "DELETE FROM gen_metadata"),
        (
            "incompatible protobuf",
            "UPDATE gen_metadata SET data = x'0aff'",
        ),
        (
            "oversized generation",
            "UPDATE gen_metadata SET data = zeroblob(1048577)",
        ),
        (
            "unsupported prompt format",
            "UPDATE steps SET step_format = 1 WHERE idx = 0",
        ),
        (
            "step scan truncated before the prompt",
            "WITH RECURSIVE extra(idx) AS (VALUES(2) UNION ALL SELECT idx + 1 FROM extra WHERE idx < 514)
             INSERT INTO steps (idx, step_type, status) SELECT idx, 21, 3 FROM extra",
        ),
        (
            "unrelated database identity",
            "UPDATE trajectory_meta SET cascade_id = '03a938eb-fd02-4ee6-a0a8-1f1bbfe874a9'",
        ),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.prompt(0, 100).await;
        fixture.model(1, 101, 105, 40).await;
        fixture.generation(0, &[1], 40).await;
        query(mutation).execute(&mut fixture.writer).await.unwrap();

        assert_eq!(fixture.read().await, None, "{scenario}");
    }
}

#[tokio::test]
async fn verifies_the_terminal_text_item_without_an_arbitrary_suffix_match() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(0, 100).await;
    fixture.model(1, 101, 105, 40).await;
    fixture.generation(0, &[1], 40).await;

    let mismatched = fixture
        .read_prompt(PromptMatch::LastUserText(fingerprint("另一个合成问")))
        .await;
    assert_eq!(mismatched, None);

    let joined = format!("Synthetic context\n\n{TEXT}");
    fixture.set_prompt_payload(0, &joined, &[]).await;
    assert_eq!(fixture.read().await, None);
    fixture
        .set_prompt_payload(0, &joined, &[TEXT, "Synthetic later item"])
        .await;
    assert_eq!(fixture.read().await, None);

    fixture
        .set_prompt_payload(0, &joined, &["Synthetic context", TEXT])
        .await;
    assert_eq!(fixture.read().await, Some(usage(40, 4_000, 1, 0)));
}

#[tokio::test]
async fn standalone_archive_requires_the_complete_space_joined_request() {
    let mut fixture = Fixture::new().await;
    fixture.prompt(0, 100).await;
    fixture.model(1, 101, 105, 40).await;
    fixture.generation(0, &[1], 40).await;

    let joined = format!("Host context\n {TEXT}");
    let prompt = PromptMatch::SpaceJoinedText(fingerprint(&joined));
    fixture.set_prompt_payload(0, &joined, &[&joined]).await;
    assert_eq!(
        fixture.read_prompt(prompt).await,
        Some(usage(40, 4_000, 1, 0))
    );
    assert_eq!(fixture.read().await, None);

    let different = format!("Peer context\n {TEXT}");
    fixture
        .set_prompt_payload(0, &different, &[&different])
        .await;
    assert_eq!(fixture.read_prompt(prompt).await, None);
    fixture.set_prompt_payload(0, &joined, &[&different]).await;
    assert_eq!(fixture.read_prompt(prompt).await, None);
}

#[tokio::test]
async fn reads_only_the_committed_pair_from_a_live_wal_database() {
    let mut fixture = Fixture::new().await;
    query("PRAGMA journal_mode = WAL")
        .execute(&mut fixture.writer)
        .await
        .unwrap();
    query("PRAGMA wal_autocheckpoint = 0")
        .execute(&mut fixture.writer)
        .await
        .unwrap();
    fixture.prompt(0, 100).await;
    fixture.model(1, 101, 105, 40).await;
    fixture.generation(0, &[1], 40).await;
    query("BEGIN IMMEDIATE")
        .execute(&mut fixture.writer)
        .await
        .unwrap();
    query("UPDATE steps SET status = 6 WHERE idx = 1")
        .execute(&mut fixture.writer)
        .await
        .unwrap();
    assert_eq!(fixture.read().await, Some(usage(40, 4_000, 1, 0)));
    query("COMMIT").execute(&mut fixture.writer).await.unwrap();
    assert_eq!(fixture.read().await, None);
}

#[tokio::test]
async fn preserves_missing_and_unsupported_databases() {
    let mut fixture = Fixture::new().await;
    let missing = fixture
        .directory
        .path()
        .join("72b35c74-5fc4-4985-9a4c-2aa45db9ac81.db");
    assert_eq!(
        read_turn(
            &missing,
            at(START),
            at(FINISH),
            PromptMatch::LastUserText(fingerprint(TEXT)),
        )
        .await,
        None,
    );
    assert!(!missing.exists());

    query("DROP TABLE gen_metadata")
        .execute(&mut fixture.writer)
        .await
        .unwrap();
    let before = std::fs::read(&fixture.database).unwrap();
    assert_eq!(fixture.read().await, None);
    assert_eq!(std::fs::read(&fixture.database).unwrap(), before);
    assert_eq!(
        std::fs::read_dir(fixture.directory.path()).unwrap().count(),
        1
    );
}
