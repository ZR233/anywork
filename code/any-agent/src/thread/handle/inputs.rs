//! Priority Tier-1 user input admission and serial queue execution commands.
use super::*;

impl AgentHost {
    /// Queries the original admission still owned by this live Thread. Pending inputs
    /// and the retained reliable export can answer this without reconstructing a body.
    pub fn recent_input_admission(&self, id: &str) -> Option<input::InputRecord> {
        self.snapshot()
            .inputs
            .iter()
            .find(|record| record.input.id == id)
            .cloned()
            .or_else(|| {
                recent_effect_fact(&self.effect_window, |effect| {
                    effect.inputs.iter().find_map(|change| match change {
                        input::InputChange::Accepted(record) if record.input.id == id => {
                            Some(record.clone())
                        }
                        _ => None,
                    })
                })
            })
    }

    /// Accepts a typed, idempotent Resume control without manufacturing user input.
    pub async fn resume_execution(
        &self,
        request: ResumeRequest,
        options: input::InputDriverOptions,
    ) -> Result<ContinuationOperation, ThreadError> {
        self.resume_with_basis(request, options, None).await
    }

    /// Takes over the same operation that observed a saved checkpoint before owner activation.
    /// The owner verifies the exact saved epoch and token against its still-current restored point.
    pub async fn resume_from_checkpoint(
        &self,
        request: ResumeRequest,
        options: input::InputDriverOptions,
        saved_epoch: current::RuntimeEpoch,
    ) -> Result<ContinuationOperation, ThreadError> {
        self.resume_with_basis(request, options, Some(saved_epoch))
            .await
    }

    async fn resume_with_basis(
        &self,
        request: ResumeRequest,
        options: input::InputDriverOptions,
        saved_epoch: Option<current::RuntimeEpoch>,
    ) -> Result<ContinuationOperation, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::Resume(request, options, saved_epoch, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    pub async fn read_resume(
        &self,
        request: ResumeRequest,
    ) -> Result<ContinuationRead, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((LoopEvent::ReadResume(request, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Enables execution of pending immediate inputs after recovery, pause or failure.
    ///
    /// # Errors
    /// Returns a closed owner error without consuming pending input.
    pub async fn drive_pending(
        &self,
        options: input::InputDriverOptions,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::DrivePending(options, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Pauses future execution of pending inputs. Use `interrupt` separately to cancel an active Turn.
    ///
    /// # Errors
    /// Returns an error if the owner is no longer reachable.
    pub async fn pause_execution(&self) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::PauseExecution(reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)
    }

    /// Admits immutable input with its requested purpose. A message starts execution when
    /// idle (if `drive` is provided), is included at the next model step, or wakes a wait.
    /// A queued input starts a separate Turn. An interrupting input first stops the active Turn.
    ///
    /// # Errors
    /// Rejects conflicting identities, closed owners and cold-storage pressure.
    pub async fn submit_input(
        &self,
        input: input::ThreadInput,
        drive: Option<input::InputDriverOptions>,
    ) -> Result<input::InputRecord, ThreadError> {
        self.submit_input_with_extensions(input, drive, Vec::new())
            .await
    }

    /// Installs trusted host metadata in the same owner commit as a new input.
    /// An identical replay returns the original receipt without applying mutations.
    pub async fn submit_input_with_extensions(
        &self,
        input: input::ThreadInput,
        drive: Option<input::InputDriverOptions>,
        mutations: Vec<extensions::ExtensionMutation>,
    ) -> Result<input::InputRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::SubmitInput(input, drive, mutations, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Explicitly discards a pending input without pretending it was sent to a model.
    ///
    /// # Errors
    /// Rejects missing, consumed or currently preparing input identities.
    pub async fn discard_input(&self, id: String) -> Result<input::InputRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::DiscardInput(id, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }
}
