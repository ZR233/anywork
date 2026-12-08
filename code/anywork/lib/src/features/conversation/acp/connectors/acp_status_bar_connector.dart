import '../../../../presentation/providers/typed_observation.dart';

import 'package:anywork_client/observations.dart' show ObservationPhase;

import 'dart:async';

import 'package:anywork_client/models.dart' show ThreadMcpServerState;
import 'package:anywork_client/studio_client.dart'
    show DomainSyncPhase, ThreadMcpStateSnapshot;
import 'package:anywork_client/statistics.dart'
    show StatisticsEvidence, TokenSpeedSnapshot;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../status/connectors/context_technical_summary_connector.dart';
import '../../../../presentation/providers/agent_statistics_providers.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/mcp_store.dart';
import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../status/connectors/workflow_status_readout.dart';
import '../../../status/started_items_panel.dart';
import '../../../status/started_mcp_section.dart';
import '../../../status/status_bar_item.dart';
import '../../workspace/conversation_workspace.dart';
import '../state/acp_view_state.dart';
import '../view_models/acp_external_history_view_model.dart';
import '../view_models/acp_mcp_menu_view_model.dart';
import '../view_models/acp_plan_card_view_model.dart';
import '../view_models/acp_session_view_model.dart';
import '../view_models/acp_status_bar_view_model.dart';
import '../views/acp_status_bar_view.dart';
import 'acp_external_history_connector.dart';

/// Stable identity and layout only; readouts own their subscriptions.
class AcpStatusBarConnector extends StatelessWidget {
  const AcpStatusBarConnector({
    super.key,
    required this.threadId,
    this.workflowExpanded = false,
    this.onToggleWorkflow,
    this.showPlanEntry = false,
    this.planExpanded = false,
    this.onTogglePlan,
    this.stepsExpanded = false,
    this.onToggleSteps,
    this.hasSidebarPanels = false,
    this.sidebarOpen = false,
    this.onToggleSidebar,
    this.agentInfoSelected = false,
    this.onToggleAgentInfo,
  });

  final String threadId;
  final bool workflowExpanded;
  final VoidCallback? onToggleWorkflow;
  final bool showPlanEntry;
  final bool planExpanded;
  final VoidCallback? onTogglePlan;
  final bool stepsExpanded;
  final VoidCallback? onToggleSteps;
  final bool hasSidebarPanels;
  final bool sidebarOpen;
  final VoidCallback? onToggleSidebar;
  final bool agentInfoSelected;
  final VoidCallback? onToggleAgentInfo;

  @override
  Widget build(BuildContext context) => AcpStatusBarView(
    status: AcpConnectionStatusConnector(threadId: threadId),
    agentInfo: agentInfoSelected || onToggleAgentInfo != null
        ? StatusBarButton(
            key: StudioDriverKeys.statusAgentInfoButton,
            icon: agentInfoSelected
                ? Icons.smart_toy
                : Icons.smart_toy_outlined,
            iconOnly: true,
            label: context.l10n.statusAgentInfoEntry,
            tooltip: context.l10n.statusAgentInfoEntry,
            selected: agentInfoSelected,
            onPressed: onToggleAgentInfo,
          )
        : null,
    workflow: _AcpWorkflowStatusConnector(
      threadId: threadId,
      expanded: workflowExpanded,
      onToggle: onToggleWorkflow,
    ),
    plan: showPlanEntry
        ? _AcpPlanStatusPill(expanded: planExpanded, onTap: onTogglePlan)
        : const SizedBox.shrink(),
    steps: _AcpStepsStatusConnector(
      threadId: threadId,
      expanded: stepsExpanded,
      onTap: onToggleSteps,
    ),
    startedItemsEntry: StartedItemsMenu(
      panelBuilder: (_) => _AcpStartedItemsConnector(threadId: threadId),
    ),
    contextUsage: AcpContextUsageConnector(threadId: threadId),
    cost: AcpCostConnector(threadId: threadId),
    throughput: _AcpThroughputConnector(threadId: threadId),
    externalHistory: AcpExternalHistoryButtonConnector(threadId: threadId),
    sidebarToggle: ConversationSidebarToggleButton(
      available: hasSidebarPanels,
      expanded: sidebarOpen,
      onPressed: onToggleSidebar,
    ),
  );
}

class _AcpPlanStatusPill extends StatelessWidget {
  const _AcpPlanStatusPill({required this.expanded, this.onTap});

  final bool expanded;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(left: 4),
      child: StatusBarButton(
        key: StudioDriverKeys.statusPlanEntry,
        icon: Icons.description_outlined,
        iconOnly: true,
        label: context.l10n.rightSidebarTabPlan,
        tooltip: context.l10n.statusPlanEntry,
        selected: expanded,
        onPressed: onTap,
      ),
    );
  }
}

/// ACP 的“已启动项目”菜单：技能在前，MCP 在后。
///
/// ACP 没有 LSP 契约，也不读取 Native 会话源；MCP 行来自同一 Client 的 Thread
/// MCP 镜像。会话未打开、已断开或已结束时不把冷态快照说成“0 个服务”，也不
/// 提供无从执行的重连入口。
class _AcpStartedItemsConnector extends ConsumerWidget {
  const _AcpStartedItemsConnector({required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final skills = ref.watch(
      acpConversationStateProvider(threadId)
          .select((value) => value.value?.activeSkills),
    );
    final mcp = ref.watch(threadMcpProvider(threadId));
    final commands = ref.watch(acpMcpMenuViewModelProvider(threadId));
    final reconnect = ref
        .read(acpMcpMenuViewModelProvider(threadId).notifier)
        .reconnect;
    final services = [
      for (final server in mcp.value?.servers ?? const <ThreadMcpServerState>[])
        startedMcpService(server),
    ];
    // 活跃态只取权威 owner 事实：会话阶段与空列表都无法区分“已启动且没有配置服务”
    // 与“没有 owner（能力关闭、只读、受限或尚未就绪）”。
    final active = mcp.value?.active ?? false;
    // 没有观察到事实时保留失败原因与重新取得的入口；它不冒充 MCP 重连命令。
    final retrySync = mcp.sync.phase == DomainSyncPhase.failed
        ? () => ref
              .read(anyworkClientProvider)
              .retryResource<ThreadMcpStateSnapshot>(threadId)
        : null;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        StartedSkillsSection(
          skills: skills ?? const [],
          total: skills?.length ?? 0,
          showDivider: true,
          showEmpty: true,
        ),
        StartedMcpSection(
          services: services,
          total: active ? services.length : null,
          sync: mcp.sync,
          emptyLabel: active
              ? context.l10n.settingsMcpEmptyTitle
              : context.l10n.statusMcpInactive,
          pending: commands.pending,
          errors: commands.errors,
          onRetrySync: retrySync,
          onReconnect: active
              ? (serverId) => unawaited(reconnect(serverId))
              : null,
          onReconnectAll: active ? () => unawaited(reconnect()) : null,
          showDivider: false,
        ),
      ],
    );
  }
}

class _AcpStepsStatusConnector extends ConsumerWidget {
  const _AcpStepsStatusConnector({
    required this.threadId,
    required this.expanded,
    this.onTap,
  });

  final String threadId;
  final bool expanded;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final plan = ref.watch(acpPlanCardViewModelProvider(threadId));
    if (plan == null || plan.entries.isEmpty) {
      return const SizedBox.shrink();
    }
    final completed = plan.completedCount;
    final total = plan.entries.length;
    final allDone = completed == total;
    final colors = context.colors;
    final fgColor = expanded
        ? colors.primary
        : allDone
        ? StudioTone.success.indicator(context)
        : colors.onSurfaceVariant;
    final bgColor = expanded
        ? colors.primaryContainer.withValues(alpha: 0.45)
        : Colors.transparent;
    final borderColor = expanded
        ? colors.primary.withValues(alpha: 0.55)
        : colors.outlineVariant.withValues(alpha: 0.65);
    final tooltip = context.l10n.acpStepsStatusTooltip(completed, total);

    return Padding(
      padding: const EdgeInsets.only(left: 6),
      child: Semantics(
        button: onTap != null,
        selected: expanded,
        label: tooltip,
        excludeSemantics: true,
        child: Tooltip(
          message: tooltip,
          excludeFromSemantics: true,
          child: Material(
            color: bgColor,
            shape: RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(StudioRadii.sm),
              side: BorderSide(color: borderColor),
            ),
            child: InkWell(
              key: const ValueKey('acp-plan-status-pill'),
              borderRadius: BorderRadius.circular(StudioRadii.sm),
              onTap: onTap,
              child: SizedBox(
                height: 26,
                child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 8),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(
                        allDone
                            ? Icons.check_circle_outline
                            : Icons.checklist_outlined,
                        size: 14,
                        color: fgColor,
                      ),
                      const SizedBox(width: 5),
                      Text(
                        '$completed/$total',
                        style: context.text.labelSmall?.copyWith(
                          color: fgColor,
                          fontWeight: expanded
                              ? FontWeight.w600
                              : FontWeight.w500,
                          fontFeatures: const [FontFeature.tabularFigures()],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

class _AcpWorkflowStatusConnector extends ConsumerWidget {
  const _AcpWorkflowStatusConnector({
    required this.threadId,
    this.expanded = false,
    this.onToggle,
  });

  final String threadId;
  final bool expanded;
  final VoidCallback? onToggle;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final workflowState = ref.watch(
      acpConversationStateProvider(threadId)
          .select((value) => value.value?.workflowState),
    );
    if (workflowState == null) return const SizedBox.shrink();
    return Padding(
      padding: const EdgeInsets.only(left: 6),
      child: WorkflowStatusReadout(
        run: workflowState.run,
        modeId: workflowState.modeId,
        modeDisplayName: workflowState.modeDisplayName,
        expanded: expanded,
        onToggle: onToggle,
      ),
    );
  }
}

class _AcpThroughputConnector extends ConsumerWidget {
  const _AcpThroughputConnector({required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final key = ref.watch(agentKeyForThreadProvider(threadId));
    final speed = key == null
        ? null
        : ref.watch(
            observe<TokenSpeedSnapshot>(key).select(
              (state) =>
                  state.phase == ObservationPhase.deleted ? null : state.value,
            ),
          );
    return AcpThroughputReadoutView(
      tokensPerSecond: speed?.tokensPerSecond,
      estimated: speed?.evidence == StatisticsEvidence.estimated,
      triggerKey: ValueKey(AcpViewKeyValues.throughput(threadId)),
    );
  }
}

class AcpConnectionStatusConnector extends ConsumerWidget {
  const AcpConnectionStatusConnector({super.key, required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) => AcpConnectionStatusView(
    state: ref.watch(acpStatusBarViewModelProvider(threadId)),
    threadId: threadId,
    detailBuilder: (_) => _AcpSessionDetailConnector(threadId: threadId),
  );
}

class _AcpSessionDetailConnector extends ConsumerWidget {
  const _AcpSessionDetailConnector({required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) => AcpSessionDetailView(
    state: ref.watch(acpSessionDetailViewModelProvider(threadId)),
  );
}

class AcpContextUsageConnector extends ConsumerWidget {
  const AcpContextUsageConnector({super.key, required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) => AcpContextUsageView(
    state: ref.watch(acpContextUsageViewModelProvider(threadId)),
    threadId: threadId,
    detailBuilder: (_) => _AcpContextDetailConnector(threadId: threadId),
  );
}

class _AcpContextDetailConnector extends ConsumerWidget {
  const _AcpContextDetailConnector({required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) => AcpContextDetailView(
    state: ref.watch(acpContextDetailViewModelProvider(threadId)),
    summary: ContextTechnicalSummaryConnector(threadId: threadId),
  );
}

class AcpCostConnector extends ConsumerWidget {
  const AcpCostConnector({super.key, required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) => AcpCostReadoutView(
    state: ref.watch(acpCostViewModelProvider(threadId)),
    threadId: threadId,
  );
}

class AcpExternalHistoryButtonConnector extends ConsumerWidget {
  const AcpExternalHistoryButtonConnector({super.key, required this.threadId});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final state = ref.watch(
      acpExternalHistoryButtonViewModelProvider(threadId),
    );
    return AcpExternalHistoryButtonView(
      threadId: threadId,
      state: state,
      onOpen: state.status == AcpExternalHistoryAvailability.available
          ? () => unawaited(showAcpExternalHistoryDialog(context, threadId))
          : null,
    );
  }
}
