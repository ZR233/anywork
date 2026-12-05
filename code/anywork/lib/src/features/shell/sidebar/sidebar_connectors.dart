import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter/foundation.dart' show listEquals, setEquals;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/cost_ledger_provider.dart';
import '../../../presentation/providers/session_costs_store.dart';
import '../../../shared/billing/cost_overview.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../presentation/providers/observe_client.dart';
import '../../../presentation/providers/thread_directory_store.dart';
import '../../../presentation/providers/use_client_resource.dart';
import '../shell_view.dart';
import 'sidebar_directory_owner.dart';
import 'sidebar_views.dart';

void _refreshObservation(Future<void> refresh, String identity) {
  unawaited(
    refresh.catchError((Object error, StackTrace stack) {
      FlutterError.reportError(
        FlutterErrorDetails(
          exception: error,
          stack: stack,
          library: 'sidebar observation',
          context: ErrorDescription('refreshing $identity'),
        ),
      );
    }),
  );
}

typedef _WorkspaceGroupPage = (DirectoryQuery, DirectoryWindow);

final _workspaceGroupDemandProvider = Provider.autoDispose
    .family<DirectoryObservation<ThreadDirectoryFrame>, _WorkspaceGroupPage>((
      ref,
      page,
    ) {
      final client = ref.watch(anyworkClientProvider);
      return useClientResource(
        ref,
        () => client.threadDirectory.observeThreads(page.$1, page.$2),
        owner: 'sidebar-workspace-groups',
      );
    });

final _workspaceGroupStateProvider = Provider.autoDispose
    .family<
      DirectoryObservationState<ThreadDirectoryFrame>,
      _WorkspaceGroupPage
    >((ref, page) {
      final demand = ref.watch(_workspaceGroupDemandProvider(page));
      return observeClient(ref, demand.state, (_) => ref.invalidateSelf());
    });

/// A bounded page of workspace groups from the same directory owner as rows.
class SidebarWorkspaceGroups extends ConsumerStatefulWidget {
  const SidebarWorkspaceGroups({
    super.key,
    required this.selection,
    required this.pinnedWorkspaceIds,
    required this.projectOrder,
    required this.builder,
    required this.onPageChanged,
  });

  final SidebarQuerySelection selection;
  final Iterable<String> pinnedWorkspaceIds;
  final List<String> projectOrder;
  final Widget Function(List<String>) builder;
  final VoidCallback onPageChanged;

  DirectoryQuery get query => DirectoryQuery.withThreadIds(
    search: selection.search,
    archived: selection.archived,
    filter: selection.filter,
    groupByWorkspace: true,
    pinnedWorkspaceIds: pinnedWorkspaceIds,
  );

  @override
  ConsumerState<SidebarWorkspaceGroups> createState() =>
      _SidebarWorkspaceGroupsState();
}

class _SidebarWorkspaceGroupsState
    extends ConsumerState<SidebarWorkspaceGroups> {
  final _boundaries = <String>[];

  @override
  void didUpdateWidget(SidebarWorkspaceGroups oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.query != widget.query ||
        !listEquals(oldWidget.projectOrder, widget.projectOrder)) {
      _boundaries.clear();
    }
  }

  void _changePage(VoidCallback change) {
    setState(change);
    widget.onPageChanged();
  }

  @override
  Widget build(BuildContext context) {
    final page = (
      widget.query,
      DirectoryWindow(before: _boundaries.lastOrNull, limit: 12),
    );
    final state = ref.watch(_workspaceGroupStateProvider(page));
    final frame = state.frame;
    final error = state.error;
    final next = frame?.nextCursor;
    final material = MaterialLocalizations.of(context);
    return SliverMainAxisGroup(
      slivers: [
        if (_boundaries.isNotEmpty || next != null)
          SliverToBoxAdapter(
            child: Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                IconButton(
                  key: const ValueKey('sidebar-workspaces-previous'),
                  tooltip: material.previousPageTooltip,
                  onPressed: _boundaries.isEmpty
                      ? null
                      : () => _changePage(_boundaries.removeLast),
                  icon: const Icon(Icons.chevron_left),
                ),
                IconButton(
                  key: const ValueKey('sidebar-workspaces-next'),
                  tooltip: material.nextPageTooltip,
                  onPressed: next == null
                      ? null
                      : () => _changePage(() => _boundaries.add(next)),
                  icon: const Icon(Icons.chevron_right),
                ),
              ],
            ),
          ),
        if (frame != null) widget.builder(frame.workspaceIds),
        if (error != null)
          SliverToBoxAdapter(
            child: ListTile(
              title: Text(error.toString()),
              trailing: TextButton(
                onPressed: () => _refreshObservation(
                  ref.read(_workspaceGroupDemandProvider(page)).refresh(),
                  'sidebar workspace groups',
                ),
                child: Text(context.l10n.sidebarRetry),
              ),
            ),
          )
        else if (frame == null)
          const SliverToBoxAdapter(child: LinearProgressIndicator()),
      ],
    );
  }
}

/// This boundary owns one project's structural demands, never row content.
class SidebarProjectConnector extends ConsumerStatefulWidget {
  const SidebarProjectConnector({
    super.key,
    required this.projectId,
    required this.selection,
    required this.builder,
    required this.empty,
  });

  final String projectId;
  final SidebarQuerySelection selection;
  final Widget empty;
  final Widget Function(
    StudioProject project,
    SidebarProjectStructure structure,
  )
  builder;

  @override
  ConsumerState<SidebarProjectConnector> createState() =>
      _SidebarProjectConnectorState();
}

class _SidebarProjectConnectorState
    extends ConsumerState<SidebarProjectConnector> {
  AnyworkClient? _client;
  SidebarDirectoryOwner? _owner;

  @override
  Widget build(BuildContext context) {
    final client = ref.watch(anyworkClientProvider);
    if (!identical(client, _client)) {
      _owner?.dispose();
      _client = client;
      _owner = SidebarDirectoryOwner(
        observeThreads: client.threadDirectory.observeThreads,
        onCloseError: (failure) => FlutterError.reportError(
          FlutterErrorDetails(
            exception: failure.error,
            stack: failure.stackTrace,
            library: 'sidebar project structure',
            context: ErrorDescription(
              'releasing ${failure.workspaceId}/${failure.group.name} '
              '${failure.query}/${failure.window}',
            ),
          ),
        ),
      );
    }
    final project = ref.watch(sidebarProjectViewProvider(widget.projectId));
    if (project == null) {
      _owner!.configure(const [], widget.selection);
      return widget.empty;
    }
    final owner = _owner!;
    owner.configure(
      [project],
      widget.selection,
      pinnedThreadIds: ref.watch(
        shellGeneralProvider.select((general) => general.pinnedThreadIds),
      ),
    );
    final recoveryIssue = ref.watch(sidebarRecoveryIssueProvider(project.id));
    return ListenableBuilder(
      listenable: owner,
      builder: (context, _) {
        final id = project.id;
        return widget.builder(
          project,
          SidebarProjectStructure(
            window: owner.windows[id] ?? SidebarWindow(),
            pinnedWindow: owner.pinnedWindows[id],
            recoveryIssue: recoveryIssue,
            onLoadPage: () => owner.more(id),
            onRetry: () =>
                _refreshObservation(owner.refresh(id), 'project $id'),
            onFirstPage: () => owner.first(id),
            onRetryPinned: () => _refreshObservation(
              owner.refreshPinned(id),
              'pinned project $id',
            ),
          ),
        );
      },
    );
  }

  @override
  void dispose() {
    _owner?.dispose();
    super.dispose();
  }
}

final _threadRemovalPendingProvider = Provider.autoDispose<Set<String>>((ref) {
  final commands = ref.watch(anyworkClientProvider).threadCommands;
  final pending = commands.pendingThreadRemovals;
  observeClient(ref, commands.source, (_) {
    if (!setEquals(pending, commands.pendingThreadRemovals)) {
      ref.invalidateSelf();
    }
  });
  return pending;
});

/// Stable thread identity is the only source of this row's content.
class SidebarThreadConnector extends ConsumerWidget {
  const SidebarThreadConnector({
    super.key,
    required this.threadId,
    required this.project,
    required this.hostApps,
    required this.onSelect,
    required this.onAction,
    this.touchMode = false,
    this.archived = false,
  });

  final String threadId;
  final StudioProject project;
  final SidebarHostApps hostApps;
  final ValueChanged<SessionDirectoryRow> onSelect;
  final void Function(SessionDirectoryRow row, SidebarThreadAction action)
  onAction;
  final bool touchMode;
  final bool archived;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final view = ref.watch(sidebarThreadViewProvider(threadId));
    final removalPending = ref.watch(
      _threadRemovalPendingProvider.select(
        (pending) => pending.contains(threadId),
      ),
    );
    final row = view.metadata.frame?.row;
    return SidebarThreadContent(
      threadId: threadId,
      row: row,
      loading: view.metadata.isLoading,
      loaded: view.metadata.frame != null,
      error: view.metadata.error?.toString(),
      onRetry: () => _refreshObservation(
        ref.read(threadMetadataDemandProvider(threadId)).refresh(),
        'thread $threadId',
      ),
      rowBuilder: (row) => SidebarThreadRow(
        row: row,
        project: project,
        selected: view.selected,
        pinned: view.pinned,
        recoveryIssue: view.recoveryIssue,
        hostApps: hostApps,
        touchMode: touchMode,
        archived: archived,
        removalPending: removalPending,
        costDetailsBuilder: row.parentAgentId != null
            ? null
            : (_, compact) => _SidebarSessionCostDetails(
                key: ValueKey((row.sessionId, archived)),
                sessionId: row.sessionId,
                archived: archived,
                compact: compact,
              ),
        onSelect: () => onSelect(row),
        onAction: (action) => onAction(row, action),
      ),
    );
  }
}

class _SidebarSessionCostDetails extends ConsumerWidget {
  const _SidebarSessionCostDetails({
    super.key,
    required this.sessionId,
    required this.archived,
    required this.compact,
  });

  final String sessionId;
  final bool archived;
  final bool compact;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (archived) {
      final ledger = ref.watch(
        costLedgerProvider((
          sessionId: sessionId,
          startUtc: null,
          endUtc: null,
          groupBy: UsageCostGroupBy.account,
        )),
      );
      if (ledger.hasError) return _costSection(context, readFailed: true);
      final projection = ledger.value;
      if (projection == null) return _costSection(context, loading: true);
      return _costSection(
        context,
        costs: projection.costs,
        pending: projection.health.statisticsPending,
        gap: projection.health.statisticsGap,
        readFailed: projection.health.readFailed,
      );
    }
    final clock = ref.watch(visibleSessionCostsProvider(sessionId));
    final state = clock.value;
    final failed = clock.sync.phase == DomainSyncPhase.failed;
    return _costSection(
      context,
      costs: state == null ? null : state.cost?.costs ?? CostSummary.empty,
      loading: state == null && !failed,
      pending: state?.statisticsPending ?? false,
      gap: state?.statisticsGap ?? false,
      readFailed: failed || (state?.readFailed ?? false),
    );
  }

  Widget _costSection(
    BuildContext context, {
    CostSummary? costs,
    bool loading = false,
    bool pending = false,
    bool gap = false,
    bool readFailed = false,
  }) {
    final labels = ledgerHealthLabels(
      context,
      pending: pending,
      gap: gap,
      readFailed: readFailed,
    );
    final hasCosts = costs != null && costs != CostSummary.empty;
    if (!hasCosts && labels.isEmpty && !loading) return const SizedBox.shrink();
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        const Divider(),
        if (loading)
          LinearProgressIndicator(semanticsLabel: context.l10n.statusCost),
        if (hasCosts) CostDetails(costs: costs, compact: compact),
        for (final label in labels) Text(label),
      ],
    );
  }
}
