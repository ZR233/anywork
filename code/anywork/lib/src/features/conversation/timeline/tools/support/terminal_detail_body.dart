import 'package:material_ui/material_ui.dart';

import '../../../../../app/theme/studio_tokens.dart';
import '../../../../../l10n/studio_l10n.dart';
import '../../../../../shared/studio_code_block.dart';
import 'tool_detail_panel.dart';
import 'tool_detail_values.dart';

/// Terminal content keeps whitespace and joins the enclosing selection area.
/// Only stderr needs a stream label; stdout and commands read in order.
class TerminalDetailBody extends StatelessWidget {
  const TerminalDetailBody({required this.values, super.key});

  final List<ToolDetailValue> values;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      for (final value in values)
        Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: switch (value) {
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
        ),
    ],
  );

  Widget _codeBlock(BuildContext context, String title, String text) {
    final colors = context.colors;
    final isCommand = title == context.l10n.timelineToolDetailProgram;
    final isStderr = title == context.l10n.timelineToolDetailStderr;
    final background = isStderr
        ? Color.alphaBlend(colors.error.withValues(alpha: .08), colors.surface)
        : isCommand
        ? colors.surfaceContainerHighest
        : colors.surface;
    return StudioCodeBlock(
      text: text,
      language: isStderr ? title : null,
      backgroundColor: background,
      headerBackgroundColor: Color.alphaBlend(
        colors.error.withValues(alpha: .07),
        background,
      ),
      borderColor: isStderr ? colors.error.withValues(alpha: .35) : null,
      showHorizontalScrollbar: true,
    );
  }
}
