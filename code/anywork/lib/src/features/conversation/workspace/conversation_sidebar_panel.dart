import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../shared/studio_driver_keys.dart';
import 'conversation_sidebar_state.dart';

/// 全宽展开时底部交互/输入区的几何策略。
enum ConversationExpandedDockBehavior {
  /// 铺满整个工作区（直至状态栏顶部），适合工作流图、Markdown 与待办的沉浸阅读。
  coverAll,

  /// 保留底部交互/输入区在正文下方可见，适合待确认 Plan 阅读与批准。
  keepFooterBelow,
}

/// 传递给边栏组件的实时几何上下文。
final class ConversationSidebarPresentation {
  const ConversationSidebarPresentation({
    required this.sideBySideFeasible,
    required this.isExpandedFull,
  });

  final bool sideBySideFeasible;
  final bool isExpandedFull;
}

/// 统一右侧边栏可挂载的面板描述。
final class ConversationSidebarPanelEntry {
  const ConversationSidebarPanelEntry({
    required this.kind,
    required this.icon,
    required this.label,
    required this.builder,
    this.tooltip,
    this.pending = false,
    this.badge,
    this.onDismiss,
    this.dismissTooltip,
    this.defaultLayoutMode = ConversationSidebarLayoutMode.split,
    this.expandedDockBehavior = ConversationExpandedDockBehavior.coverAll,
    this.defaultWidthBuilder,
  });

  final ConversationSidebarPanelKind kind;
  final IconData icon;
  final String label;
  final String? tooltip;
  final bool pending;
  final Widget? badge;
  final VoidCallback? onDismiss;
  final String? dismissTooltip;
  final ConversationSidebarLayoutMode defaultLayoutMode;
  final ConversationExpandedDockBehavior expandedDockBehavior;
  final double Function(double containerWidth)? defaultWidthBuilder;
  final WidgetBuilder builder;
}

/// Native 与 ACP 共用的唯一右侧可收缩边栏组件。
///
/// 固定面板由状态栏切换。顶栏只保留当前标题及临时面板和待确认计划入口。
/// 宽屏支持全宽/并排切换，始终提供收起动作，内容区与底部状态栏无缝衔接。
class ConversationRightSidebar extends StatelessWidget {
  const ConversationRightSidebar({
    required this.entries,
    required this.activeKind,
    required this.presentation,
    required this.onSelectKind,
    required this.onCollapse,
    this.onToggleLayoutMode,
    super.key,
  });

  final List<ConversationSidebarPanelEntry> entries;
  final ConversationSidebarPanelKind activeKind;
  final ConversationSidebarPresentation presentation;
  final ValueChanged<ConversationSidebarPanelKind> onSelectKind;
  final VoidCallback? onToggleLayoutMode;
  final VoidCallback onCollapse;

  @override
  Widget build(BuildContext context) {
    assert(entries.isNotEmpty, 'ConversationRightSidebar requires entries');
    final active = entries.firstWhere(
      (entry) => entry.kind == activeKind,
      orElse: () => entries.first,
    );
    final colors = context.colors;
    final l10n = context.l10n;

    final header = SelectionContainer.disabled(
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: colors.surfaceContainerLow,
          border: Border(bottom: BorderSide(color: colors.outlineVariant)),
        ),
        child: ConstrainedBox(
          constraints: const BoxConstraints(minHeight: 48),
          child: Padding(
            padding: const EdgeInsetsDirectional.fromSTEB(12, 0, 8, 0),
            child: Row(
              children: [
                Expanded(
                  child: _PanelTitle(
                    active: active,
                    alternatives: [
                      for (final entry in entries)
                        if (entry.kind != active.kind &&
                            (entry.onDismiss != null || entry.pending))
                          entry,
                    ],
                    onSelect: onSelectKind,
                  ),
                ),
                const SizedBox(width: 4),
                if (presentation.sideBySideFeasible &&
                    onToggleLayoutMode != null)
                  IconButton(
                    key: StudioDriverKeys.rightSidebarExpandMode,
                    style: IconButton.styleFrom(
                      tapTargetSize: MaterialTapTargetSize.padded,
                    ),
                    visualDensity: VisualDensity.standard,
                    constraints: const BoxConstraints(
                      minWidth: 44,
                      minHeight: 48,
                    ),
                    padding: EdgeInsets.zero,
                    tooltip: presentation.isExpandedFull
                        ? l10n.planRestoreSplit
                        : l10n.planExpandReading,
                    onPressed: onToggleLayoutMode,
                    icon: Icon(
                      presentation.isExpandedFull
                          ? Icons.vertical_split_outlined
                          : Icons.open_in_full,
                      size: 18,
                    ),
                  ),
                IconButton(
                  key: StudioDriverKeys.rightSidebarCollapse,
                  style: IconButton.styleFrom(
                    tapTargetSize: MaterialTapTargetSize.padded,
                  ),
                  visualDensity: VisualDensity.standard,
                  constraints: const BoxConstraints(
                    minWidth: 44,
                    minHeight: 48,
                  ),
                  padding: EdgeInsets.zero,
                  tooltip: l10n.rightSidebarCollapse,
                  onPressed: onCollapse,
                  icon: const Icon(Icons.keyboard_double_arrow_right, size: 20),
                ),
              ],
            ),
          ),
        ),
      ),
    );

    return KeyedSubtree(
      key: StudioDriverKeys.rightSidebar,
      child: Material(
        color: colors.surfaceContainerLowest,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            header,
            Expanded(
              child: KeyedSubtree(
                key: ValueKey('sidebar-panel-body:${active.kind.name}'),
                child: active.builder(context),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _PanelTitle extends StatelessWidget {
  const _PanelTitle({
    required this.active,
    required this.alternatives,
    required this.onSelect,
  });

  final ConversationSidebarPanelEntry active;
  final List<ConversationSidebarPanelEntry> alternatives;
  final ValueChanged<ConversationSidebarPanelKind> onSelect;

  @override
  Widget build(BuildContext context) => Row(
    children: [
      Icon(active.icon, size: 16, color: context.colors.onSurfaceVariant),
      const SizedBox(width: 8),
      Flexible(
        child: Tooltip(
          message: active.tooltip ?? active.label,
          child: Text(
            active.label,
            key: StudioDriverKeys.rightSidebarTab(active.kind.name),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: context.text.titleSmall?.copyWith(
              fontWeight: FontWeight.w600,
            ),
          ),
        ),
      ),
      if (active.badge case final badge?) ...[
        const SizedBox(width: 6),
        Flexible(child: badge),
      ],
      if (active.onDismiss != null) _DismissPanel(entry: active),
      if (alternatives.isNotEmpty)
        MenuAnchor(
          menuChildren: [
            for (final entry in alternatives)
              MenuItemButton(
                key: StudioDriverKeys.rightSidebarTab(entry.kind.name),
                leadingIcon: Icon(entry.icon, size: 16),
                trailingIcon: entry.onDismiss == null
                    ? null
                    : _DismissPanel(entry: entry),
                onPressed: () => onSelect(entry.kind),
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 180),
                  child: Text(entry.label, overflow: TextOverflow.ellipsis),
                ),
              ),
          ],
          builder: (context, controller, _) => IconButton(
            tooltip: context.l10n.rightSidebarSwitch,
            onPressed: controller.isOpen
                ? controller.close
                : () => controller.open(),
            icon: const Icon(Icons.expand_more, size: 18),
          ),
        ),
    ],
  );
}

class _DismissPanel extends StatelessWidget {
  const _DismissPanel({required this.entry});
  final ConversationSidebarPanelEntry entry;

  @override
  Widget build(BuildContext context) => IconButton(
    key: entry.kind == ConversationSidebarPanelKind.planHistory
        ? StudioDriverKeys.rightSidebarPlanHistoryClose
        : StudioDriverKeys.rightSidebarFileClose,
    tooltip: entry.dismissTooltip ?? context.l10n.rightSidebarCloseFile,
    icon: const Icon(Icons.close, size: 16),
    onPressed: () {
      MenuController.maybeOf(context)?.close();
      entry.onDismiss!();
    },
  );
}

/// 底部状态栏最右侧的统一展开/收起右侧边栏开关。
class ConversationSidebarToggleButton extends StatelessWidget {
  const ConversationSidebarToggleButton({
    required this.available,
    required this.expanded,
    this.onPressed,
    super.key,
  });

  final bool available;
  final bool expanded;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    if (!available) return const SizedBox.shrink();
    final l10n = context.l10n;
    final colors = context.colors;
    return IconButton(
      key: StudioDriverKeys.rightSidebarToggle,
      visualDensity: VisualDensity.compact,
      iconSize: 18,
      tooltip: expanded ? l10n.rightSidebarCollapse : l10n.rightSidebarExpand,
      onPressed: onPressed,
      icon: Icon(
        expanded ? Icons.view_sidebar : Icons.view_sidebar_outlined,
        color: expanded ? colors.primary : colors.onSurfaceVariant,
      ),
    );
  }
}
