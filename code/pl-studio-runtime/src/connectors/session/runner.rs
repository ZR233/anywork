use super::ResidentSession;
use crate::thread_assembler::StudioThreadTools;
use anyhow::Result;
use pl_studio_connectors::{
    native_turn::{NativeTurn, execute as execute_turn},
    port::{PlatformConversation, ReplyStream},
};
use pl_studio_storage::resource_store::FileResourceStore;
use tokio_util::sync::CancellationToken;

async fn execute(
    resident: &mut ResidentSession,
    platform: &impl PlatformConversation,
    resources: &FileResourceStore,
    turn: NativeTurn<StudioThreadTools>,
    cancel: &CancellationToken,
) -> Result<()> {
    let ResidentSession { agent, files } = resident;
    execute_turn(agent, platform, resources, turn, cancel, || {
        files
            .try_recv()
            .ok()
            .map(|file| (file.call_id, file.receipt))
    })
    .await
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{
        agent_host::{configured_model, session::ComposedAgentSession},
        studio::StudioStore,
    };
    use any_agent::context::ContextContent;
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::{ModelDefinition, ModelTransportProfile},
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
    use pl_studio_connectors::channel_output::{
        ChannelDeliveryResult, ChannelOutputBinding, ChannelOutputPort, ChannelTarget, FileDelivery,
    };
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex, atomic::AtomicU64},
    };

    #[derive(Clone, Default)]
    struct MemoryPlatform(Arc<Mutex<Vec<String>>>);

    impl ReplyStream for MemoryPlatform {
        async fn update_preview(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn reset_preview(&mut self) -> Result<()> {
            Ok(())
        }
        async fn finish(&mut self, text: &str) -> Result<()> {
            self.0.lock().unwrap().push(text.into());
            Ok(())
        }
        async fn fail(&mut self) -> Result<()> {
            Ok(())
        }
    }

    impl PlatformConversation for MemoryPlatform {
        type Reply = Self;
        fn instructions(&self) -> &'static str {
            "Use the memory test channel."
        }
        async fn begin_reply(&self) -> Result<Self::Reply> {
            Ok(self.clone())
        }
        async fn download_attachments(
            &self,
            _: &str,
            _: &str,
            _: &[crate::connectors::types::InboundAttachment],
            _: &CancellationToken,
        ) -> Result<Vec<PathBuf>> {
            Ok(vec![])
        }
        fn file_output(&self) -> ChannelOutputBinding {
            ChannelOutputBinding::new(
                ChannelTarget {
                    adapter: "memory".into(),
                    account_id: "test-bot".into(),
                    conversation_id: "test-chat".into(),
                },
                self.clone(),
            )
        }
        async fn send_text(&self, _: String, text: &str) -> Result<()> {
            self.0.lock().unwrap().push(text.into());
            Ok(())
        }
    }

    impl ChannelOutputPort for MemoryPlatform {
        async fn send_caption(
            &self,
            _: &ChannelTarget,
            _: &str,
            _: &str,
            _: &CancellationToken,
        ) -> ChannelDeliveryResult {
            unreachable!("the scripted turn does not expose file tools");
        }
        async fn send_file(
            &self,
            _: &ChannelTarget,
            _: &str,
            _: &FileDelivery,
            _: Vec<u8>,
            _: &CancellationToken,
        ) -> ChannelDeliveryResult {
            unreachable!("the scripted turn does not expose file tools");
        }
    }

    #[tokio::test]
    async fn memory_connector_uses_native_turns_and_ignores_a_cold_duplicate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let provider = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                "first message",
                0,
                Reply::Sse(responses_text(
                    "first reply",
                    "memory-first",
                    "fixture-model",
                )),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                "next message",
                1,
                Reply::Sse(responses_text("next reply", "memory-next", "fixture-model")),
            ),
        ])
        .await?;
        let mut definition = ModelDefinition::compatible("fixture-model");
        definition
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        definition.extra.binding.request.api_model = None;
        let account = AccountId::new("memory-fixture")?;
        let mut config = crate::StudioConfig::default_config()?;
        config.models.accounts.insert(
            account.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Memory fixture",
                    provider.base_url(),
                ),
                vec![definition],
            ),
        );
        let route = config.models.resolve_route(
            crate::config::root_agent_route_id(),
            &ModelRouteConfig {
                account_id: account,
                model_id: "fixture-model".into(),
                effort: None,
            },
        )?;
        let studio = StudioStore::open(dir.path().join("data/studio.sqlite")).await?;
        let statistics = crate::studio::runtime::open_statistics_service(
            &studio,
            "connector-runner-test".into(),
        )
        .await?;
        let session_dir = dir.path().join("session");
        tokio::fs::create_dir_all(&session_dir).await?;
        let store = FileResourceStore::new(session_dir.join("resources"));
        let platform = MemoryPlatform::default();
        for batch in [
            &[("first", "first message")][..],
            &[("first", "first message"), ("second", "next message")][..],
        ] {
            let (file_tx, files) = tokio::sync::mpsc::unbounded_channel();
            let agent = ComposedAgentSession::open(
                "memory-session".into(),
                session_dir.clone(),
                Arc::new(AtomicU64::new(0)),
                &statistics,
                store.clone(),
                file_tx,
                Arc::new(pl_tool::command::CommandProcessManager::unbound()),
            )
            .await?;
            let mut resident = ResidentSession { agent, files };
            for &(id, text) in batch {
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    execute(
                        &mut resident,
                        &platform,
                        &store,
                        NativeTurn {
                            input_id: id.into(),
                            content: vec![ContextContent::Text { text: text.into() }],
                            model: configured_model(
                                &route,
                                &config,
                                None,
                                None,
                                crate::config::test_instructions(),
                                None,
                            )?,
                            tools: StudioThreadTools::selected(
                                store.clone(),
                                vec![
                                    pl_tool::lua::LuaTool::new().registration()?,
                                    crate::agent_host::tools::discovery()?,
                                    pl_tool::task_control::register()?,
                                    pl_tool::return_control_now::register()?,
                                    pl_tool::wait::register()?,
                                ],
                            ),
                            facts: vec![],
                        },
                        &CancellationToken::new(),
                    ),
                )
                .await??;
            }
            resident.agent.close().await?;
        }
        statistics.close().await?;
        studio.product().close().await?;
        assert_eq!(*platform.0.lock().unwrap(), ["first reply", "next reply"]);
        let requests = provider.finish().await?;
        assert_eq!(
            requests.len(),
            2,
            "the cold duplicate must not call the model"
        );
        for request in requests {
            let mut tools: Vec<_> = request.body["tools"]
                .as_array()
                .expect("Native control declarations")
                .iter()
                .map(|tool| tool["name"].as_str().expect("control name"))
                .collect();
            tools.sort_unstable();
            assert_eq!(
                tools,
                [
                    "discover_tools",
                    "return_control_now",
                    "run_code",
                    "task",
                    "wait"
                ]
            );
        }
        assert!(session_dir.join("current.json").is_file());
        assert!(session_dir.join("history.sqlite").is_file());
        Ok(())
    }
}
