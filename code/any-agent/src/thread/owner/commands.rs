//! Drain one frozen FIFO batch. Commands arriving during the drain belong to the next round.
use super::*;

mod runtime;
mod user;

impl Owner {
    pub(super) async fn accept_command_batch(&mut self, io: &mut OwnerIo) {
        #[cfg(test)]
        io.commands.test_before_take().await;
        let trace = io.take_batch();
        {
            // Install before any await: aborting this future must reject every unapplied command.
            let mut guard = command_queue::CommandBatchGuard::new(&mut io.batch);
            #[cfg(test)]
            if trace.count > 0 {
                io.commands.test_after_swap().await;
            }
            while let Some(command) = guard.take_next() {
                #[cfg(test)]
                io.commands.test_before_apply(&command);
                #[cfg(test)]
                let started = io.commands.phase_start(command_queue::OwnerPhase::Apply);
                self.apply_command(command);
                #[cfg(test)]
                io.commands
                    .phase_record(command_queue::OwnerPhase::Apply, started);
                #[cfg(test)]
                io.commands.test_after_apply().await;
                tokio::task::consume_budget().await;
            }
        }
        #[cfg(test)]
        io.commands.test_record_batch_retained(io.batch.capacity());
        trace.finish();
    }

    /// Settles one already-taken command with its original validation, publication, cleanup and
    /// receipt timing. The transport only decides which round delivers it.
    fn apply_command(&mut self, command: OwnerCommand) {
        match command {
            OwnerCommand::User(command) => {
                // Business-state boundary: settle an already-completed primary operation before a
                // concurrently-delivered user command mutates state.
                self.settle_ready_primary();
                self.handle_user_command(*command);
            }
            OwnerCommand::Runtime(event) => self.handle_loop_event(*event),
        }
    }
}

struct BatchTrace {
    started: Option<std::time::Instant>,
    initial: usize,
    count: usize,
}

impl OwnerIo {
    fn take_batch(&mut self) -> BatchTrace {
        let started = tracing::enabled!(tracing::Level::TRACE).then(std::time::Instant::now);
        let initial = if started.is_some() {
            self.commands.pending_len()
        } else {
            0
        };
        #[cfg(test)]
        let swap_started = self.commands.phase_start(command_queue::OwnerPhase::Swap);
        self.commands.take_all(&mut self.batch);
        #[cfg(test)]
        self.commands
            .phase_record(command_queue::OwnerPhase::Swap, swap_started);
        let count = self.batch.len();
        #[cfg(test)]
        if count > 0 {
            self.commands.test_record_swap(count, self.batch.capacity());
        }
        if started.is_some() {
            tracing::trace!(
                initial,
                actual = count,
                elapsed_us = 0_u64,
                reason = "begin",
                "command_batch_started"
            );
        }
        BatchTrace {
            started,
            initial,
            count,
        }
    }
}

impl BatchTrace {
    fn finish(self) {
        if let Some(started) = self.started {
            tracing::trace!(
                initial = self.initial,
                actual = self.count,
                elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
                reason = if self.count == 0 {
                    "empty"
                } else {
                    "exhausted"
                },
                "command_batch_finished"
            );
        }
    }
}
