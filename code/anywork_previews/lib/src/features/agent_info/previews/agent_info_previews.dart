import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/studio_models.dart';
import 'package:anywork/src/features/agent_info/agent_info_views.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_status_bar_view.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_sidebar_panel.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_sidebar_state.dart';
import 'package:anywork/src/features/conversation/workspace/conversation_workspace_shell.dart';
import 'package:anywork/src/features/status/status_bar_item.dart';
import 'package:anywork/src/features/status/thread_status_bar.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';

const _baseInstructions = """## Workspace role
You are a coding agent working in the Pure workspace.

- Keep changes within the requested scope.
- Use `AGENTS.md` to locate the project's check commands.
- Consult the [Dart documentation](https://dart.dev/guides) for SDK behavior.
""";

const _developerInstructions = """## Verify before handing off
Report the affected behavior and the checks you ran.

```sh
cargo dart format lib test
cargo flutter analyze
```
""";

const _nativePrompt = '$_baseInstructions\n$_developerInstructions';

const _childPrompt = """## Flutter UI assignment
- Edit the assigned widget and its preview.
- Preserve the application's `Riverpod` boundary.
- Follow the [Flutter widget testing guide](https://docs.flutter.dev/cookbook/testing/widget/introduction).

```sh
cargo flutter test --no-pub test/ui/agent_info_panel_test.dart
```
""";

const _hostInstructions = """## Project tools
- Use `workspace.read_file` to inspect the selected project.
- Apply the current workflow state before making changes.
- Follow the [workspace guide](https://example.org/guides/workspace).

```text
workspace.read_file(path: "AGENTS.md")
```
""";

const _sshInstructions = """## SSH workspace
- Run project commands through the supplied `workspace` tools.
- Review the [remote workspace guide](https://example.org/guides/ssh).

```sh
pwd
rg --files -g AGENTS.md
```
""";

const _hostState = """[Studio Host State]

## Current workflow
- Mode is `auto` and the current stage is implementation.
- Continue from the [verification plan](https://example.org/plans/ui-checks).

```json
{"stage": "implementation", "checks": ["flutter-analyze"]}
```
""";

const _userContext = AgentPromptBlockViewData(
  label: 'AGENTS.md',
  kind: 'WorkspaceFallback',
  path: '/workspace/pure-lang/AGENTS.md',
  content: """## Repository checks
- Run focused tests in `test/ui` after changing a widget.
- Use the [Flutter layout guide](https://docs.flutter.dev/ui/layout) for unfamiliar widgets.

```sh
cargo flutter test --no-pub test/ui
```
""",
);

final _nativeRoot = NativeAgentInfoViewData(
  name: 'Pure Coding Agent',
  role: 'root',
  isChild: false,
  status: '运行中',
  isLive: true,
  isLoading: false,
  errorMessage: null,
  prompt: const AgentPromptBlockViewData(
    label: 'Merged system prompt',
    content: _nativePrompt,
    trustedBlocks: [
      AgentPromptBlockViewData(
        label: 'Base',
        kind: 'base',
        content: _baseInstructions,
      ),
      AgentPromptBlockViewData(
        label: 'Developer instructions',
        kind: 'developer',
        content: _developerInstructions,
      ),
    ],
  ),
  account: 'OpenAI',
  agentSource: 'Built-in',
  agentScope: 'Workspace',
  agentRevision: 'a6be81fd',
  modelName: 'GPT-6.2-Sol',
  modelId: 'gpt-6.2-sol',
  effort: 'high',
  serviceTier: 'Fast',
  latestRuntimeModelId: 'gpt-6.2-sol',
  mode: '自动模式',
  contextWindow: 256000,
  maxContextWindow: 300000,
  autoCompactLimit: 220000,
  workspaceMode: 'local',
  workspaceRoot: '/workspace/pure-lang',
  projectRoot: '/workspace/pure-lang',
  writablePaths: null,
  userContextBlocks: [_userContext],
  activeSkills: const [
    ('flutter-frb-rust-design', 'project'),
    ('rust-code-quality', 'system'),
  ],
  activeMcpServers: const ['dart', 'filesystem'],
  activeLspServers: const ['dart-analysis-server', 'rust-analyzer'],
  delegationMode: 'profile',
  delegationPreference: 'balanced',
  contentHash: 'a6be81fd2c93704e',
);

final _nativeRouteChange = NativeAgentInfoViewData(
  name: 'Pure Coding Agent',
  role: 'root',
  isChild: false,
  status: '运行中',
  isLive: true,
  isLoading: false,
  errorMessage: null,
  prompt: const AgentPromptBlockViewData(
    label: 'Merged system prompt',
    content: _nativePrompt,
    trustedBlocks: [
      AgentPromptBlockViewData(
        label: 'Base',
        kind: 'base',
        content: _baseInstructions,
      ),
      AgentPromptBlockViewData(
        label: 'Developer',
        kind: 'developer',
        content: _developerInstructions,
      ),
      AgentPromptBlockViewData(
        label: 'Mode',
        kind: 'mode',
        content: '## Auto mode\n- Continue after each completed `check`. ',
      ),
    ],
  ),
  modelName: 'Claude Sonnet 4',
  modelId: 'claude-sonnet-4',
  latestRuntimeModelId: 'gpt-6.2-sol',
  effort: 'medium',
  mode: '自动模式',
  workspaceMode: 'local',
  workspaceRoot: '/workspace/pure-lang',
  projectRoot: '/workspace/pure-lang',
  userContextBlocks: [_userContext],
);

final _nativeChild = NativeAgentInfoViewData(
  name: 'Flutter UI Executor',
  role: 'executor',
  isChild: true,
  status: '已结束',
  isLive: false,
  isLoading: false,
  errorMessage: null,
  prompt: const AgentPromptBlockViewData(
    label: 'Trimmed child prompt',
    content: _childPrompt,
  ),
  account: 'OpenAI',
  modelName: 'GPT-6.2-Sol',
  modelId: 'gpt-6.2-sol',
  modelRouteFrozen: true,
  effort: 'high',
  workspaceMode: 'directory',
  workspaceRoot: '/workspace/project/.anywork/session',
  projectRoot: '/workspace/project',
  writablePaths: const [
    'code/anywork/lib/src/features/agent_info',
    'code/anywork_previews/lib',
  ],
  readOnlyWithinProject: false,
);

final _acpFull = AcpAgentInfoViewData(
  name: 'Claude Code',
  role: 'root',
  isChild: false,
  status: '运行中',
  isLive: true,
  isLoading: false,
  errorMessage: null,
  prompt: const AgentPromptBlockViewData(
    label: 'Host instructions',
    content: _hostInstructions,
  ),
  account: 'Antigravity',
  serviceKind: 'claude-code',
  peerSessionId: 'claude-review-42',
  modelName: 'Claude 4.5 Sonnet',
  modelId: 'claude-sonnet-4-5',
  thoughtLevel: 'high',
  hostMode: '自动模式',
  peerMode: 'Planning',
  contextUsed: 48600,
  contextSize: 200000,
  instructionDelivery: 'systemPrompt.append',
  instructionState: '已发送',
  serverName: 'Claude Code ACP',
  serverVersion: '1.4.2',
  configOptions: [
    const AcpConfigOptionViewData(name: 'Model', value: 'Claude 4.5 Sonnet'),
    const AcpConfigOptionViewData(name: 'Thinking', value: 'high'),
    const AcpConfigOptionViewData(name: 'Mode', value: 'Planning'),
    const AcpConfigOptionViewData(name: 'Permission', value: 'default'),
    const AcpConfigOptionViewData(name: 'Output style', value: 'concise'),
    const AcpConfigOptionViewData(name: 'Diff mode', value: 'unified'),
    const AcpConfigOptionViewData(name: 'Auto compact', value: 'enabled'),
    const AcpConfigOptionViewData(name: 'Telemetry', value: 'off'),
    const AcpConfigOptionViewData(name: 'Language', value: 'English'),
    const AcpConfigOptionViewData(name: 'Hooks', value: 'enabled'),
  ],
  capabilities: const [
    AcpCapabilityChipViewData(label: 'systemPrompt', enabled: true),
    AcpCapabilityChipViewData(label: 'loadSession', enabled: true),
    AcpCapabilityChipViewData(label: 'resumeSession', enabled: true),
    AcpCapabilityChipViewData(label: 'listSessions', enabled: true),
    AcpCapabilityChipViewData(label: 'promptImage', enabled: true),
    AcpCapabilityChipViewData(label: 'promptAudio', enabled: false),
    AcpCapabilityChipViewData(label: 'embeddedContext', enabled: true),
    AcpCapabilityChipViewData(label: 'mcpHttp', enabled: true),
    AcpCapabilityChipViewData(label: 'mcpSse', enabled: false),
  ],
  latestHostState: _hostState,
  workflowRevision: 18,
  runSequence: 42,
  businessWorkspaceRoot: '/workspace/pure-lang',
  hostMcpTransport: 'http',
  hostMcpToolCount: 12,
  observedToolCalls: 27,
  hostMcpInjected: true,
  hostMcpSummaryAvailable: true,
);

final _acpSsh = AcpAgentInfoViewData(
  name: 'Remote ACP Agent',
  role: 'root',
  isChild: false,
  status: '已连接',
  isLive: false,
  isLoading: false,
  errorMessage: null,
  prompt: const AgentPromptBlockViewData(
    label: 'Host instructions',
    content: _sshInstructions,
  ),
  instructionDelivery: 'PromptAssistantContext',
  instructionState: '已发送',
  configOptions: null,
  capabilities: const [
    AcpCapabilityChipViewData(label: 'systemPrompt', enabled: false),
    AcpCapabilityChipViewData(label: 'loadSession', enabled: false),
    AcpCapabilityChipViewData(label: 'resumeSession', enabled: true),
    AcpCapabilityChipViewData(label: 'promptImage', enabled: true),
  ],
  latestHostState: _hostState,
  workflowRevision: 18,
  runSequence: 42,
  businessWorkspaceRoot: '/workspace/pure-lang',
  isSshRemote: true,
  executionTargetLabel: 'ssh://build-node-7',
  protocolCwd: 'C:\\Users\\agent\\AppData\\Local\\Temp\\acp-session',
  hostMcpTransport: 'stdio',
  hostMcpToolCount: 8,
  observedToolCalls: 3,
  hostMcpInjected: true,
  hostMcpSummaryAvailable: true,
);

final _cold = AcpAgentInfoViewData(
  name: 'Disconnected agent',
  role: 'root',
  isChild: false,
  status: '已断开',
  isLive: false,
  isLoading: false,
  errorMessage: null,
  prompt: const AgentPromptBlockViewData(
    label: 'Prompt unavailable',
    content: '',
    status: 'unavailableCold',
  ),
  configOptions: const [],
  capabilities: const [],
);

Widget _host(Widget child, {bool dark = false}) => MaterialApp(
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
  builder: (context, child) =>
      ListTileTheme(data: Theme.of(context).listTileTheme, child: child!),
  home: Scaffold(body: child),
);

Widget _shell(
  Widget panel, {
  required bool acp,
  bool dark = false,
  String acpStatusText = '● 已连接',
}) => _host(
  ConversationWorkspaceShell(
    readingArea: Builder(
      builder: (context) => ColoredBox(
        color: Theme.of(context).colorScheme.surfaceContainerLow,
        child: const Center(child: Text('会话时间线')),
      ),
    ),
    footerDockBuilder: (_, _) =>
        const SizedBox(height: 72, child: Center(child: Text('Composer'))),
    sidebarDefaultWidthBuilder: (width) => (width * 0.42).clamp(380.0, 560.0),
    sidebarBuilder: (_, presentation) => ConversationRightSidebar(
      entries: [
        ConversationSidebarPanelEntry(
          kind: ConversationSidebarPanelKind.agentInfo,
          icon: Icons.smart_toy_outlined,
          label: '智能体信息',
          builder: (_) => panel,
        ),
      ],
      activeKind: ConversationSidebarPanelKind.agentInfo,
      presentation: presentation,
      onSelectKind: (_) {},
      onCollapse: () {},
    ),
    sidebarExpanded: false,
    statusBar: acp
        ? _acpStatusBar(statusText: acpStatusText)
        : _nativeStatusBar(),
  ),
  dark: dark,
);

Widget _nativeStatusBar() => ThreadStatusBar(
  status: _status,
  contextReadout: const SizedBox.shrink(),
  throughputReadout: const SizedBox.shrink(),
  startedItemsEntry: const StatusBarItem(
    icon: Icons.tune_outlined,
    label: 'MCP 2 · LSP 2',
  ),
  showAgentInfoEntry: true,
  agentInfoSelected: true,
  onToggleAgentInfo: () {},
);

Widget _acpStatusBar({String statusText = '● 已连接'}) => AcpStatusBarView(
  status: Padding(
    padding: const EdgeInsets.symmetric(horizontal: 8),
    child: Text(statusText),
  ),
  agentInfo: StatusBarButton(
    key: StudioDriverKeys.statusAgentInfoButton,
    icon: Icons.smart_toy,
    iconOnly: true,
    label: '智能体信息',
    tooltip: '智能体信息',
    selected: true,
    onPressed: () {},
  ),
  contextUsage: const SizedBox.shrink(),
  cost: const SizedBox.shrink(),
  externalHistory: const SizedBox.shrink(),
);

final _status = StatusBarView(
  row: SessionDirectoryRow(
    sessionId: 'agent-info-preview',
    agentId: 'root',
    threadId: 'agent-info-preview',
    workspaceId: 'pure-workspace',
    title: '智能体信息预览',
    mode: null,
    delegationMode: DelegationMode.profile,
    delegationPreference: DelegationPreference.balanced,
    workspacePath: '/workspace/pure-lang',
    backend: const NativeAgentBackendView(
      config: NativeAgentConfigView(),
      status: ThreadStatusView.running,
    ),
    updatedAt: DateTime.utc(2026),
  ),
  accounts: const [],
  roles: const [],
  isBusy: true,
);

Widget _panel(AgentInfoViewData data, {bool showSources = false}) =>
    AgentInfoPanelView(
      data: data,
      onRefresh: () {},
      initiallyShowSources: showSources,
    );

SubagentList _members() {
  SubagentRowData member(
    int id,
    String role,
    String task,
    String? model, {
    SubagentStatus status = SubagentStatus.running,
    String? summary,
    bool current = false,
    ({String sessionId, String agentId})? acpIdentity,
  }) => SubagentRowData(
    threadId: 'thread-$id',
    appearance: catAppearance('search', 'agent-$id'),
    task: task,
    role: role,
    model: model,
    status: status,
    summary: summary,
    current: current,
    acpIdentity: acpIdentity,
    updatedAt: DateTime(2026, 12, 25, 10, 32),
  );
  final rows = <SubagentRowData>[
    SubagentRowData(
      threadId: 'root',
      appearance: catAppearance('search', 'root'),
      root: true,
      task: '优化文件搜索',
      model: _nativeRoot.modelName,
      modelIdentity: (
        account: _nativeRoot.account!,
        model: _nativeRoot.modelId!,
        effort: _nativeRoot.effort,
      ),
      role: 'root',
      status: SubagentStatus.running,
      updatedAt: DateTime(2026, 12, 25),
    ),
    member(
      17,
      'explorer',
      '梳理文件搜索入口',
      'GLM-5',
      summary: '已找到文件树和最近打开列表两个入口，正在核对两边的筛选规则。',
    ),
    member(
      5,
      'executor',
      '实现拼音匹配',
      'GPT-5.4',
      summary: '全拼匹配已经接入，正在为文件名补充首字母索引。',
      current: true,
    ),
    // ACP 子智能体：模型已知与对端未报告各一行。
    member(
      21,
      'explorer',
      '核对协议配置',
      'Claude 4.5 Sonnet',
      acpIdentity: (sessionId: 'search', agentId: 'agent-21'),
    ),
    member(
      22,
      'reviewer',
      '整理宿主指令',
      null,
      acpIdentity: (sessionId: 'search', agentId: 'agent-22'),
    ),
    member(4, 'worktree_executor', '接入搜索快捷键', 'Kimi K2'),
    member(15, 'reviewer', '核对回归用例', 'GPT-5.4'),
    member(1, '测试者', '确认索引更新方式', 'Kimi K2', status: SubagentStatus.input),
    member(11, '文档作者', '编写使用说明', 'GLM-5', status: SubagentStatus.idle),
    member(18, 'explorer', '检查索引缓存', 'GLM-5', status: SubagentStatus.closed),
  ];
  Widget panel(SubagentRowData row, {MemberOverviewBuilder? overview}) =>
      AgentInfoPanelView(
        memberOverview: overview,
        onRefresh: () {},
        data: NativeAgentInfoViewData(
          name: row.role,
          role: row.role,
          isChild: true,
          isLive: row.status != SubagentStatus.closed,
          status: row.status == SubagentStatus.closed ? '历史' : '实时',
          isLoading: false,
          errorMessage: null,
          modelName: row.model,
          modelRouteFrozen: true,
          workspaceMode: 'directory',
          projectRoot: '/workspace/search',
          prompt: AgentPromptBlockViewData(
            label: '系统指令',
            content: '在项目目录中完成「${row.task}」，记录验证结果并向主智能体汇报。',
          ),
        ),
      );
  return SubagentList(
    currentDetails: panel(rows.firstWhere((row) => row.current)),
    childDetails: (row, overview) => panel(row, overview: overview),
    onOpen: (_) {},
    data: SubagentListData(rows),
  );
}

@Preview(
  name: 'Subagents · 右栏列表',
  group: 'Agent information',
  size: Size(456, 840),
)
Widget subagentSidebar() => _sidebar(false);

@Preview(
  name: 'Subagents · 深色窄栏',
  group: 'Agent information',
  size: Size(320, 840),
)
Widget subagentNarrowSidebar() => _sidebar(true);

Widget _sidebar(bool dark) => _host(
  ConversationRightSidebar(
    entries: [
      ConversationSidebarPanelEntry(
        kind: ConversationSidebarPanelKind.agentInfo,
        icon: Icons.smart_toy_outlined,
        label: '智能体',
        builder: (_) => _members(),
      ),
    ],
    activeKind: ConversationSidebarPanelKind.agentInfo,
    presentation: const ConversationSidebarPresentation(
      sideBySideFeasible: true,
      isExpandedFull: false,
    ),
    onSelectKind: (_) {},
    onToggleLayoutMode: () {},
    onCollapse: () {},
  ),
  dark: dark,
);

@Preview(
  name: 'Native 根智能体 · 后台任务',
  group: 'Agent information',
  size: Size(1440, 960),
)
Widget agentInfoNativeBackgroundAndChildren() => _shell(
  AgentInfoPanelView(
    data: _nativeRoot,
    onRefresh: () {},
    now: () => DateTime.fromMillisecondsSinceEpoch(148_000),
    backgroundTasks: const [
      AgentBackgroundTaskViewData(
        identity: 'program-check',
        callId: 'call-run-code',
        kind: AgentBackgroundTaskKind.program,
        name: 'run_code',
        summary: '检查截图浏览器环境',
        state: AgentBackgroundTaskState.running,
        domain: 'host',
        wakeIntervalMs: -1,
        startedAtMs: 142_000,
        arguments: 'return proc.wait(tools.exec{command="chromium --version", purpose="确认截图浏览器版本", domain="host"})',
      ),
      AgentBackgroundTaskViewData(
        identity: 'pid-chromium',
        callId: 'call-exec',
        kind: AgentBackgroundTaskKind.process,
        name: 'exec',
        summary: '确认截图浏览器版本',
        state: AgentBackgroundTaskState.running,
        domain: 'host',
        originProgramId: 'program-check',
        startedAtMs: 142_000,
        arguments: 'chromium --version',
        outputPreview: 'Chromium 135.0.7049.52',
      ),
    ],
  ),
  acp: false,
);

const _purposeProcess = AgentBackgroundTaskViewData(
  identity: 'process-verify-order-summary',
  callId: 'exec-verify-order-summary',
  kind: AgentBackgroundTaskKind.process,
  name: 'exec',
  summary: '验证订单汇总在窄窗口下的显示',
  state: AgentBackgroundTaskState.running,
  domain: 'workspace',
  originProgramId: 'program-check-order-summary',
  arguments: 'cargo flutter test --no-pub test/ui/order_summary_test.dart --plain-name "订单汇总保留金额与状态"',
  workingDirectory: '/workspace/星河工作台',
  outputPreview: '00:02 +7: 订单汇总保留金额与状态\n正在检查 360px 窄窗口布局…',
  startedAtMs: 142_000,
);

@Preview(
  name: 'EXEC-purpose-sidebar · 右栏进程 · 目的收起',
  group: 'EXEC-purpose · 命令目的',
  size: Size(440, 820),
)
Widget agentInfoPurposeProcessCollapsed() => _host(
  AgentInfoPanelView(
    data: _nativeRoot,
    backgroundTasks: const [_purposeProcess],
    now: () => DateTime.fromMillisecondsSinceEpoch(148_000),
  ),
);

@Preview(
  name: 'EXEC-purpose-sidebar-expanded · 右栏进程 · 完整命令与输出',
  group: 'EXEC-purpose · 命令目的',
  size: Size(560, 920),
)
Widget agentInfoPurposeProcessExpanded() => _host(
  AgentInfoPanelView(
    data: _nativeRoot,
    backgroundTasks: const [_purposeProcess],
    initiallyExpandBackgroundTasks: true,
    now: () => DateTime.fromMillisecondsSinceEpoch(148_000),
  ),
);

@Preview(
  name: 'EXEC-purpose-sidebar-host · 右栏进程 · 主机标记',
  group: 'EXEC-purpose · 命令目的',
  size: Size(440, 820),
)
Widget agentInfoPurposeHostProcess() => _host(
  AgentInfoPanelView(
    data: _acpFull,
    backgroundTasks: const [
      AgentBackgroundTaskViewData(
        identity: 'process-chromium-version',
        callId: 'host-mcp-exec-chromium',
        kind: AgentBackgroundTaskKind.process,
        name: 'exec',
        summary: '确认截图浏览器版本',
        state: AgentBackgroundTaskState.running,
        domain: 'host',
        arguments: 'chromium --version',
        outputPreview: 'Chromium 135.0.7049.52',
      ),
    ],
    initiallyExpandBackgroundTasks: true,
  ),
);

@Preview(
  name: 'Native 根智能体 · 合并系统提示词',
  group: 'Agent information',
  size: Size(1440, 900),
)
Widget agentInfoNativeRootMerged() => _shell(_panel(_nativeRoot), acp: false);

@Preview(
  name: 'Native 根智能体 · 来源分段与项目上下文',
  group: 'Agent information',
  size: Size(1440, 900),
)
Widget agentInfoNativeRootSources() =>
    _shell(_panel(_nativeRouteChange, showSources: true), acp: false);

@Preview(
  name: 'Native 子智能体 · Executor 冻结路由与目录限制',
  group: 'Agent information',
  size: Size(1280, 900),
)
Widget agentInfoNativeChild() => _shell(_panel(_nativeChild), acp: false);

@Preview(
  name: 'ACP 智能体 · 完整配置与 systemPrompt.append',
  group: 'Agent information',
  size: Size(1440, 1000),
)
Widget agentInfoAcpFull() => _shell(_panel(_acpFull), acp: true);

@Preview(
  name: 'ACP 智能体 · 兼容逐轮注入 / 未报告配置 / SSH 远程',
  group: 'Agent information',
  size: Size(1440, 900),
)
Widget agentInfoAcpSsh() => _shell(_panel(_acpSsh), acp: true);

@Preview(
  name: '智能体信息 · 冷态降级与暗色主题',
  group: 'Agent information',
  size: Size(1280, 900),
)
Widget agentInfoColdDark() =>
    _shell(_panel(_cold), acp: true, dark: true, acpStatusText: '● 已断开');
