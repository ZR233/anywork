import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import 'settings_common.dart';
import 'settings_web_search.dart';
import 'settings_delegation.dart';
import 'settings_speech.dart';
import 'settings_worktree_recovery.dart';
import '../update/connectors/studio_update_settings_connector.dart';

class GeneralTab extends StatefulWidget {
  const GeneralTab({
    super.key,
    required this.settings,
    required this.webSearch,
    required this.deepSeekWebSearch,
    this.webSearchAccountName,
    this.deepSeekAccountName,
    required this.onCommand,
    required this.onSaveWebSearch,
    required this.onDeepSeekSearchChanged,
    required this.onDeepSeekFetchChanged,
  });

  final GeneralSettingsView settings;
  final WebSearchSettingsView webSearch;
  final DeepSeekWebSearchSettingsView deepSeekWebSearch;
  final String? webSearchAccountName;
  final String? deepSeekAccountName;
  final Future<void> Function(SettingsFieldCommand) onCommand;
  final Future<WebSearchSettingsView> Function(List<SettingsFieldCommand>)
  onSaveWebSearch;
  final Future<void> Function(bool) onDeepSeekSearchChanged;
  final Future<void> Function(bool) onDeepSeekFetchChanged;

  @override
  State<GeneralTab> createState() => _GeneralTabState();
}

class _GeneralTabState extends State<GeneralTab> {
  String? _error;
  bool _savingLanguage = false;
  bool _savingAppearance = false;

  @override
  Widget build(BuildContext context) {
    return SettingsPane(
      header: SettingsHeader(
        title: context.l10n.settingsGeneralTitle,
        subtitle: '',
      ),
      children: [
        _buildAppearance(context),
        SpeechSettingsPanel(
          settings: widget.settings,
          onCommand: widget.onCommand,
        ),
        const DelegationDefaultsPanel(),
        const WorktreeRecoveryPanel(),
        SettingsSectionPanel(
          title: context.l10n.settingsNetworkGroup,
          children: [
            SettingsGroup(
              children: [
                WebSearchSettingsCard(
                  key: const ValueKey('web_search_settings'),
                  settings: widget.webSearch,
                  accountName: widget.webSearchAccountName,
                  onSave: widget.onSaveWebSearch,
                ),
                DeepSeekWebSearchSettingsCard(
                  key: const ValueKey('deepseek_web_search_settings'),
                  settings: widget.deepSeekWebSearch,
                  accountName: widget.deepSeekAccountName,
                  onSearchChanged: widget.onDeepSeekSearchChanged,
                  onFetchChanged: widget.onDeepSeekFetchChanged,
                ),
              ],
            ),
          ],
        ),
        SettingsSectionPanel(
          title: context.l10n.settingsUpdatesGroup,
          children: [
            const SettingsGroup(children: [StudioUpdateSettingsConnector()]),
          ],
        ),
      ],
    );
  }

  Widget _buildAppearance(BuildContext context) {
    final l10n = context.l10n;
    final settings = widget.settings;
    return SettingsSectionPanel(
      title: l10n.settingsAppearanceGroup,
      children: [
        SettingsGroup(
          children: [
            _buildLanguageField(context),
            SettingsToggleRow(
              icon: Icons.vertical_align_bottom,
              title: l10n.settingsFollowActiveTurn,
              subtitle: l10n.settingsFollowActiveTurnSubtitle,
              value: settings.followActiveTurn,
              onChanged: _savingAppearance
                  ? null
                  : (value) => unawaited(
                      _saveAppearance(GeneralFollowActiveTurnCommand(value)),
                    ),
            ),
            SettingsToggleRow(
              icon: Icons.view_agenda_outlined,
              title: l10n.settingsCompactTimeline,
              subtitle: l10n.settingsCompactTimelineSubtitle,
              value: settings.compactTimeline,
              onChanged: _savingAppearance
                  ? null
                  : (value) => unawaited(
                      _saveAppearance(GeneralCompactTimelineCommand(value)),
                    ),
            ),
            SettingsToggleRow(
              icon: Icons.notifications_active_outlined,
              title: l10n.settingsInteractionSound,
              value: settings.interactionSound,
              onChanged: _savingAppearance
                  ? null
                  : (value) => unawaited(
                      _saveAppearance(GeneralInteractionSoundCommand(value)),
                    ),
            ),
            SettingsToggleRow(
              icon: Icons.light_mode_outlined,
              title: l10n.settingsKeepScreenAwake,
              value: settings.keepScreenAwake,
              onChanged: _savingAppearance
                  ? null
                  : (value) => unawaited(
                      _saveAppearance(GeneralKeepScreenAwakeCommand(value)),
                    ),
            ),
            if (_error != null)
              Padding(
                padding: const EdgeInsets.all(14),
                child: SettingsInlineError(message: _error!),
              ),
          ],
        ),
      ],
    );
  }

  Widget _buildLanguageField(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          DropdownMenu<UiLanguage>(
            // DropdownMenu owns its displayed selection. Recreate it from
            // canonical state after saves (including failures) or relabeling.
            key: ValueKey((
              widget.settings.language,
              _savingLanguage,
              context.l10n.localeName,
            )),
            initialSelection: widget.settings.language,
            enabled: !_savingLanguage,
            expandedInsets: EdgeInsets.zero,
            leadingIcon: const Icon(Icons.language),
            label: Text(context.l10n.settingsInterfaceLanguage),
            dropdownMenuEntries: [
              DropdownMenuEntry(
                value: UiLanguage.system,
                label: context.l10n.settingsLanguageSystem,
              ),
              const DropdownMenuEntry(value: UiLanguage.zh, label: '简体中文'),
              const DropdownMenuEntry(value: UiLanguage.en, label: 'English'),
            ],
            onSelected: (language) {
              if (language != null) unawaited(_saveLanguage(language));
            },
          ),
          const SizedBox(height: 6),
          Text(
            context.l10n.settingsInterfaceLanguageSubtitle,
            style: Theme.of(context).textTheme.bodySmall?.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _saveLanguage(UiLanguage language) async {
    if (_savingLanguage || language == widget.settings.language) return;
    setState(() {
      _savingLanguage = true;
      _error = null;
    });
    try {
      await widget.onCommand(GeneralLanguageCommand(language));
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    } finally {
      if (mounted) setState(() => _savingLanguage = false);
    }
  }

  Future<void> _saveAppearance(SettingsFieldCommand command) async {
    if (_savingAppearance) return;
    setState(() {
      _savingAppearance = true;
      _error = null;
    });
    try {
      await widget.onCommand(command);
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    } finally {
      if (mounted) setState(() => _savingAppearance = false);
    }
  }
}
