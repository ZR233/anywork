//! A single desktop speech action. The scope cancels and joins any in-flight
//! request before runtime shutdown; audio never becomes a conversation resource.

use flutter_rust_bridge::frb;
use pl_lifecycle::{Managed, ManagedResource};
use pl_studio_runtime::StudioRuntime;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::api::studio::{
    bridge_runtime::active_bridge,
    subscription::error::{close_error, open_error},
    types::BridgeError,
};
use crate::frb_generated::StreamSink;

#[frb(opaque)]
pub struct BridgeSpeechRequest {
    managed: Managed<SpeechRequest>,
}

struct SpeechRequest {
    cancel: CancellationToken,
    // Taking the runtime consumes admission. The guard spans the network call
    // so close can join it without creating a second owner or detached task.
    admission: Mutex<Option<StudioRuntime>>,
}

pub struct BridgeSpeechChunk {
    pub pcm: Vec<u8>,
    pub error: Option<BridgeError>,
}

pub async fn open_speech_request() -> Result<BridgeSpeechRequest, BridgeError> {
    let bridge = active_bridge().await?;
    let studio = bridge.studio.clone();
    let managed = bridge
        .observation_scope
        .handle()
        .open("speech", move |cancel| async move {
            Ok(SpeechRequest {
                cancel,
                admission: Mutex::new(Some(studio)),
            })
        })
        .await
        .map_err(open_error)?;
    Ok(BridgeSpeechRequest { managed })
}

impl BridgeSpeechRequest {
    pub async fn transcribe(
        &self,
        account_id: String,
        pcm: Vec<u8>,
    ) -> Result<String, BridgeError> {
        let request = self.managed.get();
        let mut admission = request.admission.lock().await;
        let studio = admission.take().ok_or_else(BridgeError::runtime_stopped)?;
        Ok(studio
            .transcribe_speech(account_id, pcm, request.cancel.clone())
            .await?)
    }

    pub async fn synthesize(
        &self,
        account_id: String,
        text: String,
        sink: StreamSink<BridgeSpeechChunk>,
    ) {
        let request = self.managed.get();
        let mut admission = request.admission.lock().await;
        let result = match admission.take() {
            Some(studio) => studio
                .synthesize_speech(account_id, text, request.cancel.clone(), |pcm| {
                    sink.add(BridgeSpeechChunk { pcm, error: None }).is_ok()
                })
                .await
                .map_err(BridgeError::from),
            None => Err(BridgeError::runtime_stopped()),
        };
        // FRB's stream invocation future is not awaited by Dart. Deliver a
        // typed terminal error on the same channel, including after partial PCM.
        if let Err(error) = result {
            let _ = sink.add(BridgeSpeechChunk {
                pcm: Vec::new(),
                error: Some(error),
            });
        }
    }

    pub async fn close(&self) -> Result<(), BridgeError> {
        self.managed.close().await.map_err(close_error)
    }
}

impl ManagedResource for SpeechRequest {
    type Error = BridgeError;

    fn request_close(&self) {
        self.cancel.cancel();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        self.request_close();
        self.admission.lock().await.take();
        Ok(())
    }
}
