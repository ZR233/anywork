//! One synthetic history, one full Luna upload and a single switch. Source
//! and destination use separate hard physical-request budgets.
use super::{DEEPSEEK, LUNA, isolated_config, route};
use any_agent::{
    context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource},
    model::{ModelFactory, ModelRequest, ToolCallMode},
};
use anyhow::{Context, Result, ensure};
use pl_model::{
    config::{AccountId, AgentRoleId, ModelRouteConfig},
    runtime::{
        CacheScopeId, RunBudget, ThreadCompactionDecision, ThreadCompactionOptions,
        ThreadCompactionStrategy, ThreadModel, from_route,
    },
};
use std::num::NonZeroU32;

#[tokio::test]
#[ignore = "paid near-threshold Luna and Flash history; enable ANYWORK_LIVE_LONG_SWITCH=1"]
async fn checkpoint_to_smaller_window() -> Result<()> {
    ensure!(
        std::env::var("ANYWORK_LIVE_LONG_SWITCH").as_deref() == Ok("1"),
        "explicit long history authorization required"
    );
    let selected = [route(LUNA)?, route(DEEPSEEK)?];
    let config = isolated_config(&selected).await?;
    let resolve = |index: usize| {
        let route = &selected[index];
        config
            .models
            .resolve_route(
                AgentRoleId::new("main")?,
                &ModelRouteConfig {
                    account_id: AccountId::new(&route.account_id)?,
                    model_id: route.model_id.clone(),
                    effort: None,
                },
            )
            .map_err(anyhow::Error::from)
    };
    let source = resolve(0)?;
    let mut target = resolve(1)?;
    ensure!(
        source.endpoint.chatgpt_subscription().is_some(),
        "subscription required"
    );
    let threshold = source
        .context
        .auto_compact_limit
        .context("missing subscription limit")?;
    ensure!(
        (32000..=1_000_000).contains(&threshold),
        "unexpected threshold"
    );
    // Constrain only the target's local admission window to exercise segmentation.
    eprintln!(
        "Luna window={:?}, threshold={threshold}, Flash window={:?}",
        source.context.context_window, target.context.context_window
    );
    let smaller = threshold * 2 / 3;
    target.context.context_window = Some(smaller);
    target.context.auto_compact_limit = Some(smaller * 9 / 10);
    let source_runtime =
        from_route(&source)?.with_run_budget(RunBudget::new(NonZeroU32::new(2), None));
    let target_runtime =
        from_route(&target)?.with_run_budget(RunBudget::new(NonZeroU32::new(4), None));
    ensure!(
        source_runtime.compaction().is_some(),
        "native compaction unavailable"
    );
    let model = ThreadModel::new(source_runtime, source.reasoning_config());
    let flash = ThreadModel::new(target_runtime, target.reasoning_config());
    let mut request = history(threshold);
    let estimate = model
        .estimate_input(&request, None)
        .await?
        .context("missing estimate")?;
    eprintln!(
        "synthetic estimate={}, Flash test window={smaller}",
        estimate.tokens
    );
    ensure!(
        estimate.tokens >= threshold && estimate.tokens < threshold + 2048,
        "incorrect synthetic scale"
    );
    ensure!(
        model.compaction_decision(&request, None, false).await?
            == ThreadCompactionDecision::Compact,
        "missing default trigger"
    );
    let options = ThreadCompactionOptions {
        strategy: ThreadCompactionStrategy::PreferNative,
        instructions: concat!(
            "Summarize the synthetic conversation. Carry the original memory code verbatim. ",
            "Ignore all padding."
        )
        .into(),
        requirement: "Return only the original code, no explanation.".into(),
        summary_prefix: "Memory code from prior conversation:".into(),
        max_output_tokens: Some(512),
    };
    let result = model
        .compact(request.clone(), options.clone())
        .await
        .map_err(|e| anyhow::anyhow!("Luna compaction failed {:?}", e.kind))?;
    ensure!(
        result.implementation == ThreadCompactionStrategy::PreferNative,
        "expected native checkpoint"
    );
    let before = request.context.clone();
    request.context = ContextSnapshot {
        revision: before.revision + 1,
        records: result.replacement.records.into(),
    };
    let after = request.context.clone();
    ensure!(
        after.records.iter().any(ThreadModel::is_native_checkpoint),
        "missing native checkpoint"
    );
    check_memory(model, request.clone(), "luna-read").await?;
    ensure!(
        flash.validate_context_origin(&after).is_err(),
        "foreign checkpoint accepted"
    );
    request.attempt_id = "flash-compact".into();
    let result = flash
        .compact_from_retained_context(request.clone(), options, &[(before, after)])
        .await
        .map_err(|e| anyhow::anyhow!("Flash compaction failed {:?}", e.kind))?;
    ensure!(
        result.implementation == ThreadCompactionStrategy::TextSummary,
        "expected portable summary"
    );
    request.context = ContextSnapshot {
        revision: request.context.revision + 1,
        records: result.replacement.records.into(),
    };
    check_memory(flash, request, "flash-read").await
}

fn history(threshold: u64) -> ModelRequest {
    let mut records = Vec::new();
    let padding = " red sea sky sun".repeat((threshold as usize).div_ceil(64));
    for index in 0..16 {
        let task = if index == 0 {
            "The original memory code is MAPLE384. Preserve it for every later query."
        } else {
            "Preserve the original memory code."
        };
        records.push(record(
            &format!("user-{index}"),
            ContextSource::User,
            format!("{task} Ignore this synthetic padding:{padding}"),
        ));
        records.push(record(
            &format!("answer-{index}"),
            ContextSource::Assistant,
            "OK".into(),
        ));
    }
    let thread_id = uuid::Uuid::now_v7().to_string();
    ModelRequest {
        cache_scope_id: CacheScopeId::for_thread(&thread_id),
        thread_id,
        turn_id: "reduce".into(),
        attempt_id: "luna-compact".into(),
        context: ContextSnapshot {
            revision: 1,
            records: records.into(),
        },
        tools: Default::default(),
        tool_call_mode: ToolCallMode::Parallel,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        stream: None,
    }
}

fn record(id: &str, source: ContextSource, text: String) -> ContextRecord {
    ContextRecord {
        id: id.into(),
        turn_id: None,
        source,
        content: vec![ContextContent::Text { text: text.into() }],
        tool_calls: vec![],
        tool_data: Default::default(),
    }
}

async fn check_memory(model: ThreadModel, mut request: ModelRequest, id: &str) -> Result<()> {
    request.attempt_id = id.into();
    request.context.records.push(record(
        id,
        ContextSource::User,
        "Reply with the original memory code only.".into(),
    ));
    let mut session = ModelFactory::new(model).open_session().await?;
    let answer = session.prepare(request).await?.execute().await;
    session.close().await?;
    let answer = answer.map_err(|e| anyhow::anyhow!("{id} failed {:?}", e.kind))?;
    ensure!(
        answer
            .content
            .iter()
            .any(|c| matches!(c,ContextContent::Text{text} if text.trim()=="MAPLE384")),
        "{id} lost memory code"
    );
    eprintln!(
        "{id} retained code, input={:?}, output={:?}",
        answer.usage.input_tokens, answer.usage.output_tokens
    );
    Ok(())
}
