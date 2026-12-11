use std::{fmt, sync::Arc};

use futures::future::BoxFuture;
use pl_model::PureError;

use super::compaction::CompactionOptions;
use super::{Agent, AgentBuildOperation, AgentState, ModelTarget, RunLimits, runtime_fact};
use crate::{
    binding::{BindingError, ToolContext, ToolOptions, prepare_registration, prepare_tool},
    context::{ContextContent, ContextRecord, ContextSource},
    thread::{
        ContextReplacementReason, ReplaceContext, RuntimeApplication, RuntimeBinding,
        RuntimeBundle, RuntimeFact, RuntimeTools, ThreadError,
        context_preparation::{ContextPreparationHook, ContextPreparer},
        current::CurrentError,
        extensions::ApplicationUpdate,
    },
    tool::opaque::{Registration, RejectedTools, RuntimeTool, ToolError, close_rejected},
};

/// One ordered piece of the new agent's initial system instructions.
#[derive(Debug, Clone)]
pub struct InstructionBlock {
    pub text: String,
}

impl From<String> for InstructionBlock {
    fn from(text: String) -> Self {
        Self { text }
    }
}

impl From<&str> for InstructionBlock {
    fn from(text: &str) -> Self {
        Self { text: text.into() }
    }
}

/// A failure to assemble the execution owner and its initial resources.
#[derive(Debug, thiserror::Error)]
pub enum AgentBuildError {
    #[error("agent build task did not complete: {0}")]
    BuildTask(#[from] tokio::task::JoinError),
    #[error("the agent build result was already taken")]
    BuildResultTaken,
    #[error("configure either automatic compaction or a custom step hook")]
    ConflictingStepPreparation,
    #[error("the Native agent requires a registered run_code control")]
    MissingRunCodeControl,
    #[error(transparent)]
    Model(#[from] PureError),
    #[error(transparent)]
    Tool(#[from] BindingError),
    #[error(transparent)]
    Current(#[from] CurrentError),
    #[error(transparent)]
    Owner(#[from] ThreadError),
    #[error("agent initialization and shutdown both failed: {shutdown}")]
    Cleanup {
        #[source]
        initialization: Box<ThreadError>,
        shutdown: Box<ThreadError>,
        agent: Box<Agent>,
    },
    #[error("agent initialization and tool cleanup both failed: {cleanup}")]
    ToolCleanup {
        #[source]
        initialization: Box<AgentBuildError>,
        cleanup: Box<RejectedTools>,
    },
    #[error("agent initialization and unregistered tool cleanup both failed")]
    UnregisteredToolCleanup {
        #[source]
        initialization: Box<AgentBuildError>,
        failures: Vec<UnregisteredToolCleanup>,
    },
}

type CloseTool = Box<dyn Fn() -> BoxFuture<'static, Result<(), ToolError>> + Send + Sync>;

/// Failed close of an author instance whose declaration could not be registered.
#[derive(thiserror::Error)]
#[error("could not close unregistered tool {name}: {source}")]
pub struct UnregisteredToolCleanup {
    name: &'static str,
    #[source]
    source: Arc<ToolError>,
    close: Option<CloseTool>,
}

impl fmt::Debug for UnregisteredToolCleanup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnregisteredToolCleanup")
            .field("name", &self.name)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl UnregisteredToolCleanup {
    /// Retries closing the same instance and retains it until a close succeeds.
    pub async fn retry_close(&mut self) -> Result<(), Arc<ToolError>> {
        let Some(close) = &self.close else {
            return Ok(());
        };
        match close().await {
            Ok(()) => {
                self.close = None;
                Ok(())
            }
            Err(error) => {
                self.source = Arc::new(error);
                Err(Arc::clone(&self.source))
            }
        }
    }
}

/// Assembles one agent with explicitly selected instructions, tools and model behavior.
#[must_use]
pub struct AgentBuilder {
    id: String,
    target: ModelTarget,
    instructions: Vec<InstructionBlock>,
    facts: Vec<RuntimeFact>,
    tools: Vec<Registration>,
    tool_error: Option<BindingError>,
    unregistered_tools: Vec<(&'static str, CloseTool)>,
    limits: RunLimits,
    preparation: Option<ContextPreparer>,
    compaction: Option<CompactionOptions>,
}

impl AgentBuilder {
    pub fn new(target: impl Into<ModelTarget>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            target: target.into(),
            instructions: Vec::new(),
            facts: Vec::new(),
            tools: Vec::new(),
            tool_error: None,
            unregistered_tools: Vec::new(),
            limits: RunLimits::default(),
            preparation: None,
            compaction: None,
        }
    }

    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn system_prompt(self, text: impl Into<String>) -> Self {
        self.instruction_block(InstructionBlock { text: text.into() })
    }

    pub fn instruction_block(mut self, block: impl Into<InstructionBlock>) -> Self {
        self.instructions.push(block.into());
        self
    }

    pub fn runtime_fact(mut self, source_id: impl Into<String>, text: impl Into<String>) -> Self {
        let fact = runtime_fact(source_id, text);
        self.facts
            .retain(|previous| previous.source_id != fact.source_id);
        self.facts.push(fact);
        self
    }

    /// Registers a typed JSON tool with the default registration policy.
    pub fn tool<T>(self, tool: T) -> Self
    where
        T: pl_agent_tool::typed::TypedTool,
        T::Context: From<ToolContext>,
        T::Output: serde::Serialize,
    {
        self.tool_with_options(tool, ToolOptions::default())
    }

    /// Registers a typed JSON tool with an explicit execution policy.
    pub fn tool_with_options<T>(mut self, tool: T, options: ToolOptions) -> Self
    where
        T: pl_agent_tool::typed::TypedTool,
        T::Context: From<ToolContext>,
        T::Output: serde::Serialize,
    {
        let prepared = (|| -> Result<_, BindingError> {
            let prepared = prepare_tool::<T>()?;
            let registration =
                prepare_registration(T::NAME, prepared.definition(), options.tool_call_policy())?;
            Ok((prepared, registration))
        })();
        match prepared {
            Ok((prepared, registration)) => {
                let executor = RuntimeTool::new(prepared.attach(tool));
                self.tools
                    .push(options.apply(registration.attach(executor)));
            }
            Err(error) => {
                self.tool_error.get_or_insert(error);
                let tool = Arc::new(tool);
                self.unregistered_tools.push((
                    T::NAME,
                    Box::new(move || {
                        let tool = Arc::clone(&tool);
                        Box::pin(async move {
                            crate::error_record::catch_boundary("unregistered tool close", async {
                                tool.close().await
                            })
                            .await
                            .map_err(ToolError::new)?
                            .map_err(ToolError::new)
                        })
                    }),
                ));
            }
        }
        self
    }

    /// Adds an already prepared registration, including any host policy or tool authority.
    pub fn register_tool(mut self, registration: Registration) -> Self {
        self.tools.push(registration);
        self
    }

    pub fn run_limits(mut self, limits: RunLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn step_hook(mut self, hook: impl ContextPreparationHook) -> Self {
        self.preparation = Some(ContextPreparer::new(hook));
        self
    }

    /// Enables automatic context compaction on the frozen model target.
    ///
    /// This policy and a custom step hook both occupy the owner's preparation slot.
    /// Building with both returns [`AgentBuildError::ConflictingStepPreparation`].
    pub fn compaction(mut self, options: CompactionOptions) -> Self {
        self.compaction = Some(options);
        self
    }

    /// Builds an agent. After this wait is dropped, the runtime keeps unclaimed resources
    /// through cleanup, retrying failed closes with backoff. Use [`Self::start_build`] to keep
    /// the build result across cancellation of a wait.
    pub async fn build(self) -> Result<Agent, AgentBuildError> {
        self.start_build().wait().await
    }

    /// Starts an initialization whose wait can be cancelled independently.
    pub fn start_build(self) -> AgentBuildOperation {
        AgentBuildOperation::start(self.id.clone(), self.install(None))
    }

    /// Uses the saved instruction prefix and leaves the owner paused.
    pub async fn restore(self, state: AgentState) -> Result<Agent, AgentBuildError> {
        self.start_restore(state).wait().await
    }

    /// Starts paused restoration with the saved instructions.
    pub fn start_restore(self, state: AgentState) -> AgentBuildOperation {
        AgentBuildOperation::start(state.id().to_owned(), self.install(Some(state)))
    }

    async fn install(self, state: Option<AgentState>) -> Result<Agent, AgentBuildError> {
        let Self {
            id,
            target,
            instructions,
            facts,
            mut tools,
            tool_error,
            unregistered_tools,
            limits,
            preparation,
            compaction,
        } = self;
        let fresh = state.is_none();
        let resources = (|| -> Result<_, AgentBuildError> {
            if let Some(error) = tool_error {
                return Err(error.into());
            }
            if preparation.is_some() && compaction.is_some() {
                return Err(AgentBuildError::ConflictingStepPreparation);
            }
            if !tools.iter().any(|registration| {
                registration.tool_id() == "run_code"
                    && registration.exposure() == crate::tool::opaque::ToolExposure::Control
            }) {
                return Err(AgentBuildError::MissingRunCodeControl);
            }
            tools.push(crate::control::discover_tools::register()?);
            tools.push(crate::control::task_control::register()?);
            tools.push(crate::control::return_control_now::register()?);
            tools.push(crate::control::wait::register()?);
            let model = target.build_runtime_model(compaction, preparation)?;
            let agent = match state {
                Some(state) => Agent::restore_without_model(state)?,
                None => Agent::start_without_model(id)?,
            };
            Ok((agent, model))
        })();
        let (mut agent, model) = match resources {
            Ok(resources) => resources,
            Err(initialization) => {
                let initialization = match close_rejected(tools).await {
                    Ok(()) => initialization,
                    Err(cleanup) => AgentBuildError::ToolCleanup {
                        initialization: Box::new(initialization),
                        cleanup: Box::new(cleanup),
                    },
                };
                let mut failures = Vec::new();
                for (name, close) in unregistered_tools {
                    if let Err(source) = close().await {
                        failures.push(UnregisteredToolCleanup {
                            name,
                            source: Arc::new(source),
                            close: Some(close),
                        });
                    }
                }
                return if failures.is_empty() {
                    Err(initialization)
                } else {
                    Err(AgentBuildError::UnregisteredToolCleanup {
                        initialization: Box::new(initialization),
                        failures,
                    })
                };
            }
        };
        agent.limits = limits;
        let snapshot = agent.host.snapshot();
        let mut bundle = RuntimeBundle::model_only(&agent.host, &snapshot, model);
        if fresh && !instructions.is_empty() {
            bundle.application = Some(RuntimeApplication {
                instruction_binding: None,
                update: ApplicationUpdate {
                    mutations: Vec::new(),
                    facts: Vec::new(),
                },
                context: Some(ReplaceContext {
                    expected_revision: snapshot.context.revision,
                    reason: ContextReplacementReason::Rebuild,
                    records: instructions
                        .into_iter()
                        .filter(|block| !block.text.is_empty())
                        .map(|block| ContextRecord {
                            id: uuid::Uuid::new_v4().to_string(),
                            turn_id: None,
                            source: ContextSource::Instruction,
                            content: vec![ContextContent::Text {
                                text: block.text.into(),
                            }],
                            tool_data: pl_agent_tool::ToolData::Absent,
                            tool_calls: Vec::new(),
                        })
                        .collect(),
                }),
            });
        }
        if !tools.is_empty() || !facts.is_empty() {
            bundle.tools = Some(RuntimeTools {
                registrations: tools,
                binding: RuntimeBinding::new(()),
                facts,
            });
        }
        let initialized = async {
            agent
                .host
                .apply_runtime_update(bundle)
                .await?
                .installed()
                .await
                .map_err(ThreadError::RuntimeInstallation)
        }
        .await;
        if let Err(initialization) = initialized {
            return match agent.close().await {
                Ok(()) => Err(initialization.into()),
                Err(shutdown) => Err(AgentBuildError::Cleanup {
                    initialization: Box::new(initialization),
                    shutdown: Box::new(shutdown),
                    agent: Box::new(agent),
                }),
            };
        }
        Ok(agent)
    }
}
