//! 受管 Antigravity 大版本 `1` 注册表解析、升级、离线择优与后台版本检查单元测试。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use serde_json::json;
use sha2::Digest;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[cfg(any(target_os = "linux", windows))]
use super::prepare::{self, PrepareFailure};
#[cfg(any(target_os = "linux", windows))]
use super::seed_synthetic_install_version;
use super::source::{self, RegistryLookup, ReleaseTransport};
use crate::studio::runtime::acp_accounts::test_support::test_runtime;
use crate::{
    AcpInstallFailureCode, AcpInstallSnapshot, AcpInstallState, AcpInstallUpdateState, AcpProvider,
    CheckAcpInstallUpdateRequest, StartAcpInstallRequest, StudioProductBaselineState,
    StudioProductEventKind, StudioProductFrame, StudioProductTopic, StudioRuntime,
};

#[derive(Clone, Default)]
struct MockServerState {
    registry_body: Arc<Mutex<Vec<u8>>>,
    archives: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    registry_gate: Option<Arc<RegistryGate>>,
}

#[derive(Default)]
struct RegistryGate {
    entered: Notify,
    release: Notify,
}

async fn serve_registry(State(state): State<MockServerState>) -> impl IntoResponse {
    if let Some(gate) = &state.registry_gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
    let body = state.registry_body.lock().unwrap().clone();
    (StatusCode::OK, body)
}

async fn serve_archive(
    State(state): State<MockServerState>,
    AxumPath(name): AxumPath<String>,
) -> impl IntoResponse {
    let found = state.archives.lock().unwrap().get(&name).cloned();
    match found {
        Some(bytes) => (StatusCode::OK, bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Clone)]
struct LoopbackTransport(reqwest::Url);

impl ReleaseTransport for LoopbackTransport {
    fn connect(
        &self,
        builder: reqwest::ClientBuilder,
        logical_url: reqwest::Url,
    ) -> Result<(reqwest::Client, reqwest::Url), reqwest::Error> {
        // Keep fixtures on a literal loopback origin. Only the outbound connection is routed;
        // the registry payload, release identity and receipt all use official HTTPS URLs.
        let mut url = self.0.clone();
        url.set_path(logical_url.path());
        url.set_query(logical_url.query());
        Ok((builder.no_proxy().build()?, url))
    }
}

async fn start_mock_server(state: MockServerState) -> Result<(LoopbackTransport, JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/registry/v1/latest/registry.json", get(serve_registry))
        .route("/agy-extensions/releases/{name}", get(serve_archive))
        .with_state(state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok((
        LoopbackTransport(reqwest::Url::parse(&format!("http://{address}"))?),
        server,
    ))
}

async fn stop_mock_server(server: JoinHandle<()>) -> Result<()> {
    server.abort();
    match server.await {
        Err(error) if error.is_cancelled() => Ok(()),
        result => Ok(result?),
    }
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// 构造满足 `archive::extract` 全部安全性校验的 STORED ZIP 并返回 `(bytes, sha256_hex)`。
fn build_stored_zip(entries: &[(&str, &[u8], u32)]) -> (Vec<u8>, String) {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data, mode) in entries {
        let local_offset = u32::try_from(out.len()).unwrap();
        let name_bytes = name.as_bytes();
        let crc = crc32_ieee(data);
        let size = u32::try_from(data.len()).unwrap();
        let name_len = u16::try_from(name_bytes.len()).unwrap();

        // Local file header (30 bytes + name)
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header (46 bytes + name)
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&0x0314u16.to_le_bytes()); // UNIX + version 2.0
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central.extend_from_slice(&0u16.to_le_bytes()); // STORE
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&(mode << 16).to_le_bytes()); // external attrs (Unix mode)
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = u32::try_from(out.len()).unwrap();
    let cd_size = u32::try_from(central.len()).unwrap();
    let count = u16::try_from(entries.len()).unwrap();
    out.extend_from_slice(&central);

    // End of central directory (22 bytes)
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    let sha256 = hex::encode(sha2::Sha256::digest(&out));
    (out, sha256)
}

fn target_command_and_args(target: &str) -> (&'static str, Vec<&'static str>) {
    if target.starts_with("linux-") {
        ("agy_acp_server.par", vec!["--uid="])
    } else if target.starts_with("windows-") {
        ("agy_acp_server.exe", Vec::new())
    } else {
        ("agy_acp_server.par", Vec::new())
    }
}

fn registry_json(
    version: &str,
    target: &str,
    archive_url: &str,
    cmd: &str,
    args: &[&str],
    sha256: &str,
) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "agents": [{
            "id": "antigravity-acp",
            "version": version,
            "distribution": {
                "binary": {
                    target: {
                        "archive": archive_url,
                        "cmd": format!("./{cmd}"),
                        "args": args,
                        "sha256": sha256,
                    }
                }
            }
        }]
    }))
    .unwrap()
}

async fn wait_install_snapshot(
    runtime: &StudioRuntime,
    predicate: impl Fn(&AcpInstallSnapshot) -> bool,
) -> Result<AcpInstallSnapshot> {
    tokio::time::timeout(Duration::from_secs(15), async {
        let mut updates = runtime
            .subscribe_product_topic(StudioProductTopic::AcpInstall)
            .await?;
        loop {
            let snapshot = match updates
                .recv()
                .await
                .expect("install topic emits frames")
                .expect("install topic stays open")
            {
                StudioProductFrame::Baseline(baseline) => match baseline.state {
                    StudioProductBaselineState::AcpInstall(snapshot) => *snapshot,
                    other => anyhow::bail!("unexpected install baseline: {other:?}"),
                },
                StudioProductFrame::Event(event) => match event.kind {
                    StudioProductEventKind::AcpInstallStateChanged(snapshot) => *snapshot,
                    other => anyhow::bail!("unexpected install event: {other:?}"),
                },
                StudioProductFrame::Lagged { dropped, .. } => {
                    anyhow::bail!("lagged {dropped} install updates");
                }
            };
            if predicate(&snapshot) {
                return Ok(snapshot);
            }
        }
    })
    .await?
}

#[tokio::test]
async fn registry_parsing_enforces_major_version_and_security_boundaries() -> Result<()> {
    let target = "linux-x86_64";
    let sha = "0".repeat(64);
    let official_url = "https://dl.google.com/agy-extensions/releases/antigravity-acp/1.5.2/agy-acp-server-1.5.2-linux-x86_64.zip";

    // Valid 1.5.2 release
    let valid = registry_json(
        "1.5.2",
        target,
        official_url,
        "agy_acp_server.par",
        &["--uid="],
        &sha,
    );
    match source::parse_registry_payload(AcpProvider::Antigravity, target, &valid)
        .expect("1.5.2 registry parses")
    {
        RegistryLookup::Release(resolved) => {
            assert_eq!(resolved.release.version, "1.5.2");
            assert_eq!(resolved.command, "agy_acp_server.par");
            assert_eq!(resolved.args, vec!["--uid="]);
        }
        other => panic!("expected release, got {other:?}"),
    }

    // Below minimum 1.5.2 -> SourceRejected
    for unsupported in ["1.4.5", "1.5.1"] {
        let too_old = registry_json(
            unsupported,
            target,
            official_url,
            "agy_acp_server.par",
            &["--uid="],
            &sha,
        );
        assert_eq!(
            source::parse_registry_payload(AcpProvider::Antigravity, target, &too_old)
                .unwrap_err()
                .code,
            AcpInstallFailureCode::SourceRejected
        );
    }

    // Major 2.0.0 -> IncompatibleMajor
    let major_two = registry_json(
        "2.0.0",
        target,
        official_url,
        "agy_acp_server.par",
        &["--uid="],
        &sha,
    );
    assert_eq!(
        source::parse_registry_payload(AcpProvider::Antigravity, target, &major_two)
            .expect("2.0.0 registry classifies as IncompatibleMajor"),
        RegistryLookup::IncompatibleMajor {
            version: "2.0.0".to_string()
        }
    );

    // Untrusted archive URL -> SourceRejected
    let untrusted = registry_json(
        "1.5.2",
        target,
        "https://evil.example.com/agy-acp-server-1.5.2-linux-x86_64.zip",
        "agy_acp_server.par",
        &["--uid="],
        &sha,
    );
    assert_eq!(
        source::parse_registry_payload(AcpProvider::Antigravity, target, &untrusted)
            .unwrap_err()
            .code,
        AcpInstallFailureCode::SourceRejected
    );

    // Malformed SHA-256 -> SourceRejected
    let bad_sha = registry_json(
        "1.5.2",
        target,
        official_url,
        "agy_acp_server.par",
        &["--uid="],
        "BAD",
    );
    assert_eq!(
        source::parse_registry_payload(AcpProvider::Antigravity, target, &bad_sha)
            .unwrap_err()
            .code,
        AcpInstallFailureCode::SourceRejected
    );

    // Disallowed command / args -> SourceRejected
    let bad_cmd = registry_json("1.5.2", target, official_url, "evil.sh", &["--uid="], &sha);
    assert_eq!(
        source::parse_registry_payload(AcpProvider::Antigravity, target, &bad_cmd)
            .unwrap_err()
            .code,
        AcpInstallFailureCode::SourceRejected
    );
    for bad_args in [&["positional"][..], &["--uid=;sh"][..]] {
        let bad_arg = registry_json(
            "1.5.2",
            target,
            official_url,
            "agy_acp_server.par",
            bad_args,
            &sha,
        );
        assert_eq!(
            source::parse_registry_payload(AcpProvider::Antigravity, target, &bad_arg)
                .unwrap_err()
                .code,
            AcpInstallFailureCode::SourceRejected
        );
    }

    // Oversized registry payload (> 2 MiB) -> TooLarge
    let state = MockServerState {
        registry_body: Arc::new(Mutex::new(vec![b' '; 2 * 1024 * 1024 + 1024])),
        ..Default::default()
    };
    let (transport, handle) = start_mock_server(state).await?;
    let cancel = CancellationToken::new();
    let error = source::fetch_latest_from_registry(&transport, AcpProvider::Antigravity, &cancel)
        .await
        .unwrap_err();
    stop_mock_server(handle).await?;
    assert_eq!(error.code, AcpInstallFailureCode::TooLarge);
    Ok(())
}

#[tokio::test]
async fn mock_http_install_and_upgrade_from_1_5_2_to_1_5_3() -> Result<()> {
    let target = source::current_target().expect("supported test target");
    let (cmd, args) = target_command_and_args(target);
    let (zip_152, sha_152) = build_stored_zip(&[(cmd, b"#!/bin/sh\necho 1.5.2\n", 0o100755)]);
    let (zip_153, sha_153) = build_stored_zip(&[(cmd, b"#!/bin/sh\necho 1.5.3\n", 0o100755)]);

    let state = MockServerState::default();
    {
        let mut archives = state.archives.lock().unwrap();
        archives.insert("agy-1.5.2.zip".into(), zip_152);
        archives.insert("agy-1.5.3.zip".into(), zip_153);
    }
    let (transport, server_handle) = start_mock_server(state.clone()).await?;
    *state.registry_body.lock().unwrap() = registry_json(
        "1.5.2",
        target,
        "https://dl.google.com/agy-extensions/releases/agy-1.5.2.zip",
        cmd,
        &args,
        &sha_152,
    );

    let (_home, runtime) = test_runtime(|_| Ok(())).await?;
    // Step 1: initial install 1.5.2
    runtime.acp_install.start_with_transport(
        StartAcpInstallRequest {
            operation_id: "install-152".into(),
            provider: AcpProvider::Antigravity,
        },
        transport.clone(),
    )?;
    let after_install = wait_install_snapshot(&runtime, |snapshot| {
        matches!(
            &snapshot.state_of(AcpProvider::Antigravity),
            AcpInstallState::Ready { server, .. } if server.release.version == "1.5.2"
        )
    })
    .await?;
    assert_eq!(
        after_install
            .installed_of(AcpProvider::Antigravity)
            .map(|server| server.release.version.as_str()),
        Some("1.5.2")
    );
    assert!(matches!(
        after_install.update_of(AcpProvider::Antigravity),
        AcpInstallUpdateState::UpToDate { latest_version, .. } if latest_version == "1.5.2"
    ));

    // Step 2: upstream publishes 1.5.3; check_acp_install_update discovers it
    *state.registry_body.lock().unwrap() = registry_json(
        "1.5.3",
        target,
        "https://dl.google.com/agy-extensions/releases/agy-1.5.3.zip",
        cmd,
        &args,
        &sha_153,
    );
    runtime.acp_install.check_update_with_transport(
        CheckAcpInstallUpdateRequest {
            operation_id: "check-153".into(),
            provider: AcpProvider::Antigravity,
        },
        transport.clone(),
    )?;
    let after_check = wait_install_snapshot(&runtime, |snapshot| {
        matches!(
            snapshot.update_of(AcpProvider::Antigravity),
            AcpInstallUpdateState::UpdateAvailable { latest, .. } if latest.version == "1.5.3"
        )
    })
    .await?;
    assert_eq!(
        after_check
            .installed_of(AcpProvider::Antigravity)
            .map(|server| server.release.version.as_str()),
        Some("1.5.2")
    );

    // Step 3: one-click upgrade installs 1.5.3 & updates installed/update facts
    runtime.acp_install.start_with_transport(
        StartAcpInstallRequest {
            operation_id: "upgrade-153".into(),
            provider: AcpProvider::Antigravity,
        },
        transport.clone(),
    )?;
    let after_upgrade = wait_install_snapshot(&runtime, |snapshot| {
        matches!(
            snapshot.state_of(AcpProvider::Antigravity),
            AcpInstallState::Ready { server, .. } if server.release.version == "1.5.3"
        ) && matches!(
            snapshot.update_of(AcpProvider::Antigravity),
            AcpInstallUpdateState::UpToDate { latest_version, .. } if latest_version == "1.5.3"
        )
    })
    .await?;
    assert_eq!(
        after_upgrade
            .installed_of(AcpProvider::Antigravity)
            .map(|server| server.release.version.as_str()),
        Some("1.5.3")
    );

    // Step 4: background check seeing 2.0.0 surfaces IncompatibleMajor without changing installed 1.5.3
    *state.registry_body.lock().unwrap() = registry_json(
        "2.0.0",
        target,
        "https://dl.google.com/agy-extensions/releases/agy-1.5.3.zip",
        cmd,
        &args,
        &sha_153,
    );
    runtime
        .acp_install
        .start_background_check_with_transport(true, transport);
    let after_major = wait_install_snapshot(&runtime, |snapshot| {
        matches!(
            snapshot.update_of(AcpProvider::Antigravity),
            AcpInstallUpdateState::IncompatibleMajor { latest_version, .. } if latest_version == "2.0.0"
        )
    })
    .await?;
    assert_eq!(
        after_major
            .installed_of(AcpProvider::Antigravity)
            .map(|server| server.release.version.as_str()),
        Some("1.5.3")
    );

    runtime.shutdown_runtime().await?;
    stop_mock_server(server_handle).await?;
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn offline_scan_prefers_highest_supported_and_fails_closed_on_corrupt_latest() -> Result<()> {
    let (_home, runtime) = test_runtime(|_| Ok(())).await?;
    let retired =
        seed_synthetic_install_version(&runtime.store, "1.4.5", b"#!/bin/sh\necho 1.4.5\n");
    seed_synthetic_install_version(&runtime.store, "1.5.2", b"#!/bin/sh\necho 1.5.2\n");
    seed_synthetic_install_version(&runtime.store, "1.5.3", b"#!/bin/sh\necho 1.5.3\n");

    let cancel = CancellationToken::new();
    let verified = prepare::verified_install(
        &runtime.store,
        crate::config::AcpProvider::Antigravity,
        &cancel,
    )
    .await
    .expect("selects highest installed 1.x version");
    assert_eq!(verified.release.version, "1.5.3");
    assert!(retired.is_file(), "retired installation stays on disk");

    // Corrupt highest version: must fail closed rather than silently falling back to 1.5.2
    std::fs::write(&verified.program, b"#!/bin/sh\necho x.y.z\n")?;
    let error = prepare::verified_install(
        &runtime.store,
        crate::config::AcpProvider::Antigravity,
        &cancel,
    )
    .await
    .expect_err("corrupt highest install must fail closed");
    assert_eq!(error, PrepareFailure::InstallationInvalid);

    runtime.shutdown_runtime().await?;
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn offline_scan_distinguishes_unsupported_versions_from_invalid_receipts() -> Result<()> {
    let (_home, runtime) = test_runtime(|_| Ok(())).await?;
    let retired = seed_synthetic_install_version(&runtime.store, "1.4.5", b"retired");
    for version in ["0.9.0", "1.5.1", "1.6.0-beta.1", "1.6.0+build.1", "2.0.0"] {
        seed_synthetic_install_version(&runtime.store, version, b"unsupported");
    }
    let cancel = CancellationToken::new();
    let provider = crate::config::AcpProvider::Antigravity;

    let error = prepare::verified_install(&runtime.store, provider, &cancel)
        .await
        .expect_err("unsupported versions cannot be started");
    assert_eq!(error, PrepareFailure::PreparationRequired);

    let retired_dir = retired.parent().unwrap();
    let mismatched_dir = retired_dir.with_file_name("0".repeat(64));
    std::fs::rename(retired_dir, &mismatched_dir)?;
    let error = prepare::verified_install(&runtime.store, provider, &cancel)
        .await
        .expect_err("a retired receipt still has to match its storage key");
    assert_eq!(error, PrepareFailure::InstallationInvalid);

    std::fs::rename(mismatched_dir, retired_dir)?;
    seed_synthetic_install_version(&runtime.store, "malformed", b"invalid");
    let error = prepare::verified_install(&runtime.store, provider, &cancel)
        .await
        .expect_err("a malformed version still fails verification");
    assert_eq!(error, PrepareFailure::InstallationInvalid);

    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn background_check_cancels_and_joins_cleanly_on_shutdown() -> Result<()> {
    let gate = Arc::new(RegistryGate::default());
    let state = MockServerState {
        registry_gate: Some(gate.clone()),
        ..Default::default()
    };
    let (transport, server_handle) = start_mock_server(state).await?;
    let (_home, runtime) = test_runtime(|_| Ok(())).await?;

    runtime
        .acp_install
        .start_background_check_with_transport(true, transport);
    let _ = wait_install_snapshot(&runtime, |snapshot| {
        matches!(
            snapshot.update_of(AcpProvider::Antigravity),
            AcpInstallUpdateState::Checking
        )
    })
    .await?;

    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .expect("registry request reached the HTTP fixture");
    tokio::time::timeout(Duration::from_secs(5), runtime.shutdown_runtime())
        .await
        .expect("shutdown cancels in-flight update check promptly")?;
    gate.release.notify_one();
    stop_mock_server(server_handle).await?;
    Ok(())
}

#[tokio::test]
async fn install_close_retries_residue_without_republishing_the_failed_supervisor() -> Result<()> {
    use super::paths::ManagedRoot;
    use super::registry::{Operation, OperationResources, Slot, begin_stage};
    use crate::AcpInstallStage;
    use crate::studio::runtime::acp_ops::AcpTaskSlot;

    let (_home, runtime) = test_runtime(|_| Ok(())).await?;
    let owner = &runtime.acp_install;
    let stage = AcpInstallStage::Close;
    let root = ManagedRoot::open(
        runtime.store.paths().home(),
        runtime.store.acp_servers_root(),
        stage,
    )
    .expect("fixture managed root");
    let staging = root
        .ensure_dir(&["staging", "retry-owner"], stage)
        .expect("fixture staging");
    std::fs::write(staging.join("owned"), b"temporary fixture data")?;
    let operation = {
        let provider = AcpProvider::Antigravity;
        let mut registry = owner.inner.lock();
        let operation = Arc::new(Operation {
            operation_id: "failed-supervisor".into(),
            provider,
            target: "test-target".into(),
            generation: registry.mint_generation(),
            cancel: CancellationToken::new(),
            join: AcpTaskSlot::default(),
            resources: Mutex::new(OperationResources {
                staging: Some(staging.clone()),
                ..Default::default()
            }),
        });
        operation.join.install(tokio::spawn(async {
            panic!("injected install supervisor failure")
        }));
        let slot = registry.slots.entry(provider).or_insert_with(Slot::idle);
        slot.operation = Some(Arc::clone(&operation));
        slot.busy = true;
        operation
    };
    assert!(!operation.join.was_observed());
    let held_stage =
        begin_stage(&operation, stage).expect("hold the stage while the first closer tries");
    let first = owner.cancel_and_join().await.unwrap_err();
    assert!(
        first.to_string().contains("is not confirmed reclaimed"),
        "{first:#}"
    );
    assert!(staging.is_dir());
    assert!(operation.join.was_observed());
    assert!(Arc::ptr_eq(
        &operation,
        &owner
            .inner
            .residue_operation(operation.provider)
            .expect("original residue owner"),
    ));
    let completion = operation.join.completion().unwrap();
    let error = completion.join().await.unwrap_err();
    assert!(error.is_panic());

    drop(held_stage);
    owner.cancel_and_join().await?;
    assert!(!staging.exists());
    assert!(!owner.inner.has_residue(operation.provider));
    let terminal = owner.read_state();
    assert!(matches!(
        terminal.state_of(operation.provider),
        AcpInstallState::Failed { failure, .. } if failure.code == AcpInstallFailureCode::Io
    ));
    owner.cancel_and_join().await?;
    assert_eq!(owner.read_state().revision, terminal.revision);
    assert!(Arc::ptr_eq(&error, &completion.join().await.unwrap_err()));
    runtime.shutdown_runtime().await.map(|_| ())
}
