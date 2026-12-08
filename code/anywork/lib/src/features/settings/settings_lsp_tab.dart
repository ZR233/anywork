import '../../presentation/providers/lsp_store.dart';

import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/client_provider.dart';
import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/studio_messages.dart';
import 'settings_common.dart';
import 'settings_scope.dart';
import 'settings_views.dart';

class LspTab extends ConsumerStatefulWidget {
  const LspTab({super.key, required this.tabIndex});

  /// 本页在设置壳中的 tab 索引，用于「仅在可见时做显示观察」。
  final int tabIndex;

  @override
  ConsumerState<LspTab> createState() => _LspTabState();
}

class _LspTabState extends ConsumerState<LspTab> {
  String? _error;

  @override
  Widget build(BuildContext context) {
    // 只在 LSP tab 可见时观察 LSP topic；隐藏页不因 keep-alive 保持显示观察。
    final visible = ref.watch(settingsVisibleTabProvider) == widget.tabIndex;
    if (visible) ref.watch(settingsLspDemand);
    final lsp = ref.watch(settingsLspViewProvider);
    final workspaceId = lsp.workspaceId;
    final servers = lsp.servers;
    return SettingsPane(
      header: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SettingsHeader(
            title: context.l10n.settingsLspTitle,
            subtitle: context.l10n.settingsLspSubtitle,
            trailing: Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                TextButton.icon(
                  key: StudioDriverKeys.lspRefresh,
                  onPressed: () => unawaited(_run(_refresh)),
                  icon: const Icon(Icons.refresh),
                  label: Text(context.l10n.settingsLspRefresh),
                ),
                TextButton.icon(
                  key: StudioDriverKeys.lspProbe,
                  onPressed: workspaceId == null
                      ? null
                      : () => unawaited(_run(_probe)),
                  icon: const Icon(Icons.monitor_heart_outlined),
                  label: Text(context.l10n.settingsLspReload),
                ),
                TextButton.icon(
                  key: StudioDriverKeys.lspResetWorkspace,
                  onPressed: workspaceId == null || servers.isEmpty
                      ? null
                      : () => unawaited(_run(_resetWorkspace)),
                  icon: const Icon(Icons.restart_alt),
                  label: Text(context.l10n.settingsLspResetWorkspace),
                ),
              ],
            ),
          ),
          if (visible)
            SettingsObservationStatus<LspStateSnapshot>(
              sync: ref.watch(lspStoreProvider.select((state) => state.sync)),
            ),
        ],
      ),
      children: [
        const SizedBox(height: 16),
        if (servers.isNotEmpty)
          SettingsGroup(
            children: [
              for (final server in servers)
                _LspSettingsRow(
                  server: server,
                  onReset: workspaceId == null
                      ? null
                      : () => unawaited(_run(() => _resetServer(server.id))),
                ),
            ],
          )
        else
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

  Future<void> _refresh() {
    return ref.read(anyworkClientProvider).directoryCommands.refreshLspState();
  }

  Future<void> _probe() {
    return ref.read(anyworkClientProvider).directoryCommands.probeLspServer();
  }

  Future<void> _resetServer(String serverId) {
    return ref
        .read(anyworkClientProvider)
        .directoryCommands
        .resetLspServer(serverId);
  }

  Future<void> _resetWorkspace() {
    return ref
        .read(anyworkClientProvider)
        .directoryCommands
        .resetLspWorkspace();
  }

  Future<void> _run(Future<void> Function() operation) async {
    try {
      setState(() => _error = null);
      await operation();
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    }
  }
}

class _LspSettingsRow extends StatelessWidget {
  const _LspSettingsRow({required this.server, required this.onReset});

  final LspServerStateView server;
  final VoidCallback? onReset;

  @override
  Widget build(BuildContext context) {
    return SettingsResourceRow(
      title: server.displayName,
      icon: Icons.code_outlined,
      actions: [
        const SizedBox(width: 8),
        TextButton.icon(
          key: StudioDriverKeys.lspResetServer(server.id),
          onPressed: onReset,
          icon: const Icon(Icons.restart_alt),
          label: Text(context.l10n.settingsLspReset),
        ),
      ],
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
