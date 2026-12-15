use crate::{
    BotConversationPage, BotMessagePage, BotSendResult, BotsCommandReply, BotsStateSnapshot,
    CancelBotRegistrationRequest, DeleteBotRequest, ListBotConversationsRequest,
    ReadBotMessagesRequest, RetryBotConnectionRequest, SaveBotRequest, SendBotMessageRequest,
    SetBotEnabledRequest, SetBotTrustedChatRequest, SetBotTrustedUserRequest,
    StartBotRegistrationRequest,
};
use anyhow::Result;

use super::{SkillCatalogRuntime, StatisticsService, StudioRuntime};

fn bot_err(error: pl_studio_connectors::manager::FeishuError) -> anyhow::Error {
    anyhow::Error::from(error.studio_error())
}

/// The Bot owner's canonical latest-value observation over its own published signal.
#[cfg(feature = "bot")]
pub(crate) fn observe_bots(
    bots: &pl_studio_connectors::manager::ConnectorManager,
    owner_epoch: &str,
    cancellation: tokio_util::sync::CancellationToken,
    runtime_cancellation: tokio_util::sync::CancellationToken,
) -> super::latest_observation::LatestObservation<BotsStateSnapshot> {
    let signal = bots.subscribe_state();
    let owner = bots.clone();
    super::latest_observation::LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |_| {
            let owner = owner.clone();
            async move { Ok(Some(owner.snapshot().await)) }
        },
        |value| value.revision,
    )
}

/// Only the existing resource, skill, and statistics owners needed to open a Bot turn.
pub(crate) struct ConnectorTurnResources {
    pub(super) shutdown_latch: super::lifecycle::shutdown::ShutdownLatch,
    pub(super) store: crate::studio::StudioStore,
    pub(super) skills: SkillCatalogRuntime,
    pub(super) statistics: StatisticsService,
    pub(super) session_reads: std::sync::Weak<super::SessionReadOwner>,
    pub(super) session_commands: std::sync::Weak<super::SessionCommandOwner>,
}

impl ConnectorTurnResources {
    pub(crate) fn ensure_open(&self) -> Result<()> {
        anyhow::ensure!(
            !self.shutdown_latch.is_committed(),
            "Studio session host is closed"
        );
        Ok(())
    }

    pub(crate) fn resources_at(
        &self,
        root: std::path::PathBuf,
    ) -> pl_studio_storage::resource_store::FileResourceStore {
        self.store.product().resources_at(root)
    }

    pub(crate) async fn freeze_skills(
        &self,
        root: &std::path::Path,
        config: &pl_tool::skill::SkillsConfig,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<std::sync::Arc<pl_tool::skill::FrozenSkillCatalog>> {
        self.skills
            .freeze_thread_catalog(root, config, cancel, None)
            .await
    }

    /// Keep the Bot turn on the same storage admission and statistics owners as the host:
    /// reject unsupported History first, then prepare Current, then open its sole writer.
    pub(crate) async fn open_isolated_session(
        &self,
        id: String,
        directory: std::path::PathBuf,
        history_budget: std::sync::Arc<std::sync::atomic::AtomicU64>,
        resources: pl_studio_storage::resource_store::FileResourceStore,
        commands: crate::session::host_workspace_tools::CommandProcesses,
    ) -> Result<crate::connectors::session::ResidentSession> {
        self.ensure_open()?;
        pl_studio_migration::history::prepare_isolated_history(
            &directory.join("history.sqlite"),
            &id,
            &directory,
        )
        .await?;
        self.store
            .product()
            .thread_persistence()
            .upgrade_current_for_recovery(&id, directory.clone())
            .await?;
        let (file_tx, files) = tokio::sync::mpsc::unbounded_channel();
        let agent = crate::agent_host::session::ComposedAgentSession::open(
            id,
            directory,
            history_budget,
            &self.statistics,
            resources,
            file_tx,
            commands,
        )
        .await?;
        Ok(crate::connectors::session::ResidentSession { agent, files })
    }
}

#[derive(Clone, Copy)]
pub struct StudioBotsHandle<'a> {
    runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn bots(&self) -> StudioBotsHandle<'_> {
        StudioBotsHandle { runtime: self }
    }
}

impl StudioBotsHandle<'_> {
    pub fn observe(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::BotsStateSnapshot> {
        observe_bots(
            &self.runtime.bots,
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub async fn read(self) -> Result<BotsStateSnapshot> {
        Ok(self.runtime.bots.snapshot().await)
    }

    pub async fn save(self, request: SaveBotRequest) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        if let Some(route) = &request.model_route {
            super::settings_api::validated_route(
                &self.runtime.config_runtime.read()?.config,
                "bot",
                &route.account_id,
                &route.model_id,
                route.effort.as_deref(),
            )?;
        }
        self.runtime
            .bots
            .save_bot(request, self.runtime.owner_epoch())
            .await
            .map_err(bot_err)
    }

    pub async fn delete(self, request: DeleteBotRequest) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .delete_bot(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn start_registration(
        self,
        request: StartBotRegistrationRequest,
    ) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .start_registration(
                request.operation_id,
                request.name,
                request.workspace_id,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn cancel_registration(
        self,
        request: CancelBotRegistrationRequest,
    ) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .cancel_registration(
                request.operation_id,
                request.attempt_id,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn set_enabled(self, request: SetBotEnabledRequest) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .set_enabled(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                request.enabled,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn retry_connection(
        self,
        request: RetryBotConnectionRequest,
    ) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .retry_connection(
                request.operation_id,
                request.bot_id,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn set_trusted_user(
        self,
        request: SetBotTrustedUserRequest,
    ) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .set_trusted_user(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                request.open_id,
                request.trusted,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn set_trusted_chat(
        self,
        request: SetBotTrustedChatRequest,
    ) -> Result<BotsCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .set_trusted_chat(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                request.chat_id,
                request.trusted,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }

    pub async fn list_conversations(
        self,
        request: ListBotConversationsRequest,
    ) -> Result<BotConversationPage> {
        self.runtime
            .bots
            .list_conversations(&request.bot_id, request.cursor.as_deref(), request.limit)
            .await
            .map_err(bot_err)
    }

    pub async fn read_messages(self, request: ReadBotMessagesRequest) -> Result<BotMessagePage> {
        self.runtime
            .bots
            .read_messages(
                &request.bot_id,
                &request.chat_id,
                request.start_time,
                request.end_time,
                request.cursor.as_deref(),
                request.limit,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn send_message(self, request: SendBotMessageRequest) -> Result<BotSendResult> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        self.runtime
            .bots
            .send_message(
                request.operation_id,
                request.bot_id,
                request.chat_id,
                request.text,
                self.runtime.owner_epoch(),
            )
            .await
            .map_err(bot_err)
    }
}
