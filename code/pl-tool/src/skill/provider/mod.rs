use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, Weak};

use crate::skill::{SkillActivation, SkillActivationCause, SkillActivationResourceBase};
use pl_protocol::{PureError, Result};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::util::expand_home;
use super::{SkillCatalog, SkillMetadata, SkillSourceKind};
use crate::skill::SkillsConfig;

mod discovery;
mod executor;
mod filesystem;
pub use executor::ExecutorSkillProvider;

pub use discovery::SkillDiscoverySources;
pub use filesystem::{FileSystemSkillProvider, SkillDirectorySource};

/// Stable identity of a process-registered Skill provider.
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash, schemars::JsonSchema,
)]
#[serde(transparent)]
pub struct SkillProviderId(String);

impl SkillProviderId {
    /// Creates a non-empty Provider identity.
    ///
    /// # Errors
    ///
    /// Returns an error when the supplied identity is empty or whitespace-only.
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err(PureError::ConfigError(
                "skill provider id must not be empty".to_string(),
            ));
        }
        Ok(Self(value))
    }

    /// Returns the stable wire representation of this identity.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Independent model and direct-user invocation permissions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillInvocationPolicy {
    pub model_invocable: bool,
    pub user_invocable: bool,
}

impl Default for SkillInvocationPolicy {
    fn default() -> Self {
        Self {
            model_invocable: true,
            user_invocable: true,
        }
    }
}

/// Provider-neutral base used to resolve a Skill's support resources.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SkillResourceBase {
    Directory { path: PathBuf },
    Url { url: String },
    Opaque { description: String },
}

/// Serializable catalog row exposed to prompt, Studio and HTTP projections.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub platforms: Vec<String>,
    pub source: SkillSourceKind,
    pub provider_id: SkillProviderId,
    pub invocation: SkillInvocationPolicy,
    pub resource_base: SkillResourceBase,
}

/// Provider-owned discovery candidate. Its locator is never serialized.
#[derive(Debug, Clone)]
pub struct SkillCandidate {
    pub summary: SkillSummary,
    pub locator: String,
    pub revision: String,
    pub rank: u16,
    pub local_order: usize,
}

/// A freshly loaded Skill main document.
#[derive(Debug, Clone)]
pub struct SkillDefinition {
    pub summary: SkillSummary,
    pub revision: String,
    pub content: String,
}

/// Result of a provider list operation, including whether its view was complete.
#[derive(Debug, Clone)]
pub struct SkillProviderObservation {
    pub candidates: Vec<SkillCandidate>,
    pub complete: bool,
    pub warnings: Vec<String>,
}

impl SkillProviderObservation {
    fn empty() -> Self {
        Self {
            candidates: Vec::new(),
            complete: true,
            warnings: Vec::new(),
        }
    }
}

/// Owned context supplied to provider discovery.
#[derive(Debug, Clone)]
pub struct SkillProviderRequest {
    pub workspace_root: PathBuf,
    pub config: SkillsConfig,
    pub system_dir: Option<PathBuf>,
    pub cancellation: CancellationToken,
}

/// Trusted physical location of a provider's native directory resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillDirectoryTarget {
    Workspace { remote: bool },
    Host,
}

/// Dynamically registered source of Skill summaries, documents and resources.
pub trait SkillProvider: Send + Sync + fmt::Debug {
    /// Returns the unique process-level Provider identity.
    fn id(&self) -> &SkillProviderId;

    /// Identifies this Provider's complete, non-empty, non-secret in-process discovery capability.
    ///
    /// The identity covers the implementation, trust roots and connection boundary, remains
    /// constant for this instance, and is stable across equivalent source reassembly. A new
    /// implementation or permission boundary must use a different identity even when `id()`
    /// is unchanged. File contents, candidates, cancellation and invalidation generations are
    /// not capability changes. Fixed request fields are included separately by the registry.
    fn discovery_identity(&self) -> String;

    fn directory_target(&self) -> Option<SkillDirectoryTarget> {
        None
    }

    /// Returns a native directory from this provider's verified locator and resource base.
    fn directory_path(&self, candidate: &SkillCandidate) -> Option<PathBuf> {
        match &candidate.summary.resource_base {
            SkillResourceBase::Directory { path } => Some(path.clone()),
            _ => None,
        }
    }

    /// Optional project-directory fact owned by a concrete execution binding.
    fn project_directory(&self, _config: &SkillsConfig) -> Result<Option<PathBuf>> {
        Ok(None)
    }

    /// Lists Provider-owned candidates for one workspace observation.
    /// Cancellation is cooperative: settle owned discovery workers before returning, rather
    /// than detaching them when the request token is cancelled.
    fn list<'a>(
        &'a self,
        request: SkillProviderRequest,
    ) -> Pin<Box<dyn Future<Output = Result<SkillProviderObservation>> + Send + 'a>>;

    /// Loads the current main document for a frozen candidate.
    fn load<'a>(
        &'a self,
        candidate: &'a SkillCandidate,
        cancellation: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<SkillDefinition>> + Send + 'a>>;

    /// Reads one allowlisted support resource for a frozen candidate.
    fn read_resource<'a>(
        &'a self,
        candidate: &'a SkillCandidate,
        relative_path: &'a str,
        cancellation: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>>;

    /// Records a successful model `skill_view` for Provider-owned usage state.
    ///
    /// The default is deliberately a no-op: remote providers and product-owned read-only
    /// snapshots must not be forced into the default workspace's mutable project directory.
    fn record_model_view<'a>(
        &'a self,
        _candidate: &'a SkillCandidate,
        _cancellation: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Debug)]
struct RegisteredProvider {
    registration: u64,
    provider: Arc<dyn SkillProvider>,
}

#[derive(Debug, Default)]
struct SkillRegistryInner {
    providers: RwLock<Vec<RegisteredProvider>>,
    generation: AtomicU64,
    next_registration: AtomicU64,
}

/// Process-level dynamic provider registry with monotonic invalidation.
#[derive(Debug, Clone, Default)]
pub struct SkillRegistry {
    inner: Arc<SkillRegistryInner>,
}

/// Dropping this guard releases the registered provider.
#[derive(Debug)]
pub struct SkillProviderRegistration {
    registry: Weak<SkillRegistryInner>,
    registration: u64,
}

/// A cloneable invalidator that makes subsequent discovery observe a new generation.
#[derive(Debug, Clone)]
pub struct SkillProviderInvalidator {
    registry: Weak<SkillRegistryInner>,
}

impl SkillRegistry {
    /// Creates an empty process-level registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a unique Provider ID for the lifetime of the returned guard.
    ///
    /// # Errors
    ///
    /// Returns an error for duplicate Provider IDs or a poisoned registry lock.
    pub fn register(&self, provider: Arc<dyn SkillProvider>) -> Result<SkillProviderRegistration> {
        let mut providers = self.inner.providers.write().map_err(|_| {
            PureError::ConfigError("skill provider registry lock poisoned".to_string())
        })?;
        if providers
            .iter()
            .any(|registered| registered.provider.id() == provider.id())
        {
            return Err(PureError::ConfigError(format!(
                "duplicate skill provider id: {}",
                provider.id().as_str()
            )));
        }
        let registration = self.inner.next_registration.fetch_add(1, Ordering::Relaxed);
        providers.push(RegisteredProvider {
            registration,
            provider,
        });
        drop(providers);
        self.invalidate();
        Ok(SkillProviderRegistration {
            registry: Arc::downgrade(&self.inner),
            registration,
        })
    }

    /// Returns an invalidator tied to this registry's lifetime.
    pub fn invalidator(&self) -> SkillProviderInvalidator {
        SkillProviderInvalidator {
            registry: Arc::downgrade(&self.inner),
        }
    }

    /// Advances the registry generation for subsequent discoveries.
    pub fn invalidate(&self) {
        self.inner.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Discovers providers in parallel and retries once if registrations change.
    ///
    /// The result retains the full source capability independently of its winners. Provider
    /// failures are represented by `snapshot().complete == false` and warnings so product
    /// catalog owners can retain their last-good projection. Tool calls instead use
    /// [`SkillDiscoverySources::discover`], which rejects incomplete observations.
    ///
    /// # Errors
    ///
    /// Returns an error when discovery is cancelled or its workspace/configuration is invalid.
    pub async fn discover(&self, request: SkillProviderRequest) -> Result<FrozenSkillCatalog> {
        self.discover_sources(request, Vec::new()).await
    }

    /// Adds a frozen project binding to the registered desktop/extension sources.
    /// This does not register it globally or let concurrent workspaces replace it.
    pub async fn discover_project(
        &self,
        request: SkillProviderRequest,
        files: Arc<crate::workspace_file::ExecutorWorkspaceFileBackend>,
    ) -> Result<FrozenSkillCatalog> {
        self.discover_sources(request, vec![Arc::new(ExecutorSkillProvider::new(files)?)])
            .await
    }

    async fn discover_sources(
        &self,
        request: SkillProviderRequest,
        additional: Vec<Arc<dyn SkillProvider>>,
    ) -> Result<FrozenSkillCatalog> {
        let generation = self.inner.generation.load(Ordering::Acquire);
        let sources = SkillDiscoverySources::capture(self.inner.clone(), &request, &additional)?;
        let (_, first) = sources
            .discover_generation(request.cancellation.clone())
            .await?;
        if generation == self.inner.generation.load(Ordering::Acquire) {
            return Ok(first);
        }
        let generation = self.inner.generation.load(Ordering::Acquire);
        let sources = SkillDiscoverySources::capture(self.inner.clone(), &request, &additional)?;
        let (_, mut second) = sources.discover_generation(request.cancellation).await?;
        if generation != self.inner.generation.load(Ordering::Acquire) {
            second.snapshot.complete = false;
            second
                .snapshot
                .warnings
                .push("skill provider registry changed repeatedly during discovery".to_string());
        }
        Ok(second)
    }
}

impl Drop for SkillProviderRegistration {
    fn drop(&mut self) {
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        if let Ok(mut providers) = registry.providers.write() {
            providers.retain(|provider| provider.registration != self.registration);
            registry.generation.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl SkillProviderInvalidator {
    /// Advances the owning registry generation when it is still alive.
    pub fn invalidate(&self) {
        if let Some(registry) = self.registry.upgrade() {
            registry.generation.fetch_add(1, Ordering::AcqRel);
        }
    }
}

#[derive(Clone)]
struct FrozenSkillEntry {
    ordering: (u16, usize, usize),
    ambiguous: bool,
    candidate: SkillCandidate,
    provider: Arc<dyn SkillProvider>,
}

/// Summary of one configured or active discovery source in resolution precedence order.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillDiscoverySourceSummary {
    pub provider_id: String,
    pub kind: String,
    pub location: Option<String>,
    pub identity: String,
}

/// Metadata-only summary of one winning Skill candidate selected during catalog discovery.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillWinnerSummary {
    pub name: String,
    pub source: crate::skill::SkillSourceKind,
    pub provider_id: String,
    pub rank: u16,
    pub local_order: usize,
    pub resource_base: SkillResourceBase,
}

/// Immutable provenance summary of one frozen Skill discovery pass without copying Skill bodies.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillDiscoveryReport {
    pub source_fingerprint: String,
    pub sources: Vec<SkillDiscoverySourceSummary>,
    pub winners: Vec<SkillWinnerSummary>,
    pub warnings: Vec<String>,
    pub complete: bool,
}

/// One immutable observation retaining winner Provider locators and its separate source capability.
#[derive(Clone)]
pub struct FrozenSkillCatalog {
    snapshot: SkillCatalog,
    entries: BTreeMap<String, FrozenSkillEntry>,
    sources: SkillDiscoverySources,
}

impl fmt::Debug for FrozenSkillCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrozenSkillCatalog")
            .field("snapshot", &self.snapshot)
            .finish_non_exhaustive()
    }
}

impl PartialEq for FrozenSkillCatalog {
    fn eq(&self, other: &Self) -> bool {
        self.snapshot == other.snapshot
            && self
                .entries
                .values()
                .map(|entry| entry.ambiguous)
                .eq(other.entries.values().map(|entry| entry.ambiguous))
    }
}

impl Eq for FrozenSkillCatalog {}

impl FrozenSkillCatalog {
    pub(super) fn ensure_complete(&self) -> Result<()> {
        if self.snapshot.complete {
            return Ok(());
        }
        let warnings = self.snapshot.warnings.join("; ");
        let reason = if warnings.is_empty() {
            "provider reported an incomplete observation"
        } else {
            &warnings
        };
        Err(PureError::ConfigError(format!(
            "Skill directory discovery is incomplete: {reason}"
        )))
    }

    pub(crate) fn directory_resource_location(
        &self,
        summary: &SkillSummary,
    ) -> Option<(&'static str, PathBuf)> {
        let entry = self.entries.get(&summary.name.to_ascii_lowercase())?;
        if entry.provider.id() != &summary.provider_id {
            return None;
        }
        let domain = match entry.provider.directory_target()? {
            SkillDirectoryTarget::Workspace { .. } => "workspace",
            SkillDirectoryTarget::Host if self.sources.has_remote_workspace() => "host",
            SkillDirectoryTarget::Host => "workspace",
        };
        Some((domain, entry.provider.directory_path(&entry.candidate)?))
    }

    /// Returns the complete fixed source capability without scanning, including zero-candidate Providers.
    pub fn discovery_sources(&self) -> SkillDiscoverySources {
        self.sources.clone()
    }

    /// Returns the serializable catalog projection.
    pub fn snapshot(&self) -> &SkillCatalog {
        &self.snapshot
    }

    /// Returns metadata-only provenance of sources, precedence winners, and warnings without
    /// reading or copying full Skill documents.
    pub fn discovery_report(&self) -> Result<SkillDiscoveryReport> {
        let mut winners: Vec<SkillWinnerSummary> = self
            .entries
            .values()
            .map(|entry| SkillWinnerSummary {
                name: entry.candidate.summary.name.clone(),
                source: entry.candidate.summary.source,
                provider_id: entry.provider.id().as_str().to_string(),
                rank: entry.candidate.rank,
                local_order: entry.candidate.local_order,
                resource_base: entry.candidate.summary.resource_base.clone(),
            })
            .collect();
        winners.sort_by(|left, right| {
            (
                left.rank,
                left.local_order,
                &left.provider_id,
                left.name.to_ascii_lowercase(),
            )
                .cmp(&(
                    right.rank,
                    right.local_order,
                    &right.provider_id,
                    right.name.to_ascii_lowercase(),
                ))
        });
        Ok(SkillDiscoveryReport {
            source_fingerprint: self.sources.discovery_fingerprint()?,
            sources: self.sources.configured_sources(),
            winners,
            warnings: self.snapshot.warnings.clone(),
            complete: self.snapshot.complete,
        })
    }

    /// Invalidates the Provider registry that produced this catalog.
    pub fn invalidate(&self) {
        self.sources.invalidate();
    }

    /// Resolves exact whitespace-delimited `/name` and `$name` gestures in first-seen order.
    ///
    /// # Errors
    ///
    /// Returns an error when a confirmed user-invocable Skill cannot be loaded safely.
    pub async fn load_user_invocations(
        &self,
        input: &str,
        turn_id: &str,
        cancellation: CancellationToken,
    ) -> Result<SkillUserInvocationLoad> {
        self.load_user_invocations_with_selections(input, &[], turn_id, cancellation)
            .await
    }

    /// 解析文本中的 `/name`、`$name` 与宿主 UI 显式选择，并冻结为本 Turn 的 Skill
    /// instruction 与 activation 事实。
    ///
    /// 显式选择优先，所有来源按首次出现去重；未知或不可由用户调用的 Skill 被忽略。
    pub async fn load_user_invocations_with_selections(
        &self,
        input: &str,
        selections: &[String],
        turn_id: &str,
        cancellation: CancellationToken,
    ) -> Result<SkillUserInvocationLoad> {
        let documents = self
            .load_user_documents(input, selections, cancellation)
            .await?;
        let instruction = user_skill_instruction(&documents);
        let activations = documents
            .into_iter()
            .enumerate()
            .map(|(index, document)| {
                document.summary.into_activation(
                    turn_id.to_owned(),
                    SkillActivationCause::UserGesture {
                        invocation_id: format!("user-skill-{index}"),
                    },
                    crate::unix_seconds(),
                )
            })
            .collect();
        Ok(SkillUserInvocationLoad {
            instruction,
            activations,
        })
    }

    /// Load the selected main documents before a Turn ID has been assigned. The host
    /// commits activation only when the input actually enters the model context.
    pub async fn load_user_documents(
        &self,
        input: &str,
        selections: &[String],
        cancellation: CancellationToken,
    ) -> Result<Vec<SkillDefinition>> {
        let gestures = input
            .split_whitespace()
            .filter_map(|token| token.strip_prefix('/').or_else(|| token.strip_prefix('$')));
        let mut seen = BTreeSet::new();
        let mut documents = Vec::new();
        for name in selections.iter().map(String::as_str).chain(gestures) {
            if super::validate_skill_name(name).is_err() {
                continue;
            }
            let Some(skill) = self.find(name) else {
                continue;
            };
            if !skill.invocation.user_invocable || !seen.insert(&skill.name) {
                continue;
            }
            documents.push(
                self.load(&skill.name, SkillLoadInvocation::User, cancellation.clone())
                    .await?,
            );
        }
        Ok(documents)
    }

    /// Finds a winning Skill by case-insensitive name.
    pub fn find(&self, name: &str) -> Option<&SkillMetadata> {
        self.snapshot.find(name)
    }

    /// 胜出提供方在胜出优先级下是否提供了多个同名候选，名称匹配不区分 ASCII 大小写。
    pub fn is_ambiguous(&self, name: &str) -> bool {
        self.entries
            .get(&name.to_ascii_lowercase())
            .is_some_and(|entry| entry.ambiguous)
    }

    /// Finds a winning project-owned Skill by case-insensitive name.
    pub fn project_skill(&self, name: &str) -> Option<&SkillMetadata> {
        self.snapshot.project_skill(name)
    }

    /// Reloads a frozen candidate and revalidates its identity and invocation policy.
    ///
    /// # Errors
    ///
    /// Returns an error for missing, disallowed, changed, cancelled, or unloadable Skills.
    pub async fn load(
        &self,
        name: &str,
        invocation: SkillLoadInvocation,
        cancellation: CancellationToken,
    ) -> Result<SkillDefinition> {
        let key = name.to_ascii_lowercase();
        let entry = self.entries.get(&key).ok_or_else(|| {
            PureError::ConfigError(format!("skill not found in frozen catalog: {name}"))
        })?;
        ensure_invocation_allowed(&entry.candidate.summary, invocation)?;
        let loaded = entry
            .provider
            .load(&entry.candidate, cancellation)
            .await
            .inspect_err(|_| {
                self.sources.invalidate();
            })?;
        if !loaded.summary.name.eq_ignore_ascii_case(name)
            || loaded.summary.invocation != entry.candidate.summary.invocation
            || loaded.summary.provider_id != entry.candidate.summary.provider_id
            || loaded.summary.source != entry.candidate.summary.source
            || loaded.summary.resource_base != entry.candidate.summary.resource_base
        {
            self.sources.invalidate();
            return Err(PureError::ConfigError(format!(
                "skill identity or invocation policy changed since discovery: {name}"
            )));
        }
        ensure_invocation_allowed(&loaded.summary, invocation)?;
        Ok(loaded)
    }

    /// Reads one Provider-owned support resource under the frozen candidate.
    ///
    /// # Errors
    ///
    /// Returns an error for missing/disallowed Skills, unsafe paths, cancellation, or I/O failure.
    pub async fn read_resource(
        &self,
        name: &str,
        relative_path: &str,
        invocation: SkillLoadInvocation,
        cancellation: CancellationToken,
    ) -> Result<String> {
        let key = name.to_ascii_lowercase();
        let entry = self.entries.get(&key).ok_or_else(|| {
            PureError::ConfigError(format!("skill not found in frozen catalog: {name}"))
        })?;
        ensure_invocation_allowed(&entry.candidate.summary, invocation)?;
        entry
            .provider
            .read_resource(&entry.candidate, relative_path, cancellation)
            .await
    }

    /// Delegates a successful model view to the Provider that owns the frozen candidate.
    ///
    /// # Errors
    ///
    /// Returns an error when the Skill disappeared from the frozen catalog or its Provider
    /// cannot persist the usage fact.
    pub async fn record_model_view(
        &self,
        name: &str,
        cancellation: CancellationToken,
    ) -> Result<()> {
        let key = name.to_ascii_lowercase();
        let entry = self.entries.get(&key).ok_or_else(|| {
            PureError::ConfigError(format!("skill not found in frozen catalog: {name}"))
        })?;
        ensure_invocation_allowed(&entry.candidate.summary, SkillLoadInvocation::Model)?;
        entry
            .provider
            .record_model_view(&entry.candidate, cancellation)
            .await
    }
}

/// Only the selected main documents enter user context. A support file may still
/// be needed even when re-reading the main document would be redundant.
pub fn user_skill_instruction(documents: &[SkillDefinition]) -> Option<String> {
    if documents.is_empty() {
        return None;
    }
    let mut content = String::from(
        "用户已直接加载以下技能，本轮按用户指令执行。复用正文，仅按需查阅允许访问的支持文件。",
    );
    for document in documents {
        use std::fmt::Write;
        write!(
            content,
            "\n\n<skill_content name=\"{}\">\n{}\n</skill_content>",
            document.summary.name, document.content
        )
        .expect("writing to a String cannot fail");
    }
    Some(content)
}

impl SkillSummary {
    pub fn into_activation(
        self,
        turn_id: String,
        cause: SkillActivationCause,
        activated_at: i64,
    ) -> SkillActivation {
        SkillActivation {
            name: self.name,
            source: self.source.as_str().to_owned(),
            provider_id: self.provider_id.as_str().to_owned(),
            resource_base: activation_resource_base(&self.resource_base),
            turn_id,
            cause,
            activated_at,
        }
    }
}

/// Turn preparation output for direct user Skill gestures.
#[derive(Debug, Clone, Default)]
pub struct SkillUserInvocationLoad {
    pub instruction: Option<String>,
    pub activations: Vec<SkillActivation>,
}

/// Invocation channel checked again when loading a frozen candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillLoadInvocation {
    Model,
    User,
}

fn ensure_invocation_allowed(
    summary: &SkillSummary,
    invocation: SkillLoadInvocation,
) -> Result<()> {
    let allowed = match invocation {
        SkillLoadInvocation::Model => summary.invocation.model_invocable,
        SkillLoadInvocation::User => summary.invocation.user_invocable,
    };
    if allowed {
        Ok(())
    } else {
        Err(PureError::ConfigError(format!(
            "skill '{}' is not invocable from {invocation:?}",
            summary.name
        )))
    }
}

fn validate_provider_candidate(
    provider_id: &SkillProviderId,
    candidate: &SkillCandidate,
) -> Result<()> {
    if &candidate.summary.provider_id != provider_id {
        return Err(PureError::ConfigError(format!(
            "candidate provider id '{}' does not match registered provider '{}'",
            candidate.summary.provider_id.as_str(),
            provider_id.as_str()
        )));
    }
    super::validate_skill_name(&candidate.summary.name)?;
    let description = candidate.summary.description.trim();
    if description.is_empty() || description.chars().count() > 1024 {
        return Err(PureError::ConfigError(
            "candidate description must contain 1 to 1024 characters".to_string(),
        ));
    }
    if candidate.locator.trim().is_empty() {
        return Err(PureError::ConfigError(
            "candidate locator must not be empty".to_string(),
        ));
    }
    if candidate.revision.trim().is_empty() {
        return Err(PureError::ConfigError(
            "candidate revision must not be empty".to_string(),
        ));
    }
    let resource_is_empty = match &candidate.summary.resource_base {
        SkillResourceBase::Directory { path } => path.as_os_str().is_empty(),
        SkillResourceBase::Url { url } => url.trim().is_empty(),
        SkillResourceBase::Opaque { description } => description.trim().is_empty(),
    };
    if resource_is_empty {
        return Err(PureError::ConfigError(
            "candidate resource base must not be empty".to_string(),
        ));
    }
    Ok(())
}

pub(super) fn activation_resource_base(base: &SkillResourceBase) -> SkillActivationResourceBase {
    match base {
        SkillResourceBase::Directory { path } => SkillActivationResourceBase::Directory {
            path: path.to_string_lossy().to_string(),
        },
        SkillResourceBase::Url { url } => SkillActivationResourceBase::Url { url: url.clone() },
        SkillResourceBase::Opaque { description } => SkillActivationResourceBase::Opaque {
            description: description.clone(),
        },
    }
}

/// Builds project and desktop read-only sources over a concrete local executor.
pub async fn local_skill_registry(
    workspace_root: &Path,
) -> Result<(SkillRegistry, Vec<SkillProviderRegistration>)> {
    let registry = SkillRegistry::new();
    let files = crate::workspace_file::ExecutorWorkspaceFileBackend::local(
        workspace_root.to_owned(),
        false,
    )
    .await?;
    let project = registry.register(Arc::new(ExecutorSkillProvider::new(Arc::new(files))?))?;
    let readonly = registry.register(Arc::new(FileSystemSkillProvider::configured_readonly()))?;
    Ok((registry, vec![project, readonly]))
}

/// Convenience discovery for product-neutral callers without a process registry.
///
/// # Errors
///
/// Returns an error when local discovery is cancelled or its paths/configuration are invalid.
pub async fn discover_local_skills(
    workspace_root: &Path,
    config: &SkillsConfig,
    system_dir: Option<&Path>,
    cancellation: CancellationToken,
) -> Result<FrozenSkillCatalog> {
    let (registry, _registrations) = local_skill_registry(workspace_root).await?;
    registry
        .discover(SkillProviderRequest {
            workspace_root: workspace_root.to_path_buf(),
            config: config.clone(),
            system_dir: system_dir.map(Path::to_path_buf),
            cancellation,
        })
        .await
}

pub(super) fn external_source_root(path: &str) -> Result<PathBuf> {
    expand_home(path)
}

pub(super) fn cancelled_error() -> PureError {
    PureError::ConfigError("skill provider operation cancelled".to_string())
}
