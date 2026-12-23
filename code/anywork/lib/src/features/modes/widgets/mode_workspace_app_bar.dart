import 'package:anywork_client/studio_client.dart'
    show ModeDocument, ModeEditorState;
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/app_localizations.dart';
import '../../../l10n/studio_l10n.dart';
import '../mode_editor_support.dart';

/// Responsive workspace identity, primary action, secondary actions, and tabs.
/// Preview navigation remains separate from the Preview panel's run action.
class ModeWorkspaceAppBar extends StatelessWidget
    implements PreferredSizeWidget {
  const ModeWorkspaceAppBar({
    required this.editor,
    required this.document,
    required this.tabs,
    required this.onUndo,
    required this.onRedo,
    required this.onDuplicate,
    required this.onOpenPreview,
    required this.onSave,
    required this.onReload,
    required this.onDelete,
    super.key,
  });

  final ModeEditorState editor;
  final ModeDocument? document;
  final TabController tabs;
  final VoidCallback onUndo;
  final VoidCallback onRedo;
  final VoidCallback onDuplicate;
  final VoidCallback onOpenPreview;
  final VoidCallback onSave;
  final VoidCallback onReload;
  final VoidCallback onDelete;

  @override
  Size get preferredSize => const Size.fromHeight(112);

  @override
  Widget build(BuildContext context) {
    final compact = _usesCompactActions(context);
    final l10n = context.l10n;
    return AppBar(
      toolbarHeight: 64,
      leading: BackButton(
        key: ModeEditorKeys.backButton,
        onPressed: () {
          if (context.canPop()) context.pop();
        },
      ),
      titleSpacing: 0,
      title: _title(context, l10n: l10n, compact: compact),
      actions: [
        ..._secondaryActions(l10n: l10n, compact: compact),
        _primaryAction(l10n: l10n, compact: compact),
        _moreMenu(context, l10n: l10n, compact: compact),
        const SizedBox(width: 12),
      ],
      bottom: _workspaceTabs(l10n),
    );
  }

  bool _usesCompactActions(BuildContext context) =>
      MediaQuery.sizeOf(context).width < 700 ||
      MediaQuery.textScalerOf(context).scale(1) >= 1.3;

  Widget _title(
    BuildContext context, {
    required AppLocalizations l10n,
    required bool compact,
  }) {
    final title = document?.definition.displayName.isNotEmpty == true
        ? document!.definition.displayName
        : document?.definition.id ?? '';
    return Row(
      children: [
        Flexible(
          child: Tooltip(
            message: title,
            child: Text(
              title,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.text.titleMedium?.copyWith(
                color: context.colors.onSurface,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        ),
        if (editor.busy) ...[
          const SizedBox(width: 10),
          SizedBox.square(
            dimension: 14,
            child: CircularProgressIndicator(
              strokeWidth: 2,
              semanticsLabel: l10n.preparationStepRunning,
            ),
          ),
        ],
        if (compact) ...[
          if (editor.readOnly)
            _statusIcon(l10n.modeEditorReadOnly, Icons.lock_outline, 16),
          if (editor.dirty)
            _statusIcon(l10n.modeEditorUnsaved, Icons.circle, 8),
        ] else ...[
          const SizedBox(width: 8),
          if (editor.readOnly)
            _AppBarChip(
              label: l10n.modeEditorReadOnly,
              icon: Icons.lock_outline,
            ),
          if (editor.dirty) ...[
            const SizedBox(width: 6),
            _AppBarChip(
              label: l10n.modeEditorUnsaved,
              color: context.colors.tertiaryContainer,
              foreground: context.colors.onTertiaryContainer,
            ),
          ],
        ],
      ],
    );
  }

  Widget _statusIcon(String label, IconData icon, double size) => Padding(
    padding: const EdgeInsetsDirectional.only(start: 6),
    child: Tooltip(
      message: label,
      child: Icon(icon, size: size),
    ),
  );

  List<Widget> _secondaryActions({
    required AppLocalizations l10n,
    required bool compact,
  }) {
    if (compact) return const [];
    return [
      if (!editor.readOnly)
        IconButton(
          key: ModeEditorKeys.undo,
          tooltip: l10n.modeEditorUndo,
          onPressed: editor.canUndo ? onUndo : null,
          icon: const Icon(Icons.undo, size: 18),
        ),
      if (!editor.readOnly)
        IconButton(
          key: ModeEditorKeys.redo,
          tooltip: l10n.modeEditorRedo,
          onPressed: editor.canRedo ? onRedo : null,
          icon: const Icon(Icons.redo, size: 18),
        ),
      OutlinedButton.icon(
        key: ModeEditorKeys.copy,
        onPressed: editor.busy ? null : onDuplicate,
        icon: const Icon(Icons.copy_all_outlined, size: 17),
        label: Text(l10n.modeEditorDuplicate),
      ),
    ];
  }

  Widget _primaryAction({
    required AppLocalizations l10n,
    required bool compact,
  }) {
    final preview = editor.readOnly;
    final label = preview ? l10n.modeEditorTabPreview : l10n.modeEditorSave;
    final icon = preview ? Icons.play_arrow_outlined : Icons.save_outlined;
    return Padding(
      padding: EdgeInsets.only(
        left: preview && !compact ? 12 : 0,
        right: preview ? 0 : (compact ? 8 : 12),
      ),
      child: FilledButton(
        key: preview ? ModeEditorKeys.previewShortcut : ModeEditorKeys.save,
        onPressed: preview ? onOpenPreview : (editor.busy ? null : onSave),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (!compact) ...[Icon(icon, size: 18), const SizedBox(width: 8)],
            Text(label),
          ],
        ),
      ),
    );
  }

  Widget _moreMenu(
    BuildContext context, {
    required AppLocalizations l10n,
    required bool compact,
  }) => MenuAnchor(
    menuChildren: [
      if (compact && (editor.readOnly || editor.dirty)) ...[
        _compactStatusSummary(context, l10n: l10n),
        const Divider(),
      ],
      if (compact)
        MenuItemButton(
          key: ModeEditorKeys.copy,
          onPressed: editor.busy ? null : onDuplicate,
          leadingIcon: const Icon(Icons.copy_all_outlined, size: 18),
          child: Text(l10n.modeEditorDuplicate),
        ),
      if (!editor.readOnly && compact) ...[
        MenuItemButton(
          key: ModeEditorKeys.undo,
          onPressed: editor.canUndo ? onUndo : null,
          leadingIcon: const Icon(Icons.undo, size: 18),
          child: Text(l10n.modeEditorUndo),
        ),
        MenuItemButton(
          key: ModeEditorKeys.redo,
          onPressed: editor.canRedo ? onRedo : null,
          leadingIcon: const Icon(Icons.redo, size: 18),
          child: Text(l10n.modeEditorRedo),
        ),
      ],
      MenuItemButton(
        key: ModeEditorKeys.reload,
        onPressed: editor.busy ? null : onReload,
        leadingIcon: const Icon(Icons.refresh, size: 18),
        child: Text(l10n.modeEditorReload),
      ),
      if (!editor.readOnly)
        MenuItemButton(
          key: ModeEditorKeys.deleteMode,
          onPressed: editor.busy ? null : onDelete,
          leadingIcon: Icon(
            Icons.delete_outline,
            size: 18,
            color: context.colors.error,
          ),
          child: Text(l10n.modeEditorDeleteMode),
        ),
    ],
    builder: (context, controller, child) => IconButton(
      key: ModeEditorKeys.more,
      tooltip: MaterialLocalizations.of(context).moreButtonTooltip,
      onPressed: () =>
          controller.isOpen ? controller.close() : controller.open(),
      icon: const Icon(Icons.more_horiz),
    ),
  );

  Widget _compactStatusSummary(
    BuildContext context, {
    required AppLocalizations l10n,
  }) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (editor.readOnly)
          _StatusLabel(
            icon: Icons.lock_outline,
            label: l10n.modeEditorReadOnly,
          ),
        if (editor.dirty)
          _StatusLabel(
            icon: Icons.edit_outlined,
            label: l10n.modeEditorUnsaved,
          ),
      ],
    ),
  );

  TabBar _workspaceTabs(AppLocalizations l10n) => TabBar(
    controller: tabs,
    isScrollable: true,
    tabAlignment: TabAlignment.start,
    padding: const EdgeInsets.symmetric(horizontal: 12),
    labelPadding: const EdgeInsets.symmetric(horizontal: 20),
    tabs: [
      Tab(
        key: ModeEditorKeys.tabFlow,
        child: _tabLabel(Icons.account_tree_outlined, l10n.modeEditorTabFlow),
      ),
      Tab(
        key: ModeEditorKeys.tabPreview,
        child: _tabLabel(Icons.play_circle_outline, l10n.modeEditorTabPreview),
      ),
      Tab(
        key: ModeEditorKeys.tabJson,
        child: _tabLabel(Icons.data_object, l10n.modeEditorTabJson),
      ),
      Tab(
        key: ModeEditorKeys.tabSettings,
        child: _tabLabel(Icons.tune, l10n.modeEditorTabSettings),
      ),
    ],
  );

  Widget _tabLabel(IconData icon, String label) => Row(
    mainAxisSize: MainAxisSize.min,
    children: [Icon(icon, size: 16), const SizedBox(width: 8), Text(label)],
  );
}

class _StatusLabel extends StatelessWidget {
  const _StatusLabel({required this.icon, required this.label});

  final IconData icon;
  final String label;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(vertical: 4),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(icon, size: 16, color: context.colors.onSurfaceVariant),
        const SizedBox(width: 8),
        Text(
          label,
          style: context.text.bodyMedium?.copyWith(
            color: context.colors.onSurfaceVariant,
          ),
        ),
      ],
    ),
  );
}

class _AppBarChip extends StatelessWidget {
  const _AppBarChip({
    required this.label,
    this.color,
    this.foreground,
    this.icon,
  });

  final String label;
  final Color? color;
  final Color? foreground;
  final IconData? icon;

  @override
  Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
    decoration: BoxDecoration(
      color: color ?? context.colors.surfaceContainerHigh,
      borderRadius: BorderRadius.circular(StudioRadii.pill),
    ),
    child: Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (icon != null) ...[
          Icon(
            icon,
            size: 14,
            color: foreground ?? context.colors.onSurfaceVariant,
          ),
          const SizedBox(width: 5),
        ],
        Text(
          label,
          style: context.text.labelSmall?.copyWith(
            color: foreground ?? context.colors.onSurfaceVariant,
            fontWeight: FontWeight.w600,
          ),
        ),
      ],
    ),
  );
}
