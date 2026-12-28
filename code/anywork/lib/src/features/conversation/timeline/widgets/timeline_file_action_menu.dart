import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/widgets/studio_menu_button.dart';

enum TimelineFileMenuGroup { open, saveAndCopy, savedCopy }

final class TimelineFileMenuAction {
  const TimelineFileMenuAction({
    required this.group,
    required this.icon,
    required this.label,
    required this.onSelected,
  });

  final TimelineFileMenuGroup group;
  final IconData icon;
  final String label;
  final VoidCallback onSelected;
}

/// Shared right-click and anchored "More" menu host backed by Material 3
/// [MenuAnchor]. The same [actions] drive both triggers so capabilities never
/// drift between pointer context menus and keyboard-accessible buttons.
class TimelineFileMenuHost extends StatefulWidget {
  const TimelineFileMenuHost({
    super.key,
    required this.actions,
    required this.builder,
    this.onMenuOpenChanged,
    this.moreButtonColor,
    this.moreButtonSize = 30,
    this.moreIconSize = 17,
  });

  final List<TimelineFileMenuAction> actions;
  final Widget Function(BuildContext context, Widget? moreButton) builder;
  final ValueChanged<bool>? onMenuOpenChanged;
  final Color? moreButtonColor;
  final double moreButtonSize;
  final double moreIconSize;

  @override
  State<TimelineFileMenuHost> createState() => _TimelineFileMenuHostState();
}

class _TimelineFileMenuHostState extends State<TimelineFileMenuHost> {
  final _controller = MenuController();
  final _focusNode = FocusNode(debugLabel: 'timeline-file-menu-trigger');
  final _moreButtonKey = GlobalKey(debugLabel: 'timeline-file-more-button');

  @override
  void didUpdateWidget(covariant TimelineFileMenuHost oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.actions.isEmpty && _controller.isOpen) {
      _controller.close();
    }
  }

  @override
  void dispose() {
    _focusNode.dispose();
    super.dispose();
  }

  void _openAt(Offset globalPosition) {
    if (widget.actions.isEmpty) return;
    final box = context.findRenderObject();
    if (box is! RenderBox) {
      _controller.open();
      return;
    }
    _controller.open(position: box.globalToLocal(globalPosition));
  }

  void _openAtMoreButton() {
    if (widget.actions.isEmpty) return;
    if (_controller.isOpen) {
      _controller.close();
      return;
    }
    final anchorBox = context.findRenderObject();
    final buttonBox = _moreButtonKey.currentContext?.findRenderObject();
    if (anchorBox is RenderBox && buttonBox is RenderBox) {
      final bottomLeft = buttonBox.localToGlobal(
        Offset(0, buttonBox.size.height),
      );
      _controller.open(position: anchorBox.globalToLocal(bottomLeft));
      return;
    }
    _controller.open();
  }

  List<Widget> _buildMenuChildren() {
    final children = <Widget>[];
    for (final group in TimelineFileMenuGroup.values) {
      final items = [
        for (final action in widget.actions)
          if (action.group == group) action,
      ];
      if (items.isEmpty) continue;
      if (children.isNotEmpty) {
        children.add(const Divider(height: 9, thickness: 0.75));
      }
      for (final action in items) {
        children.add(
          MenuItemButton(
            leadingIcon: Icon(action.icon, size: 17),
            onPressed: action.onSelected,
            child: Text(
              action.label,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
            ),
          ),
        );
      }
    }
    return children;
  }

  @override
  Widget build(BuildContext context) {
    final hasActions = widget.actions.isNotEmpty;
    return MenuAnchor(
      controller: _controller,
      childFocusNode: _focusNode,
      consumeOutsideTap: true,
      style: studioWorktreeMenuStyle(
        context,
        minimumSize: const Size(184, 0),
        maximumSize: const Size(320, double.infinity),
      ),
      onOpen: () => widget.onMenuOpenChanged?.call(true),
      onClose: () => widget.onMenuOpenChanged?.call(false),
      menuChildren: _buildMenuChildren(),
      builder: (context, controller, _) {
        final moreButton = hasActions
            ? IconButton(
                key: _moreButtonKey,
                focusNode: _focusNode,
                tooltip: context.l10n.timelineFileMoreActions,
                visualDensity: VisualDensity.standard,
                constraints: BoxConstraints.tightFor(
                  width: widget.moreButtonSize,
                  height: widget.moreButtonSize,
                ),
                padding: EdgeInsets.zero,
                onPressed: _openAtMoreButton,
                icon: Icon(
                  Icons.more_horiz_rounded,
                  size: widget.moreIconSize,
                  color:
                      widget.moreButtonColor ??
                      Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              )
            : null;
        return GestureDetector(
          behavior: HitTestBehavior.translucent,
          onSecondaryTapUp: hasActions
              ? (details) => _openAt(details.globalPosition)
              : null,
          child: widget.builder(context, moreButton),
        );
      },
    );
  }
}
