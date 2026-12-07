use super::io::UpdateInstaller;
use super::*;
use pl_studio_update::{StudioUpdateAsset, StudioUpdateError};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

pub(super) enum CheckStep {
    Value(Result<StudioUpdateCheck, StudioUpdateError>),
    Panic,
}
pub(super) enum DownloadStep {
    Ready,
    Fail(StudioUpdateErrorCode),
    Panic,
    InvalidProgress,
    Wait(Arc<tokio::sync::Notify>),
}
pub(super) struct TestIo {
    checks: Mutex<VecDeque<CheckStep>>,
    downloads: Mutex<VecDeque<DownloadStep>>,
    calls: AtomicUsize,
    checked: tokio::sync::Notify,
    download_started: tokio::sync::Notify,
    live_downloads: AtomicUsize,
    path: std::path::PathBuf,
    installer: Arc<TestInstallerCalls>,
}
impl TestIo {
    async fn scripted_check(&self) -> Result<StudioUpdateCheck, StudioUpdateError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.checked.notify_one();
        let next = self.checks.lock().await.pop_front();
        match next {
            Some(CheckStep::Value(value)) => value,
            Some(CheckStep::Panic) => panic!("injected check panic"),
            None => Ok(StudioUpdateCheck::UpToDate),
        }
    }
    async fn scripted_download(
        &self,
        events: tokio::sync::mpsc::UnboundedSender<StudioUpdateEvent>,
        cancellation: StudioUpdateCancellation,
    ) -> Result<InstallerLease, StudioUpdateError> {
        struct Live<'a>(&'a AtomicUsize);
        impl Drop for Live<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        self.live_downloads.fetch_add(1, Ordering::SeqCst);
        self.download_started.notify_one();
        let _live = Live(&self.live_downloads);
        let step = self
            .downloads
            .lock()
            .await
            .pop_front()
            .expect("expected a scripted download");
        events
            .send(StudioUpdateEvent::Started { total: 100 })
            .unwrap();
        let error = match step {
            DownloadStep::Fail(code) => Some(code),
            DownloadStep::Panic => panic!("injected download panic"),
            DownloadStep::InvalidProgress => {
                events
                    .send(StudioUpdateEvent::Progress {
                        downloaded: 101,
                        total: 100,
                    })
                    .unwrap();
                cancellation.cancelled().await;
                Some(StudioUpdateErrorCode::Cancelled)
            }
            DownloadStep::Wait(release) => {
                tokio::select! {
                    _ = release.notified() => None,
                    _ = cancellation.cancelled() => Some(StudioUpdateErrorCode::Cancelled),
                }
            }
            DownloadStep::Ready => None,
        };
        if let Some(code) = error {
            let error = StudioUpdateError::new(code, "injected download failure");
            let _ = events.send(StudioUpdateEvent::Failed {
                code: error.code().as_str().into(),
                message: error.to_string(),
            });
            return Err(error);
        }
        events
            .send(StudioUpdateEvent::Progress {
                downloaded: 100,
                total: 100,
            })
            .unwrap();
        events.send(StudioUpdateEvent::Verifying).unwrap();
        Ok(Box::new(TestInstaller {
            _lease: std::fs::File::open(&self.path).unwrap(),
            calls: Arc::clone(&self.installer),
        }))
    }
}
impl UpdateIo for TestIo {
    fn check(&self) -> BoxFuture<'_, Result<StudioUpdateCheck, StudioUpdateError>> {
        Box::pin(self.scripted_check())
    }

    fn download(
        &self,
        _update: StudioUpdate,
        events: tokio::sync::mpsc::UnboundedSender<StudioUpdateEvent>,
        cancellation: StudioUpdateCancellation,
    ) -> BoxFuture<'_, Result<InstallerLease, StudioUpdateError>> {
        Box::pin(self.scripted_download(events, cancellation))
    }
}

struct TestInstaller {
    _lease: std::fs::File,
    calls: Arc<TestInstallerCalls>,
}

#[derive(Default)]
struct TestInstallerCalls {
    launch_succeeds: AtomicBool,
    launch: AtomicUsize,
    abort: AtomicUsize,
}

impl UpdateInstaller for TestInstaller {
    fn launch(&mut self) -> BoxFuture<'_, Result<(), StudioUpdateError>> {
        Box::pin(async {
            self.calls.launch.fetch_add(1, Ordering::SeqCst);
            if self.calls.launch_succeeds.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(StudioUpdateError::new(
                    StudioUpdateErrorCode::InstallerLaunchFailed,
                    "injected installer launch failure",
                ))
            }
        })
    }

    fn abort_install(&mut self) -> BoxFuture<'_, Result<(), StudioUpdateError>> {
        Box::pin(async {
            self.calls.abort.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn prepare_install<'a>(
        &'a mut self,
        _cancellation: &'a StudioUpdateCancellation,
    ) -> BoxFuture<'a, Result<(), StudioUpdateError>> {
        Box::pin(async { Ok(()) })
    }
}

fn update(version: &str) -> StudioUpdate {
    StudioUpdate {
        platform: pl_studio_update::StudioUpdatePlatform::WindowsX86_64,
        version: version.into(),
        published_at: 1,
        notes_url: "https://example.test/notes".into(),
        installer: StudioUpdateAsset {
            url: "https://example.test/setup.exe".into(),
            size: 100,
            sha256: "0".repeat(64),
            signature: "https://example.test/setup.exe.minisig".into(),
        },
    }
}
fn available(version: &str) -> CheckStep {
    CheckStep::Value(Ok(StudioUpdateCheck::Available(update(version))))
}
async fn fixture(
    checks: Vec<CheckStep>,
    downloads: Vec<DownloadStep>,
) -> Result<(tempfile::TempDir, StudioUpdateRuntime, Arc<TestIo>)> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("verified-installer");
    std::fs::write(&path, "test installer lease")?;
    let io = Arc::new(TestIo {
        checks: Mutex::new(checks.into()),
        downloads: Mutex::new(downloads.into()),
        calls: AtomicUsize::new(0),
        checked: tokio::sync::Notify::new(),
        download_started: tokio::sync::Notify::new(),
        live_downloads: AtomicUsize::new(0),
        path,
        installer: Arc::default(),
    });
    let owner =
        StudioUpdateRuntime::with_io(io.clone(), StudioUpdateStateSnapshot::idle(unix_seconds()));
    Ok((temp, owner, io))
}
async fn settle(owner: &StudioUpdateRuntime, io: &TestIo, calls: usize) {
    while io.calls.load(Ordering::SeqCst) < calls {
        tokio::time::timeout(std::time::Duration::from_secs(1), io.checked.notified())
            .await
            .expect("scheduled check did not start");
    }
    let round = owner.active.lock().await.clone();
    if let Some(round) = round {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), round.wait())
            .await
            .expect("update round did not finish");
    }
}
async fn download_started(io: &TestIo) {
    while io.live_downloads.load(Ordering::SeqCst) == 0 {
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            io.download_started.notified(),
        )
        .await
        .expect("download did not start");
    }
}
async fn next(owner: &StudioUpdateRuntime, io: &TestIo, calls: usize) {
    tokio::time::advance(CHECK_INTERVAL).await;
    settle(owner, io, calls).await;
}

#[tokio::test]
async fn updater_errors_and_panics_never_end_the_twenty_minute_loop() -> Result<()> {
    let (_temp, owner, io) = fixture(
        vec![
            CheckStep::Value(Err(StudioUpdateError::new(
                StudioUpdateErrorCode::Network,
                "offline",
            ))),
            CheckStep::Value(Err(StudioUpdateError::new(
                StudioUpdateErrorCode::InvalidManifest,
                "invalid manifest",
            ))),
            CheckStep::Panic,
            available("2.0.0"),
            available("2.0.0"),
            available("2.0.0"),
            available("2.0.0"),
            available("2.0.0"),
        ],
        vec![
            DownloadStep::Fail(StudioUpdateErrorCode::Network),
            DownloadStep::Fail(StudioUpdateErrorCode::SignatureInvalid),
            DownloadStep::Panic,
            DownloadStep::InvalidProgress,
            DownloadStep::Ready,
        ],
    )
    .await?;
    tokio::time::pause();
    let stop = StudioUpdateCancellation::new();
    let task = tokio::spawn({
        let owner = owner.clone();
        let stop = stop.clone();
        async move { owner.run_automatic(stop).await }
    });
    settle(&owner, &io, 1).await;
    assert!(matches!(
        owner.read().await.activity,
        StudioUpdateActivity::CheckFailed(_)
    ));
    tokio::time::advance(CHECK_INTERVAL - std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(io.calls.load(Ordering::SeqCst), 1);
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    settle(&owner, &io, 2).await;
    for calls in 3..=8 {
        next(&owner, &io, calls).await;
        assert_eq!(io.live_downloads.load(Ordering::SeqCst), 0);
        assert!(!task.is_finished());
    }
    assert_eq!(
        owner.read().await.ready_update.unwrap().update.version,
        "2.0.0"
    );
    stop.cancel();
    task.await?;
    assert!(owner.active.lock().await.is_none());
    Ok(())
}

#[tokio::test]
async fn updater_retains_ready_lease_across_failures_and_replaces_only_after_verification()
-> Result<()> {
    let (_temp, owner, io) = fixture(
        vec![
            available("2.0.0"),
            available("2.0.0"),
            available("1.5.0"),
            available("3.0.0"),
            available("3.0.0"),
        ],
        vec![
            DownloadStep::Ready,
            DownloadStep::Fail(StudioUpdateErrorCode::Network),
            DownloadStep::Ready,
        ],
    )
    .await?;
    tokio::time::pause();
    let stop = StudioUpdateCancellation::new();
    let task = tokio::spawn({
        let owner = owner.clone();
        let stop = stop.clone();
        async move { owner.run_automatic(stop).await }
    });
    settle(&owner, &io, 1).await;
    for calls in 2..=4 {
        next(&owner, &io, calls).await;
        let state = owner.read().await;
        assert_eq!(state.ready_update.unwrap().update.version, "2.0.0");
        assert_eq!(
            owner
                .prepared
                .lock()
                .await
                .installer
                .as_ref()
                .unwrap()
                .0
                .update
                .version,
            "2.0.0"
        );
    }
    assert!(matches!(
        owner.read().await.activity,
        StudioUpdateActivity::InstallFailed(_)
    ));
    next(&owner, &io, 5).await;
    assert_eq!(
        owner.read().await.ready_update.unwrap().update.version,
        "3.0.0"
    );
    assert!(
        io.downloads.lock().await.is_empty(),
        "same/older versions must not download"
    );
    stop.cancel();
    task.await?;
    Ok(())
}

#[tokio::test]
async fn updater_cancel_only_stops_this_round_and_shutdown_joins_the_next_one() -> Result<()> {
    let release = Arc::new(tokio::sync::Notify::new());
    let (_temp, owner, io) = fixture(
        vec![available("2.0.0"), available("2.0.0")],
        vec![
            DownloadStep::Wait(release.clone()),
            DownloadStep::Wait(release),
        ],
    )
    .await?;
    tokio::time::pause();
    let stop = StudioUpdateCancellation::new();
    let task = tokio::spawn({
        let owner = owner.clone();
        let stop = stop.clone();
        async move { owner.run_automatic(stop).await }
    });
    download_started(&io).await;
    assert_eq!(io.live_downloads.load(Ordering::SeqCst), 1);
    owner.cancel_current().await?;
    assert_eq!(io.live_downloads.load(Ordering::SeqCst), 0);
    assert!(!task.is_finished());
    tokio::time::advance(CHECK_INTERVAL).await;
    download_started(&io).await;
    assert_eq!(io.calls.load(Ordering::SeqCst), 2);
    assert_eq!(io.live_downloads.load(Ordering::SeqCst), 1);
    stop.cancel();
    task.await?;
    assert_eq!(io.live_downloads.load(Ordering::SeqCst), 0);
    assert!(owner.active.lock().await.is_none());
    Ok(())
}

#[tokio::test]
async fn updater_manual_preparation_joins_only_current_round_and_pins_its_version() -> Result<()> {
    let release = Arc::new(tokio::sync::Notify::new());
    let (_temp, owner, io) = fixture(
        vec![available("2.0.0")],
        vec![DownloadStep::Wait(release.clone())],
    )
    .await?;
    tokio::time::pause();
    let stop = StudioUpdateCancellation::new();
    let task = tokio::spawn({
        let owner = owner.clone();
        let stop = stop.clone();
        async move { owner.run_automatic(stop).await }
    });
    download_started(&io).await;
    let selection = StudioUpdateCancellation::new();
    let manual = tokio::spawn({
        let owner = owner.clone();
        let selection = selection.clone();
        async move { owner.prepare_selected(0, "2.0.0", selection).await }
    });
    tokio::task::yield_now().await;
    release.notify_one();
    assert_eq!(
        manual.await??,
        StudioUpdatePreparationResult::Ready {
            version: "2.0.0".into()
        }
    );
    assert!(
        !task.is_finished(),
        "preparation completion never waits for scheduler exit"
    );
    tokio::time::advance(CHECK_INTERVAL).await;
    tokio::task::yield_now().await;
    assert_eq!(
        io.calls.load(Ordering::SeqCst),
        1,
        "selected installer cannot be replaced before exit"
    );
    selection.cancel();
    next(&owner, &io, 2).await;
    stop.cancel();
    task.await?;
    Ok(())
}

#[tokio::test]
async fn updater_selecting_retained_ready_cancels_new_candidate_and_preserves_target() -> Result<()>
{
    let release = Arc::new(tokio::sync::Notify::new());
    let (_temp, owner, io) = fixture(
        vec![available("2.0.0"), available("3.0.0")],
        vec![DownloadStep::Ready, DownloadStep::Wait(release)],
    )
    .await?;
    tokio::time::pause();
    let stop = StudioUpdateCancellation::new();
    let task = tokio::spawn({
        let owner = owner.clone();
        let stop = stop.clone();
        async move { owner.run_automatic(stop).await }
    });
    settle(&owner, &io, 1).await;
    tokio::time::advance(CHECK_INTERVAL).await;
    download_started(&io).await;
    assert_eq!(
        owner
            .prepare_selected(0, "2.0.0", StudioUpdateCancellation::new())
            .await?,
        StudioUpdatePreparationResult::Ready {
            version: "2.0.0".into()
        }
    );
    assert_eq!(io.live_downloads.load(Ordering::SeqCst), 0);
    assert_eq!(
        owner.read().await.ready_update.unwrap().update.version,
        "2.0.0"
    );
    stop.cancel();
    task.await?;
    Ok(())
}

#[tokio::test]
async fn updater_topics_fan_out_committed_state_and_late_reads_share_the_same_revision()
-> Result<()> {
    let (_temp, owner, _io) = fixture(vec![available("2.0.0")], vec![]).await?;
    let mut first = owner.subscribe();
    let mut second = owner.subscribe();
    owner
        .check_cancellable(&StudioUpdateCancellation::new())
        .await?;
    assert!(first.has_changed()?);
    assert!(second.has_changed()?);
    let revision = owner.read().await.revision();
    assert_eq!(*first.borrow_and_update(), revision);
    assert_eq!(*second.borrow_and_update(), revision);
    drop(first);
    owner
        .check_cancellable(&StudioUpdateCancellation::new())
        .await?;
    assert!(second.has_changed()?);
    assert_eq!(*second.borrow_and_update(), owner.read().await.revision());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn updater_waking_after_missed_ticks_does_not_burst_or_overlap() {
    let stop = StudioUpdateCancellation::new();
    let count = Arc::new(AtomicUsize::new(0));
    let (entered, mut entries) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn({
        let stop = stop.clone();
        let count = count.clone();
        async move {
            schedule(&stop, || {
                let count = count.clone();
                let entered = entered.clone();
                async move {
                    let n = count.fetch_add(1, Ordering::SeqCst);
                    entered.send(n).unwrap();
                    if n == 0 {
                        tokio::time::sleep(CHECK_INTERVAL * 4).await;
                    }
                }
            })
            .await;
        }
    });
    assert_eq!(entries.recv().await, Some(0));
    tokio::time::advance(CHECK_INTERVAL * 4).await;
    assert_eq!(entries.recv().await, Some(1));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(count.load(Ordering::SeqCst), 2);
    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn updater_stale_selection_is_a_command_failure_and_leaves_no_failed_resource_owner()
-> Result<()> {
    let (_temp, owner, _io) = fixture(vec![], vec![]).await?;
    let result = owner
        .prepare_selected(0, "no-longer-available", StudioUpdateCancellation::new())
        .await?;
    assert!(
        matches!(result, StudioUpdatePreparationResult::Failed { error } if error.code == "conflict")
    );
    assert!(owner.active.lock().await.is_none());
    assert!(owner.prepared.lock().await.selection().is_none());
    owner
        .check_cancellable(&StudioUpdateCancellation::new())
        .await?;
    assert!(matches!(
        owner.read().await.activity,
        StudioUpdateActivity::UpToDate(_)
    ));
    Ok(())
}

#[tokio::test]
async fn installer_handoff_consumes_only_the_frozen_selection_and_survives_abort() -> Result<()> {
    let (_temp, owner, io) = fixture(vec![available("2.0.0")], vec![DownloadStep::Ready]).await?;
    io.installer.launch_succeeds.store(true, Ordering::SeqCst);
    let selection = StudioUpdateCancellation::new();
    owner.check_cancellable(&selection).await?;
    assert_eq!(
        owner
            .prepare_selected(0, "2.0.0", selection.clone())
            .await?,
        StudioUpdatePreparationResult::Ready {
            version: "2.0.0".into()
        }
    );
    assert_eq!(owner.launch_ready_on_exit("3.0.0").await?, None);
    assert_eq!(io.installer.launch.load(Ordering::SeqCst), 0);

    let (first, repeated) = tokio::join!(
        owner.launch_ready_on_exit("2.0.0"),
        owner.launch_ready_on_exit("2.0.0"),
    );
    assert_eq!(first?, Some("2.0.0".into()));
    assert_eq!(repeated?, Some("2.0.0".into()));
    selection.cancel();
    owner.abort_cancelled_installation().await?;
    owner.abort_installation().await?;
    assert_eq!(owner.launch_ready_on_exit("3.0.0").await?, None);
    assert_eq!(io.installer.launch.load(Ordering::SeqCst), 1);
    assert_eq!(io.installer.abort.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn cancelled_or_failed_handoff_does_not_report_a_launch() -> Result<()> {
    for cancel in [true, false] {
        let (_temp, owner, io) =
            fixture(vec![available("2.0.0")], vec![DownloadStep::Ready]).await?;
        let selection = StudioUpdateCancellation::new();
        owner.check_cancellable(&selection).await?;
        assert!(matches!(
            owner
                .prepare_selected(0, "2.0.0", selection.clone())
                .await?,
            StudioUpdatePreparationResult::Ready { .. }
        ));
        if cancel {
            selection.cancel();
            assert_eq!(owner.launch_ready_on_exit("2.0.0").await?, None);
            assert_eq!(io.installer.launch.load(Ordering::SeqCst), 0);
        } else {
            let error = owner.launch_ready_on_exit("2.0.0").await.unwrap_err();
            assert_eq!(
                error.downcast_ref::<StudioUpdateError>().unwrap().code(),
                StudioUpdateErrorCode::InstallerLaunchFailed
            );
            assert_eq!(io.installer.launch.load(Ordering::SeqCst), 1);
        }
        owner.abort_installation().await?;
        assert_eq!(io.installer.abort.load(Ordering::SeqCst), 1);
        assert_eq!(owner.launch_ready_on_exit("2.0.0").await?, None);
    }
    Ok(())
}

#[tokio::test]
async fn updater_imports_installation_failure_before_bootstrap_and_keeps_it_through_first_check() {
    let (_temp, owner, _io) = fixture(
        vec![CheckStep::Value(Ok(StudioUpdateCheck::UpToDate))],
        vec![],
    )
    .await
    .unwrap();
    let observation = crate::UpdaterObservation::open(
        owner.clone(),
        "runtime-epoch".into(),
        pl_lifecycle::CancellationToken::new(),
        pl_lifecycle::CancellationToken::new(),
    );
    let initial = observation.next().await.unwrap().unwrap();
    assert_eq!(initial.revision, 0);
    assert_eq!(initial.revision, initial.state.revision());
    assert!(initial.state.installation_error.is_none());
    let mut updates = owner.subscribe();
    owner
        .record_installation_failure("PackageKit installation failed".into())
        .await
        .unwrap();
    let baseline = owner.read().await;
    assert_eq!(baseline.revision(), 1);
    assert!(updates.has_changed().unwrap());
    assert_eq!(*updates.borrow_and_update(), baseline.revision());
    assert_eq!(
        baseline.installation_error.as_ref().unwrap().message,
        "PackageKit installation failed"
    );
    let imported = observation.next().await.unwrap().unwrap();
    assert_eq!(imported.owner_epoch, "runtime-epoch");
    assert_eq!(imported.revision, baseline.revision());
    assert_eq!(imported.state, baseline);
    observation.close().await.unwrap();
    // Closing this reader must not stop the business Owner's next round.
    owner
        .check_cancellable(&StudioUpdateCancellation::new())
        .await
        .unwrap();
    let checked = owner.read().await;
    assert!(matches!(
        checked.activity,
        StudioUpdateActivity::UpToDate(_)
    ));
    assert!(checked.revision() > baseline.revision());
    assert_eq!(checked.installation_error, baseline.installation_error);
    assert!(
        owner
            .record_installation_failure("late receipt".into())
            .await
            .is_err()
    );
    assert_eq!(owner.read().await, checked);
}

#[tokio::test]
async fn repeated_startup_receipts_only_publish_when_the_public_error_changes() {
    let (_temp, owner, _io) = fixture(vec![], vec![]).await.unwrap();
    let mut updates = owner.subscribe();
    owner
        .record_installation_failure("first receipt".into())
        .await
        .unwrap();
    let first = owner.read().await;
    assert_eq!(first.revision(), 1);
    assert_eq!(*updates.borrow_and_update(), 1);

    owner
        .record_installation_failure("first receipt".into())
        .await
        .unwrap();
    assert_eq!(owner.read().await, first);
    assert!(!updates.has_changed().unwrap());

    owner
        .record_installation_failure("replacement receipt".into())
        .await
        .unwrap();
    let replacement = owner.read().await;
    assert!(matches!(
        replacement.activity,
        StudioUpdateActivity::Idle(_)
    ));
    assert_eq!(replacement.revision(), 2);
    assert_eq!(
        replacement.installation_error.as_ref().unwrap().message,
        "replacement receipt"
    );
    assert!(updates.has_changed().unwrap());
    assert_eq!(*updates.borrow_and_update(), replacement.revision());
}
