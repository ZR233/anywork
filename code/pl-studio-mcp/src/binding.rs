//! Prepared host bindings retain the original invocation and its retryable close receipt.
use crate::{HostTool, ToolProjection};
use futures::future::BoxFuture;
use std::{collections::BTreeMap, sync::Arc};

type Close<E> = dyn Fn() -> BoxFuture<'static, Result<(), E>> + Send + Sync;

/// The declaration and codec are the same prepared projection. `D` is the product call policy,
/// and the supplied invocation and close effects still use the one actual Tool instance.
pub struct HostBinding<I: ?Sized, D, E> {
    projection: ToolProjection,
    disposition: D,
    invoke: Arc<I>,
    close: Box<Close<E>>,
    closed: tokio::sync::Mutex<bool>,
}

impl<I: ?Sized, D, E> HostBinding<I, D, E> {
    pub fn declaration(&self) -> &HostTool {
        self.projection.declaration()
    }

    pub fn projection(&self) -> &ToolProjection {
        &self.projection
    }

    pub fn disposition(&self) -> &D {
        &self.disposition
    }

    pub fn invocation(&self) -> &I {
        &self.invoke
    }

    pub async fn close(&self) -> Result<(), E> {
        let mut closed = self.closed.lock().await;
        if !*closed {
            (self.close)().await?;
            *closed = true;
        }
        Ok(())
    }
}

/// Install the very same effect used during preparation. The caller validated the tool ID
/// in the frozen catalog before choosing its concrete policy and effect endpoints.
pub fn insert_binding<I: ?Sized, D, E>(
    tools: &mut BTreeMap<String, HostBinding<I, D, E>>,
    projection: ToolProjection,
    disposition: D,
    invoke: Arc<I>,
    close: Box<dyn Fn() -> BoxFuture<'static, Result<(), E>> + Send + Sync>,
) {
    let id = projection.declaration().tool_id.clone();
    let binding = HostBinding {
        projection,
        disposition,
        invoke,
        close,
        closed: tokio::sync::Mutex::new(false),
    };
    assert!(
        tools.insert(id, binding).is_none(),
        "prepared Host MCP identity changed"
    );
}
