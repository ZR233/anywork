part of 'studio_demo_api.dart';

/// Demo/preview 使用的 ACP 目录：官方 server 契约与安装说明由真实 catalog 拥有，
/// 这里只是 demo 的 typed 替身，不参与生产判定。
const demoAcpAccountCatalogFixture = AcpAccountCatalogView(
  templates: [
    AcpAccountTemplateView(
      provider: AcpProviderView.antigravity,
      displayName: 'Antigravity',
      description: '通过官方 ACP server 连接 Antigravity，并使用其自身登录凭据。',
      iconKey: 'antigravity',
      // 产品支持的受管大版本范围由后端模板给出；demo 只镜像这一权威值。
      supportedVersion: '1.x',
      installUrl: 'https://antigravity.google/docs/ide/extensions',
      termsUrl: 'https://antigravity.google/terms',
      // demo 预览固定声明一个可用目标；真实目标只由后端按宿主平台给出。
      automaticInstall: AcpInstallAvailableView(target: 'linux-x86_64'),
    ),
  ],
);

/// Demo 的认证观察替身。
///
/// 它只模拟后端发布的 canonical 事实（未检查 → 需要登录 → 认证通过/取消），
/// 不模拟真实进程，也不参与生产路径；原生回归由官方 integration_test 覆盖。
class DemoAcpAuth {
  final Map<String, AcpAuthAccountView> _accounts = {};
  final Set<String> _verifiedConnectionKeys = {};
  final Map<String, String> _pendingUsage = {};
  int _revision = 0;

  static const methods = [
    AcpAuthMethodView(
      id: 'browser',
      name: 'Sign in with browser',
      description: '官方登录窗口完成授权',
      kind: AcpAuthMethodKindView.agent,
    ),
    AcpAuthMethodView(
      id: 'terminal',
      name: 'Terminal sign-in',
      description: '需要终端交互，本阶段不支持',
      kind: AcpAuthMethodKindView.terminal,
    ),
  ];

  static const server = AcpServerInfoView(
    name: 'antigravity',
    title: 'Antigravity',
    version: '0.0.0-demo',
  );

  AcpAuthSnapshotView get snapshot => AcpAuthSnapshotView(
    revision: _revision,
    updatedAt: DateTime.now().millisecondsSinceEpoch ~/ 1000,
    accounts: _accounts.values.toList(growable: false),
  );

  AcpAuthStateView stateOf(String accountId) =>
      _accounts[accountId]?.state ?? const AcpUncheckedState();

  /// 保存后登记连接身份；连接身份变化让旧观察失效。
  void retain(AcpAccountSettingsView account) {
    final existing = _accounts[account.accountId];
    if (existing != null &&
        existing.connectionRevision == account.connectionRevision) {
      return;
    }
    _accounts[account.accountId] = AcpAuthAccountView(
      connection: const AcpConnectionStoppedState(),
      accountId: account.accountId,
      connectionRevision: account.connectionRevision,
      state: const AcpUncheckedState(),
    );
    _revision += 1;
  }

  void forget(String accountId) {
    _pendingUsage.remove(accountId);
    if (_accounts.remove(accountId) == null) return;
    _revision += 1;
  }

  String _connectionKey(AcpAccountSettingsView account) =>
      '${account.accountId}:${account.connectionRevision}';

  AcpAuthSnapshotView check(
    AcpAccountSettingsView account,
    String operationId,
  ) => _check(account, operationId, const AcpCheckActionView());

  AcpAuthSnapshotView restart(
    AcpAccountSettingsView account,
    String operationId,
  ) {
    if (_accounts[account.accountId]?.activeOperation != null) {
      throw const StudioFailure(
        code: StudioFailureCode.busy,
        message: 'The ACP connection is in use',
        retryable: true,
        correlationId: 'demo-acp-restart',
      );
    }
    const action = AcpRestartActionView();
    return account.template != null && account.enabled
        ? queryUsage(account, operationId, action: action)
        : _check(account, operationId, action);
  }

  AcpAuthSnapshotView authenticate(
    AcpAccountSettingsView account,
    String methodId,
    String targetOperationId,
  ) {
    if (stateOf(account.accountId) is! AcpRequiredState ||
        stateOf(account.accountId).operationId != targetOperationId) {
      throw StateError('ACP login flow is no longer current');
    }
    final method = methods.where((item) => item.id == methodId).firstOrNull;
    if (method == null || !method.isAgent) {
      throw StudioFailure(
        code: StudioFailureCode.invalidArgument,
        message: 'Unsupported ACP authentication method: $methodId',
        retryable: false,
        correlationId: 'demo-acp-auth',
      );
    }
    _verifiedConnectionKeys.add(_connectionKey(account));
    _set(
      account,
      AcpVerifiedState(
        checkedAt: DateTime.now().millisecondsSinceEpoch ~/ 1000,
        server: server,
      ),
    );
    if (_pendingUsage.remove(account.accountId) == targetOperationId) {
      return queryUsage(account, targetOperationId);
    }
    return snapshot;
  }

  AcpAuthSnapshotView queryUsage(
    AcpAccountSettingsView account,
    String operationId, {
    AcpAuthActionView action = const AcpQueryUsageActionView(),
  }) {
    _check(account, operationId, action);
    if (stateOf(account.accountId) is! AcpVerifiedState) {
      _pendingUsage[account.accountId] = operationId;
      return snapshot;
    }
    final current = _accounts[account.accountId]!;
    _accounts[account.accountId] = AcpAuthAccountView(
      connection: account.enabled && current.state is AcpVerifiedState
          ? const AcpConnectionReadyState()
          : const AcpConnectionStoppedState(),
      accountId: current.accountId,
      connectionRevision: current.connectionRevision,
      state: current.state,
      usage: AcpUsageObservationView(
        checkedAt: DateTime.now().millisecondsSinceEpoch ~/ 1000,
        state: const AcpUsageReadyView(
          groups: [
            AcpQuotaGroupView(
              name: 'Gemini Models',
              limits: [
                AcpQuotaLimitView(
                  label: 'Weekly Limit Remaining',
                  remaining: AcpQuotaPercentageView(72),
                ),
              ],
            ),
            AcpQuotaGroupView(
              name: 'Claude and GPT models',
              limits: [
                AcpQuotaLimitView(
                  label: '5-Hour Limit Remaining',
                  remaining: AcpQuotaPercentageView(45),
                ),
              ],
            ),
          ],
        ),
      ),
    );
    _revision += 1;
    return snapshot;
  }

  AcpAuthSnapshotView _check(
    AcpAccountSettingsView account,
    String operationId,
    AcpAuthActionView action,
  ) {
    if (_verifiedConnectionKeys.contains(_connectionKey(account))) {
      _set(
        account,
        AcpVerifiedState(
          checkedAt: DateTime.now().millisecondsSinceEpoch ~/ 1000,
          server: server,
        ),
      );
      return snapshot;
    }
    _set(
      account,
      AcpRequiredState(
        operationId: operationId,
        server: server,
        methods: methods,
      ),
      activeOperation: _activeOperation(account, operationId, action),
    );
    return snapshot;
  }

  AcpAuthSnapshotView cancel(AcpAccountSettingsView account, String target) {
    if (stateOf(account.accountId).operationId != target) {
      throw StudioFailure(
        code: StudioFailureCode.staleRevision,
        message: 'ACP operation is no longer current: $target',
        retryable: false,
        correlationId: 'demo-acp-auth',
      );
    }
    _pendingUsage.remove(account.accountId);
    _set(account, const AcpCancelledState());
    return snapshot;
  }

  AcpAuthActiveOperationView _activeOperation(
    AcpAccountSettingsView account,
    String operationId,
    AcpAuthActionView action,
  ) => AcpAuthActiveOperationView(
    operationId: operationId,
    connectionRevision: account.connectionRevision,
    action: action,
  );

  void _set(
    AcpAccountSettingsView account,
    AcpAuthStateView state, {
    AcpAuthActiveOperationView? activeOperation,
  }) {
    _accounts[account.accountId] = AcpAuthAccountView(
      connection: account.enabled && state is AcpVerifiedState
          ? const AcpConnectionReadyState()
          : (account.enabled && (activeOperation != null || state.isBusy)
                ? const AcpConnectionStartingState()
                : const AcpConnectionStoppedState()),
      accountId: account.accountId,
      connectionRevision: account.connectionRevision,
      // demo 不合成真实阶段：检查/登录直接收敛到需要登录或认证通过，
      // Authenticating/Verifying 由官方 integration_test 与真实供应商验收覆盖。
      state: state,
      usage: _accounts[account.accountId]?.usage,
      // demo 同样只投影"当前槽位上的操作"：busy 态携带受理动作，终态为空。
      activeOperation: activeOperation,
    );
    _revision += 1;
  }
}

const demoAccountCatalogFixture = AccountCatalogView(
  schemaVersion: 19,
  revision: 'demo-synthetic-catalog-v19',
  templates: [
    AccountTemplateView(
      id: 'future-account',
      displayName: 'Future Account',
      description: 'Injected demo account catalog fixture',
      baseUrl: 'https://future.example/v1',
      credentialLabel: 'Access Key',
      credentialEnv: 'FUTURE_PROVIDER_KEY',
      modelCatalogId: 'future-catalog',
      protocol: 'open_ai_compatible',
      suggestedModelId: 'future-model',
      defaultBillingPolicy: BillingPolicy.unknown(),
      supportsModelDiscovery: false,
      supportsUsageQuery: false,
      hostedWebSearch: true,
      hostedWebSearchDialect: 'open_ai_responses',
      standaloneWebSearch: 'future_search_dialect',
      promptCacheDialect: 'implicit_prefix',
      responsesProgrammaticToolCalling: false,
    ),
    AccountTemplateView(
      id: 'openai-compatible',
      displayName: 'OpenAI API 兼容',
      description: 'Custom compatible API',
      baseUrl: 'http://localhost:11434/v1',
      credentialLabel: 'API Key (optional)',
      credentialEnv: '',
      modelCatalogId: 'openai-compatible',
      protocol: 'open_ai_compatible',
      suggestedModelId: '',
      defaultBillingPolicy: BillingPolicy.unknown(),
      supportsModelDiscovery: false,
      supportsUsageQuery: false,
    ),
  ],
  modelCatalogs: {
    'openai-compatible': [],
    'future-catalog': [
      AccountModelView(
        typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
        modelId: 'future-model',
        displayName: 'Future Model',
        reasoningEfforts: ['eco', 'balanced', 'max'],
        defaultReasoningEffort: 'balanced',
        inputCapabilities: [
          ModelInputCapabilityView(
            modality: ModelModalityView.text,
            sources: [
              ModelInputSourceView.local,
              ModelInputSourceView.remoteUrl,
            ],
          ),
          ModelInputCapabilityView(
            modality: ModelModalityView.image,
            sources: [
              ModelInputSourceView.local,
              ModelInputSourceView.remoteUrl,
            ],
          ),
        ],
        contextWindow: 500000,
        maxOutputTokens: 64000,
        wireApi: 'chat_completions',
        supportedConnectionModes: ['http'],
        defaultConnectionMode: 'http',
        connectionMode: 'http',
        origin: ModelOrigin.bundled,
      ),
      AccountModelView(
        typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
        modelId: 'future-text',
        displayName: 'Future Text',
        reasoningEfforts: ['eco', 'balanced'],
        defaultReasoningEffort: 'balanced',
        inputCapabilities: [
          ModelInputCapabilityView(
            modality: ModelModalityView.text,
            sources: [ModelInputSourceView.local],
          ),
        ],
        contextWindow: 256000,
        maxOutputTokens: 32000,
        wireApi: 'chat_completions',
        supportedConnectionModes: ['http'],
        defaultConnectionMode: 'http',
        connectionMode: 'http',
        origin: ModelOrigin.bundled,
      ),
      AccountModelView(
        typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
        modelId: 'future-vision',
        displayName: 'Future Vision',
        reasoningEfforts: ['balanced', 'max'],
        defaultReasoningEffort: 'max',
        inputCapabilities: [
          ModelInputCapabilityView(
            modality: ModelModalityView.text,
            sources: [
              ModelInputSourceView.local,
              ModelInputSourceView.remoteUrl,
            ],
          ),
          ModelInputCapabilityView(
            modality: ModelModalityView.image,
            sources: [ModelInputSourceView.local],
          ),
        ],
        contextWindow: 1000000,
        maxOutputTokens: 128000,
        wireApi: 'chat_completions',
        supportedConnectionModes: ['http'],
        defaultConnectionMode: 'http',
        connectionMode: 'http',
        origin: ModelOrigin.bundled,
      ),
    ],
  },
);

AccountModelView _demoManualModel(AccountModelCommand model) =>
    AccountModelView(
      typeSupport: const [ModelTypeSupportView(modelType: ModelType.text)],
      modelId: model.modelId,
      displayName: model.displayName,
      reasoningEfforts: const [],
      contextWindow: model.contextWindow,
      maxOutputTokens: model.maxOutputTokens,
      wireApi: model.wireApi,
      origin: ModelOrigin.manual,
    );

int? _demoAutoCompactOverride(ModelContextView automatic, int? limit) {
  if (limit != null && limit <= 0) {
    throw ArgumentError.value(limit, 'limit', 'must be positive');
  }
  return limit == automatic.autoCompactLimit ? null : limit;
}

/// Project only the fixture's declaration and explicit override. The default
/// context comes from the fixture, including when a command clears the override.
AccountModelView _demoModelWithAutoCompact(
  AccountModelView model,
  ModelContextView automatic,
  int? override,
) => model.copyWith(
  context: override == null
      ? automatic
      : ModelContextView(
          unavailable: automatic.unavailable,
          contextWindow: automatic.contextWindow ?? model.contextWindow,
          autoCompactLimit: override,
        ),
);

List<AccountSettingsView> _accountsFromCreateCommands(
  List<CreateAccountCommand> commands, {
  required AccountCatalogView catalog,
}) {
  return commands.map((account) {
    final customModels = account.customModels
        .map(_demoManualModel)
        .where((model) => model.modelId.isNotEmpty)
        .toList();
    final template = catalog.template(account.templateId ?? '');
    if (account.templateId != null && template == null) {
      throw ArgumentError.value(
        account.templateId,
        'templateId',
        'Unknown account template',
      );
    }
    final connectionModes = {
      for (final model in account.modelConnectionModes)
        model.modelId: model.connectionMode,
    };
    AccountModelView withCurrentConnection(AccountModelView model) =>
        model.copyWith(
          connectionMode:
              connectionModes[model.modelId] ?? model.defaultConnectionMode,
        );
    final billingOverride = account.initialBillingPolicy;
    final catalogModels = template == null
        ? const <AccountModelView>[]
        : catalog.modelsFor(template.modelCatalogId);
    final observedModels = catalogModels.map(withCurrentConnection).toList();
    final declaredModels = [
      ...observedModels,
      ...customModels.map(withCurrentConnection),
    ];
    final autoCompactOverrides = {
      for (final limit in account.modelAutoCompactLimits)
        limit.modelId: limit.limit,
    };
    final autoCompactLimits = {
      for (final model in declaredModels)
        if (_demoAutoCompactOverride(
              model.context,
              autoCompactOverrides[model.modelId],
            )
            case final limit?)
          model.modelId: AccountModelAutoCompactView(
            modelId: model.modelId,
            overrideLimit: limit,
          ),
    };
    final models = [
      for (final model in declaredModels)
        if (autoCompactLimits[model.modelId]?.overrideLimit case final limit?)
          _demoModelWithAutoCompact(model, model.context, limit)
        else
          model,
    ];
    final hasToken = switch (account.secret.action) {
      AccountSecretAction.preserve => false,
      AccountSecretAction.replace =>
        account.secret.value?.trim().isNotEmpty == true,
      AccountSecretAction.clear => false,
    };
    return AccountSettingsView(
      id: account.identity.accountId,
      templateId: account.templateId,
      protocol: account.protocol,
      name: account.name,
      subtitle: template?.description ?? '',
      baseUrl: account.baseUrl,
      bearerToken: '',
      hasBearerToken: hasToken,
      remoteCompactionPolicy: account.remoteCompactionPolicy,
      hasResponsesModels: models.any((model) => model.wireApi == 'responses'),
      credentialRequired: template?.credentialEnv.isNotEmpty ?? true,
      modelCatalog: ModelCatalogStatusView(
        supported: template?.supportsModelDiscovery ?? true,
      ),
      defaultModelId:
          models.any((model) => model.modelId == template?.suggestedModelId)
          ? template!.suggestedModelId
          : models.firstOrNull?.modelId ?? '',
      models: models,
      autoCompactLimits: autoCompactLimits,
      status: hasToken || template?.credentialEnv.isEmpty == true
          ? 'ready'
          : 'missingCredential',
      usageLabel: '${models.length} models',
      modelCount: '${models.length}',
      updatedAt: 'Preview',
      catalogId: template?.modelCatalogId ?? '',
      credentialLabel: template?.credentialLabel ?? 'API Key',
      credentialEnv: template?.credentialEnv ?? '',
      // Synthetic Demo templates supply no native canonical billing classification.
      // Automatic is Unknown, never a memo of the current effective override.
      billingPolicy: billingOverride ?? const BillingPolicy.unknown(),
      billingPolicyOverride: billingOverride,
      capabilitySource: 'template_defaults',
      hostedWebSearch: template?.hostedWebSearch ?? false,
      hostedWebSearchDialect:
          template?.hostedWebSearchDialect ?? 'open_ai_responses',
      standaloneWebSearch: template?.standaloneWebSearch ?? '',
      promptCacheDialect: template?.promptCacheDialect ?? 'none',
      responsesProgrammaticToolCalling:
          template?.responsesProgrammaticToolCalling ?? false,
      iconKey: template?.iconKey,
    );
  }).toList();
}
