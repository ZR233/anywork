use super::super::DIRECT_SCOPE;
use super::*;
use serde_json::json;
use std::sync::atomic::AtomicUsize;

#[test]
fn delegated_credential_preserves_transient_failures_without_claiming_logout() {
    for error in [ChatGptAuthError::Network, ChatGptAuthError::RequestNotSent] {
        assert!(matches!(
            credential_error(error),
            pl_protocol::PureError::HttpError(_)
        ));
    }
    for error in [
        ChatGptAuthError::ReauthorizationRequired,
        ChatGptAuthError::Revoked,
        ChatGptAuthError::MissingPlanPermission,
    ] {
        assert!(matches!(
            credential_error(error),
            pl_protocol::PureError::ConfigError(_)
        ));
    }
}

struct Storage {
    record: Mutex<ChatGptCredentialRecord>,
    reads: AtomicUsize,
    writes: AtomicUsize,
    fail_write: usize,
}
impl ChatGptCredentialStorage for Storage {
    fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.record.lock().unwrap().clone())
    }
    fn persist(
        &self,
        expected: &str,
        record: &ChatGptCredentialRecord,
    ) -> Result<(), ChatGptAuthError> {
        let write = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if write == self.fail_write {
            return Err(ChatGptAuthError::Storage);
        }
        let mut current = self.record.lock().unwrap();
        if current.credential_generation != expected {
            return Err(ChatGptAuthError::Revoked);
        }
        *current = record.clone();
        Ok(())
    }
}

/// Parks the durable read on the calling thread until the test releases it.
struct GatedStorage {
    inner: Arc<Storage>,
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}
impl ChatGptCredentialStorage for GatedStorage {
    fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            let _ = entered.send(());
        }
        if let Some(gate) = self.gate.lock().unwrap().take() {
            let _ = gate.recv();
        }
        self.inner.load()
    }
    fn persist(
        &self,
        expected: &str,
        record: &ChatGptCredentialRecord,
    ) -> Result<(), ChatGptAuthError> {
        self.inner.persist(expected, record)
    }
}

fn record() -> ChatGptCredentialRecord {
    ChatGptCredentialRecord {
        schema_version: 2,
        credential_generation: "fixture-generation".into(),
        issued_client_id: "fixture-client".into(),
        state: ChatGptCredentialState::Connected,
        account: Some(ChatGptAccountInfo {
            issuer: CHATGPT_ISSUER.into(),
            subject: "fixture-sub".into(),
            issued_client_id: "fixture-client".into(),
            email: None,
            granted_scopes: vec![DIRECT_SCOPE.into()],
        }),
        ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
        access_token: Some("old-access".into()),
        refresh_token: Some("one-use-refresh".into()),
        id_token: Some("retained-verified-id-token".into()),
        expires_at: Some(now() - 1),
        earliest_refresh_at: None,
        refresh_in_flight: false,
    }
}
fn storage(fail_write: usize) -> Arc<Storage> {
    Arc::new(Storage {
        record: Mutex::new(record()),
        reads: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
        fail_write,
    })
}

fn refresh_http(calls: &AtomicUsize, request: oauth2::HttpRequest) -> oauth2::HttpResponse {
    calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(request.uri().to_string(), super::super::TOKEN);
    let form: std::collections::BTreeMap<_, _> = url::form_urlencoded::parse(request.body())
        .into_owned()
        .collect();
    assert_eq!(form["refresh_token"], "one-use-refresh");
    assert_eq!(form["client_id"], "fixture-client");
    assert_eq!(form["resource"], CHATGPT_RESOURCE);
    assert!(!form.contains_key("scope"));
    oauth2::http::Response::builder().status(200).header("content-type", "application/json")
        .body(serde_json::to_vec(&json!({
            "access_token": "new-access", "refresh_token": "rotated-refresh", "token_type": "Bearer",
            "scope": DIRECT_SCOPE, "expires_in": 3600, "earliest_refresh_at": now() + 1200
        })).unwrap()).unwrap()
}

/// Bounded wait until the account lock can be taken again; a timeout is a failure.
async fn wait_for_free_lock(path: &std::path::Path) -> std::fs::File {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        match fs4::FileExt::try_lock(&file) {
            Ok(()) => return file,
            Err(_) if tokio::time::Instant::now() < deadline => {
                drop(file);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(error) => panic!("a cancelled turn left the account lock held: {error:?}"),
        }
    }
}

/// Test-only deadline so a resolution that never publishes fails instead of hanging.
async fn settle<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), future)
        .await
        .expect("token resolution did not settle")
}

#[tokio::test]
async fn refresh_rotates_once_across_route_clones_and_independent_owners() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let path = directory.path().join("account.lock");
    let first = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let second = ChatGptSession::new(&record(), storage.clone(), path).unwrap();
    let cloned = first.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move { Ok(refresh_http(&calls, request)) }
        })
    };
    let (one, two, three) = tokio::join!(
        first.access_token_with_http(http.clone()),
        second.access_token_with_http(http.clone()),
        cloned.access_token_with_http(http.clone())
    );
    assert_eq!(
        [one.unwrap(), two.unwrap(), three.unwrap()],
        ["new-access", "new-access", "new-access"]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // Independent owners do not merge: one resolves and rotates, the other strictly re-reads.
    assert_eq!(storage.reads.load(Ordering::SeqCst), 4);
    let stored = storage.record.lock().unwrap();
    assert_eq!(stored.refresh_token.as_deref(), Some("rotated-refresh"));
    assert!(stored.earliest_refresh_at.unwrap() > now());
    assert!(!stored.refresh_in_flight);
    assert_eq!(storage.writes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn overlapping_turns_share_one_strict_read_and_one_rotation() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move { Ok(refresh_http(&calls, request)) }
        })
    };
    let (one, two, three) = tokio::join!(
        session.access_token_with_http(http.clone()),
        session.access_token_with_http(http.clone()),
        session.access_token_with_http(http.clone())
    );
    assert_eq!(
        [one.unwrap(), two.unwrap(), three.unwrap()],
        ["new-access", "new-access", "new-access"]
    );
    assert_eq!(storage.reads.load(Ordering::SeqCst), 3);
    assert_eq!(storage.writes.load(Ordering::SeqCst), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // A later request is independent: it strictly re-reads instead of reusing the merged outcome.
    assert_eq!(
        session.access_token_with_http(http.clone()).await.unwrap(),
        "new-access"
    );
    assert_eq!(storage.reads.load(Ordering::SeqCst), 4);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelling_one_turn_never_poisons_the_account_rotation() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let entered = Arc::new(Mutex::new(Some(entered_tx)));
    let release = Arc::new(tokio::sync::Notify::new());
    let http = {
        let calls = calls.clone();
        let entered = entered.clone();
        let release = release.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            let entered = entered.clone();
            let release = release.clone();
            async move {
                if let Some(entered) = entered.lock().unwrap().take() {
                    let _ = entered.send(());
                }
                release.notified().await;
                Ok(refresh_http(&calls, request))
            }
        })
    };
    let cancelled = {
        let session = session.clone();
        let http = http.clone();
        tokio::spawn(async move { session.access_token_with_http(http).await })
    };
    // The rotation is in flight and its one-use marker is already durable.
    settle(entered_rx).await.unwrap();
    assert!(storage.record.lock().unwrap().refresh_in_flight);
    // A second turn joins the same resolution and stays pending on it.
    let mut joined = Box::pin(session.access_token_with_http(http.clone()));
    assert!(futures::poll!(joined.as_mut()).is_pending());
    // Cancelling the first turn withdraws only that turn's wait.
    cancelled.abort();
    assert!(cancelled.await.unwrap_err().is_cancelled());
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), joined)
            .await
            .expect("the rotation survived the cancelled turn")
            .unwrap(),
        "new-access"
    );
    let stored = storage.record.lock().unwrap().clone();
    assert!(!stored.refresh_in_flight);
    assert_eq!(stored.access_token.as_deref(), Some("new-access"));
    assert!(!session.inner.failed.load(Ordering::Acquire));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The owner is not poisoned: a later turn still resolves from the durable record.
    assert_eq!(
        session.access_token_with_http(http.clone()).await.unwrap(),
        "new-access"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn revoking_during_a_rotation_keeps_only_the_rotated_record_for_revocation() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let entered = Arc::new(Mutex::new(Some(entered_tx)));
    let release = Arc::new(tokio::sync::Notify::new());
    let http = {
        let calls = calls.clone();
        let entered = entered.clone();
        let release = release.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            let entered = entered.clone();
            let release = release.clone();
            async move {
                if let Some(entered) = entered.lock().unwrap().take() {
                    let _ = entered.send(());
                }
                release.notified().await;
                Ok(refresh_http(&calls, request))
            }
        })
    };
    let turn = {
        let session = session.clone();
        let http = http.clone();
        tokio::spawn(async move { session.access_token_with_http(http).await })
    };
    settle(entered_rx).await.unwrap();
    session.inner.revoked.store(true, Ordering::Release);
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .expect("the revoked turn ends")
            .unwrap(),
        Err(ChatGptAuthError::Revoked)
    );
    let stored = storage.record.lock().unwrap().clone();
    // The rotation already happened remotely. Its replacement stays durable so sign-out can
    // revoke it, but the fenced owner never publishes it to inference: the caller gets
    // Revoked and no new access token leaves this turn.
    assert!(!stored.refresh_in_flight);
    assert_eq!(stored.access_token.as_deref(), Some("new-access"));
    assert_eq!(stored.refresh_token.as_deref(), Some("rotated-refresh"));
    assert_eq!(storage.writes.load(Ordering::SeqCst), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ambiguous_refresh_and_durable_write_failure_never_replay_after_restart() {
    for network_failure in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(if network_failure { 0 } else { 2 });
        let path = directory.path().join("account.lock");
        let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                async move {
                    let response = refresh_http(&calls, request);
                    if network_failure {
                        Err(ChatGptAuthError::Network)
                    } else {
                        Ok(response)
                    }
                }
            })
        };
        assert!(
            settle(session.access_token_with_http(http.clone()))
                .await
                .is_err()
        );
        assert_eq!(
            settle(session.access_token_with_http(http.clone())).await,
            Err(ChatGptAuthError::ReauthorizationRequired)
        );
        let restarted = ChatGptSession::new(&record(), storage.clone(), path).unwrap();
        assert_eq!(
            settle(restarted.access_token_with_http(http.clone())).await,
            Err(ChatGptAuthError::ReauthorizationRequired)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(storage.record.lock().unwrap().refresh_in_flight);
    }
}

#[tokio::test(start_paused = true)]
async fn refresh_operation_deadline_keeps_the_one_use_marker_and_never_replays() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let path = directory.path().join("account.lock");
    let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move {
                let response = refresh_http(&calls, request);
                tokio::time::sleep(Duration::from_secs(31)).await;
                Ok(response)
            }
        })
    };
    assert_eq!(
        settle(session.access_token_with_http(http.clone())).await,
        Err(ChatGptAuthError::Network)
    );
    assert!(storage.record.lock().unwrap().refresh_in_flight);
    let restarted = ChatGptSession::new(&record(), storage, path).unwrap();
    assert_eq!(
        settle(restarted.access_token_with_http(http.clone())).await,
        Err(ChatGptAuthError::ReauthorizationRequired)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelling_lock_wait_leaves_no_worker_or_lock_and_earliest_refresh_is_honored() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("account.lock");
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    fs4::FileExt::try_lock(&holder).unwrap();
    let storage = storage(0);
    storage.record.lock().unwrap().expires_at = Some(now() + 20);
    storage.record.lock().unwrap().earliest_refresh_at = Some(now() + 10);
    let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move { Ok(refresh_http(&calls, request)) }
        })
    };
    assert!(
        tokio::time::timeout(
            Duration::from_millis(30),
            session.access_token_with_http(http.clone())
        )
        .await
        .is_err()
    );
    assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
    drop(holder);
    // The cancelled turn left neither a worker holding the account lock nor a durable read.
    drop(wait_for_free_lock(&path).await);
    // Nothing may touch the account while no turn waits: several poll intervals must pass
    // without a durable read or a refresh.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(storage.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        session.access_token_with_http(http.clone()).await.unwrap(),
        "old-access"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(storage.reads.load(Ordering::SeqCst), 1);
    session.inner.revoked.store(true, Ordering::Release);
    assert_eq!(
        session.access_token_with_http(http.clone()).await,
        Err(ChatGptAuthError::Revoked)
    );
}

#[tokio::test]
async fn cancelling_the_last_turn_before_the_commit_point_starts_no_rotation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("account.lock");
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let storage = Arc::new(GatedStorage {
        inner: storage(0),
        entered: Mutex::new(Some(entered_tx)),
        gate: Mutex::new(Some(gate_rx)),
    });
    let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move { Ok(refresh_http(&calls, request)) }
        })
    };
    let turn = {
        let session = session.clone();
        let http = http.clone();
        tokio::spawn(async move { session.access_token_with_http(http).await })
    };
    // The resolution holds the account lock and is parked inside the durable read, so the
    // rotation is not committed yet.
    settle(entered_rx).await.unwrap();
    turn.abort();
    assert!(turn.await.unwrap_err().is_cancelled());
    gate_tx.send(()).unwrap();
    // It must end without a one-use marker, a refresh or any durable write.
    drop(wait_for_free_lock(&path).await);
    assert_eq!(storage.inner.writes.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let stored = storage.inner.record.lock().unwrap().clone();
    assert!(!stored.refresh_in_flight);
    assert_eq!(stored.access_token.as_deref(), Some("old-access"));
    // A later turn still resolves with its own strict read and rotation.
    assert_eq!(
        settle(session.access_token_with_http(http.clone()))
            .await
            .unwrap(),
        "new-access"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(storage.inner.writes.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn credential_storage_io_keeps_the_async_executor_running() {
    let directory = tempfile::tempdir().unwrap();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(1);
    let storage = Arc::new(GatedStorage {
        inner: storage(0),
        entered: Mutex::new(Some(entered_tx)),
        gate: Mutex::new(Some(gate_rx)),
    });
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move { Ok(refresh_http(&calls, request)) }
        })
    };
    let turn = {
        let session = session.clone();
        let http = http.clone();
        tokio::spawn(async move { session.access_token_with_http(http).await })
    };
    // The durable read is parked; the only executor thread must still run other work.
    settle(entered_rx).await.unwrap();
    let (probe_tx, probe_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _ = probe_tx.send(());
    });
    tokio::time::timeout(Duration::from_secs(5), probe_rx)
        .await
        .expect("async executor stalled while protected credential storage blocked")
        .unwrap();
    assert!(!turn.is_finished());
    gate_tx.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .expect("the turn ends once protected storage answers")
            .unwrap()
            .unwrap(),
        "new-access"
    );
    assert_eq!(storage.inner.reads.load(Ordering::SeqCst), 3);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn account_lock_polling_keeps_the_async_executor_running() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("account.lock");
    let holder = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    fs4::FileExt::try_lock(&holder).unwrap();
    let storage = storage(0);
    storage.record.lock().unwrap().expires_at = Some(now() + 3600);
    let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let calls = calls.clone();
            async move { Ok(refresh_http(&calls, request)) }
        })
    };
    let turn = {
        let session = session.clone();
        let http = http.clone();
        tokio::spawn(async move { session.access_token_with_http(http).await })
    };
    while session.inner.inflight.lock().unwrap().is_none() {
        tokio::task::yield_now().await;
    }
    // The resolution is polling a contended lock; the only executor thread must keep running.
    for _ in 0..2 {
        let (probe_tx, probe_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = probe_tx.send(());
        });
        tokio::time::timeout(Duration::from_secs(5), probe_rx)
            .await
            .expect("async executor stalled while polling the account lock")
            .unwrap();
    }
    assert!(!turn.is_finished());
    assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
    drop(holder);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        "old-access"
    );
    assert_eq!(storage.reads.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn unpolled_resolution_does_not_strand_a_reused_owner() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    storage.record.lock().unwrap().expires_at = Some(now() + 3600);
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    runtime().block_on(async {
        let mut turn = std::pin::pin!(session.access_token());
        assert!(futures::poll!(&mut turn).is_pending());
    });
    assert_eq!(storage.reads.load(Ordering::SeqCst), 0);
    runtime().block_on(async {
        assert_eq!(settle(session.access_token()).await.unwrap(), "old-access");
    });
}

#[test]
fn runtime_shutdown_keeps_the_account_locked_until_storage_returns() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("account.lock");
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let storage = Arc::new(GatedStorage {
        inner: storage(0),
        entered: Mutex::new(Some(entered)),
        gate: Mutex::new(Some(gate)),
    });
    let session = ChatGptSession::new(&record(), storage, path.clone()).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::spawn(async move { session.access_token().await });
        settle(started).await.unwrap();
    });
    runtime.shutdown_background();
    let contender = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let result = fs4::FileExt::try_lock(&contender);
    release.send(()).unwrap();
    assert!(
        matches!(result, Err(fs4::TryLockError::WouldBlock)),
        "another owner entered during credential I/O: {result:?}"
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(wait_for_free_lock(&path));
}

#[tokio::test]
async fn refresh_preserves_omitted_scope_and_obeys_explicit_scope_revocation() {
    for revoke in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request| {
                let calls = calls.clone();
                async move {
                    let mut response = refresh_http(&calls, request);
                    let mut body: serde_json::Value =
                        serde_json::from_slice(response.body()).unwrap();
                    if revoke {
                        body["scope"] = json!("openid profile");
                    } else {
                        body.as_object_mut().unwrap().remove("scope");
                    }
                    *response.body_mut() = serde_json::to_vec(&body).unwrap();
                    Ok(response)
                }
            })
        };
        let result = session.access_token_with_http(http.clone()).await;
        if revoke {
            assert_eq!(result, Err(ChatGptAuthError::MissingPlanPermission));
            assert_eq!(
                session.access_token_with_http(http).await,
                Err(ChatGptAuthError::MissingPlanPermission)
            );
        } else {
            assert_eq!(result.unwrap(), "new-access");
        }
        let saved = storage.record.lock().unwrap();
        assert_eq!(
            saved.account.as_ref().unwrap().plan_usage_enabled(),
            !revoke
        );
        assert!(!saved.refresh_in_flight);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn refresh_errors_distinguish_invalid_grant_invalid_client_and_unknown_result() {
    for (code, status, expected) in [
        (
            "invalid_grant",
            400_u16,
            ChatGptAuthError::ReauthorizationRequired,
        ),
        ("invalid_client", 400, ChatGptAuthError::InvalidClient),
        ("invalid_grant", 503, ChatGptAuthError::Network),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            Arc::new(move |request| {
                let calls = calls.clone();
                async move {
                    let _ = refresh_http(&calls, request);
                    Ok(oauth2::http::Response::builder()
                        .status(status)
                        .header("content-type", "application/json")
                        .body(serde_json::to_vec(&json!({"error": code})).unwrap())
                        .unwrap())
                }
            })
        };
        assert_eq!(
            session.access_token_with_http(http.clone()).await,
            Err(expected)
        );
        let saved = storage.record.lock().unwrap().clone();
        assert_eq!(saved.issued_client_id, "fixture-client");
        match status {
            503 => {
                assert!(saved.refresh_in_flight);
                assert_eq!(
                    session.access_token_with_http(http).await,
                    Err(ChatGptAuthError::ReauthorizationRequired)
                );
            }
            _ if code == "invalid_client" => {
                assert!(!saved.refresh_in_flight);
                assert_eq!(saved.state, ChatGptCredentialState::Connected);
                assert_eq!(
                    session.access_token_with_http(http).await,
                    Err(ChatGptAuthError::InvalidClient)
                );
            }
            _ => {
                assert_eq!(saved.state, ChatGptCredentialState::ReauthorizationRequired);
                assert!(
                    saved.access_token.is_none()
                        && saved.refresh_token.is_none()
                        && saved.id_token.is_none()
                );
                assert_eq!(
                    session.access_token_with_http(http).await,
                    Err(ChatGptAuthError::ReauthorizationRequired)
                );
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

fn revocation_response(
    request: oauth2::HttpRequest,
    expected_token: &str,
    status: u16,
    body: Vec<u8>,
) -> oauth2::HttpResponse {
    if request.method() == oauth2::http::Method::GET {
        assert_eq!(
            request.uri().to_string(),
            "https://auth.openai.com/.well-known/openid-configuration"
        );
        return oauth2::http::Response::builder()
            .status(200)
            .body(
                serde_json::to_vec(&json!({
                    "issuer": CHATGPT_ISSUER,
                    "revocation_endpoint": "https://auth.openai.com/api/accounts/revoke"
                }))
                .unwrap(),
            )
            .unwrap();
    }
    assert_eq!(request.method(), oauth2::http::Method::POST);
    assert_eq!(
        request.uri().to_string(),
        "https://auth.openai.com/api/accounts/revoke"
    );
    assert_eq!(
        request.headers()["content-type"],
        "application/x-www-form-urlencoded"
    );
    let form: std::collections::BTreeMap<_, _> = url::form_urlencoded::parse(request.body())
        .into_owned()
        .collect();
    assert_eq!(form["token"], expected_token);
    assert_eq!(form["token_type_hint"], "refresh_token");
    assert_eq!(form["client_id"], "fixture-client");
    oauth2::http::Response::builder()
        .status(status)
        .body(body)
        .unwrap()
}

fn no_http(
    _: oauth2::HttpRequest,
) -> std::future::Ready<Result<oauth2::HttpResponse, ChatGptAuthError>> {
    panic!("no HTTP must run")
}

fn assert_terminal(record: &ChatGptCredentialRecord, result: ChatGptSignOut) {
    assert_eq!(record.state.sign_out_result(), Some(result));
    assert_eq!(record.issued_client_id, "fixture-client");
    assert_eq!(record.ext_agent_host_id, self::record().ext_agent_host_id);
    assert!(record.access_token.is_none());
    assert!(record.refresh_token.is_none());
    assert!(record.id_token.is_none());
    assert!(!record.refresh_in_flight);
    record.validate().unwrap();
}

#[tokio::test]
async fn sign_out_durably_fences_before_http_and_records_the_bounded_result() {
    use ChatGptSignOut::{LocalOnly, RemoteConfirmed};

    for (responses, expected, expected_posts) in [
        (&[Some((200, false))][..], RemoteConfirmed, 1),
        (
            &[Some((503, false)), Some((200, false))][..],
            RemoteConfirmed,
            2,
        ),
        (&[Some((503, false))][..], LocalOnly, 3),
        (&[None][..], LocalOnly, 3),
        (&[Some((200, true))][..], LocalOnly, 1),
        (&[Some((204, false))][..], LocalOnly, 1),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let posts = Arc::new(AtomicUsize::new(0));
        let http = {
            let responses = responses.to_vec();
            let posts = posts.clone();
            let storage = storage.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let saved = storage.load().unwrap();
                assert_eq!(saved.state, ChatGptCredentialState::SigningOut);
                assert_eq!(saved.refresh_token.as_deref(), Some("one-use-refresh"));
                let response = if request.method() == oauth2::http::Method::POST {
                    let post = posts.fetch_add(1, Ordering::SeqCst);
                    let response = responses[post.min(responses.len() - 1)];
                    let (status, has_body) = response.unwrap_or((503, false));
                    let body = if has_body {
                        b"not a confirmation".to_vec()
                    } else {
                        Vec::new()
                    };
                    let reply = revocation_response(request, "one-use-refresh", status, body);
                    response.map(|_| reply).ok_or(ChatGptAuthError::Network)
                } else {
                    Ok(revocation_response(
                        request,
                        "one-use-refresh",
                        200,
                        Vec::new(),
                    ))
                };
                std::future::ready(response)
            })
        };
        assert_eq!(session.sign_out_with_http(http).await.unwrap(), expected);
        assert_eq!(posts.load(Ordering::SeqCst), expected_posts);
        assert_terminal(&storage.load().unwrap(), expected);
        assert_eq!(
            session.sign_out_with_http(Arc::new(no_http)).await.unwrap(),
            expected
        );
        assert_eq!(
            session.access_token_with_http(Arc::new(no_http)).await,
            Err(ChatGptAuthError::Revoked)
        );
    }
}

#[tokio::test]
async fn invalid_saved_client_id_is_rejected_before_grant_or_revocation_discovery() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let path = directory.path().join("account.lock");
    let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let mut invalid = record();
    invalid.issued_client_id = super::super::REJECTED_LEGACY_CLIENT_ID.into();
    invalid.account.as_mut().unwrap().issued_client_id = invalid.issued_client_id.clone();
    assert_eq!(invalid.validate(), Err(ChatGptAuthError::InvalidIdentity));
    *storage.record.lock().unwrap() = invalid.clone();
    assert_eq!(
        ChatGptSession::new(&invalid, storage.clone(), path).unwrap_err(),
        ChatGptAuthError::InvalidIdentity
    );
    assert_eq!(
        session.access_token_with_http(Arc::new(no_http)).await,
        Err(ChatGptAuthError::InvalidIdentity)
    );
    assert_eq!(
        session.sign_out_with_http(Arc::new(no_http)).await,
        Err(ChatGptAuthError::InvalidIdentity)
    );
    assert_eq!(storage.load().unwrap(), invalid);
}

#[tokio::test]
async fn interrupted_sign_out_can_resume_but_can_never_issue_access() {
    for remote_responded in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(if remote_responded { 2 } else { 0 });
        let path = directory.path().join("account.lock");
        let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
        let posts = Arc::new(AtomicUsize::new(0));
        let http = {
            let posts = posts.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                if !remote_responded {
                    // Simulate abrupt worker loss before it can contact the issuer.
                    panic!("simulated worker loss after the durable marker");
                }
                if request.method() == oauth2::http::Method::POST {
                    posts.fetch_add(1, Ordering::SeqCst);
                }
                std::future::ready(Ok(revocation_response(
                    request,
                    "one-use-refresh",
                    200,
                    Vec::new(),
                )))
            })
        };
        assert_eq!(
            session.sign_out_with_http(http).await,
            Err(ChatGptAuthError::Storage)
        );
        assert_eq!(posts.load(Ordering::SeqCst), usize::from(remote_responded));
        drop(session);

        let saved = storage.load().unwrap();
        assert_eq!(saved.state, ChatGptCredentialState::SigningOut);
        assert_eq!(saved.refresh_token.as_deref(), Some("one-use-refresh"));
        let reopened = ChatGptSession::new(&saved, storage.clone(), path).unwrap();
        assert_eq!(
            reopened.access_token_with_http(Arc::new(no_http)).await,
            Err(ChatGptAuthError::Revoked)
        );
        let resumed_http = Arc::new(|request| {
            std::future::ready(Ok(revocation_response(
                request,
                "one-use-refresh",
                200,
                Vec::new(),
            )))
        });
        // Only the successful terminal store can confirm the result to callers.
        assert_eq!(
            reopened.sign_out_with_http(resumed_http).await.unwrap(),
            ChatGptSignOut::RemoteConfirmed
        );
        assert_terminal(&storage.load().unwrap(), ChatGptSignOut::RemoteConfirmed);
    }
}

#[tokio::test]
async fn sign_out_continues_when_its_waiter_is_cancelled() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let path = directory.path().join("account.lock");
    let session = ChatGptSession::new(&record(), storage.clone(), path.clone()).unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let proceed = Arc::new(tokio::sync::Notify::new());
    let http = {
        let entered = entered.clone();
        let proceed = proceed.clone();
        Arc::new(move |request: oauth2::HttpRequest| {
            let entered = entered.clone();
            let proceed = proceed.clone();
            async move {
                if request.method() == oauth2::http::Method::POST {
                    entered.notify_one();
                    proceed.notified().await;
                }
                Ok(revocation_response(
                    request,
                    "one-use-refresh",
                    200,
                    Vec::new(),
                ))
            }
        })
    };
    let waiter = tokio::spawn(async move { session.sign_out_with_http(http).await });
    settle(entered.notified()).await;
    assert_eq!(
        storage.load().unwrap().state,
        ChatGptCredentialState::SigningOut
    );
    waiter.abort();
    assert!(settle(waiter).await.unwrap_err().is_cancelled());
    proceed.notify_one();
    let lock = wait_for_free_lock(&path).await;
    assert_terminal(&storage.load().unwrap(), ChatGptSignOut::RemoteConfirmed);
    drop(lock);
}

#[tokio::test]
async fn sign_out_during_refresh_revokes_the_replacement_or_marks_unknown_local_only() {
    for rotated in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let path = directory.path().join("account.lock");
        let session = ChatGptSession::new(&record(), storage.clone(), path).unwrap();
        let refresh_started = Arc::new(tokio::sync::Notify::new());
        let finish_refresh = Arc::new(tokio::sync::Notify::new());
        let refresh_http = {
            let refresh_started = refresh_started.clone();
            let finish_refresh = finish_refresh.clone();
            Arc::new(move |request| {
                let refresh_started = refresh_started.clone();
                let finish_refresh = finish_refresh.clone();
                async move {
                    refresh_started.notify_one();
                    finish_refresh.notified().await;
                    if rotated {
                        Ok(self::refresh_http(&AtomicUsize::new(0), request))
                    } else {
                        Err(ChatGptAuthError::Network)
                    }
                }
            })
        };
        let refresh_owner = session.clone();
        let refresh =
            tokio::spawn(async move { refresh_owner.access_token_with_http(refresh_http).await });
        settle(refresh_started.notified()).await;
        assert!(storage.load().unwrap().refresh_in_flight);
        // Studio fences publication before beginning to settle its in-flight work.
        session.revoke_local();
        finish_refresh.notify_one();
        let revoke_http = Arc::new(move |request| {
            assert!(
                rotated,
                "an ambiguous refresh must never revoke the old token"
            );
            std::future::ready(Ok(revocation_response(
                request,
                "rotated-refresh",
                200,
                Vec::new(),
            )))
        });
        let expected = if rotated {
            ChatGptSignOut::RemoteConfirmed
        } else {
            ChatGptSignOut::LocalOnly
        };
        let (result, refreshed) =
            settle(async { tokio::join!(session.sign_out_with_http(revoke_http), refresh) }).await;
        assert_eq!(result.unwrap(), expected);
        assert_eq!(refreshed.unwrap(), Err(ChatGptAuthError::Revoked));
        assert_terminal(&storage.load().unwrap(), expected);
    }
}

#[tokio::test]
async fn sign_out_without_a_refresh_token_is_local_only() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    storage.record.lock().unwrap().refresh_token = None;
    let session = ChatGptSession::new(
        &storage.load().unwrap(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    assert_eq!(
        session.sign_out_with_http(Arc::new(no_http)).await.unwrap(),
        ChatGptSignOut::LocalOnly
    );
    assert_terminal(&storage.load().unwrap(), ChatGptSignOut::LocalOnly);
}

#[tokio::test]
async fn pending_and_expired_nonrenewable_sessions_remain_valid_registrations() {
    let pending = ChatGptCredentialRecord::pending(
        "issued".into(),
        "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
    )
    .unwrap();
    assert_eq!(pending.state, ChatGptCredentialState::PendingVerification);
    assert!(pending.account.is_none());

    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    storage.record.lock().unwrap().refresh_token = None;
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    assert_eq!(
        session.access_token().await,
        Err(ChatGptAuthError::ReauthorizationRequired)
    );
    let saved = storage.record.lock().unwrap();
    assert_eq!(saved.state, ChatGptCredentialState::ReauthorizationRequired);
    assert_eq!(saved.account.as_ref().unwrap().subject, "fixture-sub");
    assert_eq!(
        saved.id_token.as_deref(),
        Some("retained-verified-id-token")
    );
}

struct FileStorage(std::path::PathBuf);
impl ChatGptCredentialStorage for FileStorage {
    fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
        let bytes = std::fs::read(&self.0).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => ChatGptAuthError::Revoked,
            _ => ChatGptAuthError::Storage,
        })?;
        serde_json::from_slice(&bytes).map_err(|_| ChatGptAuthError::Storage)
    }
    fn persist(
        &self,
        expected: &str,
        record: &ChatGptCredentialRecord,
    ) -> Result<(), ChatGptAuthError> {
        if self.load()?.credential_generation != expected {
            return Err(ChatGptAuthError::Revoked);
        }
        std::fs::write(
            &self.0,
            serde_json::to_vec(record).map_err(|_| ChatGptAuthError::Storage)?,
        )
        .map_err(|_| ChatGptAuthError::Storage)
    }
}

#[test]
fn cross_process_refresh_is_serialized() {
    fn run_owner(directory: &std::path::Path) {
        let storage = Arc::new(FileStorage(directory.join("credential.json")));
        let session =
            ChatGptSession::new(&record(), storage, directory.join("account.lock")).unwrap();
        let calls_path = directory.join("calls");
        let http = Arc::new(move |request| {
            let path = calls_path.clone();
            async move {
                use std::io::Write;
                let calls = AtomicUsize::new(0);
                let response = refresh_http(&calls, request);
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .unwrap();
                writeln!(file, "refresh").unwrap();
                Ok(response)
            }
        });
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                assert_eq!(
                    session.access_token_with_http(http).await.unwrap(),
                    "new-access"
                );
            });
    }

    const CHILD: &str = "PL_MODEL_AUTH_REFRESH_TEST_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        std::fs::write(std::path::Path::new(&path).join("child-ran"), b"yes").unwrap();
        run_owner(std::path::Path::new(&path));
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("credential.json"),
        serde_json::to_vec(&record()).unwrap(),
    )
    .unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "chatgpt::session::tests::cross_process_refresh_is_serialized",
        ])
        .env(CHILD, directory.path())
        .spawn()
        .unwrap();
    run_owner(directory.path());
    assert!(child.wait_with_output().unwrap().status.success());
    assert!(directory.path().join("child-ran").is_file());
    assert_eq!(
        std::fs::read_to_string(directory.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn signing_out_is_not_a_lease_in_another_process() {
    const CHILD: &str = "PL_MODEL_AUTH_SIGN_OUT_TEST_CHILD";
    if let Some(directory) = std::env::var_os(CHILD) {
        let directory = std::path::PathBuf::from(directory);
        let storage = Arc::new(FileStorage(directory.join("credential.json")));
        // A process may already hold a session constructed from a previous snapshot.
        let session =
            ChatGptSession::new(&record(), storage.clone(), directory.join("account.lock"))
                .unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                assert_eq!(
                    storage.load().unwrap().state,
                    ChatGptCredentialState::SigningOut
                );
                assert_eq!(
                    session.access_token_with_http(Arc::new(no_http)).await,
                    Err(ChatGptAuthError::Revoked)
                );
            });
        std::fs::write(directory.join("child-ran"), b"yes").unwrap();
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let mut saved = record();
    saved.expires_at = Some(now() + 3600);
    saved.state = ChatGptCredentialState::SigningOut;
    std::fs::write(
        directory.path().join("credential.json"),
        serde_json::to_vec(&saved).unwrap(),
    )
    .unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "chatgpt::session::tests::signing_out_is_not_a_lease_in_another_process",
        ])
        .env(CHILD, directory.path())
        .status()
        .unwrap();
    assert!(child.success());
    assert!(directory.path().join("child-ran").is_file());
    assert_eq!(
        FileStorage(directory.path().join("credential.json"))
            .load()
            .unwrap(),
        saved
    );
}

#[tokio::test]
async fn stale_sign_out_cannot_revoke_or_change_replaced_or_deleted_generation() {
    for replace in [true, false] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("account.lock");
        let payload = directory.path().join("credential.json");
        let old = record();
        std::fs::write(&payload, serde_json::to_vec(&old).unwrap()).unwrap();
        let storage = Arc::new(FileStorage(payload.clone()));
        let session = ChatGptSession::new(&old, storage.clone(), path.clone()).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        fs4::FileExt::try_lock(&lock).unwrap();
        let caller = session.clone();
        let sign_out =
            tokio::spawn(async move { caller.sign_out_with_http(Arc::new(no_http)).await });
        settle(async {
            while !session.inner.revoked.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await;

        let mut new = old;
        new.credential_generation = "new-generation".into();
        new.refresh_token = Some("new-generation-refresh".into());
        if replace {
            std::fs::write(&payload, serde_json::to_vec(&new).unwrap()).unwrap();
        } else {
            std::fs::remove_file(&payload).unwrap();
        }
        drop(lock);
        assert_eq!(
            settle(sign_out).await.unwrap(),
            Err(ChatGptAuthError::Revoked)
        );
        if replace {
            assert_eq!(storage.load().unwrap(), new);
        } else {
            assert!(!payload.exists());
        }
    }
}

#[tokio::test]
async fn refresh_id_token_requires_same_verified_subject() {
    use openidconnect::{
        PrivateSigningKey,
        core::{CoreEdDsaPrivateSigningKey, CoreJwsSigningAlgorithm},
    };
    const KEY: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIP7pMOiwZ7NV0btLR8wY2WhnPmxnJ0SIQie/6DbmIE7A\n-----END PRIVATE KEY-----";
    for changed_subject in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let storage = storage(0);
        let session = ChatGptSession::new(
            &record(),
            storage.clone(),
            directory.path().join("account.lock"),
        )
        .unwrap();
        let key = CoreEdDsaPrivateSigningKey::from_ed25519_pem(KEY, None).unwrap();
        let claims: openidconnect::IdTokenClaims<
            super::super::IdentityClaims,
            openidconnect::core::CoreGenderClaim,
        > = serde_json::from_value(json!({
            "iss": CHATGPT_ISSUER, "aud": ["fixture-client"],
            "sub": if changed_subject { "different-subject" } else { "fixture-sub" },
            "iat": now(), "exp": now() + 3600
        }))
        .unwrap();
        let signed =
            super::super::IdToken::new(claims, &key, CoreJwsSigningAlgorithm::EdDsa, None, None)
                .unwrap()
                .to_string();
        let jwks = json!({"keys": [key.as_verification_key()]});
        let calls = Arc::new(AtomicUsize::new(0));
        let http = {
            let calls = calls.clone();
            let signed = signed.clone();
            Arc::new(move |request: oauth2::HttpRequest| {
                let calls = calls.clone();
                let signed = signed.clone();
                let jwks = jwks.clone();
                async move {
                    let uri = request.uri().to_string();
                    let response = if uri == super::super::TOKEN {
                        let mut response = refresh_http(&calls, request);
                        let mut body: serde_json::Value =
                            serde_json::from_slice(response.body()).unwrap();
                        body["id_token"] = json!(signed);
                        *response.body_mut() = serde_json::to_vec(&body).unwrap();
                        return Ok(response);
                    } else if uri.ends_with("/.well-known/openid-configuration") {
                        json!({
                            "issuer": CHATGPT_ISSUER, "authorization_endpoint": super::super::AUTHORIZE,
                            "token_endpoint": super::super::TOKEN, "jwks_uri": "https://auth.openai.com/fixture-jwks",
                            "response_types_supported": ["code"], "subject_types_supported": ["public"],
                            "id_token_signing_alg_values_supported": ["EdDSA"]
                        })
                    } else {
                        assert_eq!(uri, "https://auth.openai.com/fixture-jwks");
                        jwks
                    };
                    Ok(oauth2::http::Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(serde_json::to_vec(&response).unwrap())
                        .unwrap())
                }
            })
        };
        let result = session.access_token_with_http(http).await;
        let saved = storage.record.lock().unwrap().clone();
        if changed_subject {
            assert_eq!(result, Err(ChatGptAuthError::InvalidIdentity));
            assert!(saved.refresh_in_flight);
            assert_eq!(
                saved.id_token.as_deref(),
                Some("retained-verified-id-token")
            );
        } else {
            assert_eq!(result.unwrap(), "new-access");
            assert_eq!(saved.id_token.as_deref(), Some(signed.as_str()));
            assert!(!saved.refresh_in_flight);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn refresh_definitely_not_sent_clears_marker_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let storage = storage(0);
    let session = ChatGptSession::new(
        &record(),
        storage.clone(),
        directory.path().join("account.lock"),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let http = {
        let calls = calls.clone();
        Arc::new(move |request| {
            let calls = calls.clone();
            async move {
                if calls.load(Ordering::SeqCst) == 0 {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Err(ChatGptAuthError::RequestNotSent)
                } else {
                    Ok(refresh_http(&calls, request))
                }
            }
        })
    };
    assert_eq!(
        session.access_token_with_http(http.clone()).await,
        Err(ChatGptAuthError::RequestNotSent)
    );
    assert!(!storage.record.lock().unwrap().refresh_in_flight);
    assert_eq!(
        session.access_token_with_http(http).await.unwrap(),
        "new-access"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
