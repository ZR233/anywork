import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../shared/studio_driver_keys.dart';

/// 警示条的出现条件：受管目录已缺失，或物理身份与租约不符。
bool showsMissingWorktreeBanner(ThreadWorktreeStatus status) =>
    status.isMissing ||
    status.inspection == WorktreeInspection.identityMismatch;

/// 活跃工作树会话的受管目录已不存在时的内联警示条。
///
/// 历史消息阅读不受影响；这里只提供两条真正能改变现状的动作：重建工作树，或
/// 接受现状归档会话。
class MissingWorktreeBanner extends StatefulWidget {
  const MissingWorktreeBanner({
    required this.status,
    this.onRecreate,
    this.onArchive,
    this.recreating,
    super.key,
  });

  final ThreadWorktreeStatus status;
  final Future<void> Function()? onRecreate;
  final VoidCallback? onArchive;

  /// 预览与截图用的进行中覆盖；生产路径由组件内部状态驱动。
  final bool? recreating;

  @override
  State<MissingWorktreeBanner> createState() => _MissingWorktreeBannerState();
}

class _MissingWorktreeBannerState extends State<MissingWorktreeBanner> {
  bool _recreating = false;

  Future<void> _recreate() async {
    final onRecreate = widget.onRecreate;
    if (onRecreate == null || _recreating) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _recreating = true);
    try {
      await onRecreate();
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
      if (mounted) setState(() => _recreating = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final status = widget.status;
    final l10n = context.l10n;
    final recreating = widget.recreating ?? _recreating;
    return Container(
      key: StudioDriverKeys.missingWorktreeBanner,
      decoration: BoxDecoration(
        color: context.statusColors.warningContainer.withValues(alpha: 0.55),
        borderRadius: BorderRadius.circular(StudioRadii.md),
        border: Border.all(
          color: context.statusColors.warning.withValues(alpha: 0.35),
        ),
      ),
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.center,
        children: [
          Icon(
            Icons.folder_off_outlined,
            size: 18,
            color: context.statusColors.warning,
          ),
          const SizedBox(width: 10),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                Row(
                  children: [
                    Flexible(
                      child: Text(
                        l10n.missingWorktreeTitle,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: context.text.labelLarge?.copyWith(
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                    if (status.canRestoreSnapshot) ...[
                      const SizedBox(width: 8),
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 1,
                        ),
                        decoration: BoxDecoration(
                          color: StudioTone.brand.background(context),
                          borderRadius: BorderRadius.circular(StudioRadii.pill),
                        ),
                        child: Text(
                          l10n.missingWorktreeSnapshotTag,
                          style: context.text.labelSmall?.copyWith(
                            color: StudioTone.brand.foreground(context),
                          ),
                        ),
                      ),
                    ],
                  ],
                ),
                const SizedBox(height: 2),
                Tooltip(
                  message: status.path,
                  child: Text(
                    status.path,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontFamily: studioCodeFontFamily,
                      fontSize: 12,
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                ),
              ],
            ),
          ),
          const SizedBox(width: 12),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              SizedBox(
                height: 30,
                child: OutlinedButton(
                  key: StudioDriverKeys.missingWorktreeArchiveButton,
                  onPressed: recreating ? null : widget.onArchive,
                  style: OutlinedButton.styleFrom(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    minimumSize: Size.zero,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(StudioRadii.sm),
                    ),
                  ),
                  child: Text(l10n.missingWorktreeArchive),
                ),
              ),
              SizedBox(
                height: 30,
                child: FilledButton(
                  key: StudioDriverKeys.missingWorktreeRecreateButton,
                  onPressed: recreating || widget.onRecreate == null
                      ? null
                      : () => unawaited(_recreate()),
                  style: FilledButton.styleFrom(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    minimumSize: Size.zero,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(StudioRadii.sm),
                    ),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      if (recreating) ...[
                        const SizedBox.square(
                          dimension: 14,
                          child: CircularProgressIndicator(strokeWidth: 1.8),
                        ),
                        const SizedBox(width: 6),
                      ],
                      Text(l10n.missingWorktreeRecreate),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }
}
