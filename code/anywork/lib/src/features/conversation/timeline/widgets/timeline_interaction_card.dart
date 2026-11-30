import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';

/// Semantic status pill shared across timeline interaction & plan cards.
class TimelineInteractionStatusPill extends StatelessWidget {
  const TimelineInteractionStatusPill({
    required this.label,
    required this.icon,
    this.tone = StudioTone.neutral,
    super.key,
  });

  final String label;
  final IconData icon;
  final StudioTone tone;

  @override
  Widget build(BuildContext context) {
    final foreground = tone.foreground(context);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: tone.background(context),
        borderRadius: BorderRadius.circular(StudioRadii.pill),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(icon, size: 12, color: tone.indicator(context)),
            const SizedBox(width: 4),
            Flexible(
              child: Text(
                label,
                style: context.text.labelSmall?.copyWith(
                  color: foreground,
                  fontWeight: FontWeight.w500,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Unified timeline card container for Plan entries, Plan resolution receipts,
/// and User-Input Q&A receipts.
///
/// Supports either externally controlled toggle mode (`expanded` + `onToggle`,
/// e.g. opening the Plan detail panel) or self-managed lazy disclosure
/// (`bodyBuilder` invoked only when expanded).
class TimelineInteractionCard extends StatefulWidget {
  const TimelineInteractionCard({
    required this.icon,
    required this.title,
    required this.statusLabel,
    required this.statusIcon,
    this.tone = StudioTone.neutral,
    this.iconBackgroundColor,
    this.iconColor,
    this.meta,
    this.trailingLabel,
    this.expanded,
    this.onToggle,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
    this.bodyBuilder,
    this.emphasizedBorder = false,
    super.key,
  });

  final IconData icon;
  final String title;
  final String statusLabel;
  final IconData statusIcon;
  final StudioTone tone;
  final Color? iconBackgroundColor;
  final Color? iconColor;
  final String? meta;
  final String? trailingLabel;
  final bool? expanded;
  final VoidCallback? onToggle;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;
  final WidgetBuilder? bodyBuilder;
  final bool emphasizedBorder;

  @override
  State<TimelineInteractionCard> createState() =>
      _TimelineInteractionCardState();
}

class _TimelineInteractionCardState extends State<TimelineInteractionCard> {
  late bool _selfExpanded = widget.initiallyExpanded;

  bool get _isControlled => widget.expanded != null;
  bool get _isExpanded => widget.expanded ?? _selfExpanded;
  bool get _canExpand => widget.bodyBuilder != null;
  bool get _interactive => _isControlled ? widget.onToggle != null : _canExpand;

  @override
  void didUpdateWidget(covariant TimelineInteractionCard oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!_isControlled &&
        widget.initiallyExpanded != oldWidget.initiallyExpanded) {
      _selfExpanded = widget.initiallyExpanded;
    }
  }

  void _handleTap() {
    if (_isControlled) {
      widget.onToggle?.call();
      return;
    }
    if (!_canExpand) return;
    setState(() => _selfExpanded = !_selfExpanded);
    widget.onExpansionChanged?.call(_selfExpanded);
  }

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final activeIndicator = context.statusColors.activeIndicator;
    const radius = BorderRadius.all(Radius.circular(12));
    final borderColor = widget.emphasizedBorder
        ? activeIndicator.withValues(alpha: 0.55)
        : colors.outlineVariant;
    final iconBg =
        widget.iconBackgroundColor ?? widget.tone.background(context);
    final iconFg = widget.iconColor ?? widget.tone.indicator(context);
    final expanded = _isExpanded;
    final showChevron = _isControlled || _canExpand;

    final primaryGroup = Wrap(
      spacing: 10,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(
          widget.title,
          style: context.text.titleSmall?.copyWith(
            fontWeight: FontWeight.w600,
            color: colors.onSurface,
          ),
        ),
        TimelineInteractionStatusPill(
          label: widget.statusLabel,
          icon: widget.statusIcon,
          tone: widget.tone,
        ),
        if (widget.meta case final meta?)
          Text(
            meta,
            style: context.text.labelSmall?.copyWith(
              color: colors.onSurfaceVariant,
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
      ],
    );

    final chevron = AnimatedRotation(
      turns: expanded ? 0.5 : 0,
      duration: MediaQuery.disableAnimationsOf(context)
          ? Duration.zero
          : const Duration(milliseconds: 180),
      curve: Curves.easeOutCubic,
      child: Icon(
        Icons.expand_more,
        size: 18,
        color: widget.trailingLabel != null
            ? activeIndicator
            : colors.onSurfaceVariant,
      ),
    );

    final Widget headerBody;
    if (widget.trailingLabel case final actionLabel?) {
      headerBody = Wrap(
        alignment: WrapAlignment.spaceBetween,
        crossAxisAlignment: WrapCrossAlignment.center,
        spacing: 12,
        runSpacing: 8,
        children: [
          primaryGroup,
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Flexible(
                child: Text(
                  actionLabel,
                  style: context.text.labelLarge?.copyWith(
                    color: activeIndicator,
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
              const SizedBox(width: 4),
              chevron,
            ],
          ),
        ],
      );
    } else if (showChevron) {
      headerBody = Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          Expanded(child: primaryGroup),
          const SizedBox(width: 8),
          chevron,
        ],
      );
    } else {
      headerBody = primaryGroup;
    }

    final header = SelectionContainer.disabled(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            SizedBox.square(
              dimension: 30,
              child: DecoratedBox(
                decoration: BoxDecoration(
                  color: iconBg,
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Icon(widget.icon, size: 17, color: iconFg),
              ),
            ),
            const SizedBox(width: 12),
            Expanded(
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 30),
                child: Align(
                  alignment: AlignmentDirectional.centerStart,
                  child: SizedBox(width: double.infinity, child: headerBody),
                ),
              ),
            ),
          ],
        ),
      ),
    );

    final interactiveHeader = _interactive
        ? (_isControlled
              ? InkWell(onTap: _handleTap, borderRadius: radius, child: header)
              : MergeSemantics(
                  child: Semantics(
                    button: true,
                    expanded: expanded,
                    child: InkWell(
                      onTap: _handleTap,
                      borderRadius: _canExpand && expanded
                          ? const BorderRadius.vertical(
                              top: Radius.circular(12),
                            )
                          : radius,
                      child: header,
                    ),
                  ),
                ))
        : header;

    final card = Card(
      margin: EdgeInsets.zero,
      elevation: 0,
      color: colors.surfaceContainerLowest,
      clipBehavior: Clip.antiAlias,
      shape: RoundedRectangleBorder(
        borderRadius: radius,
        side: BorderSide(color: borderColor),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          interactiveHeader,
          if (expanded && widget.bodyBuilder != null) ...[
            Divider(
              height: 1,
              thickness: 1,
              color: colors.outlineVariant.withValues(alpha: 0.65),
            ),
            Padding(
              padding: const EdgeInsets.fromLTRB(16, 14, 16, 16),
              child: Builder(builder: widget.bodyBuilder!),
            ),
          ],
        ],
      ),
    );
    return _isControlled && _interactive
        ? MergeSemantics(
            child: Semantics(button: true, expanded: expanded, child: card),
          )
        : card;
  }
}
