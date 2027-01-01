import 'dart:async';

import 'package:anywork_client/accounts.dart'
    show AcpAccountIdentity, NativeAccountIdentity;
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart' show CostSummary;
import 'package:anywork_client/statistics.dart'
    show AgentStatisticsFound, AgentStatisticsPage, HistoryQuery, UsageCosts;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import '../../../platform/external_url_launcher.dart';
import '../../../presentation/providers/agent_statistics_providers.dart';
import '../../../presentation/providers/account_domains.dart';
import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/mcp_store.dart';
import '../../../shared/resource_labels.dart';
import '../../../shared/billing/cost_overview.dart';
import '../../../presentation/providers/thread_directory_store.dart';
import '../../../presentation/providers/thread_session_store.dart';
import '../../../shared/studio_markdown.dart';
import '../../conversation/acp/view_models/acp_session_view_model.dart'
    show formatAcpError;
import '../../conversation/timeline/connectors/timeline_media_connector.dart';
import '../agent_info_views.dart';
import '../view_models/agent_info_view_model.dart';
import '../widgets/agent_statistics_history_dialog.dart';
import '../../../presentation/providers/recovery_store.dart';
import '../view_models/agent_list_handoff.dart';
import '../view_models/subagent_list_view_model.dart';
import 'agent_directory.dart';

typedef AgentInfoStopAction = Future<void> Function();

AgentInfoStopAction? acpAgentInfoStopOperation({
  required AcpAgentInfoSnapshot snapshot,
  required AcpSessionTargetView target,
  required AcpSessionTargetView observedTarget,
  required Future<void> Function(AcpInterruptRequestView request) interrupt,
}) {
  final run = snapshot.activity.stoppableRun;
  if (target != observedTarget ||
      target.instance == BigInt.zero ||
      snapshot.connectionStatus != 'ready' ||
      run == null) {
    return null;
  }
  return () => interrupt(AcpInterruptRequestView(target: target, run: run));
}

class NativeAgentInfoPanelConnector extends StatelessWidget {
  const NativeAgentInfoPanelConnector({required this.threadId, super.key});

  final String threadId;

  @override
  Widget build(BuildContext context) => _NativeDetails(threadId: threadId);
}

class AgentListPanelConnector extends ConsumerWidget {
  const AgentListPanelConnector({
    required this.threadId,
    required this.currentDetails,
    this.onShowingDetails,
    super.key,
  });

  final String threadId;
  final Widget currentDetails;

  /// 列表在目录与成员详情之间切换时通知工作区（顶栏开关据此区分两者）。
  final ValueChanged<bool>? onShowingDetails;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final provider = subagentListViewModelProvider(threadId);
    final snapshot = ref.watch(provider);
    if (snapshot == null || snapshot.data.isEmpty) {
      return Center(child: Text(context.l10n.conversationDirectoryUnavailable));
    }
    return AgentDirectory(
      key: ValueKey(threadId),
      snapshot: snapshot,
      recoveryIssues:
          ref.watch(recoveryStoreProvider).value?.values ?? const [],
      currentDetails: currentDetails,
      childDetails: _memberDetails,
      onShowingDetails: onShowingDetails,
      onOpen: (id) async {
        // 命令返回时本连接器可能已随线程切换卸载：
        // 先取稳定 owner，之后不再读 ref。
        final client = ref.read(anyworkClientProvider);
        final handoff = ref.read(agentListHandoffProvider.notifier);
        try {
          await ref.read(provider.notifier).open(id);
          // 导航意图被取代或成员已不在目录时命令会静默返回：
          // 只有选中事实确实改变才算成功进入。
          if (client.selection.state.selectedThreadId == id) {
            handoff.record(id);
          }
        } catch (error) {
          if (!context.mounted) return;
          ScaffoldMessenger.of(context).showSnackBar(
            SnackBar(content: Text(context.recoveryIssueFailureLabel(error))),
          );
        }
      },
    );
  }
}

Widget _memberDetails(SubagentRowData row, MemberOverviewBuilder overview) {
  final identity = row.acpIdentity;
  if (identity == null) {
    return _NativeDetails(threadId: row.threadId, overview: overview);
  }
  return _AcpDetails(
    target: AcpSessionTargetView(
      sessionId: identity.sessionId,
      agentId: identity.agentId,
      threadId: row.threadId,
      instance: BigInt.zero,
    ),
    overview: overview,
  );
}

class _NativeDetails extends ConsumerWidget {
  const _NativeDetails({required this.threadId, this.overview});

  final String threadId;
  final MemberOverviewBuilder? overview;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final client = ref.watch(anyworkClientProvider);
    final metadata = ref.watch(
      threadSessionStoreProvider(threadId).select(nativeAgentInfoMetadata),
    );
    final activity = ref.watch(
      threadSessionStoreProvider(threadId).select((state) => state.activity),
    );
    final accountSummaries = ref.watch(accountSummariesProvider);
    return _AgentInfoQuery(
      threadId: threadId,
      request: (client, threadId, metadata),
      overview: overview,
      read: () => client.readThreadAgentInfo(threadId),
      costDetails: _AgentCostDetails(threadId: threadId, native: true),
      present: (snapshot) {
        final accountId = snapshot.modelRoute?.accountId;
        final accountName = accountId == null
            ? null
            : accountSummaries.account(NativeAccountIdentity(accountId))?.name;
        return nativeAgentInfoViewData(
          snapshot,
          context.l10n,
          currentAccountName: accountName,
        );
      },
      backgroundTasks: nativeAgentBackgroundTasks(activity),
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
            // A read can use a published directory identity; commands still
            // require the exact observed instance.
            return AcpSessionTargetView(
              sessionId: row.sessionId,
              agentId: row.agentId,
              threadId: row.threadId,
              instance: BigInt.zero,
            );
          }),
        );
    if (target == null) return const AgentInfoPanelView();
    return _AcpDetails(target: target, metadata: metadata);
  }
}

class _AcpDetails extends ConsumerWidget {
  const _AcpDetails({required this.target, this.metadata, this.overview});

  final AcpSessionTargetView target;
  final AcpAgentInfoMetadata? metadata;
  final MemberOverviewBuilder? overview;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final threadId = target.threadId;
    final client = ref.watch(anyworkClientProvider);
    final accountSummaries = ref.watch(accountSummariesProvider);
    return _AgentInfoQuery(
      threadId: threadId,
      request: (client, target, metadata),
      overview: overview,
      read: () => client.acpSessions.readAgentInfo(target),
      stop: (snapshot) => acpAgentInfoStopOperation(
        snapshot: snapshot,
        target: target,
        observedTarget: metadata?.target ?? target,
        interrupt: client.acpSessions.interrupt,
      ),
      costDetails: _AgentCostDetails(threadId: threadId),
      present: (snapshot) => acpAgentInfoViewData(
        snapshot,
        context.l10n,
        currentAccountName: accountSummaries
            .account(AcpAccountIdentity(snapshot.accountId))
            ?.name,
      ),
    );
  }
}

class _AgentInfoQuery<T extends Object> extends ConsumerStatefulWidget {
  const _AgentInfoQuery({
    required this.threadId,
    required this.request,
    required this.read,
    required this.present,
    this.overview,
    this.stop,
    this.backgroundTasks = const [],
    this.costDetails,
  });

  final MemberOverviewBuilder? overview;
  final Widget? costDetails;
  final String threadId;
  final Object request;
  final Future<T> Function() read;
  final AgentInfoStopAction? Function(T snapshot)? stop;
  final AgentInfoViewData Function(T) present;
  final List<AgentBackgroundTaskViewData> backgroundTasks;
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
            memberOverview: widget.overview,
          );
        }
        if (result.error case final error?) {
          return AgentInfoPanelView(
            errorMessage: formatAcpError(error),
            onRetry: _reload,
            backgroundTasks: widget.backgroundTasks,
            memberOverview: widget.overview,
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
          memberOverview: widget.overview,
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
