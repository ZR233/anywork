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
    // Only while the owner synchronously moves the phase payload into its handler.
    Transitioning,
}

impl Owner {
    pub(in crate::thread) fn advance_agent_loop(&mut self) -> RunAdvance {
        use RunPhase::*;
        let outcome = match self.take_phase() {
            BeginTurn => self.begin_turn(),
            BuildContext(state) => self.build_context(state),
            CallLlm(call) => self.call_llm(call),
            ExecuteTools(batch) => self.execute_tools(batch),
            DecideNextStep { output, dispatch } => self.decide_next_step(output, dispatch),
            FinishTurn(result) => return self.finish_turn(result),
            CompactContext(state) => self.compact_context(state),
            Transitioning => unreachable!("a phase handler did not restore the active run"),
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
        use RunPhase::*;
        match (self.take_phase(), completion) {
            (BuildContext(state), RequestTarget(result)) => {
                self.resolve_context_target(state, result)
            }
            (CompactContext(state), RequestTarget(result)) => {
                self.resolve_compaction_target(state, result)
            }
            (BuildContext(state), Preparation(done)) => self.complete_context_build(state, done),
            (CompactContext(state), Preparation(done)) => self.complete_compaction(state, done),
            (
                CallLlm(LlmCall::Preparing(candidate)),
                PreparedModel {
                    model,
                    step,
                    result,
                },
            ) => self.complete_llm_preparation(candidate, model, step, result),
            (CallLlm(LlmCall::Streaming { steer }), Model { model, step, exit }) => {
                self.handle_response(model, step, exit, steer)
            }
            (ExecuteTools(batch), InlineTool(done)) => self.complete_inline_tool(batch, done),
            _ => unreachable!("unexpected primary completion for active run phase"),
        }
    }

    fn take_phase(&mut self) -> RunPhase {
        let run = self.active.as_mut().expect("the active run owns its phase");
        std::mem::replace(&mut run.phase, RunPhase::Transitioning)
    }

    pub(super) fn set_phase(&mut self, phase: RunPhase) {
        self.active
            .as_mut()
            .expect("phase belongs to the active run")
            .phase = phase;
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
        if !matches!(run.reply, RunReply::Step(_) | RunReply::Compact(_)) {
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
