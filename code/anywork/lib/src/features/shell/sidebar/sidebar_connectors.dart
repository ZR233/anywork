import '../../../presentation/providers/use_client_resource.dart';

import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/cost_ledger_provider.dart';
import '../../../presentation/providers/session_costs_store.dart';
import '../../../shared/billing/cost_overview.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../presentation/providers/observe_client.dart';
import '../../../presentation/providers/thread_directory_store.dart';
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

/// This boundary owns one project's structural demands, never row content.
class SidebarProjectConnector extends ConsumerStatefulWidget {
  const SidebarProjectConnector({
    super.key,
    required this.projectId,
    required this.selection,
    required this.builder,
  });

  final String projectId;
  final SidebarQuerySelection selection;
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
      return const SliverToBoxAdapter();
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

final _threadRemovalPendingProvider = Provider.autoDispose.family<bool, String>(
  (ref, threadId) {
    final commands = ref.watch(anyworkClientProvider).threadCommands;
    final pending = commands.isThreadRemovalPending(threadId);
    observeClient(ref, commands.source, (_) {
      if (pending != commands.isThreadRemovalPending(threadId)) {
        ref.invalidateSelf();
      }
    });
    return pending;
  },
);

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
    final removalPending = ref.watch(_threadRemovalPendingProvider(threadId));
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
            : (_) => _SidebarSessionCostDetails(
                key: ValueKey((row.sessionId, archived)),
                sessionId: row.sessionId,
                archived: archived,
              ),
        onSelect: () => onSelect(row),
        onAction: (action) => onAction(row, action),
      ),
    );
  }
}

// Only a mounted detail requests a lease. The Client shares its topic with selection.
final _visibleSessionCostsProvider = Provider.autoDispose
    .family<CanonicalClockState<SessionCostsStateView>, String>((
      ref,
      sessionId,
    ) {
      final client = ref.watch(anyworkClientProvider);
      useClientResource(
        ref,
        () => client.channels.acquireSessionCosts(sessionId),
        owner: 'sidebar-session-costs:$sessionId',
      );
      return ref.watch(sessionCostsStoreProvider(sessionId));
    });

class _SidebarSessionCostDetails extends ConsumerWidget {
  const _SidebarSessionCostDetails({
    super.key,
    required this.sessionId,
    required this.archived,
  });

  final String sessionId;
  final bool archived;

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
    final clock = ref.watch(_visibleSessionCostsProvider(sessionId));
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
        if (hasCosts) CostDetails(costs: costs),
        for (final label in labels) Text(label),
      ],
    );
  }
}
