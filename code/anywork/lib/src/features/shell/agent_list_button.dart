import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';

class AgentListButton extends StatelessWidget {
  const AgentListButton({
    required this.agents,
    required this.workspaceRows,
    required this.onPressed,
    this.pendingInteractionThreadIds = const {},
    super.key,
  });

  final List<StudioAgentView> agents;
  final List<SessionDirectoryRow> workspaceRows;
  final VoidCallback? onPressed;
  final Set<String> pendingInteractionThreadIds;

  AgentMemberProjection _member(
    StudioAgentView agent,
    SessionDirectoryRow? row,
  ) => projectAgentMember(agent, directoryRow: row);

  bool _hasPendingInteraction(StudioAgentView agent, SessionDirectoryRow? row) {
    final member = _member(agent, row);
    return member.status == AgentMemberStatus.waitingInteraction ||
        (member.status != AgentMemberStatus.stopping &&
            member.closeState == AgentMemberCloseState.open &&
            pendingInteractionThreadIds.contains(agent.threadId));
  }

  bool _isRunning(StudioAgentView agent, SessionDirectoryRow? row) =>
      _member(agent, row).status == AgentMemberStatus.running &&
      !_hasPendingInteraction(agent, row);

  _AgentTone _tone(StudioAgentView agent, SessionDirectoryRow? row) {
    final member = _member(agent, row);
    if (member.closeState == AgentMemberCloseState.closed ||
        member.closeState == AgentMemberCloseState.requested) {
      return _AgentTone.neutral;
    }
    if (member.closeState == AgentMemberCloseState.failed) {
      return _AgentTone.error;
    }
    if (_hasPendingInteraction(agent, row)) return _AgentTone.warning;
    return switch (member.status) {
      AgentMemberStatus.running ||
      AgentMemberStatus.preparing ||
      AgentMemberStatus.awaitingStorage ||
      AgentMemberStatus.stopping ||
      AgentMemberStatus.parked ||
      AgentMemberStatus.closing => _AgentTone.active,
      AgentMemberStatus.faulted => _AgentTone.error,
      AgentMemberStatus.idle => _AgentTone.idle,
      AgentMemberStatus.unknown ||
      AgentMemberStatus.scheduled ||
      AgentMemberStatus.closeFailed ||
      AgentMemberStatus.closeRequested ||
      AgentMemberStatus.closed ||
      AgentMemberStatus.waitingInteraction => _AgentTone.neutral,
    };
  }

  Widget _countBadge(
    BuildContext context,
    int count, {
    required String label,
    required IconData icon,
    required _AgentTone tone,
  }) {
    final color = tone.colorOf(context);
    return Tooltip(
      message: label,
      // The badge announces the count explicitly instead of announcing it twice.
      excludeFromSemantics: true,
      child: Semantics(
        label: label,
        excludeSemantics: true,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            const SizedBox(width: 6),
            Icon(icon, size: 12, color: color),
            const SizedBox(width: 2),
            Text(
              '$count',
              style: context.text.labelSmall?.copyWith(color: color),
            ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final byThreadId = {for (final row in workspaceRows) row.threadId: row};
    var aggregateTone = _AgentTone.idle;
    var count = 0;
    var running = 0;
    var waiting = 0;
    for (final agent in agents) {
      final row = byThreadId[agent.threadId];
      final closeState = _member(agent, row).closeState;
      // Count open members, not historical rows. A requested close prevents
      // new work without claiming that cleanup has already completed.
      if (closeState != AgentMemberCloseState.closed &&
          closeState != AgentMemberCloseState.requested) {
        count++;
      }
      final tone = _tone(agent, row);
      if (tone.index > aggregateTone.index) aggregateTone = tone;
      if (_hasPendingInteraction(agent, row)) waiting++;
      if (_isRunning(agent, row)) running++;
    }
    return TextButton(
      key: StudioDriverKeys.agentSwitcher,
      onPressed: onPressed,
      style: TextButton.styleFrom(foregroundColor: context.colors.onSurface),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(Icons.circle, size: 6, color: aggregateTone.colorOf(context)),
          const SizedBox(width: 8),
          Text(context.l10n.statusAgentsCount(count)),
          if (running > 0)
            _countBadge(
              context,
              running,
              label: context.l10n.agentSwitcherRunningCount(running),
              icon: Icons.play_arrow_rounded,
              tone: _AgentTone.active,
            ),
          if (waiting > 0)
            _countBadge(
              context,
              waiting,
              label: context.l10n.agentSwitcherWaitingCount(waiting),
              icon: Icons.help_outline,
              tone: _AgentTone.warning,
            ),
        ],
      ),
    );
  }
}

// Ordering sets the trigger's priority when multiple members have a status.
enum _AgentTone {
  idle,
  neutral,
  active,
  warning,
  error;

  Color colorOf(BuildContext context) => switch (this) {
    idle => context.statusColors.success,
    neutral => context.colors.onSurfaceVariant,
    active => context.statusColors.activeIndicator,
    warning => context.statusColors.warning,
    error => context.colors.error,
  };
}
