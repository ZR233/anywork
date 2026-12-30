import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import 'support/recovery_observation.dart';
import 'support/timeline_transport.dart';
import 'support/conversation_delivery.dart';
import 'support/sdk_conversation_page_lifecycle.dart';

import 'dart:async';
import 'dart:io';

import 'package:anywork_client/src/drafts/data/attachment_drafts_impl.dart';
import 'package:anywork_client/src/drafts/data/composer_draft_impl.dart';

import 'support/studio_observation_fixture.dart';

import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';
import 'package:anywork_client/accounts_ports.dart';

import 'support/accounts_test_runtime.dart';
import 'support/directory_feed.dart';
import 'support/session_draft_fixture.dart';

import 'package:anywork_client/drafts_ports.dart';

/// Only transport responses and asynchronous barriers are fake. Draft revision,
/// route freezing, attachment ownership and operation observation are production.
final class _DraftTransport extends AccountsTestTransport
    with DirectoryFeedFixture, MemorySessionDraftFixture {
  final recovery = RecoveryObservationFixture();

  _DraftTransport() {
    seedThread(_row());
    addTearDown(() => frames.close());
    addTearDown(() => _startEvents?.close());
  }
  final StreamController<ThreadStreamFrame> frames =
      StreamController<ThreadStreamFrame>.broadcast();
  final Completer<StudioPromptInput> promptEntered = Completer();
  final Completer<SubmitPromptReceipt> promptReply = Completer();
  final Completer<StudioPromptInput> secondPromptEntered = Completer();
  Completer<SubmitPromptReceipt>? secondPromptReply;
  final List<StudioPromptInput> promptInputs = [];
  final Completer<void> compactEntered = Completer<void>();
  Completer<void>? compactGate;
  Completer<void> standalonePrepareEntered = Completer<void>();
  Completer<ProjectDirectoryState> standalonePrepareReply =
      Completer<ProjectDirectoryState>();
  Object? standalonePrepareFailure;
  Completer<void>? openProjectEntered;
  Completer<StudioProject>? openProjectReply;
  Completer<StudioProject>? openRemoteProjectReply;
  Completer<void>? activateProjectEntered;
  Completer<void>? activateProjectGate;
  final Map<String, StreamController<ObservationRawFrame>> _topicControllers =
      {};
  final Completer<void> projectDirectoryTopicListening = Completer<void>();

  final Completer<
    ({
      StudioPromptInput input,
      ModeModelRouteView route,
      String? serviceTier,
      ThreadModeId mode,
      DelegationMode delegationMode,
      DelegationPreference delegationPreference,
      String? workspaceMode,
    })
  >
  startEntered = Completer();
  final Completer<StartNewThreadResult> startReply = Completer();
  Completer<void>? startCancelGate;
  StreamController<NewThreadStartEvent>? _startEvents;
  StreamController<NewThreadStartEvent> get startEvents =>
      _startEvents ??= startCancelGate == null
      ? StreamController<NewThreadStartEvent>.broadcast()
      : StreamController<NewThreadStartEvent>(
          onCancel: () => startCancelGate?.future,
        );
  int startCalls = 0;
  int standalonePrepareCalls = 0;
  int activateProjectCalls = 0;
  int recoveryRetryCalls = 0;
  final resumedThreads = <String>[];
  int attachmentRpcCalls = 0;
  int promptCalls = 0;
  int compactCalls = 0;

  /// 非空时提交以该错误结束；用于证明已知拒绝不会被当成未知结果。
  Object? promptFailure;
  int? promptRouteRevision;
  int? canonicalRouteRevision;
  final List<int> submittedRouteRevisions = [];
  int settingsWrites = 0;
  final cancelledOperationIds = <String>[];
  Completer<bool>? cancellationReply;
  @override
  Future<bool> cancelComposerOperation(String operationId) async {
    cancelledOperationIds.add(operationId);
    attachmentRpcCalls++;
    return cancellationReply == null ? true : await cancellationReply!.future;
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

  @override
  Future<ConversationFeedHandle> openConversationFeed(
    String threadId, {
    int initialLimit = 50,
  }) => Future.value(
    ScriptedConversationFeed(
      threadId: threadId,
      states: frames.stream,
      initialMeta: sessionMetaForWorkspace(
        _workspace(thread: _thread(threadId)),
      ),
    ),
  );

  /// State turns enter through the production Current reader.
  Future<void> emitTurn(StudioTurnView turn) async {
    final feed = await scriptedConversationFeed(turn.threadId);
    await feed.deliver(
      testConversationEvent(
        frame: ThreadSnapshotFrame(
          schemaVersion: threadSchemaVersion,
          workspace: _workspace(
            revision: turn.revision,
            turn: turn,
            thread: _thread(turn.threadId),
          ),
        ),
      ),
    );
  }

  @override
  Future<void> compactThread(String threadId) {
    compactCalls += 1;
    if (!compactEntered.isCompleted) compactEntered.complete();
    return compactGate?.future ?? Future<void>.value();
  }

  @override
  Future<void> activateProject(String workspaceId) async {
    activateProjectCalls += 1;
    final entered = activateProjectEntered;
    if (entered != null && !entered.isCompleted) entered.complete();
    await activateProjectGate?.future;
  }

  @override
  Future<StudioProject> openProject(String path) {
    final entered = openProjectEntered;
    if (entered != null && !entered.isCompleted) entered.complete();
    final reply = openProjectReply;
    return reply?.future ??
        Future<StudioProject>.error(
          UnsupportedError('Unscripted project open'),
        );
  }

  @override
  Future<StudioProject> openRemoteProject(String alias, String path) =>
      openRemoteProjectReply?.future ??
      Future<StudioProject>.error(
        UnsupportedError('Unscripted remote project open'),
      );

  @override
  Future<ProjectDirectoryState> prepareStandaloneWorkspace() {
    standalonePrepareCalls += 1;
    if (!standalonePrepareEntered.isCompleted) {
      standalonePrepareEntered.complete();
    }
    if (standalonePrepareFailure case final failure?) {
      return Future<ProjectDirectoryState>.error(failure);
    }
    return standalonePrepareReply.future;
  }

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    // The observation source closes this controller.
    // ignore: close_sinks
    final controller = StreamController<ObservationRawFrame>(
      sync: true,
      onListen: () {
        if (request.exportId == StudioObservation.projectDirectory.exportId &&
            !projectDirectoryTopicListening.isCompleted) {
          projectDirectoryTopicListening.complete();
        }
      },
    );
    _topicControllers[request.exportId] = controller;
    return TestObservationSource(resourceId, controller);
  }

  void emitProjectDirectory(ProjectDirectoryState directory) {
    // ignore: close_sinks
    final sink =
        _topicControllers[StudioObservation.projectDirectory.exportId]!;
    sink.add(
      observationSnapshot(
        StudioObservation.projectDirectory.requestFor(),
        directory,
      ),
    );
  }

  @override
  Future<void> retryRecovery() async {
    recoveryRetryCalls += 1;
    recovery.publishRetry();
  }

  @override
  Future<PersistenceQueueSnapshot> resumeThreadHistory(
    String threadId,
    int faultGeneration,
  ) async {
    resumedThreads.add(threadId);
    return const PersistenceQueueSnapshot.empty();
  }

  @override
  Future<SubmitPromptReceipt> submitPrompt(
    String threadId,
    StudioPromptInput input, {
    required int expectedModelRouteRevision,
  }) {
    promptCalls += 1;
    promptInputs.add(input);
    promptRouteRevision = expectedModelRouteRevision;
    submittedRouteRevisions.add(expectedModelRouteRevision);
    if (promptFailure case final failure?) return Future.error(failure);
    if (canonicalRouteRevision != null &&
        canonicalRouteRevision != expectedModelRouteRevision) {
      return Future.error(
        const StudioFailure(
          code: StudioFailureCode.staleRevision,
          message: 'Route changed before admission',
          retryable: false,
          correlationId: 'fake-prompt-route-conflict',
        ),
      );
    }
    if (!promptEntered.isCompleted)
      promptEntered.complete(input);
    else if (!secondPromptEntered.isCompleted)
      secondPromptEntered.complete(input);
    if (secondPromptEntered.isCompleted && secondPromptReply != null) {
      return secondPromptReply!.future;
    }
    return promptReply.future;
  }

  @override
  Future<SessionDraftStartResult> startDraftAtHost(
    SavedSessionDraft draft,
    SessionDraftStartRequest request,
    void Function(ThreadPreparationProgress) onProgress,
  ) async {
    final backend = draft.edit.backend as NativeSessionDraftBackend;
    final project = draft.edit.project;
    var rejected = false;
    try {
      await for (final event in startNewThread(
        request.workspaceId,
        StudioPromptInput(
          inputId: request.operationId,
          text: project.text,
          sessionReferences: project.sessionReferences,
          attachments: draft.attachmentReferences(this),
        ),
        project.mode,
        route: backend.route!,
        serviceTier: backend.serviceTier,
        delegationMode:
            project.delegationModeOverride ?? DelegationMode.automatic,
        delegationPreference:
            project.delegationPreferenceOverride ??
            DelegationPreference.balanced,
        workspaceMode: project.workspaceMode.id,
      )) {
        switch (event) {
          case NewThreadStartProgress(:final progress):
            onProgress(progress);
          case NewThreadStartSucceeded(:final result):
            return SessionDraftNativeSubmitted(result);
          case NewThreadStartFailed():
            rejected = true;
            throw event.error;
        }
      }
    } catch (_) {
      if (rejected) rethrow;
      return const SessionDraftStartPending(
        SessionDraftStartPhase.inputDispatching,
      );
    }
    return const SessionDraftStartPending(
      SessionDraftStartPhase.inputDispatching,
    );
  }

  @override
  Stream<NewThreadStartEvent> startNewThread(
    String workspaceId,
    StudioPromptInput input,
    ThreadModeId mode, {
    required ModeModelRouteView route,
    String? serviceTier,
    required DelegationMode delegationMode,
    required DelegationPreference delegationPreference,
    String? workspaceMode,
    String? worktreeBaseRef,
  }) {
    startCalls += 1;
    startEntered.complete((
      input: input,
      route: route,
      serviceTier: serviceTier,
      mode: mode,
      delegationMode: delegationMode,
      delegationPreference: delegationPreference,
      workspaceMode: workspaceMode,
    ));
    unawaited(
      startReply.future.then(
        (result) {
          // 生产端 create_thread 会先 register_session 提交目录行再交付回执；
          // fixture 同步该契约，宿主判定才能读到 typed 目录行。
          seedThread(_row(result.thread.id));
          startEvents.add(NewThreadStartSucceeded(result));
          unawaited(startEvents.close());
        },
        onError: (Object error, StackTrace stack) {
          startEvents.addError(error, stack);
          unawaited(startEvents.close());
        },
      ),
    );
    return startEvents.stream;
  }

  @override
  Future<SettingsCommandReply> applySettingsField(
    SettingsFieldCommand command, {
    required OperationId operationId,
  }) async {
    settingsWrites += 1;
    throw StateError('A draft submission must not mutate settings defaults');
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => throw UnsupportedError(
    'Unused fake transport capability: ${invocation.memberName}',
  );
}

const _project = StudioProject(
  id: 'project',
  name: 'Project',
  path: '/project',
);

StudioThread _thread([String id = 'thread', String? parentThreadId]) =>
    StudioThread(
      id: id,
      workspaceId: _project.id,
      title: 'Thread',
      mode: ThreadModeId.auto,
      delegationMode: DelegationMode.profile,
      delegationPreference: DelegationPreference.balanced,
      updatedAt: DateTime.utc(2026),
      parentThreadId: parentThreadId,
      rootThreadId: parentThreadId == null ? '' : 'thread',
      workspacePath: _project.path,
    );

/// The directory row shape of [_thread]: root rows own the session identity,
/// child rows name their parent agent.
SessionDirectoryRow _row([String id = 'thread', String? parentAgentId]) =>
    SessionDirectoryRow(
      backend: NativeAgentBackendView(
        config: const NativeAgentConfigView(),
        status: ThreadStatusView.idle,
      ),
      sessionId: parentAgentId ?? id,
      agentId: id,
      parentAgentId: parentAgentId,
      threadId: id,
      workspaceId: _project.id,
      title: 'Thread',
      mode: ThreadModeId.auto,
      delegationMode: DelegationMode.profile,
      delegationPreference: DelegationPreference.balanced,
      updatedAt: DateTime.utc(2026),
      workspacePath: _project.path,
    );

ThreadWorkspace _workspace({
  int revision = 1,
  StudioTurnView? turn,
  ThreadStorageStateView? storage,
  StudioThread? thread,
}) => ThreadWorkspace(
  thread: thread ?? _thread(),
  revision: revision,
  interactions: const [],
  activeTurn: turn,
  latestTurn: turn,
  storage: storage,
  runtime: const ThreadRuntimeView(
    modelId: 'alpha',
    contextTokens: 0,
    contextWindow: 100,
    totalTokens: 0,
    activeSkills: [],
    activeMcpServers: [],
    activeLspServers: [],
  ),
  modelRoute: const ThreadModelRouteView(
    accountId: 'account',
    modelId: 'alpha',
    effort: 'medium',
    revision: 1,
    available: true,
  ),
);

const _coldRuntime = ThreadRuntimeView(
  modelId: '',
  contextTokens: 0,
  contextWindow: 0,
  totalTokens: 0,
  activeSkills: [],
  activeMcpServers: [],
  activeLspServers: [],
);

StudioRecoveryIssue _recoveryIssue({
  required String id,
  required RecoveryIssueScope scope,
  required RecoveryIssueImpact impact,
  String? workspaceId,
  String? threadId,
  List<RecoveryIssueAction> availableActions = const [],
  String detail = 'Recovery needs attention',
}) => StudioRecoveryIssue(
  id: id,
  scope: scope,
  category: RecoveryIssueCategory.repository,
  impact: impact,
  availableActions: availableActions,
  workspaceId: workspaceId,
  threadId: threadId,
  detail: detail,
);

ChildInteractionSummary _childInteractionSummary(String childThreadId) =>
    ChildInteractionSummary(
      childThreadId: childThreadId,
      interactionId: 'interaction-$childThreadId',
      kind: InteractionKind.userInput,
      revision: 1,
      interaction: PendingInteraction(
        id: 'interaction-$childThreadId',
        threadId: childThreadId,
        turnId: 'turn-$childThreadId',
        kind: InteractionKind.userInput,
        title: 'Question',
        body: 'Answer from the main session',
        revision: 1,
      ),
    );

Future<AnyworkClient> _client(
  _DraftTransport transport, {
  String id = 'client',
  List<AcpAccountSettingsView> acpAccounts = const [],
}) async {
  final coordinator = SettingsWriteCoordinator();
  final board = MutationBoard(clientId: id);
  final domains = AccountDomainResources(
    feed: transport,
    scope: transport.lifecycleScope.child('account-domains'),
    configuration: transport,
    modelPort: transport,
    usagePort: transport,
    acpPort: transport,
    coordinator: coordinator,
    mutations: board,
    owner: id,
  );
  domains.adoptOwnerEpoch('owner');
  addTearDown(
    () => domains.close(budget: ClientCloseBudget(const Duration(seconds: 3))),
  );
  final client = AnyworkClient(
    transport: transport,
    scope: transport.lifecycleScope.child('client'),
    observations: composeTestStudioObservations(
      transport,
      transport.lifecycleScope.child('observations'),
      recovery: transport.recovery,
    ),
    clientId: id,
    settingsWrites: coordinator,
    mutationBoard: board,
    accountDomains: domains,
  );
  client.project.applyProjectDirectory(
    ProjectDirectoryState(values: [_project], revision: 1),
  );
  final snapshot = SettingsStateSnapshot(
    revision: 1,
    modelCatalogRevision: 1,
    accounts: const [
      AccountSettingsView(
        id: 'account',
        name: 'Provider',
        baseUrl: 'http://local.invalid',
        defaultModelId: 'alpha',
        status: 'configured',
        usageLabel: '',
        models: [
          AccountModelView(
            modelId: 'alpha',
            displayName: 'Alpha',
            typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
            reasoningEfforts: ['medium'],
            defaultReasoningEffort: 'medium',
          ),
          AccountModelView(
            modelId: 'beta',
            displayName: 'Beta',
            typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
            reasoningEfforts: ['high'],
            defaultReasoningEffort: 'high',
          ),
        ],
      ),
    ],
    acpAccounts: acpAccounts,
    modeModelRoutes: const [
      ModeModelRouteView(
        modeId: ThreadModeId.auto,
        accountId: 'account',
        modelId: 'alpha',
        effort: 'medium',
      ),
    ],
  );
  client.settings.merge(snapshot);
  for (final frame in accountFrames(snapshot)) {
    domains.acceptFrame(frame);
  }
  client.selection.selectProject(_project.id);
  observeTestConversationPage(client);
  client.conversations.setVisibleThread('thread');
  await scriptedConversationFeed('thread');
  return client;
}

const _knownPromptRejection = StudioFailure(
  code: StudioFailureCode.busy,
  message: 'Prompt rejected before acceptance',
  retryable: true,
  correlationId: 'known-prompt-rejection',
);

Future<void> _rejectComposerSubmission(
  ComposerDraftOwner owner,
  _DraftTransport transport,
) async {
  transport.promptFailure = _knownPromptRejection;
  try {
    await owner.submit();
  } finally {
    transport.promptFailure = null;
  }
}

Future<void> _close(AnyworkClient client, _DraftTransport transport) async {
  await client.drafts.startDraft.close();
  await client.drafts.composer('thread').close();
  await client.drafts.attachments.close();
  await client.close(budget: ClientCloseBudget(const Duration(seconds: 30)));
  await transport.frames.close();
}

StudioTurnView _inputTurn(
  String inputId,
  StudioTurnState state, {
  String threadId = 'thread',
  String turnId = 'turn',
  int revision = 1,
}) => StudioTurnView(
  inputId: inputId,
  threadId: threadId,
  turnId: turnId,
  revision: revision,
  state: state,
  updatedAt: DateTime.utc(2026),
);

const _reference = SessionReference(
  threadId: 'source-root',
  title: '跨项目来源',
  workspaceId: 'another-project',
);
const _nextReference = SessionReference(
  threadId: 'next-source-root',
  title: '下一条草稿来源',
  workspaceId: 'another-project',
);

void main() {
  test(
    'reference-only input freezes once and clears only its own draft',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread');
      final references = [_reference, _reference];
      owner.updateSessionReferences(references);
      references.clear();
      expect(owner.state.sessionReferences, [_reference]);
      final sending = owner.submit();
      final input = await transport.promptEntered.future;
      expect(input.text, isEmpty);
      expect(input.attachments, isEmpty);
      expect(input.sessionReferences, [_reference]);
      expect(owner.state.sessionReferences, isEmpty);
      expect(owner.submissions.value.single.sessionReferences, [_reference]);
      owner.updateSessionReferences([_nextReference]);
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: input.inputId,
          cursor: 7,
        ),
      );
      await sending;
      expect(owner.state.sessionReferences, [_nextReference]);
      expect(owner.submissions.value.single.sessionReferences, [_reference]);
      await _close(client, transport);
    },
  );

  test(
    'new Native draft saves and freezes reference-only first input',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      final owner = client.drafts.startDraft;
      await owner.open(_project.id);
      owner.updateSessionReferences(_project.id, [_reference, _reference]);
      await owner.flushProject(_project.id);
      expect(transport.storedDraft!.edit.project.sessionReferences, [
        _reference,
      ]);
      final sending = owner.submit(_project.id);
      final entered = await transport.startEntered.future;
      expect(entered.input.text, isEmpty);
      expect(entered.input.sessionReferences, [_reference]);
      expect(owner.submissions.value[_project.id]!.single.sessionReferences, [
        _reference,
      ]);
      transport.startEvents.add(
        const NewThreadStartFailed(
          StudioFailure(
            code: StudioFailureCode.internal,
            message: 'Reference input preparation failed',
            retryable: false,
            correlationId: 'reference-input-preparation',
          ),
        ),
      );
      expect(await sending, isFalse);
      expect(owner.state.project.sessionReferences, [_reference]);
      expect(owner.submissions.value[_project.id]!.single.sessionReferences, [
        _reference,
      ]);
      await owner.removeSubmission(
        _project.id,
        owner.submissions.value[_project.id]!.single.inputId,
      );
      await _close(client, transport);
    },
  );

  test('leaving a composer retains the rejected first input until explicit discard', () async {
    final transport = _DraftTransport();
    transport.retryInputs['thread'] = SavedSessionDraft(
      sessionId: 'session',
      agentId: 'agent',
      threadId: 'thread',
      revision: 1,
      edit: SessionDraftEdit(
        workspaceId: _project.id,
        project: const StartSessionProjectDraft(
          text: 'rejected input',
          sessionReferences: [_reference],
        ),
        backend: const NativeSessionDraftBackend(),
      ),
      attachments: const [],
      activeStart: SessionDraftStartRequest(
        threadId: 'thread',
        workspaceId: _project.id,
        expectedRevision: 1,
        operationId: 'original-first-input',
      ),
    );
    final client = await _client(transport);
    final owner = client.drafts.composer('thread');
    try {
      await owner.source.waitFor((state) => state.draft == 'rejected input');
      expect(owner.state.sessionReferences, [_reference]);
    } finally {
      await _close(client, transport);
    }
    expect(transport.retryInputs, contains('thread'));

    final restarted = _DraftTransport()
      ..retryInputs.addAll(transport.retryInputs);
    final reopened = await _client(restarted);
    addTearDown(() => _close(reopened, restarted));
    final composer = reopened.drafts.composer('thread');
    await composer.source.waitFor((state) => state.draft == 'rejected input');
    expect(composer.state.sessionReferences, [_reference]);
    await composer.discard();
    expect(composer.state.draft, isEmpty);
    expect(composer.state.sessionReferences, isEmpty);
    expect(restarted.retryInputs, isEmpty);
  });

  test('exit flushes the newest draft before the save timer fires', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    final owner = client.drafts.startDraft;
    await owner.open(_project.id);
    owner.updateDraft(_project.id, '初稿');
    owner.updateDraft(_project.id, '退出前的最新输入');
    expect(
      (await transport.openSessionDraft(workspaceId: _project.id))
          .edit
          .project
          .text,
      isEmpty,
    );
    await owner.flushForExit();
    owner.updateDraft(_project.id, '退出后不能写入');
    expect(
      (await transport.openSessionDraft(workspaceId: _project.id))
          .edit
          .project
          .text,
      '退出前的最新输入',
    );
    expect(await owner.submit(_project.id), isFalse);
  });

  test('discard clears model, effort, and service tier intents so next new session starts clean', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    final owner = client.drafts.startDraft;
    await owner.open(_project.id);
    owner.updateDraft(_project.id, 'draft with custom model');
    owner.setModelIntent(ThreadModeId.auto, 'acc-custom', 'model-custom');
    owner.setEffortIntent(ThreadModeId.auto, 'high');
    owner.setServiceTierIntent(ThreadModeId.auto, 'fast');
    expect(owner.state.modelIntents, isNotEmpty);
    expect(owner.state.effortIntents, isNotEmpty);
    expect(owner.state.serviceTierIntents, isNotEmpty);

    await owner.discard();
    expect(owner.state.modelIntents, isEmpty);
    expect(owner.state.effortIntents, isEmpty);
    expect(owner.state.serviceTierIntents, isEmpty);

    await owner.open(_project.id);
    expect(owner.state.forProject(_project.id).text, isEmpty);
    expect(owner.state.modelIntents, isEmpty);
    expect(owner.state.effortIntents, isEmpty);
    expect(owner.state.serviceTierIntents, isEmpty);
  });

  test(
    'the saved draft retains image types and clipboard bytes across targets',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      addTearDown(() => _close(client, transport));
      final drafts = client.drafts.attachments;
      final workspaceId = _project.id;
      const mode = ThreadModeId.auto;

      await drafts.admitNewThread(
        workspaceId: workspaceId,
        mode: mode,
        sources: [
          const AttachmentSource.localFile('/picked/SCREEN.BMP'),
          const AttachmentSource.localFile('/dropped/icon.ico'),
          const AttachmentSource.localFile('/dropped/scan.tif'),
          const AttachmentSource.localFile('/dropped/mobile.wbmp'),
          AttachmentSource.bytes(
            'unknown.bin',
            Uint8List.fromList([77, 77, 0, 42]),
          ),
        ],
      );
      await drafts.addNewThreadRemote(
        workspaceId: workspaceId,
        mode: mode,
        url: 'https://example.test/scan.tiff?version=1',
      );
      await drafts.addNewThreadClipboard(
        workspaceId: workspaceId,
        mode: mode,
        pngBytes: Uint8List.fromList([0, 0, 1, 0, 1, 0]),
      );
      final attachments = drafts.state.newThread(workspaceId).attachments;
      expect(
        attachments.map((ref) => ref.modality),
        everyElement(AttachmentModalityView.image),
      );
      expect(attachments.map((ref) => ref.mediaType), [
        'image/bmp',
        'image/x-icon',
        'image/tiff',
        'image/vnd.wap.wbmp',
        'image/tiff',
        'image/tiff',
        'image/x-icon',
      ]);
      expect(attachments.last.filename, 'clipboard-image.ico');
      expect(
        await (attachments.last.source as SavedDraftAttachmentSource).read(),
        [0, 0, 1, 0, 1, 0],
      );
      expect(
        drafts.state
            .newThread('other-workspace')
            .attachments
            .map((ref) => ref.id),
        attachments.map((ref) => ref.id),
      );
      await drafts.removeNewThreadDraft(workspaceId, attachments.last.id);
      expect(
        drafts.state.newThread(workspaceId).attachments.map((ref) => ref.id),
        attachments.take(6).map((ref) => ref.id),
      );
      expect(transport.attachmentRpcCalls, 0);
    },
  );

  test('confirmed Native cancellation settles an earlier unknown transport failure and releases its echo', () async {
    final transport = _DraftTransport()..cancellationReply = Completer<bool>();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('cancel confirmation arrives after transport failure');
    final sending = owner.submit();
    final input = await transport.promptEntered.future;
    final cancel = owner.cancelSubmission();
    expect(transport.cancelledOperationIds, [input.inputId]);
    transport.promptReply.completeError(
      StateError('connection closed by cancellation'),
    );
    await sending;
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.unknownOutcome,
    );
    transport.cancellationReply!.complete(true);
    await cancel;
    expect(owner.submissions.value, isEmpty);
  });

  test('failed managed file deletion retains cleanup responsibility for explicit retry', () async {
    final client = await _client(_DraftTransport());
    final refs = client.drafts.attachments as AttachmentReferencesImpl;
    final composer = client.drafts.composer('thread') as ComposerDraftImpl;
    var disposals = 0;
    final lease = AttachmentFileLease(
      dispose: () async {
        disposals++;
        if (disposals == 1) throw FileSystemException('temporarily busy');
      },
    );
    await refs.admitThread(
      workspaceId: _project.id,
      threadId: composer.threadId,
      binding: composer.binding,
      sources: [
        AttachmentSource.localFile('/managed/source.bin', lease: lease),
      ],
    );
    final id = composer.state.attachments.single.id;
    final operation = OperationId('retry-managed-release');
    refs.retainFrozen(
      operationId: operation,
      binding: composer.binding,
      attachmentIds: [id],
    );
    await composer.removeAttachment(id);
    await expectLater(
      refs.completeFrozen(
        operationId: operation,
        accepted: false,
        clearCurrent: false,
        workspaceId: _project.id,
        threadId: composer.threadId,
      ),
      throwsA(isA<FileSystemException>()),
    );
    await refs.completeFrozen(
      operationId: operation,
      accepted: false,
      clearCurrent: false,
      workspaceId: _project.id,
      threadId: composer.threadId,
    );
    expect(disposals, 2);
    await refs.close();
    expect(disposals, 2);
  });

  test('Native preparation cancels its frozen operation before the queued transport is entered', () async {
    final transport = _DraftTransport()..compactGate = Completer<void>();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final held = client.threadCommands.compactThread('lane-holder');
    await transport.compactEntered.future;
    final owner = client.drafts.composer('thread');
    owner.updateDraft('cancel frozen preparation');
    await owner.addLocalAttachments(['/keep-source.bin']);
    final sending = owner.submit();
    final id = owner.submissions.value.single.inputId;
    final cancel = owner.cancelSubmission();
    expect(transport.cancelledOperationIds, [id]);
    expect(transport.promptCalls, 0);
    transport.compactGate!.complete();
    await held;
    await sending;
    await cancel;
    expect(transport.promptCalls, 0);
    expect(owner.submissions.value, isEmpty);
  });

  test(
    'managed capture survives draft removal until the frozen send releases it',
    () async {
      final client = await _client(_DraftTransport());
      final dir = await Directory.systemTemp.createTemp('managed-capture-');
      addTearDown(() async {
        if (await dir.exists()) await dir.delete(recursive: true);
      });
      final file = File('${dir.path}/virtual.txt');
      await file.writeAsString('captured');
      final capture = Object();
      final lease = AttachmentFileLease(
        dispose: () async {
          await dir.delete(recursive: true);
        },
      )..retain(capture);
      final owner = client.drafts.attachments as AttachmentReferencesImpl;
      final composer = client.drafts.composer('thread') as ComposerDraftImpl;
      await owner.admitThread(
        workspaceId: _project.id,
        threadId: composer.threadId,
        binding: composer.binding,
        sources: [AttachmentSource.localFile(file.path, lease: lease)],
      );
      await lease.release(capture);
      final id = composer.state.attachments.single.id;
      final op = OperationId('managed-send');
      owner.retainFrozen(
        operationId: op,
        binding: composer.binding,
        attachmentIds: [id],
      );
      await composer.removeAttachment(id);
      expect(await file.exists(), isTrue);
      await owner.completeFrozen(
        operationId: op,
        accepted: false,
        clearCurrent: false,
        workspaceId: _project.id,
        threadId: composer.threadId,
      );
      expect(await dir.exists(), isFalse);
    },
  );
  for (final close in [false, true]) {
    test(
      'managed capture deletes on ${close ? 'destruction' : 'clear'}',
      () async {
        final client = await _client(_DraftTransport());
        final dir = await Directory.systemTemp.createTemp('managed-clear-');
        addTearDown(() async {
          if (await dir.exists()) await dir.delete(recursive: true);
        });
        final file = File('${dir.path}/virtual.txt');
        await file.writeAsString('one');
        final capture = Object();
        final lease = AttachmentFileLease(
          dispose: () async {
            await dir.delete(recursive: true);
          },
        )..retain(capture);
        final owner = client.drafts.attachments;
        await owner.admitNewThread(
          workspaceId: _project.id,
          mode: ThreadModeId.auto,
          sources: [AttachmentSource.localFile(file.path, lease: lease)],
        );
        await lease.release(capture);
        if (close) {
          await owner.close();
        } else {
          await client.drafts.startDraft.discard();
        }
        expect(await dir.exists(), isFalse);
      },
    );
  }
  test(
    'clipboard raw magic determines filename and MIME without RPC',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      for (final sample in <(List<int>, String, String)>[
        ([137, 80, 78, 71, 13, 10, 26, 10], 'png', 'image/png'),
        ([255, 216, 255, 224], 'jpg', 'image/jpeg'),
        ([71, 73, 70, 56, 57, 97], 'gif', 'image/gif'),
        ([82, 73, 70, 70, 0, 0, 0, 0, 87, 69, 66, 80], 'webp', 'image/webp'),
        ([66, 77, 0, 0], 'bmp', 'image/bmp'),
      ]) {
        final bytes = Uint8List.fromList(sample.$1);
        await client.drafts.attachments.addNewThreadClipboard(
          workspaceId: _project.id,
          mode: ThreadModeId.auto,
          pngBytes: bytes,
        );
        final ref = client.drafts.attachments.state
            .newThread(_project.id)
            .attachments
            .last;
        expect(ref.filename, 'clipboard-image.${sample.$2}');
        expect(ref.mediaType, sample.$3);
        expect(await (ref.source as SavedDraftAttachmentSource).read(), bytes);
      }
      expect(transport.attachmentRpcCalls, 0);
    },
  );

  test(
    'saved draft attachments are reusable without formal attachment RPCs',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      final attachments = client.drafts.attachments;
      await attachments.admitNewThread(
        workspaceId: _project.id,
        mode: ThreadModeId.auto,
        sources: const [
          AttachmentSource.localFile('/missing/huge-video.mp4'),
          AttachmentSource.remoteUrl('https://example.invalid/resource.bin'),
        ],
      );
      final bytes = Uint8List.fromList([0, 1, 2]);
      await attachments.addNewThreadClipboard(
        workspaceId: _project.id,
        mode: ThreadModeId.auto,
        pngBytes: bytes,
      );
      final refs = attachments.state.newThread(_project.id).attachments;
      expect(refs.map((item) => item.filename), [
        'huge-video.mp4',
        'resource.bin',
        'clipboard-image.bin',
      ]);
      expect(refs.first.source, isA<SavedDraftAttachmentSource>());
      expect(
        await (refs.last.source as SavedDraftAttachmentSource).read(),
        bytes,
      );
      expect(transport.attachmentRpcCalls, 0);
      expect(transport.attachmentRpcCalls, 0);
      await attachments.removeNewThreadDraft(_project.id, refs.first.id);
      expect(
        attachments.state.newThread(_project.id).attachments,
        hasLength(2),
      );
      expect(transport.attachmentRpcCalls, 0);
    },
  );

  test(
    'pre-dispatch input and storage evidence survives until receipt',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread');
      owner.updateDraft('evidence before receipt');
      final submitting = owner.submit();
      final input = await transport.promptEntered.future;
      final operation = client.mutations.lookup(OperationId(input.inputId))!;
      final feed = await scriptedConversationFeed('thread');
      await feed.deliver(
        ConversationInputPresented(inputId: input.inputId, itemId: 'msg:1'),
      );
      await transport.emitTurn(
        _inputTurn(
          input.inputId,
          const CompletedStudioTurnState(
            startedAt: 1,
            completedAt: 2,
            completion: StudioTurnCompletion.normal,
          ),
        ),
      );
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace(revision: 2));
      await client.conversations
          .session('thread')
          .deliverNotification(
            const ThreadNotificationFrame(
              threadId: 'thread',
              revision: 3,
              baseRevision: 2,
              epoch: 1,
              update: ThreadStorageUpdate(
                storage: ThreadStorageStateView(durableSequence: 7),
              ),
            ),
          );
      expect(operation.state.value.receipt, isNull);
      expect(
        operation.state.value.durable,
        isFalse,
        reason: 'Evidence alone is not backend acceptance',
      );
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: input.inputId,
          cursor: 7,
        ),
      );
      await submitting;
      expect(operation.state.value.observed, isTrue);
      expect(operation.state.value.effective, isTrue);
      expect(operation.state.value.durable, isTrue);
      expect(owner.state.draft, isEmpty);
      await _close(client, transport);
    },
  );

  test(
    'first input stays frozen until the exact reply and stream settle',
    () async {
      final transport = _DraftTransport()..startCancelGate = Completer<void>();
      final client = await _client(transport);
      final owner = client.drafts.startDraft;
      owner.updateDraft(_project.id, 'new input');
      final submission = owner.submit(_project.id);
      final request = await transport.startEntered.future;
      final opened = transport.startRequests.single;
      expect(owner.state.frozen, isTrue);
      transport.startReply.complete(
        StartNewThreadResult(
          thread: _thread(opened.threadId),
          receipt: SubmitPromptReceipt(
            threadId: opened.threadId,
            inputId: request.input.inputId,
            cursor: 8,
          ),
        ),
      );
      await Future<void>.delayed(Duration.zero);
      expect(client.selection.state.selectedThreadId, isNull);
      transport.startCancelGate!.complete();
      expect(await submission, isTrue);
      expect(client.selection.state.selectedThreadId, opened.threadId);
      expect(owner.state.frozen, isFalse);
      await _close(client, transport);
    },
  );

  test(
    'mismatched first input receipt cannot clear the draft or open a thread',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      final owner = client.drafts.startDraft;
      owner.updateDraft(_project.id, 'keep mismatched receipt draft');
      final submission = owner.submit(_project.id);
      await transport.startEntered.future;
      final request = transport.startRequests.single;
      transport.startReply.complete(
        StartNewThreadResult(
          thread: _thread(request.threadId),
          receipt: SubmitPromptReceipt(
            threadId: request.threadId,
            inputId: 'another-operation',
            cursor: 8,
          ),
        ),
      );
      expect(await submission, isFalse);
      expect(owner.state.frozen, isTrue);
      expect(owner.state.project.text, 'keep mismatched receipt draft');
      expect(client.selection.state.selectedThreadId, isNull);
      await _close(client, transport);
    },
  );

  test('conflicting registered input identities after acceptance are sync failures, not rejection', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')
      ..updateDraft('keep conflicting submission');
    final submitting = owner.submit();
    final input = await transport.promptEntered.future;
    var seq = 1;
    for (final id in ['turn', 'conflicting-turn']) {
      await transport.emitTurn(
        _inputTurn(
          input.inputId,
          const CompletedStudioTurnState(
            startedAt: 1,
            completedAt: 2,
            completion: StudioTurnCompletion.normal,
          ),
          turnId: id,
          revision: ++seq,
        ),
      );
    }
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 7,
      ),
    );
    await submitting;
    final operation = client.mutations
        .lookup(OperationId(input.inputId))!
        .state
        .value;
    expect(operation.phase, OperationPhase.syncFailed);
    expect(operation.receipt, isNotNull);
    expect(operation.durable, isFalse);
    expect(owner.state.draft, isEmpty);
    expect(owner.submissions.value.single.text, 'keep conflicting submission');
    await _close(client, transport);
  });

  test('known rejection cancels pre-registered input evidence', () async {
    final transport = _DraftTransport()..promptFailure = _knownPromptRejection;
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')
      ..updateDraft('prepare failure');
    await owner.submit();
    expect(transport.promptCalls, 1);
    expect(client.mutations.operations.single.phase, OperationPhase.rejected);
    expect(owner.state.draft, isEmpty);
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.failed,
    );
    expect(owner.submissions.value.single.error, same(_knownPromptRejection));
    await _close(client, transport);
  });

  test('synchronous composer notification reuses submission and close cancels before dispatch', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')..updateDraft('reentrant');
    Future<void>? nested;
    Future<void>? closing;
    final watch = owner.submissions.watch((submissions) {
      if (submissions.isNotEmpty && nested == null) {
        nested = owner.submit();
        closing = owner.close();
      }
    });
    final submission = owner.submit();
    expect(nested, isNotNull);
    expect(identical(nested, submission), isFalse);
    await submission;
    await closing;
    expect(transport.promptCalls, 0);
    expect(client.mutations.operations.single.phase, OperationPhase.rejected);
    watch.cancel();
    await _close(client, transport);
  });

  test('synchronous command notification reuses submission and close joins the one actual RPC', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')..updateDraft('one RPC');
    Future<void>? nested;
    Future<void>? closing;
    var closed = false;
    final watch = client.threadCommands.source.watch((state) {
      if (state.commands['submit:thread']?.phase == CommandPhase.pending &&
          nested == null) {
        nested = owner.submit();
        closing = owner.close().then((_) {
          closed = true;
        });
      }
    });
    final submission = owner.submit();
    final input = await transport.promptEntered.future;
    expect(nested, isNotNull);
    expect(identical(nested, submission), isFalse);
    expect(transport.promptCalls, 1);
    expect(closed, isFalse);
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 7,
      ),
    );
    await submission;
    await closing;
    expect(closed, isTrue);
    expect(transport.promptCalls, 1);
    expect(
      client.mutations.lookup(OperationId(input.inputId))!.state.value.receipt,
      isNotNull,
    );
    watch.cancel();
    await _close(client, transport);
  });

  test('new-thread synchronous notification rejects reentrant submission and close joins preparation', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'one new-thread preparation');
    Future<bool>? nested;
    Future<void>? closing;
    var closed = false;
    final watch = owner.source.watch((state) {
      if (state.submitting && nested == null) {
        nested = owner.submit(_project.id);
        closing = owner.close().then((_) {
          closed = true;
        });
      }
    });
    final submission = owner.submit(_project.id);
    expect(nested, isNotNull);
    expect(closed, isFalse, reason: 'Close joins the registered preparation');
    expect(await nested, isFalse);
    expect(await submission, isFalse);
    await closing;
    expect(closed, isTrue);
    expect(transport.startCalls, 0);
    expect(owner.state.project.text, 'one new-thread preparation');
    expect(owner.submissions.value, isEmpty);
    watch.cancel();
    await _close(client, transport);
  });

  test(
    'cold prompt admission reads metadata without opening content',
    () async {
      final transport = _DraftTransport()
        ..seedThread(_row('cold-root'))
        ..seedThread(_row('cold-child', 'cold-root'));
      final client = await _client(transport);
      addTearDown(() => _close(client, transport));
      const input = StudioPromptInput(
        inputId: 'cold-input',
        text: 'new task',
        attachments: [],
      );
      for (final id in ['cold-child', 'missing']) {
        await expectLater(
          client.threadCommands.submitComposer(
            id,
            input,
            expectedModelRouteRevision: 1,
          ),
          throwsA(isA<SubmissionNotSent>()),
        );
        expect(transport.promptCalls, 0);
        expect(client.conversations.existingSession(id), isNull);
      }
      expect(client.threadDirectory.observedThread('cold-root'), isNull);
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'cold-root',
          inputId: input.inputId,
          cursor: 7,
        ),
      );
      final receipt = await client.threadCommands.submitComposer(
        'cold-root',
        input,
        expectedModelRouteRevision: 1,
      );
      expect(receipt.threadId, 'cold-root');
      expect(transport.promptCalls, 1);
      expect(client.conversations.existingSession('cold-root'), isNull);
    },
  );

  test('child conversation is read-only before submission preparation or attachment admission', () async {
    final transport = _DraftTransport();
    transport.seedThread(_row('thread', 'parent'));
    final client = await _client(transport);
    await client.conversations
        .session('thread')
        .deliverWorkspace(_workspace(thread: _thread('thread', 'parent')));
    final owner = client.drafts.composer('thread');
    owner.updateDraft('  子会话只读\n');
    await owner.submit();
    await owner.addLocalAttachments(['/child.bin']);
    expect(transport.promptCalls, 0);
    expect(transport.attachmentRpcCalls, 0);
    expect(owner.state.draft, '  子会话只读\n');
    expect(owner.state.attachments, isEmpty);
    expect(owner.state.isSubmissionPending, isFalse);
    expect(owner.state.error, isNotNull);
    expect(client.mutations.operations, isEmpty);
    await _close(client, transport);
  });

  test('Recovery failure display requires a complete canonical owner', () {
    StudioFailure failureWith(Map<String, Object?> fields) => StudioFailure(
      code: StudioFailureCode.permissionDenied,
      message: 'Original diagnostic must remain',
      retryable: false,
      correlationId: 'recovery-owner-validation',
      detailsJson: jsonEncode({'kind': 'recovery', ...fields}),
    );

    final validThreadOnly = failureWith({
      'issueId': 'thread-only',
      'scope': 'thread',
      'owner': {'scope': 'thread', 'id': 'child'},
      'category': 'repository',
      'impact': 'executionBlocked',
      'workspaceId': null,
      'threadId': 'child',
      'detail': 'The child worktree is unavailable',
      'availableActions': [],
    });
    final decoded = recoveryIssueFromFailure(validThreadOnly);
    expect(decoded?.scope, RecoveryIssueScope.thread);
    expect(decoded?.workspaceId, isNull);
    expect(decoded?.threadId, 'child');

    final malformedDetails = <Map<String, Object?>>[
      {
        'issueId': 'missing-thread',
        'scope': 'thread',
        'owner': {'scope': 'thread', 'id': null},
        'category': 'repository',
        'impact': 'executionBlocked',
        'workspaceId': null,
        'detail': 'Partial diagnosis',
        'availableActions': [],
      },
      {
        'issueId': 'blank-thread',
        'scope': 'thread',
        'owner': {'scope': 'thread', 'id': '  '},
        'category': 'repository',
        'impact': 'executionBlocked',
        'workspaceId': null,
        'threadId': '  ',
        'detail': 'Partial diagnosis',
        'availableActions': [],
      },
      {
        'issueId': 'missing-project',
        'scope': 'project',
        'owner': {'scope': 'project', 'id': null},
        'category': 'repository',
        'impact': 'executionBlocked',
        'workspaceId': null,
        'threadId': null,
        'detail': 'Partial diagnosis',
        'availableActions': [],
      },
      {
        'issueId': 'wrong-project-type',
        'scope': 'project',
        'owner': {'scope': 'project', 'id': 17},
        'category': 'repository',
        'impact': 'executionBlocked',
        'workspaceId': 17,
        'threadId': null,
        'detail': 'Partial diagnosis',
        'availableActions': [],
      },
      {
        'issueId': 'mismatched-owner',
        'scope': 'thread',
        'owner': {'scope': 'thread', 'id': 'another-thread'},
        'category': 'repository',
        'impact': 'executionBlocked',
        'workspaceId': null,
        'threadId': 'child',
        'detail': 'Partial diagnosis',
        'availableActions': [],
      },
      {
        'issueId': 'unknown-impact',
        'scope': 'thread',
        'owner': {'scope': 'thread', 'id': 'child'},
        'category': 'repository',
        'impact': 'futureImpact',
        'workspaceId': null,
        'threadId': 'child',
        'detail': 'Partial diagnosis',
        'availableActions': [],
      },
      {
        'issueId': 'unknown-action',
        'scope': 'thread',
        'owner': {'scope': 'thread', 'id': 'child'},
        'category': 'repository',
        'impact': 'executionBlocked',
        'workspaceId': null,
        'threadId': 'child',
        'detail': 'Partial diagnosis',
        'availableActions': ['removeProject'],
      },
    ];
    for (final details in malformedDetails) {
      final failure = failureWith(details);
      expect(recoveryIssueFromFailure(failure), isNull);
      expect(failure.message, 'Original diagnostic must remain');
    }
  });

  test('actual composer preserves revision 9 text and attachments after revision 8 ACK', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final session = client.conversations.session('thread');
    await session.deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('  submitted text\n');
    await owner.addLocalAttachments(['/first.bin']);
    final submitted = owner.submit();
    final input = await transport.promptEntered.future;

    owner.updateDraft('new text typed during submission');
    await owner.addLocalAttachments(['/second.bin']);
    final queued = StudioTurnView(
      inputId: input.inputId,
      turnId: 'turn',
      threadId: 'thread',
      revision: 1,
      state: const QueuedStudioTurnState(queuedAt: 1),
      updatedAt: DateTime.utc(2026),
    );
    // Frame arrives before the command receipt. Atomic watchLatest must see it.
    await session.deliverWorkspace(_workspace(revision: 2, turn: queued));
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 7,
      ),
    );
    await submitted;

    expect(input.text, '  submitted text\n');
    expect(transport.promptRouteRevision, 1);
    expect(input.attachmentIds.toList(), ['attachment-1-0']);
    expect(owner.state.draft, 'new text typed during submission');
    expect(owner.state.attachments.map((item) => item.id), ['attachment-2-0']);
    expect(owner.state.isSubmissionPending, isFalse);
    expect(transport.attachmentRpcCalls, 0);
    final operation = client.mutations.operations.single;
    expect(operation.observed, isTrue);
    expect(
      operation.effective,
      isFalse,
      reason: 'Queued input is not effective',
    );
    expect(operation.durable, isFalse);

    await session.deliverWorkspace(
      _workspace(
        revision: 3,
        turn: StudioTurnView(
          inputId: input.inputId,
          turnId: 'turn',
          threadId: 'thread',
          revision: 2,
          state: const RunningStudioTurnState(
            startedAt: 2,
            activity: StudioTurnActivity.thinking,
          ),
          updatedAt: DateTime.utc(2026),
        ),
      ),
    );
    expect(client.mutations.operations.single.effective, isTrue);
    expect(client.mutations.operations.single.durable, isFalse);
    await owner.discard();
    expect(transport.attachmentRpcCalls, 0);
    await _close(client, transport);
  });

  test('composer submission is immediately observable and presented identity cannot be revived', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')
      ..updateDraft('frozen before wait');
    await owner.addLocalAttachments(['/frozen.bin']);
    final submission = owner.submit();

    final sending = owner.submissions.value.single;
    expect(sending.phase, ComposerSubmissionPhase.sending);
    expect(sending.text, 'frozen before wait');
    expect(sending.attachments.single.id, 'attachment-1-0');

    owner
      ..updateDraft('new editable draft')
      ..markInputsPresented([sending.inputId]);
    expect(owner.submissions.value, isEmpty);
    final input = await transport.promptEntered.future;
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 9,
      ),
    );
    await submission;
    expect(owner.state.draft, 'new editable draft');
    expect(owner.submissions.value, isEmpty);
    await _close(client, transport);
  });

  test(
    'accepted echo survives draft reset until its input is presented',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread')
        ..updateDraft('received input');
      final submission = owner.submit();
      final input = await transport.promptEntered.future;
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: input.inputId,
          cursor: 10,
        ),
      );
      await submission;

      expect(owner.state.draft, isEmpty);
      expect(owner.submissions.value.single.inputId, input.inputId);
      expect(
        owner.submissions.value.single.phase,
        ComposerSubmissionPhase.accepted,
      );
      owner.markInputsPresented([input.inputId]);
      expect(owner.submissions.value, isEmpty);
      await _close(client, transport);
    },
  );

  test(
    'attachment-only composer submission publishes frozen attachment echo',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread');
      await owner.addLocalAttachments(['/image.png']);
      final submission = owner.submit();
      final echo = owner.submissions.value.single;
      expect(echo.text, isEmpty);
      expect(echo.attachments.single.id, 'attachment-1-0');
      owner.markInputsPresented([echo.inputId]);
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: echo.inputId,
          cursor: 11,
        ),
      );
      await submission;
      expect(owner.submissions.value, isEmpty);
      await _close(client, transport);
    },
  );

  test('synchronous composer reentry cannot replace the frozen attachment snapshot', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')..updateDraft('frozen text');
    await owner.addLocalAttachments(['/frozen.bin']);
    final reentrant = owner.submissions.watch((submissions) {
      if (submissions.isNotEmpty &&
          submissions.single.phase == ComposerSubmissionPhase.sending) {
        owner.updateDraft('synchronous reentrant edit');
      }
    });

    final submission = owner.submit();
    final frozen = owner.submissions.value.single;
    expect(owner.state.draft, 'synchronous reentrant edit');
    expect(frozen.text, 'frozen text');
    expect(frozen.attachments.single.id, 'attachment-1-0');

    final input = await transport.promptEntered.future;
    expect(input.text, frozen.text);
    expect(input.attachmentIds.toList(), [frozen.attachments.single.id]);
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 12,
      ),
    );
    await submission;
    expect(
      identical(
        owner.submissions.value.single.attachments.single,
        frozen.attachments.single,
      ),
      isTrue,
      reason:
          'Advancing phase reuses the frozen attachment and preview snapshot',
    );
    reentrant.cancel();
    await _close(client, transport);
  });

  test('composer submission preview bytes are isolated and read-only', () {
    final original = Uint8List.fromList([1, 2, 3]);
    final submission = ComposerSubmission(
      inputId: 'input',
      text: 'preview',
      attachments: [
        AttachmentRef(
          source: const AttachmentSource.localFile('/fixture/file.png'),
          id: 'attachment',
          modality: AttachmentModalityView.image,
          mediaType: 'image/png',
          filename: 'image.png',
          byteSize: original.length,
          previewBytes: original,
        ),
      ],
      phase: ComposerSubmissionPhase.sending,
    );
    original[0] = 9;
    final preview = submission.attachments.single.previewBytes!;
    expect(preview, [1, 2, 3]);
    expect(() => preview[0] = 7, throwsUnsupportedError);
  });

  test('failed composer echo owns its attachment and retry does not overwrite a new draft', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')
      ..updateDraft('frozen request')
      ..updateSessionReferences([_reference]);
    await owner.addLocalAttachments(['/retry-owned.bin']);
    transport.promptFailure = _knownPromptRejection;
    final first = owner.submit();
    expect(owner.state.draft, isEmpty);
    expect(owner.state.attachments, isEmpty);
    expect(owner.state.sessionReferences, isEmpty);
    final sending = owner.submissions.value.single;
    expect(sending.text, 'frozen request');
    expect(sending.attachments.single.id, 'attachment-1-0');
    owner.updateDraft('new editor text');
    owner.updateSessionReferences([_nextReference]);
    await first;
    transport.promptFailure = null;
    final failed = owner.submissions.value.single;
    expect(failed.phase, ComposerSubmissionPhase.failed);
    expect(failed.error, same(_knownPromptRejection));
    expect(owner.state.draft, 'new editor text');
    expect(owner.state.sessionReferences, [_nextReference]);

    final retry = owner.retrySubmission(failed.inputId);
    final input = await transport.promptEntered.future;
    expect(input.inputId, isNot(failed.inputId));
    expect(input.text, 'frozen request');
    expect(input.sessionReferences, [_reference]);
    expect(failed.sessionReferences, [_reference]);
    expect(input.attachmentIds.toList(), ['attachment-1-0']);
    expect(owner.state.draft, 'new editor text');
    expect(owner.state.sessionReferences, [_nextReference]);
    expect(owner.submissions.value.single.inputId, input.inputId);
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 13,
      ),
    );
    await retry;
    expect(owner.state.draft, 'new editor text');
    expect(owner.state.sessionReferences, [_nextReference]);
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.accepted,
    );
    await _close(client, transport);
  });

  test(
    'independent composer drafts submit through the existing lane in order',
    () async {
      final transport = _DraftTransport()
        ..secondPromptReply = Completer<SubmitPromptReceipt>();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread')
        ..updateDraft('first payload')
        ..updateSessionReferences([_reference]);
      await owner.addLocalAttachments(['/first-lane.bin']);
      final first = owner.submit();
      final firstInput = await transport.promptEntered.future;
      expect(firstInput.sessionReferences, [_reference]);

      owner.updateDraft('second payload');
      owner.updateSessionReferences([_nextReference]);
      await owner.addLocalAttachments(['/second-lane.bin']);
      final second = owner.submit();
      expect(owner.state.draft, isEmpty);
      expect(owner.state.sessionReferences, isEmpty);
      expect(transport.promptCalls, 1);
      expect(owner.submissions.value.map((item) => item.text), [
        'first payload',
        'second payload',
      ]);

      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: firstInput.inputId,
          cursor: 20,
        ),
      );
      await first;
      final secondInput = await transport.secondPromptEntered.future;
      expect(secondInput.sessionReferences, [_nextReference]);
      expect(transport.promptInputs.map((item) => item.text), [
        'first payload',
        'second payload',
      ]);
      expect(secondInput.inputId, isNot(firstInput.inputId));
      expect(secondInput.attachmentIds.toList(), ['attachment-2-0']);
      expect(owner.state.draft, isEmpty);
      expect(owner.state.sessionReferences, isEmpty);

      transport.secondPromptReply!.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: secondInput.inputId,
          cursor: 21,
        ),
      );
      await second;
      expect(
        owner.submissions.value.map((item) => item.phase),
        everyElement(ComposerSubmissionPhase.accepted),
      );
      await _close(client, transport);
    },
  );

  test(
    'retry reserves the lane before a subsequent independent composer submit',
    () async {
      final transport = _DraftTransport()
        ..secondPromptReply = Completer<SubmitPromptReceipt>();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread')..updateDraft('retry A');
      await owner.addLocalAttachments(['/retry-lane.bin']);
      await _rejectComposerSubmission(owner, transport);
      final failed = owner.submissions.value.single;
      final retry = owner.retrySubmission(failed.inputId);
      owner.updateDraft('independent B');
      final bFuture = owner.submit();
      expect(transport.promptCalls, 1);

      final a = await transport.promptEntered.future;
      expect(a.text, 'retry A');
      transport.promptReply.complete(
        SubmitPromptReceipt(threadId: 'thread', inputId: a.inputId, cursor: 32),
      );
      await retry;
      final b = await transport.secondPromptEntered.future;
      expect(b.text, 'independent B');
      expect(transport.promptInputs.map((input) => input.text), [
        'retry A',
        'retry A',
        'independent B',
      ]);
      transport.secondPromptReply!.complete(
        SubmitPromptReceipt(threadId: 'thread', inputId: b.inputId, cursor: 33),
      );
      await bFuture;
      await _close(client, transport);
    },
  );

  test(
    'a retry reserves its lane position before a later draft submission',
    () async {
      final transport = _DraftTransport()
        ..secondPromptReply = Completer<SubmitPromptReceipt>();
      final client = await _client(transport);
      await client.conversations
          .session('thread')
          .deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread')..updateDraft('retry A');
      await owner.addLocalAttachments(['/retry-lane.bin']);
      await _rejectComposerSubmission(owner, transport);
      final failed = owner.submissions.value.single;
      final retry = owner.retrySubmission(failed.inputId);
      owner.updateDraft('independent B');
      final second = owner.submit();
      expect(transport.promptCalls, 1);
      final a = await transport.promptEntered.future;
      expect(a.text, 'retry A');
      transport.promptReply.complete(
        SubmitPromptReceipt(threadId: 'thread', inputId: a.inputId, cursor: 32),
      );
      await retry;
      final b = await transport.secondPromptEntered.future;
      expect(b.text, 'independent B');
      expect(transport.promptInputs.map((input) => input.text), [
        'retry A',
        'retry A',
        'independent B',
      ]);
      transport.secondPromptReply!.complete(
        SubmitPromptReceipt(threadId: 'thread', inputId: b.inputId, cursor: 33),
      );
      await second;
      await _close(client, transport);
    },
  );

  test('first Native request freezes route and saved attachment without writing settings', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'first request');
    owner.setModelIntent(ThreadModeId.auto, 'account', 'alpha');
    owner.setServiceTierIntent(ThreadModeId.auto, 'priority');
    owner.setEffortIntent(ThreadModeId.auto, 'medium');
    owner.setWorkspaceMode(_project.id, ThreadWorkspaceMode.worktree);
    owner.setDelegationModeOverride(_project.id, DelegationMode.profile);
    owner.setDelegationPreferenceOverride(
      _project.id,
      DelegationPreference.fast,
    );
    await owner.addAttachments(_project.id, [
      const AttachmentSource.localFile('/one.bin'),
    ]);
    final attachmentId = transport.storedDraft!.attachments.single.id;
    final submission = owner.submit(_project.id);
    final request = await transport.startEntered.future;
    owner.updateDraft(_project.id, 'rejected late edit');
    owner.setServiceTierIntent(ThreadModeId.auto, null);
    expect(owner.state.project.text, 'first request');
    expect(owner.state.serviceTierIntents[ThreadModeId.auto.id], 'priority');
    expect(request.input.text, 'first request');
    expect(request.input.attachmentIds, [attachmentId]);
    expect(request.workspaceMode, ThreadWorkspaceMode.worktree.id);
    expect(request.serviceTier, 'priority');
    expect(
      (request.delegationMode, request.delegationPreference),
      (DelegationMode.profile, DelegationPreference.fast),
    );
    expect(
      (request.route.accountId, request.route.modelId, request.route.effort),
      ('account', 'alpha', 'medium'),
    );
    final thread = _thread(transport.startRequests.single.threadId);
    transport.startReply.complete(
      StartNewThreadResult(
        thread: thread,
        receipt: SubmitPromptReceipt(
          threadId: thread.id,
          inputId: request.input.inputId,
          cursor: 4,
        ),
      ),
    );
    expect(await submission, isTrue);
    expect(owner.state.preparations, isEmpty);
    expect(transport.settingsWrites, 0);
    await _close(client, transport);
  });

  test('StartDraft freeze and creation failure preserve mode workspace and delegation context', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final canonical = client.settings.state.canonical!;
    client.settings.merge(
      SettingsStateSnapshot(
        revision: canonical.revision + 1,
        modelCatalogRevision: canonical.modelCatalogRevision,
        modeModelRoutes: [
          ...canonical.modeModelRoutes,
          const ModeModelRouteView(
            modeId: ThreadModeId('mode.custom'),
            accountId: 'account',
            modelId: 'alpha',
            effort: 'medium',
          ),
        ],
        delegation: canonical.delegation,
      ),
    );
    final owner = client.drafts.startDraft;
    owner
      ..updateDraft(_project.id, 'worktree task request')
      ..setMode(_project.id, const ThreadModeId('mode.custom'))
      ..setWorkspaceMode(_project.id, ThreadWorkspaceMode.worktree)
      ..setDelegationModeOverride(_project.id, DelegationMode.profile)
      ..setDelegationPreferenceOverride(
        _project.id,
        DelegationPreference.economy,
      );

    final submitted = owner.submit(_project.id);
    final request = await transport.startEntered.future;
    final duringPreparation = owner.state.forProject(_project.id);
    expect(duringPreparation.text, 'worktree task request');
    expect(duringPreparation.mode, const ThreadModeId('mode.custom'));
    expect(duringPreparation.workspaceMode, ThreadWorkspaceMode.worktree);
    expect(duringPreparation.delegationModeOverride, DelegationMode.profile);
    expect(
      duringPreparation.delegationPreferenceOverride,
      DelegationPreference.economy,
    );
    expect(request.mode, const ThreadModeId('mode.custom'));
    expect(request.workspaceMode, ThreadWorkspaceMode.worktree.id);
    transport.startEvents.add(
      const NewThreadStartFailed(
        StudioFailure(
          code: StudioFailureCode.internal,
          message: 'creation failed after local draft handoff',
          retryable: false,
          correlationId: 'start-context-survives',
        ),
      ),
    );
    expect(await submitted, isFalse);
    final afterFailure = owner.state.forProject(_project.id);
    expect(afterFailure.text, 'worktree task request');
    expect(afterFailure.mode, const ThreadModeId('mode.custom'));
    expect(afterFailure.workspaceMode, ThreadWorkspaceMode.worktree);
    expect(afterFailure.delegationModeOverride, DelegationMode.profile);
    expect(
      afterFailure.delegationPreferenceOverride,
      DelegationPreference.economy,
    );
    expect(
      owner.submissions.value[_project.id]!.single.text,
      'worktree task request',
    );
    await owner.removeSubmission(
      _project.id,
      owner.submissions.value[_project.id]!.single.inputId,
    );
    await _close(client, transport);
  });

  test('StartDraft frozen text and failed creation preserve non-default selections', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final canonical = client.settings.state.canonical!;
    client.settings.merge(
      SettingsStateSnapshot(
        revision: canonical.revision + 1,
        modelCatalogRevision: canonical.modelCatalogRevision,
        modeModelRoutes: [
          ...canonical.modeModelRoutes,
          const ModeModelRouteView(
            modeId: ThreadModeId('mode.custom'),
            accountId: 'account',
            modelId: 'alpha',
            effort: 'medium',
          ),
        ],
        delegation: canonical.delegation,
      ),
    );
    final owner = client.drafts.startDraft;
    owner
      ..updateDraft(_project.id, 'preserve selected context')
      ..setMode(_project.id, const ThreadModeId('mode.custom'))
      ..setWorkspaceMode(_project.id, ThreadWorkspaceMode.worktree)
      ..setDelegationModeOverride(_project.id, DelegationMode.profile)
      ..setDelegationPreferenceOverride(
        _project.id,
        DelegationPreference.economy,
      );

    final submitted = owner.submit(_project.id);
    final request = await transport.startEntered.future;
    final duringPreparation = owner.state.forProject(_project.id);
    expect(duringPreparation.text, 'preserve selected context');
    expect(duringPreparation.mode, const ThreadModeId('mode.custom'));
    expect(duringPreparation.workspaceMode, ThreadWorkspaceMode.worktree);
    expect(duringPreparation.delegationModeOverride, DelegationMode.profile);
    expect(
      duringPreparation.delegationPreferenceOverride,
      DelegationPreference.economy,
    );
    transport.startEvents.add(
      const NewThreadStartFailed(
        StudioFailure(
          code: StudioFailureCode.internal,
          message: 'creation failed after handing off the draft',
          retryable: false,
          correlationId: 'preserve-start-context',
        ),
      ),
    );
    expect(await submitted, isFalse);
    final afterFailure = owner.state.forProject(_project.id);
    expect(afterFailure.text, 'preserve selected context');
    expect(afterFailure.mode, const ThreadModeId('mode.custom'));
    expect(afterFailure.workspaceMode, ThreadWorkspaceMode.worktree);
    expect(afterFailure.delegationModeOverride, DelegationMode.profile);
    expect(
      afterFailure.delegationPreferenceOverride,
      DelegationPreference.economy,
    );
    expect(
      owner.submissions.value[_project.id]!.single.text,
      'preserve selected context',
    );
    expect(request.mode, const ThreadModeId('mode.custom'));
    await owner.removeSubmission(
      _project.id,
      owner.submissions.value[_project.id]!.single.inputId,
    );
    await _close(client, transport);
  });

  test('new Thread completion does not replace a newer A to B to A navigation intent', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    const other = StudioProject(id: 'other', name: 'Other', path: '/other');
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: [_project, other], revision: 2),
    );
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'prepare a session');
    final submitted = owner.submit(_project.id);
    final request = await transport.startEntered.future;
    client.selection.selectProject(other.id);
    client.selection.selectProject(_project.id);
    final thread = _thread('new-thread');
    transport.startReply.complete(
      StartNewThreadResult(
        thread: thread,
        receipt: SubmitPromptReceipt(
          threadId: thread.id,
          inputId: request.input.inputId,
          cursor: 1,
        ),
      ),
    );
    expect(await submitted, isTrue);
    expect(client.selection.state.selectedProjectId, _project.id);
    expect(client.selection.state.selectedThreadId, isNull);
    await _close(client, transport);
  });

  test(
    'standalone preparation adopts its canonical owner and can retry a failure',
    () async {
      final transport = _DraftTransport()
        ..standalonePrepareFailure = StateError('workspace preparation failed');
      final client = await _client(transport);
      const standalone = StudioProject(
        id: 'standalone',
        name: 'Internal owner',
        path: '/documents/anywork',
        kind: WorkspaceKind.standalone,
      );

      await expectLater(
        client.directoryCommands.beginStandaloneThread(),
        throwsA(isA<StateError>()),
      );
      expect(
        client.directoryCommands.state.standalonePreparationError,
        contains('workspace preparation failed'),
      );
      expect(
        client.directoryCommands.state.standalonePreparationInProgress,
        isFalse,
      );
      expect(client.selection.state.selectedProjectId, _project.id);

      transport
        ..standalonePrepareFailure = null
        ..standalonePrepareEntered = Completer<void>()
        ..standalonePrepareReply = Completer<ProjectDirectoryState>();
      final preparing = client.directoryCommands.beginStandaloneThread();
      await transport.standalonePrepareEntered.future;
      transport.standalonePrepareReply.complete(
        ProjectDirectoryState(values: [_project, standalone], revision: 12),
      );
      await preparing;

      expect(transport.standalonePrepareCalls, 2);
      expect(
        transport.startCalls,
        0,
        reason: 'Preparation must not create a Thread',
      );
      expect(client.selection.state.selectedProjectId, standalone.id);
      expect(client.selection.state.selectedThreadId, isNull);
      expect(
        client.drafts.startDraft.state.forProject(standalone.id).workspaceMode,
        ThreadWorkspaceMode.local,
      );
      expect(
        client.project.state.projects?.values
            .singleWhere((project) => project.id == standalone.id)
            .kind,
        WorkspaceKind.standalone,
        reason: 'The versioned canonical directory supplies the owner kind',
      );
      expect(client.project.state.projectRevision, 12);
      expect(client.directoryCommands.state.standalonePreparationError, isNull);
      await _close(client, transport);
    },
  );

  test(
    'late standalone preparation cannot replace a newer direct selection',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      const other = StudioProject(id: 'other', name: 'Other', path: '/other');
      client.project.applyProjectDirectory(
        ProjectDirectoryState(values: [_project, other], revision: 2),
      );
      const standalone = StudioProject(
        id: 'standalone',
        name: 'Internal owner',
        path: '/documents/anywork',
        kind: WorkspaceKind.standalone,
      );

      final preparing = client.directoryCommands.beginStandaloneThread();
      await transport.standalonePrepareEntered.future;
      client.selection.selectProject(other.id);
      transport.standalonePrepareReply.complete(
        ProjectDirectoryState(
          values: [_project, other, standalone],
          revision: 12,
        ),
      );
      await preparing;

      expect(client.selection.state.selectedProjectId, other.id);
      expect(client.selection.state.selectedThreadId, isNull);
      expect(
        client.project.state.projects?.values
            .singleWhere((project) => project.id == standalone.id)
            .kind,
        WorkspaceKind.standalone,
        reason: 'The canonical directory may arrive, but stale navigation cannot select it',
      );
      expect(transport.activateProjectCalls, 0);
      expect(transport.startCalls, 0);
      expect(
        client.directoryCommands.state.standalonePreparationInProgress,
        isFalse,
      );
      await _close(client, transport);
    },
  );

  test(
    'remote project default root selection returns success after committing',
    () async {
      const remote = StudioProject(
        id: 'remote-project',
        name: 'Remote',
        path: '/remote',
        sshAlias: 'remote-alias',
      );
      final transport = _DraftTransport()
        ..directoryThreads.clear()
        ..seedThread(
          SessionDirectoryRow(
            sessionId: 'remote-root',
            agentId: 'remote-root',
            threadId: 'remote-root',
            workspaceId: remote.id,
            title: 'Remote root',
            backend: NativeAgentBackendView(
              config: const NativeAgentConfigView(),
              status: ThreadStatusView.idle,
            ),
            mode: ThreadModeId.auto,
            delegationMode: DelegationMode.profile,
            delegationPreference: DelegationPreference.balanced,
            updatedAt: DateTime.utc(2026),
            workspacePath: remote.path,
          ),
        )
        ..openRemoteProjectReply = (Completer<StudioProject>()
          ..complete(remote));
      final client = await _client(transport);

      final opened = await client.directoryCommands.openRemoteProject(
        'remote-alias',
        remote.path,
      );

      expect(opened, isTrue);
      expect(client.selection.state.selectedProjectId, remote.id);
      expect(client.selection.state.selectedThreadId, 'remote-root');
      expect(transport.openedDirectoryQueries, [
        const DirectoryQuery(workspaceId: 'remote-project'),
      ]);
      await _close(client, transport);
    },
  );

  test(
    'remote project with no root still returns success after project selection',
    () async {
      const remote = StudioProject(
        id: 'empty-remote',
        name: 'Empty remote',
        path: '/empty-remote',
        sshAlias: 'remote-alias',
      );
      final transport = _DraftTransport()
        ..directoryThreads.clear()
        ..openRemoteProjectReply = (Completer<StudioProject>()
          ..complete(remote));
      final client = await _client(transport);

      final opened = await client.directoryCommands.openRemoteProject(
        'remote-alias',
        remote.path,
      );

      expect(opened, isTrue);
      expect(client.selection.state.selectedProjectId, remote.id);
      expect(client.selection.state.selectedThreadId, isNull);
      await _close(client, transport);
    },
  );

  test('late remote metadata is superseded and reports false without overriding selection', () async {
    const other = StudioProject(id: 'other', name: 'Other', path: '/other');
    const remote = StudioProject(
      id: 'project',
      name: 'Project',
      path: '/project',
      sshAlias: 'remote-alias',
    );
    final transport = _DraftTransport()
      ..directoryThreads.clear()
      ..seedThread(_row('a-first'))
      ..seedThread(_row('a-second'))
      ..seedThread(
        SessionDirectoryRow(
          sessionId: 'b-root',
          agentId: 'b-root',
          threadId: 'b-root',
          workspaceId: other.id,
          title: 'Other',
          backend: NativeAgentBackendView(
            config: const NativeAgentConfigView(),
            status: ThreadStatusView.idle,
          ),
          mode: ThreadModeId.auto,
          delegationMode: DelegationMode.profile,
          delegationPreference: DelegationPreference.balanced,
          updatedAt: DateTime.utc(2026),
          workspacePath: other.path,
        ),
      )
      ..openRemoteProjectReply = (Completer<StudioProject>()..complete(remote))
      ..metadataOpenGates['a-first'] = Completer<void>();
    final client = await _client(transport);
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: [_project, other], revision: 2),
    );
    final metadataReadsBeforeNavigation =
        transport.openedMetadataThreadIds.length;

    final openingFirstProject = client.directoryCommands.openRemoteProject(
      'remote-alias',
      remote.path,
    );
    await transport.metadataOpenStarted('a-first');
    final selectingOtherProject = client.directoryCommands.selectProject(
      other.id,
    );
    transport.metadataOpenGates['a-first']!.complete();
    final remoteOpened = await openingFirstProject;
    await selectingOtherProject;

    expect(remoteOpened, isFalse);
    expect(client.selection.state.selectedProjectId, other.id);
    expect(client.selection.state.selectedThreadId, 'b-root');
    expect(
      transport.openedMetadataThreadIds.skip(metadataReadsBeforeNavigation),
      ['a-first', 'b-root'],
    );
    await _close(client, transport);
  });

  test('queued standalone navigation clears preparation when direct selection supersedes it', () async {
    final transport = _DraftTransport()
      ..openProjectEntered = Completer<void>()
      ..openProjectReply = Completer<StudioProject>();
    final client = await _client(transport);
    final opening = client.directoryCommands.openProject('/pending');
    await transport.openProjectEntered!.future;

    final preparing = client.directoryCommands.beginStandaloneThread();
    expect(
      client.directoryCommands.state.standalonePreparationInProgress,
      isTrue,
    );
    client.selection.selectProject(_project.id);
    transport.openProjectReply!.complete(
      const StudioProject(id: 'pending', name: 'Pending', path: '/pending'),
    );
    await Future.wait([opening, preparing]);

    expect(transport.standalonePrepareCalls, 0);
    expect(client.selection.state.selectedProjectId, _project.id);
    expect(
      client.directoryCommands.state.standalonePreparationInProgress,
      isFalse,
    );
    expect(client.directoryCommands.state.standalonePreparationError, isNull);
    await _close(client, transport);
  });

  test('standalone directory receipt rejects an older event and retains the revision-12 owner', () async {
    final transport = _DraftTransport()
      ..activateProjectEntered = Completer<void>()
      ..activateProjectGate = Completer<void>();
    final client = await _client(transport);
    const standalone = StudioProject(
      id: 'standalone',
      name: 'Internal owner',
      path: '/documents/anywork',
      kind: WorkspaceKind.standalone,
    );
    client.channels.observeProjectDirectory();
    await transport.projectDirectoryTopicListening.future;

    final preparing = client.directoryCommands.beginStandaloneThread();
    await transport.standalonePrepareEntered.future;
    transport.standalonePrepareReply.complete(
      ProjectDirectoryState(values: [_project, standalone], revision: 12),
    );
    await transport.activateProjectEntered!.future;
    expect(client.project.state.projectRevision, 12);

    transport.emitProjectDirectory(
      ProjectDirectoryState(values: [_project], revision: 11),
    );
    expect(client.project.state.projectRevision, 12);
    expect(
      client.project.state.projects?.values.any(
        (project) => project.isStandalone,
      ),
      isTrue,
    );

    transport.emitProjectDirectory(
      ProjectDirectoryState(values: [_project, standalone], revision: 12),
    );
    transport.activateProjectGate!.complete();
    await preparing;

    expect(client.project.state.projectRevision, 12);
    expect(client.selection.state.selectedProjectId, standalone.id);
    expect(client.selection.state.selectedThreadId, isNull);
    await _close(client, transport);
  });

  test(
    'standalone draft and Client command cannot admit a worktree mode',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      const standalone = StudioProject(
        id: 'standalone',
        name: 'Internal owner',
        path: '/documents/anywork',
        kind: WorkspaceKind.standalone,
      );
      client.project.applyProjectDirectory(
        ProjectDirectoryState(values: [_project, standalone], revision: 2),
      );
      client.selection.selectProject(standalone.id);
      client.drafts.startDraft.setWorkspaceMode(
        standalone.id,
        ThreadWorkspaceMode.worktree,
      );
      expect(
        client.drafts.startDraft.state.forProject(standalone.id).workspaceMode,
        ThreadWorkspaceMode.local,
      );

      await expectLater(
        client.threadCommands.submitNewThread(
          workspaceId: standalone.id,
          input: const StudioPromptInput(
            inputId: 'standalone-worktree',
            text: 'must not enter a worktree',
            attachments: [],
          ),
          mode: ThreadModeId.auto,
          workspaceMode: 'worktree',
          route: const ModeModelRouteView(
            modeId: ThreadModeId.auto,
            accountId: 'account',
            modelId: 'alpha',
            effort: 'medium',
          ),
          delegationMode: DelegationMode.automatic,
          delegationPreference: DelegationPreference.balanced,
          onProgress: (_) {},
        ),
        throwsA(
          isA<SubmissionNotSent>().having(
            (failure) => failure.error,
            'rejection reason',
            isA<StateError>(),
          ),
        ),
      );
      expect(transport.startCalls, 0);
      await _close(client, transport);
    },
  );

  test('definite preparation failure retains the failed stage, frozen input and attachments', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'first request');
    await client.drafts.attachments.admitNewThread(
      workspaceId: _project.id,
      mode: ThreadModeId.auto,
      sources: [const AttachmentSource.localFile('/one.bin')],
    );
    final submitted = owner.submit(_project.id);
    final request = await transport.startEntered.future;
    final observed = owner.source.waitFor(
      (value) =>
          value.preparations[_project.id]?.progress?.stage ==
          ThreadPreparationStage.creatingWorktree,
    );
    transport.startEvents.add(
      NewThreadStartProgress(
        ThreadPreparationProgress(
          workspaceId: _project.id,
          inputId: request.input.inputId,
          stage: ThreadPreparationStage.creatingWorktree,
          workspacePath: '/isolated/worktree',
        ),
      ),
    );
    await observed;
    owner.updateDraft(_project.id, 'newer request');
    const failure = StudioFailure(
      code: StudioFailureCode.internal,
      message: 'checkout failed',
      retryable: false,
      correlationId: 'preparation-failure',
    );
    transport.startEvents.add(const NewThreadStartFailed(failure));
    expect(await submitted, isFalse);
    final preparation = owner.state.preparations[_project.id]!;
    expect(preparation.phase, NewThreadPreparationPhase.failed);
    expect(
      preparation.progress?.stage,
      ThreadPreparationStage.creatingWorktree,
    );
    expect(preparation.failure, same(failure));
    expect(owner.state.forProject(_project.id).text, 'first request');
    expect(
      owner.submissions.value[_project.id]!.single.attachments.single.id,
      request.input.attachmentIds.single,
    );
    expect(owner.state.frozen, isFalse);
    transport.startEvents.add(
      NewThreadStartProgress(
        ThreadPreparationProgress(
          workspaceId: _project.id,
          inputId: request.input.inputId,
          stage: ThreadPreparationStage.submittingPrompt,
        ),
      ),
    );
    await transport.startEvents.close();
    expect(
      owner.state.preparations[_project.id],
      same(preparation),
      reason: 'late progress cannot revive a terminal operation',
    );
    await owner.removeSubmission(
      _project.id,
      owner.submissions.value[_project.id]!.single.inputId,
    );
    await client.drafts.startDraft.discard();
    expect(transport.attachmentRpcCalls, 0);
    await _close(client, transport);
  });

  test('EOF without a creation outcome remains unknown and never automatically resubmits', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'do not duplicate this request');
    final submitted = owner.submit(_project.id);
    await transport.startEntered.future;
    await transport.startEvents.close();
    expect(await submitted, isFalse);
    expect(
      owner.state.preparations[_project.id]?.phase,
      NewThreadPreparationPhase.unknownOutcome,
    );
    expect(owner.state.frozen, isTrue);
    expect(await owner.submit(_project.id), isFalse);
    expect(transport.startCalls, 1);
    expect(
      owner.state.forProject(_project.id).text,
      'do not duplicate this request',
    );
    expect(
      owner.submissions.value[_project.id]!.single.phase,
      ComposerSubmissionPhase.unknownOutcome,
    );
    await _close(client, transport);
  });

  test('StartDraft input presentation before creation receipt does not cancel the real receipt', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'presented before create result');
    final submitted = owner.submit(_project.id);
    final request = await transport.startEntered.future;

    owner.markInputsPresented([request.input.inputId]);
    expect(owner.submissions.value, isEmpty);
    final thread = _thread(transport.startRequests.single.threadId);
    transport.startReply.complete(
      StartNewThreadResult(
        thread: thread,
        receipt: SubmitPromptReceipt(
          threadId: thread.id,
          inputId: request.input.inputId,
          cursor: 10,
        ),
      ),
    );
    expect(await submitted, isTrue);
    expect(owner.state.frozen, isFalse);
    expect(client.selection.state.selectedThreadId, thread.id);
    expect(owner.submissions.value, isEmpty);
    await _close(client, transport);
  });

  test(
    'stream errors cannot replace the missing typed creation outcome',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      addTearDown(() => _close(client, transport));
      final owner = client.drafts.startDraft;
      owner.updateDraft(_project.id, 'keep an uncertain request');
      final submitted = owner.submit(_project.id);
      await transport.startEntered.future;
      transport.startEvents.addError(
        const StudioFailure(
          code: StudioFailureCode.conflict,
          message: 'the creation stream was interrupted',
          retryable: true,
          correlationId: 'interrupted-start-stream',
        ),
      );
      expect(await submitted, isFalse);
      expect(
        owner.state.preparations[_project.id]?.phase,
        NewThreadPreparationPhase.unknownOutcome,
      );
      expect(owner.state.frozen, isTrue);
      expect(await owner.submit(_project.id), isFalse);
      expect(transport.startCalls, 1);
      expect(
        owner.state.forProject(_project.id).text,
        'keep an uncertain request',
      );
      expect(
        owner.submissions.value[_project.id]!.single.text,
        'keep an uncertain request',
      );
      await transport.startEvents.close();
    },
  );

  test('closing the start owner joins its creation while ignoring later display updates', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'prepare before close');
    final submitted = owner.submit(_project.id);
    final request = await transport.startEntered.future;
    var closed = false;
    final closing = owner.close().then((_) => closed = true);
    expect(closed, isFalse);
    final before = owner.state;
    final thread = _thread('new-thread');
    transport.startEvents.add(
      NewThreadStartProgress(
        ThreadPreparationProgress(
          workspaceId: _project.id,
          inputId: request.input.inputId,
          stage: ThreadPreparationStage.initializingSession,
        ),
      ),
    );
    transport.startReply.complete(
      StartNewThreadResult(
        thread: thread,
        receipt: SubmitPromptReceipt(
          threadId: thread.id,
          inputId: request.input.inputId,
          cursor: 1,
        ),
      ),
    );
    expect(await submitted, isTrue);
    await closing;
    expect(closed, isTrue);
    expect(owner.state, same(before));
    await _close(client, transport);
  });

  test(
    'storage durability advances independently of presentation and turn state',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      final session = client.conversations.session('thread');
      await session.deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread');
      owner.updateDraft('durable input');
      final submission = owner.submit();
      final input = await transport.promptEntered.future;
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: input.inputId,
          cursor: 7,
        ),
      );
      await submission;
      final operation = client.mutations.lookup(OperationId(input.inputId))!;
      expect(operation.state.value.observed, isFalse);
      expect(operation.state.value.effective, isFalse);
      expect(operation.state.value.durable, isFalse);
      owner.markInputsPresented([input.inputId]);
      expect(owner.submissions.value, isEmpty);
      await session.deliverWorkspace(
        _workspace(
          revision: 2,
          turn: StudioTurnView(
            inputId: input.inputId,
            turnId: 'turn',
            threadId: 'thread',
            revision: 1,
            state: const RunningStudioTurnState(
              startedAt: 1,
              activity: StudioTurnActivity.thinking,
            ),
            updatedAt: DateTime.utc(2026),
          ),
        ),
      );
      expect(operation.state.value.observed, isTrue);
      expect(operation.state.value.effective, isTrue);
      expect(operation.state.value.durable, isFalse);
      await session.deliverNotification(
        const ThreadNotificationFrame(
          threadId: 'thread',
          revision: 3,
          baseRevision: 2,
          epoch: 1,
          update: ThreadStorageUpdate(
            storage: ThreadStorageStateView(durableSequence: 6),
          ),
        ),
      );
      expect(operation.state.value.durable, isFalse);
      await session.deliverNotification(
        const ThreadNotificationFrame(
          threadId: 'thread',
          revision: 4,
          baseRevision: 3,
          epoch: 1,
          update: ThreadStorageUpdate(
            storage: ThreadStorageStateView(durableSequence: 7),
          ),
        ),
      );
      expect(operation.state.value.durable, isTrue);
      await _close(client, transport);
    },
  );

  test(
    'a disabled account reports the route reason and keeps the unsent draft',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      try {
        const reason = 'Account is disabled';
        await client.conversations
            .session('thread')
            .deliverWorkspace(
              _workspace().copyWith(
                modelRoute: const ThreadModelRouteView(
                  accountId: 'account',
                  modelId: 'alpha',
                  effort: 'high',
                  revision: 1,
                  available: false,
                  unavailableReason: reason,
                ),
              ),
            );
        final composer = client.drafts.composer('thread');
        composer.updateDraft('Keep this draft');
        await composer.submit();
        expect(composer.state.error, contains(reason));
        expect(transport.promptCalls, 0);
        expect(composer.state.draft, 'Keep this draft');
      } finally {
        await _close(client, transport);
      }
    },
  );

  test('actual composer queued submission keeps its frozen route revision and preserves rejected draft', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final session = client.conversations.session('thread');
    await session.deliverWorkspace(
      _workspace().copyWith(runtime: _coldRuntime),
    );
    expect(session.state.runtime!.execution, isNull);
    expect(session.state.modelRoute?.revision, 1);
    const blockerInput = StudioPromptInput(
      inputId: 'earlier-input',
      text: 'earlier command',
      attachments: [],
    );
    final blocker = client.threadCommands.submitComposer(
      'thread',
      blockerInput,
      expectedModelRouteRevision: 1,
    );
    await transport.promptEntered.future;

    final owner = client.drafts.composer('thread');
    owner.updateDraft('draft frozen on route one');
    await owner.addLocalAttachments(['/payload.bin']);
    final queued = owner.submit();
    final changed = _workspace(revision: 2);
    await session.deliverWorkspace(
      changed.copyWith(
        modelRoute: const ThreadModelRouteView(
          accountId: 'account',
          modelId: 'beta',
          effort: 'high',
          revision: 2,
          available: true,
        ),
      ),
    );
    transport.canonicalRouteRevision = 2;
    transport.promptReply.complete(
      const SubmitPromptReceipt(
        threadId: 'thread',
        inputId: 'earlier-input',
        cursor: 1,
      ),
    );
    await blocker;
    await queued;

    expect(transport.submittedRouteRevisions, [
      1,
      1,
    ], reason: 'The command lane must not substitute a later mirror route');
    expect(client.mutations.operations.single.phase, OperationPhase.rejected);
    expect(owner.state.draft, isEmpty);
    expect(owner.submissions.value.single.text, 'draft frozen on route one');
    expect(
      owner.submissions.value.single.attachments.single.id,
      'attachment-1-0',
    );
    expect(transport.attachmentRpcCalls, 0);
    await owner.discard();
    await _close(client, transport);
  });

  test('retiring display observation does not cancel handed-off input or clear a new draft', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('send without display observation');
    await owner.addLocalAttachments(['/payload.bin']);

    final observation = owner.submissions.watch((_) {});
    final submission = owner.submit();
    final echo = owner.submissions.value.single;
    expect(client.mutations.operations.single.target, 'submit:thread');
    expect(owner.state.draft, isEmpty);
    expect(echo.phase, ComposerSubmissionPhase.sending);
    observation.cancel();
    client.conversations.setVisibleThread(null);
    owner.updateDraft('new draft after display retirement');
    await owner.addLocalAttachments(['/new-payload.bin']);
    final input = await transport.promptEntered.future;
    expect(input.inputId, echo.inputId);
    expect(input.text, 'send without display observation');
    expect(input.attachmentIds.toList(), ['attachment-1-0']);
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 3,
      ),
    );
    await submission;
    expect(transport.promptCalls, 1);
    expect(owner.state.draft, 'new draft after display retirement');
    expect(owner.state.attachments.single.id, 'attachment-2-0');
    await _close(client, transport);
  });

  test('a known backend rejection keeps the frozen input retryable', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('retry rejected payload');
    await owner.addLocalAttachments(['/payload.bin']);

    await _rejectComposerSubmission(owner, transport);
    expect(transport.promptCalls, 1);
    expect(
      client.mutations.operations.single.phase,
      isNot(OperationPhase.unknownOutcome),
    );
    expect(owner.state, isA<IdleComposerThreadState>());
    expect(owner.state.draft, isEmpty);
    final failedInputId = owner.submissions.value.single.inputId;
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.failed,
    );
    expect(owner.submissions.value.single.text, 'retry rejected payload');
    expect(
      owner.submissions.value.single.attachments.single.id,
      'attachment-1-0',
    );

    // 草稿没有被永久封住：再次提交可以真正进入后端。
    final submission = owner.retrySubmission(failedInputId);
    final input = await transport.promptEntered.future;
    expect(transport.promptCalls, 2);
    expect(input.attachmentIds.toList(), ['attachment-1-0']);
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 4,
      ),
    );
    await submission;
    expect(owner.state.draft, isEmpty);
    await _close(client, transport);
  });

  test('unknown actual submission retains attachment owner and never automatically replays', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('request with uncertain reply');
    await owner.addLocalAttachments(['/payload.bin']);
    final submission = owner.submit();
    await transport.promptEntered.future;
    final inputId = owner.submissions.value.single.inputId;
    transport.promptReply.completeError(StateError('reply transport closed'));
    await submission;
    expect(owner.submissions.value.single.inputId, inputId);
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.unknownOutcome,
    );
    expect(
      client.mutations.operations.single.phase,
      OperationPhase.unknownOutcome,
    );
    await owner.submit();
    expect(transport.promptCalls, 1);
    await owner.discard();
    expect(
      transport.attachmentRpcCalls,
      0,
      reason: 'Discarding the visible draft cannot release an unknown submission owner',
    );
    await owner.close();
    await _close(client, transport);
  });

  test(
    'sealing attachment admissions preserves frozen submission completion',
    () async {
      final transport = _DraftTransport();
      final client = await _client(transport);
      final session = client.conversations.session('thread');
      await session.deliverWorkspace(_workspace());
      final owner = client.drafts.composer('thread');
      owner.updateDraft('accepted during exit');
      await owner.addLocalAttachments(['/payload.bin']);
      final submission = owner.submit();
      final input = await transport.promptEntered.future;
      await client.drafts.attachments.close();
      await owner.addLocalAttachments(['/forbidden.bin']);
      await owner.addClipboardImage(Uint8List.fromList([1, 2, 3]));
      expect(transport.attachmentRpcCalls, 0);

      await session.deliverWorkspace(
        _workspace(
          revision: 2,
          turn: StudioTurnView(
            inputId: input.inputId,
            turnId: 'turn',
            threadId: 'thread',
            revision: 1,
            state: const QueuedStudioTurnState(queuedAt: 1),
            updatedAt: DateTime.utc(2026),
          ),
        ),
      );
      transport.promptReply.complete(
        SubmitPromptReceipt(
          threadId: 'thread',
          inputId: input.inputId,
          cursor: 2,
        ),
      );
      await submission;
      expect(owner.state.draft, isEmpty);
      expect(owner.state.attachments, isEmpty);
      expect(transport.attachmentRpcCalls, 0);
      await _close(client, transport);
    },
  );

  test('project recovery and exact child issues still permit healthy root selection, history and accepted submit', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    transport
      ..seedThread(_row())
      ..seedThread(_row('child-thread', 'thread'));
    final session = client.conversations.session('thread');
    await session.deliverWorkspace(_workspace());
    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 1,
        values: [
          _recoveryIssue(
            id: 'project-preparation-block',
            scope: RecoveryIssueScope.project,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            detail: 'Project preparation requires recovery, not this healthy Thread',
          ),
          _recoveryIssue(
            id: 'preserved-child-worktree',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.advisory,
            workspaceId: null,
            threadId: 'child-thread',
            availableActions: [RecoveryIssueAction.cleanupWorktree],
            detail: 'Preserved child worktree remains available for review',
          ),
          _recoveryIssue(
            id: 'thread-only-child-execution',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.executionBlocked,
            threadId: 'child-thread',
            availableActions: [RecoveryIssueAction.retry],
            detail:
                'Only the child depends on the unavailable execution resource',
          ),
        ],
      ),
    );

    await client.directoryCommands.selectThread('thread');
    expect(client.selection.state.selectedThreadId, 'thread');
    await client.directoryCommands.openSelectedThread();
    expect(session.isActive, isTrue);
    await client.directoryCommands.resumeThreadHistory('thread', 5);
    expect(transport.resumedThreads, ['thread']);

    final owner = client.drafts.composer('thread');
    owner.updateDraft('submit from a healthy root');
    final submitted = owner.submit();
    final input = await transport.promptEntered.future;
    await session.deliverWorkspace(
      _workspace(
        revision: 2,
        turn: StudioTurnView(
          inputId: input.inputId,
          turnId: 'root-turn',
          threadId: 'thread',
          revision: 1,
          state: const QueuedStudioTurnState(queuedAt: 1),
          updatedAt: DateTime.utc(2026),
        ),
      ),
    );
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 7,
      ),
    );
    await submitted;

    expect(transport.promptCalls, 1);
    expect(input.text, 'submit from a healthy root');
    expect(owner.state.draft, isEmpty);
    expect(owner.state.isSubmissionPending, isFalse);
    expect(
      client.mutations.lookup(OperationId(input.inputId))?.state.value.receipt,
      isNotNull,
      reason:
          'The draft clears only after the actual backend acceptance receipt',
    );

    await client.directoryCommands.retryRecovery();
    expect(transport.recoveryRetryCalls, 1);
    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 3,
        values: [
          _recoveryIssue(
            id: 'project-preparation-block',
            scope: RecoveryIssueScope.project,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            detail: 'Project preparation remains unavailable',
          ),
          _recoveryIssue(
            id: 'thread-only-child-execution',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.executionBlocked,
            threadId: 'child-thread',
            availableActions: [RecoveryIssueAction.retry],
            detail: 'The child cannot execute until recovery completes',
          ),
        ],
      ),
    );
    await expectLater(
      client.threadCommands.compactThread('child-thread'),
      throwsA(
        isA<StudioFailure>()
            .having(
              (failure) => failure.code,
              'code',
              StudioFailureCode.permissionDenied,
            )
            .having(
              (failure) => recoveryIssueFromFailure(failure)?.id,
              'issue id',
              'thread-only-child-execution',
            )
            .having(
              (failure) => recoveryIssueFromFailure(failure)?.workspaceId,
              'optional project id',
              isNull,
            )
            .having(
              (failure) => recoveryIssueFromFailure(failure)?.threadId,
              'canonical thread id',
              'child-thread',
            ),
      ),
    );
    await expectLater(
      client.threadCommands.resolveChildInteraction(
        'thread',
        _childInteractionSummary('child-thread'),
        const UserInputResolutionCommand(answers: []),
      ),
      throwsA(
        isA<StudioFailure>()
            .having(
              (failure) => failure.code,
              'code',
              StudioFailureCode.permissionDenied,
            )
            .having(
              (failure) => recoveryIssueFromFailure(failure)?.id,
              'issue id',
              'thread-only-child-execution',
            ),
      ),
    );
    await client.directoryCommands.selectThread('thread');
    expect(client.selection.state.selectedThreadId, 'thread');
    await _close(client, transport);
  });

  test(
    'start preflight rejection preserves draft and attachment for retry',
    () async {
      for (final scope in [
        RecoveryIssueScope.application,
        RecoveryIssueScope.project,
      ]) {
        final transport = _DraftTransport();
        final client = await _client(transport);
        final owner = client.drafts.startDraft;
        owner.updateDraft(_project.id, 'retry after queued recovery rejection');
        await client.drafts.attachments.admitNewThread(
          workspaceId: _project.id,
          mode: ThreadModeId.auto,
          sources: [const AttachmentSource.localFile('/retry.bin')],
        );
        final attachedId = transport.storedDraft!.attachments.single.id;
        await transport.recovery.publish(
          client,
          RecoveryStateSnapshot(
            revision: 1,
            values: [
              _recoveryIssue(
                id: 'queued-${scope.name}-block',
                scope: scope,
                impact: RecoveryIssueImpact.executionBlocked,
                workspaceId: scope == RecoveryIssueScope.project
                    ? _project.id
                    : null,
                availableActions: [RecoveryIssueAction.retry],
                detail: 'Preparation became blocked while this command waited',
              ),
            ],
          ),
        );
        expect(transport.startCalls, 0);
        expect(await owner.submit(_project.id), isFalse);
        final failedInputId =
            owner.submissions.value[_project.id]!.single.inputId;
        expect(transport.startCalls, 0);
        expect(
          owner.state.preparations[_project.id]?.phase,
          NewThreadPreparationPhase.failed,
          reason:
              'A local preflight rejection is known, not an unknown outcome',
        );
        expect(owner.state.frozen, isFalse);
        expect(
          owner.state.project.text,
          'retry after queued recovery rejection',
        );
        expect(
          owner.submissions.value[_project.id]!.single.text,
          'retry after queued recovery rejection',
        );
        expect(
          owner.submissions.value[_project.id]!.single.attachments.single.id,
          attachedId,
        );

        await transport.recovery.publish(
          client,
          RecoveryStateSnapshot(revision: 2, values: []),
        );
        final retry = owner.retrySubmission(_project.id, failedInputId);
        final request = await transport.startEntered.future;
        expect(transport.startCalls, 1);
        expect(request.input.text, 'retry after queued recovery rejection');
        expect(request.input.attachmentIds.toList(), [attachedId]);
        final thread = _thread(transport.startRequests.single.threadId);
        transport.startReply.complete(
          StartNewThreadResult(
            thread: thread,
            receipt: SubmitPromptReceipt(
              threadId: thread.id,
              inputId: request.input.inputId,
              cursor: 1,
            ),
          ),
        );
        expect(await retry, isTrue);
        expect(owner.state.forProject(_project.id).text, isEmpty);
        await _close(client, transport);
      }
    },
  );

  test('application and project execution blocks preserve navigation but reject new session preparation', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    const otherProject = StudioProject(
      id: 'other-project',
      name: 'Other',
      path: '/other',
    );
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: [_project, otherProject], revision: 2),
    );
    transport
      ..seedThread(_row())
      ..seedThread(_row('affected-thread'));
    final session = client.conversations.session('thread');
    await session.deliverWorkspace(_workspace());
    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 1,
        values: [
          _recoveryIssue(
            id: 'application-execution-pause',
            scope: RecoveryIssueScope.application,
            impact: RecoveryIssueImpact.executionBlocked,
            detail: 'Application execution is paused for every target',
          ),
        ],
      ),
    );

    await client.directoryCommands.selectProject(otherProject.id);
    expect(client.selection.state.selectedProjectId, otherProject.id);
    expect(
      transport.activateProjectCalls,
      0,
      reason: 'Selection is safe navigation; activation performs execution preparation',
    );
    await client.directoryCommands.selectProject(_project.id);
    expect(client.selection.state.selectedProjectId, _project.id);
    expect(transport.activateProjectCalls, 0);
    await client.directoryCommands.openSelectedThread();
    expect(session.isActive, isTrue);
    await expectLater(
      client.threadCommands.compactThread('thread'),
      throwsA(
        isA<StudioFailure>().having(
          (failure) => recoveryIssueFromFailure(failure)?.id,
          'Application owner',
          'application-execution-pause',
        ),
      ),
    );
    expect(transport.compactCalls, 0);

    final owner = client.drafts.startDraft;
    await client.directoryCommands.beginNewThread(workspaceId: _project.id);
    expect(
      transport.standalonePrepareCalls,
      0,
      reason:
          'Project-scoped new sessions must not prepare standalone workspaces',
    );
    owner.updateDraft(_project.id, 'retain under application block');
    await client.drafts.attachments.admitNewThread(
      workspaceId: _project.id,
      mode: ThreadModeId.auto,
      sources: [const AttachmentSource.localFile('/application.bin')],
    );
    expect(await owner.submit(_project.id), isFalse);
    expect(transport.startCalls, 0);
    expect(
      owner.state.forProject(_project.id).text,
      'retain under application block',
    );
    expect(
      client.drafts.attachments.state
          .newThread(_project.id)
          .attachments
          .single
          .id,
      transport.storedDraft!.attachments.single.id,
    );
    expect(
      client.drafts.attachments.state.newThread(_project.id).error,
      contains('application-execution-pause'),
    );
    await client.directoryCommands.retryRecovery();
    expect(
      transport.recoveryRetryCalls,
      1,
      reason: 'An execution blocker must not disable diagnostic recovery retry',
    );
    await client.drafts.startDraft.discard();

    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 3,
        values: [
          _recoveryIssue(
            id: 'project-execution-pause',
            scope: RecoveryIssueScope.project,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            availableActions: [RecoveryIssueAction.retry],
            detail: 'Project helper preparation is unavailable',
          ),
          _recoveryIssue(
            id: 'dependent-thread-execution-pause',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            threadId: 'affected-thread',
            detail: 'This existing Thread still uses the unavailable resource',
          ),
        ],
      ),
    );
    await client.directoryCommands.selectProject(otherProject.id);
    expect(transport.activateProjectCalls, 1);
    await client.directoryCommands.selectProject(_project.id);
    expect(client.selection.state.selectedProjectId, _project.id);
    expect(
      transport.activateProjectCalls,
      1,
      reason:
          'Project execution recovery changes selection without preparing it',
    );
    await client.directoryCommands.beginNewThread(workspaceId: _project.id);
    await client.directoryCommands.resumeThreadHistory('thread', 9);
    expect(transport.resumedThreads, ['thread']);
    await expectLater(
      client.directoryCommands.resumeThreadHistory('affected-thread', 9),
      throwsA(
        isA<StudioFailure>().having(
          (failure) => recoveryIssueFromFailure(failure)?.id,
          'issue id',
          'dependent-thread-execution-pause',
        ),
      ),
    );
    expect(transport.resumedThreads, [
      'thread',
    ], reason: 'Only the precise affected Thread is rejected before transport');

    owner.updateDraft(_project.id, 'retain this new-session request');
    await client.drafts.attachments.admitNewThread(
      workspaceId: _project.id,
      mode: ThreadModeId.auto,
      sources: [const AttachmentSource.localFile('/request.bin')],
    );
    final attachedId = client.drafts.attachments.state
        .newThread(_project.id)
        .attachments
        .single
        .id;
    expect(await owner.submit(_project.id), isFalse);

    expect(
      owner.state.forProject(_project.id).text,
      'retain this new-session request',
    );
    final composer = client.drafts.attachments.state.newThread(_project.id);
    expect(composer.attachments.single.id, attachedId);
    expect(composer.error, contains('project-execution-pause'));
    expect(composer.error, contains('project project'));
    expect(transport.startCalls, 0);
    expect(client.mutations.operations, isEmpty);
    await client.drafts.startDraft.discard();
    await _close(client, transport);
  });

  test('multiple application, project and thread issues select the exact blocking owner and preserve composer state', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    transport.seedThread(_row());
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 1,
        values: [
          _recoveryIssue(
            id: 'application-advisory',
            scope: RecoveryIssueScope.application,
            impact: RecoveryIssueImpact.advisory,
            detail: 'Unrelated application reminder',
          ),
          _recoveryIssue(
            id: 'project-execution-block',
            scope: RecoveryIssueScope.project,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            detail: 'Project worktree preparation is blocked',
          ),
          _recoveryIssue(
            id: 'thread-access-block',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.accessBlocked,
            workspaceId: _project.id,
            threadId: 'thread',
            availableActions: [
              RecoveryIssueAction.retry,
              RecoveryIssueAction.cleanupWorktree,
            ],
            detail: 'The requested thread history cannot be accessed',
          ),
        ],
      ),
    );

    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 2,
        values: [
          _recoveryIssue(
            id: 'project-execution-block',
            scope: RecoveryIssueScope.project,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            detail: 'Project preparation still requires recovery',
          ),
          _recoveryIssue(
            id: 'thread-execution-block',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: null,
            threadId: 'thread',
            detail: 'This Thread actual execution resource blocks continuation',
          ),
        ],
      ),
    );
    await expectLater(
      client.directoryCommands.resumeThreadHistory('thread', 7),
      throwsA(
        isA<StudioFailure>().having(
          (failure) => recoveryIssueFromFailure(failure)?.id,
          'issue id',
          'thread-execution-block',
        ),
      ),
    );
    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 3,
        values: [
          _recoveryIssue(
            id: 'application-advisory',
            scope: RecoveryIssueScope.application,
            impact: RecoveryIssueImpact.advisory,
            detail: 'Unrelated application reminder',
          ),
          _recoveryIssue(
            id: 'project-execution-block',
            scope: RecoveryIssueScope.project,
            impact: RecoveryIssueImpact.executionBlocked,
            workspaceId: _project.id,
            detail: 'Project worktree preparation is blocked',
          ),
          _recoveryIssue(
            id: 'thread-access-block',
            scope: RecoveryIssueScope.thread,
            impact: RecoveryIssueImpact.accessBlocked,
            workspaceId: _project.id,
            threadId: 'thread',
            availableActions: [
              RecoveryIssueAction.retry,
              RecoveryIssueAction.cleanupWorktree,
            ],
            detail: 'The requested thread history cannot be accessed',
          ),
        ],
      ),
    );

    await expectLater(
      client.directoryCommands.selectThread('thread'),
      throwsA(
        isA<StudioFailure>().having(
          (failure) => recoveryIssueFromFailure(failure)?.id,
          'issue id',
          'thread-access-block',
        ),
      ),
    );
    await expectLater(
      client.directoryCommands.restoreThread('thread'),
      throwsA(
        isA<StudioFailure>().having(
          (failure) => recoveryIssueFromFailure(failure)?.id,
          'issue id',
          'thread-access-block',
        ),
      ),
    );
    final owner = client.drafts.composer('thread');
    owner.updateDraft('keep blocked draft');
    await owner.addLocalAttachments(['/blocked.bin']);
    final attachmentIds = owner.state.attachments
        .map((item) => item.id)
        .toList();
    await owner.submit();

    expect(transport.promptCalls, 0);
    expect(owner.state.draft, 'keep blocked draft');
    expect(owner.state.attachments.map((item) => item.id), attachmentIds);
    expect(owner.state.error, contains('thread-access-block'));
    expect(owner.state.error, contains('project project, thread thread'));
    expect(
      owner.state.error,
      contains('The requested thread history cannot be accessed'),
    );
    expect(owner.state.error, contains('retry, cleanupWorktree'));
    expect(client.mutations.operations, isEmpty);

    SubmissionNotSent? notSent;
    try {
      await client.threadCommands.submitComposer(
        'thread',
        const StudioPromptInput(
          inputId: 'blocked-command',
          text: 'must not reach the backend',
          attachments: [],
        ),
        expectedModelRouteRevision: 1,
      );
    } on SubmissionNotSent catch (rejection) {
      notSent = rejection;
    }
    expect(notSent, isNotNull);
    expect(notSent!.error, isA<StudioFailure>());
    final commandFailure = notSent.error as StudioFailure;
    expect(commandFailure.code, StudioFailureCode.permissionDenied);
    final details =
        jsonDecode(commandFailure.detailsJson!) as Map<String, dynamic>;
    expect(details['kind'], 'recovery');
    expect(details['issueId'], 'thread-access-block');
    expect(details['owner'], {'scope': 'thread', 'id': 'thread'});
    expect(details['workspaceId'], _project.id);
    expect(details['threadId'], 'thread');
    expect(
      details['detail'],
      'The requested thread history cannot be accessed',
    );
    expect(details['availableActions'], ['retry', 'cleanupWorktree']);
    expect(transport.promptCalls, 0);
    await owner.discard();
    await _close(client, transport);
  });

  for (final status in [
    ThreadStatusView.closing,
    ThreadStatusView.closed,
    ThreadStatusView.closeFailed,
  ]) {
    test(
      '${status.name} is permanently read-only without consuming the draft or admitting a cold child',
      () async {
        final transport = _DraftTransport();
        final client = await _client(transport);
        transport
          ..emitThread(
            _row().copyWith(
              backend: NativeAgentBackendView(
                config: const NativeAgentConfigView(),
                status: status,
              ),
            ),
            'thread',
            revision: 2,
          )
          ..emitThread(
            _row('closed-child', 'thread').copyWith(
              backend: NativeAgentBackendView(
                config: const NativeAgentConfigView(),
                status: status,
              ),
            ),
            'closed-child',
            revision: 2,
          );
        final session = client.conversations.session('thread');
        await session.deliverWorkspace(
          _workspace(thread: _thread().copyWith(status: status)),
        );
        final owner = client.drafts.composer('thread')
          ..updateDraft('keep the closed Thread draft');
        await owner.addLocalAttachments(['/closed-thread.bin']);
        final attachmentIds = owner.state.attachments
            .map((item) => item.id)
            .toList();
        await owner.submit();
        expect(transport.promptCalls, 0);
        expect(owner.state.draft, isEmpty);
        expect(owner.state.attachments, isEmpty);
        expect(
          owner.submissions.value.single.attachments.map((item) => item.id),
          attachmentIds,
        );
        await expectLater(
          client.threadCommands.submitComposer(
            'thread',
            const StudioPromptInput(
              inputId: 'closed-input',
              text: 'never dispatched',
              attachments: [],
            ),
            expectedModelRouteRevision: 1,
          ),
          throwsA(
            isA<SubmissionNotSent>().having(
              (failure) => (failure.error as StudioFailure).detailsJson,
              'closed reason',
              contains('threadClosed'),
            ),
          ),
        );
        transport.emitThread(_row(), 'thread', revision: 2);
        await Future<void>.delayed(Duration.zero);
        await session.deliverWorkspace(_workspace(revision: 2));
        expect(client.conversations.existingSession('closed-child'), isNull);
        final childMetadata = client.threadDirectory.observeThread(
          'closed-child',
        );
        await childMetadata.state.waitFor((state) => !state.isLoading);
        expect(
          () => client.threadCommands.resolveChildInteraction(
            'thread',
            _childInteractionSummary('closed-child'),
            const UserInputResolutionCommand(answers: []),
          ),
          throwsA(
            isA<StudioFailure>().having(
              (failure) => failure.detailsJson,
              'closed reason',
              contains('threadClosed'),
            ),
          ),
        );
        await childMetadata.release();
        expect(client.conversations.existingSession('closed-child'), isNull);
        expect(client.drafts.existingComposer('closed-child'), isNull);
        await owner.discard();
        await _close(client, transport);
      },
    );
  }

  test('storage continuation failure remains distinct from advisory recovery and preserves attachments', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final storage = ThreadStorageStateView(
      execution: ThreadStorageExecution.paused,
      resumeRequired: true,
      lastError: 'writer flush stalled at sequence 12',
    );
    await client.conversations
        .session('thread')
        .deliverWorkspace(_workspace(storage: storage));
    await transport.recovery.publish(
      client,
      RecoveryStateSnapshot(
        revision: 1,
        values: [
          _recoveryIssue(
            id: 'advisory-note',
            scope: RecoveryIssueScope.application,
            impact: RecoveryIssueImpact.advisory,
          ),
        ],
      ),
    );
    final owner = client.drafts.composer('thread');
    owner.updateDraft('retain while storage is paused');
    await owner.addLocalAttachments(['/storage-blocked.bin']);
    final attachmentId = owner.state.attachments.single.id;
    await owner.submit();

    expect(transport.promptCalls, 0);
    expect(owner.state.draft, 'retain while storage is paused');
    expect(owner.state.attachments.single.id, attachmentId);
    expect(owner.state.error, contains('writer flush stalled at sequence 12'));
    expect(owner.state.error, isNot(contains('advisory-note')));

    SubmissionNotSent? notSent;
    try {
      await client.threadCommands.submitComposer(
        'thread',
        const StudioPromptInput(
          inputId: 'storage-blocked-command',
          text: 'must remain unsubmitted',
          attachments: [],
        ),
        expectedModelRouteRevision: 1,
      );
    } on SubmissionNotSent catch (rejection) {
      notSent = rejection;
    }
    expect(notSent, isNotNull);
    expect(notSent!.error, isA<StudioFailure>());
    final commandFailure = notSent.error as StudioFailure;
    expect(commandFailure.code, StudioFailureCode.storage);
    final details =
        jsonDecode(commandFailure.detailsJson!) as Map<String, dynamic>;
    expect(details['execution'], 'paused');
    expect(details['lastError'], 'writer flush stalled at sequence 12');
    expect(transport.promptCalls, 0);
    await owner.discard();
    await _close(client, transport);
  });

  test('queued storage preflight rejection is known and the frozen composer can retry', () async {
    final transport = _DraftTransport()..compactGate = Completer<void>();
    final client = await _client(transport);
    final session = client.conversations.session('thread');
    await session.deliverWorkspace(_workspace());
    final queuedLaneCommand = client.threadCommands.compactThread(
      'lane-holder',
    );
    await transport.compactEntered.future;

    final owner = client.drafts.composer('thread');
    owner.updateDraft('retry after storage resumes');
    await owner.addLocalAttachments(['/storage-race.bin']);
    final frozenAttachmentId = owner.state.attachments.single.id;
    final submit = owner.submit();
    final pausedStorage = ThreadStorageStateView(
      execution: ThreadStorageExecution.paused,
      resumeRequired: true,
      lastError: 'writer failed while composer command was queued',
    );
    await session.deliverWorkspace(
      _workspace(revision: 2, storage: pausedStorage),
    );

    transport.compactGate!.complete();
    await queuedLaneCommand;
    await submit;
    expect(transport.promptCalls, 0);
    expect(owner.state.draft, isEmpty);
    final failed = owner.submissions.value.single;
    expect(failed.text, 'retry after storage resumes');
    expect(failed.attachments.single.id, frozenAttachmentId);
    expect(failed.phase, ComposerSubmissionPhase.failed);
    expect(failed.error, isA<StudioFailure>());
    expect(
      client.mutations.operations.single.phase,
      OperationPhase.rejected,
      reason: 'A lane-time Client preflight proves the prompt was not sent',
    );

    await session.deliverWorkspace(_workspace(revision: 3));
    final retry = owner.retrySubmission(failed.inputId);
    final input = await transport.promptEntered.future;
    expect(input.text, 'retry after storage resumes');
    expect(input.attachmentIds.toList(), [frozenAttachmentId]);
    expect(transport.promptCalls, 1);
    await session.deliverWorkspace(
      _workspace(
        revision: 4,
        turn: StudioTurnView(
          inputId: input.inputId,
          turnId: 'retried-turn',
          threadId: 'thread',
          revision: 1,
          state: const QueuedStudioTurnState(queuedAt: 1),
          updatedAt: DateTime.utc(2026),
        ),
      ),
    );
    transport.promptReply.complete(
      SubmitPromptReceipt(
        threadId: 'thread',
        inputId: input.inputId,
        cursor: 8,
      ),
    );
    await retry;
    expect(owner.state.draft, isEmpty);
    expect(owner.state.attachments, isEmpty);
    await _close(client, transport);
  });

  test('transport storage failure remains unknown and is not made retryable by local preflight handling', () async {
    final transport = _DraftTransport()
      ..promptFailure = const StudioFailure(
        code: StudioFailureCode.storage,
        message: 'transport reported a storage failure after submission',
        retryable: false,
        correlationId: 'transport-storage-failure',
      );
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('do not duplicate a possibly accepted request');

    await owner.submit();
    expect(transport.promptCalls, 1);
    expect(owner.state.draft, isEmpty);
    expect(
      owner.submissions.value.single.text,
      'do not duplicate a possibly accepted request',
    );
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.unknownOutcome,
    );
    expect(
      client.mutations.operations.single.phase,
      OperationPhase.unknownOutcome,
    );
    await owner.submit();
    expect(transport.promptCalls, 1);
    await owner.discard();
    await _close(client, transport);
  });

  test('a canonical input presentation retires an unknown composer echo without replacing new text', () async {
    final transport = _DraftTransport()
      ..promptFailure = const StudioFailure(
        code: StudioFailureCode.storage,
        message: 'transport outcome unknown',
        retryable: false,
        correlationId: 'presented-unknown-composer',
      );
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread')
      ..updateDraft('unknown frozen text');
    await owner.addLocalAttachments(['/unknown-presented.bin']);
    await owner.submit();
    final unknown = owner.submissions.value.single;
    expect(unknown.phase, ComposerSubmissionPhase.unknownOutcome);

    owner.updateDraft('new local text');
    owner.markInputsPresented([unknown.inputId]);
    await owner.close();
    expect(owner.submissions.value, isEmpty);
    expect(owner.state.draft, 'new local text');
    expect(owner.state.attachments, isEmpty);
    expect(transport.attachmentRpcCalls, 0);
    await _close(client, transport);
  });

  test('a canonical input presentation retires an unknown StartDraft echo while the original attachment stays frozen', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    final owner = client.drafts.startDraft;
    owner.updateDraft(_project.id, 'unknown StartDraft payload');
    await client.drafts.attachments.admitNewThread(
      workspaceId: _project.id,
      mode: ThreadModeId.auto,
      sources: [const AttachmentSource.localFile('/start-unknown.bin')],
    );
    final submitted = owner.submit(_project.id);
    await transport.startEntered.future;
    await transport.startEvents.close();
    expect(await submitted, isFalse);
    final unknown = owner.submissions.value[_project.id]!.single;
    expect(unknown.phase, ComposerSubmissionPhase.unknownOutcome);

    owner.updateDraft(_project.id, 'new StartDraft text');
    owner.markInputsPresented([unknown.inputId]);
    await owner.close();
    expect(owner.submissions.value, isEmpty);
    expect(owner.state.project.text, 'unknown StartDraft payload');
    expect(
      client.drafts.attachments.state.newThread(_project.id).attachments,
      hasLength(1),
    );
    expect(transport.attachmentRpcCalls, 0);
    await _close(client, transport);
  });

  test('a child target rejection stays typed, keeps the draft and never becomes unknown', () async {
    final transport = _DraftTransport();
    final client = await _client(transport);
    await client.conversations.session('thread').deliverWorkspace(_workspace());
    final owner = client.drafts.composer('thread');
    owner.updateDraft('继续这个子任务');
    await owner.addLocalAttachments(['/child.bin']);
    final attachmentIds = owner.state.attachments
        .map((item) => item.id)
        .toList();
    transport.promptFailure = const StudioFailure(
      code: StudioFailureCode.permissionDenied,
      message: 'A child agent is continued and instructed by the main session, not by the user',
      retryable: false,
      correlationId: 'child-requires-parent-scheduling',
      reason: StudioFailureReason.childThreadRequiresParentScheduling,
    );
    await owner.submit();

    expect(transport.promptCalls, 1);
    expect(
      owner.submissions.value.single.phase,
      ComposerSubmissionPhase.failed,
    );
    expect(owner.submissions.value.single.text, '继续这个子任务');
    expect(
      owner.submissions.value.single.attachments.map((item) => item.id),
      attachmentIds,
    );
    expect(owner.state.draft, isEmpty);
    expect(owner.state.attachments, isEmpty);
    expect(owner.state.isSubmissionPending, isFalse);
    expect(owner.submissions.value.single.error, isNotNull);
    final operation = client.mutations.operations.single;
    expect(
      operation.failurePhase,
      OperationPhase.rejected,
      reason: 'A known rejection is not an unknown outcome',
    );
    expect(
      (operation.error! as StudioFailure).reason,
      StudioFailureReason.childThreadRequiresParentScheduling,
    );
    expect(
      transport.attachmentRpcCalls,
      0,
      reason: 'Rejected admission keeps the frozen attachment references',
    );
    await owner.discard();
    await _close(client, transport);
  });

  test('workspace A in-flight submit does not block workspace B editing, attachments, or submit, and settling/discarding A preserves B', () async {
    final transport = _MultiWorkspaceDraftTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    const projectB = StudioProject(
      id: 'project-b',
      name: 'Project B',
      path: '/project-b',
    );
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: const [_project, projectB], revision: 2),
    );
    final owner = client.drafts.startDraft;

    // Open and populate workspace A.
    await owner.open(_project.id);
    owner.updateDraft(_project.id, 'draft for A');
    owner.setModelIntent(ThreadModeId.auto, 'account', 'beta');
    owner.setEffortIntent(ThreadModeId.auto, 'high');
    owner.setServiceTierIntent(ThreadModeId.auto, 'fast');
    await client.drafts.attachments.admitNewThread(
      workspaceId: _project.id,
      mode: ThreadModeId.auto,
      sources: [const AttachmentSource.localFile('/workspace-a/a.txt')],
    );

    // Start submitting workspace A and hold it in flight.
    final submitA = owner.submit(_project.id);
    final startedA = await transport.enteredFor(_project.id).future;
    expect(startedA.input.text, 'draft for A');
    expect(owner.state.submitting, isTrue);

    // Switch to workspace B while A is still submitting.
    await owner.open(projectB.id);
    expect(owner.state.submitting, isFalse);
    expect(owner.state.forProject(projectB.id).text, isEmpty);
    expect(owner.state.modelIntents, isEmpty);
    expect(owner.state.effortIntents, isEmpty);
    expect(owner.state.serviceTierIntents, isEmpty);

    // Edit, attach, and submit workspace B independently while A is still in flight.
    owner.updateDraft(projectB.id, 'draft for B');
    await client.drafts.attachments.admitNewThread(
      workspaceId: projectB.id,
      mode: ThreadModeId.auto,
      sources: [const AttachmentSource.localFile('/workspace-b/b.txt')],
    );
    expect(
      client.drafts.attachments.state.newThread(projectB.id).attachments,
      hasLength(1),
    );
    expect(
      client.drafts.attachments.state
          .newThread(projectB.id)
          .attachments
          .single
          .filename,
      'b.txt',
    );

    // Complete A's submit while B is active; B's draft and attachment must remain intact.
    final draftIdA = transport.storedDraftFor(_project.id)!.threadId;
    transport.completeStart(
      _project.id,
      StartNewThreadResult(
        thread: _thread(draftIdA),
        receipt: SubmitPromptReceipt(
          threadId: draftIdA,
          inputId: startedA.input.inputId,
          cursor: 1,
        ),
      ),
    );
    expect(await submitA, isTrue);
    expect(owner.state.forProject(projectB.id).text, 'draft for B');
    expect(
      client.drafts.attachments.state.newThread(projectB.id).attachments,
      hasLength(1),
    );

    // Switch to A, create a new draft, discard A, and confirm B is untouched.
    await owner.open(_project.id);
    owner.updateDraft(_project.id, 'discardable A');
    await owner.discard();
    await owner.open(projectB.id);
    expect(owner.state.forProject(projectB.id).text, 'draft for B');
    expect(
      client.drafts.attachments.state.newThread(projectB.id).attachments,
      hasLength(1),
    );

    // Now submit B and verify it completes cleanly with B's payload.
    final draftIdB = transport.storedDraftFor(projectB.id)!.threadId;
    final submitB = owner.submit(projectB.id);
    final startedB = await transport.enteredFor(projectB.id).future;
    expect(startedB.input.text, 'draft for B');
    expect(startedB.input.attachments.single.filename, 'b.txt');
    transport.completeStart(
      projectB.id,
      StartNewThreadResult(
        thread: StudioThread(
          id: draftIdB,
          workspaceId: projectB.id,
          title: 'Thread B',
          mode: ThreadModeId.auto,
          delegationMode: DelegationMode.profile,
          delegationPreference: DelegationPreference.balanced,
          updatedAt: DateTime.utc(2026),
          rootThreadId: '',
          workspacePath: projectB.path,
        ),
        receipt: SubmitPromptReceipt(
          threadId: draftIdB,
          inputId: startedB.input.inputId,
          cursor: 1,
        ),
      ),
    );
    expect(await submitB, isTrue);
  });

  test('late first-input actions cannot affect either draft after switching projects', () async {
    const projectB = StudioProject(
      id: 'project-b',
      name: 'Project B',
      path: '/project-b',
    );
    final transport = _MultiWorkspaceDraftTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: const [_project, projectB], revision: 2),
    );
    final owner = client.drafts.startDraft;

    Future<String> freezeRejectedInput(
      StudioProject project,
      String text,
    ) async {
      await owner.open(project.id);
      owner.updateDraft(project.id, text);
      final submission = owner.submit(project.id);
      final started = await transport.enteredFor(project.id).future;
      final inputId = started.input.inputId;
      transport.rejectFrozenStart(project.id, inputId);
      expect(await submission, isFalse);
      expect(owner.state.frozen, isTrue);
      expect(owner.state.preparations[project.id]?.canReopen, isTrue);
      return inputId;
    }

    final inputA = await freezeRejectedInput(_project, 'frozen input for A');
    final inputB = await freezeRejectedInput(projectB, 'frozen input for B');
    final draftA = transport.storedDraftFor(_project.id)!;
    final draftB = transport.storedDraftFor(projectB.id)!;
    expect(owner.state.preparations[_project.id]?.inputId, inputA);

    // A's old dialog has both a real preparation and the input it displayed,
    // while the active frozen/submitting projection now belongs to B.
    for (final (workspaceId, inputId) in [
      (_project.id, inputA),
      (projectB.id, inputA),
    ]) {
      expect(await owner.recoverFirstInput(workspaceId, inputId), isFalse);
      await owner.reopenRejectedStart(workspaceId, inputId);
      await owner.abandonFirstInput(workspaceId, inputId);
    }
    expect(transport.reopenedInputs, isEmpty);
    expect(transport.storedDraftFor(_project.id), same(draftA));
    expect(transport.storedDraftFor(projectB.id), same(draftB));
    expect(owner.state.preparations[projectB.id]?.inputId, inputB);
    expect(
      owner.submissions.value[projectB.id]!.single.text,
      'frozen input for B',
    );
    expect(owner.state.frozen, isTrue);
    expect(owner.state.project.text, 'frozen input for B');

    // With A active again, reopening the matching rejected input allows edits
    // without discarding it. Replaying its old abandonment cannot delete those edits.
    await owner.open(_project.id);
    await owner.reopenRejectedStart(_project.id, inputA);
    expect(transport.reopenedInputs, [inputA]);
    expect(owner.state.frozen, isFalse);
    expect(owner.state.project.text, 'frozen input for A');
    expect(owner.state.preparations[_project.id], isNull);
    expect(owner.submissions.value[_project.id], isNull);
    owner.updateDraft(_project.id, 'edited draft for A');
    await owner.abandonFirstInput(_project.id, inputA);
    expect(owner.state.project.text, 'edited draft for A');

    // The matching confirmation on B really discards B and only B.
    await owner.open(projectB.id);
    await owner.abandonFirstInput(projectB.id, inputB);
    expect(transport.storedDraftFor(projectB.id), isNull);
    expect(owner.state.preparations[projectB.id], isNull);
    expect(owner.submissions.value[projectB.id], isNull);
    expect(owner.state.project.text, isEmpty);
    await owner.open(_project.id);
    expect(owner.state.project.text, 'edited draft for A');
  });

  test('rapid workspace switching and stale ACP config callbacks never overwrite another workspace', () async {
    final transport = _MultiWorkspaceDraftTransport();
    final client = await _client(
      transport,
      acpAccounts: [
        AcpAccountSettingsView(
          accountId: 'acp-a',
          name: 'ACP A',
          documentRevision: BigInt.one,
          connectionRevision: 1,
        ),
        AcpAccountSettingsView(
          accountId: 'acp-b',
          name: 'ACP B',
          documentRevision: BigInt.one,
          connectionRevision: 1,
        ),
      ],
    );
    addTearDown(() => _close(client, transport));
    const projectB = StudioProject(
      id: 'project-b',
      name: 'Project B',
      path: '/project-b',
    );
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: const [_project, projectB], revision: 2),
    );
    final owner = client.drafts.startDraft;

    // Workspace A selects ACP A, whose configuration read stays in flight.
    await owner.open(_project.id);
    owner.updateDraft(_project.id, 'A text');
    final configA = transport.deferAcpConfig('acp-a');
    owner.setAcpService(_project.id, 'acp-a');

    // Switch to Workspace B and select ACP B, which resolves immediately.
    await owner.open(projectB.id);
    owner.updateDraft(projectB.id, 'B text');
    final configB = transport.deferAcpConfig('acp-b');
    owner.setAcpService(projectB.id, 'acp-b');
    configB.complete(
      DraftAcpCacheState(
        DraftAcpCachePhase.ready,
        snapshot: DraftAcpConfiguration(
          accountId: 'acp-b',
          connectionRevision: 1,
          fetchedAt: DateTime.utc(2026),
          options: [
            AcpSessionConfigOptionView(
              id: const AcpConfigId('opt-b'),
              name: 'Option B',
              kind: AcpSelectConfigView(
                currentValue: const AcpConfigValueId('val-b'),
                options: AcpUngroupedOptionsView(const [
                  AcpSelectOptionView(
                    value: AcpConfigValueId('val-b'),
                    name: 'Val B',
                  ),
                ]),
              ),
            ),
          ],
          modes: null,
        ),
      ),
    );
    await Future<void>.delayed(Duration.zero);
    expect(owner.state.forProject(projectB.id).acpAccountId, 'acp-b');
    expect(owner.acpConfiguration.value?.snapshot?.accountId, 'acp-b');

    // Now Workspace A's slow ACP config callback completes while B is active.
    configA.complete(
      DraftAcpCacheState(
        DraftAcpCachePhase.ready,
        snapshot: DraftAcpConfiguration(
          accountId: 'acp-a',
          connectionRevision: 1,
          fetchedAt: DateTime.utc(2026),
          options: [
            AcpSessionConfigOptionView(
              id: const AcpConfigId('opt-a'),
              name: 'Option A',
              kind: AcpSelectConfigView(
                currentValue: const AcpConfigValueId('val-a'),
                options: AcpUngroupedOptionsView(const [
                  AcpSelectOptionView(
                    value: AcpConfigValueId('val-a'),
                    name: 'Val A',
                  ),
                ]),
              ),
            ),
          ],
          modes: null,
        ),
      ),
    );
    await Future<void>.delayed(Duration.zero);

    // Workspace B's active projection must remain untouched by A's callback.
    expect(owner.state.forProject(projectB.id).text, 'B text');
    expect(owner.state.forProject(projectB.id).acpAccountId, 'acp-b');
    expect(owner.acpConfiguration.value?.snapshot?.accountId, 'acp-b');

    // Switching back to A shows A's own text and ACP A config.
    await owner.open(_project.id);
    expect(owner.state.forProject(_project.id).text, 'A text');
    expect(owner.state.forProject(_project.id).acpAccountId, 'acp-a');
    expect(owner.acpConfiguration.value?.snapshot?.accountId, 'acp-a');
  });

  test('archiving a workspace flushes unsaved edits for reopen without affecting other workspaces or explicit discard', () async {
    const projectB = StudioProject(
      id: 'ws-b',
      name: 'Workspace B',
      path: '/workspace-b',
    );
    final transport = _MultiWorkspaceDraftTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    client.project.applyProjectDirectory(
      ProjectDirectoryState(values: const [_project, projectB], revision: 2),
    );
    final owner = client.drafts.startDraft;

    await owner.open(projectB.id);
    owner.updateDraft(projectB.id, 'keep workspace B');

    // Fast edit on workspace A followed immediately by archive before the 300ms timer fires.
    await owner.open(_project.id);
    owner.updateDraft(_project.id, 'unsaved A before archive');
    await owner.discardProject(_project.id);

    expect(owner.state.project.text, isEmpty);

    // Workspace B remains intact and unaffected.
    await owner.open(projectB.id);
    expect(owner.state.forProject(projectB.id).text, 'keep workspace B');

    // Reopening archived workspace A restores the flushed draft from persistence.
    await owner.open(_project.id);
    expect(
      owner.state.forProject(_project.id).text,
      'unsaved A before archive',
    );

    // Explicit discard deletes A's persisted draft without affecting B.
    await owner.discard();
    expect(owner.state.forProject(_project.id).text, isEmpty);
    await owner.open(projectB.id);
    expect(owner.state.forProject(projectB.id).text, 'keep workspace B');
    await owner.discardProject(_project.id);
    await owner.open(_project.id);
    expect(owner.state.forProject(_project.id).text, isEmpty);
  });

  test('archiving during in-flight submit joins settlement, preserves recovery, and blocks stale controller callbacks', () async {
    final transport = _GatedArchiveSubmitTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    final owner = client.drafts.startDraft;

    await owner.open(_project.id);
    owner.updateDraft(_project.id, 'submit before archive');
    final submitting = owner.submit(_project.id);
    final entered = await transport.submitEntered.future;

    // Archive while submit is in flight; controller detaches immediately but joins settlement.
    final archiving = owner.discardProject(_project.id);
    expect(owner.state.project.text, isEmpty);
    expect(owner.state.preparations[_project.id], isNull);

    // Reopen workspace immediately while old controller is still settling.
    final reopening = owner.open(_project.id);
    await Future<void>.delayed(Duration.zero);

    // Late progress from the detached controller must not overwrite Manager preparations.
    entered.onProgress(
      ThreadPreparationProgress(
        workspaceId: _project.id,
        inputId: entered.request.operationId,
        stage: ThreadPreparationStage.creatingWorktree,
        workspacePath: '/isolated/worktree',
      ),
    );
    expect(owner.state.preparations[_project.id], isNull);

    // Complete the old controller's submission with SessionDraftNeedsInput:
    // recovery obligation must still transfer to the created thread's composer.
    transport.submitReply.complete(
      SessionDraftNeedsInput(
        entered.request.threadId,
        StateError('model turn rejected'),
      ),
    );

    expect(await submitting, isTrue);
    await archiving;
    await reopening;

    // Created thread retains the recovered draft text.
    expect(
      client.drafts.composer(entered.request.threadId).state.draft,
      'submit before archive',
    );
    // Reopened workspace starts clean with no stale preparation or submission badges.
    expect(owner.state.forProject(_project.id).text, isEmpty);
    expect(owner.state.preparations[_project.id], isNull);
    expect(owner.submissions.value[_project.id], isNull);
  });

  test('DirectoryCommands.archiveProject flushes debounced edits before backend archive rejects saves', () async {
    final transport = _ArchiveRejectsDraftSaveTransport();
    final client = await _client(transport);
    addTearDown(() => _close(client, transport));
    final owner = client.drafts.startDraft;

    await owner.open(_project.id);
    // Edit and immediately archive within the 300ms debounce window.
    owner.updateDraft(_project.id, 'fast edit before archive');
    await client.directoryCommands.archiveProject(_project.id);

    expect(transport.events, ['save:${_project.id}', 'archive:${_project.id}']);
    expect(owner.state.project.text, isEmpty);

    // Unarchive/reopen restores the flushed draft text cleanly.
    transport.archivedWorkspaces.remove(_project.id);
    await owner.open(_project.id);
    expect(
      owner.state.forProject(_project.id).text,
      'fast edit before archive',
    );

    // If flushing the draft fails before archive, archiveProject must not silently drop the draft.
    transport.failNextSave = true;
    owner.updateDraft(_project.id, 'unsaved edit must survive failed flush');
    await expectLater(
      client.directoryCommands.archiveProject(_project.id),
      throwsStateError,
    );
    expect(transport.archivedWorkspaces, isNot(contains(_project.id)));
    expect(
      owner.state.forProject(_project.id).text,
      'unsaved edit must survive failed flush',
    );
  });
}

final class _ArchiveRejectsDraftSaveTransport extends _DraftTransport {
  final Set<String> archivedWorkspaces = {};
  final List<String> events = [];
  bool failNextSave = false;

  @override
  Future<void> archiveProject(String workspaceId) async {
    archivedWorkspaces.add(workspaceId);
    events.add('archive:$workspaceId');
  }

  @override
  Future<SavedSessionDraft> saveSessionDraft(
    String threadId,
    int expectedRevision,
    SessionDraftEdit edit,
  ) async {
    if (failNextSave) {
      failNextSave = false;
      throw StateError('transient draft save failure');
    }
    if (edit.workspaceId case final workspaceId?
        when archivedWorkspaces.contains(workspaceId)) {
      throw StateError('selected Project not found');
    }
    events.add('save:${edit.workspaceId}');
    return super.saveSessionDraft(threadId, expectedRevision, edit);
  }
}

final class _GatedArchiveSubmitTransport extends _DraftTransport {
  final submitEntered =
      Completer<
        ({
          SessionDraftStartRequest request,
          void Function(ThreadPreparationProgress) onProgress,
        })
      >();
  final submitReply = Completer<SessionDraftStartResult>();

  @override
  Future<SessionDraftStartResult> submitSessionDraft(
    SessionDraftStartRequest request, {
    required void Function(ThreadPreparationProgress) onProgress,
  }) async {
    submitEntered.complete((request: request, onProgress: onProgress));
    final result = await submitReply.future;
    if (result is SessionDraftNeedsInput) {
      await super.discardSessionDraft(
        request.threadId,
        request.expectedRevision,
      );
    }
    return result;
  }
}

final class _MultiWorkspaceDraftTransport extends _DraftTransport {
  final Map<
    String,
    Completer<
      ({
        StudioPromptInput input,
        ModeModelRouteView route,
        String? serviceTier,
        ThreadModeId mode,
        DelegationMode delegationMode,
        DelegationPreference delegationPreference,
        String? workspaceMode,
      })
    >
  >
  _entered = {};
  final Map<String, StreamController<NewThreadStartEvent>> _streams = {};
  final Map<String, Completer<DraftAcpCacheState>> _acpConfigs = {};

  Completer<
    ({
      StudioPromptInput input,
      ModeModelRouteView route,
      String? serviceTier,
      ThreadModeId mode,
      DelegationMode delegationMode,
      DelegationPreference delegationPreference,
      String? workspaceMode,
    })
  >
  enteredFor(String workspaceId) =>
      _entered.putIfAbsent(workspaceId, () => Completer());

  void completeStart(String workspaceId, StartNewThreadResult result) {
    seedThread(_row(result.thread.id));
    final stream = _streams[workspaceId]!;
    stream.add(NewThreadStartSucceeded(result));
    unawaited(stream.close());
  }

  final reopenedInputs = <String>[];

  void rejectFrozenStart(String workspaceId, String inputId) {
    const error = StudioFailure(
      code: StudioFailureCode.invalidArgument,
      message: 'Backend rejected the first input',
      retryable: false,
      correlationId: 'frozen-first-input',
    );
    // The start stream failed, but the authoritative read confirms rejection
    // while the saved draft still exists and may be reopened by its request.
    statuses[inputId] = const SessionDraftBackendRejected(error);
    final stream = _streams[workspaceId]!;
    stream.add(const NewThreadStartFailed(error));
    unawaited(stream.close());
  }

  @override
  Future<SavedSessionDraft> reopenSessionDraft(
    SessionDraftStartRequest request,
  ) async {
    reopenedInputs.add(request.operationId);
    final draft = storedDraftFor(request.workspaceId);
    if (draft == null ||
        draft.threadId != request.threadId ||
        statuses[request.operationId] is! SessionDraftBackendRejected) {
      throw StateError('No matching rejected first input');
    }
    return saveSessionDraft(
      request.threadId,
      request.expectedRevision,
      draft.edit,
    );
  }

  Completer<DraftAcpCacheState> deferAcpConfig(String accountId) {
    final completer = Completer<DraftAcpCacheState>();
    _acpConfigs[accountId] = completer;
    return completer;
  }

  @override
  Future<DraftAcpCacheState> readDraftAcpConfiguration(
    String accountId,
    int expectedConnectionRevision, {
    bool refresh = false,
  }) {
    if (_acpConfigs[accountId] case final deferred?) {
      return deferred.future;
    }
    return super.readDraftAcpConfiguration(
      accountId,
      expectedConnectionRevision,
      refresh: refresh,
    );
  }

  @override
  Stream<NewThreadStartEvent> startNewThread(
    String workspaceId,
    StudioPromptInput input,
    ThreadModeId mode, {
    required ModeModelRouteView route,
    String? serviceTier,
    required DelegationMode delegationMode,
    required DelegationPreference delegationPreference,
    String? workspaceMode,
    String? worktreeBaseRef,
  }) {
    startCalls += 1;
    final stream = StreamController<NewThreadStartEvent>.broadcast();
    _streams[workspaceId] = stream;
    addTearDown(() => stream.close());
    final entered = enteredFor(workspaceId);
    if (!entered.isCompleted) {
      entered.complete((
        input: input,
        route: route,
        serviceTier: serviceTier,
        mode: mode,
        delegationMode: delegationMode,
        delegationPreference: delegationPreference,
        workspaceMode: workspaceMode,
      ));
    }
    return stream.stream;
  }
}
