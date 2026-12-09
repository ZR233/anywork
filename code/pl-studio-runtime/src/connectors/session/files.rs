//! Deliver only files selected by a committed display call.
use any_agent::context::ResourceReader;
use anyhow::{Result, ensure};
use pl_tool::file_display::FileDisplayResult;
use tokio_util::sync::CancellationToken;

use crate::channel_output::{ChannelDeliveryResult, ChannelOutputBinding, FileDelivery};
use crate::studio::storage::thread_writer::FileDisplayFact;
use pl_studio_storage::resource_store::FileResourceStore;

pub(crate) async fn deliver(
    binding: &ChannelOutputBinding,
    resources: &FileResourceStore,
    fact: FileDisplayFact,
    operation: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut failed = false;
    let files = fact.receipt.files;
    if let Some(caption) = fact.receipt.caption
        && files
            .iter()
            .any(|file| matches!(file, FileDisplayResult::Ready { .. }))
    {
        let result = binding
            .send_caption(&format!("{operation}:caption"), &caption, cancel)
            .await;
        failed |= !matches!(result, ChannelDeliveryResult::Confirmed { .. });
    }
    for (index, file) in files.into_iter().enumerate() {
        ensure!(!cancel.is_cancelled(), "connector file delivery cancelled");
        let FileDisplayResult::Ready {
            resource,
            filename,
            modality,
            ..
        } = file
        else {
            failed |= !matches!(file, FileDisplayResult::NetworkImage { .. });
            continue;
        };
        let result = async {
            let bytes = resources.read(resource.clone(), cancel.clone()).await?;
            Ok::<_, any_agent::context::ResourceReadError>(
                binding
                    .send_file(
                        &format!("{operation}:{index}"),
                        &FileDelivery {
                            resource,
                            filename,
                            modality,
                        },
                        bytes.to_vec(),
                        cancel,
                    )
                    .await,
            )
        }
        .await;
        failed |= !matches!(result, Ok(ChannelDeliveryResult::Confirmed { .. }));
    }
    ensure!(!failed, "not all selected files were delivered");
    Ok(())
}
