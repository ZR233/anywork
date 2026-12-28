import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../widgets/interaction_widgets.dart';
import '../state/interaction_payload.dart';

class ChildInteractionNoticeView extends StatelessWidget {
  const ChildInteractionNoticeView({required this.notice, super.key});

  final ChildDecisionNotice notice;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.only(bottom: 8),
    child: Text(
      switch (notice.kind) {
        InteractionKind.userInput => context.l10n.childInteractionAnswerSaved,
        InteractionKind.toolApproval =>
          context.l10n.childInteractionApprovalResolved,
      },
      key: ValueKey('child-interaction-notice-${notice.interactionId}'),
      style: Theme.of(context).textTheme.bodySmall
          ?.copyWith(color: Theme.of(context).colorScheme.onSurfaceVariant),
    ),
  );
}

class ChildInteractionCardView extends StatelessWidget {
  const ChildInteractionCardView({
    required this.interactionId,
    required this.revision,
    required this.source,
    required this.pending,
    required this.accepted,
    required this.blocked,
    required this.child,
    this.failure,
    this.onOpenSource,
    super.key,
  });

  final String interactionId;
  final int revision;
  final String source;
  final bool pending;
  final bool accepted;
  final bool blocked;
  final String? failure;
  final Widget child;

  /// 直达来源成员会话的入口；`null` 表示来源身份无法确认，只保留只读标识。
  final VoidCallback? onOpenSource;

  @override
  Widget build(BuildContext context) {
    final secondaryStyle = Theme.of(context).textTheme.labelSmall
        ?.copyWith(color: Theme.of(context).colorScheme.onSurfaceVariant);
    return KeyedSubtree(
      key: StudioDriverKeys.childInteractionCard(interactionId),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              if (onOpenSource case final open?)
                _SourceLink(
                  key: ValueKey('child-interaction-source-$interactionId'),
                  label: context.l10n.childInteractionFrom(source),
                  onOpen: open,
                )
              else
                InfoChip(
                  icon: Icons.account_tree_outlined,
                  label: context.l10n.childInteractionFrom(source),
                ),
              Text(
                context.l10n.childInteractionRevision(revision),
                key: ValueKey('child-interaction-revision-$interactionId'),
                style: secondaryStyle,
              ),
              if (pending || accepted)
                SizedBox.square(
                  key: ValueKey('child-interaction-awaiting-$interactionId'),
                  dimension: 14,
                  child: const CircularProgressIndicator(strokeWidth: 2),
                ),
            ],
          ),
          if (accepted)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                context.l10n.childInteractionDecisionAccepted,
                key: ValueKey('child-interaction-accepted-$interactionId'),
                style: secondaryStyle,
              ),
            ),
          const SizedBox(height: 6),
          child,
          if (failure case final message?)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                context.l10n.childInteractionDecideFailed(message),
                key: ValueKey('child-interaction-failure-$interactionId'),
                style: Theme.of(context).textTheme.bodySmall
                    ?.copyWith(color: Theme.of(context).colorScheme.error),
              ),
            ),
        ],
      ),
    );
  }
}

/// 来源成员的直达入口。
///
/// 只有能确认来源是本会话成员时才出现；点击只切换会话，不参与待决交互的决议。
class _SourceLink extends StatelessWidget {
  const _SourceLink({required this.label, required this.onOpen, super.key});

  final String label;
  final VoidCallback onOpen;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final labelStyle = context.text.bodySmall?.copyWith(
      color: colors.primary,
      fontFamily: studioCodeFontFamily,
    );
    return Tooltip(
      message: context.l10n.threadOpenAction,
      child: TextButton(
        onPressed: onOpen,
        style: TextButton.styleFrom(
          padding: const EdgeInsets.symmetric(horizontal: 4),
          minimumSize: Size.zero,
          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
          foregroundColor: colors.primary,
          textStyle: labelStyle,
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(Icons.account_tree_outlined, size: 14, color: colors.primary),
            const SizedBox(width: 6),
            Flexible(
              child: Text(
                label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: labelStyle,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
