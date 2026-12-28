part of 'studio_shell.dart';

class _ConversationDirectoryUnavailable extends ConsumerWidget {
  const _ConversationDirectoryUnavailable({required this.threadId, super.key});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final metadata = ref.watch(threadMetadataStoreProvider(threadId));
    return Center(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            metadata.error?.message ??
                context.l10n.conversationDirectoryUnavailable,
          ),
          TextButton(
            key: const ValueKey('conversation-directory-retry'),
            onPressed: metadata.isLoading
                ? null
                : () => unawaited(
                    ref.read(threadMetadataDemandProvider(threadId)).refresh(),
                  ),
            child: Text(context.l10n.sidebarRetry),
          ),
        ],
      ),
    );
  }
}

class _ReadingErrorBanner extends StatelessWidget {
  const _ReadingErrorBanner({required this.message, required this.onRetry});

  final String message;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    return Material(
      color: context.colors.errorContainer,
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Row(
          children: [
            Expanded(child: Text(message)),
            TextButton(
              onPressed: onRetry,
              child: Text(context.l10n.runtimeFatalRetry),
            ),
          ],
        ),
      ),
    );
  }
}

class AgentWorkspacePane extends ConsumerWidget {
  const AgentWorkspacePane({
    required this.threadId,
    this.needsOpen = false,
    this.workspaceKey,
    super.key,
  });

  final String? threadId;
  final bool needsOpen;
  final GlobalKey<ConversationWorkspaceState>? workspaceKey;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final threadId = this.threadId;
    if (threadId == null) return const _StudioStartPage();
    return switch (ref.watch(conversationBackendViewModelProvider(threadId))) {
      ConversationBackendKind.acp => LatestScrollScope(
        key: ValueKey('acp-workspace-$threadId'),
        child: AcpWorkspaceConnector(
          threadId: threadId,
          workspaceKey: workspaceKey,
        ),
      ),
      ConversationBackendKind.loading => const Center(
        key: ValueKey('agent-workspace-loading'),
        child: CircularProgressIndicator(),
      ),
      ConversationBackendKind.unresolved => _ConversationDirectoryUnavailable(
        key: ValueKey('unresolved-workspace-$threadId'),
        threadId: threadId,
      ),
      ConversationBackendKind.native => LatestScrollScope(
        key: ValueKey('native-workspace-$threadId'),
        child: _buildNativeWorkspace(context, ref, threadId),
      ),
    };
  }

  bool Function() _retainFile(WidgetRef ref, String threadId) {
    final conversations = ref.read(anyworkClientProvider).conversations;
    final session = conversations.existingSession(threadId);
    final timeline = ref.read(appGraphProvider).timeline;
    final lease = timeline.lease(threadId);
    // The lease stays active when the timeline row scrolls out of view.
    return () =>
        conversations.visibleThreadId.value == threadId &&
        identical(conversations.existingSession(threadId), session) &&
        lease != null &&
        !lease.isRetired &&
        identical(timeline.lease(threadId), lease);
  }

  bool _canReadHistory(
    WidgetRef ref,
    String threadId,
    PlanHistoryRequest history,
  ) {
    final lease = ref.read(appGraphProvider).timeline.lease(threadId);
    return lease != null &&
        lease.canRead &&
        identical(history.reader?.identity, lease) &&
        history.reader?.generation == lease.generation;
  }

  Widget _buildNativeWorkspace(
    BuildContext context,
    WidgetRef ref,
    String threadId,
  ) {
    final workspaceProvider = conversationWorkspaceProvider(
      threadId,
      needsOpen: needsOpen,
    );
    final workspace = ref.watch(
      workspaceProvider.select(
        (state) => state == null
            ? null
            : (
                pendingPlan: state.activeInteraction?.planConfirmation,
                loadError: state.loadError,
                isLoading: state.isLoading,
              ),
      ),
    );
    if (workspace == null) {
      return Column(
        children: [
          Expanded(child: TimelineConnector(threadId: threadId)),
          const ReturnToLatestButton(),
        ],
      );
    }
    final PlanRuntimeView? planHead = needsOpen
        ? null
        : ref.watch(
            threadSessionStoreProvider(threadId)
                .select((state) => state.meta?.plan),
          );
    final workflow = ref.watch(threadWorkflowRunProvider(threadId));
    final hasWorkflow =
        workflow.isLoading ||
        workflow.hasError ||
        workflow.asData?.value != null;
    final todoProvider = threadTodoProvider(threadId);
    final todoState = needsOpen
        ? const AsyncData<TimelineTodoListUpdate?>(null)
        : ref.watch(todoProvider);
    final todo = todoState.isLoading ? null : todoState.asData?.value;
    final hasTodo = todo != null || todoState.hasError;
    final pendingPlan = workspace.pendingPlan;
    final planIdentity = pendingPlan != null
        ? 'interaction:$threadId:${pendingPlan.interactionId}'
        : planHead == null
        ? null
        : 'plan:$threadId:${planHead.revision}';
    final timelineDisplay = ref
        .watch(timelineViewModelProvider(threadId))
        .asData
        ?.value;
    final l10n = context.l10n;
    const planKind = ConversationSidebarPanelKind.plan;
    const workflowKind = ConversationSidebarPanelKind.workflow;
    const todoKind = ConversationSidebarPanelKind.todo;
    const agentInfoKind = ConversationSidebarPanelKind.agentInfo;
    final showPlanEntry = pendingPlan == null && planHead != null;

    final handoff = ref.watch(agentListHandoffProvider);
    // 回调只使用构建期捕获的 notifier：帧后可能已卸载，不再读 ref。
    final handoffNotifier = ref.read(agentListHandoffProvider.notifier);
    // 目标线程已离开可见选择：未消费的意图不再可能被消费，帧后只清它自己。
    if (handoff != null && handoff != threadId) {
      WidgetsBinding.instance.addPostFrameCallback(
        (_) => handoffNotifier.clearIfMatches(handoff),
      );
    }

    return ConversationWorkspace(
      key: workspaceKey,
      agentListPanel: (_, onShowingDetails) => AgentListPanelConnector(
        threadId: threadId,
        currentDetails: NativeAgentInfoPanelConnector(threadId: threadId),
        onShowingDetails: onShowingDetails,
      ),
      agentListHandoff: handoff,
      onAgentListHandoffApplied: () => handoffNotifier.clearIfMatches(threadId),
      threadId: threadId,
      agentInfoPanel: (_) => NativeAgentInfoPanelConnector(
        key: ValueKey(threadId),
        threadId: threadId,
      ),
      workflowPanel: hasWorkflow
          ? (_) => ThreadWorkflowGraphPanelConnector(
              key: ValueKey('workflow-panel-$threadId'),
              threadId: threadId,
            )
          : null,
      plan: planIdentity == null
          ? null
          : ConversationWorkspacePlan(
              identity: planIdentity,
              badge: PlanDetailStatusBadge(
                status: pendingPlan != null
                    ? PlanDetailStatus.awaitingConfirmation
                    : planDetailStatusFromRuntime(planHead!.state),
              ),
              pending: pendingPlan != null,
              builder: (_) => PlanDetailConnector(
                threadId: threadId,
                identity: planIdentity,
              ),
            ),
      taskPanel: hasTodo
          ? (
              label: l10n.rightSidebarTabTodo,
              tooltip: todo?.explanation?.trim().isNotEmpty == true
                  ? todo!.explanation!.trim()
                  : l10n.timelineTodoListFallback,
              badge: todo == null ? null : TodoCountBadge(todo: todo),
              builder: (_) => switch (todo) {
                final value? => TodoPanel(todo: value),
                null when todoState.isLoading => const Center(
                  child: CircularProgressIndicator(),
                ),
                null => _ReadingErrorBanner(
                  message: todoState.asError!.error.toString(),
                  onRetry: () => ref.invalidate(todoProvider),
                ),
              },
            )
          : null,
      topBanner: needsOpen ? _OpenThreadBanner(threadId: threadId) : null,
      readingBuilder: (_, sidebar) => FileReadingScope.workspace(
        sidebar: sidebar,
        retain: () => _retainFile(ref, threadId),
        child: PlanHistoryScope(
          openItemId: sidebar.openPlanHistoryItemId,
          onOpen: (history) {
            final reader = history.reader;
            if (reader == null) return;
            sidebar.openPlanHistory(
              ConversationWorkspacePlanHistory(
                identity: (
                  ObjectKey(reader.identity),
                  reader.generation,
                  history.itemId,
                ),
                itemId: history.itemId,
                isCurrent: () => _canReadHistory(ref, threadId, history),
                badge: (context) {
                  final (label, icon, tone) = history.decision.presentation(
                    context,
                  );
                  return TimelineInteractionStatusPill(
                    label: label,
                    icon: icon,
                    tone: tone,
                  );
                },
                builder: (_) => PlanHistoryConnector(
                  key: ObjectKey(history),
                  identity: 'history:$threadId:${history.itemId}',
                  request: history,
                ),
              ),
            );
          },
          child: TimelineConnector(
            threadId: threadId,
            planConfirmation: pendingPlan,
            planExpanded: sidebar.isPanelOpen(planKind),
            onPlanToggle: pendingPlan == null
                ? null
                : sidebar.onTogglePanel(planKind),
          ),
        ),
      ),
      readingAction: const ReturnToLatestButton(),
      readingBanner: switch (workspace.loadError) {
        final error? => _ReadingErrorBanner(
          message: error,
          onRetry: () =>
              ref.read(timelineSessionOwnerProvider).refresh(threadId),
        ),
        null => null,
      },
      readingOverlay: workspace.isLoading
          ? StudioWorkspaceLoading(
              key: const ValueKey('agent-workspace-loading'),
              hasContent:
                  timelineDisplay != null &&
                  timelineDisplay.threadId == threadId &&
                  timelineDisplay.generation > 0,
            )
          : null,
      footerDockBuilder: (_, compact, _) => _Footer(
        threadId: threadId,
        compact: compact,
        contentKey: StudioDriverKeys.workspaceFooterScroll,
      ),
      statusBarBuilder: (_, sidebar) => ThreadStatusConnector(
        threadId: threadId,
        showAgentInfoEntry: true,
        agentInfoSelected:
            !sidebar.showingAgentList && sidebar.isPanelOpen(agentInfoKind),
        onToggleAgentInfo: sidebar.onTogglePanel(agentInfoKind),
        showTodo: hasTodo,
        todoExpanded: sidebar.isPanelOpen(todoKind),
        onToggleTodo: sidebar.onTogglePanel(todoKind),
        workflowExpanded: sidebar.isPanelOpen(workflowKind),
        onToggleWorkflow: sidebar.onTogglePanel(workflowKind),
        showPlanEntry: showPlanEntry,
        planExpanded: sidebar.isPanelOpen(planKind),
        onOpenPlan: showPlanEntry ? sidebar.onTogglePanel(planKind) : null,
        hasSidebarPanels: sidebar.hasPanels,
        sidebarOpen: sidebar.isOpen,
        onToggleSidebar: sidebar.onToggleSidebar,
      ),
    );
  }
}

/// 已选中但尚未打开的会话：显式打开入口。
///
/// 此处不读取会话状态、不打开 history 数据库、不加载历史（§6.1）。用户点击“打开会话”
/// （或在输入区输入/提交、滚动历史）才会激活会话；打开只恢复当前状态与订阅，不自动
/// 续跑模型/工具执行。
class _OpenThreadBanner extends ConsumerWidget {
  const _OpenThreadBanner({required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    return ColoredBox(
      key: StudioDriverKeys.unopenedThread,
      color: context.colors.surfaceContainer,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 7),
        child: Row(
          children: [
            Tooltip(
              message: context.l10n.threadUnopenedTitle,
              child: Icon(
                Icons.play_circle_outline,
                size: 18,
                color: context.colors.onSurfaceVariant,
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Text(
                context.l10n.threadUnopenedBody,
                style: Theme.of(context).textTheme.labelSmall
                    ?.copyWith(color: context.colors.onSurfaceVariant),
              ),
            ),
            KeyedSubtree(
              key: StudioDriverKeys.openSelectedThread,
              child: FilledButton(
                key: StudioDriverKeys.openThread(threadId),
                onPressed: () => unawaited(
                  ref
                      .read(anyworkClientProvider)
                      .directoryCommands
                      .selectThread(threadId),
                ),
                child: Text(context.l10n.threadOpenAction),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _StudioStartPage extends ConsumerWidget {
  const _StudioStartPage();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final workspaceId = ref.watch(
      selectionStoreProvider.select((selection) => selection.selectedProjectId),
    );
    final project = ref
        .watch(projectStoreProvider)
        .projects
        ?.values
        .where((project) => project.id == workspaceId)
        .firstOrNull;
    final preparationState = ref.watch(_standalonePreparationStateProvider);
    void retryStandalonePreparation() {
      unawaited(
        ref
            .read(anyworkClientProvider)
            .directoryCommands
            .beginStandaloneThread()
            .catchError((Object _) {}),
      );
    }

    Widget failureView(String error) => _StandalonePreparationFailureView(
      message: context.l10n.sidebarStandalonePrepareFailed(error),
      onRetry: retryStandalonePreparation,
    );

    if (project == null) {
      return Scaffold(
        key: StudioDriverKeys.startPage,
        backgroundColor: context.colors.surface,
        body: Center(
          child: SingleChildScrollView(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                const CircularProgressIndicator(),
                if (preparationState.error case final error?)
                  failureView(error),
              ],
            ),
          ),
        ),
      );
    }
    return Scaffold(
      key: StudioDriverKeys.startPage,
      backgroundColor: context.colors.surface,
      body: LayoutBuilder(
        builder: (context, constraints) {
          return SingleChildScrollView(
            child: ConstrainedBox(
              constraints: BoxConstraints(minHeight: constraints.maxHeight),
              child: Center(
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 24,
                    vertical: 32,
                  ),
                  child: ConstrainedBox(
                    constraints: const BoxConstraints(maxWidth: 760),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        if (preparationState.error case final error?)
                          failureView(error),
                        Text(
                          context.l10n.startPageWelcome,
                          textAlign: TextAlign.center,
                          style: Theme.of(context).textTheme.headlineSmall
                              ?.copyWith(
                                color: context.colors.onSurface,
                                fontWeight: FontWeight.w600,
                              ),
                        ),
                        const SizedBox(height: 28),
                        Composer(
                          target: ComposerTarget.start(workspaceId: project.id),
                          onAddProject: () =>
                              unawaited(showAddProjectDialog(context)),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          );
        },
      ),
    );
  }
}

class _StandalonePreparationFailureView extends StatelessWidget {
  const _StandalonePreparationFailureView({
    required this.message,
    required this.onRetry,
  });

  final String message;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    return Padding(
      key: StudioDriverKeys.standalonePreparationFailure,
      padding: const EdgeInsets.only(bottom: 16),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            message,
            key: StudioDriverKeys.standalonePreparationFailureMessage,
            textAlign: TextAlign.center,
            style: TextStyle(color: context.colors.error),
          ),
          const SizedBox(height: 8),
          FilledButton.icon(
            key: StudioDriverKeys.standalonePreparationRetry,
            onPressed: onRetry,
            icon: const Icon(Icons.refresh),
            label: Text(context.l10n.sidebarNewSession),
          ),
        ],
      ),
    );
  }
}
