import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../../../../../app/theme/studio_tokens.dart';
import '../../../../../l10n/studio_l10n.dart';
import '../../../../../shared/studio_code_block.dart';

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

/// Extracts a concise single-line target from Lua `run_code` JSON arguments.
String extractRunCodeTarget(String rawArguments, {bool rawSource = false}) {
  final code = decodeRunCodeArguments(rawArguments, rawSource: rawSource).code;
  if (code == null) return '';
  var leadingDirectives = rawSource;
  for (final line in code.split('\n')) {
    if (leadingDirectives && line.startsWith('--!')) continue;
    leadingDirectives = false;
    final trimmed = line.trim();
    if (trimmed.isNotEmpty) return trimmed;
  }
  return '';
}

/// Extracts optional `(code, args)` fields from `run_code` JSON arguments.
({String? code, Object? args}) decodeRunCodeArguments(
  String rawArguments, {
  bool rawSource = false,
}) {
  if (rawSource) return (code: rawArguments, args: null);
  final map = _decodeJsonObject(rawArguments);
  if (map == null) return (code: null, args: null);
  final code = map['code'] is String ? map['code'] as String : null;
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
    trimmed = '$raw'.trimRight();
    if (trimmed.isEmpty) return const (output: '', error: null);
    map = _decodeJsonObject(trimmed);
  }
  if (map == null) return (output: trimmed, error: null);

  if (map.containsKey('output') &&
      map.keys.every((key) => key == 'output' || key == 'error')) {
    final outputValue = map['output'];
    final errorValue = map['error'];
    final outputText = switch (outputValue) {
      null => '',
      String s => s.trimRight(),
      _ => _prettyJson(outputValue),
    };
    final errorText = switch (errorValue) {
      null => null,
      String s when s.trim().isEmpty => null,
      String s => s.trimRight(),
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
        final text = (entry['text'] as String).trimRight();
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
    this.codeBackgroundColor,
    this.outputBackgroundColor,
    super.key,
  });

  final String arguments;
  final bool rawSource;
  final String output;
  final String? error;
  final bool showCode;
  final bool showOutput;
  final bool includeError;
  final Color? codeBackgroundColor;
  final Color? outputBackgroundColor;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final codeBg = codeBackgroundColor ?? colors.surfaceContainerHighest;
    final outBg = outputBackgroundColor ?? colors.surface;

    final decodedArgs = showCode
        ? decodeRunCodeArguments(arguments, rawSource: rawSource)
        : null;
    final codeText = decodedArgs?.code?.trimRight();
    final hasCode = codeText != null && codeText.isNotEmpty;
    final argsText = decodedArgs?.args != null
        ? _prettyJson(decodedArgs!.args)
        : null;
    final rawFallbackArgs = showCode && !hasCode && arguments.trim().isNotEmpty
        ? arguments.trimRight()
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
      if (hasCode)
        StudioCodeBlock(
          text: codeText,
          language: 'lua',
          backgroundColor: codeBg,
          showHorizontalScrollbar: true,
        ),
      if (argsText != null)
        StudioCodeBlock(
          text: argsText,
          language: 'args',
          backgroundColor: outBg,
          showHorizontalScrollbar: true,
        ),
      if (rawFallbackArgs != null)
        StudioCodeBlock(
          text: rawFallbackArgs,
          language: context.l10n.timelineToolArguments,
          backgroundColor: codeBg,
          showHorizontalScrollbar: true,
        ),
      if (showOutput && outputText.isNotEmpty)
        StudioCodeBlock(
          text: outputText,
          language: null,
          backgroundColor: outBg,
          showHorizontalScrollbar: true,
        ),
      if (showErrorBlock)
        StudioCodeBlock(
          text: effectiveError,
          language: context.l10n.timelineToolDetailError,
          backgroundColor: Color.alphaBlend(
            colors.error.withValues(alpha: .08),
            outBg,
          ),
          headerBackgroundColor: Color.alphaBlend(
            colors.error.withValues(alpha: .07),
            Color.alphaBlend(colors.error.withValues(alpha: .08), outBg),
          ),
          borderColor: colors.error.withValues(alpha: .35),
          showHorizontalScrollbar: true,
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
  final p = primary?.trimRight();
  if (p != null && p.trim().isNotEmpty) return p;
  final f = fallback?.trimRight();
  if (f != null && f.trim().isNotEmpty) return f;
  return null;
}
