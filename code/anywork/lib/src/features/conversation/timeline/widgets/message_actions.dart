import 'package:intl/intl.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_copy_button.dart';

/// Keep the pointer inside one region while moving from prose to its actions.
class MessageActions extends StatefulWidget {
  const MessageActions({
    super.key,
    required this.child,
    required this.buttonKey,
    required this.text,
    this.completedAt,
    this.trailing = false,
    this.tooltip,
  });

  final Widget child;
  final Key buttonKey;
  final String text;
  final DateTime? completedAt;
  final bool trailing;
  final String? tooltip;

  @override
  State<MessageActions> createState() => _MessageActionsState();
}

class _MessageActionsState extends State<MessageActions> {
  bool _hovered = false;
  bool _focused = false;

  String _time(DateTime time) {
    final local = time.toLocal();
    final now = DateTime.now();
    final pattern = DateUtils.isSameDay(local, now)
        ? 'HH:mm'
        : local.year == now.year
        ? 'MM-dd HH:mm'
        : 'yyyy-MM-dd HH:mm';
    return DateFormat(pattern).format(local);
  }

  @override
  Widget build(BuildContext context) {
    final visible = _hovered || _focused;
    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: widget.trailing
            ? CrossAxisAlignment.end
            : CrossAxisAlignment.stretch,
        children: [
          widget.child,
          const SizedBox(height: 2),
          Focus(
            canRequestFocus: false,
            onFocusChange: (value) => setState(() => _focused = value),
            child: IgnorePointer(
              ignoring: !visible,
              child: AnimatedOpacity(
                duration: const Duration(milliseconds: 120),
                opacity: visible ? 1 : 0,
                alwaysIncludeSemantics: true,
                child: Wrap(
                  alignment: widget.trailing
                      ? WrapAlignment.end
                      : WrapAlignment.start,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 4,
                  children: [
                    StudioCopyIconButton(
                      buttonKey: widget.buttonKey,
                      text: widget.text,
                      tooltip:
                          widget.tooltip ??
                          MaterialLocalizations.of(context).copyButtonLabel,
                      copiedTooltip: context.l10n.timelineOutcomeCopied,
                      iconSize: 14,
                      padding: const EdgeInsets.all(4),
                      constraints: const BoxConstraints(
                        minWidth: 26,
                        minHeight: 26,
                      ),
                    ),
                    if (widget.completedAt case final time?)
                      SelectionContainer.disabled(
                        child: Text(
                          _time(time),
                          style: context.text.labelSmall?.copyWith(
                            color: context.colors.onSurfaceVariant,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}
