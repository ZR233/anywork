//! Priority Tier-1 user input admission and serial queue execution commands.
use super::*;

impl ThreadHandle {
    /// Waits for the owner to hold new execution and the admission of queued work into a Turn.
    /// The current Turn can finish using work it has already admitted. Reacquiring the hold
    /// invalidates the previous receipt without permitting execution between the two holds.
    /// Dropping a receipt or cancelling this wait leaves any accepted hold in effect.
    pub async fn hold_execution(&self) -> Result<ExecutionHold, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::HoldExecution(reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Releases this owner's current hold. The native driver keeps its authorization, so a
    /// driver separately stopped by the user still needs its usual explicit resume.
    pub async fn release_execution_hold(&self, hold: &ExecutionHold) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::ReleaseExecutionHold(*hold, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Prepares a newly restored owner's driver to process its saved queue after this hold
    /// releases. The hold still fences execution, and an explicit user stop is preserved.
    pub async fn wake_execution_held(
        &self,
        hold: &ExecutionHold,
        options: input::InputDriverOptions,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::WakeExecutionHeld(*hold, options, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Accepts a typed, idempotent Resume control without manufacturing user input.
    pub async fn resume_execution(
        &self,
        request: ResumeRequest,
        options: input::InputDriverOptions,
    ) -> Result<ContinuationOperation, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::Resume(request, options, reply))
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
    /// Returns [`ThreadError::Closed`] or [`ThreadError::ExecutionHeld`] without consuming
    /// pending input.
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

    /// Saves immutable input under immediate-only semantics: starts execution when idle (if `drive`
    /// is provided), or softly preempts preparing/streaming steps and wakes waits during a Turn.
    ///
    /// # Errors
    /// Rejects conflicting identities, closed owners and cold-storage pressure. During an
    /// execution hold the input stays queued, and `drive` authorizes work after release.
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
