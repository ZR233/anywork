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
      final twoColumns = constraints.maxWidth >= 2 * minColumnWidth + gap;
      final halfWidth = (constraints.maxWidth - gap) / 2;
      return Wrap(
        spacing: gap,
        runSpacing: gap,
        children: [
          for (var i = 0; i < fields.length; i++)
            SizedBox(
              width:
                  twoColumns && !(i == fields.length - 1 && fields.length.isOdd)
                  ? halfWidth
                  : constraints.maxWidth,
              child: fields[i],
            ),
        ],
      );
    },
  );
}
