//! Archive only a target-confirmed prefix. Unknown output cannot be recovered by replay.
use super::{ExecFailure, FrozenCommandOutputArchive};
use crate::command::{CommandCaptureStream, CommandOutputSnapshot};
use any_agent::{
    context::ResourceReference, thread::cold::ProcessCaptureStream, tool::opaque::ToolError,
};

pub(super) fn process_capture_stream(stream: CommandCaptureStream) -> ProcessCaptureStream {
    match stream {
        CommandCaptureStream::Stdout => ProcessCaptureStream::Stdout,
        CommandCaptureStream::Stderr => ProcessCaptureStream::Stderr,
    }
}

pub(super) async fn retain(
    archive: &dyn FrozenCommandOutputArchive,
    thread_id: &str,
    snapshot: &CommandOutputSnapshot,
    stream: CommandCaptureStream,
) -> Result<ResourceReference, ToolError> {
    let expected = snapshot.confirmed_bytes(stream).ok_or_else(|| {
        ToolError::new(ExecFailure::Process(
            "capture length is unknown; output was not archived".into(),
        ))
    })?;
    let reference = archive.retain_capture(thread_id, snapshot, stream).await?;
    reference.validate().map_err(ToolError::new)?;
    if reference.byte_len() != expected {
        use any_agent::thread::cold::{ColdStoreError, OutputStorageFault, StorageFaultKind};
        return Err(ToolError::new(OutputStorageFault::new(
            StorageFaultKind::BlobFailed,
            std::sync::Arc::new(ColdStoreError {
                source: Box::new(std::io::Error::other(format!(
                    "{stream:?} archive contains {} bytes, expected {expected}",
                    reference.byte_len()
                ))),
            }),
        )));
    }
    Ok(reference)
}
