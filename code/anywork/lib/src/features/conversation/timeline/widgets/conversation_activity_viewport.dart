import 'package:material_ui/material_ui.dart';

/// Allows a live status or read-only interaction to scroll within the footer's
/// available height.
class ConversationActivityViewport extends StatefulWidget {
  const ConversationActivityViewport({required this.child, super.key});

  final Widget child;

  @override
  State<ConversationActivityViewport> createState() =>
      _ConversationActivityViewportState();
}

class _ConversationActivityViewportState
    extends State<ConversationActivityViewport> {
  final _scroll = ScrollController(keepScrollOffset: false);

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Scrollbar(
    controller: _scroll,
    thumbVisibility: true,
    child: SingleChildScrollView(
      controller: _scroll,
      primary: false,
      child: SizedBox(width: double.infinity, child: widget.child),
    ),
  );
}
