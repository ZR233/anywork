import 'package:anywork_client/models.dart'
    show
        BillingPolicy,
        AccountTariff,
        OveragePolicy,
        ModelPricingView,
        ModelPriceTierView;
import 'package:anywork/src/features/settings/accounts/accounts_views.dart';

import 'account_list_preview_data.dart';

/// Entirely synthetic fixtures. These are not demo providers or SDK snapshots.
abstract final class AccountPreviewFixtures {
  static const nativeKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-native',
  );
  static const acpKey = AccountDisplayKey(
    kind: AccountKind.acp,
    id: 'synthetic-native',
  );
  static const templateKey = AccountTemplateKey(
    kind: AccountKind.native,
    id: 'deepseek',
  );
  static const billingOverrides = [
    AccountBilling.metered,
    AccountBilling.subscription,
    AccountBilling.noCharge,
    AccountBilling.unknown,
  ];
  static const billing = AccountBillingPresentation(
    effective: BillingPolicy.metered(AccountTariff.standard()),
    allowedOverrides: billingOverrides,
  );
  static const balance = AccountUsagePresentation(
    phase: AccountQueryPhase.ready,
    hasLastGood: true,
    balanceHealth: AccountBalanceHealth.sufficient,
    canRefresh: true,
    updatedLabel: '10/26 12:34',
    balances: [
      AccountCurrencyBalance(
        currency: 'CNY',
        total: '2595.220000',
        granted: '0.0000',
        toppedUp: '2595.220000',
      ),
      AccountCurrencyBalance(
        currency: 'USD',
        total: '12.345678901',
        toppedUp: '12.345678901',
      ),
    ],
  );
  static const normalBalance = AccountUsagePresentation(
    phase: AccountQueryPhase.ready,
    hasLastGood: true,
    balanceHealth: AccountBalanceHealth.sufficient,
    canRefresh: true,
    updatedLabel: '10/26 12:34',
    balances: [
      AccountCurrencyBalance(
        currency: 'CNY',
        total: '2595.22',
        granted: '0.00',
        toppedUp: '2595.22',
      ),
    ],
  );
  static const subscription = AccountUsagePresentation(
    phase: AccountQueryPhase.ready,
    hasLastGood: true,
    canRefresh: true,
    updatedLabel: '10/26 12:34',
    quotas: [
      AccountQuotaPresentation(
        label: '5 小时额度',
        remaining: '94%',
        remainingFraction: .94,
        resetLabel: '14:12',
      ),
      AccountQuotaPresentation(
        label: '每周额度',
        remaining: '25%',
        remainingFraction: .25,
        resetLabel: '明天 12:00',
        low: true,
      ),
      AccountQuotaPresentation(
        label: 'MCP 额度',
        remaining: '98.9%',
        remainingFraction: .989,
        resetLabel: '11/15 09:16',
      ),
    ],
  );
  static const model = AccountModelPresentation(
    key: AccountModelKey(account: nativeKey, modelId: 'synthetic-flash'),
    name: 'DeepSeek · 合成模型 Flash',
    origin: AccountModelOrigin.online,
    summary: '文本、视觉 → 文本 · 1.05M tokens',
    canToggle: true,
    canLoadReadout: true,
    connection: AccountConnection.automatic,
    allowedConnections: AccountConnection.values,
    specificationFacts: AccountModelSpecificationFacts(
      modalityCapabilities: [
        AccountDisplayFact(label: '输入 / 输出', value: '文本、视觉 / 文本'),
        AccountDisplayFact(label: '能力', value: '流式输出 · 思考 · 工具调用'),
      ],
      context: [AccountDisplayFact(label: '上下文窗口', value: '1,050,000 tokens')],
    ),
    standardPricing: [
      ModelPricingView(
        currency: 'CNY',
        source: 'https://example.invalid/official',
        verifiedAt: 1785248000,
        tiers: [
          ModelPriceTierView(
            label: '≤ 128K',
            inputPerMtok: '2',
            outputPerMtok: '3',
            cacheReadPerMtok: '0.2',
          ),
          ModelPriceTierView(
            label: '> 128K',
            inputPerMtok: '4',
            outputPerMtok: '6',
            cacheReadPerMtok: '0.4',
          ),
        ],
      ),
    ],
    accountPricing: ModelPricingView(
      currency: 'USD',
      source: 'https://example.invalid/account',
      verifiedAt: 1785248000,
      tiers: [
        ModelPriceTierView(
          label: '≤ 128K',
          inputPerMtok: '0.27',
          outputPerMtok: '1.72',
        ),
      ],
    ),
    billingPolicy: BillingPolicy.subscription(OveragePolicy.unknown()),
    billingPolicyExplicit: true,
    compact: AccountCompactPresentation(
      raw: '475000',
      overridden: true,
      effective: '475000',
      automatic: '800000',
      canEdit: true,
      canReset: true,
    ),
    performance: AccountPerformancePresentation(
      sampleCount: 16,
      ttftSampleCount: 12,
      tokensPerSecond: 42,
      averageTtftMillis: 800,
    ),
    evaluations: evaluations,
    evaluationSummary: AccountEvaluationSummary(
      count: 3,
      quality: 3.5,
      instructionFollowing: 4,
      qualityDistribution: {5: 1, 2: 1},
      visible: evaluations,
    ),
  );
  static final filteredEmptyEvaluationSummary = model.evaluationSummary
      .copyWith(
        visible: const [],
        filter: const AccountEvaluationFilter(
          outcome: AccountEvaluationOutcome.failed,
        ),
      );
  static const evaluations = [
    AccountModelEvaluation(
      category: AccountEvaluationCategory.coding,
      categoryLabel: '编码',
      outcome: AccountEvaluationOutcome.passed,
      outcomeLabel: '通过',
      updatedAt: 200,
      updatedLabel: '10/26 12:34',
      comment: '完整保留输入语义，并正确处理边界。此为合成预览。',
      quality: 5,
      instructionFollowing: 5,
    ),
    AccountModelEvaluation(
      category: AccountEvaluationCategory.tooling,
      categoryLabel: '工具使用',
      outcome: AccountEvaluationOutcome.failed,
      outcomeLabel: '未通过',
      updatedAt: 100,
      updatedLabel: '10/25 09:12',
      comment: '缺少失败恢复；此条仅用于预览。',
      quality: 2,
      instructionFollowing: 3,
    ),
    AccountModelEvaluation(
      category: AccountEvaluationCategory.general,
      categoryLabel: '通用',
      outcome: AccountEvaluationOutcome.notRated,
      outcomeLabel: '未评级',
      updatedAt: 50,
      updatedLabel: '10/24 09:12',
      comment: '证据不足，不生成分数。',
    ),
  ];
  static final catalog = AccountCatalogPresentation(
    canSync: true,
    checkedLabel: '10/26 09:31',
    sourceLabel: '在线目录',
    models: [
      model,
      model.copyWith(
        key: const AccountModelKey(
          account: nativeKey,
          modelId: 'synthetic-pro',
        ),
        name: 'DeepSeek · 合成模型 Pro',
        enabled: false,
        compact: const AccountCompactPresentation(
          raw: '',
          automatic: '800000',
          effective: '800000',
          canEdit: true,
        ),
      ),
      model.copyWith(
        key: const AccountModelKey(
          account: nativeKey,
          modelId: 'synthetic-bundled',
        ),
        name: 'Bundled · 离线声明模型',
        origin: AccountModelOrigin.bundled,
      ),
      model.copyWith(
        key: const AccountModelKey(
          account: nativeKey,
          modelId: 'synthetic-manual',
        ),
        name: 'Manual · 自定义模型',
        origin: AccountModelOrigin.manual,
        canEdit: true,
        canDelete: true,
      ),
    ],
  );
  static final details = AccountDetailsPresentation(
    enabled: true,
    key: nativeKey,
    name: 'DeepSeek',
    iconKey: 'deepseek',
    endpoint: 'https://api.deepseek.com',
    canEdit: true,
    canDelete: true,
    canSetDefault: true,
    content: AccountDetailsContent.native(
      NativeAccountDetailsPresentation(
        authentication: AccountAuthenticationMethod.apiKey,
        credentialReady: true,
        billing: billing,
        catalog: catalog,
        usage: normalBalance,
        advanced: const [
          AccountDisplayFact(label: '账号 ID', value: 'synthetic-native'),
          AccountDisplayFact(label: '模板', value: '合成 DeepSeek'),
          AccountDisplayFact(label: '协议', value: 'DeepSeek'),
        ],
      ),
    ),
  );
  static final conceptDetails = _detailsWithSyntheticContextWindow(details);

  static AccountDetailsPresentation _detailsWithSyntheticContextWindow(
    AccountDetailsPresentation value,
  ) {
    final content = value.content;
    if (content is! NativeAccountDetailsContent) {
      throw StateError('Concept account fixture must be Native');
    }
    final native = content.value;
    final models = [
      for (final model in native.catalog.models)
        if (model.key == AccountPreviewFixtures.model.key)
          model.copyWith(
            compact: model.compact?.copyWith(
              // Synthetic usable window for concept-only preset previews.
              contextWindow: 1050000,
              dirty: false,
              canSave: false,
            ),
          )
        else
          model,
    ];
    return value.copyWith(
      content: AccountDetailsContent.native(
        native.copyWith(catalog: native.catalog.copyWith(models: models)),
      ),
    );
  }

  static const acp = AcpAccountPresentation(
    phase: AcpPresentationPhase.needsLogin,
    status: '需要登录',
    subtitle: '服务器需要登录才能使用。请选择下方登录方式并点击「开始登录」。',
    message: '已完成连接检查。请选择官方支持的登录方式。',
    primaryAction: AcpAccountAction.login,
    availableActions: [
      AcpAccountAction.check,
      AcpAccountAction.login,
      AcpAccountAction.openGuide,
      AcpAccountAction.openTerms,
    ],
    loginMethods: [
      AcpLoginMethodPresentation(
        label: '在浏览器登录',
        id: 'synthetic-browser',
        description: '使用个人 Google 账号在浏览器中完成登录授权（推荐个人用户使用）',
        recommended: true,
      ),
      AcpLoginMethodPresentation(
        label: '使用设备码',
        id: 'synthetic-device',
        description: '适用于企业或受限环境的备用登录方式',
      ),
    ],
    selectedLoginMethod: 'synthetic-browser',
    canSelectLoginMethod: true,
    facts: [
      AccountDisplayFact(label: '受管服务器', value: '合成版本 1.4.5 · linux-x64'),
    ],
  );
  static const acpSubscriptionUsage = AcpUsagePresentation(
    updatedLabel: '10/26 12:34',
    queried: true,
    groups: [
      AccountQuotaGroupPresentation(
        name: 'Claude',
        quotas: [
          AccountQuotaPresentation(
            label: 'Claude Opus 4.5 / Sonnet 4.5',
            remaining: '92%',
            remainingFraction: .92,
            resetLabel: '14:12',
          ),
        ],
      ),
      AccountQuotaGroupPresentation(
        name: 'Gemini',
        quotas: [
          AccountQuotaPresentation(
            label: 'Gemini 3.1 Pro (High)',
            remaining: '18%',
            remainingFraction: .18,
            resetLabel: '今天 18:00',
            low: true,
          ),
          AccountQuotaPresentation(
            label: 'Gemini 3 Flash',
            remaining: '100%',
            remainingFraction: 1,
            resetLabel: '16:30',
          ),
        ],
      ),
    ],
  );
  static const acpManagedKey = AccountDisplayKey(
    kind: AccountKind.acp,
    id: 'synthetic-agy-managed',
  );
  static const acpManagedUpdateRow = AccountRowPresentation(
    key: acpManagedKey,
    name: 'Antigravity (受管)',
    iconKey: 'antigravity',
    enabled: true,
    content: AccountRowContent.acp(
      status: '已连接',
      phase: AcpPresentationPhase.connected,
      sourceLabel: '官方受管 · Antigravity',
      versionLabel: 'v1.4.5',
      upgrade: AcpCardUpgradePresentation(
        phase: AcpUpgradePhase.updateAvailable,
        installedVersion: '1.4.5',
        runningVersion: '1.4.5',
        latestVersion: '1.5.2',
        canUpgrade: true,
        canCheck: true,
      ),
      usage: acpSubscriptionUsage,
    ),
    actions: [
      AccountRowAction.refresh,
      AccountRowAction.upgrade,
      AccountRowAction.checkUpdate,
      AccountRowAction.edit,
      AccountRowAction.delete,
    ],
  );
  static const acpManagedUpgradingRow = AccountRowPresentation(
    key: acpManagedKey,
    name: 'Antigravity (受管)',
    iconKey: 'antigravity',
    enabled: true,
    content: AccountRowContent.acp(
      status: '已连接',
      phase: AcpPresentationPhase.connected,
      sourceLabel: '官方受管 · Antigravity',
      versionLabel: 'v1.4.5',
      upgrade: AcpCardUpgradePresentation(
        phase: AcpUpgradePhase.upgrading,
        installedVersion: '1.4.5',
        runningVersion: '1.4.5',
        latestVersion: '1.5.2',
        stageLabel: '下载官方安装包',
        progress: .64,
        progressLabel: '44.8 MB / 70.0 MB · 14.2 MB/s',
        canCancel: true,
      ),
      usage: acpSubscriptionUsage,
    ),
    actions: [
      AccountRowAction.cancelUpgrade,
      AccountRowAction.edit,
      AccountRowAction.delete,
    ],
  );
  static const acpManagedPendingSwitchRow = AccountRowPresentation(
    key: acpManagedKey,
    name: 'Antigravity (受管)',
    iconKey: 'antigravity',
    enabled: true,
    content: AccountRowContent.acp(
      status: '已连接',
      phase: AcpPresentationPhase.connected,
      sourceLabel: '官方受管 · Antigravity',
      versionLabel: 'v1.4.5',
      upgrade: AcpCardUpgradePresentation(
        phase: AcpUpgradePhase.pendingSwitch,
        installedVersion: '1.5.2',
        runningVersion: '1.4.5',
        latestVersion: '1.5.2',
        canCheck: true,
      ),
      usage: acpSubscriptionUsage,
    ),
    actions: [
      AccountRowAction.refresh,
      AccountRowAction.checkUpdate,
      AccountRowAction.edit,
      AccountRowAction.delete,
    ],
  );
  static const acpManagedUpToDateRow = AccountRowPresentation(
    key: acpManagedKey,
    name: 'Antigravity (受管)',
    iconKey: 'antigravity',
    enabled: true,
    content: AccountRowContent.acp(
      status: '已连接',
      phase: AcpPresentationPhase.connected,
      sourceLabel: '官方受管 · Antigravity',
      versionLabel: 'v1.5.2',
      upgrade: AcpCardUpgradePresentation(
        phase: AcpUpgradePhase.upToDate,
        installedVersion: '1.5.2',
        runningVersion: '1.5.2',
        latestVersion: '1.5.2',
        canCheck: true,
      ),
      usage: acpSubscriptionUsage,
    ),
    actions: [
      AccountRowAction.refresh,
      AccountRowAction.checkUpdate,
      AccountRowAction.edit,
      AccountRowAction.delete,
    ],
  );
  static const acpManagedIncompatibleRow = AccountRowPresentation(
    key: acpManagedKey,
    name: 'Antigravity (受管)',
    iconKey: 'antigravity',
    enabled: true,
    content: AccountRowContent.acp(
      status: '已连接',
      phase: AcpPresentationPhase.connected,
      sourceLabel: '官方受管 · Antigravity',
      versionLabel: 'v1.5.2',
      upgrade: AcpCardUpgradePresentation(
        phase: AcpUpgradePhase.incompatibleMajor,
        installedVersion: '1.5.2',
        runningVersion: '1.5.2',
        latestVersion: '2.0.0',
        canCheck: true,
      ),
      usage: acpSubscriptionUsage,
    ),
    actions: [
      AccountRowAction.refresh,
      AccountRowAction.checkUpdate,
      AccountRowAction.edit,
      AccountRowAction.delete,
    ],
  );
  static const acpLocalRow = AccountRowPresentation(
    key: AccountDisplayKey(kind: AccountKind.acp, id: 'synthetic-agy-local'),
    name: '本机 agy CLI',
    iconKey: 'antigravity',
    enabled: false,
    content: AccountRowContent.acp(
      status: '需要登录',
      phase: AcpPresentationPhase.needsLogin,
      sourceLabel: '本机命令 · agy',
      versionLabel: 'v1.5.2',
    ),
    actions: [AccountRowAction.edit, AccountRowAction.delete],
  );
  static final listWithManagedAcp = AccountListPreviewData(
    canRefresh: true,
    rows: [acpManagedUpdateRow, ...list.rows, acpLocalRow],
    acpInspectors: {acpManagedKey: _acpManagedUpdatePanel},
  );
  static final acpDetailsManagedUpdate = AccountDetailsPresentation(
    enabled: true,
    key: acpManagedKey,
    name: 'Antigravity (受管)',
    iconKey: 'antigravity',
    canEdit: true,
    canDelete: true,
    content: AccountDetailsContent.acp(_acpManagedUpdatePanel),
  );

  static final _acpManagedUpdatePanel = AcpAccountPresentation(
    phase: AcpPresentationPhase.connected,
    status: '已连接',
    primaryAction: AcpAccountAction.check,
    billingPolicy: BillingPolicy.subscription(OveragePolicy.unknown()),
    supportsUsage: true,
    usage: acpSubscriptionUsage,
    upgrade: const AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.updateAvailable,
      installedVersion: '1.4.5',
      runningVersion: '1.4.5',
      latestVersion: '1.5.2',
      canUpgrade: true,
      canCheck: true,
    ),
    availableActions: const [
      AcpAccountAction.check,
      AcpAccountAction.restart,
      AcpAccountAction.queryUsage,
      AcpAccountAction.openGuide,
      AcpAccountAction.openTerms,
    ],
    facts: const [
      AccountDisplayFact(label: '模板', value: 'Antigravity (受管 1.x)'),
      AccountDisplayFact(label: '安装版本', value: 'v1.4.5'),
      AccountDisplayFact(label: '目标平台', value: 'linux-x86_64'),
    ],
  );
  static final list = AccountListPreviewData(
    canRefresh: true,
    rows: [
      const AccountRowPresentation(
        key: nativeKey,
        name: 'DeepSeek',
        iconKey: 'deepseek',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.metered,
          usage: normalBalance,
          displayEndpoint: 'https://api.example.test:8443',
        ),
        actions: [
          AccountRowAction.refresh,
          AccountRowAction.setDefault,
          AccountRowAction.edit,
          AccountRowAction.delete,
        ],
      ),
      const AccountRowPresentation(
        key: AccountDisplayKey(kind: AccountKind.native, id: 'synthetic-xai'),
        name: 'xAI',
        iconKey: 'xai',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.metered,
          usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        ),
        actions: [AccountRowAction.edit, AccountRowAction.delete],
      ),
      const AccountRowPresentation(
        key: AccountDisplayKey(kind: AccountKind.native, id: 'synthetic-zhipu'),
        name: 'Zhipu Coding Plan',
        iconKey: 'zhipu',
        isDefault: true,
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          usage: subscription,
        ),
        actions: [
          AccountRowAction.refresh,
          AccountRowAction.edit,
          AccountRowAction.delete,
        ],
      ),
      const AccountRowPresentation(
        key: AccountDisplayKey(kind: AccountKind.native, id: 'synthetic-local'),
        name: '本地服务',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.noCharge,
          usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        ),
        actions: [AccountRowAction.edit, AccountRowAction.delete],
      ),
      const AccountRowPresentation(
        key: AccountDisplayKey(
          kind: AccountKind.native,
          id: 'synthetic-openai',
        ),
        name: 'OpenAI',
        iconKey: 'openai',
        enabled: false,
        content: AccountRowContent.native(
          billing: AccountBilling.metered,
          usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        ),
        actions: [AccountRowAction.edit, AccountRowAction.delete],
      ),
    ],
  );
  static final stackedLastGoodRow = list.rows.first.copyWith(
    name: '长账号名称 · 查询保留最近数据',
    iconKey: 'unregistered',
    content: AccountRowContent.native(
      billing: AccountBilling.unknown,
      usage: balance.copyWith(
        phase: AccountQueryPhase.failed,
        canRetry: true,
        error: '合成请求失败，继续显示最近成功的多币种数据。',
      ),
    ),
  );
  static const nativeTemplates = [
    AccountTemplatePresentation(
      key: templateKey,
      name: 'DeepSeek',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'DeepSeek',
        defaultEndpoint: 'https://api.deepseek.com',
        supportsModelDiscovery: true,
        supportsUsageQuery: true,
      ),
      iconKey: 'deepseek',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'zhipu'),
      name: '智谱',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'Zhipu · Chat Completions',
        defaultEndpoint: 'https://open.bigmodel.cn/api/paas/v4',
        supportsModelDiscovery: false,
        supportsUsageQuery: false,
      ),
      iconKey: 'zhipu',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'openai'),
      name: 'OpenAI',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'Responses',
        defaultEndpoint: 'https://api.openai.com/v1',
        supportsModelDiscovery: true,
        supportsUsageQuery: false,
      ),
      iconKey: 'openai',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'xai'),
      name: 'xAI',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'Responses',
        defaultEndpoint: 'https://api.x.ai/v1',
        supportsModelDiscovery: true,
        supportsUsageQuery: false,
      ),
      iconKey: 'xai',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'vertex-ai'),
      name: 'Vertex AI',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'Google Gemini',
        defaultEndpoint:
            'https://aiplatform.googleapis.com/v1/publishers/google',
        supportsModelDiscovery: false,
        supportsUsageQuery: false,
      ),
      iconKey: 'vertex',
      description: 'Vertex AI Gemini API.',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'gemini'),
      name: 'AI Studio',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'Google Gemini',
        defaultEndpoint: 'https://generativelanguage.googleapis.com/v1beta',
        supportsModelDiscovery: true,
        supportsUsageQuery: false,
      ),
      iconKey: 'gemini',
      description: 'Google AI Studio Gemini API.',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'mimo-api'),
      name: 'MiMo API',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.metered,
        protocolLabel: 'MiMo · Chat Completions',
        defaultEndpoint: 'https://api.xiaomimimo.com/v1',
        supportsModelDiscovery: true,
        supportsUsageQuery: false,
      ),
      iconKey: 'mimo',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(
        kind: AccountKind.native,
        id: 'openai-compatible',
      ),
      name: 'OpenAI API 兼容',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.unknown,
        protocolLabel: 'OpenAI API 兼容',
        defaultEndpoint: 'http://localhost:11434/v1',
        supportsModelDiscovery: false,
        supportsUsageQuery: false,
      ),
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(
        kind: AccountKind.native,
        id: 'zhipu-coding-plan',
      ),
      name: 'Zhipu Coding Plan',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.subscription,
        protocolLabel: 'Responses',
        defaultEndpoint: 'https://open.bigmodel.cn/api/v1',
        supportsModelDiscovery: false,
        supportsUsageQuery: true,
      ),
      iconKey: 'zhipu',
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.native, id: 'mimo-token-plan'),
      name: 'MiMo Token Plan',
      content: AccountTemplateContent.native(
        defaultBilling: AccountBilling.subscription,
        protocolLabel: 'MiMo · Chat Completions',
        defaultEndpoint: 'https://token-plan-cn.xiaomimimo.com/v1',
        supportsModelDiscovery: true,
        supportsUsageQuery: false,
      ),
      iconKey: 'mimo',
    ),
  ];
  static const templates = [
    ...nativeTemplates,
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.acp, id: 'command'),
      name: 'ACP',
      content: AccountTemplateContent.acp(),
    ),
    AccountTemplatePresentation(
      key: AccountTemplateKey(kind: AccountKind.acp, id: 'antigravity'),
      name: 'Antigravity',
      content: AccountTemplateContent.acp(),
      description: '合成受管服务器（仅预览）',
    ),
  ];
  static const editor = NativeAccountEditorPresentation(
    editorId: 'synthetic-editor',
    accountKey: nativeKey,
    templateKey: templateKey,
    templates: nativeTemplates,
    name: AccountTextPresentation(raw: 'DeepSeek'),
    endpoint: AccountTextPresentation(raw: 'https://api.deepseek.com'),
    credential: AccountTextPresentation(),
    hasStoredCredential: true,
    protocolLabel: 'DeepSeek',
    dirty: true,
    canSave: true,
    canAddModel: true,
    billing: billing,
    manualModels: [
      ManualAccountModelPresentation(
        editorKey: 'synthetic-manual-edit',
        id: AccountTextPresentation(raw: 'my-model'),
        name: AccountTextPresentation(raw: '我的手动模型'),
        contextWindow: AccountTextPresentation(raw: '32000'),
        maxOutputTokens: AccountTextPresentation(raw: '4096'),
        wireApi: AccountWireApi.chatCompletions,
        allowedWireApis: AccountWireApi.values,
        connection: AccountConnection.http,
        allowedConnections: [
          AccountConnection.automatic,
          AccountConnection.http,
        ],
        canRemove: true,
        canEditId: true,
      ),
    ],
  );
  static const acpEditor = AcpAccountEditorPresentation(
    source: AcpAccountSource.managed,
    editorId: 'synthetic-acp-editor',
    templateName: '官方 ACP 接入',
    name: AccountTextPresentation(raw: '我的 ACP'),
    dirty: true,
    preparation: AcpAccountPresentation(
      phase: AcpPresentationPhase.preparing,
      status: '正在下载并准备服务器',
      progress: .42,
      progressLabel: '42 MiB / 100 MiB · 2 MiB/s',
      availableActions: [
        AcpAccountAction.cancelPreparation,
        AcpAccountAction.openGuide,
        AcpAccountAction.openTerms,
      ],
      facts: [AccountDisplayFact(label: '阶段', value: '下载并校验官方服务器')],
    ),
  );

  // Entirely synthetic Siamese three-column, stale, restricted and recovered fixtures.
  static const siameseDeepSeekKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-deepseek-siamese',
  );
  static const siameseMiMoKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-mimo-siamese',
  );
  static const siameseChatGptKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-chatgpt-siamese',
  );
  static const siameseAgyKey = AccountDisplayKey(
    kind: AccountKind.acp,
    id: 'synthetic-agy-siamese',
  );
  static const siameseDisabledOpenAiKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-openai-disabled',
  );
  static const siameseDisabledZhipuStaleKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-zhipu-stale',
  );
  static const siameseDisabledLocalKey = AccountDisplayKey(
    kind: AccountKind.acp,
    id: 'synthetic-local-disabled',
  );
  static const siameseRestrictedExhaustedKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-restricted-exhausted',
  );
  static const siameseRestrictedExpiredKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-restricted-expired',
  );
  static const siameseRestrictedInsufficientKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-restricted-insufficient',
  );
  static const siameseRestrictedModelKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-restricted-model',
  );
  static const siameseRestrictedPendingKey = AccountDisplayKey(
    kind: AccountKind.native,
    id: 'synthetic-restricted-pending',
  );
  static const siameseRestrictedAcpDetailsKey = AccountDisplayKey(
    kind: AccountKind.acp,
    id: 'synthetic-restricted-acp-details',
  );

  static const _restrictedZhipuName = '智谱 Coding Plan';
  static const _restrictedZhipuBackupName = '智谱 Coding Plan（备用）';
  static const _restrictedDeepSeekName = 'DeepSeek';
  static const _restrictedMiniMaxName = 'MiniMax M Plan';
  static const _restrictedChatGptName = 'ChatGPT';
  static const _restrictedZhipuEndpoint = 'https://api.example.invalid/zhipu';
  static const _restrictedZhipuBackupEndpoint =
      'https://api.example.invalid/zhipu-backup';
  static const _restrictedDeepSeekEndpoint =
      'https://api.example.invalid/deepseek';
  static const _restrictedMiniMaxEndpoint =
      'https://api.example.invalid/minimax';
  static const _restrictedChatGptAccountLabel = 'workspace@example.invalid';
  static const _restrictedRecoveredUpdatedLabel = '10/26 14:32';
  static const _restrictedRefreshActions = [
    AccountRowAction.refresh,
    AccountRowAction.edit,
    AccountRowAction.delete,
  ];
  static const _restrictedStaticActions = [
    AccountRowAction.edit,
    AccountRowAction.delete,
  ];
  static const _restrictedChatGptActions = [
    AccountRowAction.manageChatGptUsage,
    AccountRowAction.edit,
    AccountRowAction.delete,
  ];

  static const _siameseStaleZhipuUsage = AccountUsagePresentation(
    phase: AccountQueryPhase.failed,
    hasLastGood: true,
    canRefresh: true,
    canRetry: true,
    updatedLabel: '10/25 18:10',
    error: '刷新失败：上游暂时超时（504），保留上次成功用量。',
    quotas: [
      AccountQuotaPresentation(
        label: '5 小时额度',
        remaining: '72%',
        remainingFraction: .72,
        resetLabel: '今天 22:00',
      ),
      AccountQuotaPresentation(
        label: '每周额度',
        remaining: '41%',
        remainingFraction: .41,
        resetLabel: '周五 12:00',
      ),
    ],
  );

  static final siamesePopulatedRows = <AccountRowPresentation>[
    const AccountRowPresentation(
      key: siameseDeepSeekKey,
      name: 'DeepSeek',
      iconKey: 'deepseek',
      enabled: true,
      content: AccountRowContent.native(
        billing: AccountBilling.metered,
        usage: normalBalance,
        displayEndpoint: 'https://api.example.invalid/deepseek',
      ),
      actions: [
        AccountRowAction.refresh,
        AccountRowAction.setDefault,
        AccountRowAction.edit,
        AccountRowAction.delete,
      ],
    ),
    const AccountRowPresentation(
      key: siameseMiMoKey,
      name: 'MiMo Token Plan',
      iconKey: 'mimo',
      isDefault: true,
      enabled: true,
      content: AccountRowContent.native(
        billing: AccountBilling.subscription,
        usage: subscription,
        displayEndpoint: 'https://api.example.invalid/mimo',
      ),
      actions: [
        AccountRowAction.refresh,
        AccountRowAction.edit,
        AccountRowAction.delete,
      ],
    ),
    const AccountRowPresentation(
      key: siameseChatGptKey,
      name: 'ChatGPT',
      iconKey: 'openai',
      enabled: true,
      content: AccountRowContent.native(
        billing: AccountBilling.subscription,
        usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        accountLabel: 'workspace@example.invalid',
        chatGptConnection: ChatGptConnectionState.connectedWithSubscription,
      ),
      actions: [
        AccountRowAction.manageChatGptUsage,
        AccountRowAction.setDefault,
        AccountRowAction.edit,
        AccountRowAction.delete,
      ],
    ),
    const AccountRowPresentation(
      key: siameseAgyKey,
      name: 'Antigravity',
      iconKey: 'antigravity',
      enabled: true,
      content: AccountRowContent.acp(
        status: '已连接',
        billing: AccountBilling.subscription,
        phase: AcpPresentationPhase.connected,
        sourceLabel: '官方受管 · Antigravity',
        versionLabel: 'v1.4.5',
        upgrade: AcpCardUpgradePresentation(
          phase: AcpUpgradePhase.updateAvailable,
          installedVersion: '1.4.5',
          runningVersion: '1.4.5',
          latestVersion: '1.5.2',
          canUpgrade: true,
          canCheck: true,
        ),
        usage: acpSubscriptionUsage,
      ),
      actions: [
        AccountRowAction.refresh,
        AccountRowAction.upgrade,
        AccountRowAction.checkUpdate,
        AccountRowAction.edit,
        AccountRowAction.delete,
      ],
    ),
    const AccountRowPresentation(
      key: siameseDisabledOpenAiKey,
      name: 'OpenAI API',
      iconKey: 'openai',
      enabled: false,
      content: AccountRowContent.native(
        billing: AccountBilling.metered,
        usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        displayEndpoint: 'https://api.example.invalid/openai',
      ),
      actions: [AccountRowAction.edit, AccountRowAction.delete],
    ),
    const AccountRowPresentation(
      key: siameseDisabledZhipuStaleKey,
      name: '智谱 Coding Plan',
      iconKey: 'zhipu',
      enabled: false,
      content: AccountRowContent.native(
        billing: AccountBilling.subscription,
        usage: _siameseStaleZhipuUsage,
        displayEndpoint: 'https://api.example.invalid/zhipu',
      ),
      actions: [
        AccountRowAction.refresh,
        AccountRowAction.edit,
        AccountRowAction.delete,
      ],
    ),
    const AccountRowPresentation(
      key: siameseDisabledLocalKey,
      name: '本机 agy CLI',
      iconKey: 'antigravity',
      enabled: false,
      content: AccountRowContent.acp(
        status: '需要登录',
        billing: AccountBilling.unknown,
        phase: AcpPresentationPhase.needsLogin,
        sourceLabel: '本机命令 · agy',
        versionLabel: 'v1.4.2',
      ),
      actions: [AccountRowAction.edit, AccountRowAction.delete],
    ),
  ];

  static final siamesePopulatedList = AccountListPreviewData(
    canRefresh: true,
    rows: siamesePopulatedRows,
    acpInspectors: {siameseAgyKey: _acpManagedUpdatePanel},
    chatGptCatalogs: {
      siameseChatGptKey: const AccountCatalogPresentation(canSync: true),
    },
    selected: siameseAgyKey,
    disabledExpanded: true,
  );

  static final siameseStaleList = siamesePopulatedList.copyWith(
    selected: siameseDisabledZhipuStaleKey,
    disabledExpanded: true,
  );

  static const siameseRestrictedList = AccountListPreviewData(
    canRefresh: true,
    selected: siameseRestrictedExhaustedKey,
    rows: [
      AccountRowPresentation(
        key: siameseRestrictedExhaustedKey,
        name: _restrictedZhipuName,
        iconKey: 'zhipu',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          displayEndpoint: _restrictedZhipuEndpoint,
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            hasLastGood: true,
            canRefresh: true,
            updatedLabel: '10/26 12:34',
            quotas: [
              AccountQuotaPresentation(
                label: '5 小时额度',
                remaining: '0%',
                remainingFraction: 0,
                resetLabel: '14:30',
                low: true,
              ),
              AccountQuotaPresentation(
                label: '每周额度',
                remaining: '25%',
                remainingFraction: .25,
                resetLabel: '明天 12:00',
                low: true,
              ),
              AccountQuotaPresentation(
                label: 'MCP 额度',
                remaining: '98.9%',
                remainingFraction: .989,
                resetLabel: '11/15 09:16',
              ),
            ],
            quotaRestrictions: [
              AccountQuotaRestrictionPresentation(
                reason: AccountQuotaRestrictionReasonPresentation.exhausted,
                nextCheckAt: 1793000400,
                nextCheckLabel: '14:30',
              ),
            ],
          ),
        ),
        actions: _restrictedRefreshActions,
      ),
      AccountRowPresentation(
        key: siameseRestrictedExpiredKey,
        name: _restrictedZhipuBackupName,
        iconKey: 'zhipu',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          displayEndpoint: _restrictedZhipuBackupEndpoint,
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.unsupported,
            quotaRestrictions: [
              AccountQuotaRestrictionPresentation(
                reason: AccountQuotaRestrictionReasonPresentation.expired,
                nextCheckAt: 1793062800,
                nextCheckLabel: '明天 09:00',
              ),
            ],
          ),
        ),
        actions: _restrictedStaticActions,
      ),
      AccountRowPresentation(
        key: siameseRestrictedInsufficientKey,
        name: _restrictedDeepSeekName,
        iconKey: 'deepseek',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.metered,
          displayEndpoint: _restrictedDeepSeekEndpoint,
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            hasLastGood: true,
            canRefresh: true,
            balanceHealth: AccountBalanceHealth.insufficient,
            updatedLabel: '10/26 12:30',
            balances: [AccountCurrencyBalance(currency: 'CNY', total: '0.00')],
            quotaRestrictions: [
              AccountQuotaRestrictionPresentation(
                reason: AccountQuotaRestrictionReasonPresentation
                    .insufficientBalance,
                nextCheckAt: 1793059200,
                nextCheckLabel: '10/27 08:00',
              ),
            ],
          ),
        ),
        actions: _restrictedRefreshActions,
      ),
      AccountRowPresentation(
        key: siameseRestrictedModelKey,
        name: _restrictedMiniMaxName,
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          displayEndpoint: _restrictedMiniMaxEndpoint,
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            hasLastGood: true,
            canRefresh: true,
            updatedLabel: '10/26 12:34',
            quotas: [
              AccountQuotaPresentation(
                label: '5 小时 · MiniMax-M4',
                remaining: '0%',
                remainingFraction: 0,
                resetLabel: '16:00',
                low: true,
              ),
              AccountQuotaPresentation(
                label: '5 小时 · MiniMax-M3.1-Flash',
                remaining: '76%',
                remainingFraction: .76,
                resetLabel: '16:00',
              ),
            ],
            quotaRestrictions: [
              AccountQuotaRestrictionPresentation(
                reason: AccountQuotaRestrictionReasonPresentation.exhausted,
                modelId: 'MiniMax-M4',
                nextCheckAt: 1793005200,
                nextCheckLabel: '16:00',
              ),
            ],
          ),
        ),
        actions: _restrictedRefreshActions,
      ),
      AccountRowPresentation(
        key: siameseRestrictedPendingKey,
        name: _restrictedChatGptName,
        iconKey: 'openai',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          accountLabel: _restrictedChatGptAccountLabel,
          chatGptConnection: ChatGptConnectionState.connectedWithSubscription,
          // Native ChatGPT subscription without in-app quota query.
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.unsupported,
            quotaRestrictions: [
              AccountQuotaRestrictionPresentation(
                reason: AccountQuotaRestrictionReasonPresentation.exhausted,
                modelId: 'gpt-5',
                pendingVerification: true,
              ),
            ],
          ),
        ),
        actions: _restrictedChatGptActions,
      ),
    ],
  );

  static final siameseRecoveredList = AccountListPreviewData(
    canRefresh: true,
    selected: siameseRestrictedExhaustedKey,
    rows: [
      const AccountRowPresentation(
        key: siameseRestrictedExhaustedKey,
        name: _restrictedZhipuName,
        iconKey: 'zhipu',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          displayEndpoint: _restrictedZhipuEndpoint,
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            hasLastGood: true,
            canRefresh: true,
            updatedLabel: _restrictedRecoveredUpdatedLabel,
            quotas: [
              AccountQuotaPresentation(
                label: '5 小时额度',
                remaining: '100%',
                remainingFraction: 1,
                resetLabel: '19:30',
              ),
              AccountQuotaPresentation(
                label: '每周额度',
                remaining: '64%',
                remainingFraction: .64,
                resetLabel: '下周一 12:00',
              ),
              AccountQuotaPresentation(
                label: 'MCP 额度',
                remaining: '99.2%',
                remainingFraction: .992,
                resetLabel: '11/15 09:16',
              ),
            ],
          ),
        ),
        actions: _restrictedRefreshActions,
      ),
      const AccountRowPresentation(
        key: siameseRestrictedExpiredKey,
        name: _restrictedZhipuBackupName,
        iconKey: 'zhipu',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          displayEndpoint: _restrictedZhipuBackupEndpoint,
          usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        ),
        actions: _restrictedStaticActions,
      ),
      AccountRowPresentation(
        key: siameseRestrictedInsufficientKey,
        name: _restrictedDeepSeekName,
        iconKey: 'deepseek',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.metered,
          displayEndpoint: _restrictedDeepSeekEndpoint,
          usage: normalBalance.copyWith(
            updatedLabel: _restrictedRecoveredUpdatedLabel,
          ),
        ),
        actions: _restrictedRefreshActions,
      ),
      const AccountRowPresentation(
        key: siameseRestrictedModelKey,
        name: _restrictedMiniMaxName,
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          displayEndpoint: _restrictedMiniMaxEndpoint,
          usage: AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            hasLastGood: true,
            canRefresh: true,
            updatedLabel: _restrictedRecoveredUpdatedLabel,
            quotas: [
              AccountQuotaPresentation(
                label: '5 小时 · MiniMax-M4',
                remaining: '92%',
                remainingFraction: .92,
                resetLabel: '21:00',
              ),
              AccountQuotaPresentation(
                label: '5 小时 · MiniMax-M3.1-Flash',
                remaining: '88%',
                remainingFraction: .88,
                resetLabel: '21:00',
              ),
            ],
          ),
        ),
        actions: _restrictedRefreshActions,
      ),
      const AccountRowPresentation(
        key: siameseRestrictedPendingKey,
        name: _restrictedChatGptName,
        iconKey: 'openai',
        enabled: true,
        content: AccountRowContent.native(
          billing: AccountBilling.subscription,
          accountLabel: _restrictedChatGptAccountLabel,
          chatGptConnection: ChatGptConnectionState.connectedWithSubscription,
          usage: AccountUsagePresentation(phase: AccountQueryPhase.unsupported),
        ),
        actions: _restrictedChatGptActions,
      ),
    ],
  );

  static final siameseRestrictedAcpDetails = AccountDetailsPresentation(
    enabled: true,
    key: siameseRestrictedAcpDetailsKey,
    name: 'Antigravity（备用）',
    iconKey: 'antigravity',
    canEdit: true,
    canDelete: true,
    content: AccountDetailsContent.acp(_siameseRestrictedAcpPanel),
  );

  static final _siameseRestrictedAcpPanel = AcpAccountPresentation(
    phase: AcpPresentationPhase.connected,
    status: '已连接',
    primaryAction: AcpAccountAction.check,
    supportsUsage: false,
    usage: const AcpUsagePresentation(
      queried: false,
      quotaRestrictions: [
        AccountQuotaRestrictionPresentation(
          reason: AccountQuotaRestrictionReasonPresentation.exhausted,
          pendingVerification: true,
          nextCheckAt: 1793001300,
          nextCheckLabel: '14:45',
        ),
      ],
    ),
    availableActions: const [
      AcpAccountAction.check,
      AcpAccountAction.restart,
      AcpAccountAction.openGuide,
      AcpAccountAction.openTerms,
    ],
    facts: const [
      AccountDisplayFact(label: '模板', value: 'Antigravity (受管 1.x)'),
      AccountDisplayFact(label: '安装版本', value: 'v1.4.5'),
    ],
  );

  static const siameseAcpFailedLastGoodKey = AccountDisplayKey(
    kind: AccountKind.acp,
    id: 'synthetic-agy-failed-last-good',
  );

  static final siameseAcpFailedLastGoodUsage = AcpUsagePresentation(
    status: '额度查询失败，请重试。',
    updatedLabel: '10/26 12:40',
    queried: true,
    failed: true,
    lastSuccessfulUsage: AcpLastSuccessfulUsagePresentation(
      groups: acpSubscriptionUsage.groups,
      updatedLabel: '10/25 18:10',
    ),
  );

  static final siameseAcpFailedLastGoodRow = AccountRowPresentation(
    key: siameseAcpFailedLastGoodKey,
    name: 'Antigravity · 查询失败',
    iconKey: 'antigravity',
    enabled: true,
    content: AccountRowContent.acp(
      status: '已连接',
      billing: AccountBilling.subscription,
      phase: AcpPresentationPhase.connected,
      sourceLabel: '官方受管 · Antigravity',
      versionLabel: 'v1.4.5',
      usage: siameseAcpFailedLastGoodUsage,
    ),
    actions: const [
      AccountRowAction.refresh,
      AccountRowAction.edit,
      AccountRowAction.delete,
    ],
  );

  static final siameseAcpFailedLastGoodList = AccountListPreviewData(
    canRefresh: true,
    selected: siameseAcpFailedLastGoodKey,
    rows: [siameseAcpFailedLastGoodRow, ...siamesePopulatedRows],
    acpInspectors: {
      ...siamesePopulatedList.acpInspectors,
      siameseAcpFailedLastGoodKey: _siameseAcpFailedLastGoodPanel,
    },
    chatGptCatalogs: siamesePopulatedList.chatGptCatalogs,
  );

  static final siameseAcpFailedLastGoodDetails = AccountDetailsPresentation(
    enabled: true,
    key: siameseAcpFailedLastGoodKey,
    name: 'Antigravity · 查询失败',
    iconKey: 'antigravity',
    canEdit: true,
    canDelete: true,
    content: AccountDetailsContent.acp(_siameseAcpFailedLastGoodPanel),
  );

  static final _siameseAcpFailedLastGoodPanel = AcpAccountPresentation(
    phase: AcpPresentationPhase.connected,
    status: '已连接',
    primaryAction: AcpAccountAction.check,
    billingPolicy: BillingPolicy.subscription(OveragePolicy.unknown()),
    supportsUsage: true,
    usage: siameseAcpFailedLastGoodUsage,
    availableActions: const [
      AcpAccountAction.check,
      AcpAccountAction.restart,
      AcpAccountAction.queryUsage,
      AcpAccountAction.openGuide,
      AcpAccountAction.openTerms,
    ],
  );
}

BillingPolicy previewPolicy(AccountBilling billing) => switch (billing) {
  AccountBilling.metered => const BillingPolicy.metered(
    AccountTariff.standard(),
  ),
  AccountBilling.subscription => const BillingPolicy.subscription(
    OveragePolicy.unknown(),
  ),
  AccountBilling.noCharge => const BillingPolicy.noCharge(),
  AccountBilling.unknown => const BillingPolicy.unknown(),
};
