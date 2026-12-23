import 'dart:async';

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart' show CostSummary, StudioAgentView;
import 'package:anywork_client/statistics.dart'
    show AgentStatisticsFound, AgentStatisticsPage, HistoryQuery, UsageCosts;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import '../../../platform/external_url_launcher.dart';
import '../../../presentation/providers/agent_statistics_providers.dart';
import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/mcp_store.dart';
import '../../../shared/resource_labels.dart';
import '../../../shared/billing/cost_overview.dart';
import '../../../presentation/providers/project_store.dart';
import '../../../presentation/providers/thread_directory_store.dart';
import '../../../presentation/providers/thread_session_store.dart';
import '../../../shared/studio_markdown.dart';
import '../../conversation/acp/view_models/acp_session_view_model.dart'
    show formatAcpError;
import '../../conversation/timeline/connectors/timeline_media_connector.dart';
import '../agent_info_views.dart';
import '../view_models/agent_info_view_model.dart';
import '../widgets/agent_statistics_history_dialog.dart';

typedef AgentInfoStopAction = Future<void> Function();

AcpRunIdView? _normalCompletedRun(AcpCompletedRunView? completed) {
  if (completed == null || completed.localStop != null) return null;
  if (completed.result case AcpSuccessView<AcpPromptResponseView>(:final value)
      when value.stopReason == AcpStopReasonView.endTurn) {
    return completed.run;
  }
  return null;
}

AgentInfoStopAction? acpAgentInfoStopOperation({
  required AcpAgentInfoSnapshot snapshot,
  required AcpSessionTargetView target,
  required AcpSessionTargetView observedTarget,
  required AcpRunIdView? activeRun,
  required AcpCompletedRunView? completedRun,
  required Future<void> Function(AcpInterruptRequestView request) interrupt,
}) {
  if (activeRun != null) return null;
  final run = _normalCompletedRun(completedRun);
  final sequence = snapshot.latestTurnHostState?.runSequence;
  if (target != observedTarget ||
      snapshot.connectionStatus != 'parked' ||
      run == null ||
      sequence == null ||
      BigInt.from(sequence) != run.sequence) {
    return null;
  }
  return () => interrupt(AcpInterruptRequestView(target: target, run: run));
}

class NativeAgentInfoPanelConnector extends ConsumerWidget {
  const NativeAgentInfoPanelConnector({required this.threadId, super.key});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final client = ref.watch(anyworkClientProvider);
    final metadata = ref.watch(
      threadSessionStoreProvider(threadId).select(nativeAgentInfoMetadata),
    );
    final activity = ref.watch(
      threadSessionStoreProvider(threadId).select((state) => state.activity),
    );
    final sessionId = ref.watch(
      threadMetadataStoreProvider(threadId)
          .select((state) => state.frame?.row?.sessionId),
    );
    final agents = sessionId == null
        ? null
        : ref.watch(sessionAgentsProvider(sessionId))?.value;
    return _AgentInfoQuery(
      threadId: threadId,
      request: (client, threadId, metadata),
      read: () => client.readThreadAgentInfo(threadId),
      costDetails: _AgentCostDetails(threadId: threadId, native: true),
      present: (snapshot) => nativeAgentInfoViewData(snapshot, context.l10n),
      backgroundTasks: nativeAgentBackgroundTasks(activity),
      runningChildThreads: nativeAgentRunningChildThreads(
        threadId: threadId,
        agents: agents?.values ?? const <StudioAgentView>[],
      ),
      onSelectChildThread: (targetThreadId) =>
          unawaited(client.directoryCommands.selectThread(targetThreadId)),
    );
  }
}

class AcpAgentInfoPanelConnector extends ConsumerWidget {
  const AcpAgentInfoPanelConnector({
    required this.threadId,
    required this.metadata,
    super.key,
  });

  final String threadId;
  final AcpAgentInfoMetadata metadata;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final target =
        metadata.target ??
        ref.watch(
          threadMetadataStoreProvider(threadId).select((state) {
            final row = state.frame?.row;
            if (row == null) return null;
            // The read API accepts directory identity when there is no resident
            // materialization. A live read must carry the original instance.
            return AcpSessionTargetView(
              sessionId: row.sessionId,
              agentId: row.agentId,
              threadId: row.threadId,
              instance: BigInt.zero,
            );
          }),
        );
    if (target == null) return const AgentInfoPanelView();
    final client = ref.watch(anyworkClientProvider);
    return _AgentInfoQuery(
      threadId: threadId,
      request: (client, target, metadata),
      read: () => client.acpSessions.readAgentInfo(target),
      stop: (snapshot) => acpAgentInfoStopOperation(
        snapshot: snapshot,
        target: target,
        observedTarget: metadata.target ?? target,
        activeRun: metadata.activeRun,
        completedRun: metadata.completedRun,
        interrupt: client.acpSessions.interrupt,
      ),
      costDetails: _AgentCostDetails(threadId: threadId),
      present: (snapshot) => acpAgentInfoViewData(snapshot, context.l10n),
    );
  }
}

class _AgentInfoQuery<T extends Object> extends ConsumerStatefulWidget {
  const _AgentInfoQuery({
    required this.threadId,
    required this.request,
    required this.read,
    required this.present,
    this.stop,
    this.backgroundTasks = const [],
    this.runningChildThreads = const [],
    this.onSelectChildThread,
    this.costDetails,
  });

  final Widget? costDetails;
  final String threadId;
  final Object request;
  final Future<T> Function() read;
  final AgentInfoStopAction? Function(T snapshot)? stop;
  final AgentInfoViewData Function(T) present;
  final List<AgentBackgroundTaskViewData> backgroundTasks;
  final List<AgentRunningChildThreadViewData> runningChildThreads;
  final ValueChanged<String>? onSelectChildThread;

  @override
  ConsumerState<_AgentInfoQuery<T>> createState() => _AgentInfoQueryState<T>();
}

class _AgentInfoQueryState<T extends Object>
    extends ConsumerState<_AgentInfoQuery<T>> {
  Future<T>? _result;
  bool _stopInProgress = false;
  Object? _stopError;

  @override
  void didUpdateWidget(covariant _AgentInfoQuery<T> oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.request != oldWidget.request) {
      _result = null;
      _stopInProgress = false;
      _stopError = null;
    }
  }

  void _reload() {
    setState(() {
      _result = null;
    });
  }

  Future<void> _stop(AgentInfoStopAction operation) async {
    if (_stopInProgress) return;
    final request = widget.request;
    setState(() => _stopInProgress = true);
    try {
      await operation();
      if (mounted && widget.request == request) {
        _stopError = null;
        _reload();
      }
    } catch (error) {
      if (mounted && widget.request == request) {
        setState(() => _stopError = error);
      }
    } finally {
      if (mounted && widget.request == request) {
        setState(() => _stopInProgress = false);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    // Join only the visible thread's existing MCP facts. A location update
    // must not restart the on-demand agent information request.
    final mcp = ref.watch(threadMcpProvider(widget.threadId)).value;
    final read = _result ??= Future.sync(widget.read);
    // FutureBuilder ignores completions from retired futures and from a
    // disposed panel. Waiting never displays the previous request's snapshot.
    return FutureBuilder<T>(
      future: read,
      builder: (context, result) {
        if (result.connectionState != ConnectionState.done) {
          return AgentInfoPanelView(
            backgroundTasks: widget.backgroundTasks,
            runningChildThreads: widget.runningChildThreads,
            onSelectChildThread: widget.onSelectChildThread,
          );
        }
        if (result.error case final error?) {
          return AgentInfoPanelView(
            errorMessage: formatAcpError(error),
            onRetry: _reload,
            backgroundTasks: widget.backgroundTasks,
            runningChildThreads: widget.runningChildThreads,
            onSelectChildThread: widget.onSelectChildThread,
          );
        }
        final snapshot = result.requireData;
        final stop = widget.stop?.call(snapshot);
        return AgentInfoPanelView(
          data: widget.present(snapshot),
          mcpLabels: {
            if (mcp != null && mcp.active)
              for (final server in mcp.servers)
                server.id: ResourceLabel.mcp(
                  server.effectiveSource,
                  server.executionLocation,
                ),
          },
          errorMessage: _stopError == null ? null : formatAcpError(_stopError!),
          costDetails: widget.costDetails,
          onStop: stop == null ? null : () => unawaited(_stop(stop)),
          stopInProgress: _stopInProgress,
          onRefresh: _reload,
          backgroundTasks: widget.backgroundTasks,
          runningChildThreads: widget.runningChildThreads,
          onSelectChildThread: widget.onSelectChildThread,
          isSafeLink: (url) => safeExternalWebUrl(url) != null,
          onOpenLink: (raw) => openSafeExternalWebUrl(
            context,
            ref.read(externalUrlLauncherProvider),
            raw,
            isActive: () => _result == read,
          ),
          imageBuilder: (_, url) => TimelineRemoteImageConnector(url: url),
        );
      },
    );
  }
}

class _AgentCostDetails extends ConsumerWidget {
  const _AgentCostDetails({required this.threadId, this.native = false});

  final String threadId;
  final bool native;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final agentKey = ref.watch(agentKeyForThreadProvider(threadId));
    final stats = ref.watch(
      agentStatisticsStateProvider(threadId).select((state) {
        final snapshot = state?.snapshot;
        if (snapshot == null) return null;
        return (
          costs: snapshot.costs,
          admissionGaps: snapshot.health.admissionGaps,
        );
      }),
    );
    final costs = stats?.costs;
    final admissionGaps = stats?.admissionGaps ?? const [];
    final hasCosts = costs != null && costs != CostSummary.empty;
    if (!hasCosts && admissionGaps.isEmpty && agentKey == null) {
      return const SizedBox.shrink();
    }
    final pricing = native && hasCosts
        ? ref.watch(
            threadSessionStoreProvider(threadId)
                .select((state) => state.meta?.usage.pricing),
          )
        : null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (hasCosts) ...[
          CostDetails(
            costs: costs,
            standardCacheSavings: pricing?.standard.cacheSavings ?? const [],
            actualCacheSavings: pricing?.actual.cacheSavings ?? const [],
          ),
          ExpansionTile(
            tilePadding: EdgeInsets.zero,
            title: Text(context.l10n.costLatestCall),
            children: [_LatestCallCosts(threadId: threadId)],
          ),
        ],
        if (agentKey != null)
          TextButton.icon(
            onPressed: () => unawaited(
              showAgentStatisticsHistoryDialog(
                context,
                agent: agentKey,
                admissionGaps: admissionGaps,
              ),
            ),
            icon: const Icon(Icons.troubleshoot_outlined, size: 16),
            label: Text(context.l10n.statsHistoryDiagnostics),
          ),
      ],
    );
  }
}

final _latestCallCostsProvider = FutureProvider.autoDispose
    .family<UsageCosts?, String>((ref, threadId) async {
      final agent = ref.watch(agentKeyForThreadProvider(threadId));
      if (agent == null) return null;
      ref.watch(
        agentStatisticsStateProvider(threadId)
            .select((state) => state?.snapshot?.lastCompleted?.recordId),
      );
      final result = await ref
          .watch(agentStatisticsRepositoryProvider)
          .queryHistory(agent, HistoryQuery(limit: 1));
      if (result case AgentStatisticsFound<AgentStatisticsPage>(:final value)) {
        return value.items.firstOrNull?.observation.costs;
      }
      return null;
    });

class _LatestCallCosts extends ConsumerWidget {
  const _LatestCallCosts({required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(_latestCallCostsProvider(threadId));
    return state.when(
      data: (costs) => costs == null
          ? Text(context.l10n.costNoRecords)
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                UsageCostDetails(
                  label: context.l10n.costStandard,
                  assessment: costs.standard,
                ),
                UsageCostDetails(
                  label: context.l10n.costActual,
                  assessment: costs.actual,
                ),
              ],
            ),
      loading: () => const LinearProgressIndicator(),
      error: (_, _) => Text(context.l10n.costReadFailed),
    );
  }
}
