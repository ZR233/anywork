import 'package:anywork_client/models.dart'
    show BillingPolicy, ModelPricingView, RemoteCompactionPolicy;
import 'package:freezed_annotation/freezed_annotation.dart';

part 'account_presentations.freezed.dart';

/// Presentation identity only. SDK identities are adapted by the Connector/VM.
enum AccountKind { native, acp }

enum AccountBilling { unknown, metered, subscription, noCharge }

enum AccountQueryPhase {
  idle,
  loading,
  ready,
  unsupported,
  missingCredential,
  failed,
}

enum AccountBalanceHealth { unknown, sufficient, insufficient }

enum AccountQuotaRestrictionReasonPresentation {
  exhausted,
  expired,
  insufficientBalance,
}

/// Pure presentation value projected verbatim from SDK quota restrictions.
/// Never inferred from percentages, balance strings, low-quota flags or clock.
final class AccountQuotaRestrictionPresentation {
  const AccountQuotaRestrictionPresentation({
    required this.reason,
    this.modelId,
    this.nextCheckAt,
    this.nextCheckLabel,
    this.pendingVerification = false,
  });

  final AccountQuotaRestrictionReasonPresentation reason;
  final String? modelId;
  final int? nextCheckAt;
  final String? nextCheckLabel;
  final bool pendingVerification;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AccountQuotaRestrictionPresentation &&
          reason == other.reason &&
          modelId == other.modelId &&
          nextCheckAt == other.nextCheckAt &&
          nextCheckLabel == other.nextCheckLabel &&
          pendingVerification == other.pendingVerification;

  @override
  int get hashCode => Object.hash(
    reason,
    modelId,
    nextCheckAt,
    nextCheckLabel,
    pendingVerification,
  );
}

enum AccountListPhase { loading, ready, failed }

enum AccountRowAction {
  manageChatGptUsage,
  refresh,
  setDefault,
  edit,
  delete,
  upgrade,
  cancelUpgrade,
  checkUpdate,
}

enum AccountListCategory { all, subscription, metered, noCharge, unknown }

enum AcpUpgradePhase {
  idle,
  checking,
  upToDate,
  updateAvailable,
  upgrading,
  pendingSwitch,
  incompatibleMajor,
  failed,
}

enum AccountModelOrigin { online, bundled, manual }

enum AccountModelTab { specifications, pricing, evaluations }

enum AccountModelAction {
  edit,
  delete,
  loadReadout,
  retryReadout,
  resetCompact,
  retryCompact,
  saveCompact,
}

enum AccountItemLayout { columns, stacked }

enum AccountMetricDensity { summary, detailed }

enum AccountEvaluationOutcome { passed, failed, notRated }

enum AccountEvaluationSort { newest, highestQuality, lowestQuality }

enum AccountEvaluationCategory {
  reasoning,
  coding,
  tooling,
  longContext,
  multimodal,
  general,
}

enum AccountConnection { automatic, http, webSocket }

enum AccountAuthenticationMethod { apiKey, chatGpt }

enum ChatGptLoginRefreshResult { succeeded, unauthorized, forbidden, network }

/// Presentation-only counterpart of the SDK connection state.
enum ChatGptConnectionState {
  unregistered,
  pendingVerification,
  connectedWithoutSubscription,
  connectedWithSubscription,
  reauthorizationRequired,
  signedOut,
  needsMigration,
}

bool canSignOutChatGpt(ChatGptConnectionState? connection) =>
    switch (connection) {
      ChatGptConnectionState.connectedWithSubscription ||
      ChatGptConnectionState.connectedWithoutSubscription ||
      ChatGptConnectionState.reauthorizationRequired => true,
      _ => false,
    };

bool canRequestChatGptPlanConsent(
  ChatGptConnectionState? saved,
  ChatGptLoginFailureCode? failure,
) =>
    saved == ChatGptConnectionState.connectedWithoutSubscription ||
    (failure == ChatGptLoginFailureCode.authorizationDenied &&
        (saved == null ||
            saved == ChatGptConnectionState.unregistered ||
            saved == ChatGptConnectionState.pendingVerification));

enum ChatGptLoginPhase {
  preparing,
  awaitingBrowser,
  exchangingCode,
  succeeded,
  cancelled,
  failed,
}

enum ChatGptLoginFailureCode {
  authorizationDenied,
  invalidClient,
  browserUnavailable,
  expired,
  other,
}

enum NativeAccountField { name, endpoint, credential, responseIdleTimeout }

enum ManualModelField { id, name, contextWindow, maxOutputTokens }

enum AccountWireApi { chatCompletions, responses, geminiGenerateContent }

enum AcpAccountSource { local, command, managed }

enum AcpDetectionPhase {
  idle,
  checking,
  available,
  missing,
  unsupported,
  failed,
  cancelling,
  cancelled,
}

enum AcpAccountAction {
  prepare,
  cancelPreparation,
  usePrepared,
  upgrade,
  checkUpdate,
  check,
  login,
  cancelAuthentication,
  retry,
  restart,
  queryUsage,
  openGuide,
  openTerms,
}

enum AcpPresentationPhase {
  idle,
  preparing,
  ready,
  checking,
  reconnecting,
  needsLogin,
  authenticating,
  verifying,
  connected,
  cancelling,
  closing,
  failed,
}

enum AccountLeaveChoice { save, discard, cancel }

final class ChatGptLoginSnapshot {
  const ChatGptLoginSnapshot({
    required this.phase,
    this.email,
    this.hasSubscriptionPermission = false,
    this.hasPendingRegistration = false,
    this.failure,
  });
  final ChatGptLoginPhase phase;
  final String? email;
  final bool hasSubscriptionPermission;
  final bool hasPendingRegistration;
  final ChatGptLoginFailureCode? failure;

  @override
  bool operator ==(Object other) =>
      other is ChatGptLoginSnapshot &&
      phase == other.phase &&
      email == other.email &&
      hasSubscriptionPermission == other.hasSubscriptionPermission &&
      hasPendingRegistration == other.hasPendingRegistration &&
      failure == other.failure;

  @override
  int get hashCode => Object.hash(
    phase,
    email,
    hasSubscriptionPermission,
    hasPendingRegistration,
    failure,
  );
}

@freezed
abstract class AccountDisplayKey with _$AccountDisplayKey {
  const factory AccountDisplayKey({
    required AccountKind kind,
    required String id,
  }) = _AccountDisplayKey;
}

@freezed
abstract class AccountModelKey with _$AccountModelKey {
  const factory AccountModelKey({
    required AccountDisplayKey account,
    required String modelId,
  }) = _AccountModelKey;
}

@freezed
abstract class AccountTemplateKey with _$AccountTemplateKey {
  const factory AccountTemplateKey({
    required AccountKind kind,
    required String id,
  }) = _AccountTemplateKey;
}

@freezed
sealed class AccountTemplateContent with _$AccountTemplateContent {
  const factory AccountTemplateContent.native({
    required AccountBilling defaultBilling,
    required String protocolLabel,
    required String defaultEndpoint,
    required bool supportsModelDiscovery,
    required bool? supportsUsageQuery,
  }) = NativeAccountTemplateContent;
  const factory AccountTemplateContent.acp() = AcpAccountTemplateContent;
}

@freezed
abstract class AccountTemplatePresentation with _$AccountTemplatePresentation {
  const factory AccountTemplatePresentation({
    required AccountTemplateKey key,
    required String name,
    required AccountTemplateContent content,
    String? iconKey,
    String? description,
  }) = _AccountTemplatePresentation;
}

/// Decimal strings retain provider precision. Missing values remain absent.
@freezed
abstract class AccountCurrencyBalance with _$AccountCurrencyBalance {
  const factory AccountCurrencyBalance({
    required String currency,
    String? total,
    String? granted,
    String? toppedUp,
  }) = _AccountCurrencyBalance;
}

/// The owner supplies the true remaining fraction and localized values.
@freezed
abstract class AccountQuotaPresentation with _$AccountQuotaPresentation {
  const factory AccountQuotaPresentation({
    required String label,
    required String remaining,
    double? remainingFraction,
    String? resetLabel,
    @Default(false) bool low,
  }) = _AccountQuotaPresentation;
}

@freezed
abstract class AccountQuotaGroupPresentation
    with _$AccountQuotaGroupPresentation {
  const factory AccountQuotaGroupPresentation({
    required String name,
    @Default(<AccountQuotaPresentation>[])
    List<AccountQuotaPresentation> quotas,
    String? emptyLabel,
  }) = _AccountQuotaGroupPresentation;
}

/// Previous successful ACP quota report preserved alongside a current
/// Failed/Unavailable observation, always bound to its own original timestamp.
final class AcpLastSuccessfulUsagePresentation {
  const AcpLastSuccessfulUsagePresentation({
    required this.groups,
    required this.updatedLabel,
  });

  final List<AccountQuotaGroupPresentation> groups;
  final String updatedLabel;

  @override
  bool operator ==(Object other) {
    if (identical(this, other)) return true;
    if (other is! AcpLastSuccessfulUsagePresentation ||
        other.updatedLabel != updatedLabel ||
        other.groups.length != groups.length) {
      return false;
    }
    for (var i = 0; i < groups.length; i++) {
      if (other.groups[i] != groups[i]) return false;
    }
    return true;
  }

  @override
  int get hashCode => Object.hash(updatedLabel, Object.hashAll(groups));
}

/// Formatted values; connection identity stays in the owning projection.
@freezed
abstract class AcpUsagePresentation with _$AcpUsagePresentation {
  const factory AcpUsagePresentation({
    @Default(<AccountQuotaGroupPresentation>[])
    List<AccountQuotaGroupPresentation> groups,
    String? status,
    String? updatedLabel,
    @Default(false) bool busy,
    @Default(false) bool queried,
    @Default(false) bool failed,
    AcpLastSuccessfulUsagePresentation? lastSuccessfulUsage,
    @Default(<AccountQuotaRestrictionPresentation>[])
    List<AccountQuotaRestrictionPresentation> quotaRestrictions,
  }) = _AcpUsagePresentation;
}

@freezed
abstract class AccountUsagePresentation with _$AccountUsagePresentation {
  const factory AccountUsagePresentation({
    @Default(AccountQueryPhase.idle) AccountQueryPhase phase,
    @Default(AccountBalanceHealth.unknown) AccountBalanceHealth balanceHealth,
    @Default(<AccountCurrencyBalance>[]) List<AccountCurrencyBalance> balances,
    @Default(<AccountQuotaPresentation>[])
    List<AccountQuotaPresentation> quotas,
    String? levelLabel,
    String? emptyLabel,
    String? missingCredentialLabel,
    String? updatedLabel,
    String? error,

    /// The owner confirms that retained values belong to a successful query.
    @Default(false) bool hasLastGood,
    @Default(false) bool canRefresh,
    @Default(false) bool canRetry,
    @Default(<AccountQuotaRestrictionPresentation>[])
    List<AccountQuotaRestrictionPresentation> quotaRestrictions,
  }) = _AccountUsagePresentation;
}

@freezed
abstract class AcpCardUpgradePresentation with _$AcpCardUpgradePresentation {
  const factory AcpCardUpgradePresentation({
    @Default(AcpUpgradePhase.idle) AcpUpgradePhase phase,
    String? installedVersion,
    String? runningVersion,
    String? latestVersion,
    String? stageLabel,
    double? progress,
    String? progressLabel,
    String? error,
    @Default(false) bool canUpgrade,
    @Default(false) bool canCancel,
    @Default(false) bool canCheck,
  }) = _AcpCardUpgradePresentation;
}

@freezed
sealed class AccountRowContent with _$AccountRowContent {
  const factory AccountRowContent.native({
    required AccountBilling billing,
    required AccountUsagePresentation usage,
    String? displayEndpoint,
    String? accountLabel,
    ChatGptConnectionState? chatGptConnection,
  }) = NativeAccountRowContent;
  const factory AccountRowContent.acp({
    required String status,
    @Default(AccountBilling.unknown) AccountBilling billing,
    @Default(AcpPresentationPhase.idle) AcpPresentationPhase phase,
    String? sourceLabel,
    String? versionLabel,
    AcpCardUpgradePresentation? upgrade,
    AcpUsagePresentation? usage,
  }) = AcpAccountRowContent;
}

@freezed
abstract class AccountRowPresentation with _$AccountRowPresentation {
  const factory AccountRowPresentation({
    required AccountDisplayKey key,
    required String name,
    required AccountRowContent content,
    bool? enabled,
    String? iconKey,
    @Default(false) bool isDefault,
    String? operationError,
    @Default(<AccountRowAction>[]) List<AccountRowAction> actions,
  }) = _AccountRowPresentation;
}

@freezed
abstract class AccountsListPresentation with _$AccountsListPresentation {
  const factory AccountsListPresentation({
    @Default(AccountListPhase.ready) AccountListPhase phase,
    @Default(<AccountDisplayKey>[]) List<AccountDisplayKey> members,
    @Default(<AccountDisplayKey>[]) List<AccountDisplayKey> disabledMembers,
    @Default('') String search,
    @Default(false) bool searchHasNoResults,
    @Default(AccountListCategory.all) AccountListCategory category,
    @Default(0) int totalCount,
    @Default(0) int subscriptionCount,
    @Default(0) int meteredCount,
    @Default(0) int noChargeCount,
    @Default(0) int unknownBillingCount,
    @Default(0) int disabledCount,
    @Default(0) int acpCount,
    @Default(0) int nativeCount,
    @Default(0) int upgradableCount,
    @Default(false) bool refreshing,
    @Default(true) bool canAdd,
    @Default(false) bool canRefresh,
    String? error,
  }) = _AccountsListPresentation;
}

@freezed
abstract class AccountDisplayFact with _$AccountDisplayFact {
  const factory AccountDisplayFact({
    required String label,
    required String value,
  }) = _AccountDisplayFact;
}

@freezed
abstract class AccountModelSpecificationFacts
    with _$AccountModelSpecificationFacts {
  const factory AccountModelSpecificationFacts({
    @Default(<AccountDisplayFact>[])
    List<AccountDisplayFact> modalityCapabilities,
    @Default(<AccountDisplayFact>[]) List<AccountDisplayFact> context,
    @Default(<AccountDisplayFact>[]) List<AccountDisplayFact> connection,
  }) = _AccountModelSpecificationFacts;
}

@freezed
abstract class AccountBillingPresentation with _$AccountBillingPresentation {
  const factory AccountBillingPresentation({
    @Default(BillingPolicy.unknown()) BillingPolicy effective,
    BillingPolicy? inferred,
    BillingPolicy? billingPolicyOverride,
    @Default(<AccountBilling>[]) List<AccountBilling> allowedOverrides,
    @Default(false) bool saving,
    String? error,
  }) = _AccountBillingPresentation;
}

@freezed
abstract class AccountCompactPresentation with _$AccountCompactPresentation {
  const factory AccountCompactPresentation({
    @Default('') String raw,
    @Default(false) bool overridden,
    String? effective,
    String? automatic,
    String? error,
    @Default(false) bool saving,
    @Default(false) bool canEdit,
    @Default(false) bool canReset,
    @Default(false) bool canRetry,
    @Default(false) bool dirty,
    @Default(false) bool canSave,
    int? contextWindow,
    @Default(false) bool adjusted,
  }) = _AccountCompactPresentation;
}

@freezed
abstract class AccountModelEvaluation with _$AccountModelEvaluation {
  const factory AccountModelEvaluation({
    required AccountEvaluationCategory category,
    required String categoryLabel,
    required AccountEvaluationOutcome outcome,
    required String outcomeLabel,
    required String updatedLabel,
    required int updatedAt,
    required String comment,
    int? quality,
    int? instructionFollowing,
  }) = _AccountModelEvaluation;
}

@freezed
abstract class AccountModelPriceTier with _$AccountModelPriceTier {
  const factory AccountModelPriceTier({
    required String label,
    required String input,
    required String output,
    String? cacheRead,
    String? cacheWrite,
    String? serviceTier,
  }) = _AccountModelPriceTier;
}

@freezed
abstract class AccountEvaluationFilter with _$AccountEvaluationFilter {
  const factory AccountEvaluationFilter({
    AccountEvaluationOutcome? outcome,
    AccountEvaluationCategory? category,
    int? minimumQuality,
    @Default(AccountEvaluationSort.newest) AccountEvaluationSort sort,
  }) = _AccountEvaluationFilter;
}

@freezed
abstract class AccountEvaluationSummary with _$AccountEvaluationSummary {
  const factory AccountEvaluationSummary({
    @Default(0) int count,
    double? quality,
    double? instructionFollowing,
    @Default(<int, int>{}) Map<int, int> qualityDistribution,
    @Default(<AccountModelEvaluation>[]) List<AccountModelEvaluation> visible,
    @Default(AccountEvaluationFilter()) AccountEvaluationFilter filter,
  }) = _AccountEvaluationSummary;
}

@freezed
abstract class AccountPerformancePresentation
    with _$AccountPerformancePresentation {
  const factory AccountPerformancePresentation({
    required int sampleCount,
    required int ttftSampleCount,
    double? tokensPerSecond,
    double? averageTtftMillis,
    String? updatedLabel,
  }) = _AccountPerformancePresentation;
}

@freezed
abstract class AccountModelPresentation with _$AccountModelPresentation {
  const factory AccountModelPresentation({
    required AccountModelKey key,
    required String name,
    required AccountModelOrigin origin,
    @Default(true) bool enabled,
    @Default(false) bool canToggle,
    @Default(false) bool saving,
    String? error,
    String? summary,
    @Default(AccountModelSpecificationFacts())
    AccountModelSpecificationFacts specificationFacts,
    @Default([]) List<ModelPricingView> standardPricing,
    ModelPricingView? accountPricing,
    @Default(BillingPolicy.unknown()) BillingPolicy billingPolicy,
    @Default(false) bool billingPolicyExplicit,
    AccountPerformancePresentation? performance,
    @Default(<AccountDisplayFact>[]) List<AccountDisplayFact> guidance,
    @Default(<AccountModelEvaluation>[])
    List<AccountModelEvaluation> evaluations,
    @Default(AccountEvaluationSummary())
    AccountEvaluationSummary evaluationSummary,
    @Default(false) bool readoutLoading,
    String? readoutError,
    @Default(false) bool canLoadReadout,
    AccountConnection? connection,
    @Default(<AccountConnection>[]) List<AccountConnection> allowedConnections,
    AccountCompactPresentation? compact,
    @Default(false) bool canEdit,
    @Default(false) bool canDelete,
  }) = _AccountModelPresentation;
}

@freezed
abstract class AccountCatalogPresentation with _$AccountCatalogPresentation {
  const factory AccountCatalogPresentation({
    @Default(<AccountModelPresentation>[])
    List<AccountModelPresentation> models,
    @Default(false) bool canSync,
    @Default(false) bool syncing,
    @Default(false) bool canRetry,
    String? checkedLabel,
    ChatGptLoginRefreshResult? loginRefreshResult,
    String? loginRefreshCheckedLabel,
    String? sourceLabel,
    String? error,
  }) = _AccountCatalogPresentation;
}

@freezed
abstract class NativeAccountDetailsPresentation
    with _$NativeAccountDetailsPresentation {
  const factory NativeAccountDetailsPresentation({
    required AccountAuthenticationMethod authentication,
    required bool credentialReady,
    required AccountBillingPresentation billing,
    required AccountCatalogPresentation catalog,
    required AccountUsagePresentation usage,
    @Default(<AccountDisplayFact>[]) List<AccountDisplayFact> advanced,
    String? identityLabel,
    ChatGptConnectionState? chatGptConnection,
  }) = _NativeAccountDetailsPresentation;
}

@freezed
abstract class AcpLoginMethodPresentation with _$AcpLoginMethodPresentation {
  const factory AcpLoginMethodPresentation({
    required String id,
    required String label,
    String? description,
    @Default(false) bool recommended,
  }) = _AcpLoginMethodPresentation;
}

/// Describes existing ACP owner state; this is not an ACP state machine.
@freezed
abstract class AcpAccountPresentation with _$AcpAccountPresentation {
  const AcpAccountPresentation._();

  const factory AcpAccountPresentation({
    required AcpPresentationPhase phase,
    BillingPolicy? billingPolicy,
    required String status,
    String? subtitle,
    @Default(AcpUsagePresentation()) AcpUsagePresentation usage,
    @Default(false) bool supportsUsage,
    String? message,
    String? error,
    double? progress,
    String? progressLabel,
    @Default(<AccountDisplayFact>[]) List<AccountDisplayFact> facts,
    @Default(<AcpAccountAction>[]) List<AcpAccountAction> availableActions,

    /// Optional emphasis chosen by the VM, never inferred from [phase].
    /// Must be an available operation, not cancellation or a documentation link.
    AcpAccountAction? primaryAction,
    @Default(<AcpLoginMethodPresentation>[])
    List<AcpLoginMethodPresentation> loginMethods,
    String? selectedLoginMethod,
    @Default(false) bool canSelectLoginMethod,
    AcpCardUpgradePresentation? upgrade,
  }) = _AcpAccountPresentation;

  /// Shared visual precedence for panel and footer, independent of ACP phase.
  bool get hasPrimaryAction =>
      availableActions.contains(primaryAction) &&
      switch (primaryAction) {
        AcpAccountAction.prepare ||
        AcpAccountAction.usePrepared ||
        AcpAccountAction.upgrade ||
        AcpAccountAction.check ||
        AcpAccountAction.login ||
        AcpAccountAction.retry ||
        AcpAccountAction.restart => true,
        _ => false,
      };
}

@freezed
sealed class AccountDetailsContent with _$AccountDetailsContent {
  const factory AccountDetailsContent.native(
    NativeAccountDetailsPresentation value,
  ) = NativeAccountDetailsContent;
  const factory AccountDetailsContent.acp(AcpAccountPresentation value) =
      AcpAccountDetailsContent;
}

@freezed
abstract class AccountDetailsPresentation with _$AccountDetailsPresentation {
  const factory AccountDetailsPresentation({
    required AccountDisplayKey key,
    required String name,
    required AccountDetailsContent content,
    bool? enabled,
    String? iconKey,
    String? endpoint,
    @Default(false) bool canEdit,
    @Default(false) bool canDelete,
    @Default(false) bool canSetDefault,
    @Default(false) bool loading,
    String? error,
  }) = _AccountDetailsPresentation;
}

@freezed
abstract class AccountTextPresentation with _$AccountTextPresentation {
  const factory AccountTextPresentation({
    @Default('') String raw,
    String? error,
    String? helper,
  }) = _AccountTextPresentation;
}

@freezed
abstract class ManualAccountModelPresentation
    with _$ManualAccountModelPresentation {
  const factory ManualAccountModelPresentation({
    required String editorKey,
    required AccountTextPresentation id,
    required AccountTextPresentation name,
    required AccountTextPresentation contextWindow,
    required AccountTextPresentation maxOutputTokens,
    required AccountWireApi wireApi,
    @Default(<AccountWireApi>[]) List<AccountWireApi> allowedWireApis,
    required AccountConnection connection,
    @Default(<AccountConnection>[]) List<AccountConnection> allowedConnections,
    @Default(false) bool canRemove,
    @Default(false) bool canEditId,
    String? error,
  }) = _ManualAccountModelPresentation;
}

/// Raw inputs, dirty/validation and save eligibility belong exclusively to VM.
enum AccountGeminiGuidanceMode { aiStudio, vertexAi }

enum AccountGeminiEndpointKind { official, custom }

enum AccountGeminiEndpointPreset {
  aiStudio('https://generativelanguage.googleapis.com/v1beta'),
  vertexGlobal('https://aiplatform.googleapis.com/v1/publishers/google'),
  vertexUsCentral1(
    'https://us-central1-aiplatform.googleapis.com/v1/publishers/google',
  ),
  vertexEuropeWest4(
    'https://europe-west4-aiplatform.googleapis.com/v1/publishers/google',
  ),
  vertexAsiaNortheast1(
    'https://asia-northeast1-aiplatform.googleapis.com/v1/publishers/google',
  );

  const AccountGeminiEndpointPreset(this.endpoint);
  final String endpoint;
}

@freezed
abstract class AccountGeminiConnectionPresentation
    with _$AccountGeminiConnectionPresentation {
  const factory AccountGeminiConnectionPresentation({
    required AccountGeminiGuidanceMode mode,
    required AccountGeminiEndpointKind endpointKind,
    AccountGeminiEndpointPreset? selectedPreset,
    @Default(false) bool canSwitchMode,
    bool? supportsModelDiscovery,
    @Default(false) bool hasBundledCatalog,
  }) = _AccountGeminiConnectionPresentation;
}

@freezed
abstract class NativeAccountEditorPresentation
    with _$NativeAccountEditorPresentation {
  const factory NativeAccountEditorPresentation({
    required String editorId,
    AccountDisplayKey? accountKey,
    required AccountTemplateKey templateKey,
    @Default(<AccountTemplatePresentation>[])
    List<AccountTemplatePresentation> templates,
    required AccountTextPresentation name,
    required AccountTextPresentation endpoint,
    required AccountTextPresentation credential,
    @Default(AccountTextPresentation())
    AccountTextPresentation responseIdleTimeout,
    @Default(AccountAuthenticationMethod.apiKey)
    AccountAuthenticationMethod authentication,
    @Default(false) bool isOpenAiTemplate,
    ChatGptLoginSnapshot? chatGptLogin,
    ChatGptConnectionState? savedChatGptConnection,
    String? savedChatGptEmail,
    @Default(false) bool chatGptCommandPending,
    required String protocolLabel,
    AccountGeminiConnectionPresentation? geminiConnection,
    @Default(false) bool canChangeTemplate,
    @Default(false) bool hasStoredCredential,
    @Default(true) bool credentialRequired,
    @Default(false) bool showRemoteCompactionPolicy,
    @Default(RemoteCompactionPolicy.auto)
    RemoteCompactionPolicy remoteCompactionPolicy,
    @Default(false) bool dirty,
    @Default(false) bool saving,
    @Default(false) bool canSave,
    @Default(false) bool canAddModel,
    @Default(false) bool setDefaultOnCreate,
    @Default(false) bool showSetDefaultOnCreate,
    @Default(<ManualAccountModelPresentation>[])
    List<ManualAccountModelPresentation> manualModels,
    @Default(<AccountModelPresentation>[])
    List<AccountModelPresentation> declaredModels,
    required AccountBillingPresentation billing,
    String? error,
  }) = _NativeAccountEditorPresentation;
}

@freezed
abstract class AcpAccountEditorPresentation
    with _$AcpAccountEditorPresentation {
  const factory AcpAccountEditorPresentation({
    required String editorId,
    AccountDisplayKey? accountKey,
    required String templateName,
    String? iconKey,
    required AccountTextPresentation name,
    required AcpAccountPresentation preparation,
    @Default(AccountBillingPresentation()) AccountBillingPresentation billing,
    @Default(AcpAccountSource.local) AcpAccountSource source,
    @Default('agy') String command,
    @Default(['acp']) List<String> args,
    @Default([]) List<AcpEnvironmentEntry> environment,
    @Default(true) bool enabled,
    @Default(AcpDetectionPhase.idle) AcpDetectionPhase detectionPhase,
    String? detectedProgram,
    String? detectedVersion,
    String? detectionError,
    @Default(false) bool prepared,
    @Default(false) bool dirty,
    @Default(false) bool saving,
    @Default(false) bool canSave,
    @Default(false) bool saveAndConnect,
    String? error,
  }) = _AcpAccountEditorPresentation;
}

@freezed
abstract class AcpEnvironmentEntry with _$AcpEnvironmentEntry {
  const factory AcpEnvironmentEntry({
    required String key,
    required String value,
  }) = _AcpEnvironmentEntry;
}
