import 'package:anywork/src/shared/context_technical_summary.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/studio_client.dart'
    show DomainSyncPhase, DomainSyncStatus;

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/studio_models.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/features/status/context_usage_readout.dart';

import '../../billing/previews/billing_preview_fixtures.dart';

import 'package:anywork/src/features/status/status_bar_item.dart';
import 'package:anywork/src/features/status/started_items_panel.dart';
import 'package:anywork/src/features/status/started_items_state.dart';
import 'package:anywork/src/features/status/thread_status_bar.dart';
import 'package:anywork/src/features/status/views/workflow_graph_panel.dart';

final _statusFixture = StatusBarView(
  row: SessionDirectoryRow(
    sessionId: 'preview-session',
    agentId: 'preview-agent',
    threadId: 'preview-thread',
    workspaceId: 'preview-workspace',
    title: '底部状态栏预览',
    mode: null,
    delegationMode: DelegationMode.profile,
    delegationPreference: DelegationPreference.balanced,
    workspacePath: '.',
    backend: const NativeAgentBackendView(
      config: NativeAgentConfigView(),
      status: ThreadStatusView.running,
    ),
    updatedAt: DateTime.utc(2025),
  ),
  accounts: const [],
  roles: const [],
  isBusy: true,
);

const _contextProjection = StudioContextProjection(
  contextTokens: 28400,
  maxContextWindow: 128000,
  autoCompactLimit: 96000,
  hasUsage: true,
);

const _services = StartedItemsState(
  skills: [
    ('canvas-design', 'project'),
    ('flutter-add-widget-preview', 'system'),
  ],
  skillsTotal: 2,
  mcpStateTotal: 2,
  lspStateTotal: 2,
  mcpSync: DomainSyncStatus(phase: DomainSyncPhase.ready),
  lspSync: DomainSyncStatus(phase: DomainSyncPhase.ready),
  mcp: [
    StartedService(
      id: 'dart',
      name: 'Dart & Flutter',
      source: McpEffectiveSource.hostServer,
      location: HostLocalMcpExecutionLocation(),
      status: StartedServiceStatus.ready,
    ),
    StartedService(
      id: 'browser',
      name: 'Browser',
      source: McpEffectiveSource.sshOverrideServer,
      location: SshRemoteMcpExecutionLocation(sshAlias: 'dev-box'),
      status: StartedServiceStatus.failed,
      diagnostic: 'Connection closed',
    ),
  ],
  lsp: [
    StartedService(
      id: 'dart-analysis',
      name: 'Dart Analysis Server',
      status: StartedServiceStatus.ready,
    ),
    StartedService(
      id: 'rust-analyzer',
      name: 'rust-analyzer',
      status: StartedServiceStatus.indexing,
      percentage: 64,
    ),
  ],
);

Widget _threadStatusBarPreview({VoidCallback? onOpenPlan, bool dark = false}) =>
    MaterialApp(
      debugShowCheckedModeBanner: false,
      locale: const Locale('zh'),
      theme: dark
          ? ThemeData.dark(useMaterial3: true).copyWith(
              extensions: pureStudioTheme(locale: const Locale('zh'))
                  .extensions
                  .values,
            )
          : pureStudioTheme(locale: const Locale('zh')),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        body: Column(
          children: [
            const Spacer(),
            ThreadStatusBar(
              key: const ValueKey('thread-status-bar-preview'),
              status: _statusFixture,
              contextReadout: ContextUsageReadout(
                projection: _contextProjection,
                summaryBuilder: (_) => ContextTechnicalSummary(
                  input: const KnownCounter(
                    known: 2400000,
                    completeness: StatisticsCompleteness.complete,
                    covered: 42,
                    applicable: 42,
                  ),
                  output: const KnownCounter(
                    known: 128000,
                    completeness: StatisticsCompleteness.complete,
                    covered: 42,
                    applicable: 42,
                  ),
                  reasoning: const KnownCounter(
                    known: 32000,
                    completeness: StatisticsCompleteness.complete,
                    covered: 42,
                    applicable: 42,
                  ),
                  calls: const KnownCounter(
                    known: 42,
                    completeness: StatisticsCompleteness.complete,
                    covered: 42,
                    applicable: 42,
                  ),
                  native: true,
                  cacheUsage: const NativeCacheUsage(
                    sampleCount: 42,
                    applicableCount: 42,
                    inputTokens: 1000,
                    readTokens: 920,
                  ),
                  costs: CostSummary(
                    standard: previewPriced('12.375'),
                    actual: previewZero,
                  ),
                ),
              ),
              throughputReadout: const TokenThroughputReadout(
                tokensPerSecond: 42,
              ),
              startedItemsEntry: StartedItemsMenu(
                panelBuilder: (context) => StartedItemsPanel(
                  state: _services,
                  onLoadMoreSkills: () {},
                  onLoadMoreMcpState: () {},
                  onLoadMoreLspState: () {},
                  onReconnectMcp: (_) {},
                  onReconnectLsp: (_) {},
                ),
              ),
              workflowReadout: WorkflowStatusPill(
                stateTitle: '规划',
                modeName: '任务流程',
                deleted: true,
                onTap: () {},
              ),
              showTodo: true,
              onToggleTodo: () {},
              showPlanEntry: true,
              onOpenPlan: onOpenPlan ?? () {},
              hasSidebarPanels: true,
              onToggleSidebar: () {},
            ),
          ],
        ),
      ),
    );

/// Test fixture can observe the production Plan action without a Client/provider.
Widget threadStatusBarLayoutFixture({VoidCallback? onOpenPlan}) =>
    _threadStatusBarPreview(onOpenPlan: onOpenPlan);

@Preview(name: '底部状态栏 / 宽屏', group: 'Status · 底部状态栏', size: Size(1000, 560))
Widget threadStatusBarWidePreview() => threadStatusBarLayoutFixture();

@Preview(name: '底部状态栏 / 窄屏可滚动', group: 'Status · 底部状态栏', size: Size(320, 560))
Widget threadStatusBarNarrowPreview() => threadStatusBarLayoutFixture();

@Preview(name: '底部状态栏 / 深色组件检查', group: 'Status · 底部状态栏', size: Size(800, 560))
Widget threadStatusBarDarkPreview() => _threadStatusBarPreview(dark: true);

Widget _summaryMatrixShell(
  List<Widget> cards, {
  Locale locale = const Locale('zh'),
}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  theme: pureStudioTheme(locale: locale),
  locale: locale,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: SingleChildScrollView(
      padding: const EdgeInsets.all(16),
      child: Wrap(spacing: 16, runSpacing: 16, children: cards),
    ),
  ),
);

Widget _summaryCard(String title, ContextTechnicalSummary summary) => SizedBox(
  width: 300,
  child: Card(
    child: Padding(
      padding: const EdgeInsets.all(12),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(title, style: const TextStyle(fontWeight: FontWeight.w600)),
          summary,
        ],
      ),
    ),
  ),
);

@Preview(
  name: '字段覆盖矩阵 (S1/S2/S3/S4/S5/S7)',
  group: 'Status · 上下文覆盖率',
  size: Size(980, 680),
)
Widget contextCoverageMatrixPreview() => _summaryMatrixShell([
  _summaryCard(
    'S1 · 100/20/5, cache=None',
    const ContextTechnicalSummary(
      input: KnownCounter(
        known: 100,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      output: KnownCounter(
        known: 20,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      reasoning: KnownCounter(
        known: 5,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      calls: KnownCounter(
        known: 1,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      native: true,
      cacheUsage: NativeCacheUsage(
        sampleCount: 0,
        applicableCount: 1,
        unreportedCount: 1,
        incomplete: true,
        reasons: [CoverageReason.providerUnreported],
      ),
    ),
  ),
  _summaryCard(
    'S2a · reasoning=None (Unknown)',
    const ContextTechnicalSummary(
      input: KnownCounter(
        known: 100,
        completeness: StatisticsCompleteness.complete,
        covered: 2,
        applicable: 2,
      ),
      output: KnownCounter(
        known: 20,
        completeness: StatisticsCompleteness.complete,
        covered: 2,
        applicable: 2,
      ),
      reasoning: KnownCounter(
        applicable: 2,
        reasons: [CoverageReason.providerUnreported],
      ),
      calls: KnownCounter(
        known: 2,
        completeness: StatisticsCompleteness.complete,
        covered: 2,
        applicable: 2,
      ),
      native: true,
    ),
  ),
  _summaryCard(
    'S2b · reasoning=0 (Complete)',
    const ContextTechnicalSummary(
      input: KnownCounter(
        known: 100,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      output: KnownCounter(
        known: 20,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      reasoning: KnownCounter(
        known: 0,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      calls: KnownCounter(
        known: 1,
        completeness: StatisticsCompleteness.complete,
        covered: 1,
        applicable: 1,
      ),
      native: true,
    ),
  ),
  _summaryCard(
    'S3/S4 · Partial n/m + Cache 80%',
    const ContextTechnicalSummary(
      input: KnownCounter(
        known: 250,
        completeness: StatisticsCompleteness.partial,
        covered: 2,
        applicable: 3,
        reasons: [CoverageReason.nonTerminal],
      ),
      output: KnownCounter(
        known: 60,
        completeness: StatisticsCompleteness.complete,
        covered: 3,
        applicable: 3,
      ),
      reasoning: KnownCounter(
        known: 0,
        completeness: StatisticsCompleteness.partial,
        covered: 1,
        applicable: 2,
        reasons: [CoverageReason.providerUnreported],
      ),
      native: true,
      cacheUsage: NativeCacheUsage(
        sampleCount: 1,
        applicableCount: 2,
        inputTokens: 100,
        readTokens: 80,
        incomplete: true,
        unreportedCount: 1,
        reasons: [CoverageReason.providerUnreported],
      ),
    ),
  ),
  _summaryCard(
    'S7a · Live gap (Totals Complete)',
    const ContextTechnicalSummary(
      input: KnownCounter(
        known: 1200,
        completeness: StatisticsCompleteness.complete,
        covered: 4,
        applicable: 4,
      ),
      output: KnownCounter(
        known: 300,
        completeness: StatisticsCompleteness.complete,
        covered: 4,
        applicable: 4,
      ),
      native: true,
      liveGap: true,
    ),
  ),
  _summaryCard(
    'S7b · Admission gap + S5 dual cost',
    ContextTechnicalSummary(
      input: const KnownCounter(
        known: 1200,
        completeness: StatisticsCompleteness.partial,
        covered: 4,
        applicable: 4,
        reasons: [CoverageReason.ledgerAdmissionGap],
      ),
      output: const KnownCounter(
        known: 300,
        completeness: StatisticsCompleteness.partial,
        covered: 4,
        applicable: 4,
        reasons: [CoverageReason.ledgerAdmissionGap],
      ),
      native: true,
      admissionGaps: const [
        AdmissionGapSummary(
          reason: AdmissionGapReason.queueFull,
          count: 2,
          firstAt: 1700000000,
          lastAt: 1700000010,
          recentRecordIds: ['inf-101', 'inf-102'],
        ),
      ],
      costs: const CostSummary(standard: previewUnknown, actual: previewZero),
    ),
  ),
]);
