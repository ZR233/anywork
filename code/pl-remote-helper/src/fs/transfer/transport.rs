use super::*;
use crate::{
    remote::{RemoteConnection, SpawnGuard},
    stream,
};
use bytes::Bytes;
use std::sync::{Arc, Mutex};

pub(crate) async fn upload<R: AsyncRead + Unpin + Send>(
    connection: &RemoteConnection,
    request: WriteChunk,
    mut input: R,
) -> Result<TransferStatus> {
    let _quota = connection.transfer_quota().await?;
    let permit = connection.permit(1, false).await?;
    let (response, send) = connection
        .open("POST", "/fs/transfer/write-chunk", false)
        .await?;
    let send = Arc::new(Mutex::new(send));
    let mut guard = SpawnGuard::new(send.clone(), permit);
    let descriptor = stream::encode_descriptor(&request)?;
    let upload = async {
        stream::send_shared(&send, descriptor.into(), false, &connection.closing).await?;
        loop {
            let mut bytes = vec![0; stream::WINDOW as usize];
            let length = input.read(&mut bytes).await?;
            if length == 0 {
                break;
            }
            bytes.truncate(length);
            stream::send_shared(&send, bytes.into(), false, &connection.closing).await?;
        }
        stream::send_shared(&send, Bytes::new(), true, &connection.closing).await?;
        Ok::<_, TransferError>(())
    };
    let receive = async {
        let response = response
            .await
            .map_err(|e| TransferError::Transport(e.to_string()))?;
        let bytes = stream::collect(response.into_body(), stream::DESCRIPTOR_LIMIT).await?;
        serde_json::from_slice::<Result<TransferStatus>>(&bytes)
            .map_err(|e| TransferError::Transport(e.to_string()))?
    };
    let (_, status) = tokio::try_join!(upload, receive)?;
    guard.disarm();
    Ok(status)
}

pub(super) async fn read_range(fs: &FileSystem, request: ReadRange) -> Result<RangeReader> {
    match &fs.executor.inner.backend {
        ExecutorBackend::Remote(connection) => {
            let mut body = connection.reader("/fs/read-range", &request).await?;
            let version = stream::read_descriptor::<_, Result<FileVersion>>(&mut body).await??;
            Ok(RangeReader {
                version,
                reader: FileReader {
                    io: Box::pin(body),
                    _executor: fs.executor.clone(),
                    cancel: None,
                    finished: false,
                },
            })
        }
        ExecutorBackend::Local => {
            let permit = tokio::select! {
                _ = fs.executor.inner.closing.cancelled() => return Err(TransferError::Cancelled),
                permit = fs.executor.inner.transfer_slots.clone().acquire_owned() => permit.map_err(|e| TransferError::Transport(e.to_string()))?,
            };
            let stop = fs.executor.inner.closing.child_token();
            let guard = stop.clone().drop_guard();
            let cancel = stop.clone();
            let (ready, prepared) = tokio::sync::oneshot::channel();
            let (send, receive) = tokio::sync::mpsc::channel(1);
            fs.executor.inner.tasks.spawn(async move {
                let _permit = permit;
                let length = request.length;
                let result = tokio::task::spawn_blocking(move || -> Result<_> {
                        let (parent, name) = Directory::source_parent(&request.path)?;
                        let mut file = parent.open_file(&name, false, false)?;
                        let version = FileVersion::of(&file)?;
                        if request
                            .expected_version
                            .as_ref()
                            .is_some_and(|expected| expected != &version)
                        {
                            return Err(TransferError::SourceChanged);
                        }
                        if request.checked_end()? > version.size {
                            return Err(invalid("range exceeds source").into());
                        }
                        file.seek(SeekFrom::Start(request.offset))?;
                        let probe = file.try_clone()?;
                        Ok((file, probe, version))
                }).await.map_err(|e| TransferError::Transport(e.to_string())).and_then(|r| r);
                    let (file, probe, version) = match result {
                        Ok(value) => value,
                        Err(error) => {
                            let _ = ready.send(Err(error));
                            return;
                        }
                    };
                    if ready.send(Ok(version.clone())).is_err() {
                        return;
                    }
                    let mut file = tokio::fs::File::from_std(file);
                    let outcome = async {
                        let mut left = length;
                        while left > 0 {
                            let permit = tokio::select! {
                                _ = stop.cancelled() => return Ok::<_, TransferError>(()),
                                permit = send.reserve() => match permit { Ok(permit) => permit, Err(_) => return Ok(()) },
                            };
                            let mut buffer = vec![0; left.min(64 * 1024) as usize];
                            // This registered owner joins each OS read; cancellation
                            // is observed between reads and at channel admission.
                            file.read_exact(&mut buffer).await?;
                            if stop.is_cancelled() { return Ok(()); }
                            left -= buffer.len() as u64;
                            permit.send(Ok::<_, io::Error>(Bytes::from(buffer)));
                        }
                        let current = tokio::task::spawn_blocking(move || FileVersion::of(&probe)).await
                            .map_err(|e| TransferError::Transport(e.to_string()))??;
                        if current != version {
                            return Err(TransferError::SourceChanged);
                        }
                        Ok(())
                    }.await;
                    if let Err(error) = outcome {
                        tokio::select! {
                            _ = stop.cancelled() => (),
                            _ = send.send(Err(io::Error::other(error))) => (),
                        }
                    }
            });
            let version = prepared
                .await
                .map_err(|e| TransferError::Transport(e.to_string()))??;
            let stream = futures::stream::unfold(receive, |mut receiver| async move {
                receiver.recv().await.map(|item| (item, receiver))
            });
            guard.disarm();
            Ok(RangeReader {
                version,
                reader: FileReader {
                    io: Box::pin(tokio_util::io::StreamReader::new(Box::pin(stream))),
                    _executor: fs.executor.clone(),
                    cancel: Some(cancel),
                    finished: false,
                },
            })
        }
    }
}

pub(crate) async fn serve(
    path: String,
    input: h2::RecvStream,
    response: h2::server::SendResponse<Bytes>,
    executor: crate::Executor,
    closing: CancellationToken,
) {
    let response = Arc::new(Mutex::new(response));
    let (mut reader, _) = stream::receive(
        input,
        stream::ResetOwner::Response(response.clone()),
        &executor.inner.tasks,
        closing.clone(),
        None,
    );
    let operation = async {
        if path == "/fs/read-range" {
            let mut bytes = Vec::new();
            (&mut reader)
                .take(stream::DESCRIPTOR_LIMIT as u64 + 1)
                .read_to_end(&mut bytes)
                .await?;
            if bytes.len() > stream::DESCRIPTOR_LIMIT {
                return Err(invalid("range descriptor too large").into());
            }
            let request = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            let range = executor.fs().read_range(request).await?;
            return Ok::<_, TransferError>(Some(range));
        }
        let request = stream::read_descriptor::<_, WriteChunk>(&mut reader).await?;
        let status = executor.fs().transfer_write_chunk(request, reader).await;
        let bytes = serde_json::to_vec(&status).map_err(io::Error::other)?;
        reply_shared(&response, bytes, &closing).await?;
        Ok(None)
    };
    let result = tokio::select! {
        result = operation => result,
        _ = closing.cancelled() => return,
        _ = futures::future::poll_fn(|cx| response.lock().unwrap_or_else(std::sync::PoisonError::into_inner).poll_reset(cx)) => return,
    };
    match result {
        Ok(Some(mut range)) => {
            let output = response
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_response(http::Response::new(()), false);
            let Ok(mut output) = output else {
                return;
            };
            let result = async {
                let descriptor =
                    stream::encode_descriptor(&Ok::<_, TransferError>(&range.version))?;
                stream::send(&mut output, descriptor.into(), false, &closing).await?;
                let mut buffer = vec![0; stream::WINDOW as usize];
                loop {
                    let length = range.reader.read(&mut buffer).await?;
                    if length == 0 {
                        break;
                    }
                    stream::send(
                        &mut output,
                        Bytes::copy_from_slice(&buffer[..length]),
                        false,
                        &closing,
                    )
                    .await?;
                }
                stream::send(&mut output, Bytes::new(), true, &closing).await
            }
            .await;
            if result.is_err() {
                output.send_reset(h2::Reason::INTERNAL_ERROR);
            }
        }
        Ok(None) => (),
        Err(error) => {
            if path == "/fs/read-range" {
                if let Ok(bytes) = stream::encode_descriptor(&Err::<FileVersion, _>(error)) {
                    let _ = reply_shared(&response, bytes, &closing).await;
                }
                return;
            }
            // Reader setup errors use the ordinary typed execution failure shape.
            let failure = crate::wire::Failure::InvalidInput(error.to_string());
            let head = http::Response::builder()
                .status(400)
                .body(())
                .expect("fixed response");
            let output = response
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_response(head, false);
            if let Ok(mut output) = output {
                let _ = stream::send(
                    &mut output,
                    serde_json::to_vec(&failure)
                        .expect("failure serializes")
                        .into(),
                    true,
                    &closing,
                )
                .await;
            }
        }
    }
}

async fn reply_shared(
    response: &Arc<Mutex<h2::server::SendResponse<Bytes>>>,
    bytes: Vec<u8>,
    closing: &CancellationToken,
) -> Result<()> {
    let output = response
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .send_response(http::Response::new(()), false)
        .map_err(io::Error::other)?;
    let mut output = output;
    stream::send(&mut output, bytes.into(), true, closing).await?;
    Ok(())
}

pub(crate) async fn control(
    path: &str,
    bytes: &[u8],
    executor: &crate::Executor,
) -> std::result::Result<Vec<u8>, ExecutionError> {
    async fn execute<S: serde::de::DeserializeOwned, T: Serialize>(
        bytes: &[u8],
        fs: &FileSystem,
        action: impl AsyncFnOnce(&FileSystem, S) -> Result<T>,
    ) -> std::result::Result<Vec<u8>, ExecutionError> {
        let request = serde_json::from_slice(bytes)
            .map_err(|e| ExecutionError::InvalidInput(e.to_string()))?;
        serde_json::to_vec(&action(fs, request).await)
            .map_err(|e| ExecutionError::Protocol(e.to_string()))
    }
    let fs = executor.fs();
    match path {
        "/fs/transfer/begin" => execute(bytes, &fs, FileSystem::transfer_begin).await,
        "/fs/transfer/status" => execute(bytes, &fs, FileSystem::transfer_status).await,
        "/fs/transfer/commit" => execute(bytes, &fs, FileSystem::transfer_commit).await,
        "/fs/transfer/abort" => execute(bytes, &fs, FileSystem::transfer_abort).await,
        _ => Err(ExecutionError::InvalidInput(
            "unknown transfer operation".into(),
        )),
    }
}
