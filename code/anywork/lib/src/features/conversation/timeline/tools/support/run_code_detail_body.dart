import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../l10n/studio_l10n.dart';
import 'terminal_detail_body.dart';
import 'tool_detail_values.dart';

/// Extracts the first nonblank source line after the leading directives.
String extractRunCodeTarget(String source) {
  var leadingDirectives = true;
  for (final line in source.split('\n')) {
    if (leadingDirectives && line.startsWith('--!')) continue;
    leadingDirectives = false;
    final trimmed = line.trim();
    if (trimmed.isNotEmpty) return trimmed;
  }
  return '';
}

/// Unwraps clean human-readable output and optional error from either a
/// decoded JSON object or raw serialized text.
({String output, String? error}) decodeRunCodeOutputValue(Object? raw) {
  if (raw == null) return const (output: '', error: null);
  if (raw is String) return (output: raw, error: null);
  if (raw is! Map<Object?, Object?>) {
    return (output: _prettyJson(raw), error: null);
  }
  final map = raw;

  if (map.containsKey('output') &&
      map.keys.every((key) => key == 'output' || key == 'error')) {
    final outputValue = map['output'];
    final errorValue = map['error'];
    final outputText = switch (outputValue) {
      null => '',
      String s => s,
      _ => _prettyJson(outputValue),
    };
    final errorText = switch (errorValue) {
      null => null,
      String s when s.trim().isEmpty => null,
      String s => s,
      _ => _prettyJson(errorValue),
    };
    return (output: outputText, error: errorText);
  }

  return (output: _prettyJson(map), error: null);
}

/// Known Lua source and authored result text use the same execution layout as
/// command and ACP bodies, with wrapping for readability in the timeline.
class RunCodeDetailBody extends StatelessWidget {
  const RunCodeDetailBody({
    this.arguments = '',
    this.output = '',
    this.error,
    super.key,
  });

  final String arguments;
  final String output;
  final String? error;

  @override
  Widget build(BuildContext context) => TerminalDetailBody(
    wrap: true,
    values: [
      if (error case final failure? when failure.trim().isNotEmpty)
        ToolDetailText(
          context.l10n.timelineToolDetailError,
          failure,
          code: true,
        ),
      ...runCodeSourceValues(arguments),
      if (output.isNotEmpty)
        ToolDetailText(context.l10n.timelineToolOutput, output, code: true),
    ],
  );
}

List<ToolDetailValue> runCodeSourceValues(String source) => [
  if (source.trim().isNotEmpty)
    ToolDetailText(luaSourceLabel, source, code: true),
];

String _prettyJson(Object? value) {
  try {
    return const JsonEncoder.withIndent('  ').convert(value);
  } catch (_) {
    return '$value';
  }
}
