import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/theme/studio_tokens.dart';

import 'package:anywork_client/studio_client.dart';

import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/use_client_resource.dart';
import '../../presentation/providers/lsp_store.dart';
import '../../presentation/providers/mcp_store.dart';
import '../../presentation/providers/thread_lsp_store.dart';
import '../../presentation/providers/recovery_store.dart';
import '../../presentation/providers/settings_store.dart';
import '../../presentation/providers/skills_store.dart';
import '../../presentation/providers/bots_store.dart';
import '../../l10n/studio_l10n.dart';

export 'package:anywork_client/studio_client.dart' show BridgeSettingsScopeKind;

/// The committed SettingsSection projected to the existing index-based
/// visibility consumers. This is display visibility only, never navigation state.
///
/// Visible tabs acquire their resource through the shared Client topic registry.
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

/// A visible tab owns demand for the topics it renders.
void watchSettingsScope(
  WidgetRef ref, {
  required bool visible,
  required BridgeSettingsScopeKind kind,
  String? workspaceId,
}) {
  if (!visible) return;
  for (final topic in bridgeSettingsScopeTopics(kind, workspaceId)) {
    ref.watch(_settingsTopicDemandProvider(topic));
    ref.watch(settingsTopicSyncProvider(topic));
  }
}

final _settingsTopicDemandProvider = Provider.autoDispose
    .family<BridgeTopicLease, ProductTopic>((ref, topic) {
      final client = ref.watch(anyworkClientProvider);
      return useClientResource(
        ref,
        () => client.channels.acquireTopic(topic),
        owner: 'visible-settings-topic',
      );
    });

/// Generic settings topics exclude the migrated account domains. Account
/// connectors observe their repositories, including target-local failures.
final settingsTopicSyncProvider = Provider.autoDispose
    .family<DomainSyncStatus, ProductTopic>((ref, topic) {
      return switch (topic) {
        SettingsConfigTopic() => ref.watch(
          settingsStoreProvider.select((state) => state.configSync),
        ),
        RecoveryTopic() => ref.watch(
          recoveryStoreProvider.select((state) => state.sync),
        ),
        AgentProfilesTopic() => ref.watch(
          settingsStoreProvider.select((state) => state.agentProfilesSync),
        ),
        McpCatalogTopic(:final scope) => ref.watch(
          mcpCatalogByScopeProvider(scope).select((state) => state.sync),
        ),
        ThreadMcpTopic(:final threadId) => ref.watch(
          threadMcpProvider(threadId).select((state) => state.sync),
        ),
        ThreadLspTopic(:final threadId) => ref.watch(
          threadLspStoreProvider(threadId).select((state) => state.sync),
        ),
        LspTopic() => ref.watch(lspStoreProvider.select((state) => state.sync)),
        SkillsTopic(:final workspaceId) => ref.watch(
          skillsStoreProvider(workspaceId).select((state) => state.sync),
        ),
        ModelCatalogTopic() => throw ArgumentError.value(
          topic,
          'topic',
          'Account domains use repository observations, not settings topics',
        ),
        BotsTopic() => ref.watch(
          botsStoreProvider.select((state) => state.sync),
        ),
        ProjectDirectoryTopic() ||
        ThreadDirectoryTopic() ||
        AgentDirectoryTopic() ||
        SessionAgentsTopic() ||
        ThreadModeCatalogTopic() ||
        SessionCostsTopic() ||
        ChildInteractionsTopic() ||
        UpdaterTopic() ||
        PersistenceTopic() ||
        PersistenceQueueTopic() => const DomainSyncStatus(),
      };
    }, name: 'settingsTopicSyncProvider');

/// 单个设置页局部 topic 的传输连接提示。
///
/// 业务内容始终来自 store 的 last-known 值。connecting / ready / idle 不占布局；
/// failed 给出 retry，重连中保留原来的警告行。
class SettingsTopicStatus extends ConsumerWidget {
  const SettingsTopicStatus({required this.topic, super.key});

  final ProductTopic topic;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    ref.watch(_settingsTopicDemandProvider(topic));
    final sync = ref.watch(settingsTopicSyncProvider(topic));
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
              key: ValueKey('settings-topic-retry-${topic.runtimeType}'),
              onPressed: () =>
                  ref.read(anyworkClientProvider).retryResource(topic),
              icon: const Icon(Icons.refresh, size: 16),
              label: Text(context.l10n.sidebarRetry),
            ),
        ],
      ),
    );
  }
}
