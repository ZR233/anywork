import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/studio_client.dart'
    show DomainSyncStatus, DomainSyncPhase;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/routing/app_route.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/account_domains.dart';
import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import 'agent_profile_acp_accounts.dart';
import 'agent_workspace_mode_label.dart';
import 'settings_agent_profile_dialog.dart';
import 'settings_agent_routes.dart';
import 'settings_common.dart';
import 'settings_scope.dart';
import 'settings_section.dart';
import '../../presentation/providers/typed_observation.dart';

String _systemAgentName(BuildContext context, AgentProfileView profile) {
  final localized = context.roleLabel(profile.id);
  return localized == profile.id ? profile.displayName : localized;
}

String _systemAgentDescription(BuildContext context, AgentProfileView profile) {
  final localized = context.roleDescription(profile.id);
  return localized == context.l10n.settingsRoleFallbackDescription
      ? profile.description
      : localized;
}

/// Agent Profile 设置页。系统 Profile 只读；用户 Profile 由各自 TOML 文件管理。
class AgentsTab extends ConsumerStatefulWidget {
  const AgentsTab({super.key, required this.tabIndex});

  /// 本页在设置壳中的 tab 索引，用于「仅在可见时做显示观察」。
  final int tabIndex;

  @override
  ConsumerState<AgentsTab> createState() => _AgentsTabState();
}

class _AgentsTabState extends ConsumerState<AgentsTab> {
  String _query = '';

  Future<void> _setSystemEnabled(AgentProfileView profile, bool enabled) async {
    await ref
        .read(anyworkClientProvider)
        .settingsCommands
        .setSystemAgentEnabled(profileId: profile.id, enabled: enabled);
  }

  Future<void> _editProfile([AgentProfileView? profile]) async {
    final openAccounts = await showDialog<bool>(
      context: context,
      builder: (context) => Consumer(
        builder: (context, ref, child) => AgentProfileDialog(
          profile: profile,
          onSave: ref
              .read(anyworkClientProvider)
              .settingsCommands
              .saveUserAgentProfile,
          accounts: ref.watch(modelSelectionAccountsProvider),
          acpAccounts: ref.watch(agentProfileAcpAccountsProvider),
          onOpenAcpAccounts: () => Navigator.pop(context, true),
        ),
      ),
    );
    if (openAccounts == true && mounted) {
      const SettingsRoute(section: SettingsSection.accounts).go(context);
    }
  }

  @override
  Widget build(BuildContext context) {
    // 只在 Agents tab 可见时观察 Agent Profiles topic；隐藏页不因 keep-alive 保持显示观察。
    final visible = ref.watch(settingsVisibleTabProvider) == widget.tabIndex;
    final observation = visible
        ? ref.watch(observe<AgentProfilesStateView>())
        : null;
    final profilesState = observation?.value;
    final sync = observation == null
        ? const DomainSyncStatus()
        : DomainSyncStatus.fromObservation(observation);
    final profiles = profilesState?.data.profiles ?? const <AgentProfileView>[];
    final acpAccounts =
        visible &&
            profiles.any((profile) => profile.binding is AcpAgentBindingView)
        ? ref.watch(agentProfileAcpAccountsProvider)
        : null;
    final filtered = profiles.where((profile) {
      final name = profile.system
          ? _systemAgentName(context, profile)
          : profile.displayName;
      return '$name ${profile.id} ${profile.description}'
          .toLowerCase()
          .contains(_query);
    }).toList();
    return SettingsPageLayout(
      header: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SettingsHeader(
            title: context.l10n.settingsAgentsTitle,
            subtitle: context.l10n.settingsAgentsSubtitle,
            trailing: FilledButton.icon(
              key: const ValueKey('agent-profile-add'),
              onPressed: _editProfile,
              icon: const Icon(Icons.add, size: 18),
              label: Text(context.l10n.settingsAgentsAddUserProfile),
            ),
          ),
          if (visible)
            SettingsObservationStatus<AgentProfilesStateView>(sync: sync),
        ],
      ),
      toolbar: SettingsSearchField(
        hintText: context.l10n.settingsFilterAgents,
        onChanged: (query) =>
            setState(() => _query = query.trim().toLowerCase()),
      ),
      child: ListView(
        key: const ValueKey('settings-pane-scroll'),
        children: [
          if (visible &&
              sync.phase != DomainSyncPhase.failed &&
              profilesState == null)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 16),
              child: Center(child: CircularProgressIndicator()),
            ),
          for (final system in [true, false]) ...[
            Builder(
              builder: (context) {
                final items = filtered
                    .where((profile) => profile.system == system)
                    .toList(growable: false);
                if (items.isEmpty && !system) {
                  return const SizedBox.shrink();
                }
                return SettingsSectionPanel(
                  title: system
                      ? context.l10n.settingsSystemAgentsGroup
                      : context.l10n.settingsUserAgentsGroup,
                  children: [
                    if (items.isNotEmpty)
                      SettingsGroup(
                        children: [
                          for (final profile in items)
                            SettingsResourceRow(
                              key: ValueKey('agent-profile-card-${profile.id}'),
                              icon: profile.system
                                  ? Icons.lock_outline
                                  : Icons.person_outline,
                              title: profile.system
                                  ? _systemAgentName(context, profile)
                                  : profile.displayName,
                              subtitle:
                                  '${profile.id} · ${profile.system ? _systemAgentDescription(context, profile) : profile.description}',
                              status: Text(
                                agentWorkspaceModeLabel(
                                  context,
                                  profile.workspaceMode,
                                ),
                                key: profile.system
                                    ? ValueKey(
                                        'system-agent-workspace-${profile.id}',
                                      )
                                    : null,
                                style: context.text.bodySmall?.copyWith(
                                  color: context.colors.onSurfaceVariant,
                                ),
                              ),
                              actions: [
                                if (profile.system)
                                  Switch(
                                    key: ValueKey(
                                      'system-agent-enabled-${profile.id}',
                                    ),
                                    value: profile.enabled,
                                    onChanged: (enabled) =>
                                        _setSystemEnabled(profile, enabled),
                                  )
                                else
                                  TextButton.icon(
                                    key: ValueKey(
                                      'agent-profile-edit-${profile.id}',
                                    ),
                                    onPressed: () => _editProfile(profile),
                                    icon: const Icon(
                                      Icons.edit_outlined,
                                      size: 16,
                                    ),
                                    label: Text(
                                      context.l10n.settingsAgentsEditTooltip,
                                    ),
                                  ),
                              ],
                              children: [
                                if (profile.binding case AcpAgentBindingView(
                                  :final accountId,
                                ))
                                  Text(
                                    '${context.l10n.accountsAcp} · ${agentProfileAcpAccountLabel(context, acpAccounts, accountId)}',
                                    style: context.text.bodySmall?.copyWith(
                                      color: context.colors.onSurfaceVariant,
                                    ),
                                  ),
                                if (profile.system)
                                  AgentRouteConnector(role: profile.id),
                              ],
                            ),
                        ],
                      ),
                  ],
                );
              },
            ),
          ],
        ],
      ),
    );
  }
}
