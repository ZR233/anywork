//! Remote progress budgets count provider waits, never downstream admission time.
use super::event::ModelStreamEvent;
use futures::stream::BoxStream;
use pl_model_wire::transport::{DEFAULT_FIRST_PROGRESS_TIMEOUT, HTTP_REQUEST_TIMEOUT, RawSseFrame};
use pl_protocol::{ProviderFailureStage, Result};
use std::time::Duration;
use tokio::time::Instant;

pub(crate) struct ProgressTimeout {
    remaining: Duration,
    subsequent: Duration,
    first: bool,
    sent_at: Option<Instant>,
    request_id: Option<String>,
}

impl ProgressTimeout {
    /// Start immediately before sending, so response headers share the first budget.
    pub(crate) fn start(explicit: Option<Duration>) -> Self {
        Self {
            remaining: explicit.unwrap_or(DEFAULT_FIRST_PROGRESS_TIMEOUT),
            subsequent: explicit.unwrap_or(HTTP_REQUEST_TIMEOUT),
            first: true,
            sent_at: Some(Instant::now()),
            request_id: None,
        }
    }

    pub(crate) fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id;
        self
    }

    pub(crate) async fn next(
        &mut self,
        stream: &mut BoxStream<'static, Result<RawSseFrame>>,
    ) -> Option<Result<RawSseFrame>> {
        if let Some(sent_at) = self.sent_at.take() {
            self.remaining = self.remaining.saturating_sub(sent_at.elapsed());
        }
        let waiting = Instant::now();
        let deadline = waiting + self.remaining;
        // Tokio's timeout normally polls a ready inner future before its timer.
        // Do not allow already-buffered empty frames to outrun an expired budget.
        let next = futures::future::poll_fn(|cx| {
            if Instant::now() >= deadline {
                std::task::Poll::Pending
            } else {
                stream.as_mut().poll_next(cx)
            }
        });
        let result = tokio::time::timeout_at(deadline, next).await;
        self.remaining = self.remaining.saturating_sub(waiting.elapsed());
        match result {
            Ok(mut frame) => {
                if let Some(Ok(frame)) = &frame {
                    self.request_id.clone_from(&frame.request_id);
                }
                if let Some(Err(pl_protocol::PureError::Provider(failure))) = &mut frame
                    && pl_model_wire::provider_error::is_timeout_failure(failure)
                {
                    let phase = if self.first { "first progress" } else { "idle" };
                    failure.message = format!(
                        "{phase} timeout waiting for provider progress; {}",
                        failure.message
                    );
                }
                frame
            }
            Err(source) => {
                let phase = if self.first { "first progress" } else { "idle" };
                let mut failure = pl_model_wire::provider_error::transport_failure(
                    ProviderFailureStage::Stream,
                    format!("stream error: {phase} timeout waiting for provider progress"),
                );
                failure.context.request_id.clone_from(&self.request_id);
                Some(Err(failure.with_source(source).into()))
            }
        }
    }

    pub(crate) fn observe(&mut self, events: &[ModelStreamEvent]) {
        if events.iter().any(is_progress) {
            self.first = false;
            self.remaining = self.subsequent;
        }
    }
}

fn is_progress(event: &ModelStreamEvent) -> bool {
    event.first_output_source().is_some()
        || matches!(
            event,
            ModelStreamEvent::Completed { .. } | ModelStreamEvent::Failed { .. }
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use pl_model_wire::provider_error::{ErrorObservedAt, ObservedRetry};
    use pl_model_wire::transport::RequestDiagnostics;

    #[tokio::test(start_paused = true)]
    async fn ready_frames_cannot_bypass_an_already_spent_budget() {
        let mut progress = ProgressTimeout::start(None);
        tokio::time::advance(DEFAULT_FIRST_PROGRESS_TIMEOUT).await;
        let headers = reqwest::header::HeaderMap::new();
        let mut stream = futures::stream::iter([Ok(RawSseFrame {
            data: "{}".into(),
            event_name: None,
            request_id: None,
            diagnostics: std::sync::Arc::new(RequestDiagnostics::from_headers(&headers)),
            observed_at: ErrorObservedAt::now(),
            header_retry: ObservedRetry::from_headers(&headers, ErrorObservedAt::now()),
        })])
        .boxed();
        let Some(Err(failure)) = progress.next(&mut stream).await else {
            panic!("an already spent budget accepted a ready frame");
        };
        assert!(pl_model_wire::provider_error::is_timeout_failure(
            failure.provider_failure_ref().unwrap()
        ));
        assert!(
            stream.next().await.unwrap().is_ok(),
            "expired read must not consume a frame"
        );
    }
}
