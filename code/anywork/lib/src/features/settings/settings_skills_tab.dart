import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/studio_client.dart'
    show DomainSyncPhase, DomainSyncStatus;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/typed_observation.dart';
import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/resource_labels.dart';
import 'settings_common.dart';
import 'settings_scope.dart';
import 'settings_views.dart';

class SkillsTab extends ConsumerStatefulWidget {
  const SkillsTab({
    super.key,
    required this.visible,
    required this.workspaceId,
    this.discoverySource,
    this.onManage,
  });

  final bool visible;
  final String? workspaceId;
  final Widget? discoverySource;
  final VoidCallback? onManage;

  @override
  ConsumerState<SkillsTab> createState() => _SkillsTabState();
}

class _SkillsTabState extends ConsumerState<SkillsTab> {
  String _query = '';
  bool _discovering = false;
  String? _discoverError;
  String? _saveError;
  Timer? _searchTimer;
  int _searchRequest = 0;
  List<SkillSummaryView>? _searchMatches;
  String? _lastProjectId;
  int? _lastCatalogRevision;
  final Set<String> _expandedSkillNames = {};

  @override
  void dispose() {
    _searchTimer?.cancel();
    super.dispose();
  }

  bool _lastVisible = false;
  String? _searchError;
  bool get _readOnly => widget.onManage != null;

  @override
  Widget build(BuildContext context) {
    final workspaceId = widget.workspaceId;
    final observation = widget.visible && workspaceId != null
        ? ref.watch(observe<SkillsStateSnapshot>(workspaceId))
        : null;
    final sync = observation == null
        ? null
        : DomainSyncStatus.fromObservation(observation);
    final value = observation?.value;
    final catalog = value?.workspaceId == workspaceId ? value : null;
    final settings = ref.watch(settingsSkillsViewProvider);
    final catalogRevision = catalog?.state.value?.catalogRevision;
    if (workspaceId != _lastProjectId ||
        catalogRevision != _lastCatalogRevision ||
        widget.visible != _lastVisible) {
      _lastProjectId = workspaceId;
      _lastCatalogRevision = catalogRevision;
      _lastVisible = widget.visible;
      _invalidateSearch();
      _scheduleSearch();
    }
    final query = _query.toLowerCase();
    final all = _allSkills(catalog?.summaries ?? const [], {
      ...?catalog?.skills,
      if (!_readOnly) ...?settings?.disabled,
    });
    final skills = query.isEmpty
        ? all
        : ({
            for (final skill in all)
              if ('${skill.name} ${skill.description}'.toLowerCase().contains(
                query,
              ))
                skill.name: skill,
            for (final skill in _searchMatches ?? const <SkillSummaryView>[])
              skill.name: skill,
          }.values.toList()..sort(_compareSkills));
    final disabledSkills = settings?.disabled.toSet() ?? const <String>{};
    final grouped = <String, List<SkillSummaryView>>{};
    if (_readOnly) {
      for (final skill in skills) {
        (grouped[skill.source] ??= []).add(skill);
      }
    }
    return SettingsPane(
      header: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SettingsHeader(
            title: context.l10n.settingsSkillsTitle,
            subtitle: '',
            trailing: _readOnly
                ? OutlinedButton.icon(
                    key: const ValueKey('settings-manage-skills'),
                    onPressed: widget.onManage,
                    icon: const Icon(Icons.settings_outlined),
                    label: Text(context.l10n.settingsManageGlobal),
                  )
                : FilledButton.icon(
                    key: StudioDriverKeys.skillsDiscover,
                    icon: _discovering
                        ? const SizedBox.square(
                            dimension: 18,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : const Icon(Icons.travel_explore),
                    label: Text(
                      _discovering
                          ? context.l10n.settingsDiscovering
                          : context.l10n.settingsDiscover,
                    ),
                    onPressed: workspaceId == null || _discovering
                        ? null
                        : () => unawaited(_discoverSkills(workspaceId)),
                  ),
          ),
          if (sync != null)
            SettingsObservationStatus<SkillsStateSnapshot>(
              sync: sync,
              resourceKey: workspaceId,
            ),
        ],
      ),
      toolbar: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (widget.discoverySource case final selector?) ...[
            Text(
              context.l10n.settingsSkillDiscoveryProject,
              style: context.text.labelMedium,
            ),
            const SizedBox(height: 4),
            selector,
            const SizedBox(height: 10),
          ],
          SettingsSearchField(
            hintText: context.l10n.settingsFilterSkills,
            onChanged: _onSearchChanged,
          ),
        ],
      ),
      children: [
        if (_readOnly)
          for (final MapEntry(key: source, value: entries) in grouped.entries)
            SettingsSectionPanel(
              title:
                  ResourceLabel.fromSkill(source)?.text(context) ??
                  (source.isEmpty
                      ? context.l10n.settingsSkillUnknownSource
                      : source),
              children: [
                SettingsGroup(
                  children: [
                    for (final skill in entries)
                      _skillTile(
                        context,
                        skill,
                        disabledSkills.contains(skill.name),
                      ),
                  ],
                ),
              ],
            )
        else if (skills.isNotEmpty)
          SettingsGroup(
            children: [
              for (final skill in skills)
                _skillTile(context, skill, disabledSkills.contains(skill.name)),
            ],
          ),
        if (skills.isEmpty && sync?.phase != DomainSyncPhase.connecting)
          SettingsEmptyMessage(
            icon: Icons.extension_outlined,
            title: _query.isNotEmpty
                ? context.l10n.settingsNoSkillsMatchFilter
                : !_readOnly && workspaceId == null
                ? context.l10n.settingsChooseSkillDiscoveryProject
                : context.l10n.settingsProjectSkillsEmpty,
            body: '',
          ),
        for (final message in [
          ...?catalog?.warnings,
          ?_searchError,
          ?_discoverError,
          ?_saveError,
        ])
          Padding(
            padding: const EdgeInsets.only(top: 12),
            child: SettingsInlineError(message: message),
          ),
      ],
    );
  }

  Widget _skillTile(
    BuildContext context,
    SkillSummaryView skill,
    bool disabled,
  ) {
    final expanded = _expandedSkillNames.contains(skill.name);
    final summary = skill.description;
    final fullName = skill.name;
    return ExpansionTile(
      controlAffinity: ListTileControlAffinity.leading,
      key: PageStorageKey('skill-details-$fullName'),
      initiallyExpanded: expanded,
      onExpansionChanged: (value) => setState(() {
        if (value) {
          _expandedSkillNames.add(fullName);
        } else {
          _expandedSkillNames.remove(fullName);
        }
      }),
      tilePadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 4),
      childrenPadding: const EdgeInsets.fromLTRB(48, 0, 16, 14),
      shape: const Border(),
      collapsedShape: const Border(),
      title: Tooltip(
        message: fullName,
        child: ResourceTitle(
          fullName,
          labels: _readOnly ? const [] : ResourceLabel.skill(skill.source),
          style: context.text.titleSmall,
        ),
      ),
      subtitle: !expanded && summary.isNotEmpty
          ? Text(summary, maxLines: 2, overflow: TextOverflow.ellipsis)
          : null,
      trailing: _readOnly
          ? (disabled
                ? Tooltip(
                    message: context.l10n.settingsSkillDisabledGlobally,
                    child: const Icon(Icons.block, size: 18),
                  )
                : null)
          : Tooltip(
              message: context.l10n.settingsSkillGlobalSwitch,
              child: Switch(
                key: ValueKey('skill-enabled-$fullName'),
                value: !disabled,
                onChanged: (selected) =>
                    unawaited(_saveDisabled(fullName, !selected)),
              ),
            ),
      children: [
        if (summary.isNotEmpty)
          Align(
            alignment: Alignment.centerLeft,
            child: SelectableText(
              key: PageStorageKey('skill-description-$fullName'),
              summary,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          ),
        if (skill.resourceBase.value.isNotEmpty) ...[
          if (summary.isNotEmpty) const SizedBox(height: 8),
          Align(
            alignment: Alignment.centerLeft,
            child: SelectableText(
              key: PageStorageKey('skill-source-$fullName'),
              skill.resourceBase.value,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          ),
        ],
      ],
    );
  }

  List<SkillSummaryView> _allSkills(
    List<SkillSummaryView> summaries,
    Set<String> fallbackNames,
  ) {
    final byName = {for (final skill in summaries) skill.name: skill};
    for (final name in fallbackNames) {
      byName.putIfAbsent(
        name,
        () => SkillSummaryView(
          name: name,
          description: '',
          source: '',
          providerId: '',
          modelInvocable: true,
          userInvocable: true,
          resourceBase: const SkillResourceBaseView(
            SkillResourceBaseKind.opaque,
            '',
          ),
        ),
      );
    }
    return byName.values.toList()..sort(_compareSkills);
  }

  int _compareSkills(SkillSummaryView left, SkillSummaryView right) =>
      left.name.toLowerCase().compareTo(right.name.toLowerCase());

  void _invalidateSearch() {
    _searchTimer?.cancel();
    _searchRequest += 1;
    _searchMatches = null;
    _searchError = null;
  }

  void _onSearchChanged(String value) {
    setState(() {
      _query = value.trim();
      _invalidateSearch();
    });
    _scheduleSearch();
  }

  void _scheduleSearch() {
    final workspaceId = widget.workspaceId;
    final revision = _lastCatalogRevision;
    if (!widget.visible ||
        workspaceId == null ||
        revision == null ||
        _query.isEmpty) {
      return;
    }
    final query = _query;
    final request = _searchRequest;
    _searchTimer = Timer(const Duration(milliseconds: 150), () {
      unawaited(_searchSkills(workspaceId, query, revision, request));
    });
  }

  Future<void> _searchSkills(
    String workspaceId,
    String query,
    int revision,
    int request,
  ) async {
    bool ownsResult() =>
        mounted &&
        widget.visible &&
        widget.workspaceId == workspaceId &&
        request == _searchRequest &&
        ref
                .read(observe<SkillsStateSnapshot>(workspaceId))
                .value
                ?.catalogRevision ==
            revision;
    try {
      final result = await ref
          .read(anyworkClientProvider)
          .directoryCommands
          .searchSkills(workspaceId, query);
      if (!ownsResult() || result.catalogRevision != revision) return;
      setState(() => _searchMatches = result.matches);
    } catch (error) {
      if (ownsResult()) setState(() => _searchError = error.toString());
    }
  }

  Future<void> _saveDisabled(String name, bool disabled) async {
    try {
      setState(() => _saveError = null);
      final settings = ref.read(settingsSkillsViewProvider);
      if (settings == null) return;
      await ref
          .read(anyworkClientProvider)
          .settingsCommands
          .applySettingsField(SkillDisabledCommand(name, disabled));
    } catch (error) {
      if (mounted) {
        setState(() => _saveError = error.toString());
      }
    }
  }

  Future<void> _discoverSkills(String workspaceId) async {
    setState(() {
      _discovering = true;
      _discoverError = null;
    });
    try {
      await ref
          .read(anyworkClientProvider)
          .directoryCommands
          .discoverSkills(workspaceId);
    } catch (error) {
      if (mounted && workspaceId == widget.workspaceId) {
        setState(() => _discoverError = error.toString());
      }
    } finally {
      if (mounted && workspaceId == widget.workspaceId) {
        setState(() => _discovering = false);
      }
    }
  }
}
