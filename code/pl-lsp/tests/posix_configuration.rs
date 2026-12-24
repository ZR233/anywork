use futures::future::BoxFuture;
use pl_lsp::{
    host::{
        LspHostBackend, LspHostError, LspHostFileStat, LspHostProcess, LspHostProcessExit,
        LspHostSpawnRequest, LspPathStyle,
    },
    runtime::{LspLifecyclePhase, LspRuntimeError, LspRuntimeRegistry},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, oneshot};

const ROOT: &str = "/remote/project";
const DIRECTORY: &str = "/remote/project/.anywork/lsp";
const DOCUMENT: &str = "/remote/project/.anywork/lsp/rust.toml";
const MANIFEST: &str = "/remote/project/Cargo.toml";
const CONFIG: &[u8] = b"schema_version = 1\nid = 'rust'\ncommand = 'fixture'\nlanguage_ids = ['rust']\ndetection = ['Cargo.toml']\n";

#[derive(Debug, Default)]
struct PosixFiles {
    configured: AtomicBool,
    observed: Mutex<Vec<String>>,
    process: Mutex<Option<LspHostProcess>>,
}

impl PosixFiles {
    fn record(&self, operation: &str, path: &Path) -> String {
        let path = path.to_string_lossy().into_owned();
        self.observed
            .lock()
            .unwrap()
            .push(format!("{operation}:{path}"));
        path
    }
}

impl LspHostBackend for PosixFiles {
    fn path_style(&self) -> LspPathStyle {
        LspPathStyle::Posix
    }

    fn identity(&self) -> String {
        "posix-configuration-fixture".into()
    }

    fn join_path(&self, base: &Path, path: &str) -> Result<PathBuf, LspHostError> {
        Ok(format!(
            "{}/{path}",
            base.display().to_string().trim_end_matches('/')
        )
        .into())
    }

    fn read_file<'a>(
        &'a self,
        path: &'a Path,
        _: u64,
    ) -> BoxFuture<'a, Result<Vec<u8>, LspHostError>> {
        Box::pin(async move {
            let path = self.record("read", path);
            if path == DOCUMENT {
                Ok(CONFIG.to_vec())
            } else {
                Err(LspHostError::new(format!(
                    "unexpected document path: {path}"
                )))
            }
        })
    }

    fn stat<'a>(
        &'a self,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<Option<LspHostFileStat>, LspHostError>> {
        Box::pin(async move {
            let path = self.record("stat", path);
            Ok(match path.as_str() {
                DIRECTORY if self.configured.load(Ordering::SeqCst) => Some(LspHostFileStat {
                    is_file: false,
                    byte_size: 0,
                }),
                MANIFEST => Some(LspHostFileStat {
                    is_file: true,
                    byte_size: 1,
                }),
                _ => None,
            })
        })
    }

    fn list_directory<'a>(
        &'a self,
        path: &'a Path,
        _: usize,
    ) -> BoxFuture<'a, Result<Vec<String>, LspHostError>> {
        Box::pin(async move {
            let path = self.record("list", path);
            if path == DIRECTORY {
                Ok(vec!["rust.toml".into()])
            } else {
                Err(LspHostError::new(format!(
                    "unexpected directory path: {path}"
                )))
            }
        })
    }

    fn spawn<'a>(
        &'a self,
        _: LspHostSpawnRequest,
    ) -> BoxFuture<'a, Result<LspHostProcess, LspHostError>> {
        Box::pin(async {
            self.process
                .lock()
                .unwrap()
                .take()
                .ok_or_else(|| LspHostError::new("fixture server launch reached"))
        })
    }
}

#[tokio::test]
async fn unconfirmed_client_exit_keeps_its_partition_without_blocking_other_cleanup() {
    client_exit_during_shutdown(Err(LspHostError::new(
        "fixture cannot confirm process exit",
    )))
    .await;
}

#[tokio::test]
async fn confirmed_client_exit_releases_its_partition_on_the_same_shutdown() {
    client_exit_during_shutdown(Ok(LspHostProcessExit { exit_code: Some(0) })).await;
}

async fn client_exit_during_shutdown(exit: Result<LspHostProcessExit, LspHostError>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        let registry = LspRuntimeRegistry::new();
        let active_executor = pl_remote_helper::Executor::local().unwrap();
        let independent_executor = pl_remote_helper::Executor::local().unwrap();
        let active = registry.execution_scope_for(&active_executor).unwrap();
        let independent = registry.execution_scope_for(&independent_executor).unwrap();
        let root = Path::new(ROOT);

        let (confirm_exit, process_exit) = oneshot::channel();
        let terminating = Arc::new(Notify::new());
        let signal = terminating.clone();
        // No stdio means initialization fails immediately. The member then
        // requests termination, but only the controlled host wait can prove exit.
        let process = LspHostProcess::new(
            None,
            None,
            None,
            async move { process_exit.await.unwrap() },
            move || Box::pin(async move { signal.notify_one() }),
        );
        let active_host = Arc::new(PosixFiles {
            configured: AtomicBool::new(true),
            process: Mutex::new(Some(process)),
            ..Default::default()
        });
        let independent_host = Arc::new(PosixFiles {
            configured: AtomicBool::new(true),
            ..Default::default()
        });
        let active_lease = active
            .acquire_workspace(root, Some(active_host), None)
            .await
            .unwrap();
        let independent_lease = independent
            .acquire_workspace(root, Some(independent_host), None)
            .await
            .unwrap();
        independent_lease.wait_initialized().await.unwrap();
        assert_eq!(independent.snapshots_for_workspace(root).await.len(), 1);
        terminating.notified().await;
        active_executor.close().await.unwrap();

        let mut updates = registry.subscribe();
        let owner = registry.clone();
        let shutdown = tokio::spawn(async move { owner.shutdown().await });
        while !independent.snapshots_for_workspace(root).await.is_empty() {
            updates.recv().await.unwrap();
        }
        assert!(independent_lease.is_closed());
        assert!(!shutdown.is_finished());
        let expected_error = exit.as_ref().err().map(ToString::to_string);
        confirm_exit.send(exit).unwrap();

        let result = shutdown.await.unwrap();
        if let Some(expected_error) = expected_error {
            let LspRuntimeError::ReleaseUnconfirmed {
                issues,
                disconnected_process_executor: None,
            } = result.unwrap_err()
            else {
                panic!("a retained client must prevent a released outcome");
            };
            assert!(issues.iter().any(|issue| {
                std::error::Error::source(issue.as_ref())
                    .and_then(|source| source.downcast_ref::<LspHostError>())
                    .is_some_and(|source| source.to_string() == expected_error)
            }));
            assert!(!active.snapshots_for_workspace(root).await.is_empty());
            assert!(matches!(
                active_lease.retire_user(Some(&active_executor)).await,
                Err(LspRuntimeError::ReleaseUnconfirmed { .. })
            ));
        } else {
            result.unwrap();
            assert!(active.snapshots_for_workspace(root).await.is_empty());
            active_lease.close().await.unwrap();
        }
        independent_executor.close().await.unwrap();
    })
    .await
    .expect("independent reclamation and release reporting must finish");
}

#[tokio::test]
async fn running_workspace_rescans_configuration_using_target_paths() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let host = Arc::new(PosixFiles::default());
        let registry = LspRuntimeRegistry::new();
        let root = Path::new(ROOT);
        let lease = registry
            .acquire_workspace(root, Some(host.clone()), None)
            .await
            .unwrap();
        lease.wait_initialized().await.unwrap();
        assert!(registry.snapshots_for_workspace(root).await.is_empty());

        host.configured.store(true, Ordering::SeqCst);
        registry.notify_file_changed(Path::new(DOCUMENT)).await;
        lease.wait_initialized().await.unwrap();
        let snapshots = registry.snapshots_for_workspace(root).await;
        assert_eq!(snapshots.len(), 1, "{snapshots:?}");
        assert_eq!(snapshots[0].id, "rust");
        assert_eq!(snapshots[0].configuration_path.as_deref(), Some(DOCUMENT));
        assert_eq!(snapshots[0].phase, LspLifecyclePhase::Failed);
        assert!(
            snapshots[0]
                .availability_message
                .as_deref()
                .unwrap()
                .contains("fixture server launch reached")
        );
        let observed = host.observed.lock().unwrap().clone();
        for expected in [
            format!("stat:{DIRECTORY}"),
            format!("list:{DIRECTORY}"),
            format!("read:{DOCUMENT}"),
            format!("stat:{MANIFEST}"),
        ] {
            assert!(
                observed.contains(&expected),
                "missing {expected}: {observed:?}"
            );
        }
        host.configured.store(false, Ordering::SeqCst);
        registry.notify_file_deleted(Path::new(DOCUMENT)).await;
        lease.wait_initialized().await.unwrap();
        assert!(registry.snapshots_for_workspace(root).await.is_empty());
        lease.close().await.unwrap();
        registry.shutdown().await.unwrap();
    })
    .await
    .expect("configuration scan did not finish");
}
