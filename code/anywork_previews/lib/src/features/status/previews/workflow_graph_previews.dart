import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace.dart';
import 'package:anywork/src/features/status/views/workflow_graph_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

/// Real built-in `mode.auto` 9-state / 28-transition topology for realistic
/// runtime workflow visualization previews.
const _autoModeGraph = WorkflowRuntimeGraphSnapshotView(
  modeId: 'mode.auto',
  modeDisplayName: '自动',
  modeDeleted: false,
  initialStateId: 'triage',
  states: [
    WorkflowRuntimeGraphStateView(
      id: 'triage',
      title: '需求评估',
      kind: WorkflowStateKind.atomic,
      instructions: '核实目标、约束、已有授权与是否涉及设计变化；明确小任务直接处理，涉及设计变化或需要探索时进入方案规划。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'simple',
      title: '直接处理',
      kind: WorkflowStateKind.atomic,
      instructions: '轻量交付遵循既有设计的修复与维护操作，无需 Plan；若发现需调整设计则保留现场转入方案规划。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'planning',
      title: '方案规划',
      kind: WorkflowStateKind.atomic,
      instructions: '核实现状、原设计与验收标准，与用户收敛思路与关键取舍，获批后再开始实施。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'editing_documents',
      title: '文档整理',
      kind: WorkflowStateKind.atomic,
      instructions: '在已批准范围内同步受影响的设计、接口、协议或配置文档。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'working',
      title: '执行实现',
      kind: WorkflowStateKind.atomic,
      instructions: '在授权与既定方案内直接实施或委派执行者，完成受影响范围的快速静态检查与关键逻辑验证。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'integrating',
      title: '集成验证',
      kind: WorkflowStateKind.atomic,
      instructions: '核对交付差异与跨模块联调，完成必要代码生成与接口适配，准备整体验收。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'reviewing',
      title: '复核验收',
      kind: WorkflowStateKind.atomic,
      instructions: '对照目标与方案运行相关测试并实际取证，确认稳定交付后进入已完成。',
    ),
    WorkflowRuntimeGraphStateView(
      id: 'completed',
      title: '已完成',
      kind: WorkflowStateKind.finalState,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'stopped',
      title: '已停止',
      kind: WorkflowStateKind.finalState,
    ),
  ],
  edges: [
    WorkflowRuntimeGraphEdgeView(
      id: 'triage->simple',
      sourceStateId: 'triage',
      targetStateId: 'simple',
      guard: '目标明确、遵循既有设计，可直接处理。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'triage->planning',
      sourceStateId: 'triage',
      targetStateId: 'planning',
      guard: '涉及设计变化、需要深入探索，或用户要求先看方案。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'triage->stopped',
      sourceStateId: 'triage',
      targetStateId: 'stopped',
      guard: '任务已取消或缺少必要授权无法继续。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'simple->completed',
      sourceStateId: 'simple',
      targetStateId: 'completed',
      guard: '直接处理与必要验证已完成，可交付结果。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'simple->planning',
      sourceStateId: 'simple',
      targetStateId: 'planning',
      guard: '发现需要调整设计或深入规划，已保留现场。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'simple->stopped',
      sourceStateId: 'simple',
      targetStateId: 'stopped',
      guard: '任务被取消或遇到阻塞无法安全继续。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'planning->editing_documents',
      sourceStateId: 'planning',
      targetStateId: 'editing_documents',
      guard: '设计方案已获批准，需先同步设计或契约文档。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'planning->working',
      sourceStateId: 'planning',
      targetStateId: 'working',
      guard: '没有待决的必要授权，可以开始实施。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'planning->completed',
      sourceStateId: 'planning',
      targetStateId: 'completed',
      guard: '用户仅要求分析或方案，已完成交付。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'planning->stopped',
      sourceStateId: 'planning',
      targetStateId: 'stopped',
      guard: '任务已取消或方案无法成立。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'editing_documents->working',
      sourceStateId: 'editing_documents',
      targetStateId: 'working',
      guard: '受影响设计或契约文档已同步完成。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'editing_documents->planning',
      sourceStateId: 'editing_documents',
      targetStateId: 'planning',
      guard: '发现新增设计变化或超出批准范围，需重新确认。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'editing_documents->stopped',
      sourceStateId: 'editing_documents',
      targetStateId: 'stopped',
      guard: '任务已取消或设计无法达成一致。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'working->integrating',
      sourceStateId: 'working',
      targetStateId: 'integrating',
      guard: '核心实现完成，需跨模块整合、代码生成或联合验证。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'working->reviewing',
      sourceStateId: 'working',
      targetStateId: 'reviewing',
      guard: '实现范围集中、无需额外集成步骤，可直接进入复核验收。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'working->editing_documents',
      sourceStateId: 'working',
      targetStateId: 'editing_documents',
      guard: '实施中需同步已确认范围内的设计或接口文档。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'working->planning',
      sourceStateId: 'working',
      targetStateId: 'planning',
      guard: '实施中发现需要调整设计或超出授权，已暂停受影响工作。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'working->stopped',
      sourceStateId: 'working',
      targetStateId: 'stopped',
      guard: '任务已取消或无法继续实现。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'integrating->reviewing',
      sourceStateId: 'integrating',
      targetStateId: 'reviewing',
      guard: '集成与跨模块联调通过，具备最终复核验收条件。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'integrating->working',
      sourceStateId: 'integrating',
      targetStateId: 'working',
      guard: '集成核对发现实现缺陷，需要退回修改。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'integrating->editing_documents',
      sourceStateId: 'integrating',
      targetStateId: 'editing_documents',
      guard: '集成发现文档与当前设计不一致，需要同步更新。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'integrating->planning',
      sourceStateId: 'integrating',
      targetStateId: 'planning',
      guard: '集成发现需要调整设计，已暂停相关工作。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'integrating->stopped',
      sourceStateId: 'integrating',
      targetStateId: 'stopped',
      guard: '任务已取消或无法完成集成。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'reviewing->completed',
      sourceStateId: 'reviewing',
      targetStateId: 'completed',
      guard: '已完成对照审查和必要验证，准备交付。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'reviewing->working',
      sourceStateId: 'reviewing',
      targetStateId: 'working',
      guard: '复核发现实现缺陷或未满足目标，退回修复并补验。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'reviewing->editing_documents',
      sourceStateId: 'reviewing',
      targetStateId: 'editing_documents',
      guard: '复核发现文档与当前设计不一致，退回同步。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'reviewing->planning',
      sourceStateId: 'reviewing',
      targetStateId: 'planning',
      guard: '复核发现未经批准的设计变化，需重新规划。',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'reviewing->stopped',
      sourceStateId: 'reviewing',
      targetStateId: 'stopped',
      guard: '任务已取消或无法通过验收。',
    ),
  ],
);

WorkflowRunView _run({
  required String currentStateId,
  required String currentStateTitle,
  required List<String> visitedStateIds,
  bool forced = false,
  bool terminal = false,
}) => WorkflowRunView(
  lineageId: 'lin-wf-preview',
  runId: 'run-wf-preview',
  modeId: 'mode.auto',
  graphRevision: visitedStateIds.length,
  graphHash: 'preview-auto-hash',
  currentStateId: currentStateId,
  currentStateTitle: currentStateTitle,
  modeDisplayName: '自动',
  visitedStateIds: visitedStateIds,
  lastTransitionForced: forced,
  terminal: terminal,
  startedAt: DateTime.utc(2026, 12, 16),
  updatedAt: DateTime.utc(2026, 12, 16),
);

Widget _sidebarHost(
  Widget child, {
  String activeTabLabel = '工作流',
  bool expandedFull = false,
}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  locale: const Locale('zh'),
  theme: pureStudioTheme(locale: const Locale('zh')),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, inner) =>
      ListTileTheme(data: Theme.of(context).listTileTheme, child: inner!),
  home: Scaffold(
    body: ConversationRightSidebar(
      entries: [
        ConversationSidebarPanelEntry(
          kind: ConversationSidebarPanelKind.workflow,
          icon: Icons.account_tree_outlined,
          label: activeTabLabel,
          builder: (_) => child,
        ),
        ConversationSidebarPanelEntry(
          kind: ConversationSidebarPanelKind.todo,
          icon: Icons.checklist_outlined,
          label: '待办',
          builder: (_) => const SizedBox.shrink(),
        ),
      ],
      activeKind: ConversationSidebarPanelKind.workflow,
      presentation: ConversationSidebarPresentation(
        sideBySideFeasible: true,
        isExpandedFull: expandedFull,
      ),
      onSelectKind: (_) {},
      onToggleLayoutMode: () {},
      onCollapse: () {},
    ),
  ),
);

@Preview(name: '01-triage-start', group: 'WorkflowGraph', size: Size(420, 760))
Widget workflowGraph01TriageStart() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'triage',
      currentStateTitle: '需求评估',
      visitedStateIds: const ['triage'],
    ),
  ),
);

@Preview(
  name: '02-working-branches-rework',
  group: 'WorkflowGraph',
  size: Size(420, 760),
)
Widget workflowGraph02WorkingBranchesRework() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'working',
      currentStateTitle: '执行实现',
      visitedStateIds: const ['triage', 'planning', 'working'],
    ),
  ),
);

@Preview(
  name: '03-reviewing-near-terminal',
  group: 'WorkflowGraph',
  size: Size(420, 760),
)
Widget workflowGraph03ReviewingNearTerminal() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'reviewing',
      currentStateTitle: '复核验收',
      visitedStateIds: const [
        'triage',
        'planning',
        'editing_documents',
        'working',
        'integrating',
        'reviewing',
      ],
    ),
  ),
);

@Preview(
  name: '04-forced-transition',
  group: 'WorkflowGraph',
  size: Size(420, 760),
)
Widget workflowGraph04ForcedTransition() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'planning',
      currentStateTitle: '方案规划',
      visitedStateIds: const ['triage', 'simple', 'planning'],
      forced: true,
    ),
  ),
);

@Preview(
  name: '05-terminal-completed',
  group: 'WorkflowGraph',
  size: Size(420, 760),
)
Widget workflowGraph05TerminalCompleted() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'completed',
      currentStateTitle: '已完成',
      visitedStateIds: const [
        'triage',
        'planning',
        'working',
        'integrating',
        'reviewing',
        'completed',
      ],
      terminal: true,
    ),
  ),
);

@Preview(
  name: '06-stage-detail-sheet',
  group: 'WorkflowGraph',
  size: Size(420, 760),
)
Widget workflowGraph06StageDetailSheet() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'working',
      currentStateTitle: '执行实现',
      visitedStateIds: const ['triage', 'planning', 'working'],
    ),
    initialSelectedStateId: 'working',
  ),
);

@Preview(
  name: '07-show-all-28-edges',
  group: 'WorkflowGraph',
  size: Size(420, 760),
)
Widget workflowGraph07ShowAllEdges() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'working',
      currentStateTitle: '执行实现',
      visitedStateIds: const ['triage', 'planning', 'working'],
    ),
    initialShowAllEdges: true,
  ),
);

@Preview(
  name: '08-full-width-reviewing',
  group: 'WorkflowGraph',
  size: Size(920, 720),
)
Widget workflowGraph08FullWidthReviewing() => _sidebarHost(
  WorkflowGraphPanel(
    graph: _autoModeGraph,
    run: _run(
      currentStateId: 'reviewing',
      currentStateTitle: '复核验收',
      visitedStateIds: const [
        'triage',
        'planning',
        'editing_documents',
        'working',
        'integrating',
        'reviewing',
      ],
    ),
    initialSelectedStateId: 'reviewing',
  ),
  expandedFull: true,
);
