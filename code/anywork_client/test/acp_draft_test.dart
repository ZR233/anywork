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

AttachmentRef _attachment(String id, AttachmentModalityView modality) =>
    AttachmentRef(
      source: const AttachmentSource.localFile('/fixture/file.png'),
      id: id,
      modality: modality,
      mediaType: modality == AttachmentModalityView.image
          ? 'image/png'
          : 'application/octet-stream',
      filename: '$id.bin',
      byteSize: 3,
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

final class _Transport extends AccountsTestTransport with DirectoryFeedFixture {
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
        recovery: LatestValue(
          const CanonicalClockState<RecoveryStateSnapshot>(),
        ),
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

const _draftFlag = AcpSessionConfigOptionView(
  id: AcpConfigId('references'),
  name: 'Include references',
  kind: AcpBooleanConfigView(currentValue: false),
);

List<AcpSessionFrameView> _draftFrames(int generation, {bool hasFlag = true}) =>
    [
      AcpAcceptedFrameView(
        target: AcpSessionTargetView(
          sessionId: 'session-$generation',
          agentId: 'agent-$generation',
          threadId: generation == 1 ? 'thread' : 'thread-$generation',
          instance: BigInt.from(generation),
        ),
        hasObservation: true,
      ),
      AcpEventFrameView(AcpInitializedEventView(_capabilities)),
      AcpEventFrameView(
        AcpReadyEventView(
          AcpNewSessionResponseView(
            sessionId: AcpRemoteSessionId('remote-$generation'),
            configOptions: hasFlag ? [_draftFlag] : [],
          ),
        ),
      ),
      _accepted,
    ];

void _pushTo(ControlledAcpObservation source, AcpSessionFrameView frame) {
  final pending = source.read;
  if (pending != null && !pending.isCompleted) {
    pending.complete(frame);
  } else {
    source.frames.add(frame);
  }
}

void main() {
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

  test('first ACP submit uses the start frozen id for actual submit and cancellation', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    await start.prepareAcp('workspace');
    start.updateDraft('workspace', 'first frozen input');
    h.port.composerResult = Completer<AcpComposerReceipt>();
    final hostCancellation = Completer<bool>();
    h.port.onCancelComposer = (_) => hostCancellation.future;
    final sending = start.submit('workspace');
    await h.port.enteredComposer.future;
    final request =
        h.port.calls.where((call) => call.$1 == 'submitComposer').single.$2
            as AcpComposerRequest;
    final cancel = start.cancelSubmission('workspace');
    await h.port.enteredComposerCancel.future;
    expect(h.calls('prepareComposer'), [same(request)]);
    expect(h.calls('cancelComposer'), [same(request)]);
    h.port.composerResult!.completeError(
      const AcpCommandOutcomeUnknown(
        command: 'submitComposer',
        cause: 'lost reply during preparation cancellation',
      ),
    );
    hostCancellation.complete(true);
    expect(await sending, isFalse);
    await cancel;
    expect(h.transport.cancelledOperationIds, isEmpty);
    expect(h.sessions.conversationForThread('thread')!.state.activeRun, isNull);
    h.port.composerResult = null;
    expect(await start.submit('workspace'), isTrue);
    final retry =
        h.port.calls.where((call) => call.$1 == 'submitComposer').last.$2
            as AcpComposerRequest;
    expect(retry.operationId, isNot(request.operationId));
  });

  test('a refused cancellation keeps an admitted submission with a lost receipt sealed', () async {
    final h = _Harness();
    final owner = await h.open();
    final composer = await h.composer();
    final receipt = h.port.composerResult = Completer<AcpComposerReceipt>();
    final hostCancellation = Completer<bool>();
    h.port.onCancelComposer = (_) => hostCancellation.future;
    composer.updateDraft('accepted by host');
    final submitting = composer.submit();
    await h.port.enteredComposer.future;
    final original = h.submissions.single;
    final cancelling = composer.cancelSubmission();
    await h.port.enteredComposerCancel.future;
    const unknown = AcpCommandOutcomeUnknown(
      command: 'submitComposer',
      cause: 'lost acceptance receipt',
    );
    receipt.completeError(unknown);
    hostCancellation.complete(false);
    await cancelling;
    await submitting;
    expect(h.calls('cancelComposer'), [same(original)]);
    expect(h.transport.cancelledOperationIds, isEmpty);
    expect(owner.state.error, same(unknown));
    expect(
      (owner.state.content.single as AcpConversationMessageItem).operationId,
      original.operationId,
    );
    expect(composer.state.draft, 'accepted by host');
    h.port.composerResult = null;
    await composer.submit();
    composer.updateDraft('new draft');
    await composer.submit();
    expect(h.submissions, [same(original)]);
    expect(composer.state.draft, 'new draft');
  });

  for (final prepareFailure in [
    AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.busy,
      message: 'Composer capacity unavailable',
    ),
    const AcpCommandOutcomeUnknown(
      command: 'prepareComposer',
      cause: 'lost prepare response',
    ),
  ]) {
    test(
      'first ACP prepare failure is unsent and permits explicit retry ($prepareFailure)',
      () async {
        final h = _Harness();
        final start = h.repository.startDraft;
        start.setAcpService('workspace', 'account');
        await start.prepareAcp('workspace');
        start.updateDraft('workspace', 'retry confirmed unsent input');
        h.port.onPrepareComposer = (_) async => throw prepareFailure;
        expect(await start.submit('workspace'), isFalse);
        expect(h.calls('prepareComposer'), hasLength(1));
        expect(h.submissions, isEmpty);
        final composer = h.repository.composer('thread');
        expect(composer.state.draft, 'retry confirmed unsent input');
        final owner = h.sessions.conversationForThread('thread')!;
        expect(owner.state.content, isEmpty);
        expect(
          owner.state.error,
          isA<AcpBusinessFailureView>().having(
            (error) => error.kind,
            'kind',
            prepareFailure is AcpBusinessFailureView
                ? AcpBusinessFailureKindView.busy
                : AcpBusinessFailureKindView.preparation,
          ),
        );
        h.port.onPrepareComposer = null;
        expect(await start.submit('workspace'), isTrue);
        expect(h.calls('open'), hasLength(1));
        expect(h.submissions.single.text, 'retry confirmed unsent input');
      },
    );
  }

  test('cancelling while first ACP commit is pending never dispatches a later composer submit', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    await start.prepareAcp('workspace');
    start.updateDraft('workspace', 'cancel before prompt');
    h.port.commitDraftResult = Completer<void>();
    final sending = start.submit('workspace');
    await h.port.enteredCommit.future;
    final cancel = start.cancelSubmission('workspace');
    expect(h.transport.cancelledOperationIds, isEmpty);
    h.port.commitDraftResult!.complete();
    expect(await sending, isFalse);
    await cancel;
    expect(h.calls('prepareComposer'), isEmpty);
    expect(h.submissions, isEmpty);
    expect(h.repository.composer('thread').state.draft, 'cancel before prompt');
  });

  test(
    'selecting ACP prepares configuration without submitting empty input',
    () async {
      final h = _Harness();
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', '  \n ');
      expect(await start.submit('workspace'), isFalse);
      await start.prepareAcp('workspace');
      expect(h.calls('open'), hasLength(1));
      expect(h.calls('commitDraft'), isEmpty);
      expect(h.submissions, isEmpty);
    },
  );

  test('directory changes retire late admission before publishing the current draft', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    h.port.admission = Completer<AcpSessionObservationPort>();
    final oldAdmission = h.port.admission!;
    start.setAcpService('workspace', 'account');
    final first = start.prepareAcp('workspace');
    await h.port.enteredOpen.future;
    expect(h.calls('open'), hasLength(1));
    final replacement = ControlledAcpObservation(_draftFrames(2));
    h.port.sources
      ..clear()
      ..add(replacement);
    h.port.admission = null;
    start.updateDraft('workspace', 'keep this input');
    start.setWorkspaceMode('workspace', ThreadWorkspaceMode.worktree);
    final second = start.prepareAcp('workspace');
    oldAdmission.complete(h.source);
    await first;
    await second;
    final phase = start.state.acpPreparations['workspace'] as AcpDraftReady;
    expect(phase.threadId, 'thread-2');
    expect(h.calls('closeMember'), hasLength(1));
    expect(h.source.closes, 1);
    expect(h.calls('open'), hasLength(2));
    expect(
      (h.calls('open').last as OpenAcpSessionRequestView).intent,
      isA<AcpDraftIntentView>().having(
        (v) => v.workspaceMode,
        'mode',
        ThreadWorkspaceMode.worktree,
      ),
    );
    expect(start.state.forProject('workspace').text, 'keep this input');
    expect(h.calls('commitDraft'), isEmpty);
    expect(h.submissions, isEmpty);
  });

  for (final hasFlag in [true, false]) {
    test(
      'directory change ${hasFlag ? 'confirms configuration again' : 'requires acknowledgement of unavailable configuration'}',
      () async {
        final h = _Harness();
        h.source.frames
          ..clear()
          ..addAll(_draftFrames(1));
        final start = h.repository.startDraft;
        start.setAcpService('workspace', 'account');
        await start.prepareAcp('workspace');
        final owner = h.sessions.conversationForThread('thread')!;
        await owner.configure(
          const AcpConfigId('references'),
          const AcpBooleanConfigValueView(true),
        );
        h.push(
          AcpEventFrameView(
            AcpConfiguredEventView(
              AcpConfiguredResponseView(
                configOptions: [
                  const AcpSessionConfigOptionView(
                    id: AcpConfigId('references'),
                    name: 'Include references',
                    kind: AcpBooleanConfigView(currentValue: true),
                  ),
                ],
              ),
            ),
          ),
        );
        await owner.source.waitFor((value) => !value.configPending);
        final replacement = ControlledAcpObservation(
          _draftFrames(2, hasFlag: hasFlag),
        );
        h.port.sources.add(replacement);
        start.setWorkspaceMode('workspace', ThreadWorkspaceMode.worktree);
        final preparing = start.prepareAcp('workspace');
        if (hasFlag) {
          await replacement.waitingForFrame.future;
          final newOwner = h.sessions.conversationForThread('thread-2')!;
          await newOwner.source.waitFor((value) => value.configPending);
          expect(
            start.state.acpPreparations['workspace'],
            isA<AcpDraftPreparing>(),
          );
          _pushTo(
            replacement,
            AcpEventFrameView(
              AcpConfiguredEventView(
                AcpConfiguredResponseView(
                  configOptions: [
                    const AcpSessionConfigOptionView(
                      id: AcpConfigId('references'),
                      name: 'Include references',
                      kind: AcpBooleanConfigView(currentValue: true),
                    ),
                  ],
                ),
              ),
            ),
          );
        }
        await preparing;
        expect(h.sessions.conversationForThread('thread'), isNull);
        expect(h.calls('configure'), hasLength(hasFlag ? 2 : 1));
        if (hasFlag) {
          expect(
            start.state.acpPreparations['workspace'],
            isA<AcpDraftReady>(),
          );
          final request = h.calls('configure').last as AcpConfigureRequestView;
          expect(request.target.threadId, 'thread-2');
          expect((request.value as AcpBooleanConfigValueView).value, isTrue);
        } else {
          expect(
            start.state.acpPreparations['workspace'],
            isA<AcpDraftNeedsConfiguration>(),
          );
          start.acceptAcpConfiguration('workspace');
          expect(
            start.state.acpPreparations['workspace'],
            isA<AcpDraftReady>(),
          );
        }
        expect(h.calls('commitDraft'), isEmpty);
        expect(h.submissions, isEmpty);
      },
    );
  }

  test('a rejected draft commit retries the same prepared session', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    await start.prepareAcp('workspace');
    start.updateDraft('workspace', 'frozen first input');
    h.port.commitDraftError = AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.busy,
      message: 'not admitted',
    );
    expect(await start.submit('workspace'), isFalse);
    expect(start.state.acpPreparations['workspace'], isA<AcpDraftReady>());
    expect(h.calls('open'), hasLength(1));
    expect(h.submissions, isEmpty);
    h.port.commitDraftError = null;
    expect(await start.submit('workspace'), isTrue);
    expect(h.calls('open'), hasLength(1));
    expect(h.calls('commitDraft'), hasLength(2));
    expect(h.submissions, hasLength(1));
  });

  test(
    'an in-flight commit cannot close or clear a replacement directory draft',
    () async {
      final h = _Harness();
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      await start.prepareAcp('workspace');
      start.updateDraft('workspace', 'frozen first input');
      h.port.commitDraftResult = Completer<void>();
      final sending = start.submit('workspace');
      await h.port.enteredCommit.future;
      final replacement = ControlledAcpObservation(_draftFrames(2));
      h.port.sources.add(replacement);
      h.project.applyProjectDirectory(
        ProjectDirectoryState(
          values: const [
            StudioProject(
              id: 'workspace',
              name: 'Project',
              path: '/new-project',
            ),
          ],
          revision: 2,
        ),
      );
      await start.prepareAcp('workspace');
      expect(
        (start.state.acpPreparations['workspace'] as AcpDraftReady).threadId,
        'thread-2',
      );
      expect(h.calls('closeMember'), isEmpty);
      h.port.commitDraftResult!.complete();
      expect(await sending, isTrue);
      expect(
        (start.state.acpPreparations['workspace'] as AcpDraftReady).threadId,
        'thread-2',
      );
      expect(h.calls('open'), hasLength(2));
      expect(h.submissions, hasLength(1));
      expect(h.submissions.single.target.threadId, 'thread');
      expect(replacement.closes, 0);
    },
  );

  test(
    'unused draft cleanup remains available while Client observations dispose',
    () async {
      final h = _Harness();
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      await start.prepareAcp('workspace');
      await Future.wait([h.sessions.dispose(), h.repository.close()]);
      expect(h.calls('closeMember'), hasLength(1));
      expect(h.source.closes, 1);
      expect(h.calls('commitDraft'), isEmpty);
      expect(h.submissions, isEmpty);
    },
  );

  test(
    'explicit creation failure preserves the start input and attachments',
    () async {
      final h = _Harness(ready: false);
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', 'preserved');
      h.repository.attachments.seedNewThreadIfEmpty(
        'workspace',
        ComposerThreadState.idle(
          attachments: [_attachment('blob', AttachmentModalityView.file)],
        ),
      );
      final creating = start.submit('workspace');
      await h.source.enteredRead.future;
      h.push(
        AcpEventFrameView(
          AcpFailedEventView(
            AcpBusinessFailureView(
              kind: AcpBusinessFailureKindView.invalidOption,
              message: 'new rejected',
            ),
          ),
        ),
      );
      expect(await creating, isFalse);
      expect(start.state.forProject('workspace').text, 'preserved');
      expect(
        h.repository.attachments.state
            .newThread('workspace')
            .attachments
            .single
            .id,
        'blob',
      );
      expect(h.submissions, isEmpty);
      expect(h.transport.attachmentRpcCalls, 0);
      expect(h.selection.state.selectedThreadId, isNull);
    },
  );

  for (final unknown in [false, true]) {
    test(
      'created session survives ${unknown ? 'unknown outcome' : 'prompt rejection'} after leaving and returning to the same draft without another new',
      () async {
        final h = _Harness();
        final start = h.repository.startDraft;
        start.setAcpService('workspace', 'account');
        start.updateDraft('workspace', 'first');
        h.port.commandError = unknown
            ? const AcpCommandOutcomeUnknown(command: 'prompt', cause: 'lost')
            : AcpBusinessFailureView(
                kind: AcpBusinessFailureKindView.invalidOption,
                message: 'prompt rejected',
              );
        expect(await start.submit('workspace'), isFalse);
        final composer = await h.composer();
        expect(composer.state.draft, 'first');
        expect(composer.state.failure, isNotNull);
        expect(h.selection.state.selectedThreadId, 'thread');
        start.updateDraft('workspace', 'later draft');
        h.selection.selectProject('other');
        h.selection.selectProject('workspace');
        h.port.commandError = null;
        expect(await start.submit('workspace'), !unknown);
        expect(h.calls('open'), hasLength(1));
        expect(h.submissions, hasLength(unknown ? 1 : 2));
        expect(composer.state.draft, unknown ? 'first' : 'later draft');
        expect(
          start.state.forProject('workspace').text,
          unknown ? 'later draft' : isEmpty,
        );
        expect(h.selection.state.selectedThreadId, 'thread');
      },
    );
  }

  test('late retry of a created session cannot reclaim a newer navigation or draft edit', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    start.updateDraft('workspace', 'first');
    h.port.commandError = AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.invalidOption,
      message: 'rejected',
    );
    expect(await start.submit('workspace'), isFalse);
    h.selection.selectProject('other');
    h.selection.selectProject('workspace');
    h.port.commandError = null;
    h.port.promptResult = Completer<AcpRunIdView>();
    final retrying = start.submit('workspace');
    await Future<void>.delayed(Duration.zero);
    expect(h.submissions, hasLength(2));
    h.selection.selectProject('other');
    h.selection.selectProject('workspace');
    start.updateDraft('workspace', 'new page draft');
    h.port.promptResult!.complete(h.port.run);
    expect(await retrying, isTrue);
    expect(h.calls('open'), hasLength(1));
    expect(h.selection.state.selectedThreadId, isNull);
    expect(start.state.forProject('workspace').text, 'new page draft');
    expect(h.repository.composer('thread').state.draft, isEmpty);
  });

  for (final replacement in ['service', 'draft', 'project']) {
    test(
      'explicit $replacement replacement does not reuse the old created session',
      () async {
        final h = _Harness();
        final start = h.repository.startDraft;
        start.setAcpService('workspace', 'account');
        start.updateDraft('workspace', 'first');
        h.port.commandError = AcpBusinessFailureView(
          kind: AcpBusinessFailureKindView.invalidOption,
          message: 'rejected',
        );
        expect(await start.submit('workspace'), isFalse);
        final oldComposer = await h.composer();
        h.selection.selectProject('workspace');
        if (replacement == 'service') {
          start.setAcpService('workspace', 'other-account');
        } else if (replacement == 'draft') {
          await start.discardProject('workspace');
          start.setAcpService('workspace', 'account');
        } else {
          h.project.applyProjectDirectory(
            ProjectDirectoryState(
              values: const [
                StudioProject(
                  id: 'workspace',
                  name: 'Replacement',
                  path: '/replacement',
                ),
              ],
              revision: 2,
            ),
          );
        }
        start.updateDraft('workspace', 'replacement input');
        final accountId = replacement == 'service'
            ? 'other-account'
            : 'account';
        final path = replacement == 'project' ? '/replacement' : '/project';
        final target = AcpSessionTargetView(
          sessionId: 'replacement-session',
          agentId: 'replacement-agent',
          threadId: 'replacement-thread',
          instance: BigInt.two,
        );
        h.transport.seedThread(
          _row().copyWith(
            sessionId: target.sessionId,
            agentId: target.agentId,
            threadId: target.threadId,
            workspacePath: path,
            backend: AcpAgentBackendView(
              reference: AcpSessionReferenceView(
                accountId: accountId,
                acpSessionId: 'remote',
                cwd: path,
              ),
            ),
          ),
        );
        h.port.sources.add(
          ControlledAcpObservation([
            AcpAcceptedFrameView(target: target, hasObservation: true),
            const AcpEventFrameView(AcpInitializedEventView(_capabilities)),
            _ready,
            _accepted,
          ]),
        );
        h.port.commandError = null;
        expect(await start.submit('workspace'), isTrue);
        expect(h.calls('open'), hasLength(2));
        expect(
          (h.calls('open').last as OpenAcpSessionRequestView).accountId,
          accountId,
        );
        expect(h.submissions, hasLength(2));
        final prompt = h.submissions.last;
        expect(prompt.target, target);
        expect(prompt.text, 'replacement input');
        expect(oldComposer.state.draft, 'first');
        expect(h.selection.state.selectedThreadId, target.threadId);
      },
    );
  }

  test('first submission refreshes the unpublished draft metadata snapshot after commit', () async {
    final h = _Harness();
    h.transport.directoryThreads['thread'] = null;
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    await start.prepareAcp('workspace');
    final composer = await h.composer();
    expect(h.directory.observedThread('thread'), isNull);
    h.transport.seedThread(_row());
    start.updateDraft('workspace', 'first input after draft preparation');
    expect(await start.submit('workspace'), isTrue);
    expect(h.transport.openedMetadataThreadIds, ['thread', 'thread']);
    expect(h.calls('commitDraft'), hasLength(1));
    expect(h.submissions, hasLength(1));
    expect(composer.state.draft, isEmpty);
  });

  test('directory wait cannot replace the frozen first input or admit a second submit', () async {
    final h = _Harness();
    final metadataGate = Completer<void>();
    h.transport.metadataOpenGates['thread'] = metadataGate;
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    start.updateDraft('workspace', 'first');
    h.repository.attachments.seedNewThreadIfEmpty(
      'workspace',
      ComposerThreadState.idle(
        attachments: [
          _attachment('first-attachment', AttachmentModalityView.file),
        ],
      ),
    );
    final creating = start.submit('workspace');
    await h.transport.metadataOpenStarted('thread');
    final composer = h.repository.composer('thread');
    await composer.source.waitFor((value) => value.draft == 'first');
    await Future<void>.delayed(Duration.zero);
    composer.updateDraft('later conversation edit');
    final repeated = composer.submit();
    expect(h.submissions, isEmpty);
    metadataGate.complete();
    expect(await creating, isTrue);
    await repeated;
    expect(h.calls('open'), hasLength(1));
    expect(h.submissions, hasLength(1));
    expect(h.submissions.single.text, 'first');
    expect(composer.state.draft, 'later conversation edit');
    expect(composer.state.attachments, isEmpty);
    expect(h.transport.attachmentRpcCalls, 0);
  });

  test(
    'frozen attachment survives removal while waiting for ACP Ready',
    () async {
      final h = _Harness(ready: false);
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      h.repository.attachments.seedNewThreadIfEmpty(
        'workspace',
        ComposerThreadState.idle(
          attachments: [_attachment('frozen', AttachmentModalityView.file)],
        ),
      );
      final creating = start.submit('workspace');
      await h.source.enteredRead.future;
      await h.repository.attachments.removeNewThreadDraft(
        'workspace',
        'frozen',
      );
      expect(h.transport.attachmentRpcCalls, 0);
      h.push(const AcpEventFrameView(AcpInitializedEventView(_capabilities)));
      h.push(_ready);
      h.push(_accepted);
      expect(await creating, isTrue);
      expect(h.submissions, hasLength(1));
      expect(h.transport.attachmentRpcCalls, 0);
      expect(h.transport.attachmentRpcCalls, 0);
      expect(h.calls('commitDraft').single, (
        target: _target,
        firstPromptText: '',
      ));
    },
  );

  test('discarding an uncommitted start draft prevents its frozen input from being sent', () async {
    final h = _Harness(ready: false);
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    start.updateDraft('workspace', 'first');
    final creating = start.submit('workspace');
    await h.source.enteredRead.future;
    await start.discardProject('workspace');
    start.updateDraft('workspace', 'replacement');
    h.push(_ready);
    h.push(_accepted);
    expect(await creating, isFalse);
    expect(start.state.forProject('workspace').text, 'replacement');
    expect(h.selection.state.selectedThreadId, isNull);
    expect(h.submissions, isEmpty);
    expect(h.calls('closeMember'), hasLength(1));
  });

  test('first prompt rejection preserves later typing until explicit retry succeeds in the same session', () async {
    final h = _Harness();
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    start.updateDraft('workspace', 'first');
    h.port.promptResult = Completer<AcpRunIdView>();
    final creating = start.submit('workspace');
    await h.source.enteredRead.future;
    await Future<void>.delayed(Duration.zero);
    expect(h.submissions, hasLength(1));
    start.updateDraft('workspace', 'next input');
    h.port.promptResult!.completeError(
      AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.invalidOption,
        message: 'prompt rejected',
      ),
    );
    expect(await creating, isFalse);
    final composer = await h.composer();
    expect(composer.state.draft, 'first');
    expect(start.state.forProject('workspace').text, 'next input');
    h.port.promptResult = null;
    await composer.submit();
    await start.source.waitFor(
      (value) => value.forProject('workspace').text.isEmpty,
    );
    expect(h.calls('open'), hasLength(1));
    expect(h.submissions, hasLength(2));
    expect(composer.state.draft, 'next input');
    expect(start.state.forProject('workspace').text, isEmpty);
  });

  test('creation waits for Ready and settled, sends frozen input once and retains later edits', () async {
    final h = _Harness(ready: false);
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    const firstPromptText = '  first\n input\t ';
    start.updateDraft('workspace', firstPromptText);
    h.port.commitDraftResult = Completer<void>();
    h.port.promptResult = Completer<AcpRunIdView>();
    h.repository.attachments.seedNewThreadIfEmpty(
      'workspace',
      ComposerThreadState.idle(
        attachments: [_attachment('old', AttachmentModalityView.file)],
      ),
    );
    final created = start.submit('workspace');
    expect(await start.submit('workspace'), isFalse);
    await h.source.enteredRead.future;
    await Future<void>.delayed(Duration.zero);
    start.updateDraft('workspace', 'edited while opening');
    start.setAcpService('workspace', null);
    expect(start.state.forProject('workspace').acpAccountId, 'account');
    var finished = false;
    unawaited(created.then((_) => finished = true));
    h.push(const AcpEventFrameView(AcpInitializedEventView(_capabilities)));
    h.push(_ready);
    await Future<void>.delayed(Duration.zero);
    expect(finished, isFalse);
    expect(h.calls('commitDraft'), isEmpty);
    expect(h.submissions, isEmpty);
    h.push(_accepted);
    await h.port.enteredCommit.future;
    expect(h.calls('commitDraft').single, (
      target: _target,
      firstPromptText: firstPromptText,
    ));
    expect(h.submissions, isEmpty);
    expect(h.transport.attachmentRpcCalls, 0);
    expect(h.selection.state.selectedThreadId, isNull);
    h.port.commitDraftResult!.complete();
    await h.port.enteredComposer.future;
    await Future<void>.delayed(Duration.zero);
    start.updateDraft('workspace', 'edited while sending');
    expect(await start.submit('workspace'), isFalse);
    h.port.promptResult!.complete(h.port.run);
    expect(await created, isTrue);
    final composer = h.repository.composer('thread');
    expect(composer.state.draft, 'edited while sending');
    expect(composer.state.attachments, isEmpty);
    expect(h.selection.state.selectedThreadId, 'thread');
    expect(h.calls('open'), hasLength(1));
    expect(
      (h.calls('open').single as OpenAcpSessionRequestView)
          .expectedConnectionRevision,
      BigInt.from(17),
    );
    final request = h.submissions.single;
    expect(request.text, firstPromptText);
    expect(request.attachments.single.id, 'old');
    expect(h.transport.attachmentRpcCalls, 0);
    expect(start.state.forProject('workspace').text, isEmpty);
    await composer.discard();
    expect(
      h.transport.attachmentRpcCalls,
      0,
      reason: 'borrowed sources are never deleted',
    );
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
    await previous.send([const AcpTextContentView(text: 'already running')]);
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
    composer.updateDraft('wait for the old run');
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeRun: h.port.run,
      ),
      const AcpEventFrameView(AcpInitializedEventView(_capabilities)),
      _page([
        _message(0, 'already running', kind: AcpEntryKindView.user),
        _message(1, 'previous response'),
      ]),
      _page([_message(2, 'recovered after the gap')]),
    ]);
    h.port.sources.add(replacement);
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
    expect(owner.state.activeRun, h.port.run);
    expect(h.port.calls.map((call) => call.$1), ['open', 'prompt', 'open']);
    expect(h.submissions, isEmpty, reason: 'old prompt is still active');
    expect(composer.state.draft, 'wait for the old run');
    expect(composer.state.error, contains('busy'));

    replacement.read!.complete(
      AcpEventFrameView(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: h.port.run,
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
    expect(h.submissions, isEmpty, reason: 'completion never resends');
    composer.updateDraft('new explicit send');
    await composer.submit();
    expect(h.calls('open'), hasLength(2), reason: 'healthy owner is reused');
    expect(h.submissions.single.text, 'new explicit send');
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

  test(
    'same-value navigation intent cannot be replaced by late ACP creation',
    () async {
      final h = _Harness(ready: false);
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', 'preserved in created composer');
      final creating = start.submit('workspace');
      await h.source.enteredRead.future;
      await Future<void>.delayed(Duration.zero);
      h.selection.beginNewThread();
      start.updateDraft('workspace', 'new page draft');
      h.push(_ready);
      h.push(_accepted);
      expect(await creating, isTrue);
      expect(h.selection.state.selectedThreadId, isNull);
      expect(start.state.forProject('workspace').text, 'new page draft');
      expect(h.repository.composer('thread').state.draft, isEmpty);
      expect(h.submissions.single.text, 'preserved in created composer');
    },
  );

  test(
    'unknown prompt preserves draft and blocks resend even after edits',
    () async {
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
      h.port.commandError = null;
      await composer.submit();
      expect(h.submissions, hasLength(1));
      expect(composer.state.draft, 'edited');
    },
  );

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
        composer.updateDraft('different new input');
        if (!completedBeforeReceipt) {
          await composer.submit();
          expect(
            h.submissions,
            hasLength(1),
            reason: 'no new completion evidence in the original instance',
          );
          h.push(completed(unknownRun));
          await owner.source.waitFor(
            (state) => state.lastCompleted?.run == unknownRun,
          );
        }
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
    composer.updateDraft('new input after real completion');
    await composer.submit();
    final owner = h.sessions.conversationForThread('thread')!;
    expect(owner, isNot(same(original)));
    expect(owner.state.target, _target);
    expect(
      h.submissions,
      hasLength(1),
      reason: 'reattachment alone is not completion',
    );
    expect(owner.state.lastCompleted, same(original.state.lastCompleted));
    await composer.submit();
    expect(
      h.submissions,
      hasLength(1),
      reason: 'old completion cannot unlock input',
    );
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
    expect(h.submissions, hasLength(1), reason: 'completion never sends');
    expect(latest.state.activeRun, isNull);
    expect(latest.state.pendingPermissions, isEmpty);
    h.port.run = AcpRunIdView(
      instance: unknownRun.instance,
      sequence: unknownRun.sequence + BigInt.one,
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(3));
    expect(h.submissions, hasLength(2));
    expect(h.submissions.last.text, 'new input after real completion');
    expect(composer.state.draft, isEmpty);
    composer.updateDraft('sealed original input');
    await composer.submit();
    expect(h.submissions, hasLength(2));
    expect(composer.state.draft, 'sealed original input');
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
      hasLength(1),
      reason: 'same runtime cannot retire an unknown prompt outcome',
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
    await composer.submit();
    expect(h.calls('open'), hasLength(4));
    final prompts = h.submissions.toList();
    expect(prompts, hasLength(2));
    expect(prompts.last.target, nextTarget);
    expect(prompts.last.text, 'different explicit input');
    expect(composer.state.draft, isEmpty);
    composer.updateDraft('original unknown input');
    await composer.submit();
    expect(h.submissions, hasLength(2), reason: 'never replay unknown input');
    expect(composer.state.draft, 'original unknown input');
  });

  test(
    'unknown creation cannot issue another new session after edits',
    () async {
      final h = _Harness(ready: false);
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', 'preserved');
      h.source.readError = const AcpCommandOutcomeUnknown(
        command: 'new',
        cause: 'lost',
      );
      expect(await start.submit('workspace'), isFalse);
      start.updateDraft('workspace', 'newer');
      h.source.readError = null;
      expect(await start.submit('workspace'), isFalse);
      expect(h.calls('open'), hasLength(1));
      expect(start.state.forProject('workspace').text, 'newer');
    },
  );

  test(
    'synchronous close notification prevents ACP creation and prompt dispatch',
    () async {
      final creating = _Harness();
      final start = creating.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', 'preserved');
      Future<void>? closeStart;
      final startWatch = start.source.watch((value) {
        if (value.submitting) closeStart ??= start.close();
      });
      expect(await start.submit('workspace'), isFalse);
      await closeStart;
      startWatch.cancel();
      expect(creating.calls('open'), isEmpty);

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
    },
  );

  test('closing start drafts releases readiness waits and their unused business resources', () async {
    final h = _Harness(ready: false);
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    start.updateDraft('workspace', 'first');
    final creating = start.submit('workspace');
    await h.source.enteredRead.future;
    await Future<void>.delayed(Duration.zero);
    h.project.applyProjectDirectory(
      ProjectDirectoryState(
        values: const [
          StudioProject(id: 'workspace', name: 'Project', path: '/project'),
          StudioProject(id: 'other', name: 'Other', path: '/other'),
        ],
        revision: 2,
      ),
    );
    h.selection.selectProject('other');
    final otherSource = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: AcpSessionTargetView(
          sessionId: 'other-session',
          agentId: 'other-agent',
          threadId: 'other-thread',
          instance: BigInt.two,
        ),
        hasObservation: true,
      ),
    ]);
    h.port.sources.add(otherSource);
    start.setAcpService('other', 'account');
    start.updateDraft('other', 'second');
    final otherCreating = start.submit('other');
    await otherSource.enteredRead.future;
    await Future<void>.delayed(Duration.zero);
    await start.close().timeout(const Duration(seconds: 5));
    expect(await creating, isFalse);
    expect(await otherCreating, isFalse);
    expect(h.calls('open'), hasLength(2));
    expect(h.calls('closeMember'), hasLength(2));
    expect(h.source.closes, 1);
    expect(otherSource.closes, 1);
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

  test(
    'known prompt rejection keeps attachments and permits an explicit retry',
    () async {
      final h = _Harness();
      await h.open();
      final composer = await h.composer();
      await composer.addRemoteAttachment('https://example.test/data.bin');
      h.port.commandError = AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.invalidOption,
        message: 'rejected',
      );
      await composer.submit();
      expect(
        composer.state.attachments.single.source,
        isA<RemoteUrlAttachmentSource>(),
      );
      expect(h.transport.attachmentRpcCalls, 0);
      h.port.commandError = null;
      await composer.submit();
      expect(h.submissions, hasLength(2));
      expect(composer.state.attachments, isEmpty);
      expect(h.transport.attachmentRpcCalls, 0);
    },
  );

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

  test(
    'ACP preparation carries worktree intent without creating a Native session',
    () async {
      final h = _Harness();
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.setWorkspaceMode('workspace', ThreadWorkspaceMode.worktree);
      start.updateDraft('workspace', 'first');
      expect(await start.submit('workspace'), isTrue);
      expect(h.calls('open'), hasLength(1));
      expect(h.submissions, hasLength(1));
      expect(h.native.calls, 0);
    },
  );

  test(
    'disabled ACP service is rejected before open and preserves draft',
    () async {
      final h = _Harness(enabled: false);
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', 'preserved');
      expect(await start.submit('workspace'), isFalse);
      expect(h.calls('open'), isEmpty);
      expect(start.state.forProject('workspace').text, 'preserved');
    },
  );

  test(
    'SSH creation sends the first prompt through ACP without Native state',
    () async {
      final h = _Harness();
      final start = h.repository.startDraft;
      start.setAcpService('workspace', 'account');
      start.updateDraft('workspace', 'remote draft');
      h.project.applyProjectDirectory(
        ProjectDirectoryState(
          values: const [
            StudioProject(
              id: 'workspace',
              name: 'Remote',
              path: '/project',
              sshAlias: 'ssh',
            ),
          ],
          revision: 2,
        ),
      );
      expect(await start.submit('workspace'), isTrue);
      expect(h.calls('open'), hasLength(1));
      expect(
        (h.calls('open').single as OpenAcpSessionRequestView).workspaceId,
        'workspace',
      );
      final composer = await h.composer();
      expect(composer.state.draft, isEmpty);
      expect(await start.submit('workspace'), isFalse);
      expect(h.submissions, hasLength(1));
      expect(h.submissions.single.text, 'remote draft');
      expect(h.native.calls, 0);
    },
  );
}
