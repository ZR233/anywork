//! Best-effort reader for the private Antigravity conversation formats.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::TryStreamExt;
use pl_acp::session::PromptTextFingerprint;
use pl_studio_statistics::UsageCounters;
use prost::Message;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sea_orm::sqlx::{Connection, Row, query};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[cfg(test)]
pub(in crate::studio::runtime::acp_business) mod fixture;
#[cfg(test)]
mod tests;

const ACQUIRE_TIMEOUT: Duration = Duration::from_millis(150);
const QUERY_TIMEOUT: Duration = Duration::from_millis(350);
const BUSY_TIMEOUT: Duration = Duration::from_millis(50);
const STEP_ROWS: i64 = 512;
const STEP_BLOB_BYTES: i64 = 16 * 1024;
const PROMPT_BLOB_BYTES: i64 = 1024 * 1024;
const GENERATION_ROWS: i64 = 256;
const GENERATION_BLOB_BYTES: i64 = 1024 * 1024;
const GENERATION_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const USER_INPUT: i64 = 14;
const PLANNER_RESPONSE: i64 = 15;
const DONE: i64 = 3;

/// One verified turn of the source conversation.
///
/// `conversation_uuid` and `prompt_index` identify the external evidence together with the
/// account: the same log fact must never be attributed to two ACP prompts across rescans or
/// recoveries. Both are proven by the reader (the database name must equal the trajectory
/// identity, and the prompt index is the located user-input step) or no turn is returned.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct TurnUsage {
    pub(super) counters: UsageCounters,
    pub(super) response_millis: u64,
    pub(super) calls: u64,
    pub(super) reported_model: Option<String>,
    /// Index of the user-input step that opened the measured turn.
    pub(super) prompt_index: u64,
    pub(super) conversation_uuid: Uuid,
}

#[derive(Clone, Copy)]
pub(super) enum PromptMatch {
    LastUserText(PromptTextFingerprint),
    SpaceJoinedText(PromptTextFingerprint),
}

impl PromptMatch {
    fn fingerprint(self) -> PromptTextFingerprint {
        match self {
            Self::LastUserText(fingerprint) | Self::SpaceJoinedText(fingerprint) => fingerprint,
        }
    }
}

pub(super) async fn read_turn(
    database: &Path,
    started_at: SystemTime,
    finished_at: SystemTime,
    prompt: PromptMatch,
) -> Option<TurnUsage> {
    let fingerprint = prompt.fingerprint();
    if started_at >= finished_at
        || fingerprint.bytes == 0
        || fingerprint.bytes > PROMPT_BLOB_BYTES as usize
    {
        return None;
    }
    let name = database.file_stem()?.to_str()?;
    let conversation = hyphenated_uuid(name)?;
    if database.extension()?.to_str()? != "db" {
        return None;
    }

    let mut connection = tokio::time::timeout(ACQUIRE_TIMEOUT, open_connection(database))
        .await
        .ok()??;
    // After acquisition, SQLite interrupts its own queries. Keep awaiting the
    // connection through rollback and worker shutdown, even on an invalid turn.
    let usage = read_turn_snapshot(
        &mut connection,
        conversation,
        started_at,
        finished_at,
        prompt,
    )
    .await;
    connection.close().await.ok()?;
    usage
}

async fn open_connection(database: &Path) -> Option<SqliteConnection> {
    let database = std::path::absolute(database).ok()?;
    if !tokio::fs::symlink_metadata(&database).await.ok()?.is_file() {
        return None;
    }
    let options = SqliteConnectOptions::new()
        .filename(database)
        .read_only(true)
        .create_if_missing(false)
        .busy_timeout(BUSY_TIMEOUT)
        .row_buffer_size(1)
        .pragma("query_only", "ON")
        .pragma("trusted_schema", "OFF")
        .pragma("temp_store", "MEMORY");
    SqliteConnection::connect_with(&options).await.ok()
}

async fn read_turn_snapshot(
    connection: &mut SqliteConnection,
    conversation: Uuid,
    started_at: SystemTime,
    finished_at: SystemTime,
    prompt: PromptMatch,
) -> Option<TurnUsage> {
    let deadline = Instant::now() + QUERY_TIMEOUT;
    connection
        .lock_handle()
        .await
        .ok()?
        .set_progress_handler(1024, move || Instant::now() < deadline);

    // The trajectory identity, steps, and generation records must come from the same
    // SQLite snapshot. The separate writer may commit as soon as ACP returns.
    let mut snapshot = connection.begin().await.ok()?;
    let usage = read_snapshot(&mut snapshot, conversation, started_at, finished_at, prompt).await;
    snapshot.rollback().await.ok()?;
    usage.filter(|_| Instant::now() < deadline)
}

async fn read_snapshot(
    snapshot: &mut SqliteConnection,
    conversation: Uuid,
    started_at: SystemTime,
    finished_at: SystemTime,
    prompt: PromptMatch,
) -> Option<TurnUsage> {
    let identities = query(
        "SELECT CASE WHEN typeof(cascade_id) = 'text' AND length(cascade_id) = 36
                     THEN cascade_id END AS cascade_id
         FROM main.trajectory_meta LIMIT 2",
    )
    .fetch_all(&mut *snapshot)
    .await
    .ok()?;
    let [identity] = identities.as_slice() else {
        return None;
    };
    let id: Option<&str> = identity.try_get("cascade_id").ok()?;
    if hyphenated_uuid(id?)? != conversation {
        return None;
    }

    let mut turn = current_steps(snapshot, conversation, started_at, finished_at).await?;
    verify_prompt(snapshot, turn.prompt_index, prompt).await?;
    pair_generations(snapshot, conversation, &mut turn).await
}

fn hyphenated_uuid(value: &str) -> Option<Uuid> {
    if value.len() != 36 {
        return None;
    }
    Uuid::try_parse(value).ok()
}

struct ModelStep {
    usage: ModelUsage,
    elapsed: Duration,
    paired_usage: Option<UsageCounters>,
}

struct CurrentTurn {
    prompt_index: i64,
    step_indices: BTreeSet<i64>,
    models: BTreeMap<i64, ModelStep>,
}

async fn current_steps(
    snapshot: &mut SqliteConnection,
    conversation: Uuid,
    started_at: SystemTime,
    finished_at: SystemTime,
) -> Option<CurrentTurn> {
    // Limit the primary-key scan before checking step types. Only the two relevant
    // types need metadata, and overlarge cells never leave SQLite.
    let mut rows = query(
        "SELECT idx, step_type, status,
            CASE WHEN step_type IN (?, ?) AND typeof(metadata) = 'blob'
                      AND length(metadata) <= ? THEN metadata END AS metadata
         FROM main.steps ORDER BY idx DESC LIMIT ?",
    )
    .bind(USER_INPUT)
    .bind(PLANNER_RESPONSE)
    .bind(STEP_BLOB_BYTES)
    .bind(STEP_ROWS + 1)
    .fetch(snapshot);

    // Walk backwards until the previous local prompt establishes the lower boundary.
    // Record every step between the current prompt and the next prompt,
    // including tool steps that may be referenced alongside a model step.
    let mut step_indices = BTreeSet::new();
    let mut models = BTreeMap::new();
    let mut prompt = None;
    let mut last_prompt_time = None;
    let mut scanned = 0;
    while let Some(row) = rows.try_next().await.ok()? {
        if scanned == STEP_ROWS {
            return None;
        }
        scanned += 1;
        let step_type: i64 = row.try_get::<Option<i64>, _>("step_type").ok()??;
        if step_type != USER_INPUT && prompt.is_some() {
            continue;
        }
        let idx: i64 = row.try_get::<Option<i64>, _>("idx").ok()??;
        if idx < 0 {
            return None;
        }
        if !matches!(step_type, USER_INPUT | PLANNER_RESPONSE) {
            if !step_indices.insert(idx) {
                return None;
            }
            continue;
        }
        let metadata: Option<&[u8]> = row.try_get("metadata").ok()?;
        let metadata = StepMetadata::decode(metadata?).ok()?;
        if let Some(source) = &metadata.source {
            if let Some(origin) = &source.conversation_id
                && hyphenated_uuid(origin)? != conversation
            {
                if step_type == USER_INPUT && prompt.is_none() {
                    step_indices.clear();
                    models.clear();
                }
                continue;
            }
            if source.step_index.is_some_and(|origin| origin != idx) {
                return None;
            }
        }
        let status: Option<i64> = row.try_get("status").ok()?;
        if step_type == USER_INPUT {
            let created = metadata.created_at?.timestamp()?;
            if last_prompt_time.is_some_and(|newer| created > newer) {
                return None;
            }
            last_prompt_time = Some(created);
            if created > finished_at {
                step_indices.clear();
                models.clear();
            } else if created < started_at {
                break;
            } else if status != Some(DONE) || prompt.replace((idx, created)).is_some() {
                return None;
            }
            continue;
        }

        if !step_indices.insert(idx) {
            return None;
        }
        models.insert(idx, (status, metadata));
    }

    let (prompt_index, prompt_time) = prompt?;
    let mut current_models = BTreeMap::new();
    for (idx, (status, metadata)) in models {
        let created = metadata.created_at?.timestamp()?;
        let finished = metadata.finished_generating_at?.timestamp()?;
        let completed = metadata.completed_at?.timestamp()?;
        if status != Some(DONE)
            || created < prompt_time
            || finished > completed
            || completed > finished_at
        {
            return None;
        }
        let elapsed = finished.duration_since(created).ok()?;
        if elapsed.is_zero() {
            return None;
        }
        current_models.insert(
            idx,
            ModelStep {
                usage: metadata.usage?,
                elapsed,
                paired_usage: None,
            },
        );
    }
    (!current_models.is_empty()).then_some(CurrentTurn {
        prompt_index,
        step_indices,
        models: current_models,
    })
}

async fn verify_prompt(
    snapshot: &mut SqliteConnection,
    idx: i64,
    prompt: PromptMatch,
) -> Option<()> {
    // Fetch exactly the identified user's payload. Other prompts and model replies
    // are irrelevant to this check and their payloads never leave SQLite.
    let row = query(
        "SELECT CASE WHEN step_format = 0 AND typeof(step_payload) = 'blob'
                      AND length(step_payload) <= ? THEN step_payload END AS payload
         FROM main.steps WHERE idx = ? AND step_type = ? LIMIT 1",
    )
    .bind(PROMPT_BLOB_BYTES)
    .bind(idx)
    .bind(USER_INPUT)
    .fetch_one(snapshot)
    .await
    .ok()?;
    let data: Option<&[u8]> = row.try_get("payload").ok()?;
    let input = PromptPayload::decode(data?).ok()?.input?;
    let text = match prompt {
        PromptMatch::LastUserText(_) => input.last_user_text()?,
        PromptMatch::SpaceJoinedText(_) => input.space_joined_text()?,
    };
    let fingerprint = prompt.fingerprint();
    if text.len() != fingerprint.bytes {
        return None;
    }
    let digest: [u8; 32] = Sha256::digest(text).into();
    (digest == fingerprint.sha256).then_some(())
}

async fn pair_generations(
    snapshot: &mut SqliteConnection,
    conversation: Uuid,
    turn: &mut CurrentTurn,
) -> Option<TurnUsage> {
    let mut rows = query(
        "SELECT CASE WHEN typeof(data) = 'blob' AND length(data) <= ?
                     THEN data END AS data
         FROM main.gen_metadata ORDER BY idx DESC LIMIT ?",
    )
    .bind(GENERATION_BLOB_BYTES)
    .bind(GENERATION_ROWS + 1)
    .fetch(snapshot);
    let mut scanned = 0;
    let mut bytes = 0;
    let mut reported_models = BTreeSet::new();
    // Generation indices follow append order. Reaching the row budget is safe only
    // when references have already reached an earlier turn.
    let mut older_boundary = false;
    while let Some(row) = rows.try_next().await.ok()? {
        if scanned == GENERATION_ROWS {
            if !older_boundary {
                return None;
            }
            break;
        }
        scanned += 1;
        let data: Option<&[u8]> = row.try_get("data").ok()?;
        let data = data?;
        bytes += data.len();
        if bytes > GENERATION_TOTAL_BYTES {
            return None;
        }
        let generation = Generation::decode(data).ok()?;
        if generation.step_indices.iter().any(|&idx| idx < 0) {
            return None;
        }
        let mut referenced_models = generation
            .step_indices
            .iter()
            .copied()
            .filter(|idx| turn.models.contains_key(idx));
        let Some(idx) = referenced_models.next() else {
            older_boundary |= !generation.step_indices.is_empty()
                && generation
                    .step_indices
                    .iter()
                    .all(|&idx| idx < turn.prompt_index);
            continue;
        };
        if older_boundary
            || referenced_models.next().is_some()
            || generation
                .step_indices
                .iter()
                .any(|idx| !turn.step_indices.contains(idx))
        {
            return None;
        }

        let step = turn.models.get_mut(&idx)?;
        let chat = generation.chat?;
        let chat_usage = chat.usage.as_ref()?;
        let output_tokens = step.usage.total_output()?;
        if step.paired_usage.is_some()
            || !chat.matches_conversation(conversation)
            || chat_usage.total_output()? != output_tokens
            || chat.time_to_first_token.as_ref()?.duration()? > step.elapsed
        {
            return None;
        }
        if let Some(streaming) = &chat.streaming_duration
            && streaming.duration()? > step.elapsed
        {
            return None;
        }
        reported_models.insert(chat.concrete_reported_model());
        step.paired_usage = Some(step.usage.paired_counters(chat_usage, output_tokens));
    }

    let mut elapsed = Duration::ZERO;
    for step in turn.models.values() {
        step.paired_usage.as_ref()?;
        elapsed = elapsed.checked_add(step.elapsed)?;
    }
    // A prompt total for a counter is known only when every matched generation
    // contributed that counter. Never report a partial sum as a complete record.
    let sum = |counter: fn(&UsageCounters) -> Option<u64>| {
        turn.models.values().try_fold(0_u64, |total, step| {
            total.checked_add(counter(step.paired_usage.as_ref()?)?)
        })
    };
    let input_tokens = sum(|usage| usage.input_tokens);
    let output_tokens = sum(|usage| usage.output_tokens)?;
    let response_millis = u64::try_from(elapsed.as_millis()).ok()?;
    if response_millis == 0 {
        return None;
    }
    Some(TurnUsage {
        counters: UsageCounters {
            input_tokens,
            output_tokens: Some(output_tokens),
            cache_read_tokens: sum(|usage| usage.cache_read_tokens),
            cache_write_tokens: sum(|usage| usage.cache_write_tokens),
            reasoning_tokens: sum(|usage| usage.reasoning_tokens),
            total_tokens: input_tokens.and_then(|input| input.checked_add(output_tokens)),
        },
        response_millis,
        calls: u64::try_from(turn.models.len()).ok()?,
        reported_model: if reported_models.len() == 1 {
            reported_models.pop_first().flatten()
        } else {
            None
        },
        prompt_index: u64::try_from(turn.prompt_index).ok()?,
        conversation_uuid: conversation,
    })
}

#[derive(Message)]
struct PromptPayload {
    #[prost(message, optional, tag = "19")]
    input: Option<UserInput>,
}

#[derive(Message)]
struct UserInput {
    #[prost(string, optional, tag = "1")]
    query: Option<String>,
    #[prost(string, optional, tag = "2")]
    user_response: Option<String>,
    #[prost(message, repeated, tag = "3")]
    items: Vec<UserInputItem>,
}

impl UserInput {
    fn last_user_text(&self) -> Option<&str> {
        let response = [self.user_response.as_deref(), self.query.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .find(|text| !text.is_empty());
        let last_item = self
            .items
            .iter()
            .rev()
            .filter_map(|item| item.text.as_deref())
            .map(str::trim)
            .find(|text| !text.is_empty());
        match (response, last_item) {
            // The CLI also stores joined inputs in user_response. Require the
            // structured final text item to establish the suffix and its boundary.
            (Some(joined), Some(last))
                if joined == last
                    || joined.strip_suffix(last).is_some_and(|prefix| {
                        prefix.trim_end_matches([' ', '\t']).ends_with('\n')
                    }) =>
            {
                Some(last)
            }
            (Some(_), Some(_)) => None,
            (text, None) | (None, text) => text,
        }
    }

    fn space_joined_text(&self) -> Option<&str> {
        // The standalone server joins adjacent text blocks with one ASCII space
        // in _parse_prompt and persists the result as one item and a response.
        let [item] = self.items.as_slice() else {
            return None;
        };
        let response = self.user_response.as_deref()?;
        (item.text.as_deref()? == response).then_some(response)
    }
}

#[derive(Message)]
struct UserInputItem {
    #[prost(string, optional, tag = "1")]
    text: Option<String>,
}

#[derive(Message)]
struct StepMetadata {
    #[prost(message, optional, tag = "1")]
    created_at: Option<ProtoTime>,
    #[prost(message, optional, tag = "7")]
    finished_generating_at: Option<ProtoTime>,
    #[prost(message, optional, tag = "8")]
    completed_at: Option<ProtoTime>,
    #[prost(message, optional, tag = "9")]
    usage: Option<ModelUsage>,
    #[prost(message, optional, tag = "20")]
    source: Option<StepSource>,
}

#[derive(Message)]
struct StepSource {
    #[prost(int64, optional, tag = "2")]
    step_index: Option<i64>,
    #[prost(string, optional, tag = "4")]
    conversation_id: Option<String>,
}

#[derive(Message)]
struct Generation {
    #[prost(message, optional, tag = "1")]
    chat: Option<ChatModel>,
    #[prost(int64, repeated, packed = "true", tag = "2")]
    step_indices: Vec<i64>,
}

#[derive(Message)]
struct ChatModel {
    #[prost(message, optional, tag = "4")]
    usage: Option<ModelUsage>,
    #[prost(message, optional, tag = "11")]
    time_to_first_token: Option<ProtoTime>,
    #[prost(message, optional, tag = "12")]
    streaming_duration: Option<ProtoTime>,
    // Bytes keep invalid UTF-8 in this optional field from discarding verified timing and usage.
    #[prost(bytes = "vec", optional, tag = "19")]
    reported_model: Option<Vec<u8>>,
    #[prost(message, repeated, tag = "20")]
    extra: Vec<ChatExtra>,
}

impl ChatModel {
    fn concrete_reported_model(&self) -> Option<String> {
        let model = std::str::from_utf8(self.reported_model.as_deref()?).ok()?;
        // Field 21 is a display label. A routing value in field 19 still does not name a model.
        if model.len() > 128
            || !model.starts_with(|ch: char| ch.is_ascii_alphanumeric())
            || !model.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'/')
            })
            || ["gemini-default", "default", "unknown", "auto"]
                .iter()
                .any(|value| model.eq_ignore_ascii_case(value))
            || model.starts_with("MODEL_PLACEHOLDER_")
        {
            return None;
        }
        Some(model.to_owned())
    }

    fn matches_conversation(&self, conversation: Uuid) -> bool {
        self.extra
            .iter()
            .filter(|entry| entry.key == "cascade_id")
            .all(|entry| hyphenated_uuid(&entry.value) == Some(conversation))
    }
}

#[derive(Message)]
struct ChatExtra {
    #[prost(string, tag = "1")]
    key: String,
    #[prost(string, tag = "2")]
    value: String,
}

#[derive(Message)]
struct ModelUsage {
    #[prost(uint64, optional, tag = "2")]
    uncached_input_tokens: Option<u64>,
    #[prost(int64, tag = "3")]
    output_tokens: i64,
    #[prost(uint64, optional, tag = "4")]
    cache_write_tokens: Option<u64>,
    #[prost(uint64, optional, tag = "5")]
    cache_read_tokens: Option<u64>,
    #[prost(int64, optional, tag = "9")]
    thinking_output_tokens: Option<i64>,
    #[prost(int64, optional, tag = "10")]
    response_output_tokens: Option<i64>,
}

impl ModelUsage {
    fn paired_counters(&self, generation: &Self, output_tokens: u64) -> UsageCounters {
        let input_fields = [
            (self.uncached_input_tokens, generation.uncached_input_tokens),
            (self.cache_read_tokens, generation.cache_read_tokens),
            (self.cache_write_tokens, generation.cache_write_tokens),
        ];
        // AGY's input scalars omit zero values, but a usage message containing
        // only output provides no evidence of an input breakdown at all.
        let default = input_fields
            .iter()
            .any(|(step, generation)| step.is_some() || generation.is_some())
            .then_some(0);
        let [uncached, cache_read_tokens, cache_write_tokens] =
            input_fields.map(|(step, generation)| agreeing_counter(step, generation, default));
        let input_tokens = uncached
            .zip(cache_read_tokens)
            .zip(cache_write_tokens)
            .and_then(|((uncached, read), write)| uncached.checked_add(read)?.checked_add(write));
        UsageCounters {
            input_tokens,
            output_tokens: Some(output_tokens),
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens: agreeing_counter(
                self.reasoning_tokens(),
                generation.reasoning_tokens(),
                None,
            ),
            total_tokens: None,
        }
    }

    fn reasoning_tokens(&self) -> Option<u64> {
        // Called only after the output breakdown is validated. If AGY reports
        // response-only output with no thinking field, it proves zero thinking.
        u64::try_from(
            self.thinking_output_tokens
                .or(self.response_output_tokens.map(|_| 0))?,
        )
        .ok()
    }

    fn total_output(&self) -> Option<u64> {
        let output_tokens = u64::try_from(self.output_tokens).ok()?;
        if output_tokens == 0 {
            return None;
        }
        if (self.thinking_output_tokens.is_some() || self.response_output_tokens.is_some())
            && u64::try_from(self.thinking_output_tokens.unwrap_or_default())
                .ok()?
                .checked_add(u64::try_from(self.response_output_tokens.unwrap_or_default()).ok()?)?
                != output_tokens
        {
            return None;
        }
        Some(output_tokens)
    }
}

fn agreeing_counter(
    step: Option<u64>,
    generation: Option<u64>,
    omitted: Option<u64>,
) -> Option<u64> {
    match (step, generation) {
        (Some(step), Some(generation)) if step != generation => None,
        _ => step.or(generation).or(omitted),
    }
}

#[derive(Message)]
struct ProtoTime {
    #[prost(int64, tag = "1")]
    seconds: i64,
    #[prost(int32, tag = "2")]
    nanos: i32,
}

impl ProtoTime {
    fn duration(&self) -> Option<Duration> {
        let seconds = u64::try_from(self.seconds).ok()?;
        let nanos = u32::try_from(self.nanos).ok()?;
        (nanos < 1_000_000_000).then(|| Duration::new(seconds, nanos))
    }

    fn timestamp(&self) -> Option<SystemTime> {
        UNIX_EPOCH.checked_add(self.duration()?)
    }
}
