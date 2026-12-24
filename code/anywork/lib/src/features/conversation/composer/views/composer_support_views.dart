import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_child_readonly_panel.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/composer_exceptions.dart';
import '../../../../shared/composer_action_button.dart';
import '../../interactions/widgets/interaction_widgets.dart';
import '../../timeline/connectors/interaction_details_connector.dart';
import '../state/composer_view_state.dart';
import 'prompt_composer_exceptions.dart';

/// The interaction dock owns one visible outlet for its SDK stop command.
class InteractionStopView extends StatelessWidget {
  const InteractionStopView({
    required this.state,
    required this.onStop,
    this.failureAlreadyPresented,
    super.key,
  });

  final InteractionStopViewState state;
  final VoidCallback? onStop;
  final StudioFailure? failureAlreadyPresented;

  @override
  Widget build(BuildContext context) {
    final failure = state.failure;
    final previous = failureAlreadyPresented;
    final issue = recoveryIssueFromFailure(failure);
    final diagnostic =
        failure == null ||
            (previous != null && sameComposerFailure(failure, previous))
        ? null
        : ComposerException(
            summary: issue != null
                ? switch (issue.impact) {
                    RecoveryIssueImpact.accessBlocked =>
                      context.l10n.recoveryImpactAccessBlocked,
                    RecoveryIssueImpact.executionBlocked =>
                      context.l10n.recoveryImpactExecutionBlocked,
                    RecoveryIssueImpact.advisory => issue.detail,
                  }
                : failure.reason != null || failure.message.trim().isEmpty
                ? context.composerFailureReasonLabel(failure.reason)
                : failure.message,
            detail: issue != null
                ? context.recoveryIssueFailureLabel(failure)
                : failure.correlationId.isEmpty
                ? failure.message
                : '$failure',
            summaryKey: const ValueKey('interaction-stop-failure'),
          );
    if (state.executionId == null && diagnostic == null) {
      return const SizedBox.shrink();
    }
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (state.executionId != null)
          Row(
            mainAxisAlignment: MainAxisAlignment.end,
            children: [
              ComposerActionButton(
                buttonKey: state.stopping
                    ? StudioDriverKeys.composerStopping
                    : StudioDriverKeys.composerStop,
                progressKey: StudioDriverKeys.composerPending,
                state: state.pending || state.stopping
                    ? ComposerActionButtonState.busy
                    : ComposerActionButtonState.stop,
                tooltip: state.stopping
                    ? context.l10n.composerStopping
                    : context.l10n.composerStop,
                onPressed: state.canStop ? onStop : null,
              ),
            ],
          ),
        if (diagnostic != null)
          ComposerExceptionStrip(exceptions: [diagnostic]),
      ],
    );
  }
}

class AgentReadOnlyDockView extends StatelessWidget {
  const AgentReadOnlyDockView({required this.view, super.key});

  final ComposerDockViewState view;

  @override
  Widget build(BuildContext context) {
    final row = view.row;
    if (row == null) return const SizedBox.shrink();
    final secondaryStyle = Theme.of(context).textTheme.labelSmall
        ?.copyWith(color: context.colors.onSurfaceVariant);
    final route = view.displayRoute;
    final execution = view.execution;
    final pending = view.activeInteraction;
    final continuation = view.continuation;
    // 只有在 canonical 确实等待调度（有未认领继续点且没有当前执行）时才说明；
    // 执行中的成员不能同时显示「正在运行」和「等待调度」。
    final waitingForScheduling = execution == null && continuation != null;
    return StudioChildReadOnlyPanel(
      showScopeTooltip: true,
      children: [
        if (waitingForScheduling)
          Text(
            context.l10n.composerAgentReadOnlyWaiting,
            key: const ValueKey('agent-readonly-waiting'),
            style: secondaryStyle,
          ),
        if (pending != null) ...[
          Text(
            context.l10n.composerAgentReadOnlyPending,
            key: const ValueKey('agent-readonly-pending'),
            style: secondaryStyle,
          ),
          const SizedBox(height: 6),
          ReadOnlyInteractionDetails(
            key: ValueKey(pending.id),
            id: pending.id,
            payload: pending.payload,
          ),
        ],
        const SizedBox(height: 6),
        Wrap(
          spacing: 8,
          runSpacing: 4,
          children: [
            InfoChip(
              icon: execution == null
                  ? Icons.timeline_outlined
                  : Icons.bolt_outlined,
              label: context.threadStatusLabel(
                execution == null
                    ? (row.backend as NativeAgentBackendView).status
                    : execution.phase == AgentExecutionPhase.stopping
                    ? ThreadStatusView.cancelling
                    : ThreadStatusView.running,
              ),
            ),
            if (route != null)
              InfoChip(
                icon: Icons.memory_outlined,
                label: route.modelId,
                copyable: true,
              ),
            if (row.workspacePath.trim().isNotEmpty)
              InfoChip(
                icon: Icons.folder_outlined,
                label: row.workspacePath,
                copyable: true,
              ),
          ],
        ),
      ],
    );
  }
}
