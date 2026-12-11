//! `catalog.toml`: 轻量会话目录摘要的持久化所有者。
//!
//! 启动时为目录 owner 建立当前摘要，不读取任何会话
//! `state.toml` 或 `history.sqlite`（design/17 §17.1、§17.2）。文件按会话目录事实
//! （`sessions`）与成员事实（`agents`）两级记录：会话标题、排序时间、归档、工作区
//! 与分发设置唯一归属会话记录；成员关系（`parent_agent_id`）、定义 ID、backend
//! 绑定与目录状态唯一归属成员记录。当前上下文、Turn、历史正文、指令正文、
//! 请求/工具结果与执行资源一律不在其中，当前展示由运行期目录 owner 交付。
//!
//! 文件使用版本化 schema、CAS revision 与原子写入；运行期目录（`StudioDirectoryState`）
//! 与冻结保存批次分别负责当前查询和持久化，不在查询时合并两份当前态。

use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};

use crate::records::{AgentDirectoryRecord, SessionDirectoryRecord};
use crate::toml_store::{self, RevisionedTomlStore};
use crate::workspaces::WorkspaceStore;
use pl_studio_config::toml_schema::LoadedDocument;
use pl_studio_protocol::ThreadStatus;

pub mod validation;

use version_migrate::Versioned;

use crate::toml_store::RevisionedDocument;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CatalogDocument {
    pub revision: u64,
    pub sessions: Vec<SessionDirectoryRecord>,
    pub agents: Vec<AgentDirectoryRecord>,
}

impl Versioned for CatalogDocument {
    const VERSION: &'static str = "9.0.0";
}

impl RevisionedDocument for CatalogDocument {
    const KIND: &'static str = "Studio catalog";
    const VERSION_KEY: &'static str = "schemaVersion";

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.revision
    }
}

#[derive(Debug, Clone, Default)]
pub struct CatalogDelta {
    pub session_upserts: Vec<SessionDirectoryRecord>,
    pub agent_upserts: Vec<AgentDirectoryRecord>,
    pub archives: Vec<(String, i64)>,
    pub unregistered_faults: Vec<(String, ThreadStatus)>,
    pub thread_deletions: Vec<String>,
}

/// 目录摘要的进程内 owner：文件是唯一事实源，内存缓存避免分页时的重复解析。
///
/// 所有 mutation 都走同一把锁内的读取-修改-原子替换，`revision` 单调递增用于
/// CAS 语义；读路径返回缓存克隆，不读取会话状态。
#[derive(Clone)]
pub struct CatalogStore {
    store: RevisionedTomlStore<CatalogDocument>,
}

impl CatalogStore {
    /// Keep the real document lock held while a cross-crate contention test runs its barrier.
    #[cfg(feature = "test-support")]
    pub fn test_with_document_locked(&self, barrier: impl FnOnce()) {
        let _document = self.store.lock();
        barrier();
    }

    /// 从磁盘加载（缺失时为带 revision 1 的空目录）。
    pub async fn load(
        path: PathBuf,
        decode: fn(&Path, &str) -> Result<LoadedDocument<CatalogDocument>>,
    ) -> Result<Self> {
        let document = toml_store::load_document(
            path.clone(),
            || CatalogDocument {
                revision: 1,
                sessions: Vec::new(),
                agents: Vec::new(),
            },
            |path, content| async move {
                let loaded = decode(&path, &content)?;
                ensure!(
                    loaded.source_version >= 5,
                    "retired catalog ownership requires explicit storage migration"
                );
                toml_store::persist_migrated(&path, loaded).await
            },
        )
        .await?;
        Ok(Self {
            store: RevisionedTomlStore::new(path, document),
        })
    }

    /// Topology is validated on load and mutation. Check the remaining external references
    /// against one Workspace snapshot before opening databases or copying sessions.
    pub fn validate_workspace_references(&self, workspaces: &WorkspaceStore) -> Result<()> {
        let workspace_ids: std::collections::HashSet<_> = workspaces
            .entries()
            .into_iter()
            .map(|workspace| workspace.id)
            .collect();
        for session in &self.store.lock().sessions {
            ensure!(
                workspace_ids.contains(&session.workspace_id),
                "catalog references a missing project"
            );
        }
        Ok(())
    }

    /// 全部会话记录的稳定快照（按 `(last_user_message_at ?? created_at, session_id)` 降序）。
    pub fn sessions(&self) -> Vec<SessionDirectoryRecord> {
        let mut sessions = self.store.lock().sessions.clone();
        sessions.sort_by(|left, right| {
            right
                .directory_sort_time()
                .cmp(&left.directory_sort_time())
                .then_with(|| right.session_id.cmp(&left.session_id))
        });
        sessions
    }

    pub fn get_session(&self, session_id: &str) -> Option<SessionDirectoryRecord> {
        self.store
            .lock()
            .sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .cloned()
    }

    pub fn get_agent(&self, agent_id: &str) -> Option<AgentDirectoryRecord> {
        self.store
            .lock()
            .agents
            .iter()
            .find(|agent| agent.agent_id == agent_id)
            .cloned()
    }

    /// 按默认 Thread 定位成员；首版 AgentId 与 ThreadId 一一同字节映射。
    pub fn agent_by_thread(&self, thread_id: &str) -> Option<AgentDirectoryRecord> {
        self.store
            .lock()
            .agents
            .iter()
            .find(|agent| agent.thread_id == thread_id)
            .cloned()
    }

    /// 一个会话的全部成员（按 `(created_at, agent_id)` 升序，主成员最先创建）。
    pub fn agents_for_session(&self, session_id: &str) -> Vec<AgentDirectoryRecord> {
        let mut agents = self
            .store
            .lock()
            .agents
            .iter()
            .filter(|agent| agent.session_id == session_id)
            .cloned()
            .collect::<Vec<_>>();
        agents.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.agent_id.cmp(&right.agent_id))
        });
        agents
    }

    pub fn agents(&self) -> Vec<AgentDirectoryRecord> {
        self.store.lock().agents.clone()
    }

    pub async fn project_explicit_close(&self, agent_id: &str, status: ThreadStatus) -> Result<()> {
        ensure!(
            self.get_agent(agent_id)
                .is_some_and(|agent| agent.parent_agent_id.is_some()),
            "explicit close projection requires a saved child"
        );
        let agent_id = agent_id.to_owned();
        self.mutate_document(move |document| {
            let Some(agent) = document
                .agents
                .iter_mut()
                .find(|agent| agent.agent_id == agent_id)
            else {
                return false;
            };
            if agent.explicitly_closed
                && agent
                    .native_status()
                    .is_none_or(|current| current == status)
            {
                return false;
            }
            agent.explicitly_closed = true;
            // Only the durable close owner can advance or restore this progress.
            agent.set_native_status(status);
            true
        })
        .await
    }

    /// 一次校验并原子提交完整会话/成员 delta，禁止落盘半组身份。
    pub async fn apply_delta(&self, delta: CatalogDelta, now: i64) -> Result<()> {
        self.store
            .mutate(move |document| {
                let previous = document.clone();
                for mut session in delta.session_upserts {
                    if let Some(existing) = document
                        .sessions
                        .iter_mut()
                        .find(|entry| entry.session_id == session.session_id)
                    {
                        session.last_user_message_at = existing
                            .last_user_message_at
                            .max(session.last_user_message_at);
                        *existing = session;
                    } else {
                        document.sessions.push(session);
                    }
                }
                for mut agent in delta.agent_upserts {
                    if let Some(existing) = document
                        .agents
                        .iter_mut()
                        .find(|entry| entry.agent_id == agent.agent_id)
                    {
                        agent.explicitly_closed |= existing.explicitly_closed;
                        if existing.explicitly_closed
                            && let Some(status) = existing.native_status()
                        {
                            agent.set_native_status(status);
                        }
                        *existing = agent;
                    } else {
                        document.agents.push(agent);
                    }
                }
                for (id, archived_at) in &delta.archives {
                    if let Some(session) = document
                        .sessions
                        .iter_mut()
                        .find(|entry| &entry.session_id == id)
                    {
                        session.archived = true;
                        session.updated_at = session.updated_at.max(*archived_at);
                    }
                }
                for (agent_id, status) in delta.unregistered_faults {
                    let agent = document
                        .agents
                        .iter_mut()
                        .find(|agent| agent.agent_id == agent_id)
                        .ok_or_else(|| {
                            anyhow::anyhow!("spawn compensation agent not found: {}", agent_id)
                        })?;
                    if agent.native_status() != Some(status) {
                        agent.set_native_status(status);
                        agent.updated_at = agent.updated_at.max(now);
                    }
                }
                let removed_sessions = document
                    .agents
                    .iter()
                    .filter(|agent| {
                        agent.is_root_agent() && delta.thread_deletions.contains(&agent.thread_id)
                    })
                    .map(|agent| agent.session_id.clone())
                    .collect::<std::collections::HashSet<_>>();
                document
                    .sessions
                    .retain(|session| !removed_sessions.contains(&session.session_id));
                document.agents.retain(|agent| {
                    !delta.thread_deletions.contains(&agent.thread_id)
                        && !removed_sessions.contains(&agent.session_id)
                });
                validation::validate(document)?;
                Ok(*document != previous)
            })
            .await
    }

    /// 把当前内存文档写入 canonical 文件；文件已存在时不覆盖。
    ///
    /// 新安装启动时确保 `catalog.toml` 存在，以便后续缺失被识别为数据丢失。
    pub async fn persist_if_absent(&self) -> Result<()> {
        self.store.persist_if_absent().await
    }

    async fn mutate_document(
        &self,
        change: impl FnOnce(&mut CatalogDocument) -> bool + Send + 'static,
    ) -> Result<()> {
        self.store.mutate(|document| Ok(change(document))).await
    }
}

#[cfg(feature = "test-support")]
pub mod test_support;
