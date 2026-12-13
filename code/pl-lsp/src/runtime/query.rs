//! LSP 查询编排：路由 → client → 请求 → 格式化；以及文件变更通知。

use std::path::Path;

use crate::client::uri::path_to_file_uri;
use crate::query::{LspDiagnostic, LspQuery, LspQueryOperation, LspQueryResult};

use super::formatting::{format_diagnostics, format_lsp_result};
use super::request::request_for_query;
use super::{LspResult, LspRuntimeRegistry};

impl LspRuntimeRegistry {
    pub async fn query_in_workspace(
        &self,
        workspace_root: impl AsRef<Path>,
        query: LspQuery,
    ) -> LspResult<LspQueryResult> {
        let workspace_root = super::workspace_key(workspace_root.as_ref());
        if !self.has_ready_servers(&workspace_root).await {
            return Err(super::LspRuntimeError::Unavailable(
                "no LSP server is ready in this workspace".into(),
            ));
        }
        if query.operation == LspQueryOperation::Diagnostics {
            return self
                .query_diagnostics_in_workspace(&workspace_root, query)
                .await;
        }
        let (server_id, resolved, client) = self
            .client_for_query_in_workspace(&workspace_root, &query)
            .await?;
        if let Some(path) = query.file_path.as_deref() {
            let uri = path_to_file_uri(path, client.path_style());
            client.open_document(path, &uri).await?;
        }
        let value = request_for_query(&client, &query).await?;
        let formatted = format_lsp_result(
            query.operation,
            &value,
            &resolved.workspace_root,
            client.path_style(),
            query.max_results.unwrap_or(usize::MAX),
        );
        Ok(LspQueryResult {
            success: true,
            operation: query.operation,
            server_id: Some(server_id),
            result: formatted.text,
            result_count: formatted.result_count,
            file_count: formatted.file_count,
        })
    }

    pub async fn notify_file_changed(&self, path: impl AsRef<Path>) {
        self.notify_file_mutation(path.as_ref(), None, false).await;
    }

    pub async fn notify_file_deleted(&self, path: impl AsRef<Path>) {
        self.notify_file_mutation(path.as_ref(), None, true).await;
    }

    /// Delivers a confirmed mutation only to subscriptions on this executor generation and
    /// covering this canonical target path.
    pub async fn notify_executor_file_changed(
        &self,
        executor: &pl_remote_helper::Executor,
        path: &pl_remote_helper::TargetPath,
    ) {
        self.notify_file_mutation(Path::new(path.as_str()), Some((executor, path)), false)
            .await;
    }

    /// As for a change, but the file at the canonical target was removed.
    pub async fn notify_executor_file_deleted(
        &self,
        executor: &pl_remote_helper::Executor,
        path: &pl_remote_helper::TargetPath,
    ) {
        self.notify_file_mutation(Path::new(path.as_str()), Some((executor, path)), true)
            .await;
    }

    async fn notify_file_mutation(
        &self,
        path: &Path,
        target: Option<(&pl_remote_helper::Executor, &pl_remote_helper::TargetPath)>,
        deleted: bool,
    ) {
        let clients: Vec<_> = {
            let mut state = self.state.lock().await;
            if state.closed {
                return;
            }
            let mut roots = Vec::new();
            let mut clients = Vec::new();
            for (root, workspace) in &state.workspaces {
                let matches = match target {
                    Some((executor, target_path)) => {
                        workspace.host.as_ref().and_then(|host| host.executor_id())
                            == Some(executor.id())
                            && root
                                .to_str()
                                .and_then(|root| executor.path(root).ok())
                                .and_then(|root| {
                                    executor.relative_path(&root, target_path).ok().flatten()
                                })
                                .is_some_and(|relative| {
                                    let is_windows = executor.target_info().os == "windows";
                                    !relative
                                        .split(|ch| ch == '/' || (is_windows && ch == '\\'))
                                        .any(|part| part == "..")
                                })
                    }
                    None => true,
                };
                if !matches {
                    continue;
                }
                let configuration =
                    crate::host::join_path(root, ".anywork/lsp", workspace.host.as_deref());
                let overlaps =
                    |directory: &Path| path.starts_with(directory) || directory.starts_with(path);
                if workspace.configured
                    && (configuration.as_deref().is_ok_and(overlaps)
                        || workspace
                            .defaults_directory
                            .as_deref()
                            .is_some_and(overlaps))
                {
                    roots.push(root.clone());
                }
                if target.is_some() || overlaps(root) {
                    clients.extend(
                        workspace
                            .servers
                            .values()
                            .filter(|server| server.healthy())
                            .filter_map(|server| server.client.clone()),
                    );
                }
            }
            for root in roots {
                self.schedule_scan(&mut state, &root);
            }
            clients
        };
        for client in clients {
            if deleted {
                if let Err(error) = client.file_deleted(path).await {
                    tracing::warn!(path = %path.display(), %error, "LSP file deletion notification failed");
                }
            } else {
                if let Err(error) = client.file_changed(path).await {
                    tracing::warn!(path = %path.display(), %error, "LSP file change notification failed");
                }
                if let Err(error) = client.refresh_document(path).await {
                    tracing::warn!(path = %path.display(), %error, "LSP document refresh failed");
                }
            }
        }
    }

    async fn query_diagnostics_in_workspace(
        &self,
        workspace_root: &Path,
        query: LspQuery,
    ) -> LspResult<LspQueryResult> {
        let max_results = query.max_results.unwrap_or(100);
        let server_id = if query.server_id.is_some() || query.language_id.is_some() {
            let (server_id, _, client) = self
                .client_for_query_in_workspace(workspace_root, &query)
                .await?;
            if let Some(path) = query.file_path.as_deref() {
                let uri = path_to_file_uri(path, client.path_style());
                client.open_document(path, &uri).await?;
            }
            Some(server_id)
        } else {
            None
        };
        let mut diagnostics = self
            .all_diagnostics_for_workspace(workspace_root, query.file_path.as_deref())
            .await;
        if let Some(server_id) = server_id.as_deref() {
            diagnostics.retain(|diagnostic| diagnostic.server_id == server_id);
        }
        let formatted = format_diagnostics(&diagnostics, max_results);
        Ok(LspQueryResult {
            success: true,
            operation: LspQueryOperation::Diagnostics,
            server_id,
            result: formatted.text,
            result_count: formatted.result_count,
            file_count: formatted.file_count,
        })
    }

    async fn all_diagnostics_for_workspace(
        &self,
        workspace_root: &Path,
        path: Option<&Path>,
    ) -> Vec<LspDiagnostic> {
        let containers = self
            .state
            .lock()
            .await
            .workspaces
            .get(workspace_root)
            .map(|workspace| {
                workspace
                    .servers
                    .values()
                    .filter(|server| server.healthy())
                    .filter_map(|server| {
                        server.client.as_ref().map(|client| {
                            (
                                server.diagnostics.clone(),
                                path.map(|path| path_to_file_uri(path, client.path_style())),
                            )
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut diagnostics = Vec::new();
        for (container, uri) in containers {
            diagnostics.extend(
                container
                    .lock()
                    .await
                    .values()
                    .flat_map(|items| items.iter())
                    .filter(|diagnostic| uri.as_ref().is_none_or(|uri| diagnostic.uri == *uri))
                    .cloned(),
            );
        }
        diagnostics.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then(left.range.start.line.cmp(&right.range.start.line))
                .then(left.range.start.character.cmp(&right.range.start.character))
        });
        diagnostics
    }
}
