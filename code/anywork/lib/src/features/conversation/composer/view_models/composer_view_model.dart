import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../domain/models/composer_primary_action.dart';
import '../../../../platform/clipboard_attachments.dart';
import '../../../../platform/dropped_file.dart';
import '../../../../platform/external_url_launcher.dart';
import '../../../../platform/file_picking.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/mode_catalog_store.dart';
import '../../../../presentation/providers/observe_client.dart';
import '../../../../platform/clipboard_image_preprocessor.dart';
import '../../../../presentation/providers/project_store.dart';
import '../../../../presentation/providers/settings_store.dart';
import '../../timeline/view_models/timeline_view_model.dart';
import '../state/composer_input_state.dart';
import '../state/composer_model_setup.dart';
import '../state/composer_view_state.dart';
import 'composer_actions.dart';
import 'composer_attachment_intents.dart';
import 'composer_projections.dart';

part 'composer_view_model.g.dart';

/// One target-bound presentation owner, not a second draft or submission owner.
@riverpod
class ComposerViewModel extends _$ComposerViewModel implements ComposerActions {
  int? _expiredStopStartedAtMs;
  final _submissionOperations = <String>{};
  final _submissionFailures = <String, Object>{};
  Object? _actionFailure;
  bool _retryingRecovery = false;

  AnyworkClient get _client => ref.read(anyworkClientProvider);

  @override
  FutureOr<ComposerViewState> build(ComposerTarget target) {
    final projections = ComposerProjections(ref);
    final now = DateTime.now().millisecondsSinceEpoch;
    ComposerViewState result;
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        final thread = projections.thread(threadId);
        final owner = _client.drafts.existingComposer(threadId);
        final submissions = owner == null
            ? const <ComposerSubmission>[]
            : observeClient(
                ref,
                owner.submissions,
                (_) => ref.invalidateSelf(),
              );
        result = ComposerViewState(
          thread: thread,
          submissions: submissions,
          input: ComposerInputState(
            composer: thread.composer,
            preparingOperationId:
                submissions
                    .where(
                      (item) => item.phase == ComposerSubmissionPhase.sending,
                    )
                    .lastOrNull
                    ?.inputId ??
                (thread.composer.isSubmissionPending
                    ? thread.composer.inputId
                    : null),
            enabled:
                owner != null &&
                !thread.executionClosed &&
                thread.member.canSubmit &&
                thread.activeInteraction == null,
            execution: thread.execution,
            continuation: thread.continuation,
            continuationAccepted: thread.continuationAccepted,
            continuationPending: thread.continuationPending,
            blocker: thread.canonicalBlocker,
            failure: thread.operationFailure,
            stopCommand: thread.stopCommand,
            nowMs:
                _expiredStopStartedAtMs == thread.stopCommand?.startedAtMs &&
                    _expiredStopStartedAtMs != null
                ? _expiredStopStartedAtMs! +
                      ComposerInputState.stopUnconfirmedAfter.inMilliseconds
                : now,
          ),
        );
      case StartComposerTarget(:final workspaceId):
        final start = projections.start(workspaceId);
        final submissions =
            observeClient(
              ref,
              _client.drafts.startDraft.submissions,
              (_) => ref.invalidateSelf(),
            )[workspaceId] ??
            const <ComposerSubmission>[];
        final directory = observeClient(
          ref,
          _client.directoryCommands.source,
          (_) => ref.invalidateSelf(),
        );
        result = ComposerViewState(
          start: start,
          submissions: submissions,
          delegation: ref.watch(settingsStoreProvider).canonical?.delegation,
          standalonePreparing: directory.standalonePreparationInProgress,
          input: ComposerInputState(
            composer: start.composer,
            draftText: start.draftText,
            draftSessionReferences: start.sessionDraft
                .forProject(start.project?.id)
                .sessionReferences,
            enabled: start.canEdit && !start.submitting,
            submissionLocked: start.submitting,
            blocker: start.recoveryIssue == null
                ? null
                : ComposerRecoveryBlocker(start.recoveryIssue!),
            nowMs: now,
          ),
        );
    }
    final input = result.input;
    if (input.stopAwaitingReceipt && !input.stopUnconfirmed) {
      final started = input.stopCommand?.startedAtMs ?? 0;
      final remaining =
          started +
          ComposerInputState.stopUnconfirmedAfter.inMilliseconds -
          now;
      if (started != 0 && remaining > 0) {
        final timer = Timer(Duration(milliseconds: remaining), () {
          _expiredStopStartedAtMs = started;
          ref.invalidateSelf();
        });
        ref.onDispose(timer.cancel);
      }
    }
    return result.copyWith(
      projects:
          ref.watch(projectStoreProvider).projects?.values.toList() ?? const [],
      modeCatalog:
          ref.watch(modeCatalogStoreProvider).value ??
          const ThreadModeCatalogView(),
      submissionOperations: Set.unmodifiable(_submissionOperations),
      submissionFailures: Map.unmodifiable(_submissionFailures),
      actionFailure: _actionFailure,
    );
  }

  ComposerViewState? get _current => ref.mounted ? state.value : null;

  Future<void> _run(
    Future<void> Function() action, {
    // Stop/continue failures are already owned and rendered by the command
    // board. Only boundary/platform failures need the local action error row.
    bool ownerReportsFailure = false,
  }) async {
    if (!ref.mounted) return;
    final clearingFailure = _actionFailure != null;
    _actionFailure = null;
    // Invoke before notifying listeners so Client still freezes synchronously.
    try {
      final completion = action();
      if (clearingFailure && ref.mounted) ref.invalidateSelf();
      await completion;
    } catch (error) {
      if (ref.mounted && !ownerReportsFailure) {
        _actionFailure = error;
        ref.invalidateSelf();
      }
    }
  }

  @override
  void updateText(String text) {
    if (_current?.input.enabled != true) return;
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        _client.drafts.existingComposer(threadId)?.updateDraft(text);
      case StartComposerTarget(:final workspaceId):
        _client.drafts.startDraft.updateDraft(workspaceId, text);
    }
  }

  @override
  void updateSessionReferences(List<SessionReference> references) {
    if (_current?.input.enabled != true) return;
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        _client.drafts
            .existingComposer(threadId)
            ?.updateSessionReferences(references);
      case StartComposerTarget(:final workspaceId):
        _client.drafts.startDraft.updateSessionReferences(
          workspaceId,
          references,
        );
    }
  }

  void addSessionReference(SessionReference reference) {
    final input = _current?.input;
    if (input == null ||
        !input.enabled ||
        input.sessionReferences.any((r) => r.threadId == reference.threadId)) {
      return;
    }
    if (input.sessionReferences.length >= 16) return;
    if (target case ThreadComposerTarget(:final threadId)
        when threadId == reference.threadId) {
      return;
    }
    updateSessionReferences([...input.sessionReferences, reference]);
  }

  void openSessionReference(SessionReference reference) {
    _run(() => _client.directoryCommands.selectThread(reference.threadId));
  }

  @override
  void submit() {
    if (!_canSubmitCurrent()) return;
    unawaited(_submitAfterClipboardWork());
  }

  Future<void> _submitAfterClipboardWork() async {
    final key = switch (target) {
      ThreadComposerTarget(:final threadId) => 'thread:$threadId',
      StartComposerTarget(:final workspaceId) => 'start:$workspaceId',
    };
    await ClipboardImageWork.submitAfterPending(key, () async {
      if (!ref.mounted || !_canSubmitCurrent()) return;
      switch (target) {
        case ThreadComposerTarget(:final threadId):
          final owner = _client.drafts.existingComposer(threadId);
          if (owner == null) return;
          await _run(owner.submit);
        case StartComposerTarget(:final workspaceId):
          await _run(() async {
            await _client.threadCommands.submitSessionDraft(workspaceId);
          });
      }
    });
  }

  bool _canSubmitCurrent() {
    final current = _current;
    if (current == null ||
        !current.input.enabled ||
        !current.input.enterSubmits) {
      return false;
    }
    if (current.start == null) return true;
    return composerModelSetup(
          current,
          ref.read(accountsStateProvider),
          ref.read(modelDirectoryStateProvider),
        ) ==
        null;
  }

  void reopenFirstInput(String inputId) {
    if (target case StartComposerTarget(:final workspaceId)) {
      _run(
        () =>
            _client.drafts.startDraft.reopenRejectedStart(workspaceId, inputId),
      );
    }
  }

  void abandonFirstInput(String inputId) {
    if (target case StartComposerTarget(:final workspaceId)) {
      _run(
        () => _client.drafts.startDraft.abandonFirstInput(workspaceId, inputId),
      );
    }
  }

  void recoverFirstInput(String inputId) => _submissionAction(
    inputId,
    retry: true,
    expected: null,
    recoverFirst: true,
  );

  @override
  void cancelPreparation() {
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        final owner = _client.drafts.existingComposer(threadId);
        if (owner != null) _run(owner.cancelSubmission);
      case StartComposerTarget(:final workspaceId):
        _run(() => _client.drafts.startDraft.cancelSubmission(workspaceId));
    }
  }

  @override
  void stop(String expectedExecutionId) {
    if (target case ThreadComposerTarget(:final threadId)) {
      _run(
        () => _client.threadCommands.stop(
          threadId,
          expectedExecutionId: expectedExecutionId,
        ),
        ownerReportsFailure: true,
      );
    }
  }

  @override
  void continueConversation() {
    final thread = _current?.thread;
    if (target case ThreadComposerTarget(:final threadId)) {
      final continuation = thread?.continuation;
      final revision = thread?.modelRoute?.revision;
      if (continuation == null || revision == null) return;
      final commands = _client.threadCommands;
      _run(() async {
        await commands.continueThread(
          threadId,
          continuation,
          expectedModelRouteRevision: revision,
        );
      }, ownerReportsFailure: true);
    }
  }

  void setMode(ThreadModeId mode) {
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        final commands = _client.threadCommands;
        _run(() => commands.setThreadMode(mode, threadId: threadId));
      case StartComposerTarget(:final workspaceId):
        _client.drafts.startDraft.setMode(workspaceId, mode);
    }
  }

  void setModel(String accountId, String modelId) {
    final current = _current;
    if (current == null) return;
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        final thread = current.thread!;
        final effort = ModelRouteQueries.effortAfterModelSelection(
          ModelRouteQueries.model(thread.accounts, accountId, modelId),
          thread.displayRoute?.effort,
        );
        final commands = _client.threadCommands;
        _run(
          () => commands.setThreadModelRoute(
            threadId: threadId,
            accountId: accountId,
            modelId: modelId,
            effort: effort,
            serviceTier:
                thread.displayRoute?.accountId == accountId &&
                    thread.displayRoute?.modelId == modelId
                ? thread.displayRoute?.serviceTier
                : null,
          ),
        );
      case StartComposerTarget():
        _client.drafts.startDraft.setModelIntent(
          current.start!.mode,
          accountId,
          modelId,
        );
    }
  }

  void setEffort(String effort) {
    final current = _current;
    if (current == null) return;
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        final route = current.thread?.displayRoute;
        if (route == null) return;
        final commands = _client.threadCommands;
        _run(
          () => commands.setThreadModelRoute(
            threadId: threadId,
            accountId: route.accountId,
            modelId: route.modelId,
            effort: effort,
            serviceTier: route.serviceTier,
          ),
        );
      case StartComposerTarget():
        _client.drafts.startDraft.setEffortIntent(current.start!.mode, effort);
    }
  }

  void setServiceTier(String? serviceTier) {
    final current = _current;
    if (current == null) return;
    switch (target) {
      case ThreadComposerTarget(:final threadId):
        final route = current.thread?.displayRoute;
        if (route == null) return;
        _run(
          () => _client.threadCommands.setThreadModelRoute(
            threadId: threadId,
            accountId: route.accountId,
            modelId: route.modelId,
            effort: route.effort,
            serviceTier: serviceTier,
          ),
        );
      case StartComposerTarget():
        _client.drafts.startDraft.setServiceTierIntent(
          current.start!.mode,
          serviceTier,
        );
    }
  }

  void setWorkspaceMode(ThreadWorkspaceMode mode) {
    if (target case StartComposerTarget(:final workspaceId)) {
      _client.drafts.startDraft.setWorkspaceMode(workspaceId, mode);
    }
  }

  /// 工作树会话的起始引用；`null` 表示跟随仓库当前 `HEAD`。
  void setWorktreeBaseRef(String? baseRef) {
    if (target case StartComposerTarget(:final workspaceId)) {
      _client.drafts.startDraft.setWorktreeBaseRef(workspaceId, baseRef);
    }
  }

  bool isSafeExternalLink(String raw) => safeExternalWebUrl(raw) != null;

  void openExternalLink(String raw) {
    if (!ref.mounted) return;
    final url = safeExternalWebUrl(raw);
    if (url == null) return;
    final launch = ref.read(externalUrlLauncherProvider);
    _run(() => launch(url));
  }

  void setDelegationMode(DelegationMode? mode) {
    if (target case StartComposerTarget(:final workspaceId)) {
      _client.drafts.startDraft.setDelegationModeOverride(workspaceId, mode);
    }
  }

  void setDelegationPreference(DelegationPreference? preference) {
    if (target case StartComposerTarget(:final workspaceId)) {
      _client.drafts.startDraft.setDelegationPreferenceOverride(
        workspaceId,
        preference,
      );
    }
  }

  void selectProject(StudioProject? project) {
    final commands = _client.directoryCommands;
    _run(
      () => project == null || project.isStandalone
          ? commands.beginStandaloneThread()
          : commands.beginNewThread(workspaceId: project.id),
    );
  }

  void refresh() {
    final current = _current;
    if (current == null ||
        current.input.enabled ||
        current.thread?.activeInteraction != null ||
        current.thread?.executionClosed != false) {
      return;
    }
    if (target case ThreadComposerTarget(:final threadId)) {
      ref.read(timelineSessionOwnerProvider).refresh(threadId);
    }
  }

  void retryRecovery(StudioRecoveryIssue expected) {
    if (!ref.mounted || _retryingRecovery || !expected.canRetry) return;
    final identity = ComposerFailureBlocker(null, recoveryIssue: expected);
    if (!(_client.recoverySnapshot?.values.any(
          (issue) =>
              ComposerFailureBlocker(null, recoveryIssue: issue) == identity,
        ) ??
        false)) {
      return;
    }
    _retryingRecovery = true;
    unawaited(
      _run(_client.directoryCommands.retryRecovery)
          .whenComplete(() => _retryingRecovery = false),
    );
  }

  ComposerAttachmentIntents get _attachments => ComposerAttachmentIntents(
    target: target,
    client: _client,
    clipboard: ref.read(clipboardAttachmentReaderProvider),
    pickPaths: ref.read(attachmentPathPickerProvider),
    input: () => _current?.input,
    mode: _current?.start?.mode,
  );
  @override
  Future<void> removeAttachment(String draftId) => _attachments.remove(draftId);
  @override
  void addUrl(String url) => _run(() => _attachments.addUrl(url));
  @override
  void pickAttachments(bool Function() isCurrent) {
    final intents = _attachments;
    _run(() => intents.pick(isCurrent));
  }

  @override
  Future<void> dropAttachments(
    List<DroppedFileTransfer> files,
    bool Function() isCurrent,
  ) {
    final intents = _attachments;
    return _run(() => intents.drop(files, isCurrent));
  }

  @override
  void paste(ComposerTextPaste textPaste) {
    final intents = _attachments;
    unawaited(
      _run(() async {
        try {
          await intents.paste(textPaste);
        } catch (error) {
          if (!textPaste.isCurrent()) return;
          if (error is! ComposerClipboardFailure &&
              error is! ClipboardImageProcessingException) {
            rethrow;
          }
          if (textPaste.onFailure case final notify?) {
            notify(error);
          } else {
            rethrow;
          }
        }
      }),
    );
  }

  void retrySubmission(String inputId, {ComposerSubmission? expected}) =>
      _submissionAction(inputId, retry: true, expected: expected);
  void removeSubmission(ComposerSubmission expected) =>
      _submissionAction(expected.inputId, retry: false, expected: expected);

  void _submissionAction(
    String inputId, {
    required bool retry,
    required ComposerSubmission? expected,
    bool recoverFirst = false,
  }) {
    if (!ref.mounted) return;
    final client = _client;
    if (expected != null) {
      // Timeline ownership or delivery facts may change before Flutter rebuilds.
      final submissions = switch (target) {
        ThreadComposerTarget(:final threadId) =>
          client.drafts.existingComposer(threadId)?.submissions.value,
        StartComposerTarget(:final workspaceId) =>
          client.drafts.startDraft.submissions.value[workspaceId],
      };
      if (expected.phase != ComposerSubmissionPhase.failed ||
          submissions?.any((item) => identical(item, expected)) != true) {
        return;
      }
    }
    if (!_submissionOperations.add(inputId)) return;
    _submissionFailures.remove(inputId);
    Future<void> perform() async {
      try {
        switch (target) {
          case ThreadComposerTarget(:final threadId):
            final owner = client.drafts.existingComposer(threadId);
            if (owner == null) {
              throw StateError('Composer draft is unavailable');
            }
            if (retry) {
              await owner.retrySubmission(inputId);
            } else {
              await owner.removeSubmission(inputId);
            }
          case StartComposerTarget(:final workspaceId):
            if (recoverFirst) {
              await client.drafts.startDraft.recoverFirstInput(
                workspaceId,
                inputId,
              );
            } else if (retry) {
              await client.drafts.startDraft.retrySubmission(
                workspaceId,
                inputId,
              );
            } else {
              await client.drafts.startDraft.removeSubmission(
                workspaceId,
                inputId,
              );
            }
        }
      } catch (error) {
        if (ref.mounted) _submissionFailures[inputId] = error;
      } finally {
        _submissionOperations.remove(inputId);
        if (ref.mounted) ref.invalidateSelf();
      }
    }

    // Register UI operation before notifying any synchronous observer.
    unawaited(perform());
    ref.invalidateSelf();
  }
}
