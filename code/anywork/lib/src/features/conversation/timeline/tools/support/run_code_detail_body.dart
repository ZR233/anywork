import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../l10n/app_localizations.dart';
import '../../../../../l10n/studio_l10n.dart';
import 'terminal_detail_body.dart';
import 'tool_detail_values.dart';

/// Returns `true` when [rawArguments] encodes a code-execution payload (with a
/// non-empty `code` string and without a shell `command` string).
bool hasCodeExecutionPayload(String rawArguments) {
  final map = _decodeJsonObject(rawArguments);
  if (map == null) return false;
  final code = map['code'];
  final command = map['command'];
  return code is String &&
      code.trim().isNotEmpty &&
      !(command is String && command.trim().isNotEmpty);
}

/// Decodes an already identified run_code: bare Lua, MCP RunInput.input, or
/// fixture code/args. This is not the heuristic for identifying unknown tools;
/// [hasCodeExecutionPayload] deliberately does not accept a lone input field.
({String? code, Object? args}) decodeRunCodeArguments(String rawArguments) {
  final map = _decodeJsonObject(rawArguments);
  if (map == null) return (code: rawArguments, args: null);
  final code = map['input'] is String
      ? map['input'] as String
      : map['code'] is String
      ? map['code'] as String
      : null;
  final args = map['args'];
  final hasNonEmptyArgs = switch (args) {
    null => false,
    Map<Object?, Object?> m => m.isNotEmpty,
    List<Object?> l => l.isNotEmpty,
    String s => s.trim().isNotEmpty,
    _ => true,
  };
  return (code: code, args: hasNonEmptyArgs ? args : null);
}

/// Only the Native run_code adapter passes its producer-authored tool data.
({String output, String? error}) runCodeResult(Object? data) {
  if (data case {'output': final String output, 'error': final String? error}
      when data.keys.every(
        const {'output', 'error', 'diagnostic', 'modelOutputBytes'}.contains,
      )) {
    // The Native producer supplies the user-facing diagnostic in `error`;
    // `diagnostic` is its typed counterpart and the byte budget is internal.
    return (output: output, error: error);
  }
  return (
    output: switch (data) {
      '' => '""',
      String text => text,
      _ => _prettyJson(data),
    },
    error: null,
  );
}

List<ToolDetailValue> runCodeResultValues(
  AppLocalizations l10n,
  ({String output, String? error}) result, {
  String? displayedError,
}) {
  final effectiveError = _firstNonEmpty(displayedError, result.error);
  return [
    if (result.error case final error?
        when error.trim().isNotEmpty && error.trim() != displayedError?.trim())
      ToolDetailText(l10n.timelineToolDetailError, error, code: true),
    if (result.output.isNotEmpty &&
        result.output != effectiveError &&
        result.output != result.error)
      ToolDetailText(l10n.timelineToolDetailResult, result.output),
  ];
}

/// Clean, readable code-mode detail body showing Lua code, optional non-empty
/// structured `args`, and literal background preview text.
class RunCodeDetailBody extends StatelessWidget {
  const RunCodeDetailBody({
    this.arguments = '',
    this.rawSource = false,
    this.output = '',
    this.error,
    this.showCode = true,
    this.showOutput = true,
    this.includeError = true,
    super.key,
  });

  final String arguments;
  final bool rawSource;
  final String output;
  final String? error;
  final bool showCode;
  final bool showOutput;
  final bool includeError;

  @override
  Widget build(BuildContext context) {
    final decodedArgs = !showCode
        ? null
        : rawSource
        ? (code: arguments, args: null)
        : decodeRunCodeArguments(arguments);
    final code = decodedArgs?.code;
    final resultValues = runCodeResultValues(context.l10n, (
      output: showOutput ? output : '',
      error: includeError ? error : null,
    ));
    final l10n = context.l10n;
    return TerminalDetailBody(
      wrap: true,
      values: [
        ...resultValues.where((value) => value is ToolDetailText && value.code),
        if (code != null && code.trim().isNotEmpty)
          ToolDetailText(luaSourceLabel, code, code: true),
        if (decodedArgs?.args case final args?)
          ToolDetailText(
            l10n.timelineToolArguments,
            _prettyJson(args),
            code: true,
          )
        else if (showCode && code == null && arguments.trim().isNotEmpty)
          ToolDetailText(l10n.timelineToolArguments, arguments, code: true),
        ...resultValues.where(
          (value) => value is ToolDetailText && !value.code,
        ),
      ],
    );
  }
}

Map<String, Object?>? _decodeJsonObject(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return null;
  try {
    final decoded = jsonDecode(trimmed);
    return decoded is Map<String, Object?> ? decoded : null;
  } on FormatException {
    return null;
  }
}

String _prettyJson(Object? value) {
  try {
    return const JsonEncoder.withIndent('  ').convert(value);
  } catch (_) {
    return '$value';
  }
}

String? _firstNonEmpty(String? primary, String? fallback) {
  final p = primary;
  if (p != null && p.trim().isNotEmpty) return p;
  final f = fallback;
  if (f != null && f.trim().isNotEmpty) return f;
  return null;
}
