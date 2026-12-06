import 'dart:convert';

import '../../widgets/timeline_expandable_item.dart';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../shared/studio_code_block.dart';
import '../../../../../shared/studio_markdown.dart';
import '../../state/chat_payload_reading.dart';
import '../../widgets/timeline_resource_range_view.dart';
import '../../tools/support/tool_detail_panel.dart';
import '../../tools/support/tool_detail_values.dart';
import '../../widgets/content_layout_witness.dart';
import '../../widgets/timeline_activity_row.dart';
import '../work_group_member_adapter.dart';

/// 渲染工作组内的文件变更条目。
class FileChangeMemberItem extends WorkGroupMemberAdapter {
  const FileChangeMemberItem();

  @override
  String get id => 'work_group.file_change';

  @override
  WorkGroupMemberMatcher get matcher =>
      const WorkGroupMemberMatcher.kind(WorkGroupMemberKind.fileChange);

  @override
  Widget build(WorkGroupMemberContext context) {
    final l10n = context.l10n;
    final member = context.member as WorkGroupFileChange;
    final parsed = _parseFileChangePayload(context, member);
    final path = parsed.path;
    final label = path != null
        ? l10n.workGroupFileChanged(path)
        : l10n.workGroupFileChangeTitle;

    final detailValues = <ToolDetailValue>[
      if (path != null) ToolDetailText(l10n.timelineToolDetailFile, path),
      if (parsed.action != null)
        ToolDetailText(l10n.timelineToolDetailStatus, parsed.action!),
    ];

    final bodyWidgets = <Widget>[
      for (final leaf in chatResourceLeaves(
        context.latestData ?? _payload(member.payloadJson),
      ))
        _buildResource(context, member, leaf.path, leaf.resource),
    ];

    final expandedChildren = <Widget>[
      if (detailValues.isNotEmpty)
        TimelineToolDetailPanel(
          children: [
            TimelineToolSemanticBody(values: detailValues),
            ...bodyWidgets,
          ],
        )
      else
        ...bodyWidgets,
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
    final expandable = expandedChildren.isNotEmpty;

    if (!expandable) {
      return TimelineActivityRow(
        icon: Icons.description_outlined,
        label: label,
        expandable: false,
      );
    }

    return TimelineExpandableItem(
      initiallyExpanded: context.initiallyExpanded,
      onExpansionChanged: context.onExpansionChanged,
      titleBuilder: (_, expanded) => TimelineActivityRow(
        icon: Icons.description_outlined,
        label: label,
        expanded: expanded,
        expandable: true,
      ),
      children: expandedChildren,
    );
  }

  Widget _buildResource(
    WorkGroupMemberContext context,
    WorkGroupFileChange member,
    String key,
    ResourceContentRef ref,
  ) {
    final id = '${member.id}:$key';
    Widget render(String text) =>
        context.bodyBuilder?.call(id, text) ??
        StudioPlainText(id: id, text: text);
    Widget witness(String text, Widget child) {
      final clock = context.monotonicMicros;
      final onLayout = context.onContentLayout;
      if (text.trim().isEmpty || clock == null || onLayout == null) {
        return child;
      }
      return ContentLayoutWitness(
        itemId: member.id,
        monotonicMicros: clock,
        onContentLayout: onLayout,
        isDisplayActive: context.isDisplayActive,
        child: child,
      );
    }

    return TimelineResourceRangeView(
      key: ValueKey((member.id, key)),
      itemId: member.id,
      field: key,
      resource: ref,
      label: key,
      disclosed: true,
      bodyBuilder: render,
      witness: witness,
    );
  }
}

class _ParsedFileChange {
  const _ParsedFileChange({this.path, this.action, this.formattedJson});

  final String? path;
  final String? action;
  final String? formattedJson;
}

_ParsedFileChange _parseFileChangePayload(
  WorkGroupMemberContext context,
  WorkGroupFileChange member,
) {
  final (:data, :formattedJson) = context.readPayload(member.payloadJson);
  final path =
      _nonEmpty(data?['path']) ??
      _nonEmpty(data?['summary']) ??
      (member.summary.trim().isNotEmpty &&
              member.summary.trim() != 'File change'
          ? member.summary.trim()
          : null);
  final action =
      _nonEmpty(data?['action']) ??
      _nonEmpty(data?['changeKind']) ??
      _nonEmpty(data?['operation']) ??
      _nonEmpty(data?['kind']);
  return _ParsedFileChange(
    path: path,
    action: action,
    formattedJson: formattedJson,
  );
}

String? _nonEmpty(Object? value) {
  if (value is! String) return null;
  final trimmed = value.trim();
  return trimmed.isEmpty ? null : trimmed;
}

Object? _payload(String raw) {
  try {
    return jsonDecode(raw);
  } on FormatException {
    return null;
  }
}
