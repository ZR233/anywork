import '../../widgets/timeline_expandable_item.dart';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../shared/studio_code_block.dart';
import '../../../../../shared/resource_labels.dart';
import '../../tools/support/tool_detail_panel.dart';
import '../../tools/support/tool_detail_values.dart';
import '../../widgets/timeline_activity_row.dart';
import '../work_group_member_adapter.dart';

/// 渲染工作组内的技能激活条目。
class SkillMemberItem extends WorkGroupMemberAdapter {
  const SkillMemberItem();

  @override
  String get id => 'work_group.skill';

  @override
  WorkGroupMemberMatcher get matcher =>
      const WorkGroupMemberMatcher.kind(WorkGroupMemberKind.skill);

  @override
  Widget build(WorkGroupMemberContext context) {
    final l10n = context.l10n;
    final member = context.member as WorkGroupSkill;
    final parsed = _parseSkillPayload(context, member);
    final name = parsed.name ?? l10n.workGroupSkillTitle;
    final label = l10n.workGroupSkillActivated(name);
    final badge = ResourceLabel.fromSkill(parsed.source);

    final detailValues = <ToolDetailValue>[
      ToolDetailText(l10n.workGroupSkillTitle, name),
      if (parsed.description != null && parsed.description != name)
        ToolDetailText(l10n.timelineToolDetailDescription, parsed.description!),
      if (parsed.path != null)
        ToolDetailText(l10n.timelineToolDetailFile, parsed.path!),
      if (badge == null && parsed.source != null)
        ToolDetailText(l10n.timelineToolDetailSource, parsed.source!),
    ];

    final expandedChildren = <Widget>[
      if (detailValues.isNotEmpty)
        TimelineToolDetailPanel(
          children: [TimelineToolSemanticBody(values: detailValues)],
        ),
      if (parsed.formattedJson != null && parsed.formattedJson != '{}')
        TimelineExpandableItem(
          titleBuilder: (_, expanded) => TimelineActivityRow(
            icon: Icons.data_object_outlined,
            label: l10n.timelineOutcomeRawRecord,
            expanded: expanded,
          ),
          children: [
            StudioCodeBlock(
              text: parsed.formattedJson!,
              horizontalScroll: false,
            ),
          ],
        ),
    ];
    if (context.detailsOnly) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: expandedChildren,
      );
    }
    return TimelineExpandableItem(
      initiallyExpanded: context.initiallyExpanded,
      onExpansionChanged: context.onExpansionChanged,
      titleBuilder: (_, expanded) => TimelineActivityRow(
        icon: Icons.auto_awesome_outlined,
        label: label,
        trailing: badge?.badge(context.buildContext),
        trailingMinWidth: 148,
        trailingSemantics: badge?.text(context.buildContext),
        expanded: expanded,
        expandable: true,
      ),
      children: expandedChildren,
    );
  }
}

class _ParsedSkill {
  const _ParsedSkill({
    this.name,
    this.description,
    this.source,
    this.path,
    this.formattedJson,
  });

  final String? name;
  final String? description;
  final String? source;
  final String? path;
  final String? formattedJson;
}

_ParsedSkill _parseSkillPayload(
  WorkGroupMemberContext context,
  WorkGroupSkill member,
) {
  final (:data, :formattedJson) = context.readPayload(member.payloadJson);
  final activation = data?['activation'] is Map<String, dynamic>
      ? data!['activation'] as Map<String, dynamic>
      : null;

  final name =
      _nonEmpty(activation?['name']) ??
      _nonEmpty(data?['name']) ??
      (member.name.trim().isNotEmpty && member.name.trim() != 'Skill'
          ? member.name.trim()
          : null);
  final description =
      _nonEmpty(activation?['summary']) ??
      _nonEmpty(activation?['description']) ??
      _nonEmpty(data?['summary']) ??
      (member.summary.trim().isNotEmpty && member.summary.trim() != 'Skill'
          ? member.summary.trim()
          : null);
  final base = activation?['resourceBase'];
  final path =
      _nonEmpty(activation?['path']) ??
      (base is Map<String, dynamic>
          ? _nonEmpty(base['path']) ?? _nonEmpty(base['url'])
          : null) ??
      _nonEmpty(data?['path']);
  final source =
      _nonEmpty(activation?['source']) ??
      _nonEmpty(activation?['scope']) ??
      _nonEmpty(data?['source']);

  return _ParsedSkill(
    name: name,
    description: description,
    source: source,
    path: path,
    formattedJson: formattedJson,
  );
}

String? _nonEmpty(Object? value) {
  if (value is! String) return null;
  final trimmed = value.trim();
  return trimmed.isEmpty ? null : trimmed;
}
