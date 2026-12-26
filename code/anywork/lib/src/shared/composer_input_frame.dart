import 'package:material_ui/material_ui.dart';

import 'composer_action_button.dart';

/// Shared input decoration and toolbar geometry. Business owners supply the
/// editor, protocol-specific configuration and qualified actions.
class ComposerInputFrame extends StatelessWidget {
  const ComposerInputFrame({
    super.key,
    required this.editor,
    this.attachments,
    required this.primaryAction,
    this.configuration,
    this.attachmentAction,
    this.creationCard = false,
    this.compact = false,
    this.dragging = false,
    this.referenceDragging = false,
    this.referenceDropRevision = 0,
  });

  final Widget editor;
  final Widget? attachments;
  final Widget primaryAction;
  final Widget? configuration;
  final Widget? attachmentAction;
  final bool creationCard;
  final bool compact;
  final bool dragging;
  final bool referenceDragging;
  final int referenceDropRevision;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final border = OutlineInputBorder(
      borderRadius: BorderRadius.circular(creationCard ? 12 : 14),
      borderSide: BorderSide(
        color: dragging
            ? colors.primary
            : colors.outlineVariant.withValues(alpha: 0.86),
      ),
    );
    final content = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        ?attachments,
        editor,
        Row(
          crossAxisAlignment: CrossAxisAlignment.center,
          children: [
            ?attachmentAction,
            const SizedBox(width: 6),
            Expanded(child: configuration ?? const SizedBox.shrink()),
            const SizedBox(width: 8),
            SizedBox.square(
              dimension: ComposerActionButton.dimension,
              child: primaryAction,
            ),
          ],
        ),
      ],
    );
    final radius = BorderRadius.circular(creationCard ? 12 : 14);
    final reduced = MediaQuery.disableAnimationsOf(context);
    final frame = Material(
      type: MaterialType.transparency,
      child: InputDecorator(
        decoration: InputDecoration(
          filled: true,
          fillColor: colors.surfaceContainerLowest,
          contentPadding: compact
              ? const EdgeInsets.fromLTRB(12, 6, 10, 6)
              : const EdgeInsets.fromLTRB(12, 8, 10, 10),
          border: border,
          enabledBorder: border,
        ),
        child: content,
      ),
    );
    // A foreground ring stays visible even when the TextField is focused.
    // Its decoration never changes editor constraints or file-drop behavior.
    return Stack(
      clipBehavior: Clip.none,
      children: [
        AnimatedContainer(
          key: const ValueKey('session-reference-target-feedback'),
          duration: reduced ? Duration.zero : const Duration(milliseconds: 120),
          curve: Curves.easeOutCubic,
          foregroundDecoration: BoxDecoration(
            borderRadius: radius,
            border: Border.all(
              color: referenceDragging ? colors.primary : Colors.transparent,
              width: 2,
            ),
          ),
          decoration: BoxDecoration(
            borderRadius: radius,
            boxShadow: [
              BoxShadow(
                color: colors.primary.withValues(
                  alpha: referenceDragging ? .14 : 0,
                ),
                blurRadius: 10,
                spreadRadius: 1,
              ),
            ],
          ),
          child: frame,
        ),
        if (referenceDropRevision > 0)
          Positioned.fill(
            child: IgnorePointer(
              child: TweenAnimationBuilder<double>(
                key: ValueKey('session-reference-drop-$referenceDropRevision'),
                tween: Tween(begin: 1, end: 0),
                duration: reduced
                    ? Duration.zero
                    : const Duration(milliseconds: 170),
                curve: Curves.easeOut,
                builder: (context, strength, _) => DecoratedBox(
                  decoration: BoxDecoration(
                    color: colors.primary.withValues(alpha: .07 * strength),
                    borderRadius: radius,
                    border: Border.all(
                      color: colors.primary.withValues(alpha: .6 * strength),
                      width: 2,
                    ),
                  ),
                ),
              ),
            ),
          ),
      ],
    );
  }
}
