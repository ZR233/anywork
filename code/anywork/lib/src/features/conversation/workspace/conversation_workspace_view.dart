import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import 'conversation_sidebar_panel.dart';
import 'conversation_sidebar_state.dart';
import 'conversation_workspace_shell.dart';

/// A backend's current implementation plan and its reading surface.
final class ConversationWorkspacePlan {
  const ConversationWorkspacePlan({
    required this.identity,
    required this.badge,
    required this.pending,
    required this.builder,
  });

  final Object identity;
  final Widget badge;
  final bool pending;
  final WidgetBuilder builder;
}

final class ConversationWorkspaceFile {
  const ConversationWorkspaceFile({
    required this.identity,
    required this.filename,
    required this.isCurrent,
    required this.builder,
  });

  final Object identity;
  final String filename;
  final bool Function() isCurrent;
  final Widget Function(bool Function() isActive) builder;
}

final class ConversationWorkspacePlanHistory {
  const ConversationWorkspacePlanHistory({
    required this.identity,
    required this.itemId,
    required this.isCurrent,
    required this.badge,
    required this.builder,
  });

  final Object identity;
  final String itemId;
  final bool Function() isCurrent;
  final WidgetBuilder badge;
  final WidgetBuilder builder;
}

/// The same sidebar actions drive the status bar, timeline and input dock.
final class ConversationWorkspaceSidebar {
  const ConversationWorkspaceSidebar._({
    required this.isOpen,
    required this.showingAgentList,
    required this.activeKind,
    required this.onToggleSidebar,
    required this.onTogglePanel,
    required this.openFile,
    required this.openPlanHistoryItemId,
    required this.openPlanHistory,
  });

  final bool isOpen;
  final bool showingAgentList;
  final ConversationSidebarPanelKind? activeKind;
  final VoidCallback? onToggleSidebar;
  final VoidCallback? Function(ConversationSidebarPanelKind kind) onTogglePanel;
  final ValueChanged<ConversationWorkspaceFile> openFile;
  final String? openPlanHistoryItemId;
  final ValueChanged<ConversationWorkspacePlanHistory> openPlanHistory;

  bool get hasPanels => onToggleSidebar != null;
  bool isPanelOpen(ConversationSidebarPanelKind kind) => activeKind == kind;
}

/// Owns the local reading selection and layout for both conversation backends.
/// Backends supply their own timeline, dock, status bar and document authority.
class ConversationWorkspace extends StatefulWidget {
  const ConversationWorkspace({
    super.key,
    required this.threadId,
    required this.readingBuilder,
    required this.footerDockBuilder,
    required this.statusBarBuilder,
    this.hasCurrentSidebarProjection = true,
    this.workflowPanel,
    this.plan,
    this.taskPanel,
    this.agentInfoPanel,
    this.agentListPanel,
    this.agentListHandoff,
    this.onAgentListHandoffApplied,
    this.topBanner,
    this.readingAction,
    this.readingBanner,
    this.readingOverlay,
  });

  final String threadId;
  final Widget Function(BuildContext, ConversationWorkspaceSidebar)
  readingBuilder;
  final Widget Function(BuildContext, bool, ConversationWorkspaceSidebar)
  footerDockBuilder;
  final Widget Function(BuildContext, ConversationWorkspaceSidebar)
  statusBarBuilder;

  /// True when omitted panels represent an authoritative absence. During
  /// attachment, projection-backed panels are hidden and selection is retained.
  final bool hasCurrentSidebarProjection;
  final WidgetBuilder? workflowPanel;
  final ConversationWorkspacePlan? plan;
  final ({String label, String? tooltip, Widget? badge, WidgetBuilder builder})?
  taskPanel;

  /// Reads agent information even when only directory identity is available.
  final WidgetBuilder? agentInfoPanel;

  /// 成员列表面板；[onShowingDetails] 接收列表在目录与成员详情之间的切换。
  final Widget Function(
    BuildContext context,
    ValueChanged<bool> onShowingDetails,
  )?
  agentListPanel;

  /// 成员行已成功进入的会话；本线程的工作区按实际布局承接右栏后清除。
  ///
  /// 由工作区之外的稳定 owner 持有：工作区状态可能随线程切换、
  /// Native↔ACP 切换或加载过渡重建，意图不能只记在旧状态里。
  final String? agentListHandoff;

  /// 承接已应用；与 [agentListHandoff] 成对提供。
  final VoidCallback? onAgentListHandoffApplied;

  final Widget? topBanner;
  final Widget? readingAction;
  final Widget? readingBanner;
  final Widget? readingOverlay;

  @override
  State<ConversationWorkspace> createState() => ConversationWorkspaceState();
}

class ConversationWorkspaceState extends State<ConversationWorkspace> {
  int _listRequest = 0;

  /// 列表面板当前是否在展示成员详情（目录与详情互斥）。
  ///
  /// 由列表在每次切换与挂载时报告；工作区只在顶栏操作时读取。
  bool _agentListShowingDetails = false;

  /// 顶栏始终定位到列表，即使右栏正在查看某个成员。
  void openAgentList() {
    if (widget.agentListPanel == null) return;
    setState(() {
      _listRequest++;
      _agentListShowingDetails = false;
      _sidebar!
        ..showingAgentList = true
        ..openPanel(ConversationSidebarPanelKind.agentInfo);
    });
  }

  /// 顶栏开关：列表可见时收起右栏；从成员详情或其他面板点击则显示列表。
  void toggleAgentList() {
    if (widget.agentListPanel == null) return;
    final sidebar = _sidebar!;
    if (sidebar.isPanelOpen(ConversationSidebarPanelKind.agentInfo) &&
        sidebar.showingAgentList &&
        !_agentListShowingDetails) {
      setState(sidebar.collapse);
      return;
    }
    openAgentList();
  }

  void _setAgentListShowingDetails(bool showing) {
    // 只记录事实：下一次顶栏操作时读取，不触发重建。
    _agentListShowingDetails = showing;
  }

  /// 成员行已成功进入本线程：按本次实际布局承接右栏。
  ///
  /// 并排布局保留列表与新的选中标记；覆盖布局（含窄窗浮层）收起右栏，
  /// 即使本线程原先有面板打开。意图由外部稳定 owner 持有，这里只消费。
  void _applyAgentListHandoff(double workspaceWidth) {
    final sidebar = _sidebar!;
    const kind = ConversationSidebarPanelKind.agentInfo;
    final covering =
        workspaceWidth < ConversationWorkspaceShell.sideBySideThreshold ||
        sidebar.layoutModeFor(kind) == ConversationSidebarLayoutMode.expanded;
    if (covering) {
      sidebar.collapse();
    } else {
      sidebar
        ..showingAgentList = true
        ..openPanel(kind);
    }
    _agentListShowingDetails = false;
    final applied = widget.onAgentListHandoffApplied;
    if (applied == null) return;
    // 清除放在帧后：构建期间不改写外部事实源。
    WidgetsBinding.instance.addPostFrameCallback((_) => applied());
  }

  final _localStorage = PageStorageBucket();
  late PageStorageBucket _storage;
  ConversationSidebarState<ConversationWorkspaceFile>? _sidebar;
  ConversationWorkspacePlanHistory? _history;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _storage = PageStorage.maybeOf(context) ?? _localStorage;
    _sidebar ??= _sidebarFor(widget.threadId);
  }

  @override
  void didUpdateWidget(covariant ConversationWorkspace oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.threadId != oldWidget.threadId) {
      _closeTemporaryPanels();
      _sidebar = _sidebarFor(widget.threadId);
    }
  }

  @override
  void dispose() {
    _closeTemporaryPanels();
    super.dispose();
  }

  ConversationSidebarState<ConversationWorkspaceFile> _sidebarFor(
    String threadId,
  ) {
    final id = (ConversationWorkspace, 'sidebar', threadId);
    final existing = _storage.readState(context, identifier: id);
    if (existing is ConversationSidebarState<ConversationWorkspaceFile>) {
      return existing;
    }
    final sidebar = ConversationSidebarState<ConversationWorkspaceFile>();
    _storage.writeState(context, sidebar, identifier: id);
    return sidebar;
  }

  void _closeTemporaryPanels() {
    _sidebar
      ?..closeFile()
      ..closeTemporaryPanel(ConversationSidebarPanelKind.planHistory);
    _history = null;
  }

  void _openFile(ConversationWorkspaceFile file) {
    if (!mounted || !file.isCurrent()) return;
    final sidebar = _sidebar!;
    final previous = sidebar.file;
    final selected =
        previous != null &&
            previous.identity == file.identity &&
            previous.isCurrent()
        ? previous
        : file;
    setState(() => sidebar.openFile(selected));
  }

  void _openHistory(ConversationWorkspacePlanHistory history) {
    if (!mounted || !history.isCurrent()) return;
    final kind = ConversationSidebarPanelKind.planHistory;
    setState(() {
      if (_history?.identity == history.identity) {
        _sidebar!.togglePanel(kind);
      } else {
        _history = history;
        _sidebar!.openTemporaryPanel(kind);
      }
    });
  }

  static double _readingWidth(double width) =>
      (width * 0.48).clamp(360.0, 620.0);

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) =>
        _buildWorkspace(context, constraints.maxWidth),
  );

  Widget _buildWorkspace(BuildContext context, double workspaceWidth) {
    final l10n = context.l10n;
    final sidebar = _sidebar!;
    // 成员行已成功进入本线程：按本次实际布局承接右栏（并排保留、覆盖收起）。
    if (widget.agentListHandoff == widget.threadId &&
        widget.onAgentListHandoffApplied != null) {
      _applyAgentListHandoff(workspaceWidth);
    }
    final hasCurrent = widget.hasCurrentSidebarProjection;
    final plan = hasCurrent ? widget.plan : null;
    final pending = plan?.pending ?? false;
    final history = _history;
    final file = hasCurrent ? sidebar.file : null;
    final workflow = hasCurrent ? widget.workflowPanel : null;
    final task = hasCurrent ? widget.taskPanel : null;
    if (hasCurrent) {
      sidebar.observePlan(
        identity: plan?.identity,
        pending: pending,
        openPending: workspaceWidth >= 701,
      );
    }
    final currentHistory = history != null && history.isCurrent()
        ? history
        : null;

    final entries =
        <ConversationSidebarPanelKind, ConversationSidebarPanelEntry>{};
    Iterable<ConversationSidebarPanelKind> remainingWithout(
      ConversationSidebarPanelKind kind,
    ) => entries.keys.where((other) => other != kind);
    const workflowKind = ConversationSidebarPanelKind.workflow;
    const planKind = ConversationSidebarPanelKind.plan;
    const historyKind = ConversationSidebarPanelKind.planHistory;
    const fileKind = ConversationSidebarPanelKind.file;
    const taskKind = ConversationSidebarPanelKind.todo;
    const agentInfoKind = ConversationSidebarPanelKind.agentInfo;
    final list = sidebar.showingAgentList ? widget.agentListPanel : null;
    final agentInfo = widget.agentInfoPanel;
    entries.addAll({
      if (workflow != null)
        workflowKind: ConversationSidebarPanelEntry(
          kind: workflowKind,
          icon: Icons.account_tree_outlined,
          label: l10n.rightSidebarTabWorkflow,
          tooltip: l10n.workflowGraphPanelTitle,
          defaultWidthBuilder: (w) => (w * 0.36).clamp(360.0, 440.0),
          builder: workflow,
        ),
      if (plan != null)
        planKind: ConversationSidebarPanelEntry(
          kind: planKind,
          pending: pending,
          icon: Icons.description_outlined,
          label: l10n.interactionPlanDetailsTitle,
          badge: plan.badge,
          defaultLayoutMode: ConversationSidebarLayoutMode.split,
          expandedDockBehavior: pending
              ? ConversationExpandedDockBehavior.keepFooterBelow
              : ConversationExpandedDockBehavior.coverAll,
          defaultWidthBuilder: _readingWidth,
          builder: plan.builder,
        ),
      if (hasCurrent && currentHistory != null)
        historyKind: ConversationSidebarPanelEntry(
          kind: historyKind,
          icon: Icons.history,
          label: l10n.rightSidebarTabPlanHistory,
          badge: currentHistory.badge(context),
          dismissTooltip: l10n.rightSidebarClosePlanHistory,
          onDismiss: () => setState(() {
            _history = null;
            sidebar.closeTemporaryPanel(
              historyKind,
              remainingAvailable: remainingWithout(historyKind),
            );
          }),
          defaultWidthBuilder: _readingWidth,
          builder: currentHistory.builder,
        ),
      if (file != null)
        fileKind: ConversationSidebarPanelEntry(
          kind: fileKind,
          icon: Icons.article_outlined,
          label: file.filename,
          tooltip: file.filename,
          onDismiss: () => setState(
            () => sidebar.closeFile(
              remainingAvailable: remainingWithout(fileKind),
            ),
          ),
          defaultWidthBuilder: _readingWidth,
          builder: (_) => KeyedSubtree(
            key: ObjectKey(file),
            child: file.builder(
              () =>
                  mounted &&
                  identical(_sidebar?.file, file) &&
                  file.isCurrent(),
            ),
          ),
        ),
      if (task != null)
        taskKind: ConversationSidebarPanelEntry(
          kind: taskKind,
          icon: Icons.checklist_outlined,
          label: task.label,
          tooltip: task.tooltip,
          badge: task.badge,
          defaultWidthBuilder: (w) => (w * 0.34).clamp(340.0, 420.0),
          builder: task.builder,
        ),
      if (agentInfo != null)
        agentInfoKind: ConversationSidebarPanelEntry(
          kind: agentInfoKind,
          icon: Icons.smart_toy_outlined,
          label: list == null ? l10n.agentInfoCurrent : l10n.settingsAgentsTab,
          defaultWidthBuilder: (w) => (w * 0.42).clamp(380.0, 560.0),
          builder: list == null
              ? agentInfo
              : (context) => KeyedSubtree(
                  key: ValueKey(_listRequest),
                  child: list(context, _setAgentListShowingDetails),
                ),
        ),
    });
    if (history != null && currentHistory == null) {
      _history = null;
      sidebar.closeTemporaryPanel(
        historyKind,
        remainingAvailable: hasCurrent ? entries.keys : null,
      );
    }
    if (hasCurrent) sidebar.reconcileAvailable(entries.keys.toSet());
    final active = sidebar.isOpen ? entries[sidebar.activeKind] : null;
    final availableOrder = entries.keys.toList();
    final hasToggleableSidebar =
        active != null ||
        (hasCurrent && entries.keys.any((kind) => kind != agentInfoKind));
    final controls = ConversationWorkspaceSidebar._(
      isOpen: active != null,
      showingAgentList: list != null && active?.kind == agentInfoKind,
      activeKind: active?.kind,
      openFile: _openFile,
      openPlanHistoryItemId: active?.kind == historyKind
          ? _history?.itemId
          : null,
      openPlanHistory: _openHistory,
      onToggleSidebar: hasToggleableSidebar
          ? () => setState(
              () => sidebar.toggleSidebar(availableOrder: availableOrder),
            )
          : null,
      onTogglePanel: (kind) {
        final entry = entries[kind];
        return entry == null
            ? null
            : () => setState(() {
                if (kind == agentInfoKind && sidebar.showingAgentList) {
                  _agentListShowingDetails = false;
                  sidebar
                    ..showingAgentList = false
                    ..openPanel(kind, defaultMode: entry.defaultLayoutMode);
                } else {
                  sidebar.togglePanel(
                    kind,
                    defaultMode: entry.defaultLayoutMode,
                  );
                }
              });
      },
    );

    const widthId = (ConversationWorkspace, 'sidebar-width');
    return ConversationWorkspaceShell(
      topBanner: widget.topBanner,
      readingArea: widget.readingBuilder(context, controls),
      readingAction: widget.readingAction,
      readingBanner: widget.readingBanner,
      readingOverlay: widget.readingOverlay,
      scrollFooter: pending,
      footerDockBuilder: (context, compact) =>
          widget.footerDockBuilder(context, compact, controls),
      sidebarBuilder: active == null
          ? null
          : (_, presentation) => ConversationRightSidebar(
              entries: entries.values.toList(),
              activeKind: active.kind,
              presentation: presentation,
              onSelectKind: (kind) => setState(
                () => sidebar.openPanel(
                  kind,
                  defaultMode: entries[kind]!.defaultLayoutMode,
                ),
              ),
              onToggleLayoutMode: () => setState(
                () => sidebar.toggleLayoutMode(
                  active.kind,
                  defaultMode: active.defaultLayoutMode,
                ),
              ),
              onCollapse: () => setState(sidebar.collapse),
            ),
      sidebarExpanded:
          active != null &&
          sidebar.layoutModeFor(
                active.kind,
                defaultMode: active.defaultLayoutMode,
              ) ==
              ConversationSidebarLayoutMode.expanded,
      expandedDockBehavior:
          active?.expandedDockBehavior ??
          ConversationExpandedDockBehavior.coverAll,
      sidebarCustomWidth:
          _storage.readState(context, identifier: widthId) as double?,
      sidebarDefaultWidthBuilder: active?.defaultWidthBuilder,
      onSidebarWidthChanged: (width) =>
          _storage.writeState(context, width, identifier: widthId),
      onCollapseSidebar: () => setState(sidebar.collapse),
      statusBar: widget.statusBarBuilder(context, controls),
    );
  }
}
