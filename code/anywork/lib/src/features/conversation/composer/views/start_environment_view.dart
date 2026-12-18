import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../shared/studio_commit_labels.dart';
import '../../../../shared/delegation_labels.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/studio_menu_label.dart';
import '../../../../shared/widgets/studio_menu_button.dart';

/// 创建期环境控制的呈现；草稿和导航仍由各自的 Client owner 持有。
class StartEnvironmentView extends StatelessWidget {
  const StartEnvironmentView({
    required this.projectSelector,
    required this.defaultMode,
    required this.defaultPreference,
    required this.modeOverride,
    required this.preferenceOverride,
    required this.workspaceMode,
    required this.isStandalone,
    required this.enabled,
    required this.onModeChanged,
    required this.onPreferenceChanged,
    required this.onWorkspaceModeChanged,
    this.workspaceId,
    this.worktreeBaseRef,
    this.onWorktreeBaseRefChanged,
    this.branchLister,
    super.key,
  });

  final Widget projectSelector;
  final DelegationMode defaultMode;
  final DelegationPreference defaultPreference;
  final DelegationMode? modeOverride;
  final DelegationPreference? preferenceOverride;
  final ThreadWorkspaceMode workspaceMode;
  final bool isStandalone;
  final bool enabled;
  final ValueChanged<DelegationMode?> onModeChanged;
  final ValueChanged<DelegationPreference?> onPreferenceChanged;
  final ValueChanged<ThreadWorkspaceMode> onWorkspaceModeChanged;

  /// 起始分支选择器只在 `worktree` 模式的非独立工作区上出现。
  final String? workspaceId;
  final String? worktreeBaseRef;
  final ValueChanged<String?>? onWorktreeBaseRefChanged;

  /// 预览与测试注入的分支读取入口；缺省时使用 Client 的目录命令。
  final Future<RepositoryBranchListing> Function(String workspaceId)?
  branchLister;

  @override
  Widget build(BuildContext context) {
    final effectiveMode = modeOverride ?? defaultMode;
    final effectivePreference = preferenceOverride ?? defaultPreference;
    final summary = effectiveMode == DelegationMode.profile
        ? context.delegationModeLabel(effectiveMode)
        : '${context.delegationModeLabel(effectiveMode)} · ${context.delegationPreferenceLabel(effectivePreference)}';
    final menuWidth = (MediaQuery.sizeOf(context).width - 40).clamp(
      180.0,
      360.0,
    );
    Widget label(String text, [String? hint]) => SizedBox(
      width: menuWidth - 64,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(text),
          if (hint != null)
            Text(hint, style: Theme.of(context).textTheme.bodySmall),
        ],
      ),
    );
    final workspaceSelector = isStandalone
        ? Tooltip(
            message: context.l10n.composerWorkspaceModeLocal,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 8),
              child: Text(
                context.l10n.composerFixedLocalDirectory,
                style: Theme.of(context).textTheme.labelMedium,
              ),
            ),
          )
        : StudioMenuButton(
            buttonKey: StudioDriverKeys.sessionWorkspaceMode,
            enabled: enabled,
            tooltip: enabled
                ? (workspaceMode == ThreadWorkspaceMode.worktree
                      ? context.l10n.composerWorkspaceModeWorktree
                      : context.l10n.composerWorkspaceModeLocal)
                : context.l10n.composerEnvironmentLocked,
            buttonStyle: _triggerStyle(),
            menuChildren: [
              for (final mode in ThreadWorkspaceMode.values)
                MenuItemButton(
                  key: StudioDriverKeys.sessionWorkspaceModeOption(mode.id),
                  leadingIcon: Icon(workspaceMode == mode ? Icons.check : null),
                  onPressed: enabled
                      ? () => onWorkspaceModeChanged(mode)
                      : null,
                  child: label(
                    mode == ThreadWorkspaceMode.worktree
                        ? context.l10n.composerWorkspaceModeWorktree
                        : context.l10n.composerWorkspaceModeLocal,
                    mode == ThreadWorkspaceMode.worktree
                        ? context.l10n.composerWorktreeHint
                        : context.l10n.composerLocalDirectoryHint,
                  ),
                ),
            ],
            child: StudioMenuLabel(
              enabled: enabled,
              maxWidth: 180,
              label: workspaceMode == ThreadWorkspaceMode.worktree
                  ? context.l10n.composerWorkspaceModeWorktree
                  : context.l10n.composerWorkspaceModeLocal,
            ),
          );
    final branchSelector =
        !isStandalone &&
            workspaceMode == ThreadWorkspaceMode.worktree &&
            workspaceId != null &&
            onWorktreeBaseRefChanged != null
        ? Padding(
            padding: const EdgeInsetsDirectional.only(start: 6),
            child: WorktreeBaseBranchSelector(
              workspaceId: workspaceId!,
              selected: worktreeBaseRef,
              onChanged: onWorktreeBaseRefChanged!,
              enabled: enabled,
              branchLister: branchLister,
            ),
          )
        : null;
    final delegationSelector = StudioMenuButton(
      buttonKey: StudioDriverKeys.sessionSettings,
      enabled: enabled,
      tooltip: enabled ? summary : context.l10n.composerEnvironmentLocked,
      buttonStyle: _triggerStyle(),
      crossAxisUnconstrained: false,
      menuStyle: MenuStyle(
        maximumSize: WidgetStatePropertyAll(
          Size(
            menuWidth,
            (MediaQuery.sizeOf(context).height - 48).clamp(160.0, 600.0),
          ),
        ),
      ),
      menuChildren: [
        MenuItemButton(
          key: StudioDriverKeys.draftDelegationMode,
          child: label(context.l10n.delegationModeLabel),
        ),
        for (final mode in <DelegationMode?>[null, ...DelegationMode.values])
          MenuItemButton(
            key: StudioDriverKeys.delegationModeOption('draft', mode),
            leadingIcon: Icon(modeOverride == mode ? Icons.check : null),
            onPressed: enabled ? () => onModeChanged(mode) : null,
            child: label(
              mode == null
                  ? '${context.l10n.delegationFollowDefault} · ${context.delegationModeLabel(defaultMode)}'
                  : context.delegationModeLabel(mode),
            ),
          ),
        const Divider(),
        MenuItemButton(
          key: StudioDriverKeys.draftDelegationPreference,
          child: label(
            context.l10n.delegationPreferenceLabel,
            effectiveMode == DelegationMode.profile
                ? context.l10n.delegationOnlyAutomatic
                : null,
          ),
        ),
        for (final preference in <DelegationPreference?>[
          null,
          ...DelegationPreference.values,
        ])
          MenuItemButton(
            key: StudioDriverKeys.delegationPreferenceOption(
              'draft',
              preference,
            ),
            leadingIcon: Icon(
              preferenceOverride == preference ? Icons.check : null,
            ),
            onPressed: enabled && effectiveMode == DelegationMode.automatic
                ? () => onPreferenceChanged(preference)
                : null,
            child: label(
              preference == null
                  ? '${context.l10n.delegationFollowDefault} · ${context.delegationPreferenceLabel(defaultPreference)}'
                  : context.delegationPreferenceLabel(preference),
              preference == null
                  ? null
                  : context.delegationPreferenceHint(preference),
            ),
          ),
      ],
      child: StudioMenuLabel(enabled: enabled, label: summary, maxWidth: 240),
    );
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 6),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final left = Wrap(
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [projectSelector, workspaceSelector, ?branchSelector],
          );
          if (constraints.maxWidth < 600 ||
              MediaQuery.textScalerOf(context).scale(14) > 18) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                left,
                Align(
                  alignment: Alignment.centerRight,
                  child: delegationSelector,
                ),
              ],
            );
          }
          return Row(
            children: [
              Expanded(child: left),
              delegationSelector,
            ],
          );
        },
      ),
    );
  }
}

ButtonStyle _triggerStyle() => TextButton.styleFrom(
  padding: EdgeInsets.zero,
  minimumSize: Size.zero,
  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
);

/// 分支行高收紧到 36px，右侧留出滚动条与短 SHA 的间距。
const _branchItemStyle = ButtonStyle(
  minimumSize: WidgetStatePropertyAll(Size(0, 36)),
  padding: WidgetStatePropertyAll(
    EdgeInsetsDirectional.only(start: 12, end: 16),
  ),
  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
);

/// 工作树会话的起始分支选择器。
///
/// 展示事实全部来自一次仓库分支读取：默认项即「跟随当前 `HEAD`」，具名分支按提交
/// 列出；选择只更新草稿，提交时由后端按该引用创建工作树。
class WorktreeBaseBranchSelector extends ConsumerStatefulWidget {
  const WorktreeBaseBranchSelector({
    required this.workspaceId,
    required this.selected,
    required this.onChanged,
    this.enabled = true,
    this.branchLister,
    super.key,
  });

  final String workspaceId;
  final String? selected;
  final ValueChanged<String?> onChanged;
  final bool enabled;

  /// 预览与测试注入的分支读取入口；缺省时使用 Client 的目录命令。
  final Future<RepositoryBranchListing> Function(String workspaceId)?
  branchLister;

  @override
  ConsumerState<WorktreeBaseBranchSelector> createState() =>
      _WorktreeBaseBranchSelectorState();
}

class _WorktreeBaseBranchSelectorState
    extends ConsumerState<WorktreeBaseBranchSelector> {
  final _search = TextEditingController();
  RepositoryBranchListing? _listing;
  bool _loading = true;

  @override
  void initState() {
    super.initState();
    unawaited(_load());
  }

  @override
  void didUpdateWidget(covariant WorktreeBaseBranchSelector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.workspaceId != widget.workspaceId) {
      _search.clear();
      unawaited(_load());
    }
  }

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() => _loading = true);
    try {
      final lister = widget.branchLister;
      final listing = lister != null
          ? await lister(widget.workspaceId)
          : await ref
                .read(anyworkClientProvider)
                .directoryCommands
                .listWorkspaceBranches(widget.workspaceId);
      if (!mounted) return;
      setState(() {
        _listing = listing;
        _loading = false;
      });
    } on Object {
      // 读取失败时保留上一次的事实；触发器回退到 `HEAD`，不伪造分支列表。
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final listing = _listing;
    final unborn = listing != null && listing.headCommit == null;
    final color = unborn
        ? StudioTone.warning.foreground(context)
        : context.colors.onSurfaceVariant.withValues(
            alpha: widget.enabled ? 1 : 0.5,
          );
    final label =
        widget.selected ??
        listing?.currentBranch ??
        shortCommitId(listing?.headCommit) ??
        'HEAD';
    final width = (MediaQuery.sizeOf(context).width - 40).clamp(240.0, 320.0);
    final branches = listing?.branches ?? const <BranchInfo>[];
    final query = _search.text.trim().toLowerCase();
    final filtered = query.isEmpty
        ? branches
        : branches
              .where((branch) => branch.name.toLowerCase().contains(query))
              .toList();
    final defaultTrailing =
        listing?.currentBranch ?? shortCommitId(listing?.headCommit) ?? '';
    return StudioMenuButton(
      buttonKey: StudioDriverKeys.sessionWorktreeBaseBranch,
      enabled: widget.enabled,
      tooltip: unborn
          ? context.l10n.composerWorktreeBaseUnborn
          : context.l10n.composerWorktreeBaseTooltip,
      buttonStyle: _triggerStyle(),
      crossAxisUnconstrained: false,
      alignmentOffset: const Offset(0, 4),
      onOpen: () {
        _search.clear();
        setState(() {});
      },
      menuStyle: studioWorktreeMenuStyle(
        context,
        minimumSize: Size(width, 0),
        maximumSize: Size(width, 320),
      ),
      menuChildren: [
        Padding(
          padding: const EdgeInsets.fromLTRB(8, 8, 4, 4),
          child: Row(
            children: [
              if (branches.length > 6) ...[
                Expanded(
                  child: SizedBox(
                    height: 34,
                    child: TextField(
                      key: const ValueKey('start-worktree-base-search'),
                      controller: _search,
                      onChanged: (_) => setState(() {}),
                      style: context.text.bodySmall,
                      decoration: InputDecoration(
                        hintText: context.l10n.composerWorktreeBaseSearch,
                        isDense: true,
                        filled: true,
                        fillColor: context.colors.surfaceContainerLow,
                        prefixIcon: const Icon(Icons.search, size: 16),
                        prefixIconConstraints: const BoxConstraints(
                          minWidth: 32,
                          minHeight: 32,
                        ),
                        contentPadding: const EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 8,
                        ),
                        border: OutlineInputBorder(
                          borderRadius: BorderRadius.circular(StudioRadii.sm),
                          borderSide: BorderSide.none,
                        ),
                      ),
                    ),
                  ),
                ),
                const SizedBox(width: 4),
              ] else
                const Spacer(),
              IconButton(
                key: const ValueKey('start-worktree-base-refresh'),
                tooltip: context.l10n.composerWorktreeBaseRefresh,
                onPressed: _loading ? null : () => unawaited(_load()),
                icon: const Icon(Icons.refresh_rounded, size: 16),
                visualDensity: VisualDensity.compact,
                padding: EdgeInsets.zero,
                constraints: const BoxConstraints.tightFor(
                  width: 28,
                  height: 28,
                ),
              ),
            ],
          ),
        ),
        MenuItemButton(
          key: StudioDriverKeys.sessionWorktreeBaseBranchOption('default'),
          style: _branchItemStyle,
          leadingIcon: Icon(
            widget.selected == null ? Icons.check : null,
            size: 16,
          ),
          onPressed: widget.enabled ? () => widget.onChanged(null) : null,
          child: Row(
            children: [
              Expanded(
                child: Text(
                  context.l10n.composerWorktreeBaseDefault,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: context.text.bodyMedium,
                ),
              ),
              if (defaultTrailing.isNotEmpty) ...[
                const SizedBox(width: 8),
                Text(
                  defaultTrailing,
                  style: context.text.labelSmall?.copyWith(
                    color: context.colors.onSurfaceVariant,
                  ),
                ),
              ],
            ],
          ),
        ),
        const Divider(height: 1),
        for (final branch in filtered)
          MenuItemButton(
            key: StudioDriverKeys.sessionWorktreeBaseBranchOption(branch.name),
            style: _branchItemStyle,
            leadingIcon: Icon(
              widget.selected == branch.name ? Icons.check : null,
              size: 16,
            ),
            onPressed: widget.enabled
                ? () => widget.onChanged(branch.name)
                : null,
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    branch.name,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: context.text.bodyMedium,
                  ),
                ),
                const SizedBox(width: 8),
                Text(
                  shortCommitId(branch.commit) ?? '',
                  style: TextStyle(
                    fontFamily: studioCodeFontFamily,
                    fontSize: 11,
                    color: context.colors.onSurfaceVariant,
                  ),
                ),
                if (branch.isHead) ...[
                  const SizedBox(width: 6),
                  Container(
                    padding: const EdgeInsets.symmetric(horizontal: 4),
                    decoration: BoxDecoration(
                      color: context.colors.surfaceContainerHighest,
                      borderRadius: BorderRadius.circular(StudioRadii.xs),
                    ),
                    child: Text(
                      context.l10n.worktreeStatusHeadTag,
                      style: context.text.labelSmall?.copyWith(
                        color: context.colors.onSurfaceVariant,
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
      ],
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 32),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 8),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (_loading)
                SizedBox.square(
                  dimension: 12,
                  child: CircularProgressIndicator(
                    strokeWidth: 1.5,
                    color: color,
                  ),
                )
              else
                Icon(
                  unborn
                      ? Icons.warning_amber_rounded
                      : Icons.call_split_rounded,
                  size: 14,
                  color: color,
                ),
              const SizedBox(width: 6),
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 160),
                child: Text(
                  label,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: context.text.labelMedium?.copyWith(color: color),
                ),
              ),
              const SizedBox(width: 5),
              Icon(Icons.keyboard_arrow_down, size: 14, color: color),
            ],
          ),
        ),
      ),
    );
  }
}
