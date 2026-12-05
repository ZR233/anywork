//! Anywork binding and historical receipts for the independent workspace image reader.
use super::ViewImageInput;
use crate::{
    media::{DomainMediaHost, ToolMediaHost, image_limits},
    workspace_file::{WorkspaceFileBackend, read_regular_file},
};
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, ToolError},
};
use pl_agent_tool::typed::TypedTool;
use std::sync::Arc;

pub const VIEW_IMAGE_RECEIPT_FORMAT: &str = "pl.tool.image";
pub const VIEW_IMAGE_RECEIPT_VERSION: u32 = 1;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewImageReceipt {
    pub path: String,
    pub original: any_agent::context::ResourceReference,
    pub model_width: u32,
    pub model_height: u32,
}

pub fn saved_view_image_receipt(
    details: Option<&serde_json::Value>,
) -> Result<Option<ViewImageReceipt>, ToolError> {
    let Some(value) = details.and_then(|details| details.get("viewImage")) else {
        return Ok(None);
    };
    let receipt: ViewImageReceipt =
        serde_json::from_value(value.clone()).map_err(ToolError::new)?;
    receipt.original.validate().map_err(ToolError::new)?;
    if receipt.model_width == 0 || receipt.model_height == 0 {
        return Err(ToolError::new(std::io::Error::other(
            "view_image receipt records a zero model dimension",
        )));
    }
    Ok(Some(receipt))
}

struct AuthorizedImageReader<B>(Arc<B>);
impl<B: WorkspaceFileBackend + 'static> pl_tool_media::view_image::ImageReader
    for AuthorizedImageReader<B>
{
    type Error = ToolError;

    async fn read(&self, path: String, max_bytes: usize) -> Result<Arc<[u8]>, ToolError> {
        read_regular_file(self.0.as_ref(), path, max_bytes)
            .await
            .map(Into::into)
            .map_err(ToolError::new)
    }
}

pub async fn prepare_workspace_image(
    backend: Arc<impl WorkspaceFileBackend + 'static>,
    input: ViewImageInput,
    limits: pl_tool_media_support::ImageOutputLimits,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<pl_tool_media_support::NormalizedToolImage, ToolError> {
    pl_tool_media::view_image::prepare_workspace_image(
        &AuthorizedImageReader(backend),
        input.path,
        pl_tool_media_support::ImageContext {
            limits: Some(limits),
            cancellation,
        },
    )
    .await
    .map(|image| image.normalized)
    .map_err(|error| ToolError::from_boxed(error.source))
}

#[derive(Debug)]
pub struct ThreadViewImageTool<B, H> {
    backend: Arc<B>,
    media: Arc<H>,
}

impl<B: WorkspaceFileBackend + 'static, H: ToolMediaHost> ThreadViewImageTool<B, H> {
    pub fn new(backend: Arc<B>, media: Arc<H>) -> Self {
        Self { backend, media }
    }
}

impl<B: WorkspaceFileBackend + 'static, H: ToolMediaHost> TypedTool for ThreadViewImageTool<B, H> {
    const NAME: &'static str = pl_tool_media::view_image::NAME;
    const DESCRIPTION: &'static str = pl_tool_media::view_image::DESCRIPTION;
    type Args = ViewImageInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(
        &self,
        input: Self::Args,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let limits = image_limits(context.model_projection.as_ref())?;
        let reader = AuthorizedImageReader(match self.backend.for_grant(&context.grant) {
            Some(backend) => Arc::new(backend),
            None => self.backend.clone(),
        });
        let tool = pl_tool_media::view_image::ViewImage::new(Arc::new(DomainMediaHost(
            self.media.clone(),
        )));
        let output = tool
            .execute(
                input,
                pl_tool_media::view_image::Context {
                    reader,
                    image: pl_tool_media_support::ImageContext {
                        limits,
                        cancellation: context.cancellation,
                    },
                },
            )
            .await
            .map_err(|error| ToolError::from_boxed(error.source))?;
        let receipt = ViewImageReceipt {
            path: output.path,
            original: output.retained.reference,
            model_width: output.model_width,
            model_height: output.model_height,
        };
        let data = serde_json::json!({
            "resource": receipt.original,
            "modelWidth": receipt.model_width,
            "modelHeight": receipt.model_height,
        });
        let details = serde_json::to_value(receipt).map_err(ToolError::new)?;
        Ok(ToolOutput::from_data(data, output.retained.projection)
            .with_details(serde_json::json!({"viewImage": details})))
    }
}

pub fn thread_view_image_tool_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        pl_tool_media::view_image::NAME,
        pl_tool_media::view_image::DESCRIPTION,
        pl_agent_tool::typed::input_schema_for::<ViewImageInput>(),
    )
    .expect("static tool definition")
    .with_output_schema(serde_json::json!({"type":"object","properties": {
        "resource":crate::media::resource_reference_schema(),
        "modelWidth":{"type":"integer","minimum":1},"modelHeight":{"type":"integer","minimum":1}
    },"required":["resource","modelWidth","modelHeight"],"additionalProperties":false}))
    .expect("static view image schema")
}
