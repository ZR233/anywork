import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/theme/studio_tokens.dart';

import 'package:anywork_client/studio_client.dart';

import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/use_client_resource.dart';
import '../../l10n/studio_l10n.dart';

/// The committed SettingsSection projected to the existing index-based
/// visibility consumers. This is display visibility only, never navigation state.
///
/// Visible tabs share the Client’s typed observations.
final settingsVisibleTabProvider =
    NotifierProvider<SettingsVisibleTabNotifier, int>(
      SettingsVisibleTabNotifier.new,
      name: 'settingsVisibleTabProvider',
    );

class SettingsVisibleTabNotifier extends Notifier<int> {
  @override
  int build() => 0;

  void select(int index) {
    if (state != index) state = index;
  }
}

/// 单个设置页局部 topic 的传输连接提示。
///
/// 业务内容始终来自 store 的 last-known 值。connecting / ready / idle 不占布局；
/// failed 给出 retry，重连中保留原来的警告行。
class SettingsObservationStatus<T extends Object> extends ConsumerWidget {
  const SettingsObservationStatus({
    required this.sync,
    this.resourceKey,
    super.key,
  });

  final DomainSyncStatus sync;
  final Object? resourceKey;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (sync.phase == DomainSyncPhase.idle ||
        sync.phase == DomainSyncPhase.connecting ||
        sync.phase == DomainSyncPhase.ready) {
      return const SizedBox.shrink();
    }
    final failed = sync.phase == DomainSyncPhase.failed;
    final message = sync.errorMessage?.trim();
    final label = (message == null || message.isEmpty)
        ? (failed
              ? context.l10n.settingsSshStateFailed
              : context.l10n.settingsSyncStateReconnecting)
        : message;
    return Padding(
      padding: const EdgeInsets.only(top: 12),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          Icon(
            failed ? Icons.error_outline : Icons.sync_problem_outlined,
            size: 16,
            color: failed ? context.colors.error : context.statusColors.warning,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              label,
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          ),
          if (failed)
            TextButton.icon(
              key: ValueKey('settings-observation-retry-$T'),
              onPressed: () =>
                  ref.read(anyworkClientProvider).retryResource<T>(resourceKey),
              icon: const Icon(Icons.refresh, size: 16),
              label: Text(context.l10n.sidebarRetry),
            ),
        ],
      ),
    );
  }
}

/// The settings pane leases its resource only while it is visible.
final settingsProfilesDemand = Provider.autoDispose<void>((ref) {
  final client = ref.watch(anyworkClientProvider);
  useClientResource(
    ref,
    client.channels.observeAgentProfiles,
    owner: 'settings-profiles',
  );
});
final settingsLspDemand = Provider.autoDispose<void>((ref) {
  final client = ref.watch(anyworkClientProvider);
  useClientResource(ref, client.channels.observeLsp, owner: 'settings-lsp');
});
final settingsBotsDemand = Provider.autoDispose<void>((ref) {
  final client = ref.watch(anyworkClientProvider);
  useClientResource(ref, client.channels.observeBots, owner: 'settings-bots');
});
final settingsMcpDemand = Provider.autoDispose.family<void, McpScope>((
  ref,
  scope,
) {
  final client = ref.watch(anyworkClientProvider);
  useClientResource(
    ref,
    () => client.channels.observeMcpCatalog(scope),
    owner: 'settings-mcp',
  );
});
final settingsSkillsDemand = Provider.autoDispose.family<void, String>((
  ref,
  key,
) {
  final client = ref.watch(anyworkClientProvider);
  useClientResource(
    ref,
    () => client.channels.observeSkills(key),
    owner: 'settings-skills',
  );
});
