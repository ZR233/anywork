import 'package:material_ui/material_ui.dart';

import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../../state/tool_data_value.dart';
import '../../../state/tool_presentation.dart';
import '../../support/agent_result_support.dart';
import '../../support/structured_tool_adapter.dart';
import '../../support/task_state_values_support.dart';
import '../../support/tool_detail_values.dart';
import '../../support/tool_status_labels.dart';
import '../../tool_item_adapter.dart';
import 'agent_evaluation_fields.dart';

/// Adapter for `builtin.evaluate_agent@1` (and uncontracted live
/// `evaluate_agent` atoms).
class EvaluateAgentToolItem extends StructuredTimelineToolAdapter {
  const EvaluateAgentToolItem();

  static const String contractId = 'builtin.evaluate_agent@1';

  @override
  String get id => contractId;

  @override
  TimelineToolMatcher get matcher => const TimelineToolMatcher.anyOf([
    TimelineToolMatcher.contract(contractId),
    TimelineToolMatcher.toolName('evaluate_agent', requireEmptyContract: true),
  ]);

  @override
  String displayName(AppLocalizations l10n, TimelineToolPresentation item) =>
      l10n.timelineToolNameEvaluateAgent;

  @override
  TimelineToolIcon buildIcon(TimelineToolItemContext context) =>
      const TimelineToolIcon.data(Icons.fact_check_outlined);

  @override
  String? verb(AppLocalizations l10n, TimelineToolPresentation item) =>
      toolLifecycleVerb(
        item.statusString,
        running: l10n.timelineToolEvaluateAgentRunning,
        failed: l10n.timelineToolEvaluateAgentFailed,
        succeeded: l10n.timelineToolEvaluateAgentSucceeded,
        backgroundStarted: l10n.timelineToolStateBackgroundStarted,
        backgrounded: l10n.timelineToolStateBackgrounded,
      );

  @override
  String? rowTarget(AppLocalizations l10n, TimelineToolPresentation item) {
    final targetLabel = toolAgentRowTarget(item);
    final arguments = decodeJsonObject(item.arguments);
    final output = switch (item.toolData) {
      ToolDataArtifactPresent(:final value) => jsonObject(value),
      _ => <String, dynamic>{},
    };
    final rawComment =
        jsonStringValue(evaluationFields(arguments)['comment']) ??
        jsonStringValue(evaluationFields(output)['comment']) ??
        jsonStringValue(output['summary']);
    final excerpt = toolCompactExcerpt(rawComment);
    return switch ((targetLabel, excerpt)) {
      (final who?, final note?) => '$who · $note',
      (final who?, null) => who,
      (null, final note?) => note,
      (null, null) => null,
    };
  }

  @override
  List<ToolDetailValue> input(AppLocalizations l10n, String text) {
    final data = toolArguments(l10n, text);
    return [
      ...toolField(l10n, data, 'target', l10n.timelineToolDetailTarget),
      ...evaluationDetails(l10n, evaluationFields(data)),
    ];
  }

  @override
  List<ToolDetailValue> output(AppLocalizations l10n, Object? result) {
    if (result is! Map<String, dynamic>) {
      return toolAgentResult(l10n, result);
    }
    final source = evaluationFields(result);
    final values = <ToolDetailValue>[];
    final target =
        jsonStringValue(result['target']) ??
        jsonStringValue(source['target']) ??
        jsonStringValue(source['agentId']);
    if (target != null) {
      values.add(ToolDetailText(l10n.timelineToolDetailTarget, target));
    }
    final role =
        jsonStringValue(source['role']) ?? jsonStringValue(source['profileId']);
    if (role != null) {
      values.add(ToolDetailText(l10n.timelineToolDetailRole, role));
    }
    values.addAll(evaluationDetails(l10n, source));
    values.addAll(
      toolResultFields(l10n, toolTaskStateValues(l10n, result), {
        'status': l10n.timelineToolDetailStatus,
        'state': l10n.timelineToolDetailStatus,
        'summary': l10n.timelineToolDetailSummary,
        ...toolDiagnosticFields(l10n),
      }, unavailableWhenEmpty: false),
    );
    if (values.isEmpty && result.isNotEmpty) {
      return [ToolDetailUnavailable(l10n.timelineToolNoSemanticContent)];
    }
    return values;
  }
}
