import 'dart:async';
import 'dart:typed_data';

import '../../../acp_sessions.dart';
import '../../accounts/domain/account_identity.dart';
import '../../../directory_ports.dart';
import '../../commands/mutation_board.dart';
import '../../contracts/stamps.dart';
import '../../observation/latest_value.dart';
import '../../observation/read_model.dart';
import '../../../models.dart';
import 'drafts_dependencies.dart';
import '../domain/draft_owners.dart';
import 'draft_attachment_operations.dart';
import 'submission_observation.dart';

/// Logical Thread draft. Route/account observers borrow it without owning it.
final class ComposerDraftImpl extends ReadModel<ComposerThreadState>
    implements ComposerDraftOwner {
  ComposerDraftImpl(this._dependencies, this.threadId)
    : super(const ComposerThreadState.idle()) {
    _observeAcpMetadata();
  }

  final DraftsDependencies _dependencies;
  final String threadId;
  final LatestValue<List<ComposerSubmission>> _submissions =
      LatestValue<List<ComposerSubmission>>(const <ComposerSubmission>[]);
  final Map<String, ComposerSubmission> _submissionById = {};
  final List<Observation> _observations = [];
  int _revision = 0;
  int _generation = 0;
  bool _closed = false;
  final _cancelledInputs = <String>{};
  final _confirmedCancellations = <String>{};
  Future<void>? _cancelling;
  String? _initialAcpOperationId;

  @override
  Future<void> cancelSubmission() => _cancelling ??= _cancelSubmission()
      .whenComplete(() => _cancelling = null);
  Future<void> _cancelSubmission() async {
    if (_acpPending != null || _initialAcpPending != null) {
      await _cancelAcpSubmission();
      return;
    }
    final ids = {
      if (state.isSubmissionPending && state.inputId != null) state.inputId!,
      for (final item in _submissionById.values)
        if (item.phase == ComposerSubmissionPhase.sending) item.inputId,
    };
    _cancelledInputs.addAll(ids);
    for (final id in ids) {
      if (await _dependencies.transport.cancelComposerOperation(id))
        _confirmedCancellations.add(id);
    }
    await Future.wait(_pendingByStamp.values.toList());
    for (final id in ids) {
      if (_confirmedCancellations.contains(id)) {
        if (_submissionById[id]?.phase ==
            ComposerSubmissionPhase.unknownOutcome) {
          final frozen = _frozenByInput[id];
          if (frozen != null) {
            frozen.operation.reject(StateError('Composer operation cancelled'));
            if (_unknownStamp == frozen.stamp) _unknownStamp = null;
          }
          for (final observation in _observations) {
            if (observation is InputSubmissionObservation &&
                observation.inputId == id)
              observation.cancel();
          }
          _updateSubmissionPhase(id, ComposerSubmissionPhase.failed);
        }
      }
      if (_submissionById[id]?.phase == ComposerSubmissionPhase.failed)
        await removeSubmission(id);
    }
  }

  Future<void> _cancelAcpSubmission() async {
    final pending = _acpPending;
    final initial = _initialAcpPending;
    final id = _acpPreparationId ?? _initialAcpOperationId;
    if (id == null) return;
    _cancelledInputs.add(id);
    final initialWait = _initialAcpReadyWait;
    if (initialWait != null && !initialWait.isCompleted) initialWait.complete();
    final wait = _acpReadyWait;
    if (wait != null && !wait.isCompleted) {
      wait.completeError(StateError('Composer preparation cancelled'));
    }
    var confirmed = false;
    try {
      final owner = _acpDispatchOwner;
      if (owner != null) confirmed = await owner.cancelComposer(id);
    } finally {
      try {
        await pending;
        await initial;
      } finally {
        _cancelledInputs.remove(id);
        if (_initialAcpOperationId == id) _initialAcpOperationId = null;
        if (confirmed && _acpUnknown?.operationId == id) _acpUnknown = null;
      }
    }
  }

  final Map<DraftStamp, Future<void>> _pendingByStamp = {};
  final Map<String, FrozenComposerSubmission> _frozenByInput = {};
  final Map<String, Future<void>> _retryByInput = {};
  final Map<String, Future<void>> _removeTasks = {};
  final Map<String, Future<void>> _presentationTasks = {};
  final Set<String> _presentedInputIds = {};
  Future<void>? _closing;
  DraftStamp? _unknownStamp;
  DirectoryObservation<ThreadMetadataFrame>? _metadata;
  // The frozen unknown input stays sealed. A different input needs either a
  // new product instance or a later real completion for the original target.
  ({
    String operationId,
    AcpSessionTargetView target,
    AcpConversationSession owner,
    AcpCompletedRunView? completionBeforeSend,
    DraftStamp stamp,
    String text,
    List<AttachmentRef> attachments,
  })?
  _acpUnknown;
  Future<bool>? _initialAcpPending;
  Completer<void>? _initialAcpReadyWait;
  Future<void>? _acpPending;
  Completer<void>? _acpReadyWait;
  String? _acpPreparationId;
  AcpConversationSession? _acpDispatchOwner;

  void _observeAcpMetadata() {
    if (_closed || _metadata != null) return;
    if (_dependencies.acpSessions?.conversationForThread(threadId) != null ||
        _dependencies.directory?.observedThread(threadId)?.backend
            is AcpAgentBackendView) {
      _metadata = _dependencies.directory?.observeThread(threadId);
    }
  }

  @override
  ValueObservation<List<ComposerSubmission>> get submissions => _submissions;

  void _publishSubmission(ComposerSubmission submission) {
    if (!_submissionById.containsKey(submission.inputId)) return;
    _submissionById[submission.inputId] = submission;
    _submissions.publish(List.unmodifiable(_submissionById.values));
  }

  void _removeSubmission(String inputId) {
    if (_submissionById.remove(inputId) == null) return;
    _submissions.publish(List.unmodifiable(_submissionById.values));
  }

  void _updateSubmissionPhase(
    String inputId,
    ComposerSubmissionPhase phase, {
    Object? error,
  }) {
    final existing = _submissionById[inputId];
    if (existing != null) {
      _publishSubmission(existing.withPhase(phase, error: error));
    }
  }

  @override
  void markInputsPresented(Iterable<String> inputIds) {
    var changed = false;
    for (final inputId in inputIds) {
      if (!_presentedInputIds.add(inputId)) continue;
      final submission = _submissionById[inputId];
      changed = _submissionById.remove(inputId) != null || changed;
      for (final observation in _observations.where(
        (entry) =>
            entry is InputSubmissionObservation && entry.inputId == inputId,
      )) {
        if (submission?.phase == ComposerSubmissionPhase.unknownOutcome) {
          observation.cancel();
        }
      }
      final frozen = _frozenByInput.remove(inputId);
      if (frozen != null) {
        _releasePresentedInput(inputId, frozen);
      }
    }
    if (changed)
      _submissions.publish(List.unmodifiable(_submissionById.values));
  }

  void _releasePresentedInput(String inputId, FrozenComposerSubmission frozen) {
    final completion = Completer<void>();
    final task = completion.future;
    _presentationTasks[inputId] = task;
    unawaited(task.then<void>((_) {}, onError: (Object _, StackTrace __) {}));
    unawaited(
      _releaseFrozen(frozen)
          .then(completion.complete, onError: completion.completeError),
    );
  }

  Future<void> _releaseFrozen(FrozenComposerSubmission frozen) async {
    await _dependencies.attachments.completeFrozen(
      operationId: frozen.operation.id,
      accepted: false,
      clearCurrent: false,
      workspaceId: frozen.workspaceId,
      threadId: threadId,
    );
  }

  DraftStamp get stamp =>
      DraftStamp(draftId: 'composer:$threadId', revision: _revision);

  ComposerDraftBinding get binding => ComposerDraftBinding(
    read: () => state,
    write: apply,
    mounted: () => !_closed,
    draftId: stamp.draftId,
    generation: () => _generation,
  );

  void apply(ComposerThreadState next) {
    if (_closed || next == state) return;
    if (next.draft != state.draft ||
        !_sameIds(next.attachments, state.attachments)) {
      _revision += 1;
    }
    state = next;
  }

  void updateDraft(String value) => apply(state.updateDraft(value));
  void reportFailure(Object error) => apply(state.reportFailure(error));

  /// The start-draft owner has already handed off this frozen first input.
  /// Directory readiness is independent of ACP's original Ready observation.
  String freezeInitialAcpOperationId([String? operationId]) =>
      _initialAcpOperationId ??= operationId ?? newPromptInputId();

  Future<bool> submitInitialAcp({String? operationId}) {
    freezeInitialAcpOperationId(operationId);
    final pending = _initialAcpPending;
    if (pending != null) return pending;
    final completion = Completer<bool>();
    final task = completion.future.whenComplete(
      () => _initialAcpPending = null,
    );
    _initialAcpPending = task;
    unawaited(
      _submitInitialAcp().then(
        completion.complete,
        onError: completion.completeError,
      ),
    );
    return task;
  }

  Future<bool> _submitInitialAcp() async {
    final operationId = _initialAcpOperationId!;
    final initialText = state.draft;
    final initialAttachments = List<AttachmentRef>.unmodifiable(
      state.attachments,
    );
    final initialStamp = stamp;
    final initialGeneration = _generation;
    if (initialText.trim().isEmpty && initialAttachments.isEmpty) return false;
    try {
      _observeAcpMetadata();
      final metadata = _metadata;
      if (metadata == null) {
        throw StateError('Thread directory metadata is unavailable');
      }
      Future<void> waitForMetadata() async {
        if (_cancelledInputs.contains(operationId)) return;
        final ready = Completer<void>();
        _initialAcpReadyWait = ready;
        void check() {
          final value = metadata.state.value;
          if (!ready.isCompleted &&
              ((value.frame != null && !value.isLoading) ||
                  value.closed ||
                  value.error != null)) {
            ready.complete();
          }
        }

        final observation = metadata.state.watch((_) => check());
        check();
        try {
          await ready.future;
        } finally {
          observation.cancel();
          _initialAcpReadyWait = null;
        }
      }

      await waitForMetadata();
      var snapshot = metadata.state.value;
      if (!_closed &&
          !_dependencies.isClosed &&
          !_cancelledInputs.contains(operationId) &&
          snapshot.frame?.row == null &&
          !snapshot.closed &&
          snapshot.error == null) {
        // The draft may have been observed before product publication. Confirm
        // an empty cached snapshot through the existing exact-ID observation.
        await metadata.refresh();
        await waitForMetadata();
        snapshot = metadata.state.value;
      }
      if (_closed ||
          _dependencies.isClosed ||
          _cancelledInputs.contains(operationId))
        return false;
      final row = snapshot.frame?.row;
      if (snapshot.closed ||
          snapshot.error != null ||
          row?.backend is! AcpAgentBackendView) {
        throw snapshot.error ??
            StateError('Thread directory metadata is unavailable');
      }
      return await _submitAcp(
        row!,
        initialText: initialText,
        initialAttachments: initialAttachments,
        initialStamp: initialStamp,
        initialGeneration: initialGeneration,
        initialOperationId: operationId,
      );
    } catch (error) {
      if (!_closed) reportFailure(error);
      return false;
    }
  }

  Future<void> addLocalAttachments(List<String> paths) =>
      _dependencies.attachments.admitThread(
        threadId: threadId,
        binding: binding,
        workspaceId: _workspaceId,
        sources: [for (final path in paths) AttachmentSource.localFile(path)],
      );

  @override
  Future<void> addAttachmentSources(List<AttachmentSource> sources) =>
      _dependencies.attachments.admitThread(
        threadId: threadId,
        binding: binding,
        sources: sources,
        workspaceId: _workspaceId,
      );

  Future<void> addRemoteAttachment(String url) =>
      _dependencies.attachments.admitThread(
        threadId: threadId,
        binding: binding,
        workspaceId: _workspaceId,
        sources: [AttachmentSource.remoteUrl(url.trim())],
      );

  Future<void> addClipboardImage(Uint8List pngBytes) =>
      _dependencies.attachments.addThreadClipboard(
        threadId: threadId,
        binding: binding,
        workspaceId: _workspaceId,
        pngBytes: pngBytes,
      );

  Future<void> removeAttachment(String draftId) =>
      _dependencies.attachments.removeThreadDraft(
        threadId: threadId,
        binding: binding,
        workspaceId: _workspaceId,
        draftId: draftId,
      );

  /// Capture every payload field and stable identity before the first await.
  FrozenComposerSubmission _freezeForSubmit() {
    if (_closed || _dependencies.isClosed)
      throw StateError('The composer is closed');
    if (_unknownStamp == stamp)
      throw StateError('The previous submission outcome is unknown');
    if (state.draft.trim().isEmpty && state.attachments.isEmpty) {
      throw StateError('Cannot submit an empty draft');
    }
    final session = _dependencies.conversations.session(threadId).state;
    if (!session.hasSnapshot || session.workspace?.thread.id != threadId) {
      throw StateError('Thread submission target is no longer available');
    }
    if (session.directoryRow?.isChildRow ?? false) {
      throw const StudioFailure(
        code: StudioFailureCode.permissionDenied,
        message:
            'A child agent is continued and instructed by the main session',
        retryable: false,
        correlationId: 'client-child-requires-parent-scheduling',
        reason: StudioFailureReason.childThreadRequiresParentScheduling,
      );
    }
    if (session.directoryRow?.backend is! NativeAgentBackendView ||
        session.workspace!.thread.mode == null) {
      throw StateError(
        'Native root submission requires a Native backend and mode',
      );
    }
    final workspaceId =
        session.directoryRow?.workspaceId ??
        session.workspace!.thread.workspaceId;
    final recoveryIssue = recoveryIssueBlockingExecution(
      _dependencies.recovery.value.value?.values ?? const [],
      workspaceId: workspaceId,
      threadId: threadId,
    );
    if (recoveryIssue != null) throw recoveryIssue.blockedFailure();
    final storage = session.storage;
    if (storage?.blocksContinuation == true) {
      throw threadStorageContinuationFailure(storage!);
    }
    final route = session.modelRoute;
    if (route == null || !route.available)
      throw StateError('Thread model route is unavailable');
    final frozenStamp = stamp;
    final frozenText = state.draft;
    final frozenAttachmentViews = ComposerSubmission.freezeAttachments(
      state.attachments,
    );
    final operation = _dependencies.mutations.begin(
      target: 'submit:$threadId',
      draft: frozenStamp,
    );
    final input = StudioPromptInput(
      inputId: operation.id.value,
      text: frozenText,
      attachments: frozenAttachmentViews,
    );
    try {
      _dependencies.attachments.retainFrozen(
        operationId: operation.id,
        binding: binding,
        attachmentIds: input.attachmentIds,
      );
    } catch (error) {
      operation.reject(error);
      rethrow;
    }
    return FrozenComposerSubmission(
      stamp: frozenStamp,
      operation: operation,
      input: input,
      attachments: frozenAttachmentViews,
      workspaceId: workspaceId,
      mode: session.workspace!.thread.mode!,
      route: route,
    );
  }

  /// 提交一次已冻结的输入。
  Future<void> submit() {
    final initial = _initialAcpPending;
    if (initial != null) return initial.then<void>((_) {});
    final acpPending = _acpPending;
    if (acpPending != null) return acpPending;
    if (_closed || (state.draft.trim().isEmpty && state.attachments.isEmpty))
      return Future<void>.value();
    final submissionStamp = stamp;
    final active = _pendingByStamp[submissionStamp];
    if (active != null) return active;
    final completion = Completer<void>();
    late final Future<void> pending;
    pending = completion.future.whenComplete(() {
      if (identical(_pendingByStamp[submissionStamp], pending)) {
        final removed = _pendingByStamp.remove(submissionStamp);
        if (removed == null) return;
      }
    });
    // Register before begin() publishes its synchronous mutation notification.
    _pendingByStamp[submissionStamp] = pending;
    _observeAcpMetadata();
    final metadata = _metadata?.state.value;
    if (_metadata != null &&
        (metadata!.frame == null ||
            metadata.closed ||
            metadata.error != null)) {
      reportFailure(StateError('Thread directory metadata is unavailable'));
      completion.complete();
      return pending;
    }
    final row =
        metadata?.frame?.row ??
        _dependencies.directory?.observedThread(threadId);
    if (row?.backend is AcpAgentBackendView) {
      _acpPending = pending;
      unawaited(
        _submitAcp(row!)
            .then(
              (_) => completion.complete(),
              onError: completion.completeError,
            )
            .whenComplete(() {
              if (identical(_acpPending, pending)) _acpPending = null;
            }),
      );
      return pending;
    }
    if (_dependencies.directory != null && row == null) {
      reportFailure(
        StateError('Thread submission target is no longer available'),
      );
      completion.complete();
      return pending;
    }
    late final FrozenComposerSubmission frozen;
    try {
      frozen = _freezeForSubmit();
    } catch (error) {
      reportFailure(error);
      completion.complete();
      return pending;
    }
    unawaited(
      _prepareAndSubmit(frozen)
          .then(completion.complete, onError: completion.completeError),
    );
    return pending;
  }

  void _requireAcpAssociation(SessionDirectoryRow row, int generation) {
    final current = _metadata?.state.value;
    final currentRow = current?.frame?.row;
    if (_closed ||
        _dependencies.isClosed ||
        _generation != generation ||
        current?.closed == true ||
        current?.error != null ||
        currentRow == null ||
        currentRow.backend != row.backend ||
        currentRow.workspaceId != row.workspaceId ||
        currentRow.sessionId != row.sessionId ||
        currentRow.agentId != row.agentId ||
        currentRow.isChildRow) {
      throw StateError('The ACP prompt target is unavailable or unresolved');
    }
    final workspace = _dependencies.project.value.projects?.values
        .where((item) => item.id == row.workspaceId)
        .firstOrNull;
    if (workspace == null) {
      throw StateError('ACP requires an available workspace');
    }
    final recoveryIssue = recoveryIssueBlockingExecution(
      _dependencies.recovery.value.value?.values ?? const [],
      workspaceId: row.workspaceId,
      threadId: threadId,
    );
    if (recoveryIssue != null) throw recoveryIssue.blockedFailure();
  }

  void _requireAcpInput(
    DraftStamp inputStamp,
    String text,
    List<AttachmentRef> attachments,
  ) {
    final unknown = _acpUnknown;
    if (unknown == null) return;
    final owner = _dependencies.acpSessions?.conversationForThread(threadId);
    final sameInput =
        unknown.stamp == inputStamp ||
        (unknown.text == text && _sameIds(unknown.attachments, attachments));
    if (sameInput ||
        (owner?.state.target == unknown.target &&
            !owner!.canRecover &&
            !_unknownAcpCompleted)) {
      throw StateError('The previous ACP submission outcome is unknown');
    }
  }

  bool get _unknownAcpCompleted {
    final unknown = _acpUnknown;
    if (unknown == null) return false;
    final before = unknown.completionBeforeSend;
    bool completedOn(AcpConversationSession? owner) {
      if (owner?.state.target != unknown.target) return false;
      final completed = owner!.state.lastCompleted;
      if (completed == null || identical(completed, before)) return false;
      // Same-target reattachment changes the Dart owner, not run eligibility.
      // Accepted snapshots do not hydrate lastCompleted; this is a real event.
      return before == null ||
          (completed.run.instance == before.run.instance &&
              completed.run.sequence > before.run.sequence &&
              completed.completionSequence > before.completionSequence);
    }

    return completedOn(unknown.owner) ||
        completedOn(_dependencies.acpSessions?.conversationForThread(threadId));
  }

  Future<AcpConversationSession> _recoverAcp(
    SessionDirectoryRow row,
    int generation,
  ) async {
    _requireAcpAssociation(row, generation);
    final sessions = _dependencies.acpSessions!;
    final existing = sessions.conversationForThread(threadId);
    if (existing != null && !existing.canRecover) return existing;
    final reference = (row.backend as AcpAgentBackendView).reference;
    final account = _dependencies.accountSummaries?.value.account(
      AcpAccountIdentity(reference.accountId),
    );
    if (account?.acpEnabled != true || account?.acpConnectionRevision == null) {
      throw StateError('The ACP service is unavailable or disabled');
    }
    return sessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: reference.accountId,
        expectedConnectionRevision: BigInt.from(
          account!.acpConnectionRevision!,
        ),
        workspaceId: row.workspaceId,
        threadId: threadId,
        intent: AcpRecoverIntentView(
          AcpRemoteSessionId(reference.acpSessionId),
        ),
      ),
    );
  }

  Future<void> _waitForAcpReady(
    AcpConversationSession owner,
    SessionDirectoryRow row,
    int generation,
  ) async {
    final ready = Completer<void>();
    _acpReadyWait = ready;
    void check(AcpConversationState value) {
      if (ready.isCompleted) return;
      try {
        _requireAcpAssociation(row, generation);
      } catch (error) {
        ready.completeError(error);
        return;
      }
      if (value.observationEnded || owner.canRecover) {
        ready.completeError(
          value.error ??
              StateError(
                value.disconnected
                    ? 'The ACP conversation is disconnected'
                    : 'The ACP session observation is unavailable',
              ),
        );
      } else if (value.ready && !value.openPending) {
        ready.complete();
      }
    }

    final observation = owner.source.watch(check);
    final draftObservation = source.watch((_) => check(owner.state));
    final metadataObservation = _metadata!.state.watch(
      (_) => check(owner.state),
    );
    check(owner.state);
    try {
      await ready.future;
    } finally {
      observation.cancel();
      draftObservation.cancel();
      metadataObservation.cancel();
      if (identical(_acpReadyWait, ready)) _acpReadyWait = null;
    }
  }

  void _requireAcpSend(
    SessionDirectoryRow row,
    AcpConversationSession owner,
    AcpSessionTargetView target,
  ) {
    _requireAcpAssociation(row, _generation);
    final value = owner.state;
    if (row.sessionId != target.sessionId ||
        row.agentId != target.agentId ||
        row.threadId != target.threadId ||
        !identical(
          _dependencies.acpSessions?.conversationForThread(threadId),
          owner,
        ) ||
        value.target != target ||
        !value.ready ||
        value.openPending ||
        value.disconnected ||
        value.observationEnded) {
      throw StateError('The ACP prompt target is unavailable or unresolved');
    }
    if (_acpUnknown?.target == target && !_unknownAcpCompleted) {
      throw StateError('The previous ACP submission outcome is unknown');
    }
    if (value.configPending ||
        value.configError != null ||
        value.sendPending ||
        value.activeRun != null) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'Resolve ACP configuration or the current prompt first',
      );
    }
  }

  Future<bool> _submitAcp(
    SessionDirectoryRow row, {
    String? initialText,
    List<AttachmentRef>? initialAttachments,
    DraftStamp? initialStamp,
    int? initialGeneration,
    String? initialOperationId,
  }) async {
    OperationId? operationId;
    var accepted = false;
    var clear = false;
    var consumeInitialAttachments = false;
    var dispatched = false;
    AcpSessionTargetView? dispatchedTarget;
    AcpConversationSession? dispatchedOwner;
    AcpCompletedRunView? completionBeforeSend;
    final frozenStamp = initialStamp ?? stamp;
    final generation = initialGeneration ?? _generation;
    final text = initialText ?? state.draft;
    final attachments = ComposerSubmission.freezeAttachments(
      initialAttachments ?? state.attachments,
    );
    try {
      _requireAcpAssociation(row, generation);
      _requireAcpInput(frozenStamp, text, attachments);
      operationId = OperationId(initialOperationId ?? newPromptInputId());
      _acpPreparationId = operationId.value;
      _dependencies.attachments.retainFrozen(
        operationId: operationId,
        binding: binding,
        attachmentIds: attachments.map((item) => item.id),
      );
      apply(
        SubmittingComposerThreadState(
          draft: state.draft,
          attachments: state.attachments,
          submissionRevision: state.submissionRevision + 1,
          attachmentGeneration: state.attachmentGeneration,
          inputId: operationId.value,
        ),
      );
      if (_cancelledInputs.contains(operationId.value)) {
        throw StateError('Composer preparation cancelled');
      }
      _requireAcpAssociation(row, generation);
      // The initial uncommitted draft keeps its original admission. Only a
      // published member may explicitly recover on this new Send gesture.
      var owner = _dependencies.acpSessions?.conversationForThread(threadId);
      if (initialStamp == null && (owner == null || owner.canRecover)) {
        owner = await _recoverAcp(row, generation);
      }
      if (_cancelledInputs.contains(operationId.value)) {
        throw StateError('Composer preparation cancelled');
      }
      final target = owner?.state.target;
      if (owner == null || target == null) {
        throw StateError('The ACP conversation has not been opened');
      }
      if (!owner.state.ready || owner.state.openPending) {
        await _waitForAcpReady(owner, row, generation);
      }
      if (_cancelledInputs.contains(operationId.value))
        throw StateError('Composer preparation cancelled');
      _requireAcpSend(row, owner, target);
      if (_generation != generation) {
        throw StateError('The ACP draft was discarded before dispatch');
      }
      dispatched = true;
      dispatchedTarget = target;
      dispatchedOwner = owner;
      _acpDispatchOwner = owner;
      completionBeforeSend = owner.state.lastCompleted;
      await owner.submitComposer(operationId.value, text, attachments);
      accepted = true;
      clear = !_closed && stamp == frozenStamp && _generation == generation;
      consumeInitialAttachments =
          initialStamp != null && !_closed && _generation == generation;
      final sentIds = attachments.map((item) => item.id).toSet();
      if (!_closed) {
        apply(
          ComposerThreadState.idle(
            draft: clear ? '' : state.draft,
            attachments: clear
                ? const []
                : [
                    for (final attachment in state.attachments)
                      if (!consumeInitialAttachments ||
                          !sentIds.contains(attachment.id))
                        attachment,
                  ],
            submissionRevision: state.submissionRevision,
            attachmentGeneration: state.attachmentGeneration,
          ),
        );
      }
    } catch (error) {
      if (dispatched && error is! AcpBusinessFailureView) {
        _acpUnknown = (
          operationId: operationId!.value,
          target: dispatchedTarget!,
          owner: dispatchedOwner!,
          completionBeforeSend: completionBeforeSend,
          stamp: frozenStamp,
          text: text,
          attachments: attachments,
        );
      }
      if (!_closed && _generation == generation) {
        apply(
          ComposerThreadState.failure(
            error: error,
            draft: state.draft,
            attachments: state.attachments,
            submissionRevision: state.submissionRevision,
            attachmentGeneration: state.attachmentGeneration,
            inputId: operationId?.value,
          ),
        );
      }
    } finally {
      try {
        if (operationId != null) {
          await _dependencies.attachments.completeFrozen(
            operationId: operationId,
            accepted: accepted,
            clearCurrent: clear || consumeInitialAttachments,
            workspaceId: row.workspaceId,
            threadId: threadId,
          );
        }
      } finally {
        _acpPreparationId = null;
        _acpDispatchOwner = null;
      }
    }
    return accepted;
  }

  Future<void> _prepareAndSubmit(FrozenComposerSubmission frozen) async {
    InputSubmissionObservation? evidence;
    Future<SubmitPromptReceipt>? dispatch;
    Completer<void>? beforeDispatchReady;
    Object? setupFailure;
    try {
      evidence = registerSubmittedInput(
        dependencies: _dependencies,
        operation: frozen.operation,
        inputId: frozen.input.inputId,
        expectedThreadId: threadId,
      );
      _observations.removeWhere((entry) => entry.isCancelled);
      _observations.add(evidence);
      _frozenByInput[frozen.input.inputId] = frozen;
      final dispatchReady = Completer<void>();
      beforeDispatchReady = dispatchReady;
      dispatch = _dependencies.threadCommands.submitComposer(
        threadId,
        frozen.input,
        expectedModelRouteRevision: frozen.route.revision,
        beforeDispatch: () async {
          await dispatchReady.future;
          if (setupFailure != null) throw setupFailure;
          if (_closed ||
              _dependencies.isClosed ||
              _cancelledInputs.contains(frozen.input.inputId)) {
            throw StateError('Submission cancelled before backend dispatch');
          }
        },
      );
      if (!_presentedInputIds.contains(frozen.input.inputId)) {
        _submissionById[frozen.input.inputId] = ComposerSubmission(
          inputId: frozen.input.inputId,
          text: frozen.input.text,
          attachments: frozen.attachments,
          phase: ComposerSubmissionPhase.sending,
        );
      } else {
        _frozenByInput.remove(frozen.input.inputId);
        _releasePresentedInput(frozen.input.inputId, frozen);
      }
      final attachmentGeneration = state.attachmentGeneration + 1;
      _dependencies.attachments.detachFrozenDraft(frozen.operation.id);
      apply(
        ComposerThreadState.idle(
          draft: '',
          attachments: const [],
          submissionRevision: state.submissionRevision + 1,
          attachmentGeneration: attachmentGeneration,
        ),
      );
      _submissions.publish(List.unmodifiable(_submissionById.values));
      beforeDispatchReady.complete();
      await _submit(frozen, evidence, dispatch);
    } catch (error) {
      if (evidence != null && !evidence.isCancelled) evidence.cancel();
      if (dispatch != null) {
        setupFailure = error;
        if (beforeDispatchReady != null && !beforeDispatchReady.isCompleted) {
          beforeDispatchReady.complete();
        }
        try {
          await dispatch;
        } catch (_) {
          // The lane wraps a beforeDispatch failure as SubmissionNotSent.
        }
      }
      if (_frozenByInput.containsKey(frozen.input.inputId)) {
        final known = error is SubmissionNotSent ? error.error : error;
        frozen.operation.reject(known);
        await _dependencies.attachments.completeFrozen(
          operationId: frozen.operation.id,
          accepted: false,
          clearCurrent: false,
          workspaceId: frozen.workspaceId,
          threadId: threadId,
          retainForRetry: true,
        );
        _updateSubmissionPhase(
          frozen.input.inputId,
          ComposerSubmissionPhase.failed,
          error: known,
        );
        if (error is SubmissionNotSent && !_closed) {
          apply(
            ComposerThreadState.failure(
              error: known,
              draft: frozen.input.text,
              attachments: frozen.attachments,
              submissionRevision: state.submissionRevision,
              attachmentGeneration: state.attachmentGeneration,
              inputId: frozen.input.inputId,
            ),
          );
        }
        return;
      }
      evidence?.cancel();
      frozen.operation.reject(error);
      await _dependencies.attachments.completeFrozen(
        operationId: frozen.operation.id,
        accepted: false,
        clearCurrent: false,
        workspaceId: frozen.workspaceId,
        threadId: threadId,
      );
      if (!_closed) reportFailure(error);
      return;
    }
  }

  Future<void> _submit(
    FrozenComposerSubmission frozen,
    InputSubmissionObservation evidence,
    Future<SubmitPromptReceipt> dispatch,
  ) async {
    SubmitPromptReceipt? acceptedReceipt;
    try {
      final receipt = await dispatch;
      if (receipt.inputId != frozen.input.inputId ||
          receipt.threadId != threadId) {
        throw StateError('Input receipt did not match the submitted request');
      }
      acceptedReceipt = receipt;
      _updateSubmissionPhase(
        frozen.input.inputId,
        ComposerSubmissionPhase.accepted,
      );
      evidence.accept(receipt);
      await _dependencies.attachments.completeFrozen(
        operationId: frozen.operation.id,
        accepted: true,
        clearCurrent: false,
        workspaceId: frozen.workspaceId,
        threadId: threadId,
      );
      _frozenByInput.remove(frozen.input.inputId);
    } catch (error) {
      final failure = error is SubmissionNotSent ? error.error : error;
      if (acceptedReceipt != null) {
        evidence.cancel();
        frozen.operation.syncFailed(failure);
        await _dependencies.attachments.completeFrozen(
          operationId: frozen.operation.id,
          accepted: true,
          clearCurrent: false,
          workspaceId: frozen.workspaceId,
          threadId: threadId,
        );
      } else if (error is SubmissionNotSent ||
          _confirmedCancellations.contains(frozen.input.inputId) ||
          isKnownSubmissionRejection(failure)) {
        evidence.cancel();
        frozen.operation.reject(failure);
        await _dependencies.attachments.completeFrozen(
          operationId: frozen.operation.id,
          accepted: false,
          clearCurrent: false,
          workspaceId: frozen.workspaceId,
          threadId: threadId,
          retainForRetry: true,
        );
        _updateSubmissionPhase(
          frozen.input.inputId,
          ComposerSubmissionPhase.failed,
          error: failure,
        );
      } else {
        if (!_presentedInputIds.contains(frozen.input.inputId)) {
          _unknownStamp = frozen.stamp;
        } else {
          evidence.cancel();
        }
        frozen.operation.unknownOutcome(failure);
        _updateSubmissionPhase(
          frozen.input.inputId,
          ComposerSubmissionPhase.unknownOutcome,
          error: failure,
        );
      }
    }
  }

  Future<void> discard() async {
    if (_closed) return;
    _generation += 1;
    _revision += 1;
    await _dependencies.attachments.discard(
      binding: binding,
      workspaceId: _workspaceId,
      threadId: threadId,
    );
  }

  @override
  Future<void> retrySubmission(String inputId) {
    final running = _retryByInput[inputId];
    if (running != null) return running;
    final existing = _submissionById[inputId];
    final frozen = _frozenByInput[inputId];
    if (existing == null ||
        existing.phase != ComposerSubmissionPhase.failed ||
        frozen == null) {
      return Future<void>.error(
        StateError('Submission is missing or is not retryable'),
      );
    }
    if (_closed || _dependencies.isClosed) {
      return Future<void>.error(StateError('The composer is closed'));
    }
    final completion = Completer<void>();
    late final Future<void> retry;
    retry = completion.future.whenComplete(() {
      if (identical(_retryByInput[inputId], retry)) {
        final removed = _retryByInput.remove(inputId);
        if (removed == null) return;
      }
    });
    _retryByInput[inputId] = retry;
    unawaited(
      _retryFrozen(
        inputId,
        frozen,
      ).then(completion.complete, onError: completion.completeError),
    );
    return retry;
  }

  Future<void> _retryFrozen(
    String previousInputId,
    FrozenComposerSubmission previous,
  ) async {
    final operation = _dependencies.mutations.begin(
      target: 'submit:$threadId',
      draft: previous.stamp,
    );
    final input = StudioPromptInput(
      inputId: operation.id.value,
      text: previous.input.text,
      attachments: previous.input.attachments,
    );
    _dependencies.attachments.retainRetryFrozen(
      operationId: operation.id,
      draftId: previous.stamp.draftId,
      attachmentIds: input.attachmentIds,
    );
    InputSubmissionObservation? evidence;
    try {
      evidence = registerSubmittedInput(
        dependencies: _dependencies,
        operation: operation,
        inputId: input.inputId,
        expectedThreadId: threadId,
      );
      _observations.removeWhere((entry) => entry.isCancelled);
      _observations.add(evidence);
    } catch (error) {
      operation.reject(error);
      await _dependencies.attachments.completeFrozen(
        operationId: operation.id,
        accepted: false,
        clearCurrent: false,
        workspaceId: previous.workspaceId,
        threadId: threadId,
      );
      rethrow;
    }
    final replacement = FrozenComposerSubmission(
      stamp: previous.stamp,
      operation: operation,
      input: input,
      attachments: previous.attachments,
      workspaceId: previous.workspaceId,
      mode: previous.mode,
      route: previous.route,
    );
    Future<void>? previousHandoff;
    Future<void> releasePreviousOwner() =>
        previousHandoff ??= _releaseFrozen(previous);
    final dispatch = _dependencies.threadCommands.submitComposer(
      threadId,
      input,
      expectedModelRouteRevision: previous.route.revision,
      beforeDispatch: () async {
        // The retry already owns the frozen attachment IDs. Release the failed
        // operation's owner even when close sealed further dispatch.
        await releasePreviousOwner();
        if (_closed || _dependencies.isClosed) {
          throw StateError('Submission cancelled before backend dispatch');
        }
      },
    );
    _submissionById.remove(previousInputId);
    _submissionById[input.inputId] = ComposerSubmission(
      inputId: input.inputId,
      text: input.text,
      attachments: previous.attachments,
      phase: ComposerSubmissionPhase.sending,
    );
    _frozenByInput.remove(previousInputId);
    _frozenByInput[input.inputId] = replacement;
    _submissions.publish(List.unmodifiable(_submissionById.values));
    await _submit(replacement, evidence, dispatch);
    // A sealed/rejected lane may fail before invoking beforeDispatch. Still
    // complete the old-owner handoff before this retry task can satisfy close.
    await releasePreviousOwner();
  }

  @override
  Future<void> removeSubmission(String inputId) {
    final existing = _submissionById[inputId];
    if (existing == null) return Future<void>.value();
    final active = _removeTasks[inputId];
    if (active != null) return active;
    if (_closed)
      return Future<void>.error(StateError('The composer is closed'));
    if (existing.phase != ComposerSubmissionPhase.failed) {
      return Future<void>.error(
        StateError('Only failed submissions can be removed'),
      );
    }
    final completion = Completer<void>();
    final task = completion.future;
    _removeTasks[inputId] = task;
    final frozen = _frozenByInput.remove(inputId);
    _removeSubmission(inputId);
    unawaited(
      (frozen == null ? Future<void>.value() : _releaseFrozen(frozen)).then(
        completion.complete,
        onError: completion.completeError,
      ),
    );
    return task;
  }

  Future<void> close() => _closing ??= _close();

  Future<void> _close() async {
    _closed = true;
    final initialWait = _initialAcpReadyWait;
    if (initialWait != null && !initialWait.isCompleted) {
      initialWait.completeError(StateError('The composer is closed'));
    }
    final acpWait = _acpReadyWait;
    if (acpWait != null && !acpWait.isCompleted) {
      acpWait.completeError(StateError('The composer is closed'));
    }
    Object? failure;
    StackTrace? failureStack;
    Future<void> waitFor(Iterable<Future<void>> tasks) async {
      try {
        await Future.wait(tasks);
      } catch (error, stackTrace) {
        failure ??= error;
        failureStack ??= stackTrace;
      }
    }

    final initial = _initialAcpPending;
    if (initial != null) await waitFor([initial.then<void>((_) {})]);
    await waitFor(_pendingByStamp.values);
    await waitFor(_retryByInput.values);
    await waitFor(_removeTasks.values);
    await waitFor(_presentationTasks.values);
    for (final frozen in _frozenByInput.values.toList()) {
      try {
        await _releaseFrozen(frozen);
      } catch (error, stackTrace) {
        failure ??= error;
        failureStack ??= stackTrace;
      }
    }
    _frozenByInput.clear();
    for (final observation in _observations) {
      observation.cancel();
    }
    _observations.clear();
    try {
      await _metadata?.release();
    } catch (error, stackTrace) {
      failure ??= error;
      failureStack ??= stackTrace;
    }
    if (failure != null) Error.throwWithStackTrace(failure!, failureStack!);
  }

  String? get _workspaceId => _dependencies.directory != null
      ? _dependencies.directory!.observedThread(threadId)?.workspaceId
      : _dependencies.conversations
            .session(threadId)
            .state
            .workspace
            ?.thread
            .workspaceId;
}

final class FrozenComposerSubmission {
  const FrozenComposerSubmission({
    required this.stamp,
    required this.operation,
    required this.input,
    required this.attachments,
    required this.workspaceId,
    required this.mode,
    required this.route,
  });
  final DraftStamp stamp;
  final OperationHandle operation;
  final StudioPromptInput input;
  final List<AttachmentRef> attachments;
  final String workspaceId;
  final ThreadModeId mode;
  final ThreadModelRouteView route;
}

bool _sameIds(List<AttachmentRef> left, List<AttachmentRef> right) {
  if (left.length != right.length) return false;
  for (var index = 0; index < left.length; index += 1) {
    if (left[index].id != right[index].id) return false;
  }
  return true;
}
