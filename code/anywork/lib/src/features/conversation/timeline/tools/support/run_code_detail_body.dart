import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../app/theme/studio_tokens.dart';
import '../../../../../l10n/studio_l10n.dart';
import '../../../../../shared/studio_markdown.dart';
import '../../../../../l10n/app_localizations.dart';
import 'tool_status_labels.dart';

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

/// Unwraps authored program output/errors and saved ACP MCP text envelopes.
/// Other objects (including asynchronous receipts and process results) retain
/// all their fields, so an identity/status or exit fact cannot disappear.
({String output, String? error}) decodeRunCodeOutput(String rawOutput) =>
    decodeRunCodeOutputValue(rawOutput);

/// Unwraps clean human-readable output and optional error from either a
/// decoded JSON object or raw serialized text.
({String output, String? error}) decodeRunCodeOutputValue(Object? raw) {
  if (raw == null) return const (output: '', error: null);
  final Map<Object?, Object?>? map;
  final String trimmed;
  if (raw is Map<Object?, Object?>) {
    map = raw;
    trimmed = '';
  } else {
    trimmed = '$raw';
    if (trimmed.isEmpty) return const (output: '', error: null);
    map = _decodeJsonObject(trimmed);
  }
  if (map == null) {
    try {
      final value = jsonDecode(trimmed);
      if (value is List) return (output: _prettyJson(value), error: null);
    } on FormatException {
      // Plain output remains literal, including its trailing newlines.
    }
    return (output: trimmed, error: null);
  }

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

  final content = map['content'];
  if (content is List<Object?>) {
    final texts = <String>[];
    for (final entry in content) {
      if (entry is Map<Object?, Object?> &&
          entry['type'] == 'text' &&
          entry['text'] is String) {
        final text = (entry['text'] as String);
        if (text.isNotEmpty) texts.add(text);
      }
    }
    if (texts.isNotEmpty) {
      return (output: texts.join('\n'), error: null);
    }
  }

  return (output: _prettyJson(map), error: null);
}

/// Clean, readable code-mode detail body showing Lua code, optional non-empty
/// structured `args`, and unwrapped output/error blocks.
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
    final colors = context.colors;

    final decodedArgs = !showCode
        ? null
        : rawSource
        ? (code: arguments, args: null)
        : decodeRunCodeArguments(arguments);
    final codeText = decodedArgs?.code;
    final hasCode = codeText != null && codeText.trim().isNotEmpty;
    final argsText = decodedArgs?.args != null
        ? _prettyJson(decodedArgs!.args)
        : null;
    final rawFallbackArgs = showCode && !hasCode && arguments.trim().isNotEmpty
        ? arguments
        : null;

    final decodedOut = showOutput
        ? decodeRunCodeOutput(output)
        : const (output: '', error: null);
    final outputText = decodedOut.output;

    final effectiveError = includeError
        ? _firstNonEmpty(error, decodedOut.error)
        : null;
    final showErrorBlock =
        effectiveError != null && effectiveError.trim() != outputText.trim();

    final blocks = <Widget>[
      if (hasCode) StudioMarkdownCodeBlock(code: codeText, language: 'lua'),
      if (argsText != null)
        StudioMarkdownCodeBlock(
          code: argsText,
          language: 'json',
          label: context.l10n.timelineToolArguments,
        ),
      if (rawFallbackArgs != null)
        StudioMarkdownCodeBlock(
          code: rawFallbackArgs,
          language: runCodeOutputLanguage(rawFallbackArgs),
          label: context.l10n.timelineToolArguments,
        ),
      if (showOutput && outputText.isNotEmpty)
        StudioMarkdownCodeBlock(
          code: outputText,
          language: runCodeOutputLanguage(outputText),
        ),
      if (showErrorBlock)
        Container(
          padding: const EdgeInsets.all(8),
          decoration: BoxDecoration(
            color: colors.error.withValues(alpha: .08),
            border: Border.all(color: colors.error.withValues(alpha: .35)),
            borderRadius: BorderRadius.circular(8),
          ),
          child: StudioMarkdownCodeBlock(
            code: effectiveError,
            language: runCodeOutputLanguage(effectiveError),
            label: context.l10n.timelineToolDetailError,
          ),
        ),
    ];

    if (blocks.isEmpty) return const SizedBox.shrink();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var i = 0; i < blocks.length; i++)
          Padding(
            padding: EdgeInsets.only(bottom: i + 1 < blocks.length ? 6 : 0),
            child: blocks[i],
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

/// Shared Native/ACP title, with protocol-only status names normalized.
String runCodeRowLabel(AppLocalizations l10n, String status, String source) {
  final normalized = switch (status) {
    'pending' => 'queued',
    'inProgress' => 'running',
    'unknown' => '',
    _ => status,
  };
  final target = extractRunCodeTarget(source);
  return [
    toolStatusTitle(l10n, normalized, l10n.timelineToolNameRunCode),
    if (target.isNotEmpty) target,
  ].join(' · ');
}

String runCodeOutputLanguage(String output) {
  try {
    final value = jsonDecode(output);
    return value is Map || value is List ? 'json' : 'plaintext';
  } on FormatException {
    return 'plaintext';
  }
}
