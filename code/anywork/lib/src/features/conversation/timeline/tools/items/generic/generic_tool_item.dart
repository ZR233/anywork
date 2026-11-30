import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/studio_code_block.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_data_artifact.dart';
import '../../../state/tool_presentation.dart';
import '../../../widgets/timeline_activity_row.dart';
import '../../../widgets/timeline_content_range_view.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/terminal_detail_body.dart';
import '../../support/tool_detail_panel.dart';
import '../../support/tool_detail_values.dart';
import '../../tool_item_adapter.dart';

/// Fallback adapter for unknown or custom `presentationContract` tools (`generic@1`).
class GenericToolItem extends StructuredTimelineToolAdapter {
  const GenericToolItem();

  static const String contractId = 'generic@1';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher =>
      const TimelineToolMatcher.contract(contractId);

  @override
  TimelineToolBodyPolicy get bodyPolicy => const TimelineToolBodyPolicy(
    requiresJsonObjectArguments: false,
    readsStructuredOutput: false,
  );

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      item.name.trim().isEmpty || item.name == 'Tool'
      ? l10n.timelineToolFallback
      : item.name;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(Icons.build_outlined);

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) =>
      result is String
      ? toolTextResult(l10n, result)
      : [
          ToolDetailText(
            l10n.timelineToolDetailResult,
            jsonEncode(result),
            code: true,
          ),
        ];

  // The name alone does not establish shell or orchestration semantics.
  String? _source(TimelineToolPresentation item) {
    if (item.name != 'exec' ||
        !const {'', contractId}.contains(item.presentationContract)) {
      return null;
    }
    final arguments = decodeJsonObject(item.arguments);
    return arguments['code'] is String ? arguments['code'] as String : null;
  }

  Map<String, dynamic>? _receipt(ToolDataArtifact data) => switch (data) {
    ToolDataArtifactPresent(value: final Map<String, dynamic> value)
        when value.containsKey('output') &&
            value.containsKey('error') &&
            value.keys.every((key) => key == 'output' || key == 'error') &&
            value['output'] is String &&
            (value['error'] == null || value['error'] is String) =>
      value,
    _ => null,
  };

  @override
  bool showsOutputWindow(TimelineToolItemContext context) =>
      _source(context.item) == null ||
      context.item.forwardedCallIds.isNotEmpty ||
      _receipt(context.controller.toolData) == null;

  @override
  List<Widget> buildExpandedChildren(
    TimelineToolItemContext context,
    TimelineToolExpandedSlots slots,
  ) {
    final source = _source(context.item);
    if (source == null) return super.buildExpandedChildren(context, slots);
    final l10n = context.l10n;
    final item = context.item;
    final data = context.controller.toolData;
    final receipt = _receipt(data);
    final forwarded = item.forwardedCallIds.isNotEmpty;
    final values = <ToolDetailValue>[
      if (forwarded) ...[
        if (item.output.isNotEmpty)
          ToolDetailText(
            l10n.timelineToolDetailResult,
            item.output,
            code: true,
          ),
        if (data case ToolDataArtifactPresent(:final value))
          ToolDetailText(
            l10n.timelineToolDetailResult,
            jsonEncode(value),
            code: true,
          ),
      ] else if (receipt != null) ...[
        if ((receipt['output'] as String).isNotEmpty)
          ToolDetailText(
            l10n.timelineToolDetailResult,
            receipt['output'] as String,
            code: true,
          ),
        if (receipt['error'] case final String error when error.isNotEmpty)
          ToolDetailText(l10n.timelineToolDetailStderr, error, code: true),
      ] else ...[
        if (item.output.isNotEmpty)
          ToolDetailText(
            l10n.timelineToolDetailResult,
            item.output,
            code: true,
          ),
        ...decodeOutputData(l10n, item.output, data),
      ],
    ];
    final output = <Widget>[
      if (values.isNotEmpty) TerminalDetailBody(values: values),
      ...?slots.declaredContents,
      if (data is ToolDataArtifactPending) Text(l10n.timelineToolReadReading),
    ];
    final children = <Widget>[
      StudioCodeBlock(
        text: source,
        language: 'Lua',
        showHorizontalScrollbar: true,
      ),
      if (forwarded)
        TimelineActivityDisclosure(
          key: ValueKey('timeline-exec-raw:${item.id}'),
          titleBuilder: (_, expanded) => TimelineActivityRow(
            icon: Icons.data_object,
            label: l10n.timelineToolDetailResult,
            expanded: expanded,
          ),
          children: output,
        )
      else
        ...output,
      if (item.error case final String error
          when error.isNotEmpty &&
              !values.whereType<ToolDetailText>().any(
                (v) => v.text.contains(error),
              ))
        Text(error),
      if (context.additionalContentBuilder case final builder?)
        Builder(builder: builder),
    ];
    return [
      TimelineBodyReadQualification(
        value: context.controller.callbackEpoch,
        child: TimelineToolDetailPanel(children: children),
      ),
    ];
  }
}
