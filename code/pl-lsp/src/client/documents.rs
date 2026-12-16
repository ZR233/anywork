use std::path::{Path, PathBuf};
use std::sync::Arc;

use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, Position, Range, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentItem, TextDocumentSyncCapability, TextDocumentSyncKind,
    TextDocumentSyncSaveOptions, Uri, VersionedTextDocumentIdentifier,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

use super::connection::LspClient;
use super::uri::parse_uri;
use crate::runtime::{LspResult, LspRuntimeError};

const MAX_FILE_SIZE_BYTES: u64 = 10_000_000;

#[derive(Debug, Clone, Copy)]
pub(super) struct DocumentSync {
    open_close: bool,
    change: TextDocumentSyncKind,
    save_include_text: Option<bool>,
}

impl Default for DocumentSync {
    fn default() -> Self {
        Self {
            open_close: false,
            change: TextDocumentSyncKind::NONE,
            save_include_text: None,
        }
    }
}

impl DocumentSync {
    pub(super) fn from_capability(capability: Option<&TextDocumentSyncCapability>) -> Self {
        match capability {
            Some(TextDocumentSyncCapability::Kind(change)) => Self {
                open_close: *change != TextDocumentSyncKind::NONE,
                change: *change,
                save_include_text: None,
            },
            Some(TextDocumentSyncCapability::Options(options)) => Self {
                open_close: options.open_close.unwrap_or(false),
                change: options.change.unwrap_or(TextDocumentSyncKind::NONE),
                save_include_text: match options.save.as_ref() {
                    Some(TextDocumentSyncSaveOptions::Supported(true)) => Some(false),
                    Some(TextDocumentSyncSaveOptions::SaveOptions(options)) => {
                        Some(options.include_text.unwrap_or(false))
                    }
                    _ => None,
                },
            },
            None => Self::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct OpenDocument {
    uri: Uri,
    version: i32,
    content: String,
    pending_save: bool,
}

impl LspClient {
    /// Serializes one document's update, delete and recreate order. Only this
    /// document's slow read and its outbound notifications are serialized; other
    /// documents keep synchronizing in parallel.
    async fn lock_document(&self, path: &Path) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .document_locks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // An entry nobody references can never be waited on again, so it is
            // dropped. A lock still referenced by a waiter stays, so every waiter
            // queues behind the same instance instead of racing a fresh one.
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
            locks
                .entry(path.to_path_buf())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        lock.lock_owned().await
    }

    fn negotiated_sync(&self) -> LspResult<DocumentSync> {
        self.negotiated_document_sync
            .read()
            .map(|sync| *sync)
            .map_err(|_| LspRuntimeError::Unavailable("LSP document sync state is poisoned".into()))
    }

    async fn opened_document(&self, path: &Path) -> Option<OpenDocument> {
        self.opened_files.lock().await.get(path).cloned()
    }

    async fn opened_paths_under(&self, path: &Path) -> Vec<PathBuf> {
        self.opened_files
            .lock()
            .await
            .keys()
            .filter(|opened| opened.starts_with(path))
            .cloned()
            .collect()
    }

    /// Records progress on the live entry only. A connection shutdown may have
    /// cleared the map while this document was notifying; it must not be revived.
    async fn commit_document(&self, path: &Path, document: &OpenDocument) {
        let mut documents = self.opened_files.lock().await;
        if let Some(opened) = documents.get_mut(path) {
            *opened = document.clone();
        }
    }

    pub(crate) async fn open_document(&self, path: &Path, uri: &str) -> LspResult<()> {
        let _document = self.lock_document(path).await;
        self.synchronize_document_locked(path, Some(uri)).await
    }

    /// Requires this document's lock. The shared document map is never held across
    /// a disk read or an outbound notification.
    async fn synchronize_document_locked(&self, path: &Path, uri: Option<&str>) -> LspResult<()> {
        let Some(mut document) = self.opened_document(path).await else {
            let Some(uri) = uri else {
                return Ok(());
            };
            return self.open_new_document(path, uri).await;
        };
        // Reading and publishing share this document's order, so an older disk read
        // cannot overwrite a newer version.
        let content = self.read_document(path).await?;
        let sync = self.negotiated_sync()?;
        self.diagnostics.restore_file(path).await;
        if document.content != content {
            if sync.change != TextDocumentSyncKind::NONE {
                let next_version = document.version + 1;
                self.notify(
                    "textDocument/didChange",
                    document_change(&document, next_version, &content, sync.change),
                )
                .await?;
                document.version = next_version;
            }
            document.content = content;
            document.pending_save = sync.save_include_text.is_some();
            self.commit_document(path, &document).await;
        }
        // These are disk snapshots, so a changed document is already saved.
        // Keep a failed save pending without replaying a successful change.
        if document.pending_save {
            self.notify(
                "textDocument/didSave",
                DidSaveTextDocumentParams {
                    text_document: TextDocumentIdentifier {
                        uri: document.uri.clone(),
                    },
                    text: sync
                        .save_include_text
                        .filter(|include| *include)
                        .map(|_| document.content.clone()),
                },
            )
            .await?;
            document.pending_save = false;
            self.commit_document(path, &document).await;
        }
        Ok(())
    }

    async fn open_new_document(&self, path: &Path, uri: &str) -> LspResult<()> {
        let content = self.read_document(path).await?;
        let sync = self.negotiated_sync()?;
        let language_id = self.server.language_for_path(path).unwrap_or("text");
        let uri = parse_uri(uri)?;
        self.diagnostics.restore_file(path).await;
        if sync.open_close {
            self.notify(
                "textDocument/didOpen",
                DidOpenTextDocumentParams {
                    text_document: TextDocumentItem {
                        uri: uri.clone(),
                        language_id: language_id.to_string(),
                        version: 1,
                        text: content.clone(),
                    },
                },
            )
            .await?;
        }
        self.opened_files.lock().await.insert(
            path.to_path_buf(),
            OpenDocument {
                uri,
                version: 1,
                content,
                pending_save: false,
            },
        );
        Ok(())
    }

    /// Requires this document's lock.
    async fn close_document_locked(&self, path: &Path) -> LspResult<()> {
        let Some(document) = self.opened_document(path).await else {
            return Ok(());
        };
        if self.negotiated_sync()?.open_close {
            self.notify(
                "textDocument/didClose",
                DidCloseTextDocumentParams {
                    text_document: TextDocumentIdentifier {
                        uri: document.uri.clone(),
                    },
                },
            )
            .await?;
        }
        self.opened_files.lock().await.remove(path);
        Ok(())
    }

    pub(crate) async fn refresh_document(&self, path: &Path) -> LspResult<()> {
        let paths = self.opened_paths_under(path).await;
        let mut failure = None;
        for path in paths {
            let result = self.refresh_opened_document(&path).await;
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    async fn refresh_opened_document(&self, path: &Path) -> LspResult<()> {
        let _document = self.lock_document(path).await;
        let is_file = if let Some(host) = &self.host {
            host.stat(path)
                .await
                .map_err(|error| LspRuntimeError::Unavailable(error.to_string()))?
                .is_some_and(|stat| stat.is_file)
        } else {
            match tokio::fs::metadata(path).await {
                Ok(metadata) => metadata.is_file(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            }
        };
        if is_file {
            self.synchronize_document_locked(path, None).await
        } else {
            self.diagnostics.delete_path(path).await;
            self.close_document_locked(path).await
        }
    }

    pub(crate) async fn file_changed(&self, path: &Path) -> LspResult<()> {
        let _document = self.lock_document(path).await;
        let is_file = if let Some(host) = &self.host {
            host.stat(path)
                .await
                .map_err(|error| LspRuntimeError::Unavailable(error.to_string()))?
                .ok_or_else(|| {
                    LspRuntimeError::Unavailable(format!(
                        "LSP changed path does not exist: {}",
                        path.display()
                    ))
                })?
                .is_file
        } else {
            tokio::fs::metadata(path).await?.is_file()
        };
        if is_file {
            self.diagnostics.restore_file(path).await;
        } else {
            self.diagnostics.restore_subtree(path).await;
        }
        Ok(())
    }

    pub(crate) async fn file_deleted(&self, path: &Path) -> LspResult<()> {
        {
            // Only this path's lock is held while descendants are closed below, so no
            // two document locks are ever held at once.
            let _document = self.lock_document(path).await;
            self.diagnostics.delete_path(path).await;
        }
        let documents = self.opened_paths_under(path).await;
        let mut failure = None;
        for document in documents {
            let _document = self.lock_document(&document).await;
            if let Err(error) = self.close_document_locked(&document).await {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    async fn read_document(&self, path: &Path) -> LspResult<String> {
        if let Some(host) = &self.host {
            let stat = host
                .stat(path)
                .await
                .map_err(|error| LspRuntimeError::Unavailable(error.to_string()))?
                .ok_or_else(|| {
                    LspRuntimeError::Unavailable(format!(
                        "LSP document does not exist: {}",
                        path.display()
                    ))
                })?;
            if !stat.is_file {
                return Err(LspRuntimeError::Unavailable(format!(
                    "LSP document is not a file: {}",
                    path.display()
                )));
            }
            if stat.byte_size > MAX_FILE_SIZE_BYTES {
                return Err(document_too_large(path));
            }
            let bytes = host
                .read_file(path, MAX_FILE_SIZE_BYTES)
                .await
                .map_err(|error| LspRuntimeError::Unavailable(error.to_string()))?;
            let content = String::from_utf8(bytes).map_err(|error| {
                LspRuntimeError::Unavailable(format!(
                    "LSP document is not UTF-8 ({}): {error}",
                    path.display()
                ))
            })?;
            Ok(content)
        } else {
            if tokio::fs::metadata(path).await?.len() > MAX_FILE_SIZE_BYTES {
                return Err(document_too_large(path));
            }
            let content = tokio::fs::read_to_string(path).await?;
            if content.len() as u64 > MAX_FILE_SIZE_BYTES {
                return Err(document_too_large(path));
            }
            Ok(content)
        }
    }
}

fn document_too_large(path: &Path) -> LspRuntimeError {
    LspRuntimeError::Unavailable(format!(
        "LSP document exceeds the existing {MAX_FILE_SIZE_BYTES}-byte sync limit: {}",
        path.display()
    ))
}

fn document_change(
    document: &OpenDocument,
    version: i32,
    content: &str,
    change: TextDocumentSyncKind,
) -> DidChangeTextDocumentParams {
    DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier {
            uri: document.uri.clone(),
            version,
        },
        content_changes: vec![TextDocumentContentChangeEvent {
            range: (change == TextDocumentSyncKind::INCREMENTAL).then(|| Range {
                start: Position::new(0, 0),
                end: document_end(&document.content),
            }),
            range_length: None,
            text: content.to_string(),
        }],
    }
}

fn document_end(content: &str) -> Position {
    let mut end = Position::new(0, 0);
    let mut chars = content.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                end.line += 1;
                end.character = 0;
            }
            '\n' => {
                end.line += 1;
                end.character = 0;
            }
            character => end.character += character.len_utf16() as u32,
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::diagnostics::DiagnosticSink;
    use crate::client::rpc::RpcClient;
    use crate::client::transport::LspTransport;
    use crate::client::uri::path_to_file_uri;
    use crate::driver::LspServerDriver;
    use crate::host::{
        LspHostBackend, LspHostError, LspHostFileStat, LspHostProcess, LspHostSpawnRequest,
        LspPathStyle,
    };
    use crate::query::LspDiagnostic;
    use crate::runtime::ResolvedLspServer;
    use futures::future::BoxFuture;
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, DuplexStream};
    use tokio::sync::Notify;
    use tokio::sync::broadcast;

    const ROOT: &str = "/workspace";

    struct TestDriver;
    impl LspServerDriver for TestDriver {}

    /// A host whose read of one document blocks until the test releases it.
    #[derive(Debug)]
    struct GatedFiles {
        blocked: PathBuf,
        gate: Arc<Notify>,
        entered: Arc<Notify>,
        reads: std::sync::Mutex<HashMap<PathBuf, usize>>,
    }

    impl LspHostBackend for GatedFiles {
        fn path_style(&self) -> LspPathStyle {
            LspPathStyle::Posix
        }

        fn identity(&self) -> String {
            "gated-test-host".into()
        }

        fn join_path(&self, base: &Path, path: &str) -> Result<PathBuf, LspHostError> {
            Ok(base.join(path))
        }

        fn read_file<'a>(
            &'a self,
            path: &'a Path,
            _max_bytes: u64,
        ) -> BoxFuture<'a, Result<Vec<u8>, LspHostError>> {
            Box::pin(async move {
                if path == self.blocked {
                    self.entered.notify_one();
                    self.gate.notified().await;
                }
                let mut reads = self.reads.lock().expect("read counter is not poisoned");
                let count = reads.entry(path.to_path_buf()).or_insert(0);
                *count += 1;
                Ok(format!("read-{count}").into_bytes())
            })
        }

        fn stat<'a>(
            &'a self,
            _path: &'a Path,
        ) -> BoxFuture<'a, Result<Option<LspHostFileStat>, LspHostError>> {
            Box::pin(async {
                Ok(Some(LspHostFileStat {
                    is_file: true,
                    byte_size: 8,
                }))
            })
        }

        fn list_directory<'a>(
            &'a self,
            _path: &'a Path,
            _max_entries: usize,
        ) -> BoxFuture<'a, Result<Vec<String>, LspHostError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn spawn<'a>(
            &'a self,
            _request: LspHostSpawnRequest,
        ) -> BoxFuture<'a, Result<LspHostProcess, LspHostError>> {
            Box::pin(async { Err(LspHostError::new("not used by document tests")) })
        }
    }

    struct Fixture {
        client: Arc<LspClient>,
        gate: Arc<Notify>,
        entered: Arc<Notify>,
        server_stdin: DuplexStream,
        _transport: LspTransport,
        _inbound: tokio::sync::mpsc::Receiver<LspResult<lsp_server::Message>>,
        _server_stdout: DuplexStream,
    }

    fn fixture(blocked: &str) -> Fixture {
        let gate = Arc::new(Notify::new());
        let entered = Arc::new(Notify::new());
        let host = Arc::new(GatedFiles {
            blocked: PathBuf::from(blocked),
            gate: gate.clone(),
            entered: entered.clone(),
            reads: std::sync::Mutex::new(HashMap::new()),
        });
        let (updates, _) = broadcast::channel(8);
        let diagnostics = DiagnosticSink::new(
            "test".into(),
            PathBuf::from(ROOT),
            Arc::new(Mutex::new(HashMap::<String, Vec<LspDiagnostic>>::new())),
            updates,
            LspPathStyle::Posix,
        );
        let client = LspClient::new(
            ResolvedLspServer {
                id: "test".into(),
                display_name: "test".into(),
                program: "fixture".into(),
                args: Vec::new(),
                env: Default::default(),
                settings: serde_json::Value::Null,
                extensions: vec![".rs".into()],
                language_ids: vec!["rust".into()],
                operations: Vec::new(),
                workspace_root: PathBuf::from(ROOT),
            },
            Arc::new(TestDriver),
            diagnostics,
            Some(host),
        );
        let (stdin, server_stdin) = tokio::io::duplex(4096);
        let (server_stdout, stdout) = tokio::io::duplex(4096);
        let (transport, inbound) =
            LspTransport::spawn(stdin, stdout).expect("transport starts on the test runtime");
        let sender = transport.sender().expect("transport sender");
        client
            .rpc
            .write()
            .expect("connection state is not poisoned")
            .replace(RpcClient::new(sender));
        client.initialized.store(true, Ordering::Release);
        client.connection_alive.store(true, Ordering::Release);
        *client
            .negotiated_document_sync
            .write()
            .expect("document sync state is not poisoned") = DocumentSync {
            open_close: true,
            change: TextDocumentSyncKind::FULL,
            save_include_text: None,
        };
        Fixture {
            client: Arc::new(client),
            gate,
            entered,
            server_stdin,
            _transport: transport,
            _inbound: inbound,
            _server_stdout: server_stdout,
        }
    }

    fn uri(path: &Path) -> String {
        path_to_file_uri(path, LspPathStyle::Posix)
    }

    /// Collects server-bound notifications until every needle appeared, or fails.
    async fn read_until(server_stdin: &mut DuplexStream, needles: &[&str]) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut buffer = Vec::new();
        loop {
            let text = String::from_utf8_lossy(&buffer).into_owned();
            if needles.iter().all(|needle| text.contains(needle)) {
                return text;
            }
            let mut chunk = [0u8; 4096];
            match tokio::time::timeout_at(deadline, server_stdin.read(&mut chunk)).await {
                Ok(Ok(0)) | Ok(Err(_)) => panic!("transport closed before {needles:?}: {text}"),
                Ok(Ok(read)) => buffer.extend_from_slice(&chunk[..read]),
                Err(_) => panic!("timed out waiting for {needles:?}: {text}"),
            }
        }
    }

    #[tokio::test]
    async fn a_slow_document_read_does_not_block_another_document() {
        let slow = PathBuf::from("/workspace/slow.rs");
        let fast = PathBuf::from("/workspace/fast.rs");
        let mut fixture = fixture(slow.to_str().expect("posix path"));

        let slow_client = fixture.client.clone();
        let slow_uri = uri(&slow);
        let slow_open =
            tokio::spawn(async move { slow_client.open_document(&slow, &slow_uri).await });
        fixture.entered.notified().await;

        // The blocked read of one document must not serialize the other document.
        tokio::time::timeout(
            Duration::from_secs(5),
            fixture.client.open_document(&fast, &uri(&fast)),
        )
        .await
        .expect("an unrelated document must not wait for a slow read")
        .expect("fast document opens");

        fixture.gate.notify_one();
        slow_open
            .await
            .expect("slow task joins")
            .expect("slow document opens");

        let wire = read_until(
            &mut fixture.server_stdin,
            &["textDocument/didOpen", "fast.rs"],
        )
        .await;
        assert!(wire.contains("textDocument/didOpen"));
    }

    #[tokio::test]
    async fn concurrent_updates_of_one_document_keep_read_and_publish_order() {
        let path = PathBuf::from("/workspace/ordered.rs");
        let mut fixture = fixture("/workspace/unused.rs");
        let document_uri = uri(&path);

        let first = {
            let client = fixture.client.clone();
            let path = path.clone();
            let document_uri = document_uri.clone();
            tokio::spawn(async move { client.open_document(&path, &document_uri).await })
        };
        let second = {
            let client = fixture.client.clone();
            let path = path.clone();
            let document_uri = document_uri.clone();
            tokio::spawn(async move { client.open_document(&path, &document_uri).await })
        };
        first.await.expect("first task joins").expect("first open");
        second
            .await
            .expect("second task joins")
            .expect("second open");

        let wire = read_until(
            &mut fixture.server_stdin,
            &["textDocument/didOpen", "textDocument/didChange"],
        )
        .await;
        let opened = wire
            .find("textDocument/didOpen")
            .expect("the first read opened the document");
        let changed = wire
            .find("textDocument/didChange")
            .expect("the second read published a change");
        assert!(opened < changed, "an older read must not be published last");

        let document = fixture
            .client
            .opened_document(&path)
            .await
            .expect("document stays open");
        assert_eq!(document.version, 2);
        assert_eq!(document.content, "read-2");
    }

    #[tokio::test]
    async fn inherited_pipe_does_not_strand_dispatcher_or_prevent_shutdown_retry() {
        let Fixture {
            client,
            _transport: transport,
            _inbound: inbound,
            _server_stdout: pipe,
            ..
        } = fixture("blocked");
        client.initialized.store(false, Ordering::Release);
        client.spawn_dispatcher(inbound, client.rpc().unwrap(), 0);
        client.transport.lock().await.replace(transport);
        let first = tokio::time::timeout(Duration::from_secs(6), client.shutdown())
            .await
            .expect("bounded client shutdown");
        assert!(matches!(
            first,
            Err(LspRuntimeError::ReleaseUnconfirmed { .. })
        ));
        drop(pipe);
        let retry = tokio::time::timeout(Duration::from_secs(6), client.shutdown())
            .await
            .expect("bounded retry");
        assert!(
            matches!(retry, Err(LspRuntimeError::ReleasedWithIssues { .. })),
            "{retry:?}"
        );
    }
}
