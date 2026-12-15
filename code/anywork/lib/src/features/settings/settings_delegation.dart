import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/settings_store.dart';
import '../../shared/delegation_labels.dart';
import '../../shared/studio_driver_keys.dart';
import 'settings_common.dart';

class DelegationDefaultsPanel extends ConsumerWidget {
  const DelegationDefaultsPanel({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final store = ref.watch(settingsStoreProvider);
    final defaults = store.canonical?.delegation;
    if (defaults == null) return const SizedBox.shrink();
    final commands = ref.read(anyworkClientProvider).settingsCommands;
    final modeCommand = store.commands['delegation:mode'];
    final preferenceCommand = store.commands['delegation:preference'];
    final modeField = InputDecorator(
      decoration: InputDecoration(
        labelText: context.l10n.delegationDefaultMode,
        contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
      ),
      child: DropdownButtonHideUnderline(
        child: DropdownButton<DelegationMode>(
          key: StudioDriverKeys.defaultDelegationMode,
          isExpanded: true,
          value: defaults.mode,
          items: [
            for (final mode in DelegationMode.values)
              DropdownMenuItem(
                value: mode,
                key: StudioDriverKeys.delegationModeOption('default', mode),
                child: Text(context.delegationModeLabel(mode)),
              ),
          ],
          onChanged: (mode) {
            if (mode != null) {
              unawaited(
                commands
                    .applySettingsField(DelegationModeCommand(mode))
                    .then<void>((_) {}, onError: (Object _, StackTrace _) {}),
              );
            }
          },
        ),
      ),
    );
    final preferenceField = InputDecorator(
      decoration: InputDecoration(
        labelText: context.l10n.delegationDefaultPreference,
        contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
      ),
      child: DropdownButtonHideUnderline(
        child: DropdownButton<DelegationPreference>(
          key: StudioDriverKeys.defaultDelegationPreference,
          isExpanded: true,
          value: defaults.preference,
          items: [
            for (final preference in DelegationPreference.values)
              DropdownMenuItem(
                value: preference,
                key: StudioDriverKeys.delegationPreferenceOption(
                  'default',
                  preference,
                ),
                child: Text(context.delegationPreferenceLabel(preference)),
              ),
          ],
          onChanged: (preference) {
            if (preference != null) {
              unawaited(
                commands
                    .applySettingsField(DelegationPreferenceCommand(preference))
                    .then<void>((_) {}, onError: (Object _, StackTrace _) {}),
              );
            }
          },
        ),
      ),
    );
    return SettingsSectionPanel(
      title: context.l10n.delegationSettingsTitle,
      children: [
        SettingsGroup(
          children: [
            Padding(
              padding: const EdgeInsets.all(16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  SettingsResponsiveFieldGrid(
                    children: [modeField, preferenceField],
                  ),
                  const SizedBox(height: 10),
                  Text(
                    '${context.delegationPreferenceHint(defaults.preference)} (${context.l10n.delegationOnlyAutomatic})',
                    style: context.text.bodySmall?.copyWith(
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                  if (modeCommand?.isPending == true ||
                      preferenceCommand?.isPending == true) ...[
                    const SizedBox(height: 8),
                    Text(
                      context.l10n.settingsModelSaving,
                      style: context.text.bodySmall?.copyWith(
                        color: context.colors.onSurfaceVariant,
                      ),
                    ),
                  ],
                  if (modeCommand?.error case final failure?) ...[
                    const SizedBox(height: 8),
                    SettingsInlineError(message: failure.message),
                  ],
                  if (preferenceCommand?.error case final failure?) ...[
                    const SizedBox(height: 8),
                    SettingsInlineError(message: failure.message),
                  ],
                ],
              ),
            ),
          ],
        ),
      ],
    );
  }
}
