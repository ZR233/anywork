import 'dart:async';
import 'dart:convert';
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

AcpEventFrameView _page(List<AcpSessionUpdateView> updates) =>
    AcpEventFrameView(
      AcpContentPageEventView(
        updates.map(
          (update) => AcpSessionNotificationView(
            sessionId: const AcpRemoteSessionId('remote'),
            update: update,
          ),
        ),
      ),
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

AttachmentDraftView _attachment(String id, AttachmentModalityView modality) =>
    AttachmentDraftView(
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
  final removed = <String>[];
  final reads = <String>[];
  Completer<Uint8List>? bytesGate;
  final readEntered = Completer<void>();
  List<AttachmentDraftView> admissionResult = [];
  int admissions = 0;
  bool removeSucceeds = true;
  @override
  Future<List<AttachmentDraftView>> admitAttachmentDrafts(
    AttachmentAdmissionContext context,
    List<AttachmentDraftSource> sources,
  ) async {
    admissions++;
    expect(context, isA<ExistingThreadAttachmentAdmissionContext>());
    return admissionResult;
  }

  @override
  Future<Uint8List> readAttachmentDraft(String draftId) async {
    reads.add(draftId);
    if (!readEntered.isCompleted) readEntered.complete();
    return bytesGate == null
        ? Uint8List.fromList([1, 2, 3])
        : await bytesGate!.future;
  }

  @override
  Future<bool> removeAttachmentDraft(String draftId) async {
    removed.add(draftId);
    return removeSucceeds;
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
      expect(h.calls('prompt'), isEmpty);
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
    expect(h.calls('prompt'), isEmpty);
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
        expect(h.calls('prompt'), isEmpty);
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
    expect(h.calls('prompt'), isEmpty);
    h.port.commitDraftError = null;
    expect(await start.submit('workspace'), isTrue);
    expect(h.calls('open'), hasLength(1));
    expect(h.calls('commitDraft'), hasLength(2));
    expect(h.calls('prompt'), hasLength(1));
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
      expect(h.calls('prompt'), hasLength(1));
      expect(
        (h.calls('prompt').single as AcpPromptRequestView).target.threadId,
        'thread',
      );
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
      expect(h.calls('prompt'), isEmpty);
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
      expect(h.calls('prompt'), isEmpty);
      expect(h.transport.removed, isEmpty);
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
        expect(h.calls('prompt'), hasLength(unknown ? 1 : 2));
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
    expect(h.calls('prompt'), hasLength(2));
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
        expect(h.calls('prompt'), hasLength(2));
        final prompt = h.calls('prompt').last as AcpPromptRequestView;
        expect(prompt.target, target);
        expect(
          (prompt.content.single as AcpTextContentView).text,
          'replacement input',
        );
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
    expect(h.calls('prompt'), hasLength(1));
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
    expect(h.calls('prompt'), isEmpty);
    metadataGate.complete();
    expect(await creating, isTrue);
    await repeated;
    expect(h.calls('open'), hasLength(1));
    expect(h.calls('prompt'), hasLength(1));
    expect(
      (h.calls('prompt').single as AcpPromptRequestView).content.first,
      isA<AcpTextContentView>().having((value) => value.text, 'text', 'first'),
    );
    expect(composer.state.draft, 'later conversation edit');
    expect(composer.state.attachments, isEmpty);
    expect(h.transport.removed, ['first-attachment']);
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
      expect(h.transport.removed, isEmpty);
      h.push(const AcpEventFrameView(AcpInitializedEventView(_capabilities)));
      h.push(_ready);
      h.push(_accepted);
      expect(await creating, isTrue);
      expect(h.calls('prompt'), hasLength(1));
      expect(h.transport.reads, ['frozen']);
      expect(h.transport.removed, ['frozen']);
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
    expect(h.calls('prompt'), isEmpty);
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
    expect(h.calls('prompt'), hasLength(1));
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
    expect(h.calls('prompt'), hasLength(2));
    expect(composer.state.draft, 'next input');
    expect(start.state.forProject('workspace').text, isEmpty);
  });

  test('failed attachment removal follows the transferred draft for explicit cleanup', () async {
    final h = _Harness(capabilities: null);
    final start = h.repository.startDraft;
    start.setAcpService('workspace', 'account');
    h.repository.attachments.seedNewThreadIfEmpty(
      'workspace',
      ComposerThreadState.idle(
        attachments: [_attachment('blob', AttachmentModalityView.file)],
      ),
    );
    h.transport.removeSucceeds = false;
    await h.repository.attachments.removeNewThreadDraft('workspace', 'blob');
    expect(h.repository.attachments.unresolvedAttachmentIds, ['blob']);
    expect(await start.submit('workspace'), isFalse);
    final composer = await h.composer();
    expect(composer.state.attachments.single.id, 'blob');
    h.transport.removeSucceeds = true;
    await h.repository.retryCleanup();
    expect(composer.state.attachments, isEmpty);
    expect(h.repository.attachments.unresolvedAttachmentIds, isEmpty);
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
    expect(h.calls('prompt'), isEmpty);
    h.push(_accepted);
    await h.port.enteredCommit.future;
    expect(h.calls('commitDraft').single, (
      target: _target,
      firstPromptText: firstPromptText,
    ));
    expect(h.calls('prompt'), isEmpty);
    expect(h.transport.reads, isEmpty);
    expect(h.selection.state.selectedThreadId, isNull);
    h.port.commitDraftResult!.complete();
    await h.transport.readEntered.future;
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
    final content = (h.calls('prompt').single as AcpPromptRequestView).content;
    expect((content.first as AcpTextContentView).text, firstPromptText);
    expect(content.last, isA<AcpEmbeddedResourceView>());
    expect(h.transport.removed, ['old']);
    expect(start.state.forProject('workspace').text, isEmpty);
    await composer.discard();
    expect(h.transport.removed, [
      'old',
    ], reason: 'consumed attachment is released only once');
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
      expect(h.calls('prompt'), hasLength(1));
      expect(
        (h.calls('prompt').single as AcpPromptRequestView).content.single,
        isA<AcpTextContentView>().having(
          (value) => value.text,
          'text',
          'frozen',
        ),
      );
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
    h.push(
      const AcpEventFrameView(
        AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: AcpRemoteSessionId('remote'),
            update: AcpAgentMessageChunkView(
              AcpContentChunkView(content: AcpTextContentView(text: 'visible')),
            ),
          ),
        ),
      ),
    );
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
    expect(h.calls('prompt'), isEmpty);
    replacement.frames.add(_ready);
    replacement.read!.complete(replacement.frames.removeFirst());
    await owner.source.waitFor((state) => state.ready);
    expect(h.calls('prompt'), isEmpty, reason: 'Ready is not Settled');
    replacement.read!.complete(_accepted);
    await sending;
    expect(h.calls('prompt'), hasLength(1));
    final prompt = h.calls('prompt').single as AcpPromptRequestView;
    expect(prompt.target, nextTarget);
    expect(
      (prompt.content.single as AcpTextContentView).text,
      'frozen recovery input',
    );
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
        expect(h.calls('prompt'), isEmpty);
        expect(composer.state.isSubmissionPending, isFalse);
      },
    );
  }

  test('same runtime reattachment replaces the visible history once and respects the actual active run', () async {
    final h = _Harness();
    final previous = await h.open();
    await previous.send([const AcpTextContentView(text: 'already running')]);
    h.push(
      _page(const [
        AcpUserMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'protocol echo'),
          ),
        ),
      ]),
    );
    await previous.source.waitFor(
      (state) =>
          (state.content.single as AcpConversationMessageItem)
                  .chunks
                  .single
                  .content
              is AcpTextContentView &&
          ((state.content.single as AcpConversationMessageItem)
                          .chunks
                          .single
                          .content
                      as AcpTextContentView)
                  .text ==
              'protocol echo',
    );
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
      _page(const [
        AcpUserMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'protocol echo'),
          ),
        ),
        AcpAgentMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'previous response'),
          ),
        ),
      ]),
      _page(const []),
      _page(const [
        AcpAgentMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'recovered after the gap'),
          ),
        ),
      ]),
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
      ['protocol echo', 'previous response', 'recovered after the gap'],
    );
    expect(
      (messages.first.submittedContent!.single as AcpTextContentView).text,
      'already running',
    );
    expect(owner.state.pendingPermissions, isEmpty);
    expect(owner.state.activeRun, h.port.run);
    expect(h.port.calls.map((call) => call.$1), ['open', 'prompt', 'open']);
    expect(
      h.calls('prompt'),
      hasLength(1),
      reason: 'old prompt is still active',
    );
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
    expect(h.calls('prompt'), hasLength(1), reason: 'completion never resends');
    composer.updateDraft('new explicit send');
    await composer.submit();
    expect(h.calls('open'), hasLength(2), reason: 'healthy owner is reused');
    expect(h.calls('prompt'), hasLength(2));
    expect(
      ((h.calls('prompt').last as AcpPromptRequestView).content.single
              as AcpTextContentView)
          .text,
      'new explicit send',
    );
  });

  test('recovery failure retains edited draft and only a new send retries the member', () async {
    final h = _Harness();
    final previous = await h.open();
    h.push(
      _page(const [
        AcpAgentMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'visible history'),
          ),
        ),
      ]),
    );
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
      _page(const [
        AcpAgentMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'partial replacement'),
          ),
        ),
      ]),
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
    expect(h.calls('prompt'), isEmpty);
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
    expect(h.calls('prompt'), hasLength(1));
    expect(
      ((h.calls('prompt').single as AcpPromptRequestView).content.single
              as AcpTextContentView)
          .text,
      'send only this edit next',
    );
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
          _page(const [
            AcpAgentMessageChunkView(
              AcpContentChunkView(
                content: AcpTextContentView(text: 'visible partial replay'),
              ),
            ),
          ]),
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
        expect(h.calls('prompt'), isEmpty);

        h.port.sources.add(
          ControlledAcpObservation([
            AcpAcceptedFrameView(target: target, hasObservation: true),
            _ready,
            _accepted,
          ]),
        );
        await draft.submit();
        expect(h.calls('prompt'), hasLength(1));
        expect(draft.state.draft, isEmpty);
      },
    );
  }

  test('Accepted without observation, Settled success and EOF releases each failed send and permits manual recovery', () async {
    final h = _Harness();
    final previous = await h.open();
    h.push(
      _page(const [
        AcpAgentMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'visible history'),
          ),
        ),
      ]),
    );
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
      expect(h.calls('prompt'), isEmpty);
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
    expect(h.calls('prompt'), hasLength(1));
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
    expect(h.calls('prompt'), hasLength(1));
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
      expect(
        (h.calls('prompt').single as AcpPromptRequestView).content.single,
        isA<AcpTextContentView>().having(
          (value) => value.text,
          'text',
          'preserved in created composer',
        ),
      );
    },
  );

  test(
    'attachment bytes and ledger survive removal during serialization and send',
    () async {
      final h = _Harness();
      await h.open();
      final composer = await h.composer();
      h.transport.admissionResult = [
        _attachment('blob', AttachmentModalityView.file),
      ];
      await composer.addLocalAttachments(['/input.bin']);
      h.transport.bytesGate = Completer<Uint8List>();
      h.port.promptResult = Completer<AcpRunIdView>();
      final sending = composer.submit();
      await h.transport.readEntered.future;
      await composer.removeAttachment('blob');
      expect(h.transport.removed, isEmpty);
      h.transport.bytesGate!.complete(Uint8List.fromList([9, 8, 7]));
      await Future<void>.delayed(Duration.zero);
      final block =
          (h.calls('prompt').single as AcpPromptRequestView).content.single
              as AcpEmbeddedResourceView;
      expect(
        (block.resource as AcpBlobResourceContentsView).blob,
        base64Encode([9, 8, 7]),
      );
      expect(block.resource.uri, isNot(contains('/input.bin')));
      expect(h.transport.removed, isEmpty);
      h.port.promptResult!.complete(h.port.run);
      await sending;
      expect(h.transport.removed, ['blob']);
    },
  );

  test(
    'image uses original bytes, not preview, and clears after admission',
    () async {
      final h = _Harness();
      await h.open();
      final composer = await h.composer();
      h.transport.admissionResult = [
        _attachment('image', AttachmentModalityView.image),
      ];
      await composer.addLocalAttachments(['/image.png']);
      await composer.submit();
      final image =
          (h.calls('prompt').single as AcpPromptRequestView).content.single
              as AcpImageContentView;
      expect(image.data, base64Encode([1, 2, 3]));
      expect(image.mimeType, 'image/png');
      expect(composer.state.attachments, isEmpty);
      expect(h.transport.removed, ['image']);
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
      expect(h.calls('prompt'), hasLength(1));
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
            h.calls('prompt'),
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
        expect(h.calls('prompt'), hasLength(2));
        final sent = h.calls('prompt').last as AcpPromptRequestView;
        expect(sent.target, _target);
        expect(
          (sent.content.single as AcpTextContentView).text,
          'different new input',
        );
        expect(composer.state.draft, isEmpty);
        composer.updateDraft('sealed unknown input');
        await composer.submit();
        expect(
          h.calls('prompt'),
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
      h.calls('prompt'),
      hasLength(1),
      reason: 'reattachment alone is not completion',
    );
    expect(owner.state.lastCompleted, same(original.state.lastCompleted));
    await composer.submit();
    expect(
      h.calls('prompt'),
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
    expect(h.calls('prompt'), hasLength(1), reason: 'completion never sends');
    expect(latest.state.activeRun, isNull);
    expect(latest.state.pendingPermissions, isEmpty);
    h.port.run = AcpRunIdView(
      instance: unknownRun.instance,
      sequence: unknownRun.sequence + BigInt.one,
    );
    await composer.submit();
    expect(h.calls('open'), hasLength(3));
    expect(h.calls('prompt'), hasLength(2));
    expect(
      ((h.calls('prompt').last as AcpPromptRequestView).content.single
              as AcpTextContentView)
          .text,
      'new input after real completion',
    );
    expect(composer.state.draft, isEmpty);
    composer.updateDraft('sealed original input');
    await composer.submit();
    expect(h.calls('prompt'), hasLength(2));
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
    expect(h.calls('prompt'), hasLength(1));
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
      h.calls('prompt'),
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
    final prompts = h.calls('prompt').cast<AcpPromptRequestView>().toList();
    expect(prompts, hasLength(2));
    expect(prompts.last.target, nextTarget);
    expect(
      (prompts.last.content.single as AcpTextContentView).text,
      'different explicit input',
    );
    expect(composer.state.draft, isEmpty);
    composer.updateDraft('original unknown input');
    await composer.submit();
    expect(
      h.calls('prompt'),
      hasLength(2),
      reason: 'never replay unknown input',
    );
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
      expect(sending.calls('prompt'), isEmpty);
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

  test('metadata removal during preparation blocks the frozen target and keeps the draft', () async {
    final h = _Harness();
    await h.open();
    final composer = await h.composer();
    composer.updateDraft('do not redirect');
    h.transport.admissionResult = [
      _attachment('frozen', AttachmentModalityView.file),
    ];
    await composer.addRemoteAttachment('https://example.test/context.bin');
    h.transport.bytesGate = Completer<Uint8List>();
    final sending = composer.submit();
    await h.transport.readEntered.future;
    h.transport.emitThread(null, 'thread', revision: 2);
    await Future<void>.delayed(Duration.zero);
    h.transport.bytesGate!.complete(Uint8List.fromList([1, 2, 3]));
    await sending;
    expect(h.calls('prompt'), isEmpty);
    expect(composer.state.draft, 'do not redirect');
    expect(composer.state.attachments.single.id, 'frozen');
    await composer.close();
    expect(h.transport.directoryCloseCalls, greaterThan(0));
  });

  test(
    'known prompt rejection keeps attachments and permits an explicit retry',
    () async {
      final h = _Harness();
      await h.open();
      final composer = await h.composer();
      h.transport.admissionResult = [
        _attachment('blob', AttachmentModalityView.file),
      ];
      await composer.addRemoteAttachment('https://example.test/data.bin');
      h.port.commandError = AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.invalidOption,
        message: 'rejected',
      );
      await composer.submit();
      expect(composer.state.attachments.single.id, 'blob');
      expect(h.transport.removed, isEmpty);
      h.port.commandError = null;
      await composer.submit();
      expect(h.calls('prompt'), hasLength(2));
      expect(composer.state.attachments, isEmpty);
      expect(h.transport.removed, ['blob']);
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
      expect(h.calls('prompt'), isEmpty);
      h.port.configureResult!.completeError(StateError('failed'));
      await expectLater(configuring, throwsStateError);
      await composer.submit();
      expect(h.calls('prompt'), isEmpty);
      expect(composer.state.draft, 'preserved');
    },
  );

  test('unsupported video and unknown image capability keep attachments without reading', () async {
    for (final modality in [
      AttachmentModalityView.video,
      AttachmentModalityView.image,
    ]) {
      final h = _Harness(capabilities: null);
      h.repository.attachments.seedNewThreadIfEmpty(
        'workspace',
        ComposerThreadState.idle(
          attachments: [_attachment('unsupported', modality)],
        ),
      );
      h.repository.startDraft.setAcpService('workspace', 'account');
      expect(await h.repository.startDraft.submit('workspace'), isFalse);
      final composer = await h.composer();
      await composer.submit();
      expect(composer.state.attachments.single.id, 'unsupported');
      expect(h.transport.reads, isEmpty);
      expect(h.calls('prompt'), isEmpty);
      expect(h.transport.removed, isEmpty);
    }
  });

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
      expect(h.calls('prompt'), hasLength(1));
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
      expect(h.calls('prompt'), hasLength(1));
      expect(
        (h.calls('prompt').single as AcpPromptRequestView).content.single,
        isA<AcpTextContentView>().having(
          (value) => value.text,
          'text',
          'remote draft',
        ),
      );
      expect(h.native.calls, 0);
    },
  );
}
