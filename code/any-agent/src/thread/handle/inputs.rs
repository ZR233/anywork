//! Priority Tier-1 user input admission and serial queue execution commands.
use super::*;

impl AgentHost {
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
        self.user_commands
            .send(UserCommand::Resume(request, options, saved_epoch, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    pub async fn read_resume(
        &self,
        request: ResumeRequest,
    ) -> Result<ContinuationRead, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.events
            .send(LoopEvent::ReadResume(request, reply))
            .await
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
        self.user_commands
            .send(UserCommand::DrivePending(options, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Pauses future execution of pending inputs. Use `interrupt` separately to cancel an active Turn.
    ///
    /// # Errors
    /// Returns an error if the owner is no longer reachable.
    pub async fn pause_execution(&self) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::PauseExecution(reply))
            .await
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
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::SubmitInput(input, drive, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Explicitly discards a pending input without pretending it was sent to a model.
    ///
    /// # Errors
    /// Rejects missing, consumed or currently preparing input identities.
    pub async fn discard_input(&self, id: String) -> Result<input::InputRecord, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::DiscardInput(id, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }
}
