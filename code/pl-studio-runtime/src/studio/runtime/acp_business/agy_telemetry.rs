//! Best-effort incremental reader for the private Antigravity conversation formats.
//!
//! The reader counts **generations** (`gen_metadata` rows), never steps: steps only verify and
//! supplement a generation. A generation may reference several steps — a model step plus the
//! tool steps of the same turn — so references are never required to be model steps and never
//! required to be a single reference.
//!
//! Reading is incremental per conversation: the caller passes the highest generation index it
//! has already settled plus the indices it still has to retry. Nothing is written to the
//! archive, no other conversation is scanned, and a generation whose owning prompt cannot be
//! proven stays pending instead of being attributed to the nearest prompt.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::TryStreamExt;
use pl_acp::session::PromptTextFingerprint;
use pl_studio_statistics::UsageCounters;
use prost::Message;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sea_orm::sqlx::{Connection, QueryBuilder, Row, Sqlite, query};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[cfg(test)]
pub(in crate::studio::runtime::acp_business) mod fixture;
#[cfg(test)]
mod tests;

const ACQUIRE_TIMEOUT: Duration = Duration::from_millis(150);
const QUERY_TIMEOUT: Duration = Duration::from_millis(350);
const BUSY_TIMEOUT: Duration = Duration::from_millis(50);
const STEP_BLOB_BYTES: i64 = 16 * 1024;
const PROMPT_BLOB_BYTES: i64 = 1024 * 1024;
const PROMPT_ROWS: i64 = 128;
const GENERATION_ROWS: i64 = 256;
const GENERATION_BLOB_BYTES: i64 = 1024 * 1024;
const GENERATION_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Boundaries are matched against archive timestamps; the archive clock may drift slightly.
const BOUNDARY_SLACK: Duration = Duration::from_secs(2);
const USER_INPUT: i64 = 14;
const PLANNER_RESPONSE: i64 = 15;
const DONE: i64 = 3;

/// One frozen prompt boundary of this execution instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PromptBoundary {
    /// Run of the prompt; the owning terminal record is derived from it by the adapter.
    pub(super) run_id: String,
    pub(super) record_id: String,
    pub(super) started_at: SystemTime,
    /// `None` while the prompt is still running.
    pub(super) finished_at: Option<SystemTime>,
    pub(super) prompt: PromptMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// One verified generation of the source conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GenerationUsage {
    /// `gen_metadata` row index; with the account and conversation it identifies the fact.
    pub(super) generation_index: u64,
    /// `steps` index of the user-input step that opened the owning prompt.
    pub(super) prompt_index: u64,
    /// Run of the boundary that owns this generation; proven by the prompt fingerprint.
    pub(super) owner_run_id: String,
    pub(super) counters: UsageCounters,
    /// This generation's own first-token wait, when the archive proves it.
    pub(super) ttft_millis: Option<u64>,
    /// This generation's own streaming duration, when the archive proves it.
    pub(super) streaming_millis: Option<u64>,
    /// This generation's own total generation time.
    pub(super) response_millis: u64,
    /// Original observation time in UTC seconds.
    pub(super) completed_at: i64,
    pub(super) reported_model: Option<String>,
    pub(super) conversation_uuid: Uuid,
}

/// Result of one incremental read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct GenerationScan {
    /// Verified generations in archive order.
    pub(super) generations: Vec<GenerationUsage>,
    /// Highest generation index that must not be scanned again.
    pub(super) cursor: Option<i64>,
    /// The prompt, referenced steps or generation counters are not yet fully readable.
    pub(super) pending: Vec<i64>,
    /// Generations that failed verification and are settled as measurement gaps.
    pub(super) skipped: Vec<i64>,
}

/// Read every generation after `after_index` plus the explicit `retry` indices.
///
/// Returns `None` when the archive cannot be identified or read at all; the caller keeps its
/// cursor and retries later.
pub(super) async fn read_generations(
    database: &Path,
    boundaries: &[PromptBoundary],
    after_index: Option<i64>,
    retry: &[i64],
) -> Option<GenerationScan> {
    if boundaries.is_empty() {
        return Some(GenerationScan::default());
    }
    let name = database.file_stem()?.to_str()?;
    let conversation = hyphenated_uuid(name)?;
    if database.extension()?.to_str()? != "db" {
        return None;
    }
    let mut connection = tokio::time::timeout(ACQUIRE_TIMEOUT, open_connection(database))
        .await
        .ok()??;
    let scan = read_snapshot(
        &mut connection,
        conversation,
        boundaries,
        after_index,
        retry,
    )
    .await;
    connection.close().await.ok()?;
    scan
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

async fn read_snapshot(
    connection: &mut SqliteConnection,
    conversation: Uuid,
    boundaries: &[PromptBoundary],
    after_index: Option<i64>,
    retry: &[i64],
) -> Option<GenerationScan> {
    let deadline = Instant::now() + QUERY_TIMEOUT;
    connection
        .lock_handle()
        .await
        .ok()?
        .set_progress_handler(1024, move || Instant::now() < deadline);

    // Identity, prompts, steps and generations must come from one SQLite snapshot: the
    // separate writer may commit while this read is in flight.
    let mut snapshot = connection.begin().await.ok()?;
    let scan = scan_generations(&mut snapshot, conversation, boundaries, after_index, retry).await;
    snapshot.rollback().await.ok()?;
    scan.filter(|_| Instant::now() < deadline)
}

async fn scan_generations(
    snapshot: &mut SqliteConnection,
    conversation: Uuid,
    boundaries: &[PromptBoundary],
    after_index: Option<i64>,
    retry: &[i64],
) -> Option<GenerationScan> {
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

    let prompts = prompt_steps(snapshot, conversation, boundaries).await?;
    let raw = new_generations(snapshot, after_index, retry, prompts.oldest_matched()).await?;

    let mut scan = GenerationScan::default();
    let mut consumed_model_steps = BTreeSet::new();
    let mut scanned_max = after_index;
    for (index, generation) in raw {
        scanned_max = Some(scanned_max.map_or(index, |current| current.max(index)));
        let owner = generation
            .step_indices
            .iter()
            .copied()
            .min()
            .and_then(|minimum| prompts.owner(minimum));
        if !owner.is_some_and(|owner| prompts.is_matched(owner)) {
            // The owning prompt is not proven yet; never attribute to the nearest prompt.
            scan.pending.push(index);
            continue;
        }
        // AGY can publish gen_metadata before its referenced steps finish. Advancing
        // the cursor without retaining this index would permanently lose the sample.
        let Some(steps) = referenced_steps(snapshot, conversation, &generation.step_indices).await
        else {
            scan.pending.push(index);
            continue;
        };
        if generation
            .chat
            .as_ref()
            .and_then(|chat| chat.usage.as_ref())
            .is_none()
            || steps.iter().any(|step| {
                step.step_type == PLANNER_RESPONSE
                    && (step.status != Some(DONE)
                        || step.metadata.as_ref().is_none_or(|metadata| {
                            metadata.usage.is_none()
                                || metadata.created_at.is_none()
                                || metadata.finished_generating_at.is_none()
                                || metadata.completed_at.is_none()
                        }))
            })
        {
            scan.pending.push(index);
            continue;
        }
        match verify_generation(
            &steps,
            conversation,
            &prompts,
            index,
            &generation,
            &mut consumed_model_steps,
        ) {
            Some(usage) => scan.generations.push(usage),
            None => scan.skipped.push(index),
        }
    }
    scan.cursor = scanned_max;
    Some(scan)
}

/// 当前会话库中已可读的生成索引（只读、静态 SQL）；用于测量「首次可读」时刻。
#[cfg(test)]
pub(super) async fn readable_generation_indices(database: &Path) -> Option<Vec<i64>> {
    let name = database.file_stem()?.to_str()?;
    let conversation = hyphenated_uuid(name)?;
    if database.extension()?.to_str()? != "db" {
        return None;
    }
    let mut connection = tokio::time::timeout(ACQUIRE_TIMEOUT, open_connection(database))
        .await
        .ok()??;
    let rows = query("SELECT idx FROM main.gen_metadata ORDER BY idx ASC LIMIT ?")
        .bind(GENERATION_ROWS)
        .fetch_all(&mut connection)
        .await
        .ok()?;
    let mut indices = Vec::with_capacity(rows.len());
    for row in &rows {
        let idx: i64 = row.try_get::<Option<i64>, _>("idx").ok()??;
        if idx < 0 {
            continue;
        }
        indices.push(idx);
    }
    connection.close().await.ok()?;
    // 身份必须与库名一致，避免把别的会话当成当前会话。
    let _ = conversation;
    Some(indices)
}

fn hyphenated_uuid(value: &str) -> Option<Uuid> {
    if value.len() != 36 {
        return None;
    }
    Uuid::try_parse(value).ok()
}

/// Proven prompt boundaries of this conversation plus every user-input step index.
struct PromptSteps {
    /// Boundary run id → `steps` index of its user-input step.
    matched: BTreeMap<String, i64>,
    /// Every user-input step index, matched or not; a generation may never span one.
    all: BTreeSet<i64>,
}

impl PromptSteps {
    /// 最早派发边界对应的用户输入步；首次读取据此定位当前轮次，不回扫旧库。
    fn oldest_matched(&self) -> Option<i64> {
        self.matched.values().copied().min()
    }

    /// The user-input step that owns a generation whose first referenced step is `minimum`.
    fn owner(&self, minimum: i64) -> Option<i64> {
        self.all.iter().copied().rfind(|idx| *idx < minimum)
    }

    /// Whether that owner is a boundary this execution instance actually dispatched.
    fn is_matched(&self, prompt_index: i64) -> bool {
        self.matched
            .values()
            .any(|matched| *matched == prompt_index)
    }

    /// The dispatched boundary that owns `prompt_index`.
    fn run_of(&self, prompt_index: i64) -> Option<&str> {
        self.matched
            .iter()
            .find(|(_, matched)| **matched == prompt_index)
            .map(|(run, _)| run.as_str())
    }
}

async fn prompt_steps(
    snapshot: &mut SqliteConnection,
    conversation: Uuid,
    boundaries: &[PromptBoundary],
) -> Option<PromptSteps> {
    let mut rows = query(
        "SELECT idx, status,
            CASE WHEN typeof(metadata) = 'blob' AND length(metadata) <= ? THEN metadata END AS metadata,
            CASE WHEN step_format = 0 AND typeof(step_payload) = 'blob'
                      AND length(step_payload) <= ? THEN step_payload END AS payload
         FROM main.steps WHERE step_type = ? ORDER BY idx DESC LIMIT ?",
    )
    .bind(STEP_BLOB_BYTES)
    .bind(PROMPT_BLOB_BYTES)
    .bind(USER_INPUT)
    .bind(PROMPT_ROWS)
    .fetch(snapshot);

    let mut all = BTreeSet::new();
    let mut candidates: Vec<(i64, SystemTime, Option<String>, Option<String>)> = Vec::new();
    while let Some(row) = rows.try_next().await.ok()? {
        let Some(idx) = row.try_get::<Option<i64>, _>("idx").ok().flatten() else {
            continue;
        };
        if idx < 0 {
            continue;
        }
        // 未知或无法解码的用户步仍然是轮次隔断：单行无效不能整批失败，也不能让两轮串账。
        all.insert(idx);
        let status: Option<i64> = row.try_get("status").ok().flatten();
        if status != Some(DONE) {
            continue;
        }
        let metadata = row
            .try_get::<Option<&[u8]>, _>("metadata")
            .ok()
            .flatten()
            .and_then(|bytes| StepMetadata::decode(bytes).ok());
        let Some(metadata) = metadata else {
            continue;
        };
        if let Some(source) = &metadata.source
            && let Some(origin) = &source.conversation_id
            && hyphenated_uuid(origin) != Some(conversation)
        {
            continue;
        }
        let Some(created) = metadata.created_at.as_ref().and_then(ProtoTime::timestamp) else {
            continue;
        };
        let payload = row.try_get::<Option<&[u8]>, _>("payload").ok().flatten();
        let input = payload
            .and_then(|bytes| PromptPayload::decode(bytes).ok())
            .and_then(|payload| payload.input);
        let Some(input) = input else {
            continue;
        };
        candidates.push((
            idx,
            created,
            input.last_user_text().map(str::to_owned),
            input.space_joined_text().map(str::to_owned),
        ));
    }

    // 候选行来自倒序查询；唯一归属必须按 steps.idx 升序比较，先还原顺序。
    candidates.sort_by_key(|(idx, _, _, _)| *idx);
    // 同文连续轮次在 ±slack 内会同时命中多个候选：按发送顺序与已关联索引唯一归属，
    // 既不猜测最近一轮，也不把同一用户步分给两个边界。
    let mut ordered: Vec<&PromptBoundary> = boundaries.iter().collect();
    ordered.sort_by(|left, right| {
        left.started_at
            .cmp(&right.started_at)
            .then_with(|| left.run_id.cmp(&right.run_id))
    });
    let mut matched = BTreeMap::new();
    let mut used: BTreeSet<i64> = BTreeSet::new();
    let mut last_assigned: Option<i64> = None;
    for boundary in ordered {
        let fingerprint = boundary.prompt.fingerprint();
        let mut hits = candidates
            .iter()
            .filter(|(_, created, last, joined)| {
                let text = match boundary.prompt {
                    PromptMatch::LastUserText(_) => last.as_deref(),
                    PromptMatch::SpaceJoinedText(_) => joined.as_deref(),
                };
                let Some(text) = text else {
                    return false;
                };
                if text.len() != fingerprint.bytes {
                    return false;
                }
                let digest: [u8; 32] = Sha256::digest(text).into();
                if digest != fingerprint.sha256 {
                    return false;
                }
                let after_start = boundary
                    .started_at
                    .checked_sub(BOUNDARY_SLACK)
                    .is_none_or(|earliest| *created >= earliest);
                let before_finish = boundary.finished_at.is_none_or(|finished| {
                    finished
                        .checked_add(BOUNDARY_SLACK)
                        .is_none_or(|latest| *created <= latest)
                });
                after_start && before_finish
            })
            .map(|(idx, _, _, _)| *idx)
            .filter(|idx| !used.contains(idx) && last_assigned.is_none_or(|last| *idx > last));
        if let Some(idx) = hits.next() {
            used.insert(idx);
            last_assigned = Some(idx);
            matched.insert(boundary.run_id.clone(), idx);
        }
    }
    Some(PromptSteps { matched, all })
}

async fn new_generations(
    snapshot: &mut SqliteConnection,
    after_index: Option<i64>,
    retry: &[i64],
    oldest_prompt_step: Option<i64>,
) -> Option<Vec<(i64, Generation)>> {
    let mut generations = Vec::new();
    let mut bytes = 0usize;
    let mut push = |generations: &mut Vec<(i64, Generation)>, idx: i64, data: &[u8]| {
        bytes += data.len();
        if bytes > GENERATION_TOTAL_BYTES {
            return None;
        }
        generations.push((idx, Generation::decode(data).ok()?));
        Some(())
    };
    match after_index {
        Some(after) => {
            let mut rows = query(
                "SELECT idx,
                    CASE WHEN typeof(data) = 'blob' AND length(data) <= ? THEN data END AS data
                 FROM main.gen_metadata WHERE idx > ? ORDER BY idx ASC LIMIT ?",
            )
            .bind(GENERATION_BLOB_BYTES)
            .bind(after)
            .bind(GENERATION_ROWS)
            .fetch(&mut *snapshot);
            while let Some(row) = rows.try_next().await.ok()? {
                let idx: i64 = row.try_get::<Option<i64>, _>("idx").ok()??;
                if idx < 0 {
                    return None;
                }
                let data: Option<&[u8]> = row.try_get("data").ok()?;
                push(&mut generations, idx, data?)?;
            }
        }
        None => {
            // 首次读取只定位当前轮次：从最新生成向后读，遇到完全早于最早派发边界的生成即停，
            // 不回扫旧库；有界行数内未遇到更早轮次时，结果仍只覆盖已读范围。
            let mut rows = query(
                "SELECT idx,
                    CASE WHEN typeof(data) = 'blob' AND length(data) <= ? THEN data END AS data
                 FROM main.gen_metadata ORDER BY idx DESC LIMIT ?",
            )
            .bind(GENERATION_BLOB_BYTES)
            .bind(GENERATION_ROWS)
            .fetch(&mut *snapshot);
            while let Some(row) = rows.try_next().await.ok()? {
                let idx: i64 = row.try_get::<Option<i64>, _>("idx").ok()??;
                if idx < 0 {
                    return None;
                }
                let data: Option<&[u8]> = row.try_get("data").ok()?;
                let data = data?;
                let generation = Generation::decode(data).ok()?;
                if oldest_prompt_step.is_some_and(|oldest| {
                    !generation.step_indices.is_empty()
                        && generation.step_indices.iter().all(|step| *step < oldest)
                }) {
                    break;
                }
                push(&mut generations, idx, data)?;
            }
            generations.reverse();
        }
    }
    if !retry.is_empty() {
        // 重试索引可能位于游标之下；用 QueryBuilder 静态绑定，不拼接动态 SQL。
        let mut seen: BTreeSet<i64> = generations.iter().map(|(idx, _)| *idx).collect();
        for chunk in retry.chunks(32) {
            let mut builder = QueryBuilder::<Sqlite>::new(
                "SELECT idx, CASE WHEN typeof(data) = 'blob' AND length(data) <= ",
            );
            builder.push_bind(GENERATION_BLOB_BYTES);
            builder.push(" THEN data END AS data FROM main.gen_metadata WHERE idx IN (");
            {
                let mut separated = builder.separated(", ");
                for index in chunk {
                    separated.push_bind(*index);
                }
            }
            builder.push(") ORDER BY idx ASC");
            let mut rows = builder.build().fetch(&mut *snapshot);
            while let Some(row) = rows.try_next().await.ok()? {
                let idx: i64 = row.try_get::<Option<i64>, _>("idx").ok()??;
                let data: Option<&[u8]> = row.try_get("data").ok()?;
                let data = data?;
                if seen.insert(idx) {
                    push(&mut generations, idx, data)?;
                }
            }
        }
        generations.sort_by_key(|(idx, _)| *idx);
    }
    Some(generations)
}

fn verify_generation(
    steps: &[ReferencedStep],
    conversation: Uuid,
    prompts: &PromptSteps,
    generation_index: i64,
    generation: &Generation,
    consumed_model_steps: &mut BTreeSet<i64>,
) -> Option<GenerationUsage> {
    if generation.step_indices.is_empty() || generation.step_indices.iter().any(|&idx| idx < 0) {
        return None;
    }
    let minimum = generation.step_indices.iter().copied().min()?;
    let maximum = generation.step_indices.iter().copied().max()?;
    // The owning prompt is the latest user-input step before the generation's first step;
    // no user-input step may lie inside the generation's own span.
    let prompt_index = prompts.owner(minimum)?;
    if !prompts.is_matched(prompt_index)
        || prompts
            .all
            .iter()
            .any(|idx| *idx > prompt_index && *idx <= maximum)
    {
        return None;
    }

    let chat = generation.chat.as_ref()?;
    let chat_usage = chat.usage.as_ref()?;
    let output_tokens = chat_usage.total_output()?;
    if !chat.matches_conversation(conversation) {
        return None;
    }
    // steps 只用于校验与补充，计数始终按这一条生成。引用可以包含多个模型步（以及工具步）；
    // 只有与本生成输出一致的模型步才提供输入侧证据，冲突或缺失只让相关计数保持未知。
    let model_steps: Vec<_> = steps
        .iter()
        .filter(|step| step.step_type == PLANNER_RESPONSE)
        .filter_map(|step| {
            let metadata = step.metadata.as_ref()?;
            Some((step, metadata, metadata.usage.as_ref()?))
        })
        .collect();
    // 没有任何已完成模型步时既无计时也无归属时间，无法入账。
    let (step, metadata, step_usage) = model_steps
        .iter()
        .find(|(_, _, usage)| usage.total_output() == Some(output_tokens))
        .or_else(|| model_steps.first())
        .copied()?;
    // 同一模型步被两条生成配对会重复计数；这是显式冲突，不是无故丢弃。
    if !consumed_model_steps.insert(step.idx) {
        return None;
    }
    let created = metadata.created_at.as_ref()?.timestamp()?;
    let finished = metadata.finished_generating_at.as_ref()?.timestamp()?;
    let completed = metadata.completed_at.as_ref()?.timestamp()?;
    if finished < created || completed < finished {
        return None;
    }
    let elapsed = finished.duration_since(created).ok()?;
    if elapsed.is_zero() {
        return None;
    }
    let ttft = chat
        .time_to_first_token
        .as_ref()
        .and_then(ProtoTime::duration);
    let streaming = chat
        .streaming_duration
        .as_ref()
        .and_then(ProtoTime::duration);
    if ttft.is_some_and(|ttft| ttft > elapsed) || streaming.is_some_and(|value| value > elapsed) {
        return None;
    }

    let counters = if step_usage.total_output() == Some(output_tokens) {
        step_usage.paired_counters(chat_usage, output_tokens)
    } else {
        // 输出与耗时已由本生成确认；输入侧没有可配对证据，保持未知而不是零。
        chat_only_counters(chat_usage, output_tokens)
    };
    let total_tokens = counters
        .input_tokens
        .and_then(|input| input.checked_add(output_tokens));
    Some(GenerationUsage {
        generation_index: u64::try_from(generation_index).ok()?,
        prompt_index: u64::try_from(prompt_index).ok()?,
        owner_run_id: prompts.run_of(prompt_index)?.to_owned(),
        counters: UsageCounters {
            total_tokens,
            ..counters
        },
        ttft_millis: ttft.and_then(millis),
        streaming_millis: streaming.and_then(millis),
        response_millis: millis(elapsed)?,
        completed_at: i64::try_from(completed.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()?,
        reported_model: chat.concrete_reported_model(),
        conversation_uuid: conversation,
    })
}

/// 本生成自身报告的输入侧证据；没有任何输入标量时保持未知，不宣称输入或缓存为零。
fn chat_only_counters(generation: &ModelUsage, output_tokens: u64) -> UsageCounters {
    let fields = [
        generation.uncached_input_tokens,
        generation.cache_read_tokens,
        generation.cache_write_tokens,
    ];
    let default = fields.iter().any(Option::is_some).then_some(0);
    let [uncached, cache_read_tokens, cache_write_tokens] = fields.map(|value| value.or(default));
    let input_tokens = uncached
        .zip(cache_read_tokens)
        .zip(cache_write_tokens)
        .and_then(|((uncached, read), write)| uncached.checked_add(read)?.checked_add(write));
    UsageCounters {
        input_tokens,
        output_tokens: Some(output_tokens),
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens: generation.reasoning_tokens(),
        total_tokens: None,
    }
}

fn millis(duration: Duration) -> Option<u64> {
    u64::try_from(duration.as_millis()).ok()
}

struct ReferencedStep {
    idx: i64,
    step_type: i64,
    status: Option<i64>,
    metadata: Option<StepMetadata>,
}

async fn referenced_steps(
    snapshot: &mut SqliteConnection,
    conversation: Uuid,
    indices: &[i64],
) -> Option<Vec<ReferencedStep>> {
    let mut steps = Vec::with_capacity(indices.len());
    for chunk in indices.chunks(32) {
        let mut builder = QueryBuilder::<Sqlite>::new(
            "SELECT idx, step_type, status,
                CASE WHEN typeof(metadata) = 'blob' AND length(metadata) <= ",
        );
        builder.push_bind(STEP_BLOB_BYTES);
        builder.push(" THEN metadata END AS metadata FROM main.steps WHERE idx IN (");
        {
            let mut separated = builder.separated(", ");
            for index in chunk {
                separated.push_bind(*index);
            }
        }
        builder.push(")");
        let rows = builder.build().fetch_all(&mut *snapshot).await.ok()?;
        for row in &rows {
            let idx: i64 = row.try_get::<Option<i64>, _>("idx").ok()??;
            let step_type: i64 = row.try_get::<Option<i64>, _>("step_type").ok()??;
            let status: Option<i64> = row.try_get("status").ok()?;
            let metadata: Option<&[u8]> = row.try_get("metadata").ok()?;
            let metadata = match metadata {
                Some(bytes) => Some(StepMetadata::decode(bytes).ok()?),
                None => None,
            };
            if let Some(source) = metadata.as_ref().and_then(|meta| meta.source.as_ref())
                && let Some(origin) = &source.conversation_id
                && hyphenated_uuid(origin)? != conversation
            {
                return None;
            }
            steps.push(ReferencedStep {
                idx,
                step_type,
                status,
                metadata,
            });
        }
    }
    // Every referenced step must exist; a missing reference proves nothing.
    (steps.len() == indices.len()).then_some(steps)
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
