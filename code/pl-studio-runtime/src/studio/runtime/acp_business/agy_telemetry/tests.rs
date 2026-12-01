use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pl_acp::session::PromptTextFingerprint;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sea_orm::sqlx::{Connection, query};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::{PromptMatch, TurnUsage, read_turn};

const CONVERSATION_ID: &str = "9d42a54b-f216-4ca3-bea2-11c23345f678";
const START: u64 = 100;
const FINISH: u64 = 115;
const TEXT: &str = "一个合成请求";

struct Fixture {
    directory: TempDir,
    database: PathBuf,
    writer: SqliteConnection,
}

impl Fixture {
    async fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join(format!("{CONVERSATION_ID}.db"));
        let mut writer = SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(&database)
                .create_if_missing(true)
                .pragma("synchronous", "OFF"),
        )
        .await
        .unwrap();
        query("CREATE TABLE trajectory_meta (cascade_id TEXT NOT NULL)")
            .execute(&mut writer)
            .await
            .unwrap();
        query("INSERT INTO trajectory_meta VALUES (?)")
            .bind(CONVERSATION_ID)
            .execute(&mut writer)
            .await
            .unwrap();
        query(
            "CREATE TABLE steps (
                idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB,
                step_payload BLOB, step_format INTEGER DEFAULT 0
            )",
        )
        .execute(&mut writer)
        .await
        .unwrap();
        query("CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB)")
            .execute(&mut writer)
            .await
            .unwrap();
        Self {
            directory,
            database,
            writer,
        }
    }

    async fn step(&mut self, idx: i64, step_type: i64, status: i64, metadata: &[u8]) {
        query("INSERT INTO steps (idx, step_type, status, metadata) VALUES (?, ?, ?, ?)")
            .bind(idx)
            .bind(step_type)
            .bind(status)
            .bind(metadata)
            .execute(&mut self.writer)
            .await
            .unwrap();
    }

    async fn prompt(&mut self, idx: i64, seconds: u8) {
        self.step(idx, 14, 3, &[0x0a, 2, 0x08, seconds]).await;
        self.set_prompt_payload(idx, TEXT, &[]).await;
    }

    async fn set_prompt_payload(&mut self, idx: i64, response: &str, items: &[&str]) {
        // Compose an independent wire fixture for Step.userInput (#19),
        // UserInput.userResponse (#2) and UserInput.items (#3).
        let mut input = vec![0x12, u8::try_from(response.len()).unwrap()];
        input.extend_from_slice(response.as_bytes());
        for item in items {
            let len = u8::try_from(item.len()).unwrap();
            input.extend_from_slice(&[0x1a, len + 2, 0x0a, len]);
            input.extend_from_slice(item.as_bytes());
        }
        assert!(input.len() < 128);
        let mut payload = vec![0x9a, 0x01, u8::try_from(input.len()).unwrap()];
        payload.extend(input);
        query("UPDATE steps SET step_payload = ? WHERE idx = ?")
            .bind(payload)
            .bind(idx)
            .execute(&mut self.writer)
            .await
            .unwrap();
    }

    async fn model(&mut self, idx: i64, start: u8, finish: u8, output: u8) {
        let metadata = [
            0x0a,
            2,
            0x08,
            start, // createdAt
            0x3a,
            2,
            0x08,
            finish, // finishedGeneratingAt
            0x42,
            2,
            0x08,
            finish + 1, // completedAt
            0x4a,
            6,
            0x18,
            output,
            0x48,
            10,
            0x50,
            output - 10, // ModelUsageStats
        ];
        self.step(idx, 15, 3, &metadata).await;
    }

    async fn generation(&mut self, idx: i64, steps: &[u8], output: u8) {
        let mut data = vec![
            0x0a,
            16, // chatModel
            0x22,
            6,
            0x18,
            output,
            0x48,
            10,
            0x50,
            output - 10, // ModelUsageStats
            0x5a,
            2,
            0x08,
            1, // TTFT (one second)
            0x62,
            2,
            0x08,
            1, // streaming duration (one second)
            0x12,
            u8::try_from(steps.len()).unwrap(), // packed stepIndices
        ];
        data.extend_from_slice(steps);
        query("INSERT INTO gen_metadata VALUES (?, ?)")
            .bind(idx)
            .bind(data)
            .execute(&mut self.writer)
            .await
            .unwrap();
    }

    async fn read(&self) -> Option<TurnUsage> {
        self.read_prompt(PromptMatch::LastUserText(fingerprint(TEXT)))
            .await
    }

    async fn read_prompt(&self, prompt: PromptMatch) -> Option<TurnUsage> {
        read_turn(&self.database, at(START), at(FINISH), prompt).await
    }
}

fn fingerprint(text: &str) -> PromptTextFingerprint {
    PromptTextFingerprint {
        bytes: text.len(),
        sha256: Sha256::digest(text.as_bytes()).into(),
    }
}

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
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
        Some(TurnUsage {
            output_tokens: 90,
            response_millis: 11_000,
            calls: 2,
        }),
    );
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
    assert_eq!(
        fixture.read().await,
        Some(TurnUsage {
            output_tokens: 40,
            response_millis: 4_000,
            calls: 1,
        }),
    );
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
        Some(TurnUsage {
            output_tokens: 40,
            response_millis: 4_000,
            calls: 1,
        }),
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
    assert_eq!(
        fixture.read().await,
        Some(TurnUsage {
            output_tokens: 40,
            response_millis: 4_000,
            calls: 1,
        }),
    );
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
