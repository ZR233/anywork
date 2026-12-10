//! Script the real Native discovery control through the installed owner and model route.

use any_agent::{
    context::{ContextContent, ContextSource},
    thread::{AgentHost, ModelStepLimit, TurnInput, TurnOutcome},
};
use anyhow::{Context, Result, ensure};
use pl_model::model::{ModelDefinition, ModelTransportProfile};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
};
use serde::Deserialize;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const MODEL: &str = "standalone-model";

pub(in crate::studio) fn configuration(
    provider: &FixtureServer,
) -> Result<crate::config::StudioConfig> {
    let mut model = ModelDefinition::compatible(MODEL);
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    crate::studio::runtime::thread_service::test_support::standalone_config(
        provider.base_url(),
        model,
    )
}

pub(super) struct Probe {
    turn: String,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Discovery {
    tools: Vec<DiscoveredTool>,
    unavailable_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DiscoveredTool {
    id: String,
}

impl Discovery {
    pub(super) fn found(&self, id: &str) -> bool {
        self.tools.iter().any(|tool| tool.id == id)
    }
}

impl Probe {
    pub(super) fn queue(provider: &mut FixtureServer, ids: &[&str]) -> Self {
        let index = provider.live_status().expected_steps;
        let turn = format!("discovery-probe-{index}");
        let call_id = format!("discovery-call-{index}");
        let protocol = Protocol::ResponsesHttp;
        provider.extend_script(vec![
            Step::prompt(
                protocol,
                &turn,
                index,
                Reply::Sse(responses_tool_calls(
                    &format!("discovery-response-{index}"),
                    MODEL,
                    &[RealtimeToolCall {
                        item_id: &call_id,
                        call_id: &call_id,
                        name: "discover_tools",
                        arguments: serde_json::json!({"op":"details","ids": ids}).to_string(),
                    }],
                )),
            ),
            Step::tool_output(
                protocol,
                call_id,
                "\"unavailableIds\"",
                index + 1,
                Reply::Sse(responses_text(
                    "catalog observed",
                    &format!("discovery-done-{index}"),
                    MODEL,
                )),
            ),
        ]);
        Self {
            turn,
            ids: ids.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    pub(super) async fn run(self, thread: &AgentHost) -> Result<Discovery> {
        let cancellation = CancellationToken::new();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let completion = tokio::time::timeout(
            Duration::from_secs(5),
            thread.run_turn(TurnInput {
                turn_id: self.turn.clone(),
                attempt_prefix: self.turn.clone(),
                content: vec![ContextContent::Text {
                    text: self.turn.as_str().into(),
                }],
                max_model_steps: ModelStepLimit::Unlimited,
                cancellation,
            }),
        )
        .await
        .context("Native discovery did not settle")??;
        ensure!(completion.outcome == TurnOutcome::Completed && completion.model_steps == 2);
        let snapshot = thread.snapshot();
        let result = snapshot
            .context
            .records
            .iter()
            .find(|record| {
                record.turn_id.as_deref() == Some(self.turn.as_str())
                    && matches!(&record.source, ContextSource::ToolResult { tool_id, .. } if tool_id == "discover_tools")
            })
            .context("missing committed discover_tools result")?;
        let [ContextContent::Text { text }] = result.content.as_slice() else {
            anyhow::bail!("unexpected discover_tools result: {:?}", result.content);
        };
        let discovery: Discovery = serde_json::from_str(text)?;
        let mut reported = discovery
            .tools
            .iter()
            .map(|tool| tool.id.as_str())
            .chain(discovery.unavailable_ids.iter().map(String::as_str))
            .collect::<Vec<_>>();
        reported.sort_unstable();
        let mut requested = self.ids.iter().map(String::as_str).collect::<Vec<_>>();
        requested.sort_unstable();
        ensure!(
            reported == requested,
            "unexpected discovery result: {discovery:?}"
        );
        Ok(discovery)
    }
}
