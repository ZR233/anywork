import 'package:material_ui/material_ui.dart';

import '../app/theme/studio_tokens.dart';
import 'studio_badges.dart';
import 'studio_copy_button.dart';

/// Joins a surrounding document selection, or enables local selection.
class StudioSelectable extends StatelessWidget {
  const StudioSelectable({super.key, required this.child});

  final Widget child;

  @override
  Widget build(BuildContext context) =>
      SelectionContainer.maybeOf(context) == null
      ? SelectionArea(child: child)
      : child;
}

/// A selectable diagnostic, optionally with a one-click copy action.
class StudioDiagnosticText extends StatelessWidget {
  const StudioDiagnosticText(
    this.message, {
    super.key,
    this.textKey,
    this.style,
    this.copyable = false,
  });

  final String message;
  final Key? textKey;
  final TextStyle? style;
  final bool copyable;

  @override
  Widget build(BuildContext context) {
    final text = StudioSelectable(
      child: Text(message, key: textKey, style: style),
    );
    if (!copyable || message.trim().isEmpty) return text;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: text),
        const SizedBox(width: 4),
        StudioCopyIconButton(text: message),
      ],
    );
  }
}

class StudioEmptyState extends StatelessWidget {
  const StudioEmptyState({
    required this.icon,
    required this.title,
    this.message,
    this.maxWidth = 380,
    this.iconSize = 44,
    super.key,
  });

  final IconData icon;
  final String title;
  final String? message;
  final double maxWidth;
  final double iconSize;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    return ConstrainedBox(
      constraints: BoxConstraints(maxWidth: maxWidth),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          StudioIconBadge(icon: icon, size: iconSize),
          const SizedBox(height: 14),
          Text(
            title,
            style: Theme.of(context).textTheme.titleMedium?.copyWith(
              color: context.colors.onSurface,
              fontWeight: FontWeight.w700,
            ),
            textAlign: TextAlign.center,
          ),
          if (message case final text?) ...[
            const SizedBox(height: 6),
            Text(
              text,
              style: Theme.of(context).textTheme.bodySmall
                  ?.copyWith(color: colors.onSurfaceVariant),
              textAlign: TextAlign.center,
            ),
          ],
        ],
      ),
    );
  }
}

class StudioInlineMessage extends StatelessWidget {
  const StudioInlineMessage({
    required this.icon,
    required this.message,
    this.color,
    super.key,
  });

  final IconData icon;
  final String message;
  final Color? color;

  @override
  Widget build(BuildContext context) {
    final foreground = color ?? Theme.of(context).colorScheme.onSurfaceVariant;
    return Row(
      children: [
        Icon(icon, size: 16, color: foreground),
        const SizedBox(width: 7),
        Expanded(
          child: StudioDiagnosticText(
            message,
            style: context.text.bodySmall?.copyWith(color: foreground),
          ),
        ),
      ],
    );
  }
}

enum StudioNoticeTone { neutral, info, warning, danger, success }

class StudioNotice extends StatelessWidget {
  const StudioNotice({
    required this.icon,
    required this.message,
    this.title,
    this.tone = StudioNoticeTone.neutral,
    this.padding = const EdgeInsets.all(12),
    this.iconSize,
    this.showCopyButton,
    this.trailing,
    super.key,
  });

  final IconData icon;
  final String? title;
  final String message;
  final StudioNoticeTone tone;
  final EdgeInsetsGeometry padding;
  final double? iconSize;
  final bool? showCopyButton;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final intent = switch (tone) {
      StudioNoticeTone.neutral => StudioTone.neutral,
      StudioNoticeTone.info => StudioTone.brand,
      StudioNoticeTone.warning => StudioTone.warning,
      StudioNoticeTone.danger => StudioTone.error,
      StudioNoticeTone.success => StudioTone.success,
    };
    final foreground = intent.foreground(context);
    final background = intent.background(context);
    final border = colors.outlineVariant;
    final copyText = [
      if (title case final value? when value.trim().isNotEmpty) value,
      if (message.trim().isNotEmpty) message,
    ].join('\n');
    return DecoratedBox(
      decoration: BoxDecoration(
        color: background,
        border: Border.all(color: border),
        borderRadius: BorderRadius.circular(StudioRadii.sm),
      ),
      child: Padding(
        padding: padding,
        child: Row(
          children: [
            Icon(icon, size: iconSize, color: foreground),
            const SizedBox(width: 10),
            Expanded(
              child: StudioSelectable(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (title?.isNotEmpty ?? false) ...[
                      Text(
                        title!,
                        style: context.text.titleSmall?.copyWith(
                          color: context.colors.onSurface,
                        ),
                      ),
                      const SizedBox(height: 3),
                    ],
                    Text(
                      message,
                      style: context.text.bodySmall?.copyWith(
                        color: tone == StudioNoticeTone.danger
                            ? colors.onErrorContainer
                            : foreground,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            if ((showCopyButton ?? tone == StudioNoticeTone.danger) &&
                copyText.isNotEmpty) ...[
              const SizedBox(width: 4),
              StudioCopyIconButton(text: copyText),
            ],
            if (trailing case final action?) ...[
              const SizedBox(width: 8),
              SelectionContainer.disabled(child: action),
            ],
          ],
        ),
      ),
    );
  }
}
