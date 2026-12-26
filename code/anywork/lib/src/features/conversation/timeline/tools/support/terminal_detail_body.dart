import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../app/theme/studio_tokens.dart';
import '../../../../../l10n/studio_l10n.dart';
import '../../../../../shared/markdown/studio_markdown_code_block.dart';
import '../../../../../shared/studio_code_block.dart';
import '../../../../../shared/studio_copy_button.dart';
import 'tool_detail_panel.dart';
import 'tool_detail_values.dart';

const luaSourceLabel = 'lua';

/// Execution detail content keeps whitespace and joins the enclosing selection area.
/// Only stderr needs a stream label; stdout and commands read in order.
class TerminalDetailBody extends StatelessWidget {
  const TerminalDetailBody({
    required this.values,
    this.wrap = false,
    this.fullInline = false,
    this.copySource = true,
    this.copyResult = true,
    this.resultFields = const [],
    this.rawResult,
    super.key,
  });

  final List<ToolDetailValue> values;
  final bool wrap;

  /// The enclosing reading surface provides scrolling for the full payload.
  final bool fullInline;
  final bool copySource;
  final bool copyResult;

  final List<ToolDetailValue> resultFields;

  /// Non-equivalent public serialization of the displayed result fields.
  final String? rawResult;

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
          ToolDetailText(:final title, :final text, code: false)
              when title == context.l10n.timelineToolDetailResult =>
            TerminalResultText(
              text: text,
              bounded: !fullInline,
              copy: copyResult,
            ),
          ToolDetailText(:final title, :final text, code: true) => _codeBlock(
            context,
            title,
            text,
          ),
          _ => TimelineToolSemanticBody(values: [value]),
        },
      if (resultFields.isNotEmpty)
        TimelineToolSemanticBody(values: resultFields),
      if (rawResult case final raw?)
        if (fullInline)
          StudioCodeBlock(
            text: raw,
            language: context.l10n.timelineToolOutput,
            horizontalScroll: false,
            showCopyButton: copyResult,
          )
        else
          _showFullText(
            context,
            context.l10n.timelineToolDetailResult,
            raw,
            (text) => SelectableText(text),
          ),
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
      showCopyButton: (isCommand ? copySource : copyResult) && content == text,
      horizontalScroll: !wrap && !fullInline,
      showHorizontalScrollbar: !wrap && !fullInline,
    );
    if (fullInline) return block(text);
    if (isCommand) {
      return StudioMarkdownCodeBlock(
        code: text,
        language: isLua ? 'lua' : 'plaintext',
        limitPreview: true,
        showCopy: copySource,
      );
    }
    final preview = _executionPreview(text);
    if (preview == text) return block(text);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        block('$preview…'),
        _showFullText(context, title, text, block, copy: copyResult),
      ],
    );
  }
}

/// A compact, selectable result, distinct from source and diagnostic blocks.
class TerminalResultText extends StatelessWidget {
  const TerminalResultText({
    required this.text,
    this.bounded = true,
    this.copy = true,
    super.key,
  });

  final String text;
  final bool bounded;
  final bool copy;

  @override
  Widget build(BuildContext context) {
    final preview = bounded ? _executionPreview(text) : text;
    final clipped = preview != text;
    final label = context.l10n.timelineToolDetailResult;
    final style = context.text.bodySmall?.copyWith(
      color: context.colors.onSurface,
      height: 1.4,
    );
    final displayed = clipped ? '$preview…' : preview;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                label,
                style: context.text.labelSmall?.copyWith(
                  color: context.colors.onSurfaceVariant,
                ),
              ),
            ),
            if (copy && !clipped)
              StudioCopyIconButton(
                text: text,
                tooltip: MaterialLocalizations.of(context).copyButtonLabel,
                copiedTooltip: context.l10n.markdownCodeCopied,
              ),
          ],
        ),
        if (SelectionContainer.maybeOf(context) == null)
          SelectableText(displayed, style: style)
        else
          Text(displayed, style: style, softWrap: true),
        if (clipped)
          _showFullText(
            context,
            label,
            text,
            (text) => SelectableText(text, style: style),
            copy: copy,
          ),
      ],
    );
  }
}

Widget _showFullText(
  BuildContext context,
  String title,
  String text,
  Widget Function(String) body, {
  bool copy = true,
}) => Align(
  alignment: AlignmentDirectional.centerEnd,
  child: TextButton(
    onPressed: () => showDialog<void>(
      context: context,
      builder: (dialogContext) => AlertDialog(
        title: Text(title),
        content: SizedBox(
          width: 720,
          child: SingleChildScrollView(child: body(text)),
        ),
        actions: [
          if (copy)
            TextButton(
              onPressed: () =>
                  unawaited(Clipboard.setData(ClipboardData(text: text))),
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
);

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
