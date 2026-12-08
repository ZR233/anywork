//! 按环境作用域（`Host` / `Ssh`）组织的单文件 MCP 配置目录资源、合并规则与 CRUD 原子提交。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{
    CreateMcpDocumentRequest, DeleteMcpDocumentRequest, McpCatalogEntry, McpCatalogSnapshot,
    McpConfigStatusKind, McpDocumentCommitReceipt, McpDocumentContent, McpDocumentDiagnostic,
    McpDocumentRef, McpEffectiveSource, McpExecutionLocation, McpScope, PureError, Result,
    UpdateMcpDocumentRequest,
};
use pl_tool::command::WorkspaceExecutionBinding;
use pl_tool::mcp::config::{
    EffectiveMcpServerConfig, McpExecutionContext, McpServerMutationPolicy, McpServerSourceKind,
    McpServerStatusKind, McpServerTransport, validate_mcp_identifier,
};
use pl_tool::workspace::write_file_atomically;
use tokio::sync::watch;

use super::ConfigPaths;
use super::fs_util::{
    DirectoryError, DirectoryPresence, DocumentReadError, ensure_regular_dir, publish_revision,
    read_document_revision, read_regular_file_bounded, write_document_revision,
};
use super::mcp::build_builtin_effective_config;
use super::mcp_document::{McpFileSpecV1, McpFileV1};

pub const MAX_MCP_DOCUMENT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpDocumentError {
    NotFound(String),
    Conflict(String),
    ValidationFailed(String),
    Io(String),
}

impl std::fmt::Display for McpDocumentError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(msg)
            | Self::Conflict(msg)
            | Self::ValidationFailed(msg)
            | Self::Io(msg) => formatter.write_str(msg),
        }
    }
}

impl std::error::Error for McpDocumentError {}

impl From<PureError> for McpDocumentError {
    fn from(error: PureError) -> Self {
        match error {
            PureError::ConfigError(msg) => Self::ValidationFailed(msg),
            PureError::Io(err) => Self::Io(err.to_string()),
            other => Self::ValidationFailed(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedEffectiveMcpServer {
    pub id: String,
    pub document: McpDocumentRef,
    pub config_status: McpConfigStatusKind,
    pub effective_source: McpEffectiveSource,
    pub execution_location: McpExecutionLocation,
    pub built_in: bool,
    pub server: EffectiveMcpServerConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedThreadMcpServer {
    pub id: String,
    pub effective_source: McpEffectiveSource,
    pub execution_location: McpExecutionLocation,
    pub built_in: bool,
    pub server: EffectiveMcpServerConfig,
}

/// One configuration-owner snapshot. The authority is process-local and never serialized.
pub(crate) struct ResolvedThreadMcpSnapshot {
    pub servers: BTreeMap<String, ResolvedThreadMcpServer>,
    pub authorization: any_agent::tool::opaque::ToolAuthorization,
    pub catalog_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedMcpScan {
    pub entries: Vec<McpCatalogEntry>,
    pub diagnostics: Vec<McpDocumentDiagnostic>,
    pub effective_servers: BTreeMap<String, ScopedEffectiveMcpServer>,
    pub document_revisions: BTreeMap<String, u64>,
}

struct ScopeResourceState {
    revision: u64,
    scan: ScopedMcpScan,
    authorization: any_agent::tool::opaque::ToolAuthorization,
    authority_updates: watch::Sender<u64>,
    updates: Arc<watch::Sender<u64>>,
}

impl ScopeResourceState {
    fn new(scan: ScopedMcpScan) -> Self {
        let (updates, _) = watch::channel(1);
        Self {
            revision: 1,
            scan,
            authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            authority_updates: watch::Sender::new(1),
            updates: Arc::new(updates),
        }
    }

    fn snapshot(&self, scope: &McpScope) -> McpCatalogSnapshot {
        McpCatalogSnapshot {
            scope: scope.clone(),
            revision: self.revision,
            entries: self.scan.entries.clone(),
            diagnostics: self.scan.diagnostics.clone(),
        }
    }
}

#[cfg(test)]
type ScopeScanner = dyn Fn(&ConfigPaths, &pl_model::config::AgentModelConfig, &McpScope) -> Result<ScopedMcpScan>
    + Send
    + Sync;

struct ScopeAdoption {
    snapshot: McpCatalogSnapshot,
    primary_catalog_changed: bool,
    affected_scopes: Vec<McpScope>,
}

#[derive(Clone, Default)]
pub struct McpCatalogResource {
    scopes: Arc<Mutex<BTreeMap<McpScope, ScopeResourceState>>>,
    write_lock: Arc<Mutex<()>>,
    #[cfg(test)]
    scan: Option<Arc<ScopeScanner>>,
}

impl McpCatalogResource {
    #[cfg(test)]
    pub(crate) fn with_scanner(&self, scan: Arc<ScopeScanner>) -> Self {
        Self {
            scopes: self.scopes.clone(),
            write_lock: self.write_lock.clone(),
            scan: Some(scan),
        }
    }

    pub fn new(paths: &ConfigPaths, models: &pl_model::config::AgentModelConfig) -> Self {
        let resource = Self::default();
        let _ = resource.adopt_scan(paths, models, &McpScope::Host);
        resource
    }

    pub fn read_catalog(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<McpCatalogSnapshot> {
        self.with_scope(paths, models, scope, |state| state.snapshot(scope))
    }

    pub(super) fn watch_catalog(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<watch::Receiver<u64>> {
        self.with_scope(paths, models, scope, |state| state.updates.subscribe())
    }

    pub fn subscribe(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<(McpCatalogSnapshot, watch::Receiver<u64>)> {
        self.with_scope(paths, models, scope, |state| {
            (state.snapshot(scope), state.updates.subscribe())
        })
    }

    /// Observe commits that replace or revoke the effective authority for a loaded scope.
    pub(crate) fn subscribe_authority(&self, scope: &McpScope) -> Option<watch::Receiver<u64>> {
        self.scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(scope)
            .map(|state| state.authority_updates.subscribe())
    }

    fn with_scope<T>(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
        read: impl FnOnce(&ScopeResourceState) -> T,
    ) -> Result<T> {
        use std::collections::btree_map::Entry;
        let mut scopes = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = match scopes.entry(scope.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(ScopeResourceState::new(
                self.scan_scope(paths, models, scope, &mut None)?,
            )),
        };
        Ok(read(state))
    }

    fn scan_scope(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
        host: &mut Option<HostScanInternal>,
    ) -> Result<ScopedMcpScan> {
        #[cfg(test)]
        if let Some(scan) = &self.scan {
            return scan(paths, models, scope);
        }
        scan_with_host(paths, models, scope, host)
    }

    /// Rescans one scope. Adopting Host also refreshes registered inherited catalogs,
    /// without renewing their execution authority or commanding their Thread owners.
    pub fn adopt_scan(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<(McpCatalogSnapshot, bool)> {
        let adoption = self.adopt_scopes(paths, models, scope, BTreeSet::new(), None)?;
        Ok((adoption.snapshot, adoption.primary_catalog_changed))
    }

    pub fn adopt_scan_with_inheritance(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<(McpCatalogSnapshot, Vec<McpScope>)> {
        let scopes = if matches!(scope, McpScope::Host) {
            self.tracked_scopes()
        } else {
            BTreeSet::new()
        };
        let mut adoption = self.adopt_scopes(paths, models, scope, scopes, None)?;
        // A settings command explicitly requests coordination for this scope, even if
        // another operation already adopted its latest catalog and authorization.
        if !adoption.affected_scopes.contains(scope) {
            adoption.affected_scopes.insert(0, scope.clone());
        }
        Ok((adoption.snapshot, adoption.affected_scopes))
    }

    /// Rescans Host and all tracked scopes with the same physical Host read.
    pub fn refresh_all_scopes(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
    ) {
        let _ = self.adopt_scopes(paths, models, &McpScope::Host, self.tracked_scopes(), None);
    }

    pub(super) fn reload_thread_scope(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<()> {
        self.adopt_scopes(
            paths,
            models,
            &McpScope::Host,
            BTreeSet::from([scope.clone()]),
            Some(scope),
        )
        .map(|_| ())
    }

    fn adopt_scopes(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        primary: &McpScope,
        mut coordinate: BTreeSet<McpScope>,
        required: Option<&McpScope>,
    ) -> Result<ScopeAdoption> {
        let mut host = None;
        let primary_scan = self.scan_scope(paths, models, primary, &mut host)?;
        coordinate.remove(primary);
        let mut inspect = coordinate.clone();
        let host_changed = if matches!(primary, McpScope::Host) {
            let scopes = self
                .scopes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = scopes.get(primary).is_some_and(|state| {
                state.scan.effective_servers != primary_scan.effective_servers
            });
            let catalog_changed = scopes.get(primary).is_none_or(|state| {
                state.scan.entries != primary_scan.entries
                    || state.scan.diagnostics != primary_scan.diagnostics
            });
            if changed || catalog_changed {
                inspect.extend(scopes.keys().filter(|scope| *scope != primary).cloned());
            }
            changed
        } else {
            false
        };
        let scans = inspect
            .into_iter()
            .map(|scope| {
                let result = self.scan_scope(paths, models, &scope, &mut host);
                (scope, result)
            })
            .collect::<Vec<_>>();
        let mut scopes = self
            .scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut notifications = Vec::new();
        let mut catalog_changed = Vec::new();
        let mut affected_scopes = Vec::new();
        let mut adopt = |scopes: &mut BTreeMap<McpScope, ScopeResourceState>,
                         scope: &McpScope,
                         scan: ScopedMcpScan,
                         renew_authority: bool,
                         affected_scopes: &mut Vec<McpScope>| {
            use std::collections::btree_map::Entry;
            match scopes.entry(scope.clone()) {
                Entry::Vacant(entry) => {
                    catalog_changed.push(scope.clone());
                    affected_scopes.push(scope.clone());
                    entry.insert(ScopeResourceState::new(scan));
                }
                Entry::Occupied(entry) => {
                    let state = entry.into_mut();
                    let effective_changed = state.scan.effective_servers != scan.effective_servers;
                    let authority_changed = if renew_authority {
                        effective_changed || !state.authorization.is_active()
                    } else {
                        effective_changed && state.authorization.is_active()
                    };
                    if authority_changed {
                        state.authorization.revoke();
                        if renew_authority {
                            affected_scopes.push(scope.clone());
                            state.authorization =
                                any_agent::tool::opaque::ToolAuthorization::unique();
                        }
                    }
                    if state.scan != scan {
                        // Uncommanded registered scopes get directory projection updates,
                        // not execution grants or Thread coordination. Private scan changes
                        // alone do not manufacture a public directory revision for them.
                        let public_changed = state.scan.entries != scan.entries
                            || state.scan.diagnostics != scan.diagnostics;
                        if renew_authority || public_changed {
                            catalog_changed.push(scope.clone());
                            state.revision = state.revision.saturating_add(1);
                            notifications.push((state.updates.clone(), state.revision));
                        }
                        state.scan = scan;
                    }
                    if authority_changed {
                        state
                            .authority_updates
                            .send_modify(|revision| *revision += 1);
                    }
                }
            }
        };
        adopt(
            &mut scopes,
            primary,
            primary_scan,
            true,
            &mut affected_scopes,
        );
        let snapshot = scopes[primary].snapshot(primary);
        let mut scope_error = None;
        for (scope, result) in scans {
            match result {
                Ok(scan) => {
                    adopt(
                        &mut scopes,
                        &scope,
                        scan,
                        coordinate.contains(&scope),
                        &mut affected_scopes,
                    );
                }
                Err(error) => {
                    if host_changed
                        && let Some(state) = scopes.get(&scope)
                        && state.authorization.is_active()
                    {
                        state.authorization.revoke();
                        state
                            .authority_updates
                            .send_modify(|revision| *revision += 1);
                        affected_scopes.push(scope.clone());
                    }
                    if required == Some(&scope) {
                        scope_error = Some(error);
                    }
                }
            }
        }
        drop(scopes);
        for (updates, revision) in notifications {
            publish_revision(&updates, revision);
        }
        scope_error.map_or(
            Ok(ScopeAdoption {
                snapshot,
                primary_catalog_changed: catalog_changed.contains(primary),
                affected_scopes,
            }),
            Err,
        )
    }

    fn tracked_scopes(&self) -> BTreeSet<McpScope> {
        self.scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .cloned()
            .collect()
    }

    pub fn effective_servers_for_scope(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
    ) -> Result<BTreeMap<String, ScopedEffectiveMcpServer>> {
        self.with_scope(paths, models, scope, |state| {
            state.scan.effective_servers.clone()
        })
    }

    pub(crate) fn configuration_authorization(
        &self,
        scope: &McpScope,
    ) -> Option<(any_agent::tool::opaque::ToolAuthorization, u64)> {
        self.scopes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(scope)
            .map(|state| (state.authorization.clone(), state.revision))
    }

    pub fn resolve_thread_mcp_configs(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
        workspace_root: &Path,
        host_base_cwd: &Path,
        remote_binding: Option<WorkspaceExecutionBinding>,
    ) -> Result<BTreeMap<String, ResolvedThreadMcpServer>> {
        let scoped = self.effective_servers_for_scope(paths, models, scope)?;
        resolve_scoped_servers_for_thread(
            scoped,
            scope,
            workspace_root,
            host_base_cwd,
            remote_binding,
        )
    }

    pub(crate) fn resolve_thread_mcp_snapshot(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        scope: &McpScope,
        workspace_root: &Path,
        host_base_cwd: &Path,
        remote_binding: Option<WorkspaceExecutionBinding>,
    ) -> Result<ResolvedThreadMcpSnapshot> {
        let (scoped, authorization, catalog_revision) =
            self.with_scope(paths, models, scope, |state| {
                (
                    state.scan.effective_servers.clone(),
                    state.authorization.clone(),
                    state.revision,
                )
            })?;
        let servers = resolve_scoped_servers_for_thread(
            scoped,
            scope,
            workspace_root,
            host_base_cwd,
            remote_binding,
        )?;
        Ok(ResolvedThreadMcpSnapshot {
            servers,
            authorization,
            catalog_revision,
        })
    }

    pub fn read_document(
        &self,
        paths: &ConfigPaths,
        document: &McpDocumentRef,
    ) -> std::result::Result<McpDocumentContent, McpDocumentError> {
        paths
            .ensure_user_configuration()
            .map_err(|error| McpDocumentError::ValidationFailed(error.to_string()))?;
        let path = resolve_document_path(paths, document)?;
        let (bytes, revision) = read_document_bytes(&path, document)?;
        let raw_toml = String::from_utf8(bytes).map_err(|error| {
            McpDocumentError::ValidationFailed(format!(
                "MCP document '{}' is not valid UTF-8: {error}",
                document.relative_path
            ))
        })?;
        let (id, diagnostic) = match McpFileV1::parse_and_validate(&raw_toml, &document.scope) {
            Ok(parsed) => {
                let filename = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let diag = if matches!(document.scope, McpScope::Ssh { .. }) {
                    let expected = canonical_mcp_filename(&parsed.id)?;
                    if filename != expected {
                        Some(McpDocumentDiagnostic {
                            document: document.clone(),
                            id: Some(parsed.id.clone()),
                            code: "file_identity_mismatch".to_owned(),
                            message: format!(
                                "SSH MCP filename '{filename}' does not match canonical filename '{expected}' for id '{}'",
                                parsed.id
                            ),
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                (Some(parsed.id), diag)
            }
            Err(error) => {
                let peeked_id = McpFileV1::peek_id(&raw_toml);
                (
                    peeked_id.clone(),
                    Some(McpDocumentDiagnostic {
                        document: document.clone(),
                        id: peeked_id,
                        code: "invalid_document".to_owned(),
                        message: error.to_string(),
                    }),
                )
            }
        };
        Ok(McpDocumentContent {
            document: document.clone(),
            id,
            revision,
            raw_toml,
            diagnostic,
        })
    }

    pub fn create_document(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        request: &CreateMcpDocumentRequest,
    ) -> std::result::Result<(McpDocumentCommitReceipt, Vec<McpScope>), McpDocumentError> {
        paths
            .ensure_user_configuration()
            .map_err(|error| McpDocumentError::ValidationFailed(error.to_string()))?;
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if request.raw_toml.len() > MAX_MCP_DOCUMENT_BYTES {
            return Err(McpDocumentError::ValidationFailed(
                "MCP document exceeds 1 MiB limit".to_owned(),
            ));
        }
        validate_mcp_identifier(&request.id, "MCP server id")?;
        let parsed = McpFileV1::parse_and_validate(&request.raw_toml, &request.scope)?;
        if parsed.id != request.id {
            return Err(McpDocumentError::ValidationFailed(format!(
                "MCP document id '{}' does not match requested id '{}'",
                parsed.id, request.id
            )));
        }
        let doc_ref = canonical_document_ref(&request.scope, &request.id)?;
        let target_path = resolve_document_path(paths, &doc_ref)?;
        if fs::symlink_metadata(&target_path).is_ok() {
            return Err(McpDocumentError::Conflict(format!(
                "MCP document '{}' already exists",
                doc_ref.relative_path
            )));
        }
        if matches!(request.scope, McpScope::Host)
            && host_id_exists_in_other_file(paths, &request.id, &target_path)?
        {
            return Err(McpDocumentError::Conflict(format!(
                "Host MCP server id '{}' is already defined by another file",
                request.id
            )));
        }

        let doc_rev = write_document_revision(
            &target_path,
            &doc_ref.relative_path,
            request.raw_toml.as_bytes(),
        )
        .map_err(|error| McpDocumentError::Io(error.to_string()))?;
        let (snapshot, changed_scopes) =
            self.adopt_scan_with_inheritance(paths, models, &request.scope)?;
        Ok((
            McpDocumentCommitReceipt {
                document: Some(doc_ref),
                revision: doc_rev,
                snapshot,
            },
            changed_scopes,
        ))
    }

    pub fn update_document(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        request: &UpdateMcpDocumentRequest,
    ) -> std::result::Result<(McpDocumentCommitReceipt, Vec<McpScope>), McpDocumentError> {
        paths
            .ensure_user_configuration()
            .map_err(|error| McpDocumentError::ValidationFailed(error.to_string()))?;
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if request.raw_toml.len() > MAX_MCP_DOCUMENT_BYTES {
            return Err(McpDocumentError::ValidationFailed(
                "MCP document exceeds 1 MiB limit".to_owned(),
            ));
        }
        let target_path = resolve_document_path(paths, &request.document)?;
        let (current_bytes, actual_revision) =
            read_document_bytes(&target_path, &request.document)?;
        check_revision(
            &request.document,
            request.expected_revision,
            actual_revision,
        )?;

        let parsed = McpFileV1::parse_and_validate(&request.raw_toml, &request.document.scope)?;
        let filename = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        match &request.document.scope {
            McpScope::Ssh { .. } => {
                let expected_filename = canonical_mcp_filename(&parsed.id)?;
                if filename != expected_filename {
                    return Err(McpDocumentError::ValidationFailed(format!(
                        "SSH MCP document '{}' cannot change id to '{}' (expected filename '{expected_filename}')",
                        request.document.relative_path, parsed.id
                    )));
                }
            }
            McpScope::Host => {
                if let Ok(current_str) = std::str::from_utf8(&current_bytes)
                    && let Ok(existing_doc) =
                        McpFileV1::parse_and_validate(current_str, &McpScope::Host)
                    && existing_doc.id != parsed.id
                {
                    return Err(McpDocumentError::ValidationFailed(format!(
                        "MCP document '{}' cannot change server id from '{}' to '{}'",
                        request.document.relative_path, existing_doc.id, parsed.id
                    )));
                }
                if host_id_exists_in_other_file(paths, &parsed.id, &target_path)? {
                    return Err(McpDocumentError::Conflict(format!(
                        "Host MCP server id '{}' is already defined by another file",
                        parsed.id
                    )));
                }
            }
        }

        let doc_rev = write_document_revision(
            &target_path,
            &request.document.relative_path,
            request.raw_toml.as_bytes(),
        )
        .map_err(|error| McpDocumentError::Io(error.to_string()))?;
        let (snapshot, changed_scopes) =
            self.adopt_scan_with_inheritance(paths, models, &request.document.scope)?;
        Ok((
            McpDocumentCommitReceipt {
                document: Some(request.document.clone()),
                revision: doc_rev,
                snapshot,
            },
            changed_scopes,
        ))
    }

    pub fn delete_document(
        &self,
        paths: &ConfigPaths,
        models: &pl_model::config::AgentModelConfig,
        request: &DeleteMcpDocumentRequest,
    ) -> std::result::Result<(McpDocumentCommitReceipt, Vec<McpScope>), McpDocumentError> {
        paths
            .ensure_user_configuration()
            .map_err(|error| McpDocumentError::ValidationFailed(error.to_string()))?;
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let target_path = resolve_document_path(paths, &request.document)?;
        // A symlink is removed without comparing its target's bytes; any other
        // entry must still match the revision the caller saw.
        match read_revision(&target_path, &request.document) {
            Ok((_, revision)) => {
                check_revision(&request.document, request.expected_revision, revision)?
            }
            Err(DocumentReadError::Symlink) => {}
            Err(error) => return Err(read_document_error(error, &request.document)),
        }

        fs::remove_file(&target_path).map_err(|error| McpDocumentError::Io(error.to_string()))?;
        let (snapshot, changed_scopes) =
            self.adopt_scan_with_inheritance(paths, models, &request.document.scope)?;
        Ok((
            McpDocumentCommitReceipt {
                document: None,
                revision: snapshot.revision,
                snapshot,
            },
            changed_scopes,
        ))
    }
}

/// Reads one document for a command with the shared shape and size rules. The
/// messages name the document's canonical relative path, never an OS path.
fn read_document_bytes(
    path: &Path,
    document: &McpDocumentRef,
) -> std::result::Result<(Vec<u8>, u64), McpDocumentError> {
    read_revision(path, document).map_err(|error| read_document_error(error, document))
}

fn read_revision(
    path: &Path,
    document: &McpDocumentRef,
) -> std::result::Result<(Vec<u8>, u64), DocumentReadError> {
    read_document_revision(path, &document.relative_path, MAX_MCP_DOCUMENT_BYTES as u64)
}

fn check_revision(
    document: &McpDocumentRef,
    expected: u64,
    actual: u64,
) -> std::result::Result<(), McpDocumentError> {
    if actual == expected {
        return Ok(());
    }
    Err(McpDocumentError::Conflict(format!(
        "MCP document '{}' revision conflict: expected {expected}, actual {actual}",
        document.relative_path
    )))
}

fn read_document_error(error: DocumentReadError, document: &McpDocumentRef) -> McpDocumentError {
    match error {
        DocumentReadError::NotFound(_) => McpDocumentError::NotFound(format!(
            "MCP document '{}' does not exist",
            document.relative_path
        )),
        DocumentReadError::Symlink => McpDocumentError::ValidationFailed(format!(
            "MCP document '{}' must not be a symlink",
            document.relative_path
        )),
        DocumentReadError::NotRegularFile => McpDocumentError::ValidationFailed(format!(
            "MCP document '{}' is not a regular file",
            document.relative_path
        )),
        DocumentReadError::TooLarge { .. } => McpDocumentError::ValidationFailed(format!(
            "MCP document '{}' exceeds 1 MiB limit",
            document.relative_path
        )),
        DocumentReadError::Io(error) => McpDocumentError::Io(error.to_string()),
    }
}

pub fn canonical_mcp_filename(id: &str) -> Result<String> {
    validate_mcp_identifier(id, "MCP server id")?;
    let key = crate::studio::paths::storage_key(id, "MCP server")
        .map_err(|error| PureError::ConfigError(error.to_string()))?;
    Ok(format!("{key}.toml"))
}

pub fn canonical_document_ref(scope: &McpScope, id: &str) -> Result<McpDocumentRef> {
    let filename = canonical_mcp_filename(id)?;
    let relative_path = match scope {
        McpScope::Host => format!("mcp/host/{filename}"),
        McpScope::Ssh { ssh_alias } => {
            let ssh_key = crate::studio::paths::storage_key(ssh_alias, "SSH server")
                .map_err(|error| PureError::ConfigError(error.to_string()))?;
            format!("mcp/ssh/{ssh_key}/{filename}")
        }
    };
    Ok(McpDocumentRef {
        scope: scope.clone(),
        relative_path,
    })
}

pub fn resolve_document_path(
    paths: &ConfigPaths,
    document: &McpDocumentRef,
) -> std::result::Result<PathBuf, McpDocumentError> {
    let expected_prefix = match &document.scope {
        McpScope::Host => "mcp/host/".to_owned(),
        McpScope::Ssh { ssh_alias } => {
            if ssh_alias.trim().is_empty() {
                return Err(McpDocumentError::ValidationFailed(
                    "SSH alias must not be empty".to_owned(),
                ));
            }
            let ssh_key = crate::studio::paths::storage_key(ssh_alias, "SSH server")
                .map_err(|error| McpDocumentError::ValidationFailed(error.to_string()))?;
            format!("mcp/ssh/{ssh_key}/")
        }
    };
    let Some(filename) = document.relative_path.strip_prefix(&expected_prefix) else {
        return Err(McpDocumentError::ValidationFailed(format!(
            "MCP document path '{}' does not belong to scope {:?}",
            document.relative_path, document.scope
        )));
    };
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || !filename.ends_with(".toml")
        || Path::new(filename)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(McpDocumentError::ValidationFailed(format!(
            "invalid MCP document filename '{filename}'"
        )));
    }
    Ok(paths.config_dir().join(&document.relative_path))
}

/// A positive digest of the path and document bytes that round-trips through Dart's native int.
/// Initializes the 4 built-in Zhipu MCP files under `<StudioHome>/mcp/host/` once on a fresh installation
/// where neither `config.toml` nor `mcp/host` exists yet.
pub fn ensure_default_host_builtins_if_fresh(paths: &ConfigPaths) -> Result<()> {
    if paths.config_file().exists() || paths.mcp_host_dir().exists() {
        return Ok(());
    }
    let host_dir = paths.mcp_host_dir();
    fs::create_dir_all(&host_dir)?;
    for doc in McpFileV1::default_host_builtins() {
        let filename = canonical_mcp_filename(&doc.id)?;
        let target = host_dir.join(filename);
        let encoded = doc.encode()?;
        write_file_atomically(&target, encoded.as_bytes())?;
    }
    Ok(())
}

/// Scope-level diagnostic: the scope itself could not be read, not one document.
fn scope_read_error(
    scope: &McpScope,
    relative_path: &str,
    message: impl Into<String>,
) -> McpDocumentDiagnostic {
    McpDocumentDiagnostic {
        document: McpDocumentRef {
            scope: scope.clone(),
            relative_path: relative_path.to_owned(),
        },
        id: None,
        code: "scope_read_error".to_owned(),
        message: message.into(),
    }
}

/// Catalog id displayed for a file when no declared id can be trusted.
fn file_stem(file_name: &str) -> String {
    file_name.trim_end_matches(".toml").to_owned()
}

/// Documents rejected while scanning one scope. Every rejection is recorded
/// twice on purpose: the diagnostic explains it in the scope snapshot and the
/// invalid catalog entry keeps the file visible and removable in the catalog.
#[derive(Default)]
struct ScanRejections {
    diagnostics: Vec<McpDocumentDiagnostic>,
    entries: Vec<McpCatalogEntry>,
    in_ssh_scope: bool,
}

impl ScanRejections {
    fn new(in_ssh_scope: bool) -> Self {
        Self {
            in_ssh_scope,
            ..Self::default()
        }
    }

    /// `diagnostic_id` is the id the diagnostic attributes; `entry_id` is what
    /// the catalog displays, falling back to the file stem when no id is trusted.
    fn push(
        &mut self,
        document: McpDocumentRef,
        diagnostic_id: Option<String>,
        entry_id: String,
        code: &str,
        message: String,
    ) {
        self.diagnostics.push(McpDocumentDiagnostic {
            document: document.clone(),
            id: diagnostic_id,
            code: code.to_owned(),
            message: message.clone(),
        });
        self.entries.push(invalid_catalog_entry(
            entry_id,
            document,
            self.in_ssh_scope,
            message,
        ));
    }

    fn push_scope_error(
        &mut self,
        scope: &McpScope,
        relative_path: &str,
        message: impl Into<String>,
    ) {
        self.diagnostics
            .push(scope_read_error(scope, relative_path, message));
    }

    /// The scan of a scope whose directory itself could not be read: no entry
    /// is trusted and only the diagnostics are published.
    fn into_scope_failure(self) -> ScopedMcpScan {
        ScopedMcpScan {
            entries: Vec::new(),
            diagnostics: self.diagnostics,
            effective_servers: BTreeMap::new(),
            document_revisions: BTreeMap::new(),
        }
    }
}

pub fn scan_scope_catalog(
    paths: &ConfigPaths,
    models: &pl_model::config::AgentModelConfig,
    scope: &McpScope,
) -> Result<ScopedMcpScan> {
    scan_with_host(paths, models, scope, &mut None)
}

fn scan_with_host(
    paths: &ConfigPaths,
    models: &pl_model::config::AgentModelConfig,
    scope: &McpScope,
    host: &mut Option<HostScanInternal>,
) -> Result<ScopedMcpScan> {
    if !paths.reads_user_configuration() {
        return Ok(ScopedMcpScan {
            entries: Vec::new(),
            diagnostics: Vec::new(),
            effective_servers: BTreeMap::new(),
            document_revisions: BTreeMap::new(),
        });
    }
    let host_scan = host.get_or_insert_with(|| {
        scan_host_directory(paths, models).unwrap_or_else(|error| {
            let mut scan = HostScanInternal::default();
            scan.diagnostics.push(scope_read_error(
                &McpScope::Host,
                "mcp/host",
                format!("failed to read Host MCP directory: {error}"),
            ));
            scan
        })
    });
    match scope {
        McpScope::Host => Ok(host_scan.scoped_scan()),
        McpScope::Ssh { ssh_alias } => {
            if ssh_alias.trim().is_empty() {
                return Err(PureError::ConfigError(
                    "SSH alias must not be empty".to_owned(),
                ));
            }
            scan_ssh_directory_with_host(paths, models, ssh_alias, host_scan)
        }
    }
}

#[derive(Default)]
struct HostScanInternal {
    valid_docs: BTreeMap<String, (McpDocumentRef, McpFileV1)>,
    entries: Vec<McpCatalogEntry>,
    diagnostics: Vec<McpDocumentDiagnostic>,
    effective_servers: BTreeMap<String, ScopedEffectiveMcpServer>,
    document_revisions: BTreeMap<String, u64>,
}

impl HostScanInternal {
    fn scoped_scan(&self) -> ScopedMcpScan {
        ScopedMcpScan {
            entries: self.entries.clone(),
            diagnostics: self.diagnostics.clone(),
            effective_servers: self.effective_servers.clone(),
            document_revisions: self.document_revisions.clone(),
        }
    }
}

fn is_ignored_temp_or_backup_name(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".bak") || name.ends_with(".tmp") || name.ends_with('~')
}

fn toml_files(entries: fs::ReadDir) -> std::io::Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("toml")
            && let Some(name) = path.file_name().and_then(|name| name.to_str())
            && !is_ignored_temp_or_backup_name(name)
        {
            files.push((name.to_owned(), path));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn read_scanned_document(
    path: &Path,
    file_name: &str,
    document: &McpDocumentRef,
    identity: Option<&str>,
    rejections: &mut ScanRejections,
    revisions: &mut BTreeMap<String, u64>,
) -> Option<String> {
    let label = match document.scope {
        McpScope::Host => "MCP",
        McpScope::Ssh { .. } => "SSH MCP",
    };
    let (code, message) = match read_revision(path, document) {
        Ok((bytes, revision)) => {
            revisions.insert(document.relative_path.clone(), revision);
            match String::from_utf8(bytes) {
                Ok(raw) => return Some(raw),
                Err(error) => (
                    "invalid_utf8",
                    format!(
                        "{label} file '{file_name}' is not valid UTF-8: {}",
                        error.utf8_error()
                    ),
                ),
            }
        }
        Err(DocumentReadError::Symlink) => (
            "symlink_rejected",
            format!("{label} entry '{file_name}' must not be a symlink"),
        ),
        Err(DocumentReadError::NotRegularFile) => (
            "invalid_document",
            format!("{label} entry '{file_name}' is not a regular TOML file"),
        ),
        Err(DocumentReadError::TooLarge { .. }) => (
            "document_too_large",
            format!("{label} file '{file_name}' exceeds 1 MiB limit"),
        ),
        Err(DocumentReadError::NotFound(error) | DocumentReadError::Io(error)) => (
            "io_error",
            format!("failed to read {label} file '{file_name}': {error}"),
        ),
    };
    let display_id = identity.map_or_else(|| file_stem(file_name), str::to_owned);
    rejections.push(
        document.clone(),
        identity.map(str::to_owned),
        display_id,
        code,
        message,
    );
    None
}

fn scan_host_directory(
    paths: &ConfigPaths,
    models: &pl_model::config::AgentModelConfig,
) -> Result<HostScanInternal> {
    let host_dir = paths.mcp_host_dir();
    match ensure_regular_dir(&host_dir) {
        Ok(DirectoryPresence::Absent) => return Ok(HostScanInternal::default()),
        Ok(DirectoryPresence::Present) => {}
        Err(DirectoryError::Symlink) => {
            return Err(PureError::ConfigError(
                "Host MCP directory must not be a symlink".to_owned(),
            ));
        }
        Err(DirectoryError::NotDirectory) => {
            return Err(PureError::ConfigError(
                "Host MCP path is not a directory".to_owned(),
            ));
        }
        Err(DirectoryError::Io(error)) => return Err(error.into()),
    }

    let file_names = toml_files(fs::read_dir(&host_dir)?)?;

    let mut parsed_by_id: BTreeMap<String, Vec<(McpDocumentRef, McpFileV1)>> = BTreeMap::new();
    let mut rejections = ScanRejections::new(false);
    let mut document_revisions = BTreeMap::new();

    for (file_name, path) in file_names {
        let doc_ref = McpDocumentRef {
            scope: McpScope::Host,
            relative_path: format!("mcp/host/{file_name}"),
        };
        let Some(raw_toml) = read_scanned_document(
            &path,
            &file_name,
            &doc_ref,
            None,
            &mut rejections,
            &mut document_revisions,
        ) else {
            continue;
        };

        match McpFileV1::parse_and_validate(&raw_toml, &McpScope::Host) {
            Ok(doc) => {
                parsed_by_id
                    .entry(doc.id.clone())
                    .or_default()
                    .push((doc_ref, doc));
            }
            Err(error) => {
                let peeked_id = McpFileV1::peek_id(&raw_toml);
                let display_id = peeked_id.clone().unwrap_or_else(|| file_stem(&file_name));
                rejections.push(
                    doc_ref,
                    peeked_id,
                    display_id,
                    "invalid_document",
                    error.to_string(),
                );
            }
        }
    }

    let mut valid_docs = BTreeMap::new();
    let mut entries = Vec::new();
    let mut effective_servers = BTreeMap::new();

    for (id, mut docs) in parsed_by_id {
        if docs.len() > 1 {
            let paths_list: Vec<&str> = docs
                .iter()
                .map(|(doc_ref, _)| doc_ref.relative_path.as_str())
                .collect();
            let message = format!(
                "duplicate Host MCP id '{id}' across files: {}",
                paths_list.join(", ")
            );
            for (doc_ref, _) in docs {
                rejections.push(
                    doc_ref,
                    Some(id.clone()),
                    id.clone(),
                    "duplicate_id",
                    message.clone(),
                );
            }
            continue;
        }
        let (doc_ref, doc) = docs.pop().expect("single doc");
        let built = build_scoped_entry_and_server(
            &doc_ref,
            &doc,
            models,
            &McpScope::Host,
            false,
            false,
            false,
        )?;
        if let Some((entry, scoped_server)) = built {
            entries.push(entry);
            effective_servers.insert(id.clone(), scoped_server);
            valid_docs.insert(id, (doc_ref, doc));
        }
    }

    entries.extend(rejections.entries);
    entries.sort_by(|a, b| {
        a.id.cmp(&b.id).then_with(|| {
            a.document
                .as_ref()
                .map(|d| d.relative_path.as_str())
                .cmp(&b.document.as_ref().map(|d| d.relative_path.as_str()))
        })
    });

    Ok(HostScanInternal {
        valid_docs,
        entries,
        diagnostics: rejections.diagnostics,
        effective_servers,
        document_revisions,
    })
}

fn scan_ssh_directory_with_host(
    paths: &ConfigPaths,
    models: &pl_model::config::AgentModelConfig,
    ssh_alias: &str,
    host_scan: &HostScanInternal,
) -> Result<ScopedMcpScan> {
    let scope = McpScope::Ssh {
        ssh_alias: ssh_alias.to_owned(),
    };
    let ssh_key = crate::studio::paths::storage_key(ssh_alias, "SSH server")
        .map_err(|error| PureError::ConfigError(error.to_string()))?;
    let ssh_dir = paths.mcp_ssh_dir(ssh_alias)?;
    let scope_path = format!("mcp/ssh/{ssh_key}");

    // Map canonical filename `<sha256(host_id)>.toml` -> `host_id` for all valid Host servers.
    let mut canonical_to_host_id = BTreeMap::new();
    for host_id in host_scan.valid_docs.keys() {
        let canonical = canonical_mcp_filename(host_id)?;
        canonical_to_host_id.insert(canonical, host_id.clone());
    }

    let mut occupied_host_ids = BTreeSet::new();
    let mut rejections = ScanRejections::new(true);
    // Host-level read failures stay visible in every inheriting scope.
    rejections.diagnostics.extend(
        host_scan
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "scope_read_error")
            .cloned(),
    );
    let mut entries = Vec::new();
    let mut effective_servers = BTreeMap::new();
    let mut document_revisions = BTreeMap::new();

    let ssh_dir_exists = match ensure_regular_dir(&ssh_dir) {
        Ok(DirectoryPresence::Present) => true,
        Ok(DirectoryPresence::Absent) => false,
        Err(DirectoryError::Symlink | DirectoryError::NotDirectory) => {
            rejections.push_scope_error(
                &scope,
                &scope_path,
                "SSH MCP path is not a regular directory",
            );
            return Ok(rejections.into_scope_failure());
        }
        Err(DirectoryError::Io(error)) => {
            rejections.push_scope_error(
                &scope,
                &scope_path,
                format!("failed to inspect SSH MCP directory: {error}"),
            );
            return Ok(rejections.into_scope_failure());
        }
    };

    if ssh_dir_exists {
        let dir_entries = match fs::read_dir(&ssh_dir) {
            Ok(entries) => entries,
            Err(error) => {
                rejections.push_scope_error(
                    &scope,
                    &scope_path,
                    format!("failed to read SSH MCP directory: {error}"),
                );
                return Ok(rejections.into_scope_failure());
            }
        };
        let raw_entries = match toml_files(dir_entries) {
            Ok(entries) => entries,
            Err(error) => {
                rejections.push_scope_error(
                    &scope,
                    &scope_path,
                    format!("failed to enumerate SSH MCP directory: {error}"),
                );
                return Ok(rejections.into_scope_failure());
            }
        };

        for (file_name, path) in raw_entries {
            let matched_host_id = canonical_to_host_id.get(&file_name).cloned();
            if let Some(host_id) = &matched_host_id {
                // Any shape occupying the canonical TOML slot blocks inheritance.
                occupied_host_ids.insert(host_id.clone());
            }
            let doc_ref = McpDocumentRef {
                scope: scope.clone(),
                relative_path: format!("mcp/ssh/{ssh_key}/{file_name}"),
            };
            let Some(raw_toml) = read_scanned_document(
                &path,
                &file_name,
                &doc_ref,
                matched_host_id.as_deref(),
                &mut rejections,
                &mut document_revisions,
            ) else {
                continue;
            };

            match McpFileV1::parse_and_validate(&raw_toml, &scope) {
                Ok(doc) => {
                    let expected_filename = canonical_mcp_filename(&doc.id)?;
                    if file_name != expected_filename {
                        // Filename does not match `storage_key(doc.id)`.
                        let (code, display_id, message) = if let Some(host_id) = &matched_host_id {
                            (
                                "file_identity_mismatch".to_owned(),
                                host_id.clone(),
                                format!(
                                    "SSH MCP file '{file_name}' occupies Host id '{host_id}' slot but declares mismatched id '{}'",
                                    doc.id
                                ),
                            )
                        } else {
                            (
                                "invalid_filename".to_owned(),
                                doc.id.clone(),
                                format!(
                                    "SSH MCP file '{file_name}' does not match canonical filename '{expected_filename}' for id '{}'",
                                    doc.id
                                ),
                            )
                        };
                        rejections.push(
                            doc_ref,
                            Some(display_id.clone()),
                            display_id,
                            &code,
                            message,
                        );
                        continue;
                    }

                    occupied_host_ids.insert(doc.id.clone());
                    let host_has_id = host_scan.valid_docs.contains_key(&doc.id);
                    let built = build_scoped_entry_and_server(
                        &doc_ref,
                        &doc,
                        models,
                        &scope,
                        false,
                        true,
                        host_has_id,
                    )?;
                    if let Some((entry, scoped_server)) = built {
                        entries.push(entry);
                        effective_servers.insert(doc.id.clone(), scoped_server);
                    } else if matches!(doc.spec, McpFileSpecV1::Disabled) {
                        let shadowed_builtin = host_scan
                            .valid_docs
                            .get(&doc.id)
                            .is_some_and(|(_, d)| matches!(d.spec, McpFileSpecV1::Builtin { .. }));
                        entries.push(McpCatalogEntry {
                            id: doc.id.clone(),
                            document: Some(doc_ref),
                            config_status: McpConfigStatusKind::ShadowedDisable,
                            effective_source: McpEffectiveSource::SshDisabledTombstone,
                            execution_location: None,
                            transport: None,
                            endpoint_summary: None,
                            built_in: shadowed_builtin,
                            inherited_from_host: false,
                            overridden_in_scope: true,
                            can_override_in_ssh: true,
                            can_disable_in_ssh: false,
                            can_restore_inheritance: true,
                            message: Some(
                                "Disabled in this SSH environment (inheritance blocked)".to_owned(),
                            ),
                        });
                    }
                }
                Err(error) => {
                    let peeked_id = McpFileV1::peek_id(&raw_toml);
                    let display_id = matched_host_id
                        .clone()
                        .or(peeked_id.clone())
                        .unwrap_or_else(|| file_stem(&file_name));
                    rejections.push(
                        doc_ref,
                        matched_host_id.or(peeked_id),
                        display_id,
                        "invalid_document",
                        error.to_string(),
                    );
                }
            }
        }
    }

    // Inherit any valid Host document whose id slot is NOT occupied in this SSH scope.
    for (host_id, (host_doc_ref, host_doc)) in &host_scan.valid_docs {
        if occupied_host_ids.contains(host_id) {
            continue;
        }
        if let Some((entry, scoped_server)) = build_scoped_entry_and_server(
            host_doc_ref,
            host_doc,
            models,
            &scope,
            true,
            false,
            false,
        )? {
            entries.push(entry);
            effective_servers.insert(host_id.clone(), scoped_server);
        }
    }

    entries.extend(rejections.entries);
    entries.sort_by(|a, b| {
        a.id.cmp(&b.id).then_with(|| {
            a.document
                .as_ref()
                .map(|d| d.relative_path.as_str())
                .cmp(&b.document.as_ref().map(|d| d.relative_path.as_str()))
        })
    });

    Ok(ScopedMcpScan {
        entries,
        diagnostics: rejections.diagnostics,
        effective_servers,
        document_revisions,
    })
}

fn build_scoped_entry_and_server(
    doc_ref: &McpDocumentRef,
    doc: &McpFileV1,
    models: &pl_model::config::AgentModelConfig,
    scope: &McpScope,
    inherited_from_host: bool,
    overridden_in_scope: bool,
    host_has_id: bool,
) -> Result<Option<(McpCatalogEntry, ScopedEffectiveMcpServer)>> {
    let is_ssh_override = matches!(scope, McpScope::Ssh { .. }) && !inherited_from_host;
    let ssh_alias = match scope {
        McpScope::Host => None,
        McpScope::Ssh { ssh_alias } => Some(ssh_alias.clone()),
    };

    match &doc.spec {
        McpFileSpecV1::Disabled => Ok(None),
        McpFileSpecV1::Server(config) => {
            let effective_source = match (scope, inherited_from_host) {
                (McpScope::Host, _) => McpEffectiveSource::HostServer,
                (McpScope::Ssh { .. }, true) => McpEffectiveSource::InheritedHostServer,
                (McpScope::Ssh { .. }, false) => McpEffectiveSource::SshOverrideServer,
            };
            let execution_location = match (is_ssh_override, config.transport) {
                (false, McpServerTransport::Stdio) => McpExecutionLocation::HostLocal,
                (false, McpServerTransport::StreamableHttp) => {
                    McpExecutionLocation::HostRemoteStreamableHttp
                }
                (true, McpServerTransport::Stdio) => McpExecutionLocation::SshRemote {
                    ssh_alias: ssh_alias.clone().unwrap_or_default(),
                },
                (true, McpServerTransport::StreamableHttp) => {
                    McpExecutionLocation::SshRemoteStreamableHttp {
                        ssh_alias: ssh_alias.unwrap_or_default(),
                    }
                }
            };
            let (config_status, status_kind, status_message) = if !config.enabled {
                (
                    McpConfigStatusKind::Disabled,
                    McpServerStatusKind::Disabled,
                    None,
                )
            } else if !is_ssh_override
                && config.transport == McpServerTransport::StreamableHttp
                && let Some(env_var) = config.bearer_token_env_var.as_deref()
                && std::env::var(env_var)
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
                    .is_none()
            {
                (
                    McpConfigStatusKind::MissingPrereq,
                    McpServerStatusKind::MissingCredential,
                    Some(format!(
                        "Set environment variable '{env_var}' to enable this server"
                    )),
                )
            } else {
                (
                    McpConfigStatusKind::Enabled,
                    McpServerStatusKind::Enabled,
                    None,
                )
            };

            let bearer_token = if !is_ssh_override
                && config.transport == McpServerTransport::StreamableHttp
                && let Some(env_var) = config.bearer_token_env_var.as_deref()
            {
                std::env::var(env_var)
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            } else {
                None
            };

            let endpoint_summary = config.endpoint_summary();
            let transport_label = config.transport.as_str().to_owned();
            let effective = EffectiveMcpServerConfig {
                id: doc.id.clone(),
                config: config.as_ref().clone(),
                source_kind: McpServerSourceKind::User,
                source_label: "User".to_owned(),
                source_detail: None,
                status_kind,
                status_message: status_message.clone(),
                mutation_policy: McpServerMutationPolicy::UserEditable,
                bearer_token,
                tool_effect: None,
                execution_context: McpExecutionContext::Host,
            };
            let entry = McpCatalogEntry {
                id: doc.id.clone(),
                document: Some(doc_ref.clone()),
                config_status,
                effective_source,
                execution_location: Some(execution_location.clone()),
                transport: Some(transport_label),
                endpoint_summary: Some(endpoint_summary),
                built_in: false,
                inherited_from_host,
                overridden_in_scope,
                can_override_in_ssh: matches!(scope, McpScope::Ssh { .. }) && inherited_from_host,
                can_disable_in_ssh: matches!(scope, McpScope::Ssh { .. })
                    && (inherited_from_host || host_has_id),
                can_restore_inheritance: matches!(scope, McpScope::Ssh { .. })
                    && overridden_in_scope,
                message: status_message,
            };
            let scoped = ScopedEffectiveMcpServer {
                id: doc.id.clone(),
                document: doc_ref.clone(),
                config_status,
                effective_source,
                execution_location,
                built_in: false,
                server: effective,
            };
            Ok(Some((entry, scoped)))
        }
        McpFileSpecV1::Builtin {
            enabled,
            required,
            builtin_id,
            cwd,
        } => {
            let effective = build_builtin_effective_config(
                builtin_id,
                *enabled,
                *required,
                cwd.clone(),
                models,
            )
            .ok_or_else(|| {
                PureError::ConfigError(format!("unknown built-in MCP server '{builtin_id}'"))
            })?;
            let effective_source = match (scope, inherited_from_host) {
                (McpScope::Host, _) => McpEffectiveSource::HostBuiltin,
                (McpScope::Ssh { .. }, true) => McpEffectiveSource::InheritedHostBuiltin,
                (McpScope::Ssh { .. }, false) => McpEffectiveSource::SshOverrideBuiltin,
            };
            let execution_location = match (is_ssh_override, effective.config.transport) {
                (false, McpServerTransport::Stdio) => McpExecutionLocation::HostLocal,
                (false, McpServerTransport::StreamableHttp) => {
                    McpExecutionLocation::HostRemoteStreamableHttp
                }
                (true, McpServerTransport::Stdio) => McpExecutionLocation::SshRemote {
                    ssh_alias: ssh_alias.clone().unwrap_or_default(),
                },
                (true, McpServerTransport::StreamableHttp) => {
                    McpExecutionLocation::SshRemoteStreamableHttp {
                        ssh_alias: ssh_alias.unwrap_or_default(),
                    }
                }
            };
            let config_status = match effective.status_kind {
                McpServerStatusKind::Enabled => McpConfigStatusKind::Enabled,
                McpServerStatusKind::Disabled => McpConfigStatusKind::Disabled,
                McpServerStatusKind::MissingCredential => McpConfigStatusKind::MissingPrereq,
            };
            let endpoint_summary = effective.config.endpoint_summary();
            let transport_label = effective.config.transport.as_str().to_owned();
            let message = effective.status_message.clone();
            let entry = McpCatalogEntry {
                id: doc.id.clone(),
                document: Some(doc_ref.clone()),
                config_status,
                effective_source,
                execution_location: Some(execution_location.clone()),
                transport: Some(transport_label),
                endpoint_summary: Some(endpoint_summary),
                built_in: true,
                inherited_from_host,
                overridden_in_scope,
                can_override_in_ssh: matches!(scope, McpScope::Ssh { .. }) && inherited_from_host,
                can_disable_in_ssh: matches!(scope, McpScope::Ssh { .. }),
                can_restore_inheritance: matches!(scope, McpScope::Ssh { .. })
                    && overridden_in_scope,
                message,
            };
            let scoped = ScopedEffectiveMcpServer {
                id: doc.id.clone(),
                document: doc_ref.clone(),
                config_status,
                effective_source,
                execution_location,
                built_in: true,
                server: effective,
            };
            Ok(Some((entry, scoped)))
        }
    }
}

fn invalid_catalog_entry(
    id: String,
    document: McpDocumentRef,
    in_ssh_scope: bool,
    message: String,
) -> McpCatalogEntry {
    McpCatalogEntry {
        built_in: false,
        id,
        document: Some(document),
        config_status: McpConfigStatusKind::InvalidDocument,
        effective_source: McpEffectiveSource::InvalidFile,
        execution_location: None,
        transport: None,
        endpoint_summary: None,
        inherited_from_host: false,
        overridden_in_scope: in_ssh_scope,
        can_override_in_ssh: false,
        can_disable_in_ssh: false,
        can_restore_inheritance: in_ssh_scope,
        message: Some(message),
    }
}

pub fn resolve_scoped_servers_for_thread(
    scoped: BTreeMap<String, ScopedEffectiveMcpServer>,
    scope: &McpScope,
    workspace_root: &Path,
    host_base_cwd: &Path,
    remote_binding: Option<WorkspaceExecutionBinding>,
) -> Result<BTreeMap<String, ResolvedThreadMcpServer>> {
    let mut resolved = BTreeMap::new();
    for (id, mut entry) in scoped {
        if !entry.server.config.enabled
            || !matches!(
                entry.config_status,
                McpConfigStatusKind::Enabled | McpConfigStatusKind::MissingPrereq
            )
        {
            continue;
        }
        match &entry.execution_location {
            McpExecutionLocation::HostLocal | McpExecutionLocation::HostRemoteStreamableHttp => {
                entry.server.execution_context = McpExecutionContext::Host;
            }
            McpExecutionLocation::SshRemote { .. }
            | McpExecutionLocation::SshRemoteStreamableHttp { .. } => {
                let binding = remote_binding.clone().ok_or_else(|| {
                    PureError::ConfigError(format!(
                        "remote MCP server '{id}' requires an active SSH execution binding"
                    ))
                })?;
                entry.server.execution_context = McpExecutionContext::Remote { binding };
            }
        }

        if entry.server.config.transport == McpServerTransport::Stdio {
            let expanded_cwd = resolve_stdio_cwd(
                entry.server.config.cwd.as_deref(),
                scope,
                entry.effective_source,
                workspace_root,
                host_base_cwd,
            )?;
            entry.server.config.cwd = Some(expanded_cwd);
        }

        resolved.insert(
            id.clone(),
            ResolvedThreadMcpServer {
                id,
                effective_source: entry.effective_source,
                execution_location: entry.execution_location,
                built_in: entry.built_in,
                server: entry.server,
            },
        );
    }
    Ok(resolved)
}

pub fn resolve_stdio_cwd(
    configured_cwd: Option<&str>,
    scope: &McpScope,
    effective_source: McpEffectiveSource,
    workspace_root: &Path,
    host_base_cwd: &Path,
) -> Result<String> {
    if let Some(raw) = configured_cwd
        && raw.trim().is_empty()
    {
        return Err(PureError::ConfigError(
            "MCP stdio cwd must not be empty when specified".to_owned(),
        ));
    }
    let is_remote_stdio = matches!(
        effective_source,
        McpEffectiveSource::SshOverrideServer | McpEffectiveSource::SshOverrideBuiltin
    );
    let base_dir = match (scope, is_remote_stdio) {
        (McpScope::Host, _) => workspace_root,
        (McpScope::Ssh { .. }, true) => workspace_root,
        (McpScope::Ssh { .. }, false) => host_base_cwd,
    };

    match configured_cwd {
        None => Ok(base_dir.to_string_lossy().into_owned()),
        Some(raw) => {
            if is_remote_stdio {
                if raw.starts_with('/') {
                    Ok(raw.to_owned())
                } else {
                    let base = base_dir.to_string_lossy();
                    let trimmed = base.trim_end_matches('/');
                    if trimmed.is_empty() {
                        Ok(format!("/{raw}"))
                    } else {
                        Ok(format!("{trimmed}/{raw}"))
                    }
                }
            } else {
                let path = Path::new(raw);
                if path.is_absolute() {
                    Ok(raw.to_owned())
                } else {
                    Ok(base_dir.join(path).to_string_lossy().into_owned())
                }
            }
        }
    }
}

fn host_id_exists_in_other_file(
    paths: &ConfigPaths,
    target_id: &str,
    ignore_path: &Path,
) -> std::result::Result<bool, McpDocumentError> {
    let host_dir = paths.mcp_host_dir();
    let entries = match fs::read_dir(&host_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(McpDocumentError::Io(error.to_string())),
    };
    for (_, path) in toml_files(entries).map_err(|error| McpDocumentError::Io(error.to_string()))? {
        if path == ignore_path {
            continue;
        }
        if let Ok(bytes) = read_regular_file_bounded(&path, MAX_MCP_DOCUMENT_BYTES as u64)
            && let Ok(raw) = std::str::from_utf8(&bytes)
            && McpFileV1::peek_id(raw).as_deref() == Some(target_id)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{StudioConfig, document_revision};

    #[test]
    fn document_revisions_fit_desktop_integers_and_distinguish_edits() {
        let path = "mcp/host/fixture.toml";
        let before = document_revision(path, b"previous contents");
        let after = document_revision(path, b"new contents");
        assert!((1..=i64::MAX as u64).contains(&before));
        assert!((1..=i64::MAX as u64).contains(&after));
        assert_ne!(before, after);
    }

    #[test]
    fn host_and_ssh_use_the_same_scan_and_publish_only_changed_scopes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(directory.path());
        let models = StudioConfig::default_config()?.models;
        let resource = McpCatalogResource::new(&paths, &models);
        let ssh = McpScope::Ssh {
            ssh_alias: "fixture".into(),
        };
        let (_, mut ssh_updates) = resource.subscribe(&paths, &models, &ssh)?;
        let mut host_updates = resource.watch_catalog(&paths, &models, &McpScope::Host)?;
        let (receipt, changed) = resource.create_document(
            &paths,
            &models,
            &CreateMcpDocumentRequest {
                scope: McpScope::Host,
                id: "shared".into(),
                raw_toml: "schema_version = 1\nid = \"shared\"\nkind = \"server\"\ntransport = \"streamableHttp\"\nurl = \"https://example.com/mcp\"\n".into(),
            },
        ).unwrap();
        assert_eq!(&changed, &[McpScope::Host, ssh.clone()]);
        let ssh_revision = resource.read_catalog(&paths, &models, &ssh)?.revision;
        assert_eq!(*ssh_updates.borrow_and_update(), ssh_revision);
        assert_eq!(*host_updates.borrow_and_update(), receipt.snapshot.revision);
        let (_, changed) =
            resource.adopt_scan_with_inheritance(&paths, &models, &McpScope::Host)?;
        assert_eq!(changed, [McpScope::Host]);
        assert!(!host_updates.has_changed().unwrap());
        assert!(!ssh_updates.has_changed().unwrap());

        let mut prepared_host = None;
        let original = scan_with_host(&paths, &models, &McpScope::Host, &mut prepared_host)?;
        let document = receipt.document.unwrap();
        fs::remove_file(resolve_document_path(&paths, &document).unwrap())?;
        let inherited = scan_with_host(&paths, &models, &ssh, &mut prepared_host)?;
        assert!(original.effective_servers.contains_key("shared"));
        assert!(inherited.effective_servers.contains_key("shared"));
        assert!(
            !scan_scope_catalog(&paths, &models, &ssh)?
                .effective_servers
                .contains_key("shared")
        );
        assert!(!ssh_updates.has_changed().unwrap());
        Ok(())
    }

    #[test]
    fn thread_host_reload_publishes_other_registered_catalogs_without_granting_authority()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(temp.path());
        let models = StudioConfig::default_config()?.models;
        fs::create_dir_all(paths.mcp_host_dir())?;
        let resource = McpCatalogResource::new(&paths, &models);
        let a = McpScope::Ssh {
            ssh_alias: "a".into(),
        };
        let b = McpScope::Ssh {
            ssh_alias: "b".into(),
        };
        // Only a directory subscription exists for b, with no Thread or reconnect owner.
        let (mut before, mut updates) = resource.subscribe(&paths, &models, &b)?;
        let authority = resource.configuration_authorization(&b).unwrap().0;
        let path = paths.mcp_host_dir().join("shared.toml");
        let document = |url: &str| {
            format!(
                "schema_version = 1\nid = \"shared\"\nkind = \"server\"\ntransport = \"streamableHttp\"\nurl = \"{url}\"\n"
            )
        };
        for url in [
            Some("https://original.example/mcp"),
            Some("https://replacement.example/mcp"),
            None,
        ] {
            match url {
                Some(url) => fs::write(&path, document(url))?,
                None => fs::remove_file(&path)?,
            }
            resource.reload_thread_scope(&paths, &models, &a)?;
            let after = resource.read_catalog(&paths, &models, &b)?;
            assert_eq!(after.scope, b);
            assert_eq!(after.revision, before.revision + 1);
            assert!(after.diagnostics.is_empty());
            if let Some(url) = url {
                assert_eq!(after.entries.len(), 1);
                assert_eq!(after.entries[0].id, "shared");
                assert!(after.entries[0].inherited_from_host);
                assert_eq!(after.entries[0].endpoint_summary.as_deref(), Some(url));
            } else {
                assert!(after.entries.is_empty());
            }
            assert!(updates.has_changed().unwrap());
            assert_eq!(*updates.borrow_and_update(), after.revision);
            // A later directory reader must see the same already-updated cache.
            let (later, later_updates) = resource.subscribe(&paths, &models, &b)?;
            assert_eq!(later, after);
            assert_eq!(*later_updates.borrow(), after.revision);
            // Directory publication never renews b's execution authority.
            assert_eq!(
                resource.configuration_authorization(&b).unwrap().0,
                authority
            );
            assert!(!authority.is_active());

            if let Some(url) = url {
                fs::write(&path, format!("{}# comment only\n", document(url)))?;
            }
            resource.reload_thread_scope(&paths, &models, &a)?;
            assert_eq!(resource.read_catalog(&paths, &models, &b)?, after);
            assert!(!updates.has_changed().unwrap());
            before = after;
        }
        assert_eq!(
            resource.tracked_scopes(),
            BTreeSet::from([McpScope::Host, a, b])
        );
        Ok(())
    }

    #[test]
    fn thread_host_reload_publishes_inherited_read_diagnostics_without_effective_servers()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(temp.path());
        let models = StudioConfig::default_config()?.models;
        let host_dir = paths.mcp_host_dir();
        fs::create_dir_all(&host_dir)?;
        let resource = McpCatalogResource::new(&paths, &models);
        let a = McpScope::Ssh {
            ssh_alias: "a".into(),
        };
        let b = McpScope::Ssh {
            ssh_alias: "b".into(),
        };
        let (baseline, mut updates) = resource.subscribe(&paths, &models, &b)?;
        let authority = resource.configuration_authorization(&b).unwrap().0;
        let authority_updates = resource.subscribe_authority(&b).unwrap();
        assert!(baseline.entries.is_empty() && baseline.diagnostics.is_empty());

        // A deterministic directory read failure, without permissions or network.
        fs::remove_dir(&host_dir)?;
        fs::write(&host_dir, "not a directory")?;
        resource.reload_thread_scope(&paths, &models, &a)?;
        let failed = resource.read_catalog(&paths, &models, &b)?;
        assert!(failed.entries.is_empty());
        assert_eq!(failed.revision, baseline.revision + 1);
        assert_eq!(failed.diagnostics.len(), 1);
        assert_eq!(failed.diagnostics[0].document.scope, McpScope::Host);
        assert_eq!(failed.diagnostics[0].code, "scope_read_error");
        assert!(failed.diagnostics[0].message.contains("not a directory"));
        assert!(updates.has_changed().unwrap());
        assert_eq!(*updates.borrow_and_update(), failed.revision);
        assert_eq!(
            resource
                .read_catalog(&paths, &models, &McpScope::Host)?
                .entries,
            baseline.entries
        );
        assert_eq!(
            resource.configuration_authorization(&b).unwrap().0,
            authority
        );
        assert!(authority.is_active());
        assert!(!authority_updates.has_changed().unwrap());

        resource.reload_thread_scope(&paths, &models, &a)?;
        assert_eq!(resource.read_catalog(&paths, &models, &b)?, failed);
        assert!(!updates.has_changed().unwrap());

        fs::remove_file(&host_dir)?;
        fs::create_dir(&host_dir)?;
        resource.reload_thread_scope(&paths, &models, &a)?;
        let recovered = resource.read_catalog(&paths, &models, &b)?;
        assert!(recovered.entries.is_empty() && recovered.diagnostics.is_empty());
        assert_eq!(recovered.revision, failed.revision + 1);
        assert!(updates.has_changed().unwrap());
        assert_eq!(*updates.borrow_and_update(), recovered.revision);
        assert!(authority.is_active());
        assert!(!authority_updates.has_changed().unwrap());
        Ok(())
    }

    #[test]
    fn configuration_authority_tracks_effective_scopes_not_catalog_noise() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(temp.path());
        let config = StudioConfig::default_config()?;
        let resource = McpCatalogResource::new(&paths, &config.models);
        let document = |url: &str| {
            format!(
                "schema_version = 1\nid = \"shared\"\nkind = \"server\"\ntransport = \"streamableHttp\"\nurl = \"{url}\"\n"
            )
        };
        let (receipt, _) = resource
            .create_document(
                &paths,
                &config.models,
                &CreateMcpDocumentRequest {
                    scope: McpScope::Host,
                    id: "shared".into(),
                    raw_toml: document("https://original.example/mcp"),
                },
            )
            .unwrap();
        let inherited = McpScope::Ssh {
            ssh_alias: "inherits".into(),
        };
        let overridden = McpScope::Ssh {
            ssh_alias: "overrides".into(),
        };
        resource.read_catalog(&paths, &config.models, &inherited)?;
        resource
            .create_document(
                &paths,
                &config.models,
                &CreateMcpDocumentRequest {
                    scope: overridden.clone(),
                    id: "shared".into(),
                    raw_toml: document("https://independent.example/mcp"),
                },
            )
            .unwrap();
        let authority = |scope: &McpScope| resource.configuration_authorization(scope).unwrap().0;
        let old_host = authority(&McpScope::Host);
        let old_inherited = authority(&inherited);
        let independent = authority(&overridden);
        let mut host_updates = resource.subscribe_authority(&McpScope::Host).unwrap();
        let mut inherited_updates = resource.subscribe_authority(&inherited).unwrap();
        let independent_updates = resource.subscribe_authority(&overridden).unwrap();
        let host_revision = *host_updates.borrow_and_update();
        let inherited_revision = *inherited_updates.borrow_and_update();
        let path = resolve_document_path(&paths, receipt.document.as_ref().unwrap()).unwrap();

        fs::write(
            &path,
            format!(
                "{}# comment only\n",
                document("https://original.example/mcp")
            ),
        )?;
        resource.adopt_scan(&paths, &config.models, &McpScope::Host)?;
        assert_eq!(authority(&McpScope::Host), old_host);
        assert!(old_host.is_active() && old_inherited.is_active() && independent.is_active());
        assert!(!host_updates.has_changed().unwrap());
        assert!(!inherited_updates.has_changed().unwrap());
        assert!(!independent_updates.has_changed().unwrap());

        // Only adopt Host here: inherited authority must expire before its own later scan.
        fs::write(&path, document("https://replacement.example/mcp"))?;
        resource.adopt_scan(&paths, &config.models, &McpScope::Host)?;
        assert!(!old_host.is_active() && !old_inherited.is_active());
        assert!(independent.is_active());
        assert_eq!(authority(&overridden), independent);
        assert!(host_updates.has_changed().unwrap());
        assert!(inherited_updates.has_changed().unwrap());
        assert!(!independent_updates.has_changed().unwrap());
        assert_eq!(*host_updates.borrow_and_update(), host_revision + 1);
        assert_eq!(
            *inherited_updates.borrow_and_update(),
            inherited_revision + 1
        );

        resource.adopt_scan(&paths, &config.models, &inherited)?;
        let snapshot = resource.resolve_thread_mcp_snapshot(
            &paths,
            &config.models,
            &inherited,
            temp.path(),
            temp.path(),
            None,
        )?;
        assert!(snapshot.authorization.is_active());
        assert_ne!(snapshot.authorization, old_inherited);
        assert_eq!(
            *inherited_updates.borrow_and_update(),
            inherited_revision + 2
        );
        assert!(!host_updates.has_changed().unwrap());
        assert!(!independent_updates.has_changed().unwrap());
        assert_eq!(
            snapshot.servers["shared"].server.config.url.as_deref(),
            Some("https://replacement.example/mcp")
        );
        assert_eq!(
            snapshot.catalog_revision,
            resource
                .read_catalog(&paths, &config.models, &inherited)?
                .revision
        );

        fs::remove_file(path)?;
        resource.adopt_scan(&paths, &config.models, &McpScope::Host)?;
        assert!(!snapshot.authorization.is_active());
        assert!(independent.is_active());
        Ok(())
    }

    #[test]
    fn ssh_scope_inherits_overrides_disables_and_fails_closed_without_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(temp.path());
        let config = StudioConfig::default_config().unwrap();
        let resource = McpCatalogResource::new(&paths, &config.models);

        // 1. Create two Host MCP servers: `shared_git` and `shared_http`.
        let (git_receipt, _) = resource
            .create_document(
                &paths,
                &config.models,
                &CreateMcpDocumentRequest {
                    scope: McpScope::Host,
                    id: "shared_git".to_owned(),
                    raw_toml: r#"schema_version = 1
id = "shared_git"
kind = "server"
enabled = true
required = true
transport = "stdio"
command = "uvx"
args = ["mcp-server-git"]
cwd = "tools/git"
"#
                    .to_owned(),
                },
            )
            .unwrap();
        assert!(git_receipt.document.is_some());

        let (_http_receipt, _) = resource
            .create_document(
                &paths,
                &config.models,
                &CreateMcpDocumentRequest {
                    scope: McpScope::Host,
                    id: "shared_http".to_owned(),
                    raw_toml: r#"schema_version = 1
id = "shared_http"
kind = "server"
enabled = true
transport = "streamableHttp"
url = "https://host.example.com/mcp"
"#
                    .to_owned(),
                },
            )
            .unwrap();

        let ssh_scope = McpScope::Ssh {
            ssh_alias: "gpu-box".to_owned(),
        };

        // T18: Unoverridden Host servers are inherited in SSH scope and execute on Host.
        let ssh_initial = resource
            .read_catalog(&paths, &config.models, &ssh_scope)
            .unwrap();
        let inherited_git = ssh_initial
            .entries
            .iter()
            .find(|e| e.id == "shared_git")
            .unwrap();
        assert_eq!(
            inherited_git.effective_source,
            McpEffectiveSource::InheritedHostServer
        );
        assert_eq!(
            inherited_git.execution_location,
            Some(McpExecutionLocation::HostLocal)
        );
        assert!(inherited_git.inherited_from_host);
        assert!(inherited_git.can_override_in_ssh);
        assert!(inherited_git.can_disable_in_ssh);
        let inherited_servers = resource
            .effective_servers_for_scope(&paths, &config.models, &ssh_scope)
            .unwrap();
        assert!(inherited_servers["shared_git"].server.config.required);

        // Inherited stdio cwd resolves against host_base_cwd, NOT remote workspace_root.
        let resolved_inherited_cwd = resolve_stdio_cwd(
            Some("tools/git"),
            &ssh_scope,
            McpEffectiveSource::InheritedHostServer,
            Path::new("/remote/workspace"),
            Path::new("/host/home"),
        )
        .unwrap();
        assert_eq!(
            resolved_inherited_cwd,
            Path::new("/host/home").join("tools/git").to_string_lossy()
        );

        // T19: Override `shared_git` in SSH scope -> executes on SshRemote and resolves cwd against remote workspace_root.
        let (override_receipt, _) = resource
            .create_document(
                &paths,
                &config.models,
                &CreateMcpDocumentRequest {
                    scope: ssh_scope.clone(),
                    id: "shared_git".to_owned(),
                    raw_toml: r#"schema_version = 1
id = "shared_git"
kind = "server"
enabled = true
transport = "stdio"
command = "/usr/local/bin/mcp-git-remote"
cwd = "sub/remote"
"#
                    .to_owned(),
                },
            )
            .unwrap();
        let overridden_git = override_receipt
            .snapshot
            .entries
            .iter()
            .find(|e| e.id == "shared_git")
            .unwrap();
        assert_eq!(
            overridden_git.effective_source,
            McpEffectiveSource::SshOverrideServer
        );
        assert_eq!(
            overridden_git.execution_location,
            Some(McpExecutionLocation::SshRemote {
                ssh_alias: "gpu-box".to_owned()
            })
        );
        assert!(overridden_git.overridden_in_scope);
        assert!(overridden_git.can_restore_inheritance);
        let overridden_servers = resource
            .effective_servers_for_scope(&paths, &config.models, &ssh_scope)
            .unwrap();
        assert!(!overridden_servers["shared_git"].server.config.required);

        let resolved_remote_cwd = resolve_stdio_cwd(
            Some("sub/remote"),
            &ssh_scope,
            McpEffectiveSource::SshOverrideServer,
            Path::new("/remote/workspace"),
            Path::new("/host/home"),
        )
        .unwrap();
        assert_eq!(resolved_remote_cwd, "/remote/workspace/sub/remote");

        // T20: Disable `shared_http` in SSH scope via `kind = "disabled"` tombstone -> suppressed from effective servers,
        // and deleting the tombstone restores Host inheritance.
        let (tombstone_receipt, _) = resource
            .create_document(
                &paths,
                &config.models,
                &CreateMcpDocumentRequest {
                    scope: ssh_scope.clone(),
                    id: "shared_http".to_owned(),
                    raw_toml: r#"schema_version = 1
id = "shared_http"
kind = "disabled"
"#
                    .to_owned(),
                },
            )
            .unwrap();
        let tombstone_entry = tombstone_receipt
            .snapshot
            .entries
            .iter()
            .find(|e| e.id == "shared_http")
            .unwrap();
        assert_eq!(
            tombstone_entry.effective_source,
            McpEffectiveSource::SshDisabledTombstone
        );
        assert_eq!(
            tombstone_entry.config_status,
            McpConfigStatusKind::ShadowedDisable
        );
        let effective_with_tombstone = resource
            .effective_servers_for_scope(&paths, &config.models, &ssh_scope)
            .unwrap();
        assert!(!effective_with_tombstone.contains_key("shared_http"));

        let (after_delete_tombstone, _) = resource
            .delete_document(
                &paths,
                &config.models,
                &DeleteMcpDocumentRequest {
                    document: tombstone_receipt.document.unwrap(),
                    expected_revision: tombstone_receipt.revision,
                },
            )
            .unwrap();
        let restored_http = after_delete_tombstone
            .snapshot
            .entries
            .iter()
            .find(|e| e.id == "shared_http")
            .unwrap();
        assert_eq!(
            restored_http.effective_source,
            McpEffectiveSource::InheritedHostServer
        );
        let effective_after_restore = resource
            .effective_servers_for_scope(&paths, &config.models, &ssh_scope)
            .unwrap();
        assert!(effective_after_restore.contains_key("shared_http"));

        // T21: Invalid SSH override file occupies the `shared_http` id slot and fails closed without falling back to Host.
        let invalid_ssh_doc = canonical_document_ref(&ssh_scope, "shared_http").unwrap();
        let invalid_ssh_path = resolve_document_path(&paths, &invalid_ssh_doc).unwrap();
        fs::create_dir_all(invalid_ssh_path.parent().unwrap()).unwrap();
        fs::write(
            &invalid_ssh_path,
            "schema_version = 1\nid = \"shared_http\"\nkind = \"server\"\ntransport = \"stdio\"\n",
        )
        .unwrap();
        let (corrupted_snapshot, _) = resource
            .adopt_scan(&paths, &config.models, &ssh_scope)
            .unwrap();
        let corrupted_entry = corrupted_snapshot
            .entries
            .iter()
            .find(|e| e.id == "shared_http")
            .unwrap();
        assert_eq!(
            corrupted_entry.config_status,
            McpConfigStatusKind::InvalidDocument
        );
        assert_eq!(
            corrupted_entry.effective_source,
            McpEffectiveSource::InvalidFile
        );
        let effective_with_corrupted_override = resource
            .effective_servers_for_scope(&paths, &config.models, &ssh_scope)
            .unwrap();
        assert!(
            !effective_with_corrupted_override.contains_key("shared_http"),
            "invalid SSH override must fail closed and never fall back to Host server"
        );
    }
}
