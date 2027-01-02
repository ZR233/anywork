import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../presentation/providers/mcp_store.dart'
    show threadMcpProvider;
import '../../../../shared/studio_child_readonly_panel.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../agent_info/connectors/agent_info_panel_connector.dart';
import '../../../agent_info/view_models/agent_list_handoff.dart';
import '../../../agent_info/view_models/agent_info_view_model.dart';
import '../../../status/connectors/workflow_graph_connectors.dart';
import '../../composer/views/composer_dock_view.dart';
import '../../timeline/connectors/file_reading_panel.dart';
import '../../timeline/connectors/plan_detail_connector.dart';
import '../../workspace/conversation_workspace.dart';
import '../view_models/acp_plan_card_view_model.dart';
import '../view_models/acp_session_view_model.dart';
import 'acp_composer_connector.dart';
import 'acp_host_interaction_connector.dart';
import 'acp_permission_connector.dart';
import 'acp_plan_card_connector.dart';
import 'acp_status_bar_connector.dart';
import 'acp_timeline_connector.dart';

/// Adapts ACP session data and actions to the shared conversation workspace.
class AcpWorkspaceConnector extends ConsumerWidget {
  const AcpWorkspaceConnector({
    super.key,
    this.workspaceKey,
    required this.threadId,
  });

  final String threadId;
  final GlobalKey<ConversationWorkspaceState>? workspaceKey;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final child = ref.watch(acpChildReadOnlyViewModelProvider(threadId));
    final current = ref.watch(
      acpConversationStateProvider(threadId).select((value) {
        final session = value.isLoading ? null : value.asData?.value;
        final interaction = session?.pendingHostInteraction;
        return (
          target: session?.target,
          workflow: session?.workflowState,
          pendingPlanId: interaction is AcpPendingPlanConfirmationView
              ? interaction.id
              : null,
        );
      }),
    );
    final workflow = current.workflow;
    final hasWorkflow =
        workflow != null &&
        (workflow.modeId != null ||
            workflow.run != null ||
            workflow.graph != null);
    final hostPlan = workflow?.plan;
    final hasHostPlan =
        hostPlan != null &&
        (hostPlan.revision > 0 || hostPlan.document != null);
    final target = current.target;
    final hasCurrentSidebarProjection = target != null;
    final pendingId = current.pendingPlanId;
    final pending = target != null && pendingId != null;
    final identity = pending
        ? 'acp-interaction:${target.instance}:$pendingId'
        : 'acp-plan:${hostPlan?.revision}:${hostPlan?.document?.contentHash ?? ''}';
    // 边栏的自动优先按「待决交互身份」裁决：同一交互在目标实例轮换或重建时
    // 仍是同一次提请，只有新的交互 ID 才算重新提请；非待确认沿用既有身份语义。
    final sidebarIdentity = pending
        ? 'acp-interaction:$pendingId'
        : (target, identity);
    final steps = ref.watch(acpPlanCardViewModelProvider(threadId));
    final l10n = context.l10n;
    const workflowKind = ConversationSidebarPanelKind.workflow;
    const planKind = ConversationSidebarPanelKind.plan;
    const stepsKind = ConversationSidebarPanelKind.todo;
    const agentInfoKind = ConversationSidebarPanelKind.agentInfo;
    final showPlanEntry = hasHostPlan && !pending;

    final handoff = ref.watch(agentListHandoffProvider);
    // 回调只使用构建期捕获的 notifier：帧后可能已卸载，不再读 ref。
    final handoffNotifier = ref.read(agentListHandoffProvider.notifier);
    // 目标线程已离开可见选择：未消费的意图不再可能被消费，帧后只清它自己。
    if (handoff != null && handoff != threadId) {
      WidgetsBinding.instance.addPostFrameCallback(
        (_) => handoffNotifier.clearIfMatches(handoff),
      );
    }

    Widget agentInfo(BuildContext context) => Consumer(
      builder: (context, ref, _) {
        final mcp = ref.watch(
          threadMcpProvider(threadId).select(
            (state) => (
              active: state.value?.active,
              generation: state.value?.generation,
            ),
          ),
        );
        return AcpAgentInfoPanelConnector(
          key: ValueKey(threadId),
          threadId: threadId,
          metadata: ref.watch(
            acpConversationStateProvider(threadId).select(
              (state) => acpAgentInfoMetadata(
                state.isLoading ? null : state.asData?.value,
                mcpActive: mcp.active,
                mcpGeneration: mcp.generation,
              ),
            ),
          ),
        );
      },
    );
    return ColoredBox(
      color: context.colors.surface,
      child: ConversationWorkspace(
        threadId: threadId,
        hasCurrentSidebarProjection: hasCurrentSidebarProjection,
        readingBuilder: (_, sidebar) => FileReadingScope.workspace(
          sidebar: sidebar,
          child: AcpTimelineConnector(threadId: threadId),
        ),
        workflowPanel: hasWorkflow
            ? (_) => AcpWorkflowGraphPanelConnector(threadId: threadId)
            : null,
        key: workspaceKey,
        agentInfoPanel: agentInfo,
        agentListPanel: (context, onShowingDetails) => AgentListPanelConnector(
          threadId: threadId,
          currentDetails: agentInfo(context),
          onShowingDetails: onShowingDetails,
        ),
        agentListHandoff: handoff,
        onAgentListHandoffApplied: () =>
            handoffNotifier.clearIfMatches(threadId),
        plan: pending || hasHostPlan
            ? ConversationWorkspacePlan(
                identity: sidebarIdentity,
                badge: PlanDetailStatusBadge(
                  status: pending
                      ? PlanDetailStatus.awaitingConfirmation
                      : planDetailStatusFromRuntime(hostPlan!.state),
                ),
                pending: pending,
                builder: (_) => AcpPlanDetailConnector(
                  threadId: threadId,
                  identity: identity,
                ),
              )
            : null,
        taskPanel: steps == null || steps.entries.isEmpty
            ? null
            : (
                label: l10n.rightSidebarTabSteps,
                tooltip: l10n.acpPlanTitle,
                badge: StudioPill(
                  label: '${steps.completedCount}/${steps.entries.length}',
                  tone: steps.completedCount == steps.entries.length
                      ? StudioTone.success
                      : StudioTone.brand,
                ),
                builder: (_) => AcpPlanCardConnector(threadId: threadId),
              ),
        footerDockBuilder: (context, compact, sidebar) {
          final interaction = AcpHostInteractionConnector(
            threadId: threadId,
            planExpanded: sidebar.isPanelOpen(planKind),
            onReadPlan: sidebar.onTogglePanel(planKind),
          );
          return ComposerDockView(
            compact: compact,
            additionalDiagnostics: const [],
            childInteractions: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                AcpPermissionConnector(threadId: threadId),
                if (!pending) interaction,
              ],
            ),
            content: pending
                ? interaction
                : switch (child) {
                    true => const StudioChildReadOnlyPanel(),
                    false => AcpComposerConnector(
                      threadId: threadId,
                      compact: compact,
                      hasStatusBar: true,
                    ),
                    null => const SizedBox.shrink(),
                  },
          );
        },
        statusBarBuilder: (_, sidebar) => AcpStatusBarConnector(
          threadId: threadId,
          agentInfoSelected:
              !sidebar.showingAgentList && sidebar.isPanelOpen(agentInfoKind),
          onToggleAgentInfo: sidebar.onTogglePanel(agentInfoKind),
          workflowExpanded: sidebar.isPanelOpen(workflowKind),
          onToggleWorkflow: sidebar.onTogglePanel(workflowKind),
          showPlanEntry: showPlanEntry,
          planExpanded: sidebar.isPanelOpen(planKind),
          onTogglePlan: showPlanEntry ? sidebar.onTogglePanel(planKind) : null,
          stepsExpanded: sidebar.isPanelOpen(stepsKind),
          onToggleSteps: sidebar.onTogglePanel(stepsKind),
          hasSidebarPanels: sidebar.hasPanels,
          sidebarOpen: sidebar.isOpen,
          onToggleSidebar: sidebar.onToggleSidebar,
        ),
      ),
    );
  }
}
