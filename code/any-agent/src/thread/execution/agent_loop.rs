//! One owner advances one business phase per round. Waiting hands control back to
//! the event loop so a model or tool call never blocks commands or cancellation.
use super::*;

pub(super) enum RunPhase {
    BeginTurn,
    BuildContext(ContextBuild),
    CallLlm(LlmCall),
    ExecuteTools(ToolBatch),
    DecideNextStep {
        output: Box<ModelStepOutput>,
        dispatch: DispatchSummary,
    },
    FinishTurn(Result<TurnCompletion, ThreadError>),
    CompactContext(Compaction),
}

impl Owner {
    pub(in crate::thread) fn advance_agent_loop(&mut self) -> RunAdvance {
        use RunPhase::*;
        let run = self.active.as_mut().expect("active run");
        let outcome = match run.phase.take().expect("ready run owns its phase") {
            BeginTurn => self.begin_turn(),
            BuildContext(state) => self.build_context(state),
            CallLlm(call) => self.call_llm(call),
            ExecuteTools(batch) => self.execute_tools(batch),
            DecideNextStep { output, dispatch } => self.decide_next_step(output, dispatch),
            FinishTurn(result) => return self.finish_turn(result),
            CompactContext(state) => self.compact_context(state),
        };
        match outcome {
            Ok(advance) => advance,
            Err(error) => {
                self.begin_run_settlement(Err(error));
                RunAdvance::Continue
            }
        }
    }

    /// Restore ownership and settle the response before the next user command can run.
    pub(in crate::thread) fn handle_run_primary_completion(
        &mut self,
        completion: PrimaryCompletion,
    ) {
        use PrimaryCompletion::*;
        match completion {
            RequestTarget(preparation, result) => self.target_prepared(preparation, result),
            Preparation {
                target,
                mut step,
                done,
            } => {
                let result = self.settle_step_context_preparation(&mut step, done, target.forced());
                self.context_prepared(target, step, result);
            }
            PreparedModel {
                candidate,
                model,
                step,
                result,
            } => {
                self.complete_llm_preparation(candidate, model, step, result);
            }
            Model {
                model,
                step,
                facts,
                exit,
            } => self.handle_response(model, step, *facts, exit),
            InlineTool(batch, done) => self.complete_inline_tool(batch, done),
            _ => unreachable!("shutdown work cannot own an active run"),
        }
    }

    pub(super) fn set_phase(&mut self, phase: RunPhase) {
        self.active
            .as_mut()
            .expect("phase belongs to the active run")
            .phase = Some(phase);
    }

    fn begin_turn(&mut self) -> Result<RunAdvance, ThreadError> {
        let pending = self.pending_input_model_generation();
        let run = self.active.as_mut().unwrap();
        if matches!(run.reply, RunReply::Driver) && run.waiting_for_runtime.is_none() {
            run.waiting_for_runtime = pending;
        }
        self.install_ready_bundle();
        self.check_turn_terminal()?;
        if self.active.as_ref().unwrap().waiting_for_runtime.is_some() {
            self.set_phase(RunPhase::BeginTurn);
            return Ok(RunAdvance::Wait);
        }
        self.record_turn_start()?;
        let run = self.active.as_mut().unwrap();
        let seed = StepSeed::initial(
            std::mem::take(&mut run.input.content),
            run.sdk_retry_of.take(),
        );
        self.set_phase(RunPhase::BuildContext(ContextBuild::Start {
            seed,
            starting_next_step: false,
        }));
        Ok(RunAdvance::Continue)
    }

    fn record_turn_start(&mut self) -> Result<(), ThreadError> {
        let run = self.active.as_ref().unwrap();
        if run.reply.is_turn() {
            let mut turns = self.state.turns.to_vec();
            turns.push(TurnRecord {
                turn_id: run.input.turn_id.clone(),
                input_id: run.primary_input_id.clone(),
                state: TurnState::Running,
                model_steps: 0,
                elapsed_ms: None,
            });
            self.state.turns = turns.into();
        }
        let turn_id = run.input.turn_id.clone();
        self.enter_running_execution(&turn_id);
        self.publish()
    }
}
