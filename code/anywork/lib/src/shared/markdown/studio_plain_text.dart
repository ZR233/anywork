import 'package:material_ui/material_ui.dart';

/// Standard Flutter Text renderer for syntax-free bodies; parent [SelectionArea]
/// preserves verbatim selection and copying.
class StudioPlainText extends StatelessWidget {
  const StudioPlainText({
    required this.id,
    required this.text,
    this.style,
    super.key,
  });

  final String id;
  final String text;
  final TextStyle? style;

  @override
  Widget build(BuildContext context) =>
      Text(text, key: ValueKey('plain-text-$id'), style: style, softWrap: true);
}
