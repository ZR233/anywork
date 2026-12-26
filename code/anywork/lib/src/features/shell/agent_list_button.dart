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

  bool _hasPendingInteraction(StudioAgentView agent, SessionDirectoryRow? row) {
    if (_isClosed(agent)) return false;
    if (_isAcp(agent, row)) {
      return _acpActivity(agent, row) ==
          AcpDirectoryActivity.waitingInteraction;
    }
    return _nativeState(agent) is WaitingInteractionStudioAgent ||
        pendingInteractionThreadIds.contains(agent.threadId);
  }

  bool _isRunning(StudioAgentView agent, SessionDirectoryRow? row) =>
      !_hasPendingInteraction(agent, row) &&
      (_isAcp(agent, row)
          ? _acpActivity(agent, row) == AcpDirectoryActivity.running
          : _nativeState(agent) is RunningStudioAgent);

  _AgentTone _tone(StudioAgentView agent, SessionDirectoryRow? row) {
    if (_isClosed(agent)) return _AgentTone.neutral;
    if (!_isAcp(agent, row) && _nativeState(agent) is CloseFailedStudioAgent) {
      return _AgentTone.error;
    }
    if (_hasPendingInteraction(agent, row)) return _AgentTone.warning;
    if (_isAcp(agent, row)) {
      if (row?.backend is! AcpAgentBackendView) return _AgentTone.neutral;
      return _acpActivity(agent, row) == null
          ? _AgentTone.idle
          : _AgentTone.active;
    }
    return (_nativeState(agent)?.isActive ?? false)
        ? _AgentTone.active
        : _AgentTone.idle;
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
    var running = 0;
    var waiting = 0;
    for (final agent in agents) {
      final row = byThreadId[agent.threadId];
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
          Text(
            context.l10n.statusAgentsCount(
              agents.where((agent) => !_isClosed(agent)).length,
            ),
          ),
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

bool _isAcp(StudioAgentView agent, SessionDirectoryRow? row) =>
    agent.activity is AcpStudioAgentActivity ||
    row?.backend is AcpAgentBackendView;

bool _isClosed(StudioAgentView agent) => switch (agent.activity) {
  AcpStudioAgentActivity(:final explicitlyClosed) => explicitlyClosed,
  NativeStudioAgentActivity(:final state) => state is ClosedStudioAgent,
};

AcpDirectoryActivity? _acpActivity(
  StudioAgentView agent,
  SessionDirectoryRow? row,
) => !_isClosed(agent) && row?.backend is AcpAgentBackendView
    ? row!.acpActivity
    : null;

StudioAgentState? _nativeState(StudioAgentView agent) =>
    switch (agent.activity) {
      NativeStudioAgentActivity(:final state) => state,
      AcpStudioAgentActivity() => null,
    };
