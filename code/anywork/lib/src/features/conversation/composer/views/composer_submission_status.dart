import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/composer_exceptions.dart';
import 'prompt_composer_exceptions.dart';

/// Only delivery facts for this immutable submission, not the next draft.
class ComposerSubmissionStatus extends StatelessWidget {
  const ComposerSubmissionStatus({
    required this.phase,
    this.error,
    this.operationFailure,
    this.onRetry,
    this.onRemove,
    this.pending = false,
    this.reasonPresented = false,
    super.key,
  });

  final ComposerSubmissionPhase phase;
  final Object? error;
  final Object? operationFailure;
  final VoidCallback? onRetry;
  final VoidCallback? onRemove;
  final bool pending;
  final bool reasonPresented;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final label = switch (phase) {
      ComposerSubmissionPhase.sending => l10n.composerSubmissionSending,
      ComposerSubmissionPhase.accepted => l10n.composerSubmissionAccepted,
      ComposerSubmissionPhase.failed => l10n.composerSubmissionFailed,
      ComposerSubmissionPhase.unknownOutcome => l10n.composerSubmissionUnknown,
    };
    if (phase == ComposerSubmissionPhase.sending ||
        phase == ComposerSubmissionPhase.accepted) {
      return SelectionContainer.disabled(
        child: Tooltip(
          message: label,
          child: Icon(
            Icons.schedule_rounded,
            size: 16,
            color: Theme.of(context).colorScheme.onSurfaceVariant,
          ),
        ),
      );
    }

    final failure = error;
    final actionError = operationFailure;
    final hasOperationFailure =
        actionError != null &&
        (failure == null || !sameComposerFailure(failure, actionError));
    final showOperationFirst =
        (reasonPresented || failure == null) && hasOperationFailure;
    return SelectionContainer.disabled(
      child: ComposerExceptionStrip(
        showReason: !reasonPresented || hasOperationFailure,
        primaryControl: pending
            ? const Padding(
                padding: EdgeInsets.all(12),
                child: SizedBox.square(
                  dimension: 16,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
              )
            : null,
        exceptions: [
          ComposerException(
            summary: showOperationFirst ? '$actionError' : label,
            detail: showOperationFirst
                ? context.recoveryIssueFailureLabel(actionError)
                : failure == null
                ? null
                : context.recoveryIssueFailureLabel(failure),
            primary: onRetry == null
                ? null
                : ComposerExceptionAction(
                    l10n.composerRetrySubmission,
                    onRetry!,
                  ),
            secondary: [
              if (onRemove case final remove?)
                ComposerExceptionAction(l10n.composerRemoveSubmission, remove),
            ],
          ),
          if (hasOperationFailure && !showOperationFirst)
            ComposerException(
              summary: '$actionError',
              detail: context.recoveryIssueFailureLabel(actionError),
            ),
        ],
      ),
    );
  }
}
