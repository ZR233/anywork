use std::sync::{Arc, Mutex};

use any_agent::context::{ContextContent, OpaquePayload};
use any_agent::model::{
    ApiCallEvent, DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput,
    PreparedModelCall,
};
use any_agent::thread::context_preparation::{
    ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
};
use any_agent::thread::{ApiCallEventSink, ModelStepLimit, TurnInput};
use pl_model::model::{InferenceAccounting, UsageReport};
use pl_model::runtime::{model_sub_attempt_id, model_sub_attempt_receipt};
use serde_json::json;

fn settlement(turn_id: &str, attempt_id: &str, tokens: u64) -> OpaquePayload {
    let payload = json!({
        "turnId": turn_id,
        "attemptId": attempt_id,
        "logicalRequestId": attempt_id,
        "generation": 0,
        "retry": 0,
        "billing": {
            "inferenceId": model_sub_attempt_id(attempt_id, 0),
            "attempt": {
                "logicalRequestId": attempt_id,
                "coreAttemptId": attempt_id,
                "generation": 0,
                "stage": "stream",
                "outcome": "succeeded",
                "usageIsTerminal": true
            },
            "purpose": "compaction",
            "accountId": "fixture",
            "accounting": InferenceAccounting {
                usage: UsageReport {
                    input_tokens: Some(tokens - 1),
                    output_tokens: Some(1),
                    total_tokens: Some(tokens),
                    ..Default::default()
                },
                costs: pl_model::model::UsageCosts {
                    standard: Default::default(),
                    actual: pl_model::model::CostAssessment {
                        value: pl_model::model::CostValue::Zero { currency: None, reason: pl_model::model::ZeroCostReason::NoCharge, evidence: pl_model::model::CostEvidence::BillingPolicy },
                        tariff_snapshot: None, breakdown: None,
                    },
                },
                ..Default::default()
            },
            "recordedAt": 1
        }
    });
    OpaquePayload::new("pl.model.sub-attempt-settlement", 3, payload.to_string()).unwrap()
}

#[derive(Debug, Default)]
struct CompactionAttempts(Mutex<Vec<OpaquePayload>>);

impl ContextPreparationHook for CompactionAttempts {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        let (attempt_id, sender) = request.enter_model_compacting().await.unwrap();
        let (same_attempt, same_sender) = request.enter_model_compacting().await.unwrap();
        assert_eq!(same_attempt, attempt_id);
        let port = sender.call_port().unwrap();
        let same_port = same_sender.call_port().unwrap();
        assert_eq!(port.attempt_id(), attempt_id);
        assert_eq!(same_port.attempt_id(), attempt_id);

        let previous = self.0.lock().unwrap().last().cloned();
        if let Some(original) = &previous {
            // Try the old body before the new original. A rejected replay must not occupy the slot.
            assert!(port.publish(0, original.clone()).is_err());
        }
        let tokens = if previous.is_none() { 3 } else { 8 };
        let original = settlement(&request.model.turn_id, &attempt_id, tokens);
        assert!(port.publish(0, original.clone()).unwrap().is_some());
        assert!(same_port.publish(0, original.clone()).unwrap().is_some());
        assert!(
            same_port
                .publish(0, settlement(&request.model.turn_id, &attempt_id, 99))
                .is_err()
        );
        self.0.lock().unwrap().push(original);
        ContextPreparation::Unchanged
    }
}

#[derive(Debug, Default)]
struct HostSettlements(Mutex<Vec<ApiCallEvent>>);

impl ApiCallEventSink for HostSettlements {
    fn try_admit_receipt(
        &self,
        event: ApiCallEvent,
    ) -> Result<any_agent::model::ReceiptTicket, any_agent::model::ReceiptAdmissionError> {
        let mut events = self.0.lock().unwrap();
        let ticket = any_agent::model::ReceiptTicket(events.len() as u64 + 1);
        events.push(event);
        Ok(ticket)
    }
}

#[derive(Default)]
struct TwoSteps(bool);

impl ModelSession for TwoSteps {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let first = !self.0;
        self.0 = true;
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: Vec::new(),
                tool_calls: first
                    .then(|| any_agent::model::ModelToolCall {
                        call_id: "discovery".into(),
                        tool_id: "api".into(),
                        arguments: any_agent::context::OpaquePayload::text("{}"),
                        presentation_contract: None,
                        rejection: None,
                    })
                    .into_iter()
                    .collect(),
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn compaction_settlements_require_their_owner_assigned_attempt() {
    let thread = crate::support::start(
        "auxiliary-identity".into(),
        DynModelSession::new(TwoSteps::default()),
    )
    .await
    .unwrap();
    let host = Arc::new(HostSettlements::default());
    thread.install_api_call_sink(host.clone());
    thread
        .set_context_preparation(Some(ContextPreparer::new(CompactionAttempts::default())))
        .await
        .unwrap();
    let turn = thread
        .run_turn(TurnInput {
            turn_id: "turn".into(),
            attempt_prefix: "main".into(),
            max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
            cancellation: Default::default(),
            content: vec![ContextContent::Text {
                text: "prepare twice".into(),
            }],
        })
        .await
        .unwrap();
    assert_eq!(turn.model_steps, 2);
    let effects = thread.effects().await.unwrap();
    let settlements: Vec<_> = effects
        .iter()
        .flat_map(|effect| {
            effect
                .auxiliary_settlements
                .iter()
                .map(|event| (effect.sequence, event.clone()))
        })
        .collect();
    let [(first_sequence, first), (second_sequence, second)] = settlements.as_slice() else {
        panic!("expected exactly one original settlement per preparation: {settlements:?}");
    };
    assert_ne!(first_sequence, second_sequence);
    assert_ne!(first.attempt_id, second.attempt_id);
    assert_eq!(first.turn_id, second.turn_id);
    assert_eq!(first.generation, 0);
    assert_eq!(second.generation, 0);
    assert_eq!(first.payload, settlement("turn", &first.attempt_id, 3));
    assert_eq!(second.payload, settlement("turn", &second.attempt_id, 8));
    assert_eq!(
        host.0.lock().unwrap().as_slice(),
        [first.clone(), second.clone()]
    );
    let first_receipt = model_sub_attempt_receipt(first).unwrap();
    let second_receipt = model_sub_attempt_receipt(second).unwrap();
    assert_ne!(
        first_receipt.billing.inference_id,
        second_receipt.billing.inference_id
    );
    assert_eq!(thread.snapshot().usage_summary.totals.total_tokens, 11);
    let pricing = &thread.snapshot().usage_summary.pricing;
    assert_eq!(pricing.actual.zero_calls, 2);
    assert_eq!(pricing.actual.unknown_calls, 2); // two main calls have no model receipts
    assert_eq!(pricing.standard.unknown_calls, 4); // main and both compactions
    assert!(pricing.actual.estimated_costs.is_empty());
    assert!(pricing.standard.estimated_costs.is_empty());
    thread.close().await.unwrap();
}
