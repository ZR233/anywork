//! The listener owns the task. Dropping a test handle must also stop pending streams.
use anyhow::{Context, Result};
use axum::Router;
use std::net::{Ipv4Addr, SocketAddr};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(crate) struct LoopbackServer {
    address: SocketAddr,
    stopping: CancellationToken,
    upgrades: TaskTracker,
    listener: JoinHandle<std::io::Result<()>>,
}

impl LoopbackServer {
    pub(crate) async fn bind(
        router: Router,
        port: Option<u16>,
        stopping: CancellationToken,
    ) -> Result<Self> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or(0)))
            .await
            .context("binding fixture loopback listener")?;
        let address = socket.local_addr()?;
        // Axum spawns upgrade callbacks outside the HTTP listener. Track them
        // from handshake acceptance so shutdown cannot race a pending callback.
        let upgrades = TaskTracker::new();
        let router = router.layer(axum::Extension(upgrades.clone())).layer(
            axum::middleware::from_fn_with_state(stopping.clone(), until_shutdown),
        );
        let cancelled = stopping.clone().cancelled_owned();
        let listener = tokio::spawn(async move {
            axum::serve(socket, router)
                .with_graceful_shutdown(cancelled)
                .await
        });
        Ok(Self {
            address,
            stopping,
            listener,
            upgrades,
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub async fn shutdown(mut self) -> Result<()> {
        self.stopping.cancel();
        (&mut self.listener)
            .await
            .context("fixture listener task failed")??;
        self.upgrades.close();
        self.upgrades.wait().await;
        Ok(())
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.stopping.cancel();
        self.listener.abort();
    }
}

// Graceful shutdown otherwise waits forever for a client that never finishes its upload.
async fn until_shutdown(
    axum::extract::State(stopping): axum::extract::State<CancellationToken>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    tokio::select! {
        response = next.run(request) => response,
        () = stopping.cancelled() => axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
