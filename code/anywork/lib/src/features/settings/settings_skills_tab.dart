import '../../presentation/providers/typed_observation.dart';

import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/studio_client.dart' show DomainSyncStatus;
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/client_provider.dart';
import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/resource_labels.dart';
import 'settings_common.dart';
import 'settings_scope.dart';
import 'settings_views.dart';

class SkillsTab extends ConsumerStatefulWidget {
  const SkillsTab({super.key, required this.tabIndex});

  /// 本页在设置壳中的 tab 索引，用于「仅在可见时做显示观察」。
  final int tabIndex;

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

  String? _currentProjectId() =>
      ref.read(settingsSkillsViewProvider).workspaceId;

  @override
  Widget build(BuildContext context) {
    // 只在 Skills tab 可见时观察当前 project 的 Skills topic；隐藏页不做显示观察。
    final visible = ref.watch(settingsVisibleTabProvider) == widget.tabIndex;
    final selection = ref.watch(settingsSkillsViewProvider);
    final workspaceId = selection.workspaceId;
    final observation = visible && workspaceId != null
        ? ref.watch(observe<SkillsStateSnapshot>(workspaceId))
        : null;
    final catalog = observation?.value;
    final settings = selection.settings;
    final summaries = catalog?.summaries ?? const <SkillSummaryView>[];
    final catalogRevision = catalog?.catalogRevision ?? 0;
    // 项目/catalog 身份变化时释放旧搜索：不把旧 project 的结果混进新作用域。
    if (workspaceId != _lastProjectId ||
        catalogRevision != _lastCatalogRevision) {
      _lastProjectId = workspaceId;
      _lastCatalogRevision = catalogRevision;
      _searchTimer?.cancel();
      _searchRequest += 1;
      _searchMatches = null;
      if (visible && _query.isNotEmpty) _scheduleSearch(_query);
    }
    final skills = _query.isEmpty
        ? _allSkills(summaries, {
            for (final name in catalog?.skills ?? const <String>[]) name: '',
            for (final name in settings?.disabled ?? const <String>[]) name: '',
            for (final (name, source) in selection.activeSkills) name: source,
          })
        : (_searchMatches ?? const <SkillSummaryView>[]);
    final disabledSkills = settings?.disabled.toSet() ?? const <String>{};
    return SettingsPane(
      header: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SettingsHeader(
            title: context.l10n.settingsSkillsTitle,
            subtitle: context.l10n.settingsSkillsSubtitle,
            trailing: FilledButton.icon(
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
                  : _discoverSkills,
            ),
          ),
          if (observation != null)
            SettingsObservationStatus<SkillsStateSnapshot>(
              sync: DomainSyncStatus.fromObservation(observation),
              resourceKey: workspaceId,
            ),
        ],
      ),
      toolbar: SettingsSearchField(
        hintText: context.l10n.settingsFilterSkills,
        onChanged: _onSearchChanged,
      ),
      children: [
        if (skills.isNotEmpty)
          SettingsGroup(
            children: [
              for (final skill in skills)
                _skillTile(context, skill, disabledSkills.contains(skill.name)),
            ],
          ),
        if (skills.isEmpty) ...[
          const SizedBox(height: 12),
          SettingsEmptyMessage(
            icon: Icons.extension_outlined,
            title: workspaceId == null
                ? context.l10n.settingsOpenProjectToDiscoverSkills
                : context.l10n.settingsNoSkillsMatchFilter,
            body: workspaceId == null
                ? context.l10n.settingsSkillsDiscoverySources
                : context.l10n.settingsClearSearchOrDiscoverAgain,
          ),
        ],
        if (_discoverError != null) ...[
          const SizedBox(height: 12),
          SettingsInlineError(message: _discoverError!),
        ],
        if (_saveError != null) ...[
          const SizedBox(height: 12),
          SettingsInlineError(message: _saveError!),
        ],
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
          labels: ResourceLabel.skill(skill.source),
          style: context.text.titleSmall,
        ),
      ),
      subtitle: !expanded && summary.isNotEmpty
          ? Text(summary, maxLines: 2, overflow: TextOverflow.ellipsis)
          : null,
      trailing: Switch(
        key: ValueKey('skill-enabled-$fullName'),
        value: !disabled,
        onChanged: (selected) {
          unawaited(_saveDisabled(fullName, !selected));
        },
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
    Map<String, String> fallbackSources,
  ) {
    final byName = {for (final skill in summaries) skill.name: skill};
    for (final MapEntry(key: name, value: source) in fallbackSources.entries) {
      byName.putIfAbsent(
        name,
        () => SkillSummaryView(
          name: name,
          description: '',
          source: source,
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
    return byName.values.toList()..sort(
      (left, right) =>
          left.name.toLowerCase().compareTo(right.name.toLowerCase()),
    );
  }

  void _onSearchChanged(String value) {
    final query = value.trim();
    _searchTimer?.cancel();
    _searchRequest += 1;
    setState(() {
      _query = query;
      _searchMatches = null;
    });
    if (query.isNotEmpty) {
      _scheduleSearch(query);
    }
  }

  void _scheduleSearch(String query) {
    final request = _searchRequest;
    _searchTimer = Timer(const Duration(milliseconds: 150), () {
      unawaited(_searchSkills(query, request));
    });
  }

  Future<void> _searchSkills(String query, int request) async {
    try {
      final result = await ref
          .read(anyworkClientProvider)
          .directoryCommands
          .searchSkills(query);
      if (!mounted || request != _searchRequest || result == null) {
        return;
      }
      final workspaceId = _currentProjectId();
      if (workspaceId == null ||
          workspaceId != result.workspaceId ||
          ref.read(settingsVisibleTabProvider) != widget.tabIndex ||
          result.catalogRevision !=
              ref
                  .read(observe<SkillsStateSnapshot>(workspaceId))
                  .value
                  ?.catalogRevision) {
        return;
      }
      setState(() => _searchMatches = result.matches);
    } catch (error) {
      if (mounted && request == _searchRequest) {
        setState(() => _discoverError = error.toString());
      }
    }
  }

  Future<void> _saveDisabled(String name, bool disabled) async {
    try {
      setState(() => _saveError = null);
      final settings = ref.read(settingsSkillsViewProvider).settings;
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

  Future<void> _discoverSkills() async {
    setState(() {
      _discovering = true;
      _discoverError = null;
    });
    try {
      await ref.read(anyworkClientProvider).directoryCommands.discoverSkills();
    } catch (error) {
      if (mounted) {
        setState(() => _discoverError = error.toString());
      }
    } finally {
      if (mounted) {
        setState(() => _discovering = false);
      }
    }
  }
}
