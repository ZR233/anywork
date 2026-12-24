import 'package:anywork_client/studio_client.dart';
import 'package:flutter/foundation.dart' show listEquals;
import 'package:material_ui/material_ui.dart';

import '../../../../domain/models/composer_primary_action.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/composer_exceptions.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../state/composer_input_state.dart';

/// Only arguments supplied by the owning surface affect presentation. None of
/// them feed back into ComposerInputState's send/stop/continue arbitration.
final class PromptComposerDiagnostics {
  const PromptComposerDiagnostics({
    this.storagePresented = false,
    this.storageDetail,
    this.modelBlocker,
    this.recoveryIssue,
    this.modelDetail,
    this.modelControl,
    this.onRetryRecovery,
    this.onRecoverEditor,
    this.operationFailure,
    this.actionFailure,
    this.preparationActionFailure,
    this.presentedFailures = const [],
  });

  final bool storagePresented;
  final String? storageDetail;
  final ComposerModelBlocker? modelBlocker;
  final StudioRecoveryIssue? recoveryIssue;
  final String? modelDetail;
  final Widget? modelControl;
  final VoidCallback? onRetryRecovery;
  final VoidCallback? onRecoverEditor;
  final StudioFailure? operationFailure;
  final Object? actionFailure;
  final Object? preparationActionFailure;
  final List<Object> presentedFailures;

  ({List<ComposerException> items, Widget? primaryControl, bool modelIsFirst})
  describe(
    BuildContext context,
    ComposerInputState state, {
    bool includeDraftDiagnostics = true,
  }) {
    final l10n = context.l10n;
    final items = <ComposerException>[];
    final seenRecovery = <StudioRecoveryIssue>[
      for (final failure in presentedFailures) ?_issue(failure),
    ];
    final seenFailures = [...presentedFailures];
    bool claimRecovery(StudioRecoveryIssue issue) {
      if (seenRecovery.any((previous) => _sameIssue(previous, issue))) {
        return false;
      }
      seenRecovery.add(issue);
      return true;
    }

    void addRecovery(StudioRecoveryIssue issue, Key key) {
      if (!claimRecovery(issue)) return;
      items.add(
        ComposerException(
          summary: switch (issue.impact) {
            RecoveryIssueImpact.accessBlocked =>
              l10n.recoveryImpactAccessBlocked,
            RecoveryIssueImpact.executionBlocked
                when issue.category == RecoveryIssueCategory.repository =>
              l10n.composerBlockedWorkspace,
            RecoveryIssueImpact.executionBlocked =>
              l10n.recoveryImpactExecutionBlocked,
            RecoveryIssueImpact.advisory => issue.detail,
          },
          detail: context.recoveryIssueLabel(issue),
          primary: issue.canRetry && onRetryRecovery != null
              ? ComposerExceptionAction(
                  l10n.runtimeFatalRetry,
                  onRetryRecovery!,
                )
              : null,
          summaryKey: key,
        ),
      );
    }

    void addFailure(Object error, Key key, {String? summary}) {
      if (seenFailures.any(
        (previous) => sameComposerFailure(previous, error),
      )) {
        return;
      }
      seenFailures.add(error);
      if (_issue(error) case final issue?) {
        addRecovery(issue, key);
      } else {
        final message = error is StudioFailure ? error.message : '$error';
        items.add(
          ComposerException(
            summary: summary ?? message,
            detail: '$error',
            summaryKey: key,
          ),
        );
      }
    }

    void addOperation(
      ComposerBlocker blocker,
      Key key,
      StudioFailure? failure,
    ) {
      if (blocker case ComposerFailureBlocker(recoveryIssue: final issue?)) {
        addRecovery(issue, key);
      } else if (failure != null) {
        addFailure(
          failure,
          key,
          summary: context.composerBlockerLabel(blocker),
        );
      } else {
        items.add(
          ComposerException(
            summary: context.composerBlockerLabel(blocker),
            summaryKey: key,
          ),
        );
      }
    }

    // Canonical blockers lead. A visible storage row owns that same storage
    // fact, but not a separate model or Recovery blocker.
    const blockerKey = StudioDriverKeys.composerBlocker;
    final blocker = state.blocker;
    if (blocker is ComposerStorageBlocker && !storagePresented) {
      items.add(
        ComposerException(
          summary: context.composerBlockerLabel(blocker),
          detail: storageDetail,
          summaryKey: blockerKey,
        ),
      );
    }
    final recovery = blocker is ComposerRecoveryBlocker
        ? blocker.issue
        : recoveryIssue;
    if (recovery != null) {
      addRecovery(
        recovery,
        items.isEmpty
            ? blockerKey
            : const ValueKey('composer-recovery-blocker'),
      );
    }
    final model = blocker is ComposerModelBlocker ? blocker : modelBlocker;
    final modelIsFirst = model != null && items.isEmpty;
    if (model != null) {
      items.add(
        ComposerException(
          summary: context.composerBlockerLabel(model),
          detail: modelDetail ?? l10n.statusModelRouteUnavailableFallback,
          summaryKey: modelIsFirst ? blockerKey : null,
        ),
      );
    }

    if (onRecoverEditor case final recover?) {
      items.add(
        ComposerException(
          summary: l10n.statusSelectorsNotReady,
          primary: ComposerExceptionAction(l10n.runtimeFatalRetry, recover),
        ),
      );
    }
    if (includeDraftDiagnostics) {
      if (state.failure case final failure?) {
        addOperation(
          failure,
          const ValueKey('composer-failure'),
          operationFailure,
        );
      }
      if (state.stopFailure case final failure?) {
        addOperation(
          failure,
          const ValueKey('composer-stop-failure'),
          state.stopCommand?.error,
        );
      }
      if (state.composer.failure case final failure?) {
        addFailure(failure, StudioDriverKeys.composerError);
      }
      if (preparationActionFailure case final failure?) {
        addFailure(
          failure,
          const ValueKey('composer-preparation-recovery-failure'),
        );
      }
      if (actionFailure case final failure?) {
        addFailure(failure, const ValueKey('composer-action-failure'));
      }
      if (state.stopUnconfirmed) {
        items.add(
          ComposerException(
            summary: l10n.composerBlockerUnknown,
            summaryKey: const ValueKey('composer-stop-unconfirmed'),
          ),
        );
      }
      if (state.continuation case final continuation?
          when state.execution == null) {
        items.add(
          ComposerException(
            summary: context.composerContinuationReasonLabel(
              continuation.reason,
            ),
            summaryKey: const ValueKey('composer-continuation-reason'),
          ),
        );
      }
    }
    return (
      items: items,
      primaryControl: modelIsFirst ? modelControl : null,
      modelIsFirst: modelIsFirst,
    );
  }
}

StudioRecoveryIssue? _issue(Object error) =>
    recoveryIssueFromFailure(error is StudioFailure ? error : null);

bool _sameIssue(StudioRecoveryIssue a, StudioRecoveryIssue b) =>
    a.id == b.id &&
    a.scope == b.scope &&
    a.category == b.category &&
    a.impact == b.impact &&
    a.workspaceId == b.workspaceId &&
    a.threadId == b.threadId &&
    a.detail == b.detail &&
    listEquals(a.availableActions, b.availableActions);

/// Compare typed facts, not translated or truncated display strings.
bool sameComposerFailure(Object a, Object b) {
  if (a == b) return true;
  if (a is! StudioFailure || b is! StudioFailure) return false;
  final leftIssue = _issue(a);
  final rightIssue = _issue(b);
  if (leftIssue != null && rightIssue != null) {
    return _sameIssue(leftIssue, rightIssue);
  }
  return a.code == b.code &&
      a.reason == b.reason &&
      a.correlationId == b.correlationId &&
      a.message == b.message &&
      a.detailsJson == b.detailsJson;
}
