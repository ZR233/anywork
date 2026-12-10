//! Drive and publish one Native turn over a source-selected platform conversation.
use any_agent::{
    context::ContextContent,
    thread::{LoopEventSubscription, ModelStepLimit, RuntimeFact, RuntimeModel},
};
use anyhow::Result;
use std::{future::Future, num::NonZeroU32};
use tokio_util::sync::CancellationToken;

use crate::{
    conversation_reply::observe_turn,
    display_delivery::deliver_displayed_files,
    port::{PlatformConversation, ReplyStream},
};
use pl_studio_storage::resource_store::FileResourceStore;
use pl_tool::file_display::FileDisplayReceipt;

pub struct NativeTurn<T> {
    pub input_id: String,
    pub content: Vec<ContextContent>,
    pub model: RuntimeModel,
    pub tools: T,
    pub facts: Vec<RuntimeFact>,
}

/// The existing Native actor and its persistence driver, owned by the host for this lane.
pub trait NativeConversation: Send {
    type Tools: Send;
    fn configure(
        &mut self,
        model: RuntimeModel,
        tools: Self::Tools,
        facts: Vec<RuntimeFact>,
    ) -> impl Future<Output = Result<()>> + Send;
    fn subscribe(&self) -> LoopEventSubscription;
    fn run(
        &mut self,
        input_id: String,
        content: Vec<ContextContent>,
        steps: ModelStepLimit,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<Option<String>>> + Send;
    fn flush_turn(&mut self) -> impl Future<Output = Result<()>> + Send;
}

pub async fn execute<N: NativeConversation>(
    session: &mut N,
    platform: &impl PlatformConversation,
    resources: &FileResourceStore,
    turn: NativeTurn<N::Tools>,
    cancel: &CancellationToken,
    mut take_displayed: impl FnMut() -> Option<(String, FileDisplayReceipt)> + Send,
) -> Result<()> {
    let mut reply = platform.begin_reply().await?;
    let file_binding = platform.file_output();
    while take_displayed().is_some() {}
    let NativeTurn {
        input_id,
        content,
        model,
        tools,
        facts,
    } = turn;
    let output = async {
        session.configure(model, tools, facts).await?;
        let previews = session.subscribe();
        observe_turn(
            session.run(
                input_id.clone(),
                content,
                ModelStepLimit::Limited(NonZeroU32::new(32).expect("positive turn limit")),
                cancel.clone(),
            ),
            previews,
            &mut reply,
        )
        .await
    }
    .await;
    let flushed = session.flush_turn().await;
    let result = async {
        flushed?;
        let Some(mut text) = output? else {
            return Ok(());
        };
        let mut file_failed = false;
        while let Some((call_id, receipt)) = take_displayed() {
            let operation = format!(
                "{input_id}:file:{}",
                any_agent::context::content_hash(call_id.as_bytes())
            );
            if let Err(error) =
                deliver_displayed_files(&file_binding, resources, receipt, &operation, cancel).await
            {
                tracing::warn!(%error, "connector file delivery failed");
                file_failed = true;
            }
        }
        if file_failed {
            text.push_str("\n\n部分附件发送失败。");
        }
        reply.finish(&text).await
    }
    .await;
    if result.is_err() {
        let _ = reply.fail().await;
    }
    result
}
