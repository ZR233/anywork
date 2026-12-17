import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/recovery_store.dart';
import '../../presentation/providers/thread_session_store.dart';
import '../../shared/studio_commit_labels.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/widgets/studio_menu_button.dart';

/// 单个会话工作树的当前状态。
///
/// 恢复事件推进 revision 时重新读取，顶栏首帧不等待它。会话回合也会在受管目录里
/// 写入文件，因此回合的开始与结束同样是重读时机：胶囊与警示条展示的是当前检出点，
/// 而不是上一回合留下的计数。命令失败按「没有可用状态」处理，胶囊整体不出现，
/// 而不是显示一个猜测的分支名。
final threadWorktreeStatusProvider = FutureProvider.autoDispose
    .family<ThreadWorktreeStatus?, String>((ref, threadId) {
      ref.watch(recoveryStoreProvider.select((state) => state.revision));
      ref.watch(
        threadSessionStoreProvider(threadId).select(
          (state) => (
            state.activeTurn?.turnId,
            state.lastTurn?.turnId,
            state.lastTurn?.state.runtimeType,
          ),
        ),
      );
      return ref
          .watch(anyworkClientProvider)
          .threadCommands
          .readThreadWorktreeStatus(threadId);
    });

/// 会话顶栏的工作树状态胶囊：正常、缺失与迁移待处理三种状态共用一个触发器。
class WorktreeStatusPill extends StatefulWidget {
  const WorktreeStatusPill({
    required this.status,
    this.onRefresh,
    this.onCreateBranch,
    this.onRecreate,
    this.onRetryMigration,
    this.onCopyPath,
    super.key,
  });

  final ThreadWorktreeStatus status;
  final VoidCallback? onRefresh;
  final Future<void> Function(String branchName)? onCreateBranch;
  final Future<void> Function()? onRecreate;
  final Future<void> Function()? onRetryMigration;
  final VoidCallback? onCopyPath;

  @override
  State<WorktreeStatusPill> createState() => _WorktreeStatusPillState();
}

class _WorktreeStatusPillState extends State<WorktreeStatusPill> {
  bool _busy = false;

  Future<void> _run(
    Future<void> Function() action, {
    required String successMessage,
  }) async {
    if (_busy) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _busy = true);
    try {
      await action();
      widget.onRefresh?.call();
      if (mounted && messenger != null) {
        messenger.showSnackBar(
          SnackBar(
            content: Text(successMessage),
            behavior: SnackBarBehavior.floating,
            duration: const Duration(seconds: 3),
          ),
        );
      }
    } catch (error) {
      if (mounted && messenger != null) {
        messenger.showSnackBar(
          SnackBar(
            content: Text('$error'),
            behavior: SnackBarBehavior.floating,
            showCloseIcon: true,
            duration: const Duration(seconds: 6),
          ),
        );
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openCreateBranch() async {
    final onCreate = widget.onCreateBranch;
    if (onCreate == null) return;
    final name = await showDialog<String>(
      context: context,
      builder: (context) => WorktreeCreateBranchDialog(onSubmit: onCreate),
    );
    if (name == null || !mounted) return;
    widget.onRefresh?.call();
    final messenger = ScaffoldMessenger.maybeOf(context);
    if (!mounted || messenger == null) return;
    messenger.showSnackBar(
      SnackBar(
        content: Text(context.l10n.worktreeCreateBranchSucceeded(name)),
        behavior: SnackBarBehavior.floating,
        duration: const Duration(seconds: 3),
      ),
    );
  }

  Future<void> _copyPath() async {
    widget.onCopyPath?.call();
    final messenger = ScaffoldMessenger.maybeOf(context);
    if (!mounted || messenger == null) return;
    messenger.showSnackBar(
      SnackBar(
        content: Text(context.l10n.worktreeStatusPathCopied),
        behavior: SnackBarBehavior.floating,
        duration: const Duration(seconds: 3),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final status = widget.status;
    final l10n = context.l10n;
    final migrating = status.hasPendingMigration;
    // 身份不符与不可用同样是「工作树不可信」，与缺失一样给出警示态。
    final anomaly =
        !migrating &&
        (status.inspection == WorktreeInspection.identityMismatch ||
            status.inspection == WorktreeInspection.unavailable);
    final missing = !migrating && !anomaly && status.isMissing;
    final available = !migrating && !anomaly && !missing && status.isAvailable;
    final warning = migrating || anomaly || missing;
    final background = warning
        ? StudioTone.warning.background(context)
        : context.colors.surfaceContainerLow;
    final foreground = warning
        ? StudioTone.warning.foreground(context)
        : context.colors.onSurfaceVariant;
    final border = warning
        ? context.statusColors.warning.withValues(alpha: 0.35)
        : context.colors.outlineVariant.withValues(alpha: 0.7);
    final baselineRef = status.baseRef?.trim();
    final baselineCommit =
        shortCommitId(status.baseCommit) ?? status.baseCommit;
    return StudioMenuButton(
      buttonKey: StudioDriverKeys.worktreeStatusPill,
      tooltip: status.path,
      crossAxisUnconstrained: false,
      alignmentOffset: const Offset(0, 4),
      buttonStyle: TextButton.styleFrom(
        backgroundColor: background,
        foregroundColor: foreground,
        padding: const EdgeInsets.symmetric(horizontal: 10),
        minimumSize: Size.zero,
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(StudioRadii.pill),
        ),
        side: BorderSide(color: border),
      ),
      menuStyle: studioWorktreeMenuStyle(
        context,
        minimumSize: const Size(280, 0),
        maximumSize: const Size(280, 360),
      ),
      menuChildren: [
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 8),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                status.path,
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontFamily: studioCodeFontFamily,
                  fontSize: 11,
                  color: context.colors.onSurfaceVariant,
                ),
              ),
              const SizedBox(height: 4),
              Text(
                l10n.worktreeStatusBaseline(
                  baselineRef == null || baselineRef.isEmpty
                      ? 'HEAD'
                      : baselineRef,
                  baselineCommit,
                ),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.labelSmall?.copyWith(
                  color: context.colors.onSurfaceVariant,
                ),
              ),
            ],
          ),
        ),
        const Divider(height: 1),
        if (available) ...[
          MenuItemButton(
            key: StudioDriverKeys.worktreeCreateBranchAction,
            leadingIcon: const Icon(Icons.add_circle_outline_rounded, size: 18),
            onPressed: _busy || widget.onCreateBranch == null
                ? null
                : () => unawaited(_openCreateBranch()),
            child: Text(l10n.worktreeStatusCreateBranch),
          ),
          MenuItemButton(
            leadingIcon: const Icon(Icons.refresh_rounded, size: 18),
            onPressed: _busy ? null : widget.onRefresh,
            child: Text(l10n.worktreeStatusRefresh),
          ),
          MenuItemButton(
            leadingIcon: const Icon(Icons.copy_all_outlined, size: 18),
            onPressed: _busy ? null : () => unawaited(_copyPath()),
            child: Text(l10n.worktreeStatusCopyPath),
          ),
        ] else if (missing) ...[
          MenuItemButton(
            key: StudioDriverKeys.worktreeRecreateAction,
            leadingIcon: const Icon(Icons.restore_rounded, size: 18),
            onPressed: _busy || widget.onRecreate == null
                ? null
                : () => unawaited(
                    _run(
                      widget.onRecreate!,
                      successMessage: l10n.worktreeStatusRecreated,
                    ),
                  ),
            child: Text(l10n.worktreeStatusRecreate),
          ),
          MenuItemButton(
            leadingIcon: const Icon(Icons.copy_all_outlined, size: 18),
            onPressed: _busy ? null : () => unawaited(_copyPath()),
            child: Text(l10n.worktreeStatusCopyOriginalPath),
          ),
        ] else if (migrating) ...[
          MenuItemButton(
            leadingIcon: const Icon(Icons.drive_file_move_outlined, size: 18),
            onPressed: _busy || widget.onRetryMigration == null
                ? null
                : () => unawaited(
                    _run(
                      widget.onRetryMigration!,
                      successMessage: l10n.worktreeStatusMigrationRetried,
                    ),
                  ),
            child: Text(l10n.worktreeStatusRetryMigration),
          ),
          MenuItemButton(
            leadingIcon: const Icon(Icons.refresh_rounded, size: 18),
            onPressed: _busy ? null : widget.onRefresh,
            child: Text(l10n.worktreeStatusRefresh),
          ),
        ] else ...[
          MenuItemButton(
            leadingIcon: const Icon(Icons.refresh_rounded, size: 18),
            onPressed: _busy ? null : widget.onRefresh,
            child: Text(l10n.worktreeStatusRefresh),
          ),
          MenuItemButton(
            leadingIcon: const Icon(Icons.copy_all_outlined, size: 18),
            onPressed: _busy ? null : () => unawaited(_copyPath()),
            child: Text(l10n.worktreeStatusCopyPath),
          ),
        ],
      ],
      child: SizedBox(
        height: 30,
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (migrating)
              Icon(Icons.drive_file_move_outlined, size: 14, color: foreground)
            else if (warning)
              Icon(Icons.warning_amber_rounded, size: 14, color: foreground)
            else
              Icon(Icons.account_tree_outlined, size: 14, color: foreground),
            const SizedBox(width: 6),
            if (migrating)
              Text(
                l10n.worktreeStatusMigrationPending,
                style: context.text.labelMedium?.copyWith(
                  fontWeight: FontWeight.w500,
                  color: foreground,
                ),
              )
            else if (anomaly)
              Text(
                l10n.worktreeStatusAnomaly,
                style: context.text.labelMedium?.copyWith(
                  fontWeight: FontWeight.w500,
                  color: foreground,
                ),
              )
            else if (missing)
              Text(
                l10n.worktreeStatusMissing,
                style: context.text.labelMedium?.copyWith(
                  fontWeight: FontWeight.w500,
                  color: foreground,
                ),
              )
            else ...[
              ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 150),
                child: Text(
                  status.branchName ??
                      l10n.worktreeStatusDetached(
                        shortCommitId(status.headCommit) ??
                            shortCommitId(status.baseCommit) ??
                            '',
                      ),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: status.branchName == null
                      ? TextStyle(
                          fontFamily: studioCodeFontFamily,
                          fontSize: 11,
                          fontWeight: FontWeight.w500,
                          color: foreground,
                        )
                      : context.text.labelMedium?.copyWith(
                          fontWeight: FontWeight.w500,
                          color: foreground,
                        ),
                ),
              ),
              if (status.dirty == true && (status.changedCount ?? 0) > 0) ...[
                const SizedBox(width: 6),
                Text(
                  l10n.worktreeStatusChangedCount(status.changedCount!),
                  style: context.text.labelSmall?.copyWith(
                    fontWeight: FontWeight.w600,
                    color: context.statusColors.warning,
                  ),
                ),
              ],
            ],
            const SizedBox(width: 4),
            Icon(
              Icons.keyboard_arrow_down_rounded,
              size: 14,
              color: foreground,
            ),
          ],
        ),
      ),
    );
  }
}

/// 把胶囊接到真实命令上：读取、创建分支、重建、重试迁移与复制路径。
class ThreadWorktreeStatusPill extends ConsumerWidget {
  const ThreadWorktreeStatusPill({required this.threadId, super.key});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final status = ref.watch(threadWorktreeStatusProvider(threadId)).value;
    if (status == null) return const SizedBox.shrink();
    final commands = ref.watch(anyworkClientProvider).threadCommands;
    return WorktreeStatusPill(
      status: status,
      onRefresh: () => ref.invalidate(threadWorktreeStatusProvider(threadId)),
      onCreateBranch: (branchName) => commands.createThreadWorktreeBranch(
        threadId: threadId,
        branchName: branchName,
      ),
      onRecreate: () => commands.recreateThreadWorktree(threadId: threadId),
      onRetryMigration: () async {
        await commands.retryWorktreeMigration(
          ownerKind: WorktreeOwnerKind.session,
          ownerThreadId: threadId,
        );
      },
      onCopyPath: () =>
          unawaited(Clipboard.setData(ClipboardData(text: status.path))),
    );
  }
}

/// 「在此创建分支」弹窗：校验非空且不含空格，提交中禁用并转圈。
class WorktreeCreateBranchDialog extends StatefulWidget {
  const WorktreeCreateBranchDialog({required this.onSubmit, super.key});

  final Future<void> Function(String branchName) onSubmit;

  @override
  State<WorktreeCreateBranchDialog> createState() =>
      _WorktreeCreateBranchDialogState();
}

class _WorktreeCreateBranchDialogState
    extends State<WorktreeCreateBranchDialog> {
  final _controller = TextEditingController();
  String? _error;
  bool _submitting = false;

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (_submitting) return;
    final name = _controller.text.trim();
    final l10n = context.l10n;
    if (name.isEmpty) {
      setState(() => _error = l10n.worktreeCreateBranchEmpty);
      return;
    }
    if (name.contains(' ')) {
      setState(() => _error = l10n.worktreeCreateBranchInvalid);
      return;
    }
    setState(() {
      _submitting = true;
      _error = null;
    });
    try {
      await widget.onSubmit(name);
      if (mounted) Navigator.of(context).pop(name);
    } catch (error) {
      if (mounted) {
        setState(() {
          _submitting = false;
          _error = '$error';
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final border = OutlineInputBorder(
      borderRadius: BorderRadius.circular(StudioRadii.sm),
      borderSide: BorderSide(color: context.colors.outlineVariant),
    );
    return AlertDialog(
      title: Text(
        l10n.worktreeCreateBranchTitle,
        style: context.text.titleMedium?.copyWith(fontWeight: FontWeight.w600),
      ),
      content: SizedBox(
        width: 332,
        child: TextField(
          key: StudioDriverKeys.worktreeCreateBranchInput,
          controller: _controller,
          autofocus: true,
          enabled: !_submitting,
          textInputAction: TextInputAction.done,
          onSubmitted: (_) => unawaited(_submit()),
          style: const TextStyle(fontFamily: studioCodeFontFamily),
          decoration: InputDecoration(
            hintText: l10n.worktreeCreateBranchHint,
            errorText: _error,
            isDense: true,
            contentPadding: const EdgeInsets.symmetric(
              horizontal: 12,
              vertical: 10,
            ),
            border: border,
            enabledBorder: border,
            focusedBorder: border.copyWith(
              borderSide: BorderSide(color: context.colors.primary, width: 1.5),
            ),
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: _submitting ? null : () => Navigator.of(context).pop(),
          child: Text(l10n.commonCancel),
        ),
        FilledButton(
          key: StudioDriverKeys.worktreeCreateBranchConfirm,
          onPressed: _submitting ? null : () => unawaited(_submit()),
          child: _submitting
              ? const SizedBox.square(
                  dimension: 14,
                  child: CircularProgressIndicator(strokeWidth: 1.8),
                )
              : Text(l10n.worktreeCreateBranchConfirm),
        ),
      ],
    );
  }
}
