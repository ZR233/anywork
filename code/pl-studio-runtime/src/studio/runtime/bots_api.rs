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

impl StudioRuntime {
    pub async fn read_bots(&self) -> Result<BotsStateSnapshot> {
        Ok(self.bots.snapshot().await)
    }

    pub async fn save_bot(&self, request: SaveBotRequest) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        if let Some(route) = &request.model_route {
            super::settings_api::validated_route(
                &self.config_runtime.read()?.config,
                "bot",
                &route.account_id,
                &route.model_id,
                route.effort.as_deref(),
            )?;
        }
        self.bots
            .save_bot(request, &self.session_commands.owner_epoch)
            .await
            .map_err(bot_err)
    }

    pub async fn delete_bot(&self, request: DeleteBotRequest) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .delete_bot(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn start_bot_registration(
        &self,
        request: StartBotRegistrationRequest,
    ) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .start_registration(
                request.operation_id,
                request.name,
                request.workspace_id,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn cancel_bot_registration(
        &self,
        request: CancelBotRegistrationRequest,
    ) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .cancel_registration(
                request.operation_id,
                request.attempt_id,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn set_bot_enabled(&self, request: SetBotEnabledRequest) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .set_enabled(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                request.enabled,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn retry_bot_connection(
        &self,
        request: RetryBotConnectionRequest,
    ) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .retry_connection(
                request.operation_id,
                request.bot_id,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn set_bot_trusted_user(
        &self,
        request: SetBotTrustedUserRequest,
    ) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .set_trusted_user(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                request.open_id,
                request.trusted,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn set_bot_trusted_chat(
        &self,
        request: SetBotTrustedChatRequest,
    ) -> Result<BotsCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .set_trusted_chat(
                request.operation_id,
                request.bot_id,
                request.expected_config_revision,
                request.chat_id,
                request.trusted,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }

    pub async fn list_bot_conversations(
        &self,
        request: ListBotConversationsRequest,
    ) -> Result<BotConversationPage> {
        self.bots
            .list_conversations(&request.bot_id, request.cursor.as_deref(), request.limit)
            .await
            .map_err(bot_err)
    }

    pub async fn read_bot_messages(
        &self,
        request: ReadBotMessagesRequest,
    ) -> Result<BotMessagePage> {
        self.bots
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

    pub async fn send_bot_message(&self, request: SendBotMessageRequest) -> Result<BotSendResult> {
        Self::validate_operation_id(&request.operation_id)?;
        self.bots
            .send_message(
                request.operation_id,
                request.bot_id,
                request.chat_id,
                request.text,
                &self.session_commands.owner_epoch,
            )
            .await
            .map_err(bot_err)
    }
}
