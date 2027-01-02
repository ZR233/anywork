part of 'studio_api.dart';

frb.SettingsFieldInput _settingsFieldInputFromDomain(
  SettingsFieldCommand command,
) => switch (command) {
  DelegationModeCommand(:final value) => frb.SettingsFieldInput.delegationMode(
    value: _delegationModeToFrb(value),
  ),
  DelegationPreferenceCommand(:final value) =>
    frb.SettingsFieldInput.delegationPreference(
      value: _delegationPreferenceToFrb(value),
    ),
  InstructionBaseOverrideCommand(:final value) =>
    frb.SettingsFieldInput.instructionBaseOverride(value: value),
  InstructionDeveloperCommand(:final value) =>
    frb.SettingsFieldInput.instructionDeveloper(value: value),
  InstructionUserCommand(:final value) =>
    frb.SettingsFieldInput.instructionUser(value: value),
  ProjectDocMaxBytesCommand(:final value) =>
    frb.SettingsFieldInput.projectDocMaxBytes(value: BigInt.from(value)),
  ProjectDocFallbackFilenamesCommand(:final value) =>
    frb.SettingsFieldInput.projectDocFallbackFilenames(value: value),
  SkillsEnabledCommand(:final value) => frb.SettingsFieldInput.skillsEnabled(
    value: value,
  ),
  SkillsAutoLearnCommand(:final value) =>
    frb.SettingsFieldInput.skillsAutoLearn(value: value),
  SkillsSystemEnabledCommand(:final value) =>
    frb.SettingsFieldInput.skillsSystemEnabled(value: value),
  SkillsProjectDirCommand(:final value) =>
    frb.SettingsFieldInput.skillsProjectDir(value: value),
  SkillsExternalDirsCommand(:final value) =>
    frb.SettingsFieldInput.skillsExternalDirs(value: value),
  SkillDisabledCommand(:final id, :final value) =>
    frb.SettingsFieldInput.skillDisabled(id: id, value: value),
  SkillsAutoLearnMinToolCallsCommand(:final value) =>
    frb.SettingsFieldInput.skillsAutoLearnMinToolCalls(value: value),
  GeneralFollowActiveTurnCommand(:final value) =>
    frb.SettingsFieldInput.generalFollowActiveTurn(value: value),
  GeneralSpeechInputAccountCommand(:final value) =>
    frb.SettingsFieldInput.generalSpeechInputAccount(value: value),
  GeneralReadAloudAccountCommand(:final value) =>
    frb.SettingsFieldInput.generalReadAloudAccount(value: value),
  GeneralReadAloudVoiceCommand(:final value) =>
    frb.SettingsFieldInput.generalReadAloudVoice(value: value),
  GeneralInteractionSoundCommand(:final value) =>
    frb.SettingsFieldInput.generalInteractionSound(value: value),
  GeneralKeepScreenAwakeCommand(:final value) =>
    frb.SettingsFieldInput.generalKeepScreenAwake(value: value),
  GeneralCompactTimelineCommand(:final value) =>
    frb.SettingsFieldInput.generalCompactTimeline(value: value),
  GeneralLanguageCommand(:final value) =>
    frb.SettingsFieldInput.generalLanguage(
      value: switch (value) {
        UiLanguage.system => frb.BridgeUiLanguage.system,
        UiLanguage.zh => frb.BridgeUiLanguage.zh,
        UiLanguage.en => frb.BridgeUiLanguage.en,
      },
    ),
  GeneralSidebarWidthCommand(:final value) =>
    frb.SettingsFieldInput.generalSidebarWidth(value: value),
  ThreadPinnedCommand(:final id, :final value) =>
    frb.SettingsFieldInput.threadPinned(id: id, value: value),
  ProjectPinnedCommand(:final id, :final value) =>
    frb.SettingsFieldInput.projectPinned(id: id, value: value),
  ChatGptPlanAcknowledgedCommand(:final userKey) =>
    frb.SettingsFieldInput.chatGptPlanAcknowledged(userKey: userKey),
  WebSearchModeCommand(:final value) => frb.SettingsFieldInput.webSearchMode(
    value: value,
  ),
  WebSearchContextSizeCommand(:final value) =>
    frb.SettingsFieldInput.webSearchContextSize(value: value),
  WebSearchAllowedDomainsCommand(:final value) =>
    frb.SettingsFieldInput.webSearchAllowedDomains(value: value),
  WebSearchCountryCommand(:final value) =>
    frb.SettingsFieldInput.webSearchCountry(value: value),
  WebSearchRegionCommand(:final value) =>
    frb.SettingsFieldInput.webSearchRegion(value: value),
  WebSearchCityCommand(:final value) => frb.SettingsFieldInput.webSearchCity(
    value: value,
  ),
  WebSearchTimezoneCommand(:final value) =>
    frb.SettingsFieldInput.webSearchTimezone(value: value),
  DeepSeekWebSearchEnabledCommand(:final value) =>
    frb.SettingsFieldInput.deepSeekWebSearchEnabled(value: value),
  DeepSeekWebFetchEnabledCommand(:final value) =>
    frb.SettingsFieldInput.deepSeekWebFetchEnabled(value: value),
  ModeModelCommand(:final modeId, :final accountId, :final modelId) =>
    frb.SettingsFieldInput.modeModel(
      modeId: modeId,
      accountId: accountId,
      modelId: modelId,
    ),
  ModeReasoningEffortCommand(:final modeId, :final effort) =>
    frb.SettingsFieldInput.modeReasoningEffort(modeId: modeId, effort: effort),
  RoleModelCommand(:final role, :final accountId, :final modelId) =>
    frb.SettingsFieldInput.roleModel(
      role: role,
      accountId: accountId,
      modelId: modelId,
    ),
  RoleReasoningEffortCommand(:final role, :final effort) =>
    frb.SettingsFieldInput.roleReasoningEffort(role: role, effort: effort),
};

ModelCatalogStatusView _modelCatalogStatusFromFrb(
  frb.BridgeModelCatalogStatusDto status,
) => ModelCatalogStatusView(
  supported: status.supported,
  source: switch (status.source) {
    frb.BridgeModelCatalogSource.default_ =>
      ModelCatalogSource.defaultDefinition,
    frb.BridgeModelCatalogSource.cached => ModelCatalogSource.cached,
    frb.BridgeModelCatalogSource.online => ModelCatalogSource.online,
  },
  probing: status.probing,
  queryGeneration: status.queryGeneration.toInt(),
  operationId: status.operationId,
  lastSuccessAt: status.lastSuccessAt?.toInt(),
  checkedAt: status.checkedAt?.toInt(),
  error: switch (status.error) {
    null => null,
    frb.BridgeModelCatalogError_Unsupported() => const ModelCatalogErrorView(
      ModelCatalogFailure.unsupported,
    ),
    frb.BridgeModelCatalogError_Configuration() => const ModelCatalogErrorView(
      ModelCatalogFailure.configuration,
    ),
    frb.BridgeModelCatalogError_Timeout() => const ModelCatalogErrorView(
      ModelCatalogFailure.timeout,
    ),
    frb.BridgeModelCatalogError_Transport(:final httpStatus) =>
      ModelCatalogErrorView(
        ModelCatalogFailure.transport,
        httpStatus: httpStatus,
      ),
    frb.BridgeModelCatalogError_Http(:final status) => ModelCatalogErrorView(
      ModelCatalogFailure.http,
      httpStatus: status,
    ),
    frb.BridgeModelCatalogError_TooLarge() => const ModelCatalogErrorView(
      ModelCatalogFailure.tooLarge,
    ),
    frb.BridgeModelCatalogError_Protocol() => const ModelCatalogErrorView(
      ModelCatalogFailure.protocol,
    ),
    frb.BridgeModelCatalogError_CacheIdentity() => const ModelCatalogErrorView(
      ModelCatalogFailure.cacheIdentity,
    ),
    frb.BridgeModelCatalogError_UnexpectedNotModified() =>
      const ModelCatalogErrorView(ModelCatalogFailure.unexpectedNotModified),
    frb.BridgeModelCatalogError_CacheWrite() => const ModelCatalogErrorView(
      ModelCatalogFailure.cacheWrite,
    ),
    frb.BridgeModelCatalogError_Closing() => const ModelCatalogErrorView(
      ModelCatalogFailure.closing,
    ),
    frb.BridgeModelCatalogError_TaskFailed() => const ModelCatalogErrorView(
      ModelCatalogFailure.taskFailed,
    ),
  },
  cacheWarning: switch (status.cacheWarning) {
    null => null,
    frb.BridgeModelCatalogCacheWarning.read => ModelCatalogCacheWarning.read,
    frb.BridgeModelCatalogCacheWarning.schema =>
      ModelCatalogCacheWarning.schema,
    frb.BridgeModelCatalogCacheWarning.identity =>
      ModelCatalogCacheWarning.identity,
    frb.BridgeModelCatalogCacheWarning.declaration =>
      ModelCatalogCacheWarning.declaration,
  },
);

AccountSettingsView _accountSettingsFromFrb(
  frb.BridgeAccountSettingsDto value, {
  frb.BridgeModelCatalogAccountDto? catalog,
}) {
  final connectionModes = {
    for (final mode in value.modelConnectionModes)
      mode.modelId: mode.connectionMode,
  };
  final autoCompactLimits = {
    for (final limit in value.modelAutoCompactLimits)
      limit.modelId: AccountModelAutoCompactView(
        modelId: limit.modelId,
        overrideLimit: limit.overrideLimit?.toInt(),
      ),
  };

  final models =
      catalog?.effectiveModels.map(accountModelFromCatalog).toList() ??
      const <AccountModelView>[];
  return AccountSettingsView(
    enabled: value.enabled,
    modelCatalog: catalog == null
        ? const ModelCatalogStatusView()
        : _modelCatalogStatusFromFrb(catalog.modelCatalog),
    billingPolicy: billingPolicyFromFrb(value.billingPolicy),
    inferredBillingPolicy: billingPolicyFromFrb(value.inferredBillingPolicy),
    billingPolicyOverride: value.billingPolicyOverride == null
        ? null
        : billingPolicyFromFrb(value.billingPolicyOverride!),
    modelEnabledOverrides: Map.unmodifiable(value.modelEnabledOverrides),
    id: value.accountId,
    templateId: value.templateId,
    protocol: value.protocol,
    name: value.name,
    subtitle: '${value.name} Platform',
    baseUrl: value.baseUrl,
    bearerToken: '',
    hasBearerToken: value.hasBearerToken,
    credentialRequired: value.credentialRequired,
    usageQueryRevision: value.usageQueryRevision.toInt(),
    defaultModelId: value.defaultModelId,
    models: models,
    modelConnectionModes: connectionModes,
    autoCompactLimits: autoCompactLimits,
    status: value.hasBearerToken || !value.credentialRequired
        ? 'ready'
        : 'missingCredential',
    usageLabel: value.defaultModelId,
    modelCount: '${models.length}',
    updatedAt: 'Loaded',
    catalogId: value.catalogId ?? '',
    capabilitySource: value.capabilitySource,
    hostedWebSearch: value.hostedWebSearch,
    hostedWebSearchDialect: value.hostedWebSearchDialect,
    standaloneWebSearch: value.standaloneWebSearch ?? '',
    promptCacheDialect: value.promptCacheDialect,
    responsesProgrammaticToolCalling: value.responsesProgrammaticToolCalling,
    remoteCompactionPolicy: switch (value.remoteCompactionPolicy) {
      frb.BridgeRemoteCompactionPolicy.auto => RemoteCompactionPolicy.auto,
      frb.BridgeRemoteCompactionPolicy.enabled =>
        RemoteCompactionPolicy.enabled,
      frb.BridgeRemoteCompactionPolicy.disabled =>
        RemoteCompactionPolicy.disabled,
    },
    hasResponsesModels: value.hasResponsesModels,
    responseIdleTimeoutSecs: value.responseIdleTimeoutSecs?.toInt(),
  );
}

RoleSettingsView _roleSettingsFromFrb(frb.BridgeRoleSettingsDto value) {
  return RoleSettingsView(
    key: value.key,
    accountId: value.accountId,
    modelId: value.modelId,
    effort: value.effort,
  );
}

ModeModelRouteView _modeModelRouteFromFrb(
  frb.BridgeModeModelSettingsDto value,
) {
  return ModeModelRouteView(
    modeId: ThreadModeId.fromId(value.modeId),
    accountId: value.accountId,
    modelId: value.modelId,
    effort: value.effort,
  );
}

InstructionsSettingsView _instructionsSettingsFromFrb(
  frb.BridgeInstructionsSettingsDto value,
) {
  return InstructionsSettingsView(
    baseOverride: value.baseOverride,
    developer: value.developer,
    user: value.user,
    projectDocMaxBytes: value.projectDocMaxBytes.toInt(),
    projectDocFallbackFilenames: value.projectDocFallbackFilenames,
  );
}

SkillsSettingsView _skillsSettingsFromFrb(frb.BridgeSkillsSettingsDto value) {
  return SkillsSettingsView(
    enabled: value.enabled,
    autoLearn: value.autoLearn,
    systemEnabled: value.systemEnabled,
    projectDir: value.projectDir,
    externalDirs: value.externalDirs,
    disabled: value.disabled,
    autoLearnMinToolCalls: value.autoLearnMinToolCalls,
  );
}

GeneralSettingsView _generalSettingsFromFrb(
  frb.BridgeGeneralSettingsDto value,
) {
  return GeneralSettingsView(
    language: switch (value.language) {
      frb.BridgeUiLanguage.system => UiLanguage.system,
      frb.BridgeUiLanguage.zh => UiLanguage.zh,
      frb.BridgeUiLanguage.en => UiLanguage.en,
    },
    followActiveTurn: value.followActiveTurn,
    compactTimeline: value.compactTimeline,
    speechInputAccountId: value.speechInputAccountId,
    readAloudAccountId: value.readAloudAccountId,
    readAloudVoice: value.readAloudVoice,
    interactionSound: value.interactionSound,
    keepScreenAwake: value.keepScreenAwake,
    speechInputOptions: value.speechInputOptions
        .map(_speechOptionFromFrb)
        .toList(growable: false),
    readAloudOptions: value.readAloudOptions
        .map(_speechOptionFromFrb)
        .toList(growable: false),
    sidebarWidth: value.sidebarWidth ?? 336,
    pinnedThreadIds: value.pinnedThreadIds,
    pinnedProjectIds: value.pinnedProjectIds,
    chatGptPlanAcknowledgedUsers: value.chatGptPlanAcknowledgedUsers,
  );
}

SpeechOptionView _speechOptionFromFrb(frb.BridgeSpeechOptionDto value) =>
    SpeechOptionView(
      accountId: value.accountId,
      accountName: value.accountName,
    );
