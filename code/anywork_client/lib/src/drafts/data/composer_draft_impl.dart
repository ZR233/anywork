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
import '../../models/collection_equality.dart';
import '../../models/session_reference_models.dart';
import 'drafts_dependencies.dart';
import '../domain/draft_owners.dart';
import '../domain/session_draft_transport.dart';
import 'draft_attachment_operations.dart';
import 'submission_observation.dart';

/// Logical Thread draft. Route/account observers borrow it without owning it.
final class ComposerDraftImpl extends ReadModel<ComposerThreadState>
    implements ComposerDraftOwner {
  ComposerDraftImpl(this._dependencies, this.threadId)
    : super(const ComposerThreadState.idle()) {
    _observeAcpMetadata();
    _retryInputRestore = _restoreRetryInput();
  }

  final DraftsDependencies _dependencies;
  final String threadId;
  late final Future<void> _retryInputRestore;
  Future<void>? _retryInputDiscard;
  String? _retryInputOperationId;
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

  @override
  Future<void> cancelSubmission() => _cancelling ??= _cancelSubmission()
      .whenComplete(() => _cancelling = null);
  Future<void> _cancelSubmission() async {
    if (_acpPending != null) {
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
    final id = _acpPreparationId;
    if (id == null) return;
    _cancelledInputs.add(id);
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
      } finally {
        _cancelledInputs.remove(id);
        if (confirmed) {
          _acpRetryGuards.removeWhere((key, _) => key.operationId == id);
        }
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
  // The logical draft outlives physical ACP observation owners. Keep guards
  // until the matching draft is consumed, without retaining handles or leases.
  final _acpRetryGuards = <_AcpOperationKey, _AcpRetryGuard>{};
  Future<void>? _acpPending;
  Completer<void>? _acpReadyWait;
  String? _acpPreparationId;
  AcpConversationSession? _acpDispatchOwner;

  Future<void> _restoreRetryInput() async {
    final transport = _dependencies.transport;
    if (transport is! SessionDraftTransport) return;
    final drafts = transport as SessionDraftTransport;
    final original = stamp;
    try {
      final saved = await drafts.readSessionRetryInput(threadId);
      _retryInputOperationId = saved?.activeStart?.operationId;
      if (saved != null &&
          !_closed &&
          stamp == original &&
          state.draft.isEmpty &&
          state.attachments.isEmpty &&
          state.sessionReferences.isEmpty) {
        apply(
          ComposerThreadState.idle(
            draft: saved.edit.project.text,
            sessionReferences: saved.edit.project.sessionReferences,
            attachments: saved.attachmentReferences(drafts),
          ),
        );
      }
    } catch (error) {
      if (!_closed && stamp == original) reportFailure(error);
    }
  }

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
        !_sameIds(next.attachments, state.attachments) ||
        !listEquals(next.sessionReferences, state.sessionReferences)) {
      _revision += 1;
    }
    state = next;
  }

  void updateDraft(String value) {
    final cleared = value.isEmpty && state.draft.isNotEmpty;
    apply(state.updateDraft(value));
    if (cleared &&
        state.attachments.isEmpty &&
        state.sessionReferences.isEmpty) {
      unawaited(_discardRetryInput().catchError(reportFailure));
    }
  }

  @override
  void updateSessionReferences(List<SessionReference> references) {
    if (_closed || _dependencies.isClosed) return;
    final row =
        _metadata?.state.value.frame?.row ??
        _dependencies.conversations.session(threadId).state.directoryRow;
    if (references.isNotEmpty && !_member(row).canSubmit) {
      throw StateError('Only writable root sessions accept session references');
    }
    apply(state.updateSessionReferences(references));
    if (state.draft.isEmpty &&
        state.attachments.isEmpty &&
        state.sessionReferences.isEmpty) {
      unawaited(_discardRetryInput().catchError(reportFailure));
    }
  }

  void reportFailure(Object error) => apply(state.reportFailure(error));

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

  Future<void> removeAttachment(String draftId) async {
    await _dependencies.attachments.removeThreadDraft(
      threadId: threadId,
      binding: binding,
      workspaceId: _workspaceId,
      draftId: draftId,
    );
    if (state.draft.isEmpty &&
        state.attachments.isEmpty &&
        state.sessionReferences.isEmpty) {
      await _discardRetryInput();
    }
  }

  /// Capture every payload field and stable identity before the first await.
  FrozenComposerSubmission _freezeForSubmit() {
    if (_closed || _dependencies.isClosed)
      throw StateError('The composer is closed');
    if (_unknownStamp == stamp)
      throw StateError('The previous submission outcome is unknown');
    if (state.draft.trim().isEmpty &&
        state.attachments.isEmpty &&
        state.sessionReferences.isEmpty) {
      throw StateError('Cannot submit an empty draft');
    }
    final session = _dependencies.conversations.session(threadId).state;
    if (!session.hasSnapshot || session.workspace?.thread.id != threadId) {
      throw StateError('Thread submission target is no longer available');
    }
    final member = _member(session.directoryRow);
    if (member.isChild) throw AgentMemberProjection.childRequiresParent;
    // Freeze the draft before command admission so a closed root retains
    // the original, recoverable submission and its attachment identities.
    if (!member.isRoot ||
        session.directoryRow?.backend is! NativeAgentBackendView ||
        session.workspace!.thread.mode == null) {
      throw StateError(
        'Native root submission requires a Native backend and mode',
      );
    }
    final workspaceId =
        session.directoryRow?.workspaceId ??
        session.workspace!.thread.workspaceId;
    final recoveryIssue = recoveryIssueBlockingExecution(
      _dependencies.recovery()?.values ?? const [],
      workspaceId: workspaceId,
      threadId: threadId,
    );
    if (recoveryIssue != null) throw recoveryIssue.blockedFailure();
    final storage = session.storage;
    if (storage?.blocksContinuation == true) {
      throw threadStorageContinuationFailure(storage!);
    }
    final route = session.modelRoute;
    if (route == null || !route.available) {
      throw StateError(
        route?.unavailableReason ?? 'Thread model route is unavailable',
      );
    }
    final frozenStamp = stamp;
    final frozenText = state.draft;
    final frozenAttachmentViews = ComposerSubmission.freezeAttachments(
      state.attachments,
    );
    final frozenReferences = normalizeSessionReferences(
      state.sessionReferences,
    );
    final operation = _dependencies.mutations.begin(
      target: 'submit:$threadId',
      draft: frozenStamp,
    );
    final input = StudioPromptInput(
      inputId: operation.id.value,
      text: frozenText,
      sessionReferences: frozenReferences,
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
    final acpPending = _acpPending;
    if (acpPending != null) return acpPending;
    if (_closed ||
        (state.draft.trim().isEmpty &&
            state.attachments.isEmpty &&
            state.sessionReferences.isEmpty))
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
        !_member(currentRow).canSubmit) {
      throw StateError('The ACP prompt target is unavailable or unresolved');
    }
    final workspace = _dependencies.project.value.projects?.values
        .where((item) => item.id == row.workspaceId)
        .firstOrNull;
    if (workspace == null) {
      throw StateError('ACP requires an available workspace');
    }
    final recoveryIssue = recoveryIssueBlockingExecution(
      _dependencies.recovery()?.values ?? const [],
      workspaceId: row.workspaceId,
      threadId: threadId,
    );
    if (recoveryIssue != null) throw recoveryIssue.blockedFailure();
  }

  AgentMemberProjection _member(SessionDirectoryRow? row) =>
      projectThreadMember(
        threadId,
        directoryRow: row,
        agent: _dependencies.project.value.agents?.values
            .where((item) => item.threadId == threadId)
            .firstOrNull,
        isCurrent: row != null,
      );

  _AcpOperationKey? _matchingAcpInput(
    DraftStamp inputStamp,
    String text,
    List<AttachmentRef> attachments,
  ) {
    for (final entry in _acpRetryGuards.entries) {
      final input = entry.value;
      if (input.stamp == inputStamp ||
          (input.text == text &&
              listEquals(
                input.referenceIds,
                state.sessionReferences.map((item) => item.threadId).toList(),
              ) &&
              input.attachmentIds.length == attachments.length &&
              input.attachmentIds.indexed.every(
                (slot) => slot.$2 == attachments[slot.$1].id,
              ))) {
        return entry.key;
      }
    }
    return null;
  }

  Future<bool> _confirmAcpInput(_AcpOperationKey key) async {
    final guard = _acpRetryGuards[key]!;
    if (guard.accepted) return true;
    try {
      final receipt = await _dependencies.acpSessions!.readComposerReceipt(
        key.target,
        key.operationId,
      );
      // The session client verifies the receipt's operation and instance.
      // Record that fact even if an edit overtook this read.
      if (receipt != null) guard.accepted = true;
    } catch (_) {
      // An expired receipt or an unreachable original instance is not evidence
      // that a new attempt is safe. Keep its guard.
    }
    return guard.accepted;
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
    if (value.configPending || value.configError != null || value.sendPending) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'Resolve ACP configuration or the pending submission first',
      );
    }
  }

  Future<void> _submitAcp(SessionDirectoryRow row) async {
    OperationId? operationId;
    var accepted = false;
    var clear = false;
    AcpSessionTargetView? dispatchedTarget;
    final frozenStamp = stamp;
    final generation = _generation;
    final references = state.sessionReferences;
    final text = state.draft;
    final attachments = ComposerSubmission.freezeAttachments(state.attachments);
    try {
      _requireAcpAssociation(row, generation);
      final original = _matchingAcpInput(frozenStamp, text, attachments);
      if (original != null) {
        // Read the original operation only; never prepare or submit this retry.
        final confirmed = await _confirmAcpInput(original);
        if (_closed || _generation != generation || stamp != frozenStamp)
          return;
        if (!confirmed) {
          throw StateError('The previous ACP submission outcome is unknown');
        }
        operationId = OperationId(original.operationId);
        _dependencies.attachments.retainFrozen(
          operationId: operationId,
          binding: binding,
          attachmentIds: attachments.map((item) => item.id),
        );
        _acpRetryGuards.remove(original);
      } else {
        operationId = OperationId(newPromptInputId());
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
            sessionReferences: state.sessionReferences,
            submissionRevision: state.submissionRevision + 1,
            attachmentGeneration: state.attachmentGeneration,
            inputId: operationId.value,
          ),
        );
        if (_cancelledInputs.contains(operationId.value)) {
          throw StateError('Composer preparation cancelled');
        }
        _requireAcpAssociation(row, generation);
        var owner = _dependencies.acpSessions?.conversationForThread(threadId);
        if (owner == null || owner.canRecover) {
          owner = await _recoverAcp(row, generation);
        }
        if (_cancelledInputs.contains(operationId.value)) {
          throw StateError('Composer preparation cancelled');
        }
        final target = owner.state.target;
        if (target == null) {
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
        dispatchedTarget = target;
        _acpDispatchOwner = owner;
        await owner.submitComposer(
          operationId.value,
          text,
          attachments,
          sessionReferences: references,
        );
      }
      accepted = true;
      clear = !_closed && stamp == frozenStamp && _generation == generation;
      if (!_closed) {
        apply(
          ComposerThreadState.idle(
            draft: clear ? '' : state.draft,
            attachments: clear ? const [] : state.attachments,
            sessionReferences: clear ? const [] : state.sessionReferences,
            submissionRevision: state.submissionRevision,
            attachmentGeneration: state.attachmentGeneration,
          ),
        );
      }
    } catch (error) {
      final cancelled =
          (error is AcpBusinessFailureView &&
              error.kind == AcpBusinessFailureKindView.cancelled) ||
          (dispatchedTarget == null &&
              _cancelledInputs.contains(operationId?.value));
      if (dispatchedTarget != null && error is! AcpBusinessFailureView) {
        final key = (target: dispatchedTarget, operationId: operationId!.value);
        _acpRetryGuards[key] = _AcpRetryGuard(
          stamp: frozenStamp,
          text: text,
          referenceIds: List.unmodifiable(
            references.map((item) => item.threadId),
          ),
          attachmentIds: List.unmodifiable(attachments.map((item) => item.id)),
        );
      }
      if (!_closed && _generation == generation) {
        apply(
          cancelled
              ? ComposerThreadState.idle(
                  draft: state.draft,
                  attachments: state.attachments,
                  sessionReferences: state.sessionReferences,
                  submissionRevision: state.submissionRevision,
                  attachmentGeneration: state.attachmentGeneration,
                )
              : ComposerThreadState.failure(
                  error: error,
                  draft: state.draft,
                  attachments: state.attachments,
                  sessionReferences: state.sessionReferences,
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
            clearCurrent: clear,
            workspaceId: row.workspaceId,
            threadId: threadId,
          );
        }
      } finally {
        _acpPreparationId = null;
        _acpDispatchOwner = null;
      }
    }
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
          sessionReferences: frozen.input.sessionReferences,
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
              sessionReferences: frozen.input.sessionReferences,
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
    await _discardRetryInput();
    await _dependencies.attachments.discard(
      binding: binding,
      workspaceId: _workspaceId,
      threadId: threadId,
    );
  }

  Future<void> _discardRetryInput() =>
      _retryInputDiscard ??= _consumeRetryInput().whenComplete(() {
        _retryInputDiscard = null;
      });

  Future<void> _consumeRetryInput() async {
    await _retryInputRestore;
    final operation = _retryInputOperationId;
    final transport = _dependencies.transport;
    if (operation == null || transport is! SessionDraftTransport) return;
    await (transport as SessionDraftTransport).discardSessionRetryInput(
      threadId,
      operation,
    );
    if (_retryInputOperationId == operation) _retryInputOperationId = null;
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
      sessionReferences: previous.input.sessionReferences,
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
      sessionReferences: input.sessionReferences,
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

    await waitFor(_pendingByStamp.values);
    _acpRetryGuards.clear();
    await waitFor(_retryByInput.values);
    await waitFor(_removeTasks.values);
    await waitFor(_presentationTasks.values);
    await waitFor([_retryInputRestore]);
    if (_retryInputDiscard case final discard?) {
      await waitFor([discard]);
    }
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

typedef _AcpOperationKey = ({AcpSessionTargetView target, String operationId});

final class _AcpRetryGuard {
  _AcpRetryGuard({
    required this.stamp,
    required this.text,
    required this.attachmentIds,
    required this.referenceIds,
  });

  final List<String> referenceIds;
  final DraftStamp stamp;
  final String text;
  final List<String> attachmentIds;
  bool accepted = false;
}

bool _sameIds(List<AttachmentRef> left, List<AttachmentRef> right) {
  if (left.length != right.length) return false;
  for (var index = 0; index < left.length; index += 1) {
    if (left[index].id != right[index].id) return false;
  }
  return true;
}
