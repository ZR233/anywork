import 'dart:async';
import 'dart:typed_data';

import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/drafts_ports.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/src/conversation/data/input_turn_facts.dart';
import 'package:anywork_client/src/drafts/data/drafts_dependencies.dart';
import 'package:anywork_client/src/drafts/data/drafts_repository_impl.dart';
import 'package:test/test.dart';

import 'support/accounts_test_runtime.dart';
import 'support/acp_business_port.dart';
import 'support/directory_feed.dart';
import 'support/session_draft_fixture.dart';

final _target = AcpSessionTargetView(
  sessionId: 'session',
  agentId: 'agent',
  threadId: 'thread',
  instance: BigInt.one,
);
const _capabilities = AcpAgentCapabilitiesView(
  image: true,
  audio: false,
  embeddedContext: true,
  loadSession: true,
  listSessions: false,
  resumeSession: false,
);
const _accepted = AcpSettledFrameView(AcpSuccessView<void>(null));
final _ready = AcpEventFrameView(
  AcpReadyEventView(
    AcpNewSessionResponseView(sessionId: const AcpRemoteSessionId('remote')),
  ),
);

AcpEventFrameView _page(List<AcpEntryChangeView> changes) =>
    AcpEventFrameView(AcpEntryPageEventView(changes));

AcpMessageEntryChangeView _message(
  int index,
  String text, {
  AcpEntryKindView kind = AcpEntryKindView.text,
}) => AcpMessageEntryChangeView(
  index: index,
  part: 0,
  kind: kind,
  chunks: [AcpContentChunkView(content: AcpTextContentView(text: text))],
);

SessionDirectoryRow _row() => SessionDirectoryRow(
  sessionId: 'session',
  agentId: 'agent',
  threadId: 'thread',
  workspaceId: 'workspace',
  title: 'ACP',
  mode: null,
  delegationMode: DelegationMode.automatic,
  delegationPreference: DelegationPreference.balanced,
  workspacePath: '/project',
  role: 'main',
  backend: const AcpAgentBackendView(
    reference: AcpSessionReferenceView(
      accountId: 'account',
      acpSessionId: 'remote',
      cwd: '/project',
    ),
  ),
  updatedAt: DateTime.utc(2026),
);

final class _NoNative
    implements ConversationRepository, InputTurnFacts, DraftSubmissionCommands {
  int calls = 0;
  @override
  dynamic noSuchMethod(Invocation invocation) {
    calls++;
    throw StateError('Unexpected Native dependency: ${invocation.memberName}');
  }
}

final class _Transport extends AccountsTestTransport
    with DirectoryFeedFixture, MemorySessionDraftFixture {
  @override
  String get nextDraftThreadId => 'thread';
  @override
  String get nextDraftSessionId => 'session';
  @override
  String get draftAgentId => 'agent';

  Completer<SessionDraftStartResult>? firstInput;

  @override
  Future<SessionDraftStartResult> startDraftAtHost(
    SavedSessionDraft draft,
    SessionDraftStartRequest request,
    void Function(ThreadPreparationProgress) onProgress,
  ) => firstInput!.future;

  int attachmentRpcCalls = 0;
  final cancelledOperationIds = <String>[];
  @override
  Future<bool> cancelComposerOperation(String operationId) async {
    cancelledOperationIds.add(operationId);
    attachmentRpcCalls++;
    return true;
  }

  @override
  Future<List<AttachmentRecordView>> listThreadAttachmentRecords(
    String threadId,
  ) async {
    attachmentRpcCalls++;
    return const [];
  }

  @override
  Future<Uint8List> readThreadAttachment(
    String threadId,
    String attachmentId,
  ) async {
    attachmentRpcCalls++;
    return Uint8List(0);
  }

  @override
  Future<String?> readAcpFileDisplay(String threadId, String displayId) async {
    attachmentRpcCalls++;
    return null;
  }
}

final class _Harness {
  _Harness({
    bool ready = true,
    bool enabled = true,
    AcpAgentCapabilitiesView? capabilities = _capabilities,
  }) {
    transport.seedThread(_row());
    directory = ThreadDirectoryStore(
      feed: transport,
      scope: transport.lifecycleScope.child('directory'),
    );
    source = ControlledAcpObservation([
      AcpAcceptedFrameView(target: _target, hasObservation: true),
      if (ready) ...[
        if (capabilities != null)
          AcpEventFrameView(AcpInitializedEventView(capabilities)),
        _ready,
        _accepted,
      ],
    ]);
    port = ControlledAcpBusinessPort()
      ..sources.add(source)
      ..run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
    sessions = AcpSessionClient(port: port);
    selection.selectProject('workspace');
    project.applyProjectDirectory(
      ProjectDirectoryState(
        values: const [
          StudioProject(id: 'workspace', name: 'Project', path: '/project'),
        ],
        revision: 1,
      ),
    );
    repository = DraftsRepositoryImpl(
      DraftsDependencies(
        mutations: MutationBoard(clientId: 'test'),
        conversations: native,
        inputFacts: native,
        settings: LatestValue(const SettingsStoreState()),
        project: project.source,
        selection: selection.source,
        recovery: () => null,
        modelAccounts: () => const [],
        threadCommands: native,
        transport: transport,
        directory: directory,
        acpSessions: sessions,
        accountSummaries: LatestValue(
          AccountsState(
            stamp: const ResourceStamp(
              resourceKey: 'accounts',
              ownerEpoch: 'owner',
              revision: 1,
            ),
            accounts: [
              for (final accountId in ['account', 'other-account'])
                AccountSummary(
                  identity: AcpAccountIdentity(accountId),
                  name: 'Agent',
                  isDefault: false,
                  acpEnabled: enabled,
                  acpConnectionRevision: 17,
                  capabilities: const AccountCapabilities(
                    setDefault: false,
                    edit: true,
                    remove: true,
                    queryUsage: false,
                    syncModels: false,
                    editModels: false,
                    acpAuth: true,
                  ),
                ),
            ],
          ),
        ),
        selectCreatedThread: (workspaceId, threadId) => selection.selectThread(
          workspaceId: workspaceId,
          threadId: threadId,
        ),
        selectionNavigationGeneration: () => selection.navigationGeneration,
      ),
    );
    addTearDown(() async {
      await repository.close();
      await sessions.dispose();
      await directory.close(
        budget: ClientCloseBudget(const Duration(seconds: 30)),
      );
      expect(
        native.calls,
        0,
        reason: 'ACP must not consume Native state or ACK',
      );
    });
  }
  final transport = _Transport();
  final native = _NoNative();
  final selection = SelectionStore();
  final project = ProjectStore();
  late final ControlledAcpBusinessPort port;
  late final ControlledAcpObservation source;
  late final AcpSessionClient sessions;
  late final ThreadDirectoryStore directory;
  late final DraftsRepositoryImpl repository;

  void push(AcpSessionFrameView frame) {
    final read = source.read;
    if (read != null && !read.isCompleted) {
      read.complete(frame);
    } else {
      source.frames.add(frame);
    }
  }

  Future<AcpConversationSession> open() async {
    final owner = await sessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.from(17),
        workspaceId: 'workspace',
        threadId: 'thread',
        intent: const AcpLoadIntentView(AcpRemoteSessionId('remote')),
      ),
    );
    await owner.source.waitFor((value) => value.ready && !value.openPending);
    return owner;
  }

  Future<ComposerDraftOwner> composer() async {
    final metadata = directory.observeThread('thread');
    await metadata.state.waitFor((value) => value.frame != null);
    final owner = repository.composer('thread');
    await metadata.release();
    return owner;
  }

  Iterable<Object> calls(String name) =>
      port.calls.where((call) => call.$1 == name).map((call) => call.$2);

  Iterable<AcpComposerRequest> get submissions =>
      calls('submitComposer').cast<AcpComposerRequest>();
}

void main() {
  const source = SessionReference(
    threadId: 'native-source',
    title: 'Synthetic source',
    workspaceId: 'other',
  );

  test(
    'ACP root accepts a references-only draft without a Native owner',
    () async {
      final h = _Harness();
      await h.open();
      final composer = await h.composer();
      composer.updateSessionReferences([source, source]);
      expect(composer.state.sessionReferences, [source]);
      await composer.submit();
      expect(h.submissions.single.text, isEmpty);
      expect(h.submissions.single.sessionReferences, [source]);
      expect(composer.state.sessionReferences, isEmpty);
    },
  );

  test('ACP preparing without active run cancels the frozen id and keeps the editable draft', () async {
    final h = _Harness(ready: false);
    await h.sessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.from(17),
        workspaceId: 'workspace',
        threadId: 'thread',
        intent: const AcpLoadIntentView(AcpRemoteSessionId('remote')),
      ),
    );
    final composer = await h.composer();
    composer.updateDraft('keep my input');
    final sending = composer.submit();
    await composer.source.waitFor((state) => state.isSubmissionPending);
    final id = composer.state.inputId;
    expect(id, isNotNull);
    expect(h.sessions.conversationForThread('thread')!.state.activeRun, isNull);
    await composer.cancelSubmission();
    await sending;
    expect(h.transport.cancelledOperationIds, isEmpty);
    expect(h.calls('prepareComposer'), isEmpty);
    expect(h.submissions, isEmpty);
    expect(composer.state.draft, 'keep my input');
    expect(composer.state.isSubmissionPending, isFalse);
  });

  test('cancelling while host prepare is pending releases its reservation without sending', () async {
    final h = _Harness();
    final owner = await h.open();
    final composer = await h.composer();
    final gate = Completer<void>();
    AcpComposerRequest? reserved;
    h.port.onPrepareComposer = (request) async {
      if (reserved != null) {
        throw AcpBusinessFailureView(
          kind: AcpBusinessFailureKindView.busy,
          message: 'Only one preparation is available',
        );
      }
      reserved = request;
      await gate.future;
    };
    h.port.onCancelComposer = (request) async {
      expect(request, same(reserved));
      reserved = null;
      return true;
    };
    composer.updateDraft('keep prepared input');
    final submitting = composer.submit();
    await h.port.enteredComposerPrepare.future;
    final original = h.calls('prepareComposer').single as AcpComposerRequest;
    expect(original.operationId, composer.state.inputId);
    final cancelling = composer.cancelSubmission();
    expect(h.calls('cancelComposer'), isEmpty);
    gate.complete();
    await cancelling;
    await submitting;
    expect(h.calls('cancelComposer'), [same(original)]);
    expect(h.submissions, isEmpty);
    expect(h.transport.cancelledOperationIds, isEmpty);
    expect(owner.state.content, isEmpty);
    expect(composer.state.draft, 'keep prepared input');
    await composer.submit();
    expect(h.submissions.single.text, 'keep prepared input');
    expect(h.submissions.single.operationId, isNot(original.operationId));
  });

  test(
    'explicit prompt uses ACP without Native route and preserves newer edits',
    () async {
      final h = _Harness();
      await h.open();
      final composer = await h.composer();
      composer.updateDraft('frozen');
      h.port.promptResult = Completer<AcpRunIdView>();
      final sending = composer.submit();
      await Future<void>.delayed(Duration.zero);
      composer.updateDraft('newer');
      expect(h.submissions, hasLength(1));
      expect(h.submissions.single.text, 'frozen');
      h.port.promptResult!.complete(h.port.run);
      await sending;
      expect(composer.state.draft, 'newer');
      expect(
        composer.submissions.value,
        isEmpty,
        reason: 'no Native Input ACK placeholder',
      );
    },
  );

  test('send recovers the failed member, freezes input before waiting and admits once', () async {
    final h = _Harness();
    final previous = await h.open();
    h.push(_page([_message(0, 'visible')]));
    h.push(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await previous.source.waitFor((state) => state.observationEnded);
    final composer = await h.composer();
    composer.updateDraft('frozen recovery input');
    final nextTarget = AcpSessionTargetView(
      sessionId: _target.sessionId,
      agentId: _target.agentId,
      threadId: _target.threadId,
      instance: BigInt.two,
    );
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(target: nextTarget, hasObservation: true),
      const AcpEventFrameView(AcpInitializedEventView(_capabilities)),
    ]);
    h.port.sources.add(replacement);
    final ownerChanged = h.sessions.conversationOwners.waitFor(
      (owners) => owners['thread'] != previous,
    );
    final sending = composer.submit();
    composer.updateDraft('later edit');
    expect(composer.submit(), same(sending));
    final owner = (await ownerChanged)['thread']!;
    expect(owner.state.target, nextTarget);
    expect(owner.state.content, same(previous.state.content));
    expect(h.calls('open'), hasLength(2));
    final request = h.calls('open').last as OpenAcpSessionRequestView;
    expect(request.threadId, 'thread');
    expect(
      request.intent,
      isA<AcpRecoverIntentView>().having(
        (value) => value.sessionId.value,
        'sessionId',
        'remote',
      ),
    );
    expect(h.source.closes, 1);
    expect(h.submissions, isEmpty);
    replacement.frames.add(_ready);
    replacement.read!.complete(replacement.frames.removeFirst());
    await owner.source.waitFor((state) => state.ready);
    expect(h.submissions, isEmpty, reason: 'Ready is not Settled');
    replacement.read!.complete(_accepted);
    await sending;
    expect(h.submissions, hasLength(1));
    final prompt = h.submissions.single;
    expect(prompt.target, nextTarget);
    expect(prompt.text, 'frozen recovery input');
    expect(composer.state.draft, 'later edit');
    expect(owner.state.content, isNot(same(previous.state.content)));
  });

  for (final removeMember in [false, true]) {
    test(
      'recovery readiness stops when ${removeMember ? 'the member is removed' : 'the draft is discarded'}',
      () async {
        final h = _Harness();
        final previous = await h.open();
        h.push(
          const AcpEventFrameView(
            AcpGapEventView(AcpObservationGapView.disconnected),
          ),
        );
        await previous.source.waitFor((state) => state.observationEnded);
        final composer = await h.composer();
        composer.updateDraft('do not send after invalidation');
        final replacement = ControlledAcpObservation([
          AcpAcceptedFrameView(target: _target, hasObservation: true),
        ]);
        h.port.sources.add(replacement);
        final changed = h.sessions.conversationOwners.waitFor(
          (owners) => owners['thread'] != previous,
        );
        final sending = composer.submit();
        await changed;
        if (removeMember) {
          h.transport.emitThread(null, 'thread', revision: 2);
        } else {
          await composer.discard();
        }
        await sending.timeout(const Duration(seconds: 5));
        expect(h.submissions, isEmpty);
        expect(composer.state.isSubmissionPending, isFalse);
      },
    );
  }

  test('same runtime reattachment replaces the visible history once and respects the actual active run', () async {
    final h = _Harness();
    final previous = await h.open();
    final oldRun = await previous.send([
      const AcpTextContentView(text: 'already running'),
    ]);
    h.push(
      _page([_message(0, 'already running', kind: AcpEntryKindView.user)]),
    );
    await previous.source.waitFor((state) => state.content.isNotEmpty);
    h.push(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.windowExceeded),
      ),
    );
    await previous.source.waitFor((state) => state.observationEnded);
    final composer = await h.composer();
    composer.updateDraft('replace the old run');
    await composer.addRemoteAttachment('https://example.test/context.bin');
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeRun: oldRun,
      ),
      const AcpEventFrameView(AcpInitializedEventView(_capabilities)),
      _page([
        _message(0, 'already running', kind: AcpEntryKindView.user),
        _message(1, 'previous response'),
      ]),
      _page([_message(2, 'recovered after the gap')]),
    ]);
    h.port.sources.add(replacement);
    final rejection = Completer<AcpComposerReceipt>();
    h.port.composerResult = rejection;
    final changed = h.sessions.conversationOwners.waitFor(
      (owners) => owners['thread'] != previous,
    );
    final restoring = composer.submit();
    final owner = (await changed)['thread']!;
    expect(owner, isNot(same(previous)));
    expect(owner.state.content, same(previous.state.content));
    await replacement.waitingForFrame.future;
    replacement.read!.complete(_ready);
    await owner.source.waitFor((state) => state.ready);
    expect(owner.state.content, same(previous.state.content));
    replacement.read!.complete(_accepted);
    await h.port.enteredComposer.future;
    expect(h.submissions.single.expectedActiveRun, oldRun);
    expect(h.submissions.single.text, 'replace the old run');
    expect(h.submissions.single.attachments.single.filename, 'context.bin');
    expect(composer.submit(), same(restoring));
    expect(h.submissions, hasLength(1));
    rejection.completeError(
      AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'Replacement slot busy',
      ),
    );
    await restoring;
    expect(owner.state.history, AcpConversationHistory.loadReplay);
    expect(owner.state.observationGap, isNull);
    final messages = owner.state.content.cast<AcpConversationMessageItem>();
    expect(
      messages.map(
        (item) => (item.chunks.single.content as AcpTextContentView).text,
      ),
      ['already running', 'previous response', 'recovered after the gap'],
    );
    expect(owner.state.pendingPermissions, isEmpty);
    expect(owner.state.activeRun, oldRun);
    expect(composer.state.draft, 'replace the old run');
    expect(composer.state.attachments.single.filename, 'context.bin');
    expect(composer.state.error, contains('busy'));

    replacement.read!.complete(
      AcpEventFrameView(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: oldRun,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
            ),
            summary: '',
            truncated: false,
          ),
        ),
      ),
    );
    await owner.source.waitFor((state) => state.activeRun == null);
    expect(h.submissions, hasLength(1), reason: 'completion never resends');
    h.port.composerResult = null;
    h.port.run = AcpRunIdView(
      instance: oldRun.instance,
      sequence: oldRun.sequence + BigInt.one,
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(2), reason: 'healthy owner is reused');
    expect(h.submissions, hasLength(2));
    expect(h.submissions.last.text, 'replace the old run');
    expect(h.submissions.last.attachments.single.filename, 'context.bin');
    expect(h.submissions.last.expectedActiveRun, isNull);
  });

  test('recovery failure retains edited draft and only a new send retries the member', () async {
    final h = _Harness();
    final previous = await h.open();
    h.push(_page([_message(0, 'visible history')]));
    h.push(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await previous.source.waitFor((state) => state.observationEnded);
    final composer = await h.composer();
    composer.updateDraft('first attempt');
    final failure = AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.notReady,
      message: 'cannot restore this member',
    );
    final failedSource = ControlledAcpObservation([
      AcpAcceptedFrameView(target: _target, hasObservation: true),
      _page([_message(0, 'partial replacement')]),
      _ready,
    ]);
    h.port.sources.add(failedSource);
    final changed = h.sessions.conversationOwners.waitFor(
      (owners) => owners['thread'] != previous,
    );
    final sending = composer.submit();
    final failed = (await changed)['thread']!;
    composer.updateDraft('send only this edit next');
    await failed.source.waitFor((state) => state.ready);
    failedSource.read!.complete(
      AcpSettledFrameView(AcpFailureView<void>(failure)),
    );
    await sending;
    expect(h.submissions, isEmpty);
    expect(composer.state.draft, 'send only this edit next');
    expect(composer.state.error, failure.toString());
    expect(failed.state.content, same(previous.state.content));
    expect(composer.state, isA<FailedComposerThreadState>());
    expect((composer.state as FailedComposerThreadState).inputId, isNotNull);
    expect(h.sessions.conversationForThread('thread'), same(failed));
    expect(h.calls('open'), hasLength(2), reason: 'no automatic retry');

    h.port.sources.add(
      ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: true),
        _ready,
        _accepted,
      ]),
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(3));
    expect(h.submissions, hasLength(1));
    expect(h.submissions.single.text, 'send only this edit next');
    expect(composer.state.draft, isEmpty);
    expect(failedSource.closes, 1);
  });

  for (final eof in [true, false]) {
    test(
      'unsettled recovery ${eof ? 'EOF' : 'pull error'} ends loading and preserves the draft and actual replay',
      () async {
        final h = _Harness();
        final previous = await h.open();
        h.push(
          const AcpEventFrameView(
            AcpGapEventView(AcpObservationGapView.encoding),
          ),
        );
        await previous.source.waitFor((state) => state.observationEnded);
        expect(previous.state.content, isEmpty);
        final draft = await h.composer();
        draft.updateDraft('keep typed input');
        final target = AcpSessionTargetView(
          sessionId: _target.sessionId,
          agentId: _target.agentId,
          threadId: _target.threadId,
          instance: _target.instance + BigInt.one,
        );
        final source = ControlledAcpObservation([
          AcpAcceptedFrameView(target: target, hasObservation: true),
          _page([_message(0, 'visible partial replay')]),
          if (eof) _ready,
        ]);
        h.port.sources.add(source);
        final sending = draft.submit();
        await source.waitingForFrame.future;
        final failure = StateError('pull terminated before settlement');
        if (eof) {
          source.read!.complete(null);
        } else {
          source.read!.completeError(failure);
        }
        await sending;
        final replaced = h.sessions.conversationForThread('thread')!;
        expect(replaced.state.openPending, isFalse);
        expect(replaced.state.ready, isFalse);
        expect(replaced.state.observationEnded, isTrue);
        expect(replaced.state.disconnected, isFalse);
        if (eof) {
          expect(
            (replaced.state.error as AcpBusinessFailureView).message,
            contains('before open settled'),
          );
        } else {
          expect(replaced.state.error, same(failure));
        }
        expect(replaced.state.contentTarget, target);
        final item =
            replaced.state.content.single as AcpConversationMessageItem;
        expect(
          (item.chunks.single.content as AcpTextContentView).text,
          'visible partial replay',
        );
        expect(draft.state.draft, 'keep typed input');
        expect(h.submissions, isEmpty);

        h.port.sources.add(
          ControlledAcpObservation([
            AcpAcceptedFrameView(target: target, hasObservation: true),
            _ready,
            _accepted,
          ]),
        );
        await draft.submit();
        expect(h.submissions, hasLength(1));
        expect(draft.state.draft, isEmpty);
      },
    );
  }

  test('Accepted without observation, Settled success and EOF releases each failed send and permits manual recovery', () async {
    final h = _Harness();
    final previous = await h.open();
    h.push(_page([_message(0, 'visible history')]));
    h.push(
      const AcpEventFrameView(AcpGapEventView(AcpObservationGapView.encoding)),
    );
    await previous.source.waitFor((state) => state.observationEnded);
    final composer = await h.composer();
    composer.updateDraft('preserved while another consumer owns observation');
    for (var attempt = 0; attempt < 2; attempt++) {
      final unavailable = ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: false),
        _accepted,
      ])..eof = true;
      h.port.sources.add(unavailable);
      await composer.submit().timeout(const Duration(seconds: 2));
      expect(composer.state.isSubmissionPending, isFalse);
      final unavailableOwner = h.sessions.conversationForThread('thread')!;
      expect(
        unavailableOwner.state.history,
        AcpConversationHistory.residentWithoutObservation,
      );
      expect(unavailableOwner.state.disconnected, isFalse);
      expect(unavailableOwner.state.content, same(previous.state.content));
      expect(composer.state.error, contains('observation is unavailable'));
      expect(
        composer.state.draft,
        'preserved while another consumer owns observation',
      );
      expect(unavailableOwner.canRecover, isTrue);
      expect(unavailable.closes, 1);
      expect(h.submissions, isEmpty);
      expect(h.calls('open'), hasLength(attempt + 2));
    }
    h.port.sources.add(
      ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: true),
        _ready,
        _accepted,
      ]),
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(4));
    expect(h.submissions, hasLength(1));
    expect(composer.state.draft, isEmpty);
  });

  test('failed admission is released and a later send can recover without an owner', () async {
    final h = _Harness(ready: false);
    h.source.readError = StateError('failed before Accepted');
    await expectLater(h.open(), throwsStateError);
    expect(h.sessions.conversationForThread('thread'), isNull);
    expect(h.source.closes, 1);
    final composer = await h.composer();
    composer.updateDraft('explicit new send');
    h.port.sources.add(
      ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: true),
        _ready,
        _accepted,
      ]),
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(2));
    expect(
      (h.calls('open').last as OpenAcpSessionRequestView).intent,
      isA<AcpRecoverIntentView>(),
    );
    expect(h.submissions, hasLength(1));
    expect(composer.state.draft, isEmpty);
  });

  test('unknown prompt preserves the original input after edits but admits distinct input', () async {
    final h = _Harness();
    await h.open();
    final composer = await h.composer();
    composer.updateDraft('first');
    h.port.commandError = const AcpCommandOutcomeUnknown(
      command: 'prompt',
      cause: 'lost',
    );
    await composer.submit();
    expect(composer.state.draft, 'first');
    composer.updateDraft('edited');
    composer.updateDraft('first');
    h.port.commandError = null;
    await composer.submit();
    expect(h.submissions, hasLength(1));
    expect(composer.state.draft, 'first');
    expect(composer.state.error, contains('outcome is unknown'));
    composer.updateDraft('edited');
    await composer.submit();
    expect(h.submissions.last.text, 'edited');
    expect(h.submissions, hasLength(2));
    expect(composer.state.draft, isEmpty);
  });

  test(
    'ACP readback settles the original input without consuming newer edits',
    () async {
      final h = _Harness();
      final owner = await h.open();
      final composer = await h.composer();
      composer.updateDraft('input A');
      h.port.commandError = const AcpCommandOutcomeUnknown(
        command: 'submitComposer',
        cause: 'lost receipt',
      );
      await composer.submit();
      expect(composer.state.error, contains('outcome unknown'));
      final original = h.submissions.single;
      final originalRun = h.port.run;
      h.port.commandError = null;

      final enteredRead = Completer<void>();
      final heldReceipt = Completer<AcpComposerReceipt>();
      h.port.onReadComposerReceipt = (_, _) {
        enteredRead.complete();
        return heldReceipt.future;
      };
      final retry = composer.submit();
      await enteredRead.future;
      composer.updateDraft('input B');
      await composer.addRemoteAttachment('https://example.test/newer.bin');
      final newerAttachment = composer.state.attachments.single;
      heldReceipt.complete(
        AcpComposerReceipt(
          operationId: original.operationId,
          targetInstance: original.target.instance,
          run: originalRun,
          submittedPresentation: const [],
        ),
      );
      await retry;
      expect(composer.state.draft, 'input B');
      expect(composer.state.attachments, [newerAttachment]);
      final reconciled =
          owner.state.content.single as AcpConversationMessageItem;
      expect(reconciled.operationId, original.operationId);
      expect(reconciled.targetInstance, original.target.instance);
      expect(reconciled.run, originalRun);
      expect(h.calls('prepareComposer'), hasLength(1));
      expect(h.submissions, [original]);

      // The confirmed receipt need not remain available in the host's window.
      h.port.onReadComposerReceipt = null;
      h.port.run = AcpRunIdView(
        instance: _target.instance,
        sequence: BigInt.two,
      );
      await composer.submit();
      final newer = h.submissions.last;
      expect(newer.text, 'input B');
      expect(newer.operationId, isNot(original.operationId));
      expect(newer.attachments.single.id, newerAttachment.id);
      expect(composer.state.attachments, isEmpty);
      expect(composer.state.draft, isEmpty);

      composer.updateDraft('input A');
      await composer.submit();
      expect(composer.state.draft, isEmpty);
      expect(composer.state.error, isNull);
      expect(h.calls('prepareComposer'), hasLength(2));
      expect(h.submissions, [original, newer]);
      expect(h.calls('readComposerReceipt'), [
        (original.target, original.operationId),
      ]);
      final originalMessages = owner.state.content
          .whereType<AcpConversationMessageItem>()
          .where((item) => item.operationId == original.operationId);
      expect(originalMessages.single.run, originalRun);
    },
  );

  test(
    'two unknown ACP prompts do not permit redispatch of the first',
    () async {
      final h = _Harness();
      final owner = await h.open();
      final composer = await h.composer();
      h.port.commandError = const AcpCommandOutcomeUnknown(
        command: 'submitComposer',
        cause: 'lost',
      );
      for (final text in ['input A', 'input B']) {
        composer.updateDraft(text);
        await composer.submit();
      }
      final originals = h.submissions.toList();
      expect(originals.map((prompt) => prompt.text), ['input A', 'input B']);
      expect(originals[0].operationId, isNot(originals[1].operationId));

      h.port.commandError = null;
      composer.updateDraft('input A');
      await composer.submit();
      expect(
        h.submissions,
        hasLength(2),
        reason: 'A must never be issued with a new operation ID',
      );
      expect(composer.state.draft, 'input A');
      expect(composer.state.error, contains('outcome is unknown'));

      final newest = AcpRunIdView(
        instance: _target.instance,
        sequence: BigInt.from(3),
      );
      h.port.run = newest;
      composer.updateDraft('different input C');
      await composer.submit();
      expect(h.submissions.map((prompt) => prompt.text), [
        'input A',
        'input B',
        'different input C',
      ]);
      expect(composer.state.draft, isEmpty);
      final originalA = originals.first;
      final originalB = originals.last;
      AcpComposerReceipt receipt(String id, BigInt instance) =>
          AcpComposerReceipt(
            operationId: id,
            targetInstance: instance,
            run: AcpRunIdView(instance: instance, sequence: BigInt.one),
            submittedPresentation: const [],
          );
      for (final unrelated in [
        receipt(originalB.operationId, originalA.target.instance),
        receipt(originalA.operationId, originalA.target.instance + BigInt.one),
      ]) {
        h.port.onReadComposerReceipt = (_, _) async => unrelated;
        composer.updateDraft('input A');
        await composer.submit();
        expect(composer.state.error, contains('outcome is unknown'));
        expect(composer.state.draft, 'input A');
        expect(h.submissions, hasLength(3));
      }
      h.port.onReadComposerReceipt = (target, id) async {
        expect((target, id), (originalA.target, originalA.operationId));
        return receipt(id, target.instance);
      };
      await composer.submit();
      expect(composer.state.draft, isEmpty);
      expect(
        owner.state.activeRun,
        newest,
        reason: 'readback is not execution admission',
      );
      expect(h.submissions, hasLength(3));

      h.port.onReadComposerReceipt = null;
      composer.updateDraft('input B');
      await composer.submit();
      expect(h.calls('readComposerReceipt').last, (
        originalB.target,
        originalB.operationId,
      ));
      expect(h.submissions, hasLength(3));
      expect(composer.state.error, contains('outcome is unknown'));
    },
  );

  test('old run completion cannot settle an unknown replacement', () async {
    final h = _Harness();
    final owner = await h.open();
    final oldRun = await owner.send([const AcpTextContentView(text: 'old')]);
    final composer = await h.composer();
    composer.updateDraft('replacement');
    h.port.commandError = const AcpCommandOutcomeUnknown(
      command: 'submitComposer',
      cause: 'lost',
    );
    await composer.submit();
    expect(h.submissions.single.expectedActiveRun, oldRun);
    h.push(
      AcpEventFrameView(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: oldRun,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.cancelled),
            ),
            summary: '',
            truncated: false,
          ),
        ),
      ),
    );
    await owner.source.waitFor((state) => state.lastCompleted?.run == oldRun);
    h.port.commandError = null;
    await composer.submit();
    expect(h.submissions, hasLength(1));
    expect(composer.state.draft, 'replacement');
    expect(composer.state.error, contains('outcome is unknown'));
    composer.updateDraft('different draft');
    await composer.submit();
    expect(h.submissions.last.text, 'different draft');
    expect(h.submissions, hasLength(2));
  });

  for (final completedBeforeReceipt in [false, true]) {
    test(
      'a new real Completed ${completedBeforeReceipt ? 'before' : 'after'} an unknown receipt admits only a different explicit input in the same instance',
      () async {
        final h = _Harness();
        final owner = await h.open();
        final previousRun = h.port.run;
        final unknownRun = AcpRunIdView(
          instance: previousRun.instance,
          sequence: BigInt.two,
        );
        AcpSessionFrameView completed(AcpRunIdView run) => AcpEventFrameView(
          AcpCompletedEventView(
            AcpCompletedRunView(
              run: run,
              completionSequence: run.sequence,
              result: const AcpSuccessView(
                AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
              ),
              summary: '',
              truncated: false,
            ),
          ),
        );
        h.push(completed(previousRun));
        await owner.source.waitFor(
          (state) => state.lastCompleted?.run == previousRun,
        );
        final composer = await h.composer();
        composer.updateDraft('sealed unknown input');
        h.port.run = unknownRun;
        final receipt = h.port.promptResult = Completer<AcpRunIdView>();
        final sending = composer.submit();
        await owner.source.waitFor((state) => state.sendPending);
        // A repeated earlier completion must not retire this new unknown send.
        h.push(completed(previousRun));
        if (completedBeforeReceipt) {
          h.push(completed(unknownRun));
          await owner.source.waitFor(
            (state) => state.lastCompleted?.run == unknownRun,
          );
        }
        receipt.completeError(
          const AcpCommandOutcomeUnknown(
            command: 'prompt',
            cause: 'lost receipt',
          ),
        );
        await sending;
        h.port.promptResult = null;
        if (!completedBeforeReceipt) {
          await composer.submit();
          expect(
            h.submissions,
            hasLength(1),
            reason: 'without the original receipt this input stays sealed',
          );
          h.push(completed(unknownRun));
          await owner.source.waitFor(
            (state) => state.lastCompleted?.run == unknownRun,
          );
        }
        composer.updateDraft('different new input');
        h.port.run = AcpRunIdView(
          instance: previousRun.instance,
          sequence: BigInt.from(3),
        );
        await composer.submit();
        expect(h.calls('open'), hasLength(1));
        expect(h.submissions, hasLength(2));
        final sent = h.submissions.last;
        expect(sent.target, _target);
        expect(sent.text, 'different new input');
        expect(composer.state.draft, isEmpty);
        composer.updateDraft('sealed unknown input');
        await composer.submit();
        expect(
          h.submissions,
          hasLength(2),
          reason: 'unknown frozen input stays sealed',
        );
        expect(composer.state.draft, 'sealed unknown input');
      },
    );
  }

  test('same-target replay completion in the observation gap admits only a different unknown-result draft', () async {
    final h = _Harness();
    final original = await h.open();
    final beforeRun = h.port.run;
    final unknownRun = AcpRunIdView(
      instance: beforeRun.instance,
      sequence: beforeRun.sequence + BigInt.one,
    );
    AcpSessionFrameView completed(AcpRunIdView run) => AcpEventFrameView(
      AcpCompletedEventView(
        AcpCompletedRunView(
          run: run,
          completionSequence: run.sequence,
          result: const AcpSuccessView(
            AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
          ),
          summary: '',
          truncated: false,
        ),
      ),
    );
    h.push(completed(beforeRun));
    await original.source.waitFor(
      (state) => state.lastCompleted?.run == beforeRun,
    );
    final composer = await h.composer();
    composer.updateDraft('sealed original input');
    h.port.run = unknownRun;
    h.port.commandError = const AcpCommandOutcomeUnknown(
      command: 'prompt',
      cause: 'lost receipt',
    );
    await composer.submit();
    h.port.commandError = null;
    h.push(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await original.source.waitFor((state) => state.observationEnded);
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeRun: unknownRun,
      ),
      completed(beforeRun),
      _ready,
      _accepted,
    ]);
    h.port.sources.add(replacement);
    composer.updateDraft('different input after reconnect');
    h.port.run = AcpRunIdView(
      instance: unknownRun.instance,
      sequence: unknownRun.sequence + BigInt.one,
    );
    await composer.submit();
    final owner = h.sessions.conversationForThread('thread')!;
    expect(owner, isNot(same(original)));
    expect(owner.state.target, _target);
    expect(
      h.submissions,
      hasLength(2),
      reason: 'a distinct explicit input may proceed after reattachment',
    );
    expect(owner.state.lastCompleted, same(original.state.lastCompleted));
    composer.updateDraft('sealed original input');
    await composer.submit();
    expect(
      h.submissions,
      hasLength(2),
      reason: 'reattachment cannot unseal the original',
    );
    expect(composer.state.error, contains('outcome is unknown'));
    replacement.read!.complete(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await owner.source.waitFor((state) => state.observationEnded);
    final latestSource = ControlledAcpObservation([
      AcpAcceptedFrameView(target: _target, hasObservation: true),
      completed(unknownRun),
      _ready,
      _accepted,
    ]);
    h.port.sources.add(latestSource);
    final latest = await h.sessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.from(17),
        workspaceId: 'workspace',
        threadId: 'thread',
        intent: const AcpRecoverIntentView(AcpRemoteSessionId('remote')),
      ),
    );
    await latest.source.waitFor((state) => state.ready && !state.openPending);
    expect(latest, isNot(same(owner)));
    expect(latest.state.target, _target);
    expect(latest.state.lastCompleted?.run, unknownRun);
    expect(h.submissions, hasLength(2), reason: 'completion never sends');
    expect(latest.state.activeRun, isNull);
    expect(latest.state.pendingPermissions, isEmpty);
    await composer.submit();
    expect(h.calls('open'), hasLength(3));
    expect(h.submissions, hasLength(2));
    expect(composer.state.draft, 'sealed original input');
    expect(composer.state.error, contains('outcome is unknown'));
    // A different Rust instance must start without the old terminal or active run.
    final nextTarget = AcpSessionTargetView(
      sessionId: _target.sessionId,
      agentId: _target.agentId,
      threadId: _target.threadId,
      instance: _target.instance + BigInt.one,
    );
    // Invalidate the latest observation while its newly admitted prompt is live.
    latestSource.read!.complete(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await latest.source.waitFor((state) => state.observationEnded);
    h.port.sources.add(
      ControlledAcpObservation([
        AcpAcceptedFrameView(target: nextTarget, hasObservation: true),
        _ready,
        _accepted,
      ]),
    );
    final nextInstance = await h.sessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.from(17),
        workspaceId: 'workspace',
        threadId: 'thread',
        intent: const AcpRecoverIntentView(AcpRemoteSessionId('remote')),
      ),
    );
    await nextInstance.source.waitFor(
      (state) => state.ready && !state.openPending,
    );
    expect(nextInstance.state.target, nextTarget);
    expect(nextInstance.state.lastCompleted, isNull);
    expect(nextInstance.state.activeRun, isNull);
    expect(nextInstance.state.pendingPermissions, isEmpty);
  });

  test('unknown input stays sealed through failed and same-instance recovery; a new instance admits only the new input', () async {
    final h = _Harness();
    final original = await h.open();
    final composer = await h.composer();
    composer.updateDraft('original unknown input');
    h.port.commandError = const AcpCommandOutcomeUnknown(
      command: 'prompt',
      cause: 'lost response',
    );
    await composer.submit();
    h.port.commandError = null;
    h.push(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await original.source.waitFor((state) => state.observationEnded);
    composer.updateDraft('different explicit input');
    final failure = AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.notReady,
      message: 'recovery failed',
    );
    h.port.sources.add(
      ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: true),
        AcpSettledFrameView(AcpFailureView<void>(failure)),
      ]),
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(2));
    expect(h.submissions, hasLength(1));
    expect(composer.state.error, failure.toString());
    expect(composer.state.draft, 'different explicit input');
    composer.updateDraft('original unknown input');
    await composer.submit();
    expect(
      h.calls('open'),
      hasLength(2),
      reason: 'failed recovery does not unseal input',
    );
    composer.updateDraft('different explicit input');

    final reattached = ControlledAcpObservation([
      AcpAcceptedFrameView(target: _target, hasObservation: true),
      _ready,
      _accepted,
    ]);
    h.port.sources.add(reattached);
    await composer.submit();
    expect(h.calls('open'), hasLength(3));
    expect(
      h.submissions,
      hasLength(2),
      reason: 'same instance can accept a different input without settling the original',
    );
    final sameInstance = h.sessions.conversationForThread('thread')!;
    expect((await sameInstance.closeMember()).localComplete, isTrue);
    composer.updateDraft('original unknown input');
    await composer.submit();
    expect(
      h.submissions,
      hasLength(2),
      reason: 'closing a member is not an original receipt',
    );
    expect(composer.state.error, contains('outcome is unknown'));
    expect(
      h.calls('open'),
      hasLength(3),
      reason: 'receipt checks must not recover or send',
    );

    reattached.read!.complete(
      const AcpEventFrameView(
        AcpGapEventView(AcpObservationGapView.disconnected),
      ),
    );
    await h.sessions
        .conversationForThread('thread')!
        .source
        .waitFor((state) => state.observationEnded);
    final nextTarget = AcpSessionTargetView(
      sessionId: _target.sessionId,
      agentId: _target.agentId,
      threadId: _target.threadId,
      instance: BigInt.two,
    );
    h.port.sources.add(
      ControlledAcpObservation([
        AcpAcceptedFrameView(target: nextTarget, hasObservation: true),
        _ready,
        _accepted,
      ]),
    );
    composer.updateDraft('distinct input in next instance');
    h.port.run = AcpRunIdView(
      instance: nextTarget.instance,
      sequence: BigInt.one,
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(4));
    final prompts = h.submissions.toList();
    expect(prompts, hasLength(3));
    expect(prompts.last.target, nextTarget);
    expect(prompts.last.text, 'distinct input in next instance');
    expect(composer.state.draft, isEmpty);
    composer.updateDraft('original unknown input');
    await composer.submit();
    expect(h.submissions, hasLength(3), reason: 'never replay unknown input');
    expect(h.calls('readComposerReceipt').last, (
      _target,
      prompts.first.operationId,
    ));
    expect(composer.state.draft, 'original unknown input');
  });

  test('synchronous close notification stops a formal ACP prompt', () async {
    final sending = _Harness();
    await sending.open();
    final composer = await sending.composer();
    composer.updateDraft('preserved');
    Future<void>? closeComposer;
    final composerWatch = composer.source.watch((value) {
      if (value.isSubmissionPending) closeComposer ??= composer.close();
    });
    await composer.submit();
    await closeComposer;
    composerWatch.cancel();
    expect(sending.submissions, isEmpty);
    expect(composer.state.draft, 'preserved');
  });
  test('metadata removal while waiting for Ready blocks the frozen target and keeps the draft', () async {
    final h = _Harness(ready: false);
    await h.sessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.one,
        workspaceId: 'workspace',
        threadId: 'thread',
        intent: const AcpLoadIntentView(AcpRemoteSessionId('remote')),
      ),
    );
    final composer = await h.composer();
    composer.updateDraft('do not redirect');
    await composer.addRemoteAttachment('https://example.test/context.bin');
    final ref = composer.state.attachments.single;
    final sending = composer.submit();
    await h.source.enteredRead.future;
    h.transport.emitThread(null, 'thread', revision: 2);
    h.push(const AcpEventFrameView(AcpInitializedEventView(_capabilities)));
    h.push(_ready);
    h.push(_accepted);
    await sending;
    expect(h.submissions, isEmpty);
    expect(composer.state.draft, 'do not redirect');
    expect(composer.state.attachments.single, ref);
  });

  for (final duringPrepare in [true, false]) {
    test(
      'known ${duringPrepare ? 'preparation failure' : 'prompt rejection'} keeps attachments and permits an explicit retry',
      () async {
        final h = _Harness();
        await h.open();
        final composer = await h.composer();
        await composer.addRemoteAttachment('https://example.test/data.bin');
        if (duringPrepare) {
          h.port.onPrepareComposer = (_) async {
            throw StateError('preparation failed');
          };
        } else {
          h.port.commandError = AcpBusinessFailureView(
            kind: AcpBusinessFailureKindView.invalidOption,
            message: 'rejected',
          );
        }
        await composer.submit();
        expect(
          composer.state.failure,
          isA<AcpBusinessFailureView>().having(
            (failure) => failure.kind,
            'kind',
            duringPrepare
                ? AcpBusinessFailureKindView.preparation
                : AcpBusinessFailureKindView.invalidOption,
          ),
        );
        final original =
            h.calls('prepareComposer').single as AcpComposerRequest;
        expect(h.submissions, hasLength(duringPrepare ? 0 : 1));
        expect(
          composer.state.attachments.single.source,
          isA<RemoteUrlAttachmentSource>(),
        );
        expect(h.transport.attachmentRpcCalls, 0);
        h.port.onPrepareComposer = null;
        h.port.commandError = null;
        await composer.submit();
        expect(h.calls('readComposerReceipt'), isEmpty);
        expect(h.calls('prepareComposer'), hasLength(2));
        expect(h.submissions, hasLength(duringPrepare ? 1 : 2));
        expect(h.submissions.last.operationId, isNot(original.operationId));
        expect(
          h.submissions.last.attachments.single.id,
          original.attachments.single.id,
        );
        expect(composer.state.attachments, isEmpty);
        expect(composer.state.error, isNull);
        expect(h.transport.attachmentRpcCalls, 0);
      },
    );
  }

  test(
    'pending and failed configuration prevent sending old configuration',
    () async {
      final h = _Harness();
      final session = await h.open();
      final composer = await h.composer();
      composer.updateDraft('preserved');
      h.port.configureResult = Completer<void>();
      final configuring = session.configure(
        const AcpConfigId('effort'),
        const AcpBooleanConfigValueView(true),
      );
      await composer.submit();
      expect(h.submissions, isEmpty);
      h.port.configureResult!.completeError(StateError('failed'));
      await expectLater(configuring, throwsStateError);
      await composer.submit();
      expect(h.submissions, isEmpty);
      expect(composer.state.draft, 'preserved');
    },
  );

  test('switching projects isolates drafts per workspace and preserves each across restarts', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    await start.open('workspace');
    final original = h.transport.storedDraftFor('workspace')!.threadId;
    start.updateDraft('workspace', 'workspace-only draft');
    await start.addAttachments('workspace', [
      AttachmentSource.bytes('proof.bin', Uint8List.fromList([1, 2, 3])),
    ]);
    final attachment = h.transport
        .storedDraftFor('workspace')!
        .attachments
        .single;

    // Switching to another workspace starts cleanly without leaking text or attachments.
    await start.open('other');
    expect(start.state.forProject('other').text, isEmpty);
    expect(
      h.repository.attachments.state.newThread('other').attachments,
      isEmpty,
    );
    start.setAcpService('other', 'other-account');
    start.updateDraft('other', 'other workspace draft');

    // Switching back restores the first workspace's own draft.
    await start.open('workspace');
    expect(start.state.forProject('workspace').text, 'workspace-only draft');
    expect(
      h.repository.attachments.state
          .newThread('workspace')
          .attachments
          .single
          .id,
      attachment.id,
    );
    start.setAcpService('workspace', 'account');

    await start.close();
    final savedWorkspace = await h.transport.openSessionDraft(
      workspaceId: 'workspace',
    );
    expect(savedWorkspace.threadId, original);
    expect(savedWorkspace.edit.project.text, 'workspace-only draft');
    expect(savedWorkspace.attachments.single.id, attachment.id);
    expect(
      await h.transport.readSessionDraftAttachment(original, attachment.id),
      [1, 2, 3],
    );
    final savedOther = await h.transport.openSessionDraft(workspaceId: 'other');
    expect(savedOther.edit.project.text, 'other workspace draft');
    expect(savedOther.attachments, isEmpty);
    expect(h.calls('open'), isEmpty);
    expect(h.transport.startRequests, isEmpty);
  });

  test('first ACP input freezes explicit choices and hands rejected input to the original thread', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    await start.open('workspace');
    start.updateSessionReferences('workspace', [source]);
    start.setAcpService('workspace', 'account');
    start.updateSessionReferences('workspace', [source, source]);
    start.setAcpConfig(
      const AcpConfigId('references'),
      const AcpBooleanConfigValueView(true),
    );
    start.setWorkspaceMode('workspace', ThreadWorkspaceMode.worktree);
    start.updateDraft('workspace', 'frozen input');
    h.transport.firstInput = Completer();
    final submitting = start.submit('workspace');
    while (h.transport.startRequests.isEmpty) {
      await Future<void>.delayed(Duration.zero);
    }
    expect(await start.submit('workspace'), isFalse);
    start.updateDraft('workspace', 'late edit');
    expect(start.state.project.text, 'frozen input');
    final request = h.transport.startRequests.single;
    final draft = h.transport.storedDraft!;
    final backend = draft.edit.backend as AcpSessionDraftBackend;
    expect(draft.edit.project.workspaceMode, ThreadWorkspaceMode.worktree);
    expect(draft.edit.project.sessionReferences, [source]);
    expect(
      backend.selections[const AcpConfigId('references')],
      const AcpBooleanConfigValueView(true),
    );
    expect(h.calls('open'), isEmpty);
    await start.cancelSubmission('workspace');
    expect(
      h.transport.cancellationRequests.single.operationId,
      request.operationId,
    );
    h.transport.firstInput!.complete(
      SessionDraftNeedsInput(
        request.threadId,
        StateError('configuration rejected'),
      ),
    );
    expect(await submitting, isTrue);
    expect(h.repository.composer(request.threadId).state.draft, 'frozen input');
    expect(h.repository.composer(request.threadId).state.sessionReferences, [
      source,
    ]);
    expect(h.submissions, isEmpty);
  });

  test('unknown first input uses its original receipt without moving newer selection', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    await start.open('workspace');
    start.setAcpService('workspace', 'account');
    start.updateDraft('workspace', 'original input');
    h.transport.firstInput = Completer();
    final sending = start.submit('workspace');
    while (h.transport.startRequests.isEmpty) {
      await Future<void>.delayed(Duration.zero);
    }
    h.transport.firstInput!.complete(
      const SessionDraftStartPending(SessionDraftStartPhase.inputDispatching),
    );
    expect(await sending, isFalse);
    expect(start.state.frozen, isTrue);
    final request = h.transport.startRequests.single;
    h.selection.selectProject('other');
    await start.open('other');
    h.transport.statuses[request.operationId] = SessionDraftAcpSubmitted(
      _target,
      AcpComposerReceipt(
        operationId: request.operationId,
        targetInstance: _target.instance,
        run: AcpRunIdView(instance: _target.instance, sequence: BigInt.one),
        submittedPresentation: const [],
      ),
    );
    expect(
      await start.retrySubmission('workspace', request.operationId),
      isTrue,
    );
    expect(h.selection.state.selectedProjectId, 'other');
    expect(h.selection.state.selectedThreadId, isNull);
    expect(h.transport.startRequests, hasLength(1));
  });
}
