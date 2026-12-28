part of 'studio_api.dart';

frb.BridgeRemoteCompactionPolicy _remoteCompactionPolicyToFrb(
  RemoteCompactionPolicy policy,
) => switch (policy) {
  RemoteCompactionPolicy.auto => frb.BridgeRemoteCompactionPolicy.auto,
  RemoteCompactionPolicy.enabled => frb.BridgeRemoteCompactionPolicy.enabled,
  RemoteCompactionPolicy.disabled => frb.BridgeRemoteCompactionPolicy.disabled,
};

AccountIdentity _accountIdentityFromFrb(
  frb_accounts.BridgeAccountIdentity identity,
) => switch (identity) {
  frb_accounts.BridgeAccountIdentity_Native(:final accountId) =>
    NativeAccountIdentity(accountId),
  frb_accounts.BridgeAccountIdentity_Acp(:final accountId) =>
    AcpAccountIdentity(accountId),
};
frb_accounts.BridgeAccountIdentity _accountIdentityToFrb(
  AccountIdentity identity,
) => switch (identity) {
  NativeAccountIdentity(:final accountId) =>
    frb_accounts.BridgeAccountIdentity.native(accountId: accountId),
  AcpAccountIdentity(:final accountId) =>
    frb_accounts.BridgeAccountIdentity.acp(accountId: accountId),
};
frb_accounts.BridgeAccountObservationTarget _accountTargetToFrb(
  AccountObservationTarget target,
) => switch (target) {
  AccountSummariesTarget() =>
    const frb_accounts.BridgeAccountObservationTarget.summaries(),
  AccountDetailTarget(:final identity) =>
    frb_accounts.BridgeAccountObservationTarget.detail(
      identity: _accountIdentityToFrb(identity),
    ),
  AccountModelsTarget(:final identity) =>
    frb_accounts.BridgeAccountObservationTarget.models(
      accountId: identity.accountId,
    ),
  AccountUsageTarget() =>
    const frb_accounts.BridgeAccountObservationTarget.usage(),
  AcpAuthTarget() =>
    const frb_accounts.BridgeAccountObservationTarget.acpAuth(),
  AcpInstallTarget() =>
    const frb_accounts.BridgeAccountObservationTarget.acpInstall(),
  AcpLocalDetectionTarget() =>
    const frb_accounts.BridgeAccountObservationTarget.acpLocalDetection(),
  ChatGptLoginTarget(:final loginId) =>
    frb_accounts.BridgeAccountObservationTarget.chatGptLogin(loginId: loginId),
};

NativeAccountDetails _nativeAccountDetailsFromFrb(
  frb.BridgeAccountSettingsDto value,
) => NativeAccountDetails(
  identity: NativeAccountIdentity(value.accountId),
  name: value.name,
  enabled: value.enabled,
  authentication: _accountAuthenticationMethodFromFrb(value.authentication),
  chatgptConnection: _chatGptConnectionFromFrb(value.chatgptConnection),
  chatgptAccount: value.chatgptAccount == null
      ? null
      : _chatGptAccountInfoFromFrb(value.chatgptAccount!),
  remoteCompactionPolicy: switch (value.remoteCompactionPolicy) {
    frb.BridgeRemoteCompactionPolicy.auto => RemoteCompactionPolicy.auto,
    frb.BridgeRemoteCompactionPolicy.enabled => RemoteCompactionPolicy.enabled,
    frb.BridgeRemoteCompactionPolicy.disabled =>
      RemoteCompactionPolicy.disabled,
  },
  hasResponsesModels: value.hasResponsesModels,
  responseIdleTimeoutSecs: value.responseIdleTimeoutSecs?.toInt(),
  protocol: value.protocol,
  templateId: value.templateId,
  baseUrl: value.baseUrl,
  hasBearerToken: value.hasBearerToken,
  credentialRequired: value.credentialRequired,
  usageQueryRevision: value.usageQueryRevision.toInt(),
  customModels: [
    for (final model in value.customModels)
      AccountModelCommand(
        modelId: model.modelId,
        displayName: model.displayName,
        wireApi: model.wireApi,
        contextWindow: model.contextWindow?.toInt(),
        maxOutputTokens: model.maxOutputTokens?.toInt(),
      ),
  ],
);
AccountModelCatalog _accountModelCatalogFromFrb(
  frb.BridgeModelCatalogAccountDto value,
) => AccountModelCatalog(
  identity: NativeAccountIdentity(value.accountId),
  models: value.effectiveModels.map(accountModelFromCatalog),
  status: _modelCatalogStatusFromFrb(value.modelCatalog),
);
AccountModelConfiguration _modelConfigurationFromFrb(
  frb.BridgeAccountSettingsDto value,
) => AccountModelConfiguration(
  modelEnabledOverrides: value.modelEnabledOverrides,
  connections: {
    for (final connection in value.modelConnectionModes)
      connection.modelId: switch (connection.connectionMode) {
        'http' => AccountConnectionMode.http,
        'web_socket' => AccountConnectionMode.webSocket,
        final mode => throw FormatException(
          'Unknown account connection: $mode',
        ),
      },
  },
  autoCompactLimits: {
    for (final compact in value.modelAutoCompactLimits)
      if (compact.overrideLimit case final limit?)
        compact.modelId: limit.toInt(),
  },
);

AccountDomainFrame _accountFrameFromFrb(
  frb_accounts.BridgeAccountDomainFrame frame,
) => switch (frame) {
  frb_accounts.BridgeAccountDomainFrame_Summaries(
    :final stamp,
    :final accounts,
    :final acpDiagnostics,
  ) =>
    AccountSummariesFrame(
      _resourceStampFromFrb(stamp),
      [
        for (final account in accounts)
          AccountSummary(
            identity: _accountIdentityFromFrb(account.identity),
            name: account.name,
            brandKey: account.brandKey,
            displayEndpoint: account.displayEndpoint,
            chatgptConnection: _chatGptConnectionFromFrb(
              account.chatgptConnection,
            ),
            chatgptAccount: account.chatgptAccount == null
                ? null
                : _chatGptAccountInfoFromFrb(account.chatgptAccount!),
            isDefault: account.isDefault,
            billingKind: account.billingKind == null
                ? null
                : _billingKindFromFrb(account.billingKind!),
            billingPolicy: account.billingPolicy == null
                ? null
                : billingPolicyFromFrb(account.billingPolicy!),
            billingPolicyOverride: account.billingPolicyOverride == null
                ? null
                : billingPolicyFromFrb(account.billingPolicyOverride!),
            credentialReady: account.credentialReady,
            usageQueryRevision: account.usageQueryRevision?.toInt(),
            nativeEnabled: account.nativeEnabled,
            acpEnabled: account.acpEnabled,
            acpConnectionRevision: account.acpConnectionRevision?.toInt(),
            acpTemplate: account.acpTemplate == null
                ? null
                : _acpProviderFromFrb(account.acpTemplate!),
            capabilities: AccountCapabilities(
              setDefault: account.capabilities.setDefault,
              edit: account.capabilities.edit,
              remove: account.capabilities.remove,
              queryUsage: account.capabilities.queryUsage,
              syncModels: account.capabilities.syncModels,
              editModels: account.capabilities.editModels,
              acpAuth: account.capabilities.acpAuth,
            ),
          ),
      ],
      acpDiagnostics: [
        for (final diagnostic in acpDiagnostics)
          AcpDefinitionDiagnosticView(
            fileName: diagnostic.fileName,
            message: diagnostic.message,
          ),
      ],
    ),
  frb_accounts.BridgeAccountDomainFrame_Detail(
    :final stamp,
    :final identity,
    :final account,
  ) =>
    AccountDetailFrame(
      _resourceStampFromFrb(stamp),
      _accountIdentityFromFrb(identity),
      switch (account) {
        null => null,
        frb_accounts.BridgeAccountDetail_Native(:final field0) =>
          _nativeAccountDetailsFromFrb(field0),
        frb_accounts.BridgeAccountDetail_Acp(:final field0) =>
          AcpAccountDetails(_acpAccountFromFrb(field0)),
      },
      modelConfiguration: account is frb_accounts.BridgeAccountDetail_Native
          ? _modelConfigurationFromFrb(account.field0)
          : null,
    ),
  frb_accounts.BridgeAccountDomainFrame_Models(
    :final stamp,
    :final accountId,
    :final catalog,
  ) =>
    AccountModelsFrame(
      _resourceStampFromFrb(stamp),
      NativeAccountIdentity(accountId),
      catalog == null ? null : _accountModelCatalogFromFrb(catalog),
    ),
  frb_accounts.BridgeAccountDomainFrame_Usage(:final stamp, :final accounts) =>
    AccountUsageFrame(
      _resourceStampFromFrb(stamp),
      accounts.map(_usageObservationFromFrb),
    ),
  frb_accounts.BridgeAccountDomainFrame_AcpAuth(
    :final stamp,
    :final snapshot,
  ) =>
    AcpAuthFrame(
      _resourceStampFromFrb(stamp),
      _acpAuthSnapshotFromFrb(snapshot),
    ),
  frb_accounts.BridgeAccountDomainFrame_AcpInstall(
    :final stamp,
    :final snapshot,
  ) =>
    AcpInstallFrame(
      _resourceStampFromFrb(stamp),
      _acpInstallSnapshotFromFrb(snapshot),
    ),
  frb_accounts.BridgeAccountDomainFrame_AcpLocalDetection(
    :final stamp,
    :final snapshot,
  ) =>
    AcpLocalDetectionFrame(
      _resourceStampFromFrb(stamp),
      _acpLocalDetectionSnapshotFromFrb(snapshot),
    ),
  frb_accounts.BridgeAccountDomainFrame_ChatGptLogin(
    :final stamp,
    :final snapshot,
  ) =>
    ChatGptLoginFrame(
      _resourceStampFromFrb(stamp),
      _chatGptLoginSnapshotFromFrb(snapshot),
    ),
};

AccountAuthenticationMethod _accountAuthenticationMethodFromFrb(
  frb_chatgpt.BridgeAccountAuthenticationMethod value,
) => switch (value) {
  frb_chatgpt.BridgeAccountAuthenticationMethod.apiKey =>
    AccountAuthenticationMethod.apiKey,
  frb_chatgpt.BridgeAccountAuthenticationMethod.chatGpt =>
    AccountAuthenticationMethod.chatGpt,
};

frb_chatgpt.BridgeAccountAuthenticationIntent _accountAuthenticationIntentToFrb(
  AccountAuthenticationIntent value,
) => switch (value) {
  KeepAccountAuthentication() =>
    const frb_chatgpt.BridgeAccountAuthenticationIntent.keep(),
  SelectApiKeyAuthentication() =>
    const frb_chatgpt.BridgeAccountAuthenticationIntent.apiKey(),
  SelectChatGptAuthentication(:final loginId, :final editorId) =>
    frb_chatgpt.BridgeAccountAuthenticationIntent.chatGpt(
      loginId: loginId,
      editorId: editorId,
    ),
};

ChatGptConnectionState? _chatGptConnectionFromFrb(
  frb_chatgpt.BridgeChatGptConnectionState? value,
) => switch (value) {
  frb_chatgpt.BridgeChatGptConnectionState.unregistered =>
    ChatGptConnectionState.unregistered,
  frb_chatgpt.BridgeChatGptConnectionState.pendingVerification =>
    ChatGptConnectionState.pendingVerification,
  frb_chatgpt.BridgeChatGptConnectionState.connectedWithoutSubscription =>
    ChatGptConnectionState.connectedWithoutSubscription,
  frb_chatgpt.BridgeChatGptConnectionState.connectedWithSubscription =>
    ChatGptConnectionState.connectedWithSubscription,
  frb_chatgpt.BridgeChatGptConnectionState.reauthorizationRequired =>
    ChatGptConnectionState.reauthorizationRequired,
  frb_chatgpt.BridgeChatGptConnectionState.signedOut =>
    ChatGptConnectionState.signedOut,
  frb_chatgpt.BridgeChatGptConnectionState.needsMigration =>
    ChatGptConnectionState.needsMigration,
  null => null,
};

ChatGptAccountInfo _chatGptAccountInfoFromFrb(
  frb_chatgpt.BridgeChatGptAccountInfo value,
) => ChatGptAccountInfo(
  issuer: value.issuer,
  subject: value.subject,
  issuedClientId: value.issuedClientId,
  email: value.email,
  grantedScopes: List.unmodifiable(value.grantedScopes),
);

ChatGptLoginSnapshot _chatGptLoginSnapshotFromFrb(
  frb_chatgpt.BridgeChatGptLoginSnapshot value,
) => ChatGptLoginSnapshot(
  loginId: value.loginId,
  editorId: value.editorId,
  accountId: value.accountId,
  revision: value.revision.toInt(),
  phase: switch (value.phase) {
    frb_chatgpt.BridgeChatGptLoginPhase.preparing =>
      ChatGptLoginPhase.preparing,
    frb_chatgpt.BridgeChatGptLoginPhase.awaitingBrowser =>
      ChatGptLoginPhase.awaitingBrowser,
    frb_chatgpt.BridgeChatGptLoginPhase.exchangingCode =>
      ChatGptLoginPhase.exchangingCode,
    frb_chatgpt.BridgeChatGptLoginPhase.succeeded =>
      ChatGptLoginPhase.succeeded,
    frb_chatgpt.BridgeChatGptLoginPhase.cancelled =>
      ChatGptLoginPhase.cancelled,
    frb_chatgpt.BridgeChatGptLoginPhase.failed => ChatGptLoginPhase.failed,
  },
  pendingIssuedClientId: value.pendingIssuedClientId,
  expiresAt: value.expiresAt?.toInt(),
  account: value.account == null
      ? null
      : _chatGptAccountInfoFromFrb(value.account!),
  failure: value.failure == null
      ? null
      : ChatGptLoginFailure(
          code: switch (value.failure!.code) {
            frb_chatgpt.BridgeChatGptLoginFailureCode.network =>
              ChatGptLoginFailureCode.network,
            frb_chatgpt.BridgeChatGptLoginFailureCode.authorizationDenied =>
              ChatGptLoginFailureCode.authorizationDenied,
            frb_chatgpt.BridgeChatGptLoginFailureCode.invalidCallback =>
              ChatGptLoginFailureCode.invalidCallback,
            frb_chatgpt.BridgeChatGptLoginFailureCode.invalidIdentity =>
              ChatGptLoginFailureCode.invalidIdentity,
            frb_chatgpt.BridgeChatGptLoginFailureCode.invalidClient =>
              ChatGptLoginFailureCode.invalidClient,
            frb_chatgpt.BridgeChatGptLoginFailureCode.browserUnavailable =>
              ChatGptLoginFailureCode.browserUnavailable,
            frb_chatgpt.BridgeChatGptLoginFailureCode.expired =>
              ChatGptLoginFailureCode.expired,
            frb_chatgpt.BridgeChatGptLoginFailureCode.storage =>
              ChatGptLoginFailureCode.storage,
            frb_chatgpt.BridgeChatGptLoginFailureCode.taskFailed =>
              ChatGptLoginFailureCode.taskFailed,
          },
          retryable: value.failure!.retryable,
        ),
);

ChatGptLoginCommandReply _chatGptLoginCommandReplyFromFrb(
  frb_chatgpt.BridgeChatGptLoginCommandReply value,
) => ChatGptLoginCommandReply(
  stamp: _resourceStampFromFrb(value.stamp),
  snapshot: _chatGptLoginSnapshotFromFrb(value.snapshot),
);

AccountUsageObservation _usageObservationFromFrb(
  frb_accounts.BridgeAccountUsageObservation value,
) => AccountUsageObservation(
  identity: NativeAccountIdentity(value.accountId),
  queryRevision: value.queryRevision.toInt(),
  revision: value.revision.toInt(),
  phase: switch (value.phase) {
    frb_accounts.BridgeAccountUsagePhase.unchecked =>
      AccountUsagePhase.unchecked,
    frb_accounts.BridgeAccountUsagePhase.querying => AccountUsagePhase.querying,
    frb_accounts.BridgeAccountUsagePhase.succeeded =>
      AccountUsagePhase.succeeded,
    frb_accounts.BridgeAccountUsagePhase.unsupported =>
      AccountUsagePhase.unsupported,
    frb_accounts.BridgeAccountUsagePhase.missingCredential =>
      AccountUsagePhase.missingCredential,
    frb_accounts.BridgeAccountUsagePhase.failed => AccountUsagePhase.failed,
  },
  operationId: value.operationId,
  checkedAt: value.checkedAt?.toInt(),
  failure: value.failure == null
      ? null
      : AccountUsageFailure(
          code: switch (value.failure!.code) {
            frb_accounts.BridgeAccountUsageFailureCode.configuration =>
              AccountUsageFailureCode.configuration,
            frb_accounts.BridgeAccountUsageFailureCode.query =>
              AccountUsageFailureCode.query,
            frb_accounts.BridgeAccountUsageFailureCode.cancelled =>
              AccountUsageFailureCode.cancelled,
            frb_accounts.BridgeAccountUsageFailureCode.taskFailed =>
              AccountUsageFailureCode.taskFailed,
          },
          retryable: value.failure!.retryable,
        ),
  lastGood: value.lastGood == null
      ? null
      : AccountUsageSuccess(
          checkedAt: value.lastGood!.checkedAt.toInt(),
          value: _usageValueFromFrb(value.lastGood!.value),
        ),
  quotaRestrictions: _quotaRestrictionsFromFrb(value.quotaRestrictions),
);

List<AccountQuotaRestriction> _quotaRestrictionsFromFrb(
  List<frb.BridgeAccountQuotaRestriction> values,
) => values.isEmpty
    ? const []
    : List.unmodifiable([
        for (final item in values)
          AccountQuotaRestriction(
            reason: switch (item.reason) {
              frb.BridgeAccountQuotaRestrictionReason.exhausted =>
                AccountQuotaRestrictionReason.exhausted,
              frb.BridgeAccountQuotaRestrictionReason.expired =>
                AccountQuotaRestrictionReason.expired,
              frb.BridgeAccountQuotaRestrictionReason.insufficientBalance =>
                AccountQuotaRestrictionReason.insufficientBalance,
            },
            modelId: item.modelId,
            nextCheckAt: item.nextCheckAt?.toInt(),
            pendingVerification: item.pendingVerification,
          ),
      ]);
AccountUsageValue _usageValueFromFrb(
  frb_accounts.BridgeAccountUsageValue value,
) => switch (value) {
  frb_accounts.BridgeAccountUsageValue_Balance(
    :final available,
    :final balances,
  ) =>
    AccountBalance(
      available: available,
      balances: [
        for (final balance in balances)
          AccountMoneyBalance(
            currency: balance.currency,
            total: balance.total,
            granted: balance.granted,
            toppedUp: balance.toppedUp,
          ),
      ],
    ),
  frb_accounts.BridgeAccountUsageValue_Subscription(
    :final level,
    :final quotas,
  ) =>
    AccountSubscription(
      level: level,
      quotas: [
        for (final quota in quotas)
          AccountQuota(
            window: switch (quota.window) {
              frb_accounts.BridgeAccountQuotaWindow_FiveHour() =>
                const AccountQuotaWindow(AccountQuotaWindowKind.fiveHour),
              frb_accounts.BridgeAccountQuotaWindow_Weekly() =>
                const AccountQuotaWindow(AccountQuotaWindowKind.weekly),
              frb_accounts.BridgeAccountQuotaWindow_McpMonthly() =>
                const AccountQuotaWindow(AccountQuotaWindowKind.mcpMonthly),
              frb_accounts.BridgeAccountQuotaWindow_Other(:final field0) =>
                AccountQuotaWindow(AccountQuotaWindowKind.other, name: field0),
            },
            percentage: quota.percentage,
            used: quota.used,
            total: quota.total,
            remaining: quota.remaining,
            resetAt: quota.resetAt?.toInt(),
            details: [
              for (final detail in quota.details)
                AccountQuotaDetail(
                  name: detail.name,
                  used: detail.used,
                  total: detail.total,
                  percentage: detail.percentage,
                ),
            ],
          ),
      ],
    ),
};

AccountCatalogView accountCatalogFromFrb(
  frb.BridgeAccountCatalogSnapshot snapshot,
) {
  return AccountCatalogView(
    schemaVersion: snapshot.schemaVersion,
    revision: snapshot.revision,
    templates: [
      for (final template in snapshot.templates)
        AccountTemplateView(
          id: template.id,
          displayName: template.displayName,
          description: template.description ?? '',
          baseUrl: template.baseUrl,
          credentialLabel: template.credentialLabel,
          credentialEnv: template.credentialEnv ?? '',
          modelCatalogId: template.modelCatalogId,
          protocol: template.protocol,
          suggestedModelId: template.suggestedModelId,
          defaultBillingPolicy: billingPolicyFromFrb(
            template.defaultBillingPolicy,
          ),
          supportsModelDiscovery: template.supportsModelDiscovery,
          supportsUsageQuery: template.supportsUsageQuery,
          hostedWebSearch:
              template.serviceCapabilities.webSearch.hostedResponses,
          hostedWebSearchDialect:
              template.serviceCapabilities.webSearch.hostedDialect,
          standaloneWebSearch:
              template.serviceCapabilities.webSearch.standalone ?? '',
          promptCacheDialect: template.serviceCapabilities.promptCacheDialect,
          responsesProgrammaticToolCalling:
              template.serviceCapabilities.responsesProgrammaticToolCalling,
          iconKey: template.iconKey,
        ),
    ],
    modelCatalogs: {
      for (final catalog in snapshot.modelCatalogs)
        catalog.id: [
          for (final model in catalog.models) accountModelFromCatalog(model),
        ],
    },
  );
}

AccountModelView accountModelFromCatalog(frb.BridgeModelDescriptor model) {
  final capabilities = <String>[
    if (model.capabilities.streaming) 'streaming',
    if (model.capabilities.temperature) 'temperature',
    if (model.capabilities.reasoning) 'reasoning',
    if (model.capabilities.webSearch) 'web search',
    if (model.capabilities.functionCalling) 'tools',
    if (model.capabilities.parallelToolCalls) 'parallel tools',
    if (model.capabilities.customTools) 'custom tools',
    if (model.capabilities.freeformTools) 'freeform tools',
    if (model.capabilities.instructionSnapshotOverrides) '历史指令更新',
  ];
  final reasoning = model.reasoning;
  final serviceTiers = model.serviceTiers;
  return AccountModelView(
    modelId: model.modelId,
    serviceTiers: serviceTiers == null
        ? null
        : ModelServiceTierParameterView(
            defaultCandidate: serviceTiers.defaultCandidate,
            candidates: [
              for (final candidate in serviceTiers.candidates)
                ModelServiceTierView(
                  id: candidate.id,
                  displayName: candidate.displayName,
                ),
            ],
          ),
    enabled: model.enabled,
    typeSupport: [
      for (final support in model.typeSupport)
        ModelTypeSupportView(
          modelType: switch (support.modelType) {
            frb.BridgeModelType.text => ModelType.text,
          },
          exclusions: [
            for (final reason in support.exclusions)
              switch (reason) {
                frb.BridgeModelTypeExclusion.textInputUnsupported =>
                  ModelTypeExclusion.textInputUnsupported,
                frb.BridgeModelTypeExclusion.textOutputUnsupported =>
                  ModelTypeExclusion.textOutputUnsupported,
                frb.BridgeModelTypeExclusion.contextParametersInvalid =>
                  ModelTypeExclusion.contextParametersInvalid,
              },
          ],
        ),
    ],
    displayName: model.displayName,
    description: model.description ?? '',
    contextWindow: model.contextWindow?.toInt(),
    maxContextWindow: model.maxContextWindow?.toInt(),
    context: ModelContextView(
      unavailable: switch (model.context.unavailable) {
        null => null,
        frb.BridgeModelContextUnavailable.invalidParameters =>
          ModelContextUnavailable.invalidParameters,
      },
      contextWindow: model.context.contextWindow?.toInt(),
      autoCompactLimit: model.context.autoCompactLimit?.toInt(),
      adjustment: model.context.adjustment == null
          ? null
          : ModelContextAdjustment.safetyLimit,
    ),
    maxOutputTokens: model.maxOutputTokens?.toInt(),
    inputCapabilities: model.capabilities.input
        .map(_modelInputCapabilityFromFrb)
        .toList(),
    outputModalities: [
      for (final modality in model.capabilities.output)
        _modelModalityFromFrb(modality),
    ],
    capabilities: capabilities,
    reasoningEfforts: reasoning?.candidates ?? const [],
    reasoningLabel: reasoning?.label ?? '',
    defaultReasoningEffort: reasoning?.defaultCandidate ?? '',
    standardPricing: List.unmodifiable(
      model.standardPricing.map(_modelPricingFromFrb),
    ),
    accountPricing: model.accountPricing == null
        ? null
        : _modelPricingFromFrb(model.accountPricing!),
    billingPolicy: billingPolicyFromFrb(model.billingPolicy),
    billingPolicyExplicit: model.billingPolicyExplicit,
    wireApi: model.transport.protocol,
    supportedConnectionModes: [
      for (final mode in model.transport.connectionModes) mode.id,
    ],
    defaultConnectionMode: model.transport.defaultConnectionMode,
    connectionMode: model.transport.defaultConnectionMode,
    origin: switch (model.origin) {
      frb.BridgeModelOrigin.bundled => ModelOrigin.bundled,
      frb.BridgeModelOrigin.online => ModelOrigin.online,
      frb.BridgeModelOrigin.manual => ModelOrigin.manual,
    },
  );
}

ModelModalityView _modelModalityFromFrb(frb.BridgeModelModality modality) {
  return switch (modality) {
    frb.BridgeModelModality.text => ModelModalityView.text,
    frb.BridgeModelModality.image => ModelModalityView.image,
    frb.BridgeModelModality.audio => ModelModalityView.audio,
    frb.BridgeModelModality.video => ModelModalityView.video,
    frb.BridgeModelModality.file => ModelModalityView.file,
  };
}

ModelInputCapabilityView _modelInputCapabilityFromFrb(
  frb.BridgeModelInputCapability capability,
) => ModelInputCapabilityView(
  modality: _modelModalityFromFrb(capability.modality),
  sources: [
    for (final source in capability.sources)
      switch (source) {
        frb.BridgeModelInputSource.local => ModelInputSourceView.local,
        frb.BridgeModelInputSource.remoteUrl => ModelInputSourceView.remoteUrl,
      },
  ],
  maxCount: capability.maxCount,
  maxBytes: capability.maxBytes?.toInt(),
  maxTotalBytes: capability.maxTotalBytes?.toInt(),
  maxWidth: capability.maxWidth,
  maxHeight: capability.maxHeight,
  mediaTypes: capability.mediaTypes,
);

ModelPricingView _modelPricingFromFrb(frb.BridgeModelPricing pricing) =>
    ModelPricingView(
      currency: pricing.currency,
      source: pricing.source,
      verifiedAt: pricing.verifiedAt.toInt(),
      sourceVersion: pricing.sourceVersion,
      effectiveFrom: pricing.effectiveFrom?.toInt(),
      effectiveUntil: pricing.effectiveUntil?.toInt(),
      tiers: List.unmodifiable([
        for (final tier in pricing.tiers)
          ModelPriceTierView(
            label: tier.label,
            serviceTier: tier.serviceTier,
            inputPerMtok: tier.inputPerMtok,
            outputPerMtok: tier.outputPerMtok,
            cacheReadPerMtok: tier.cacheReadPerMtok,
            cacheWritePerMtok: tier.cacheWritePerMtok,
          ),
      ]),
    );
