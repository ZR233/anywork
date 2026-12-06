import '../../../../../../l10n/app_localizations.dart';
import '../../../../../../shared/typed_json.dart';
import '../../support/tool_detail_values.dart';

/// Current requests nest the fields; older evaluation records may be flat.
Map<String, dynamic> evaluationFields(Map<String, dynamic> value) {
  final nested = jsonObject(value['evaluation']);
  return nested.isEmpty ? value : nested;
}

List<ToolDetailValue> evaluationDetails(
  AppLocalizations l10n,
  Map<String, dynamic> fields,
) {
  final outcome = jsonStringValue(fields['outcome']);
  final rating = jsonStringValue(fields['rating']);
  final comment = jsonStringValue(fields['comment']);
  return [
    if (outcome != null)
      ToolDetailText(l10n.timelineToolDetailStatus, switch (outcome) {
        'passed' => l10n.modelDetailEvaluationPassed,
        'failed' => l10n.modelDetailEvaluationFailed,
        'notRated' => l10n.modelDetailEvaluationNotRated,
        _ => outcome,
      }),
    if (rating != null)
      ToolDetailText(l10n.timelineToolDetailRating, rating)
    else ...[
      if (fields['quality'] case final num quality)
        ToolDetailText(l10n.modelDetailQuality, '$quality/5'),
      if (fields['instructionFollowing'] case final num instruction)
        ToolDetailText(l10n.modelDetailInstructionFollowing, '$instruction/5'),
    ],
    if (fields['revision'] case final int revision)
      ToolDetailText(l10n.agentInfoRevision, '$revision'),
    if (comment != null)
      ToolDetailText(l10n.timelineToolDetailComment, comment),
  ];
}
