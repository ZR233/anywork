import '../statistics/agent/domain/agent_statistics_models.dart';
import 'model_catalog.dart';

enum RemoteCompactionPolicy { auto, enabled, disabled }

enum ModelModalityView { text, image, audio, video, file }

enum ModelType { text }

enum ModelTypeExclusion {
  textInputUnsupported,
  textOutputUnsupported,
  contextParametersInvalid,
}

class ModelTypeSupportView {
  const ModelTypeSupportView({
    required this.modelType,
    this.exclusions = const [],
  });
  final ModelType modelType;
  final List<ModelTypeExclusion> exclusions;
}

enum ModelInputSourceView { local, remoteUrl }

class ModelInputCapabilityView {
  const ModelInputCapabilityView({
    required this.modality,
    required this.sources,
    this.maxCount,
    this.maxBytes,
    this.maxTotalBytes,
    this.maxWidth,
    this.maxHeight,
    this.mediaTypes = const [],
  });

  final ModelModalityView modality;
  final List<ModelInputSourceView> sources;
  final int? maxCount;
  final int? maxBytes;
  final int? maxTotalBytes;
  final int? maxWidth;
  final int? maxHeight;
  final List<String> mediaTypes;

  bool supportsSource(ModelInputSourceView source) => sources.contains(source);
}

enum ModelContextUnavailable { invalidParameters }

enum ModelContextAdjustment { safetyLimit }

/// Immutable backend result; this layer performs no budget or threshold arithmetic.
class ModelContextView {
  const ModelContextView({
    this.unavailable,
    this.contextWindow,
    this.autoCompactLimit,
    this.adjustment,
  });
  final ModelContextUnavailable? unavailable;
  final int? contextWindow;
  final int? autoCompactLimit;
  final ModelContextAdjustment? adjustment;
  @override
  bool operator ==(Object other) =>
      other is ModelContextView &&
      unavailable == other.unavailable &&
      contextWindow == other.contextWindow &&
      autoCompactLimit == other.autoCompactLimit &&
      adjustment == other.adjustment;
  @override
  int get hashCode =>
      Object.hash(unavailable, contextWindow, autoCompactLimit, adjustment);
}

class ModelServiceTierView {
  const ModelServiceTierView({required this.id, this.displayName});

  final String id;
  final String? displayName;

  String get label => displayName?.isNotEmpty == true ? displayName! : id;
}

class ModelServiceTierParameterView {
  const ModelServiceTierParameterView({
    this.defaultCandidate,
    required this.candidates,
  });

  final String? defaultCandidate;
  final List<ModelServiceTierView> candidates;
}

class AccountModelView {
  const AccountModelView({
    required this.modelId,
    required this.displayName,
    required this.reasoningEfforts,
    this.serviceTiers,
    this.enabled = true,
    this.typeSupport = const [],
    this.description = '',
    this.contextWindow,
    this.maxContextWindow,
    this.context = const ModelContextView(),
    this.maxOutputTokens,
    this.inputCapabilities = const [],
    this.outputModalities = const [],
    this.capabilities = const [],
    this.reasoningLabel = '',
    this.defaultReasoningEffort = '',
    this.standardPricing = const [],
    this.accountPricing,
    this.billingPolicy = const BillingPolicy.unknown(),
    this.billingPolicyExplicit = false,
    this.baseInstructions = '',
    this.wireApi = 'chat_completions',
    this.supportedConnectionModes = const ['http'],
    this.defaultConnectionMode = 'http',
    this.connectionMode = 'http',
    this.origin = ModelOrigin.bundled,
  });

  final String modelId;
  final bool enabled;
  final List<ModelTypeSupportView> typeSupport;

  ModelTypeSupportView? supportFor(ModelType type) =>
      typeSupport.where((support) => support.modelType == type).firstOrNull;

  bool matchesType(ModelType type) =>
      supportFor(type)?.exclusions.isEmpty == true;
  final String displayName;
  final List<String> reasoningEfforts;
  final ModelServiceTierParameterView? serviceTiers;
  final String description;
  final int? contextWindow;
  final int? maxContextWindow;

  /// 后端完成声明合并和账号覆盖解析后的最终上下文策略。
  final ModelContextView context;
  final int? maxOutputTokens;
  final List<ModelInputCapabilityView> inputCapabilities;
  final List<ModelModalityView> outputModalities;
  final List<String> capabilities;
  final String reasoningLabel;
  final String defaultReasoningEffort;
  final List<ModelPricingView> standardPricing;
  final ModelPricingView? accountPricing;
  final BillingPolicy billingPolicy;
  final bool billingPolicyExplicit;
  final String baseInstructions;
  final String wireApi;
  final List<String> supportedConnectionModes;
  final String defaultConnectionMode;
  final String connectionMode;
  final ModelOrigin origin;

  AccountModelView copyWith({
    String? modelId,
    bool? enabled,
    String? displayName,
    List<String>? reasoningEfforts,
    ModelServiceTierParameterView? serviceTiers,
    List<ModelTypeSupportView>? typeSupport,
    String? description,
    int? contextWindow,
    int? maxContextWindow,
    ModelContextView? context,
    int? maxOutputTokens,
    List<ModelInputCapabilityView>? inputCapabilities,
    List<ModelModalityView>? outputModalities,
    List<String>? capabilities,
    String? reasoningLabel,
    String? defaultReasoningEffort,
    List<ModelPricingView>? standardPricing,
    Object? accountPricing = _accountSettingsUnset,
    BillingPolicy? billingPolicy,
    bool? billingPolicyExplicit,
    String? baseInstructions,
    String? wireApi,
    List<String>? supportedConnectionModes,
    String? defaultConnectionMode,
    String? connectionMode,
    ModelOrigin? origin,
  }) {
    return AccountModelView(
      modelId: modelId ?? this.modelId,
      enabled: enabled ?? this.enabled,
      displayName: displayName ?? this.displayName,
      reasoningEfforts: reasoningEfforts ?? this.reasoningEfforts,
      serviceTiers: serviceTiers ?? this.serviceTiers,
      typeSupport: typeSupport ?? this.typeSupport,
      description: description ?? this.description,
      contextWindow: contextWindow ?? this.contextWindow,
      maxContextWindow: maxContextWindow ?? this.maxContextWindow,
      context: context ?? this.context,
      maxOutputTokens: maxOutputTokens ?? this.maxOutputTokens,
      inputCapabilities: inputCapabilities ?? this.inputCapabilities,
      outputModalities: outputModalities ?? this.outputModalities,
      capabilities: capabilities ?? this.capabilities,
      reasoningLabel: reasoningLabel ?? this.reasoningLabel,
      defaultReasoningEffort:
          defaultReasoningEffort ?? this.defaultReasoningEffort,
      standardPricing: standardPricing ?? this.standardPricing,
      accountPricing: identical(accountPricing, _accountSettingsUnset)
          ? this.accountPricing
          : accountPricing as ModelPricingView?,
      billingPolicy: billingPolicy ?? this.billingPolicy,
      billingPolicyExplicit:
          billingPolicyExplicit ?? this.billingPolicyExplicit,
      baseInstructions: baseInstructions ?? this.baseInstructions,
      wireApi: wireApi ?? this.wireApi,
      supportedConnectionModes:
          supportedConnectionModes ?? this.supportedConnectionModes,
      defaultConnectionMode:
          defaultConnectionMode ?? this.defaultConnectionMode,
      connectionMode: connectionMode ?? this.connectionMode,
      origin: origin ?? this.origin,
    );
  }
}

/// Raw persisted override intent and the catalog's final context read model.
class AccountModelAutoCompactView {
  const AccountModelAutoCompactView({
    required this.modelId,
    this.overrideLimit,
    this.context = const ModelContextView(),
  });
  final String modelId;
  final int? overrideLimit;
  final ModelContextView context;
  bool get hasOverride => overrideLimit != null;
}

class AccountSettingsView {
  const AccountSettingsView({
    this.enabled = true,
    this.billingPolicy = const BillingPolicy.unknown(),
    this.inferredBillingPolicy = const BillingPolicy.unknown(),
    this.billingPolicyOverride,
    this.modelEnabledOverrides = const {},
    this.modelCatalog = const ModelCatalogStatusView(),
    required this.id,
    this.templateId,
    this.protocol = '',
    required this.name,
    this.subtitle = '',
    required this.baseUrl,
    this.bearerToken = '',
    this.hasBearerToken = false,
    this.credentialRequired = true,
    this.usageQueryRevision = 0,
    required this.defaultModelId,
    required this.models,
    this.modelConnectionModes = const {},
    this.autoCompactLimits = const {},
    required this.status,
    required this.usageLabel,
    this.modelCount = '',
    this.updatedAt = '',
    this.catalogId = '',
    this.credentialLabel = 'API Key',
    this.credentialEnv = '',
    this.capabilitySource = 'explicit',
    this.hostedWebSearch = false,
    this.hostedWebSearchDialect = 'open_ai_responses',
    this.standaloneWebSearch = '',
    this.promptCacheDialect = 'none',
    this.responsesProgrammaticToolCalling = false,
    this.remoteCompactionPolicy = RemoteCompactionPolicy.auto,
    this.hasResponsesModels = false,
    this.responseIdleTimeoutSecs,
    this.iconKey,
  });

  final BillingPolicy billingPolicy;
  final BillingPolicy inferredBillingPolicy;
  BillingKind get billingKind => billingPolicy.kind;
  final BillingPolicy? billingPolicyOverride;
  final bool enabled;
  final Map<String, bool> modelEnabledOverrides;
  final ModelCatalogStatusView modelCatalog;
  final String id;

  /// 可选的内置账号模板引用；完全自定义账号为 `null`。
  final String? templateId;

  /// 明确的厂商协议适配选择；来自 canonical 配置或模板 descriptor。
  final String protocol;
  final String name;
  final String subtitle;
  final String baseUrl;
  final String bearerToken;
  final bool hasBearerToken;
  final bool credentialRequired;
  final int usageQueryRevision;

  /// 目录或创建路由的默认模型投影；不是账号 runtime 的第二份模型选择。
  final String defaultModelId;
  final List<AccountModelView> models;

  /// Queries the canonical model-layer classification; omitted type returns the full catalog.
  List<AccountModelView> modelsFor({ModelType? type}) => type == null
      ? models
      : !enabled
      ? const []
      : models
            .where((model) => model.matchesType(type) && model.enabled)
            .toList();
  final Map<String, String> modelConnectionModes;
  final Map<String, AccountModelAutoCompactView> autoCompactLimits;
  final String status;
  final String usageLabel;
  final String modelCount;
  final String updatedAt;
  final String catalogId;
  final String credentialLabel;
  final String credentialEnv;
  final String capabilitySource;
  final bool hostedWebSearch;
  final String hostedWebSearchDialect;
  final String standaloneWebSearch;
  final String promptCacheDialect;
  final bool responsesProgrammaticToolCalling;
  final RemoteCompactionPolicy remoteCompactionPolicy;
  final bool hasResponsesModels;
  final int? responseIdleTimeoutSecs;
  final String? iconKey;

  List<AccountModelView> modelsWithOrigin(ModelOrigin origin) => [
    for (final model in models)
      if (model.origin == origin) model,
  ];

  List<AccountModelView> get bundledModels =>
      modelsWithOrigin(ModelOrigin.bundled);

  List<AccountModelView> get onlineModels =>
      modelsWithOrigin(ModelOrigin.online);

  List<AccountModelView> get customModels =>
      modelsWithOrigin(ModelOrigin.manual);

  AccountSettingsView withModelConnection(String modelId, String mode) {
    AccountModelView update(AccountModelView model) =>
        model.modelId == modelId ? model.copyWith(connectionMode: mode) : model;
    return copyWith(
      models: models.map(update).toList(),
      modelConnectionModes: {...modelConnectionModes, modelId: mode},
    );
  }

  AccountModelAutoCompactView autoCompactLimitFor(AccountModelView model) =>
      AccountModelAutoCompactView(
        modelId: model.modelId,
        overrideLimit: autoCompactLimits[model.modelId]?.overrideLimit,
        context: model.context,
      );

  /// Apply a raw intent; only the backend resolves its effective policy.
  AccountSettingsView withAutoCompactLimit(AccountModelAutoCompactView limit) {
    return copyWith(
      autoCompactLimits: {...autoCompactLimits, limit.modelId: limit},
    );
  }

  AccountSettingsView copyWith({
    bool? enabled,
    ModelCatalogStatusView? modelCatalog,
    BillingPolicy? billingPolicy,
    BillingPolicy? inferredBillingPolicy,
    Object? billingPolicyOverride = _accountSettingsUnset,
    Map<String, bool>? modelEnabledOverrides,
    String? id,
    Object? templateId = _accountTemplateUnset,
    String? protocol,
    String? name,
    String? subtitle,
    String? baseUrl,
    String? bearerToken,
    bool? hasBearerToken,
    bool? credentialRequired,
    int? usageQueryRevision,
    String? defaultModelId,
    List<AccountModelView>? models,
    Map<String, String>? modelConnectionModes,
    Map<String, AccountModelAutoCompactView>? autoCompactLimits,
    String? status,
    String? usageLabel,
    String? modelCount,
    String? updatedAt,
    String? catalogId,
    String? credentialLabel,
    String? credentialEnv,
    String? capabilitySource,
    bool? hostedWebSearch,
    String? hostedWebSearchDialect,
    String? standaloneWebSearch,
    String? promptCacheDialect,
    bool? responsesProgrammaticToolCalling,
    RemoteCompactionPolicy? remoteCompactionPolicy,
    bool? hasResponsesModels,
    Object? responseIdleTimeoutSecs = _accountSettingsUnset,
    Object? iconKey = _accountSettingsUnset,
  }) {
    return AccountSettingsView(
      enabled: enabled ?? this.enabled,
      modelCatalog: modelCatalog ?? this.modelCatalog,
      billingPolicy: billingPolicy ?? this.billingPolicy,
      inferredBillingPolicy:
          inferredBillingPolicy ?? this.inferredBillingPolicy,
      billingPolicyOverride:
          identical(billingPolicyOverride, _accountSettingsUnset)
          ? this.billingPolicyOverride
          : billingPolicyOverride as BillingPolicy?,
      modelEnabledOverrides:
          modelEnabledOverrides ?? this.modelEnabledOverrides,
      id: id ?? this.id,
      templateId: identical(templateId, _accountTemplateUnset)
          ? this.templateId
          : templateId as String?,
      protocol: protocol ?? this.protocol,
      name: name ?? this.name,
      subtitle: subtitle ?? this.subtitle,
      baseUrl: baseUrl ?? this.baseUrl,
      bearerToken: bearerToken ?? this.bearerToken,
      hasBearerToken: hasBearerToken ?? this.hasBearerToken,
      credentialRequired: credentialRequired ?? this.credentialRequired,
      usageQueryRevision: usageQueryRevision ?? this.usageQueryRevision,
      defaultModelId: defaultModelId ?? this.defaultModelId,
      models: models ?? this.models,
      modelConnectionModes: modelConnectionModes ?? this.modelConnectionModes,
      autoCompactLimits: autoCompactLimits ?? this.autoCompactLimits,
      status: status ?? this.status,
      usageLabel: usageLabel ?? this.usageLabel,
      modelCount: modelCount ?? this.modelCount,
      updatedAt: updatedAt ?? this.updatedAt,
      catalogId: catalogId ?? this.catalogId,
      credentialLabel: credentialLabel ?? this.credentialLabel,
      credentialEnv: credentialEnv ?? this.credentialEnv,
      capabilitySource: capabilitySource ?? this.capabilitySource,
      hostedWebSearch: hostedWebSearch ?? this.hostedWebSearch,
      hostedWebSearchDialect:
          hostedWebSearchDialect ?? this.hostedWebSearchDialect,
      standaloneWebSearch: standaloneWebSearch ?? this.standaloneWebSearch,
      promptCacheDialect: promptCacheDialect ?? this.promptCacheDialect,
      responsesProgrammaticToolCalling:
          responsesProgrammaticToolCalling ??
          this.responsesProgrammaticToolCalling,
      remoteCompactionPolicy:
          remoteCompactionPolicy ?? this.remoteCompactionPolicy,
      hasResponsesModels: hasResponsesModels ?? this.hasResponsesModels,
      responseIdleTimeoutSecs:
          identical(responseIdleTimeoutSecs, _accountSettingsUnset)
          ? this.responseIdleTimeoutSecs
          : responseIdleTimeoutSecs as int?,
      iconKey: identical(iconKey, _accountSettingsUnset)
          ? this.iconKey
          : iconKey as String?,
    );
  }
}

const _accountSettingsUnset = Object();
const _accountTemplateUnset = Object();

class AccountCatalogView {
  const AccountCatalogView({
    required this.schemaVersion,
    required this.revision,
    required this.templates,
    required this.modelCatalogs,
  });

  const AccountCatalogView.empty()
    : schemaVersion = 0,
      revision = '',
      templates = const [],
      modelCatalogs = const {};

  final int schemaVersion;
  final String revision;
  final List<AccountTemplateView> templates;
  final Map<String, List<AccountModelView>> modelCatalogs;

  /// 空目录只表示尚未加载，不能覆盖已经加载的静态事实。
  bool get isUsable => revision.isNotEmpty && templates.isNotEmpty;

  AccountTemplateView? template(String id) {
    for (final template in templates) {
      if (template.id == id) return template;
    }
    return null;
  }

  List<AccountModelView> modelsFor(String catalogId) {
    return modelCatalogs[catalogId] ?? const [];
  }
}

class AccountTemplateView {
  const AccountTemplateView({
    required this.id,
    required this.displayName,
    required this.description,
    required this.baseUrl,
    required this.credentialLabel,
    required this.credentialEnv,
    required this.modelCatalogId,
    required this.protocol,
    required this.suggestedModelId,
    required this.defaultBillingPolicy,
    required this.supportsModelDiscovery,
    required this.supportsUsageQuery,
    this.hostedWebSearch = false,
    this.hostedWebSearchDialect = 'open_ai_responses',
    this.standaloneWebSearch = '',
    this.promptCacheDialect = 'none',
    this.responsesProgrammaticToolCalling = false,
    this.iconKey,
  });

  final String id;
  final String displayName;
  final String description;
  final String baseUrl;
  final String credentialLabel;
  final String credentialEnv;
  final String modelCatalogId;

  /// 模板默认的厂商协议选择；与 canonical descriptor 的 wire 值一致。
  final String protocol;

  /// 模板推荐的默认模型；不是账号 runtime 的第二份模型选择。
  final String suggestedModelId;
  final BillingPolicy defaultBillingPolicy;
  BillingKind get defaultBillingKind => defaultBillingPolicy.kind;
  final bool supportsModelDiscovery;

  /// Null means this catalog publisher has not supplied runtime query capability.
  final bool? supportsUsageQuery;
  final bool hostedWebSearch;
  final String hostedWebSearchDialect;
  final String standaloneWebSearch;
  final String promptCacheDialect;
  final bool responsesProgrammaticToolCalling;
  final String? iconKey;
}

class ModelConnectionModeView {
  const ModelConnectionModeView({required this.id, required this.displayName});

  final String id;
  final String displayName;
}
