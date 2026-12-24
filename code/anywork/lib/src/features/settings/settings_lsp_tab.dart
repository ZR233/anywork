import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/project_store.dart';
import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/studio_messages.dart';
import 'settings_common.dart';
import 'settings_scope.dart';
import 'settings_views.dart';

class LspTab extends ConsumerStatefulWidget {
  const LspTab({super.key, required this.visible, this.project});

  final bool visible;
  final StudioProject? project;

  @override
  ConsumerState<LspTab> createState() => _LspTabState();
}

class _LspTabState extends ConsumerState<LspTab> {
  String? _error;
  bool _busy = false;

  @override
  Widget build(BuildContext context) {
    final project = widget.project;
    final workspaceId = project?.id;
    final lsp = ref.watch(
      settingsLspViewProvider((
        visible: widget.visible,
        workspaceId: workspaceId,
      )),
    );
    final workspaces = lsp.workspaces;
    final resetTarget = project == null
        ? null
        : _resetTargetFor(project, lsp.runtime);
    final projectLabels = workspaceId == null && workspaces.isNotEmpty
        ? {
            for (final project
                in ref
                        .watch(projectStoreProvider.select((s) => s.projects))
                        ?.values ??
                    const <StudioProject>[])
              project.id: [
                project.name,
                if (project.sshAlias case final alias?) 'SSH · $alias',
              ].join(' · '),
          }
        : const <String, String>{};
    return SettingsPane(
      header: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SettingsHeader(
            title: context.l10n.settingsLspTitle,
            subtitle: '',
            trailing: workspaceId == null
                ? OutlinedButton.icon(
                    key: StudioDriverKeys.lspRefresh,
                    onPressed: () => ref
                        .read(anyworkClientProvider)
                        .retryResource<LspStateSnapshot>(),
                    icon: const Icon(Icons.refresh, size: 17),
                    label: Text(context.l10n.settingsLspRefresh),
                  )
                : Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      FilledButton.tonalIcon(
                        key: StudioDriverKeys.lspProbe,
                        onPressed: _busy
                            ? null
                            : () => unawaited(_run(workspaceId)),
                        icon: const Icon(
                          Icons.monitor_heart_outlined,
                          size: 17,
                        ),
                        label: Text(context.l10n.settingsLspReload),
                      ),
                      TextButton.icon(
                        key: StudioDriverKeys.lspResetWorkspace,
                        onPressed: _busy || resetTarget == null
                            ? null
                            : () => unawaited(
                                _run(workspaceId, reset: resetTarget),
                              ),
                        icon: const Icon(Icons.restart_alt, size: 17),
                        label: Text(context.l10n.settingsLspResetWorkspace),
                      ),
                    ],
                  ),
          ),
          if (widget.visible)
            SettingsObservationStatus<LspStateSnapshot>(sync: lsp.sync),
          if (_busy) const LinearProgressIndicator(),
        ],
      ),
      children: [
        const SizedBox(height: 16),
        if (workspaces.isNotEmpty)
          for (final workspace in workspaces)
            SettingsSectionPanel(
              key: ValueKey((workspace.executorId, workspace.workspaceRoot)),
              title: [
                if (workspaceId == null)
                  for (final id in workspace.projectIds)
                    projectLabels[id] ?? id,
                workspace.workspaceRoot,
              ].join(' · '),
              children: [
                SettingsGroup(
                  children: [
                    for (final server in workspace.servers)
                      _LspSettingsRow(server: server),
                  ],
                ),
              ],
            )
        else if (lsp.runtime?.state.value != null)
          SettingsEmptyMessage(
            icon: Icons.code_outlined,
            title: context.l10n.settingsLspEmptyTitle,
            body:
                '${context.l10n.settingsLspEmptyMessage}\n'
                '${context.l10n.settingsLspConfigurationHint('*')}',
          ),
        if (_error != null) ...[
          const SizedBox(height: 12),
          SettingsInlineError(message: _error!),
        ],
      ],
    );
  }

  LspProjectResetTarget? _resetTargetFor(
    StudioProject project,
    LspStateSnapshot? snapshot,
  ) {
    // Only the observed project root qualifies. A worktree lease is not a
    // substitute, and two observed generations are not a choice we can guess.
    final root = snapshot?.workspaces
        .where(
          (workspace) =>
              workspace.workspaceRoot == project.path &&
              workspace.projectIds.contains(project.id),
        )
        .singleOrNull;
    final executorId = root?.executorId;
    if (root == null || executorId == null) return null;
    return LspProjectResetTarget(
      workspaceId: project.id,
      executorId: executorId,
      workspaceRoot: root.workspaceRoot,
    );
  }

  Future<void> _run(String workspaceId, {LspProjectResetTarget? reset}) async {
    if (_busy || !widget.visible || widget.project?.id != workspaceId) return;
    final commands = ref.read(anyworkClientProvider).directoryCommands;
    setState(() {
      _error = null;
      _busy = true;
    });
    try {
      if (reset == null) {
        await commands.probeLspServer(workspaceId);
      } else {
        await commands.resetLspWorkspace(reset);
      }
    } catch (error) {
      if (mounted && widget.project?.id == workspaceId) {
        setState(() => _error = error.toString());
      }
    } finally {
      if (mounted && widget.project?.id == workspaceId) {
        setState(() => _busy = false);
      }
    }
  }
}

class _LspSettingsRow extends StatelessWidget {
  const _LspSettingsRow({required this.server});

  final LspServerStateView server;

  @override
  Widget build(BuildContext context) {
    return SettingsResourceRow(
      title: server.displayName,
      icon: Icons.code_outlined,
      children: [
        const SizedBox(height: 8),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            SettingsInfoPill(
              icon: Icons.circle_outlined,
              label: _lspAvailabilityLabel(context, server.state),
            ),
            SettingsInfoPill(
              icon: Icons.sync_outlined,
              label: context.l10n.settingsLspPhase(
                _lspPhaseLabel(context, server.phase),
              ),
            ),
            if (server.state case LspAvailableState(:final diagnosticCount))
              SettingsInfoPill(
                icon: Icons.rule_outlined,
                label: diagnosticCount.toString(),
              ),
            if (_activeLspActivity(server) case final activity?)
              SettingsInfoPill(
                icon: activity is LspIndexingActivity
                    ? Icons.manage_search_outlined
                    : Icons.sync_outlined,
                label: _lspActivityPillLabel(context, activity),
              ),
          ],
        ),
        const SizedBox(height: 8),
        Text(
          server.configurationPath ??
              context.l10n.settingsLspConfigurationMissing,
          style: context.text.bodySmall,
        ),
        if (server.configurationPath == null) ...[
          const SizedBox(height: 4),
          Text(
            context.l10n.settingsLspConfigurationHint(server.id),
            style: context.text.bodySmall,
          ),
        ],
        if (_lspActivityDetail(server) case final activityDetail?) ...[
          const SizedBox(height: 8),
          StudioDiagnosticText(activityDetail, style: context.text.bodySmall),
        ],
        if (_lspInformationalMessage(server.state) case final message?) ...[
          const SizedBox(height: 8),
          StudioDiagnosticText(message, style: context.text.bodySmall),
        ],
        if (server.state case LspUnavailableState(message: final error)) ...[
          const SizedBox(height: 8),
          StudioDiagnosticText(
            error,
            copyable: true,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.error,
            ),
          ),
        ],

        const Divider(height: 24),
      ],
    );
  }
}

String _lspPhaseLabel(BuildContext context, String phase) => switch (phase) {
  'loading' => context.l10n.settingsLspPhaseLoading,
  'probing' => context.l10n.settingsLspPhaseProbing,
  'starting' => context.l10n.settingsLspPhaseStarting,
  'initializing' => context.l10n.settingsLspPhaseInitializing,
  'ready' => context.l10n.settingsLspPhaseReady,
  'failed' => context.l10n.settingsLspPhaseFailed,
  'stopped' => context.l10n.settingsLspPhaseStopped,
  'disabled' => context.l10n.settingsLspPhaseDisabled,
  _ => phase,
};

String _lspAvailabilityLabel(BuildContext context, LspServerState state) =>
    switch (state) {
      LspCheckingState() => context.l10n.settingsStateChecking,
      LspAvailableState() => context.l10n.settingsStateAvailable,
      LspUnavailableState() => context.l10n.settingsStateUnavailable,
      LspDisabledState() => context.l10n.settingsStateDisabled,
    };

String? _lspInformationalMessage(LspServerState state) => switch (state) {
  LspCheckingState(:final message) ||
  LspDisabledState(:final message) => message,
  LspAvailableState() || LspUnavailableState() => null,
};

LspActivity? _activeLspActivity(LspServerStateView server) {
  return switch (server.state) {
    LspAvailableState(activity: final activity)
        when activity is! LspIdleActivity =>
      activity,
    LspAvailableState() ||
    LspCheckingState() ||
    LspUnavailableState() ||
    LspDisabledState() => null,
  };
}

String _lspActivityPillLabel(BuildContext context, LspActivity activity) {
  final label = switch (activity) {
    LspIndexingActivity() => context.l10n.settingsLspActivityIndexing,
    LspBusyActivity() => context.l10n.settingsLspActivityBusy,
    LspIdleActivity() => context.l10n.settingsLspActivityIdle,
  };
  final percentage = switch (activity) {
    LspBusyActivity(:final percentage) ||
    LspIndexingActivity(:final percentage) => percentage,
    LspIdleActivity() => null,
  };
  return percentage == null
      ? label
      : '$label · ${context.l10n.statusLspActivityPercentage(percentage)}';
}

String? _lspActivityDetail(LspServerStateView server) {
  final activity = _activeLspActivity(server);
  final parts = [
    if (activity
        case LspBusyActivity(title: final title?) ||
            LspIndexingActivity(title: final title?))
      if (title.isNotEmpty) title,
    if (activity
        case LspBusyActivity(message: final message?) ||
            LspIndexingActivity(message: final message?))
      if (message.isNotEmpty) message,
  ];
  return parts.isEmpty ? null : parts.join(' · ');
}
