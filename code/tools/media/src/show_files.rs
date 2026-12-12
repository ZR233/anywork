//! Ordered file display without product history, resources, or model context.
use pl_agent_tool::typed::TypedTool;
use pl_tool_media_support::{CancellationToken, Media, MediaHost, MediaKind};
use std::{error::Error, fmt, future::Future, marker::PhantomData, sync::Arc};

#[cfg(test)]
mod tests;

pub const NAME: &str = "show_files";
pub const DESCRIPTION: &str = "Present files, attachments or images as interactive cards for the user.\n\nBatch related deliverables in one call. Local files and remote image/Markdown previews retain exact original bytes; other remote files are deferred until download. Partial failures are reported in order. This does not read file contents into model context or require image input support. Use view_image to inspect an image yourself.";

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Input {
    /// Files, archived attachments and HTTPS images in display order.
    pub files: Vec<Source>,
    /// Optional caption, trimmed and limited to 240 characters.
    pub caption: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Source {
    Workspace { path: String },
    Attachment { attachment_id: String },
    NetworkImage { url: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Modality {
    Image,
    Video,
    File,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Origin {
    Local {
        path: String,
    },
    Remote {
        #[serde(skip_serializing_if = "Option::is_none")]
        document: Option<String>,
    },
    Archive,
}

#[derive(Debug, serde::Serialize)]
pub struct File<R> {
    pub resource: R,
    pub filename: String,
    pub modality: Modality,
    pub origin: Origin,
}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum FileResult<R, D> {
    Ready(File<R>),
    Deferred { filename: String, target: D },
    NetworkImage { filename: String, url: String },
    Failed { filename: String, message: String },
}

#[derive(Debug, serde::Serialize)]
pub struct Output<R, D> {
    pub caption: Option<String>,
    pub files: Vec<FileResult<R, D>>,
}

pub struct FileStat {
    pub is_file: bool,
    /// Verified project-relative locator, when available. Never a local system path.
    pub workspace_path: Option<String>,
}

/// A host-frozen, per-call capability. Each operation enforces the same grant.
/// Archived lookup proves membership and returns validated, already retained resources.
pub trait FileSource: Send + Sync + 'static {
    type Reference: Send + Sync + 'static;
    type Deferred: Send + Sync + serde::Serialize + 'static;
    type Error: Error + Send + Sync + 'static;

    fn stat(&self, path: &str) -> impl Future<Output = Result<FileStat, Self::Error>> + Send;
    /// Freezes an authorized remote file using metadata only, without reading its body.
    fn defer_file(
        &self,
        path: &str,
    ) -> impl Future<Output = Result<Self::Deferred, Self::Error>> + Send;
    /// Only a trusted physical backend may return a verified local absolute locator.
    fn local_file_path(
        &self,
        path: &str,
    ) -> impl Future<Output = Result<Option<String>, Self::Error>> + Send;
    /// Reads the whole regular file without a size ceiling or truncation; paths remain subject to the grant.
    fn read_bytes(&self, path: &str)
    -> impl Future<Output = Result<Arc<[u8]>, Self::Error>> + Send;
    fn archived_file(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<File<Self::Reference>, Self::Error>> + Send;
}

pub struct Context<S> {
    pub source: S,
    pub cancellation: CancellationToken,
}

/// Safe diagnostics do not expose a host's private error chain or Debug output.
pub struct DisplayError {
    message: String,
    original: Option<Box<dyn Error + Send + Sync>>,
}

impl DisplayError {
    fn invalid(message: &str) -> Self {
        Self {
            message: message.into(),
            original: None,
        }
    }

    fn caused(source: impl Error + Send + Sync + 'static) -> Self {
        Self {
            message: source.to_string(),
            original: Some(Box::new(source)),
        }
    }

    /// Trusted host recovery, not a public diagnostic/source-chain representation.
    pub fn into_original(self) -> Result<Box<dyn Error + Send + Sync>, Self> {
        match self.original {
            Some(source) => Ok(source),
            None => Err(self),
        }
    }
}

impl fmt::Display for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl fmt::Debug for DisplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DisplayError")
            .field("message", &self.message)
            .finish_non_exhaustive()
    }
}

impl Error for DisplayError {}

pub struct ShowFiles<S, H> {
    media: Arc<H>,
    source: PhantomData<fn() -> S>,
}

impl<S, H> ShowFiles<S, H> {
    pub fn new(media: Arc<H>) -> Self {
        Self {
            media,
            source: PhantomData,
        }
    }
}

impl<S: FileSource, H: MediaHost<Reference = S::Reference>> ShowFiles<S, H> {
    async fn workspace_file(
        &self,
        path: &str,
        context: &Context<S>,
    ) -> Result<FileResult<S::Reference, S::Deferred>, DisplayError> {
        let stat = context
            .source
            .stat(path)
            .await
            .map_err(DisplayError::caused)?;
        if !stat.is_file {
            return Err(DisplayError::invalid(
                "display source is not a regular file",
            ));
        }
        let name = filename(path);
        let origin = match context
            .source
            .local_file_path(path)
            .await
            .map_err(DisplayError::caused)?
        {
            Some(path) => Origin::Local { path },
            None => Origin::Remote {
                document: stat
                    .workspace_path
                    .filter(|_| matches!(extension(&name).as_str(), "md" | "markdown")),
            },
        };
        if matches!(origin, Origin::Remote { .. }) && !can_preview(&name) {
            let target = context
                .source
                .defer_file(path)
                .await
                .map_err(DisplayError::caused)?;
            return Ok(FileResult::Deferred {
                filename: name,
                target,
            });
        }
        // Freeze a verified local target instead of resolving the caller's symlink again.
        let read_path = match &origin {
            Origin::Local { path } => path.as_str(),
            _ => path,
        };
        let bytes = context
            .source
            .read_bytes(read_path)
            .await
            .map_err(DisplayError::caused)?;
        let classification_name = name.clone();
        let (bytes, media_type, modality) = tokio::task::spawn_blocking(move || {
            let image_expected = matches!(
                extension(&classification_name).as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp"
            );
            let image_format = image::guess_format(&bytes)
                .ok()
                .filter(|format| pl_tool_media_support::media_type(*format).is_some());
            let (media_type, modality) = if image_expected || image_format.is_some() {
                let format = image_format
                    .ok_or_else(|| DisplayError::invalid("unsupported image header"))?;
                image::ImageReader::with_format(std::io::Cursor::new(&bytes), format)
                    .decode()
                    .map_err(DisplayError::caused)?;
                let media_type = pl_tool_media_support::media_type(format)
                    .ok_or_else(|| DisplayError::invalid("unsupported image format"))?;
                (media_type.to_owned(), Modality::Image)
            } else {
                file_type(&classification_name)
            };
            Ok::<_, DisplayError>((bytes, media_type, modality))
        })
        .await
        .map_err(DisplayError::caused)??;
        if context.cancellation.is_cancelled() {
            return Err(DisplayError::invalid("file display cancelled"));
        }
        let retained = self
            .media
            .retain(Media {
                kind: if modality == Modality::Image {
                    MediaKind::Image
                } else {
                    MediaKind::Blob
                },
                bytes,
                media_type,
                model_image: None,
            })
            .await
            .map_err(DisplayError::caused)?;
        // A display is not model input: deliberately discard the host's model projection.
        Ok(FileResult::Ready(File {
            resource: retained.reference,
            filename: name,
            modality,
            origin,
        }))
    }
}

impl<S: FileSource, H: MediaHost<Reference = S::Reference>> TypedTool for ShowFiles<S, H> {
    const NAME: &'static str = NAME;
    const DESCRIPTION: &'static str = DESCRIPTION;
    type Args = Input;
    type Context = Context<S>;
    type Output = Output<S::Reference, S::Deferred>;
    type Error = DisplayError;

    async fn execute(
        &self,
        input: Input,
        context: Context<S>,
    ) -> Result<Self::Output, DisplayError> {
        let caption = input
            .caption
            .as_deref()
            .map(str::trim)
            .filter(|caption| !caption.is_empty())
            .map(str::to_owned);
        if input.files.is_empty() {
            return Err(DisplayError::invalid("files must not be empty"));
        }
        if caption
            .as_ref()
            .is_some_and(|caption| caption.chars().count() > 240)
        {
            return Err(DisplayError::invalid("caption exceeds 240 characters"));
        }
        if input.files.iter().any(|source| match source {
            Source::Workspace { path } => path.trim().is_empty(),
            Source::Attachment { attachment_id } => attachment_id.trim().is_empty(),
            Source::NetworkImage { .. } => false,
        }) {
            return Err(DisplayError::invalid("file selectors must not be empty"));
        }
        let mut files = Vec::with_capacity(input.files.len());
        for source in input.files {
            if context.cancellation.is_cancelled() {
                return Err(DisplayError::invalid("file display cancelled"));
            }
            let (name, result) = match source {
                Source::Workspace { path } => {
                    (filename(&path), self.workspace_file(&path, &context).await)
                }
                Source::Attachment { attachment_id } => (
                    attachment_id.chars().take(255).collect(),
                    context
                        .source
                        .archived_file(&attachment_id)
                        .await
                        .map(FileResult::Ready)
                        .map_err(DisplayError::caused),
                ),
                Source::NetworkImage { url } => (
                    "network-image".into(),
                    validate_network_image_url(&url).map(|()| {
                        let parsed = url::Url::parse(&url).expect("validated URL");
                        let name = parsed
                            .path_segments()
                            .and_then(|mut segments| segments.rfind(|s| !s.is_empty()))
                            .map(filename)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "network-image".into());
                        FileResult::NetworkImage {
                            filename: name,
                            url,
                        }
                    }),
                ),
            };
            files.push(match result {
                Ok(file) => file,
                Err(error) => FileResult::Failed {
                    filename: name,
                    message: error.to_string().chars().take(512).collect(),
                },
            });
        }
        Ok(Output { caption, files })
    }
}

/// Validates the original URL before the URL parser can normalize away controls.
pub fn validate_network_image_url(value: &str) -> Result<(), DisplayError> {
    if value.len() > 8192 || value.chars().any(char::is_control) {
        return Err(DisplayError::invalid(
            "invalid network image URL length or control character",
        ));
    }
    // The parser normalizes an empty userinfo away. Its own syntax callback also
    // reports that case, so credentials cannot disappear before validation.
    let credentials = std::cell::Cell::new(false);
    let on_violation = |violation| {
        if violation == url::SyntaxViolation::EmbeddedCredentials {
            credentials.set(true);
        }
    };
    let url = url::Url::options()
        .syntax_violation_callback(Some(&on_violation))
        .parse(value)
        .map_err(|_| DisplayError::invalid("invalid network image URL"))?;
    if url.scheme() != "https"
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || credentials.get()
    {
        return Err(DisplayError::invalid(
            "network image URL requires HTTPS, a host and no credentials",
        ));
    }
    Ok(())
}

fn can_preview(name: &str) -> bool {
    matches!(
        extension(name).as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "md" | "markdown"
    )
}

pub fn filename(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or("file")
        .to_owned()
}

fn extension(filename: &str) -> String {
    filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_type(filename: &str) -> (String, Modality) {
    let (mime, modality) = match extension(filename).as_str() {
        "pdf" => ("application/pdf", Modality::File),
        "txt" | "log" => ("text/plain", Modality::File),
        "md" | "markdown" => ("text/markdown", Modality::File),
        "json" => ("application/json", Modality::File),
        "csv" => ("text/csv", Modality::File),
        "mp4" => ("video/mp4", Modality::Video),
        "webm" => ("video/webm", Modality::Video),
        "mov" => ("video/quicktime", Modality::Video),
        _ => ("application/octet-stream", Modality::File),
    };
    (mime.into(), modality)
}
