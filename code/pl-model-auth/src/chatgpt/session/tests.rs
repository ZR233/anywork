use super::*;
use serde_json::json;
use std::sync::atomic::AtomicUsize;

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
        if current.registration_id != expected {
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
        schema_version: 1,
        registration_id: "fixture-generation".into(),
        account: ChatGptAccountInfo {
            issuer: CHATGPT_ISSUER.into(),
            subject: "fixture-sub".into(),
            client_id: "fixture-client".into(),
            email: None,
            plan_usage_enabled: true,
            codex: None,
        },
        ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
        access_token: "old-access".into(),
        refresh_token: "one-use-refresh".into(),
        id_token: "retained-verified-id-token".into(),
        scopes: vec![DIRECT_SCOPE.into()],
        expires_at: now() - 1,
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
    assert_eq!(storage.reads.load(Ordering::SeqCst), 2);
    let stored = storage.record.lock().unwrap();
    assert_eq!(stored.refresh_token, "rotated-refresh");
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
    assert_eq!(storage.reads.load(Ordering::SeqCst), 1);
    assert_eq!(storage.writes.load(Ordering::SeqCst), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // A later request is independent: it strictly re-reads instead of reusing the merged outcome.
    assert_eq!(
        session.access_token_with_http(http.clone()).await.unwrap(),
        "new-access"
    );
    assert_eq!(storage.reads.load(Ordering::SeqCst), 2);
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
    assert_eq!(stored.access_token, "new-access");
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
async fn revoking_during_a_rotation_never_publishes_the_rotated_record() {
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
    session.revoke();
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .expect("the revoked turn ends")
            .unwrap(),
        Err(ChatGptAuthError::Revoked)
    );
    let stored = storage.record.lock().unwrap().clone();
    assert!(stored.refresh_in_flight);
    assert_eq!(stored.access_token, "old-access");
    assert_eq!(storage.writes.load(Ordering::SeqCst), 1);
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
    storage.record.lock().unwrap().expires_at = now() + 20;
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
    session.revoke();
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
    assert_eq!(stored.access_token, "old-access");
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
    assert_eq!(storage.inner.reads.load(Ordering::SeqCst), 1);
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
    storage.record.lock().unwrap().expires_at = now() + 3600;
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
    storage.record.lock().unwrap().expires_at = now() + 3600;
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
