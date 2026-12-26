import 'package:material_ui/material_ui.dart';

/// The editor's shared two-column field grid. Wrap keeps field elements in
/// place when the available width changes, preserving text and keyboard focus.
class AccountEditorGrid extends StatelessWidget {
  const AccountEditorGrid({required this.fields, super.key});

  final List<Widget> fields;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      const gap = 16.0;
      final textScale = MediaQuery.textScalerOf(context).scale(16) / 16;
      final minColumnWidth = 320 * textScale;
      final width = constraints.maxWidth >= 2 * minColumnWidth + gap
          ? (constraints.maxWidth - gap) / 2
          : constraints.maxWidth;
      return Wrap(
        spacing: gap,
        runSpacing: gap,
        children: [
          for (final field in fields) SizedBox(width: width, child: field),
        ],
      );
    },
  );
}
