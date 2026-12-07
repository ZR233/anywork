import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../app/theme/studio_tokens.dart';
import '../../../../../l10n/studio_l10n.dart';
import '../../../../../shared/markdown/studio_markdown_code_field.dart';
import '../../../../../shared/studio_code_block.dart';
import 'tool_detail_panel.dart';
import 'tool_detail_values.dart';

const luaSourceLabel = 'lua';

/// Execution detail content keeps whitespace and joins the enclosing selection area.
/// Only stderr needs a stream label; stdout and commands read in order.
class TerminalDetailBody extends StatelessWidget {
  const TerminalDetailBody({
    required this.values,
    this.wrap = false,
    super.key,
  });

  final List<ToolDetailValue> values;
  final bool wrap;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    spacing: 6,
    children: [
      for (final value in values)
        switch (value) {
          ToolDetailText(:final title, :final text)
              when title == context.l10n.timelineToolDetailExitCode &&
                  int.tryParse(text) != null =>
            Text(context.l10n.timelineToolExitCode(int.parse(text))),
          ToolDetailText(:final title, :final text, code: true) => _codeBlock(
            context,
            title,
            text,
          ),
          _ => TimelineToolSemanticBody(values: [value]),
        },
    ],
  );

  Widget _codeBlock(BuildContext context, String title, String text) {
    final colors = context.colors;
    final isLua = title == luaSourceLabel;
    final isCommand = isLua || title == context.l10n.timelineToolDetailProgram;
    final isDiagnostic =
        title == context.l10n.timelineToolDetailStderr ||
        title == context.l10n.timelineToolDetailError;
    final background = isDiagnostic
        ? Color.alphaBlend(colors.error.withValues(alpha: .08), colors.surface)
        : isCommand
        ? colors.surfaceContainerHighest
        : colors.surface;
    Widget block(String content) => StudioCodeBlock(
      text: content,
      language: isDiagnostic || isLua ? title : null,
      backgroundColor: background,
      headerBackgroundColor: isDiagnostic
          ? Color.alphaBlend(colors.error.withValues(alpha: .07), background)
          : null,
      borderColor: isDiagnostic ? colors.error.withValues(alpha: .35) : null,
      horizontalScroll: !wrap,
      showHorizontalScrollbar: !wrap,
    );
    Widget sourceBlock(String content, {bool showCopyButton = true}) =>
        StudioMarkdownCodeField(
          name: isLua ? 'lua' : 'text',
          code: content,
          showCopyButton: showCopyButton,
        );

    final preview = _executionPreview(text);
    if (preview == text) return isCommand ? sourceBlock(text) : block(text);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        isCommand
            ? sourceBlock('$preview…', showCopyButton: false)
            : block('$preview…'),
        Align(
          alignment: AlignmentDirectional.centerEnd,
          child: TextButton(
            onPressed: () => showDialog<void>(
              context: context,
              builder: (dialogContext) => AlertDialog(
                title: Text(title),
                content: SizedBox(
                  width: 720,
                  child: SingleChildScrollView(
                    child: isCommand ? sourceBlock(text) : block(text),
                  ),
                ),
                actions: [
                  if (!isCommand)
                    TextButton(
                      onPressed: () => unawaited(
                        Clipboard.setData(ClipboardData(text: text)),
                      ),
                      child: Text(
                        MaterialLocalizations.of(dialogContext).copyButtonLabel,
                      ),
                    ),
                  TextButton(
                    onPressed: () => Navigator.of(dialogContext).pop(),
                    child: Text(
                      MaterialLocalizations.of(dialogContext).closeButtonLabel,
                    ),
                  ),
                ],
              ),
            ),
            child: Text(context.l10n.timelineOutcomeShowMore),
          ),
        ),
      ],
    );
  }
}

/// Bound visual height even for many short lines. Scan code points so the
/// preview boundary never splits a supplementary Unicode character.
String _executionPreview(String text) {
  var end = 0;
  var lines = 1;
  for (final rune in text.runes) {
    if (end >= 2048 || (rune == 0x0A && lines == 14)) {
      return text.substring(0, end);
    }
    if (rune == 0x0A) lines++;
    end += rune > 0xFFFF ? 2 : 1;
  }
  return text;
}
