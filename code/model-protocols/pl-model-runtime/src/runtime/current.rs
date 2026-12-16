//! One invocation's capture endpoint. It owns no network future and never restarts one.

use std::sync::{Arc, Mutex};

use pl_model_types::{
    context::OpaquePayload,
    model::{DraftPublisher, ModelDraft, ModelError, ModelFailureKind},
};

use crate::completion::{ModelStreamCurrent, ModelStreamCurrentState};
use crate::stream::StreamCompletionAccumulator;

#[derive(Clone)]
pub(crate) struct CurrentInvocation(Arc<Mutex<Exchange>>);

struct Exchange {
    producer: Option<CurrentProducer>,
    final_current: Option<OpaquePayload>,
}

impl CurrentInvocation {
    pub(crate) fn channel(attempt_id: &str) -> (ModelDraft, Self) {
        let empty = StreamCompletionAccumulator::new(None).current(attempt_id, 0);
        let (handle, publisher) = ModelDraft::channel(
            attempt_id,
            empty.encode().expect("empty stream is encodable"),
        );
        (
            handle,
            Self(Arc::new(Mutex::new(Exchange {
                producer: Some(CurrentProducer {
                    publisher,
                    last: empty,
                    previous: Vec::new(),
                    started: false,
                }),
                final_current: None,
            }))),
        )
    }

    pub(crate) fn take_producer(&self) -> Option<CurrentProducer> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .producer
            .take()
    }

    pub(crate) fn handoff(&self, payload: OpaquePayload) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .final_current = Some(payload);
    }

    pub(crate) fn take_final(&self) -> Option<OpaquePayload> {
        let mut exchange = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        exchange.final_current.take().or_else(|| {
            exchange.producer.take().and_then(|mut producer| {
                producer
                    .finish(Some("invocation failed before dispatch".into()))
                    .ok()
            })
        })
    }
}

pub(crate) struct CurrentProducer {
    publisher: DraftPublisher,
    last: ModelStreamCurrent,
    previous: Vec<ModelStreamCurrent>,
    started: bool,
}

impl CurrentProducer {
    pub(crate) fn begin_generation(&mut self, generation: u32) {
        if self.started {
            let empty =
                StreamCompletionAccumulator::new(None).current(&self.last.attempt_id, generation);
            self.previous.push(std::mem::replace(&mut self.last, empty));
        } else {
            self.last.generation = generation;
            self.started = true;
        }
        self.publish_frozen();
    }

    pub(crate) fn mark_dirty(&self) {
        self.publisher.mark_dirty();
    }

    // Release the stream guard before replacing the reader. A reader can still be
    // finishing the previous view, and must finish before the accumulator is drained.
    pub(crate) fn freeze_shared(&mut self, stream: &Mutex<StreamCompletionAccumulator>) {
        self.last = stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current(&self.last.attempt_id, self.last.generation);
        self.publish_frozen();
    }

    pub(crate) fn freeze(&mut self, accumulator: &StreamCompletionAccumulator) {
        self.last = accumulator.current(&self.last.attempt_id, self.last.generation);
        self.publish_frozen();
    }

    pub(crate) fn settle(&mut self, settlement: OpaquePayload) {
        self.last.settlement = Some(settlement);
        self.publish_frozen();
    }

    pub(crate) fn fail_snapshot(&mut self, message: String) {
        self.last.state = ModelStreamCurrentState::Failed { message };
        self.publish_frozen();
    }

    fn snapshot(&self) -> ModelStreamCurrent {
        let mut current = self.last.clone();
        current.previous_generations = self.previous.clone();
        current
    }

    pub(crate) fn finish(&mut self, failure: Option<String>) -> Result<OpaquePayload, ModelError> {
        if matches!(self.last.state, ModelStreamCurrentState::Open) {
            self.fail_snapshot(
                failure.unwrap_or_else(|| "producer exited without a terminal response".into()),
            );
        }
        self.snapshot()
            .encode()
            .map_err(|error| super::thread_model::failure(ModelFailureKind::InvalidResponse, error))
    }

    fn publish_frozen(&self) {
        let frozen = self.snapshot();
        self.publisher.publish_reader(move || encode(&frozen));
    }

    pub(crate) fn attach(&self, stream: Arc<Mutex<StreamCompletionAccumulator>>) {
        let attempt = self.last.attempt_id.clone();
        let generation = self.last.generation;
        let previous = self.previous.clone();
        self.publisher.publish_reader(move || {
            let mut view = stream
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .current(&attempt, generation);
            view.previous_generations = previous.clone();
            encode(&view)
        });
    }
}

fn encode(current: &ModelStreamCurrent) -> Result<OpaquePayload, ModelError> {
    current
        .encode()
        .map_err(|error| super::thread_model::failure(ModelFailureKind::InvalidResponse, error))
}

impl std::fmt::Debug for CurrentInvocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CurrentInvocation").finish_non_exhaustive()
    }
}
