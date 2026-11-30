//! Authorized inbound resource download and handoff to the existing attachment admission.
use super::BotRuntime;
use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::connectors::types::InboundAttachment;
use crate::studio::StudioRuntime;
use sha2::{Digest, Sha256};

impl BotRuntime {
    pub(crate) async fn prepare_inbound_attachments(
        &self,
        runtime: &StudioRuntime,
        bot_id: &str,
        thread_id: &str,
        message_id: &str,
        attachments: &[InboundAttachment],
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<String>, FeishuError> {
        let sources = self
            .download_inbound_files(bot_id, thread_id, message_id, attachments, cancel)
            .await?
            .into_iter()
            .map(|path| crate::StudioAttachmentDraftSource::LocalFile {
                path: path.to_string_lossy().into_owned(),
            })
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        let drafts = runtime
            .prepare_bot_attachment_drafts(thread_id, sources, cancel)
            .await
            .map_err(|error| media_error(error.to_string()))?;
        Ok(drafts
            .drafts
            .into_iter()
            .map(|draft| draft.draft_id)
            .collect())
    }
    pub(super) async fn download_inbound_files(
        &self,
        bot_id: &str,
        thread_id: &str,
        message_id: &str,
        attachments: &[InboundAttachment],
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<std::path::PathBuf>, FeishuError> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }
        // These waits have no file side effects. After download starts, retain
        // its future until every started filesystem operation has completed.
        let token = tokio::select! {
            _ = cancel.cancelled() => return Err(media_error("附件下载已取消")),
            token = async {
                let managed = self.managed(bot_id).await?;
                let config = managed.config.lock().await.clone();
                self.token(&managed, &config).await
            } => token?,
        };
        let uploads = self
            .inner
            .paths
            .bot_dir(bot_id)
            .join("workspace")
            .join(pl_tool::workspace::SessionFiles::new(thread_id).uploads())
            .join(hex::encode(Sha256::digest(message_id.as_bytes())));
        let mut sources = Vec::new();
        for attachment in attachments {
            if cancel.is_cancelled() {
                return Err(media_error("附件下载已取消"));
            }
            let (kind, filename) = match attachment {
                InboundAttachment::Image { .. } => ("image", "image.png".to_owned()),
                InboundAttachment::File { filename, .. } => {
                    let name = std::path::Path::new(filename)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.is_empty() && *name != "." && *name != "..")
                        .ok_or_else(|| media_error("消息附件缺少有效文件名"))?;
                    let safe: String = name
                        .chars()
                        .map(|ch| {
                            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                                '_'
                            } else {
                                ch
                            }
                        })
                        .collect();
                    ("file", format!("file-{safe}"))
                }
            };
            let path = uploads
                .join(hex::encode(Sha256::digest(attachment.key().as_bytes())))
                .join(filename);
            if !path.is_file() {
                self.inner
                    .http
                    .download_message_resource(
                        &token,
                        message_id,
                        attachment.key(),
                        kind,
                        &path,
                        cancel,
                    )
                    .await?;
            }
            sources.push(path);
        }
        Ok(sources)
    }
}

fn media_error(message: impl Into<String>) -> FeishuError {
    FeishuError::new(FeishuErrorKind::Rejected, message, false, None)
}

#[cfg(test)]
mod tests;
