//! Synthetic Antigravity conversation database shared by the reader tests and the measurement
//! worker tests.
//!
//! Wire rows are composed by hand so the tests never depend on the private protobuf definitions;
//! the production reader stays the only decoder under test.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pl_acp::session::PromptTextFingerprint;
use pl_studio_statistics::UsageCounters;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sea_orm::sqlx::{Connection, query};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::TurnUsage;

pub const CONVERSATION_ID: &str = "9d42a54b-f216-4ca3-bea2-11c23345f678";
pub const START: u64 = 100;
pub const FINISH: u64 = 115;
pub const TEXT: &str = "一个合成请求";

pub struct Fixture {
    pub directory: TempDir,
    pub database: PathBuf,
    pub writer: SqliteConnection,
}

impl Fixture {
    pub async fn new() -> Self {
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

    pub async fn step(&mut self, idx: i64, step_type: i64, status: i64, metadata: &[u8]) {
        query("INSERT INTO steps (idx, step_type, status, metadata) VALUES (?, ?, ?, ?)")
            .bind(idx)
            .bind(step_type)
            .bind(status)
            .bind(metadata)
            .execute(&mut self.writer)
            .await
            .unwrap();
    }

    pub async fn prompt(&mut self, idx: i64, seconds: u8) {
        self.step(idx, 14, 3, &[0x0a, 2, 0x08, seconds]).await;
        self.set_prompt_payload(idx, TEXT, &[]).await;
    }

    pub async fn set_prompt_payload(&mut self, idx: i64, response: &str, items: &[&str]) {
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

    pub async fn model(&mut self, idx: i64, start: u8, finish: u8, output: u8) {
        self.model_with_counters(idx, start, finish, output, &[])
            .await;
    }

    pub async fn model_with_counters(
        &mut self,
        idx: i64,
        start: u8,
        finish: u8,
        output: u8,
        counters: &[u8],
    ) {
        let mut metadata = vec![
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
            6 + u8::try_from(counters.len()).unwrap(),
            0x18,
            output,
            0x48,
            10,
            0x50,
            output - 10, // ModelUsageStats
        ];
        metadata.extend_from_slice(counters);
        self.step(idx, 15, 3, &metadata).await;
    }

    pub async fn generation(&mut self, idx: i64, steps: &[u8], output: u8) {
        self.generation_with_model(idx, steps, output, None).await;
    }

    pub async fn generation_with_model(
        &mut self,
        idx: i64,
        steps: &[u8],
        output: u8,
        reported_model: Option<&[u8]>,
    ) {
        self.generation_with_counters(idx, steps, output, reported_model, &[])
            .await;
    }

    pub async fn generation_with_counters(
        &mut self,
        idx: i64,
        steps: &[u8],
        output: u8,
        reported_model: Option<&[u8]>,
        counters: &[u8],
    ) {
        let mut chat = vec![
            0x22,
            6 + u8::try_from(counters.len()).unwrap(),
            0x18,
            output,
            0x48,
            10,
            0x50,
            output - 10, // ModelUsageStats
        ];
        chat.extend_from_slice(counters);
        chat.extend([
            0x5a, 2, 0x08, 1, // TTFT (one second)
            0x62, 2, 0x08, 1, // streaming duration (one second)
        ]);
        if let Some(model) = reported_model {
            chat.extend([0x9a, 0x01, u8::try_from(model.len()).unwrap()]); // field 19
            chat.extend_from_slice(model);
        }
        chat.extend([0xaa, 0x01, 4, b'A', b'u', b't', b'o']); // field 21, display label
        let mut data = vec![0x0a, u8::try_from(chat.len()).unwrap()];
        data.extend(chat);
        data.extend([0x12, u8::try_from(steps.len()).unwrap()]);
        data.extend_from_slice(steps);
        query("INSERT INTO gen_metadata VALUES (?, ?)")
            .bind(idx)
            .bind(data)
            .execute(&mut self.writer)
            .await
            .unwrap();
    }
}

pub fn fingerprint(text: &str) -> PromptTextFingerprint {
    PromptTextFingerprint {
        bytes: text.len(),
        sha256: Sha256::digest(text.as_bytes()).into(),
    }
}

pub fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// The expected verified usage of a fixture turn.
pub fn usage(output_tokens: u64, response_millis: u64, calls: u64, prompt_index: u64) -> TurnUsage {
    TurnUsage {
        counters: UsageCounters {
            output_tokens: Some(output_tokens),
            reasoning_tokens: Some(10 * calls),
            ..UsageCounters::default()
        },
        response_millis,
        calls,
        reported_model: None,
        prompt_index,
        conversation_uuid: uuid::Uuid::parse_str(CONVERSATION_ID).unwrap(),
    }
}
