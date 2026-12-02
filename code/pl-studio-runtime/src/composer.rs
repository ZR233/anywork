//! Channel-independent attachment planning and submission.

use std::future::Future;

use anyhow::Result;
use pl_model::attachment_delivery::{BoundMethods, FileFacts, prepare_batch};

/// A submission owns its prepared parts until the channel accepts them. Channels
/// must revalidate their target before publishing a receipt or an external effect.
pub trait ComposerChannel: Send + Sync {
    type Io: Sync;
    type Part: Send;
    type Receipt: Send;

    fn methods(
        &self,
        io: &Self::Io,
        files: &[FileFacts],
    ) -> Result<BoundMethods<Self::Io, Self::Part>>;

    fn commit(
        &self,
        io: &Self::Io,
        parts: Vec<Self::Part>,
    ) -> impl Future<Output = Result<Self::Receipt>> + Send;
}

/// Prepares ordered attachment parts and invokes the channel's single publication step.
pub async fn submit<C: ComposerChannel>(
    channel: &C,
    io: &C::Io,
    files: &[FileFacts],
) -> Result<C::Receipt> {
    let methods = channel.methods(io, files)?;
    let parts = prepare_batch(io, files, &methods).await?;
    channel.commit(io, parts).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::attachment_delivery::{Cause, FileMethod, Method, MethodFailure, Phase, Quote};
    use pl_model::completion::AttachmentModality;

    struct LinkOnly;
    struct Link;

    impl FileMethod<Vec<String>, String> for Link {
        fn id(&self) -> &'static str {
            "test-link"
        }

        fn cost_keys(&self) -> &[&'static str] {
            &[]
        }

        fn is_location(&self) -> bool {
            true
        }

        fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
            Ok(
                (file.may_disclose_location && file.has_readable_location).then_some(Quote {
                    preference: 0,
                    costs: vec![],
                    compatible: vec![],
                }),
            )
        }

        async fn prepare(
            &self,
            io: &Vec<String>,
            file: &FileFacts,
        ) -> Result<String, MethodFailure> {
            Ok(io[file.slot].clone())
        }
    }

    impl ComposerChannel for LinkOnly {
        type Io = Vec<String>;
        type Part = String;
        type Receipt = String;

        fn methods(
            &self,
            _: &Self::Io,
            _: &[FileFacts],
        ) -> Result<BoundMethods<Self::Io, Self::Part>> {
            BoundMethods::new(vec![Method::new(Link)], vec![]).map_err(anyhow::Error::from_boxed)
        }

        async fn commit(&self, _: &Self::Io, parts: Vec<String>) -> Result<String> {
            Ok(parts.join("\n"))
        }
    }

    #[tokio::test]
    async fn registered_link_only_channel_submits_an_ordered_batch() -> Result<()> {
        let files = [1, 0].map(|slot| FileFacts {
            slot,
            source_id: "same-origin".into(),
            phase: Phase::FirstSend,
            modality: AttachmentModality::File,
            media_type: None,
            bytes: None,
            dimensions: None,
            has_safe_url: false,
            may_disclose_location: true,
            has_readable_location: true,
        });
        let io = vec!["workspace:/first".into(), "workspace:/second".into()];
        assert_eq!(
            submit(&LinkOnly, &io, &files).await?,
            "workspace:/first\nworkspace:/second"
        );
        Ok(())
    }
}
