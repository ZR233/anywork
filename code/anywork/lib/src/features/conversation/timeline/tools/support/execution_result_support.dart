import '../../../../../l10n/app_localizations.dart';
import 'tool_detail_values.dart';

String? _stream(AppLocalizations l10n, Object? value) => switch (value) {
  null => null,
  final String text => text,
  _ => throw FormatException(l10n.timelineToolStreamMalformed),
};

/// Projects process facts without deriving exit status from a scheduler state.
/// The legacy `exitCode` field is read only for saved command results.
List<ToolDetailValue> toolExecutionResult(
  AppLocalizations l10n,
  Object? value,
) {
  // Spawned exec returns its logical PID before process start or completion.
  // This is an identity receipt, not evidence of a successful command.
  if (value is String) {
    return [ToolDetailText(l10n.timelineToolDetailTask, value, code: true)];
  }
  if (value is! Map<String, dynamic>) {
    return [ToolDetailUnavailable(l10n.timelineToolExecutionMalformed)];
  }
  final stdout = _stream(l10n, value['stdout']);
  final stderr = _stream(l10n, value['stderr']);
  return [
    if (stdout != null && stdout.isNotEmpty)
      ToolDetailText(l10n.timelineToolDetailStdout, stdout, code: true),
    if (stderr != null && stderr.isNotEmpty)
      ToolDetailText(l10n.timelineToolDetailStderr, stderr, code: true),
    ...toolResultFields(
      l10n,
      value,
      toolDiagnosticFields(l10n),
      unavailableWhenEmpty: false,
    ),
    if (value['code'] ?? value['exitCode'] case final int code)
      ToolDetailText(l10n.timelineToolDetailExitCode, '$code'),
    if (value['signal'] case final Object signal)
      ToolDetailText(l10n.timelineToolDetailSignal, '$signal'),
    if (value['timedOut'] == true)
      ToolDetailText(
        l10n.timelineToolDetailStatus,
        l10n.timelineToolStatusTimedOut,
      ),
  ];
}
