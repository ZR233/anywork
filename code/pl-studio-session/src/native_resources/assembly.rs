//! Native input validation and installation before public execution admission.
use crate::{ThreadAssemblyError, native_resources::NativeToolCandidates};
use any_agent::{
    Agent,
    context::{ContextRecord, OpaquePayload},
    thread::{
        AgentHost, RuntimeBinding, RuntimeFact, RuntimeModel, ThreadError, ThreadSnapshot,
        current::ThreadCurrent,
    },
    tool::opaque::Registration,
};
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;

pub fn validate_native_inputs(
    id: &str,
    parent: Option<&str>,
    current: Option<&ThreadCurrent>,
    initial_context: &[ContextRecord],
) -> Result<(), ThreadAssemblyError> {
    if id.is_empty() || parent == Some(id) || parent.is_some_and(str::is_empty) {
        return Err(ThreadAssemblyError::Identity(id.to_owned()));
    }
    if current.is_some() && !initial_context.is_empty() {
        return Err(ThreadAssemblyError::InitialContextOnRecovery);
    }
    any_agent::context::ContextSnapshot {
        revision: 0,
        records: initial_context.to_vec().into(),
    }
    .validate_complete()
    .map_err(ThreadError::from)?;
    if current.is_some_and(|current| current.thread_id != id) {
        return Err(ThreadAssemblyError::Identity(id.to_owned()));
    }
    Ok(())
}

pub fn open_paused_native(
    id: &str,
    current: Option<ThreadCurrent>,
    bus: Option<pl_bus::Bus>,
) -> Result<AgentHost, ThreadAssemblyError> {
    let thread = match (current, bus) {
        (Some(current), Some(bus)) => Agent::restore_without_model_with_bus(current.into(), bus),
        (None, Some(bus)) => Agent::start_without_model_with_bus(id.to_owned(), bus),
        (Some(current), None) => Agent::restore_without_model(current.into()),
        (None, None) => Agent::start_without_model(id.to_owned()),
    }?
    .host()
    .clone();
    Ok(thread)
}

pub struct NativeBundle {
    pub model: Option<RuntimeModel>,
    pub binding: RuntimeBinding,
    pub facts: Vec<RuntimeFact>,
    pub extensions: BTreeMap<String, OpaquePayload>,
    pub initial_context: Vec<ContextRecord>,
    pub cancellation: Option<CancellationToken>,
}

pub struct NativeInstallation<'a> {
    id: &'a str,
    thread: &'a AgentHost,
    candidates: &'a NativeToolCandidates,
    registrations: Vec<Registration>,
}

/// Only a storage-qualified installation can submit the runtime bundle.
pub struct AdmittedNativeInstallation<'a>(NativeInstallation<'a>);

impl<'a> NativeInstallation<'a> {
    pub fn new(
        id: &'a str,
        thread: &'a AgentHost,
        candidates: &'a NativeToolCandidates,
        registrations: Vec<Registration>,
    ) -> Self {
        Self {
            id,
            thread,
            candidates,
            registrations,
        }
    }

    /// If the original writer could not attach, retire the not-yet-installed tool candidates
    /// before returning the setup failure. Unfinished cleanup stays with this member.
    pub async fn require_storage(
        self,
        storage_setup: Result<(), ThreadAssemblyError>,
    ) -> Result<AdmittedNativeInstallation<'a>, ThreadAssemblyError> {
        if let Err(setup) = storage_setup {
            return match self.thread.retire_tools(self.registrations).await {
                Ok(()) => Err(setup),
                Err(ThreadError::RejectedTools(tools)) => {
                    self.candidates.retain(self.thread.clone(), tools);
                    Err(setup)
                }
                Err(error) => Err(ThreadAssemblyError::Cleanup {
                    id: self.id.to_owned(),
                    setup: Box::new(setup),
                    cleanup: Box::new(error.into()),
                }),
            };
        }
        Ok(AdmittedNativeInstallation(self))
    }
}

impl AdmittedNativeInstallation<'_> {
    pub async fn install(
        self,
        snapshot: &ThreadSnapshot,
        input: NativeBundle,
    ) -> Result<(), ThreadAssemblyError> {
        let application =
            (!input.extensions.is_empty() || !input.initial_context.is_empty()).then(|| {
                any_agent::thread::RuntimeApplication {
                    instruction_binding: None,
                    update: any_agent::thread::extensions::ApplicationUpdate {
                        mutations: input
                            .extensions
                            .into_iter()
                            .map(|(id, payload)| {
                                any_agent::thread::extensions::ExtensionMutation::Put {
                                    id,
                                    expected_revision: None,
                                    payload,
                                }
                            })
                            .collect(),
                        facts: Vec::new(),
                    },
                    context: (!input.initial_context.is_empty()).then_some(
                        any_agent::thread::ReplaceContext {
                            expected_revision: snapshot.context.revision,
                            reason: any_agent::thread::ContextReplacementReason::Rebuild,
                            records: input.initial_context,
                        },
                    ),
                }
            });
        let update = any_agent::thread::RuntimeBundle {
            base: self.0.thread.runtime_bundle_base(snapshot),
            desired: format!("initial:{}", self.0.id).into(),
            model: input.model,
            require_idle: false,
            model_context_revision: None,
            wait_for_model_before_input: false,
            tools: Some(any_agent::thread::RuntimeTools {
                registrations: self.0.registrations,
                binding: input.binding,
                facts: input.facts,
            }),
            application,
            is_current: Arc::new(move || {
                input
                    .cancellation
                    .as_ref()
                    .is_none_or(|token| !token.is_cancelled())
            }),
        };
        let receipt = match self.0.thread.apply_runtime_update(update).await {
            Ok(receipt) => receipt,
            Err(ThreadError::RejectedTools(tools)) => {
                let diagnostic = tools.to_string();
                self.0.candidates.retain(self.0.thread.clone(), tools);
                return Err(ThreadAssemblyError::Resource {
                    operation: "register initial Native resources",
                    source: Box::new(std::io::Error::other(diagnostic)),
                });
            }
            Err(error) => return Err(error.into()),
        };
        receipt
            .installed()
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "install initial Native resources",
                source: Box::new(source),
            })?;
        Ok(())
    }
}
