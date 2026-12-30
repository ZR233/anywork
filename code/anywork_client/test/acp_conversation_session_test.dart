import 'dart:async';
import 'dart:typed_data';

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart'
    show
        SessionReference,
        AgentMemberProjection,
        AttachmentRef,
        AttachmentSource,
        AttachmentModalityView,
        BytesAttachmentSource;
import 'package:test/test.dart';

import 'support/acp_business_port.dart';

final _target = AcpSessionTargetView(
  sessionId: 'session',
  agentId: 'agent',
  threadId: 'thread',
  instance: BigInt.from(91),
);
const _remote = AcpRemoteSessionId('remote');
final _run = AcpRunIdView(instance: BigInt.from(8), sequence: BigInt.one);
final _nextRun = AcpRunIdView(instance: BigInt.from(8), sequence: BigInt.two);
final _permissionId = AcpPermissionIdView(
  instance: BigInt.from(8),
  sequence: BigInt.from(9),
);
final _request = OpenAcpSessionRequestView(
  accountId: 'account',
  expectedConnectionRevision: BigInt.one,
  workspaceId: 'workspace',
  threadId: _target.threadId,
  intent: const AcpLoadIntentView(_remote),
);
final _accepted = AcpAcceptedFrameView(target: _target, hasObservation: true);
const _settled = AcpSettledFrameView(AcpSuccessView<void>(null));
const _capabilities = AcpAgentCapabilitiesView(
  image: true,
  audio: false,
  embeddedContext: true,
  loadSession: true,
  listSessions: false,
  resumeSession: false,
);
const _input = [AcpTextContentView(text: 'question')];
const _configId = AcpConfigId('effort');
const _value = AcpBooleanConfigValueView(true);

AcpSessionFrameView _event(AcpSessionEventView event) =>
    AcpEventFrameView(event);
AcpSessionFrameView _update(AcpSessionUpdateView update) => _event(
  AcpUpdateEventView(
    AcpSessionNotificationView(sessionId: _remote, update: update),
  ),
);
AcpSessionFrameView _page(Iterable<AcpEntryChangeView> changes) =>
    _event(AcpEntryPageEventView(changes));

AcpMessageEntryChangeView _message(
  int index,
  String text, {
  AcpEntryKindView kind = AcpEntryKindView.text,
  int part = 0,
  String? operationId,
}) => AcpMessageEntryChangeView(
  index: index,
  part: part,
  kind: kind,
  operationId: operationId,
  chunks: [AcpContentChunkView(content: AcpTextContentView(text: text))],
);

AcpSessionFrameView _text(String text) => _page([_message(0, text)]);
AcpSessionFrameView _timedText(
  String text,
  AcpTextPerformanceView performance, {
  AcpRunIdView? run,
}) => _event(
  AcpUpdateEventView(
    AcpSessionNotificationView(
      sessionId: _remote,
      update: AcpAgentMessageChunkView(
        AcpContentChunkView(content: AcpTextContentView(text: text)),
      ),
    ),
    textPerformance: performance,
    textPerformanceRun: run,
  ),
);

AcpSessionFrameView _ready({
  List<AcpSessionConfigOptionView>? configOptions,
  AcpSessionModeStateView? modes,
}) => _event(
  AcpReadyEventView(
    AcpNewSessionResponseView(
      sessionId: _remote,
      configOptions: configOptions,
      modes: modes,
    ),
  ),
);
AcpCompletedRunView _completion(
  AcpRunIdView run, {
  AcpTextPerformanceView? textPerformance,
  AcpStopReasonView stopReason = AcpStopReasonView.endTurn,
}) => AcpCompletedRunView(
  run: run,
  completionSequence: run.sequence,
  result: AcpSuccessView(AcpPromptResponseView(stopReason: stopReason)),
  summary: 'done',
  truncated: false,
  textPerformance: textPerformance,
);

AcpPermissionEventView _permission() => AcpPermissionEventView(
  id: _permissionId,
  request: AcpPermissionRequestView(
    sessionId: _remote,
    toolCall: AcpToolCallUpdateView(
      toolCallId: const AcpToolCallId('tool'),
      fields: AcpToolCallUpdateFieldsView(title: 'Run'),
    ),
    options: const [
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('once'),
        name: 'Once',
        kind: AcpPermissionOptionKindView.allowOnce,
      ),
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('reject'),
        name: 'Reject',
        kind: AcpPermissionOptionKindView.rejectAlways,
      ),
    ],
  ),
);

ControlledAcpBusinessPort _port(ControlledAcpObservation source) =>
    ControlledAcpBusinessPort()
      ..sources.add(source)
      ..run = _run
      ..closeValue = AcpBusinessCloseView(
        localComplete: true,
        sdkFinished: true,
        cleanupTimedOut: false,
        unfinishedControls: false,
      );

void _push(ControlledAcpObservation source, AcpSessionFrameView? frame) {
  final read = source.read;
  if (read != null && !read.isCompleted) {
    read.complete(frame);
  } else if (frame != null) {
    source.frames.add(frame);
  } else {
    source.eof = true;
  }
}

Future<AcpConversationSession> _open(AcpSessionClient client) async {
  final owner = await client.openConversation(_request);
  await owner.source.waitFor((s) => s.ready && !s.openPending);
  return owner;
}

AcpSessionFrameView _runningActivity(AcpRunIdView run) => _event(
  AcpActivityUpdatedEventView((
    kind: AcpSessionActivityKind.running,
    promptRun: run,
    parkedRun: null,
    detail: null,
  )),
);

void main() {
  test('a directory-only ACP identity cannot qualify an interrupt', () {
    final directoryTarget = AcpSessionTargetView(
      sessionId: _target.sessionId,
      agentId: _target.agentId,
      threadId: _target.threadId,
      instance: BigInt.zero,
    );
    final activity = (
      kind: AcpSessionActivityKind.running,
      promptRun: _run,
      parkedRun: null,
      detail: null,
    );
    for (final target in [null, directoryTarget, _target]) {
      expect(
        AgentMemberProjection.interruptTarget(
          target: target,
          activity: activity,
          stoppingRun: null,
          current: target != _target,
        ),
        isNull,
      );
    }
  });

  test(
    'park and host continuation stop identities are independent of replay',
    () async {
      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(
          target: _target,
          hasObservation: true,
          activity: (
            kind: AcpSessionActivityKind.parked,
            promptRun: null,
            parkedRun: _run,
            detail: null,
          ),
        ),
        _ready(),
        _settled,
      ]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      expect(owner.state.activeRun, isNull);
      final frozen = owner.state.interruptTarget!;
      expect(frozen.target, _target);
      expect(frozen.run, _run);
      await owner.interrupt(expected: frozen);
      expect((port.calls.last.$2 as AcpInterruptRequestView).run, _run);

      // The resumed run can become observable before delivery of the origin's
      // physical completion or the ordered HostPromptStarted event.
      _push(source, _runningActivity(_nextRun));
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted?.run == _run);
      expect(owner.state.activity.kind, AcpSessionActivityKind.running);
      final calls = port.calls.length;
      final wrongInstance = AcpInterruptRequestView(
        target: AcpSessionTargetView(
          sessionId: _target.sessionId,
          agentId: _target.agentId,
          threadId: _target.threadId,
          instance: _target.instance + BigInt.one,
        ),
        run: _nextRun,
      );
      for (final stale in [frozen, wrongInstance]) {
        await expectLater(
          owner.interrupt(expected: stale),
          throwsA(isA<AcpBusinessFailureView>()),
        );
        expect(port.calls, hasLength(calls));
      }
      await owner.interrupt();
      expect((port.calls.last.$2 as AcpInterruptRequestView).run, _nextRun);
    },
  );

  test('completion annotates only the indicated text part without changing the previous snapshot', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    _push(
      source,
      _page([_message(0, 'progress'), _message(0, 'answer', part: 1)]),
    );
    await owner.source.waitFor((state) => state.content.isNotEmpty);
    final before = owner.state.content.single as AcpConversationMessageItem;
    final time = DateTime.utc(2026, 12, 24, 14, 32);
    _push(
      source,
      _page([
        AcpFinalTextEntryChangeView(index: 0, part: 1, completedAt: time),
      ]),
    );
    await owner.source.waitFor(
      (state) =>
          (state.content.single as AcpConversationMessageItem)
              .parts
              .last
              .completedAt !=
          null,
    );
    final after = owner.state.content.single as AcpConversationMessageItem;
    expect(before.parts.last.completedAt, isNull);
    expect(after.parts.first.completedAt, isNull);
    expect(after.parts.last.completedAt, time);
    expect(after.chunks, orderedEquals(before.chunks));
  });

  test('completed compactions invalidate detail reads once across entry and update delivery', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    var index = 0;
    for (final status in [
      AcpCompactionStatusKindView.inProgress,
      AcpCompactionStatusKindView.failed,
      AcpCompactionStatusKindView.cancelled,
      AcpCompactionStatusKindView.completed,
      AcpCompactionStatusKindView.completed,
    ]) {
      _push(
        source,
        _page([
          AcpOtherEntryChangeView(
            index: index++,
            update: AcpCompactionUpdateView(
              compactionId: const AcpCompactionId('compact'),
              status: AcpCompactionStatusView.known(status),
            ),
          ),
        ]),
      );
      await owner.source.waitFor((state) => state.content.length == index);
      expect(
        owner.state.completedCompactions,
        status == AcpCompactionStatusKindView.completed ? 1 : 0,
      );
    }
    _push(
      source,
      _update(
        AcpCompactionUpdateView(
          compactionId: const AcpCompactionId('another'),
          status: const AcpCompactionStatusView.known(
            AcpCompactionStatusKindView.completed,
          ),
        ),
      ),
    );
    await owner.source.waitFor((state) => state.completedCompactions == 2);
    _push(
      source,
      _update(
        AcpCompactionUpdateView(
          compactionId: const AcpCompactionId('compact'),
          status: const AcpCompactionStatusView.known(
            AcpCompactionStatusKindView.completed,
          ),
        ),
      ),
    );
    _push(
      source,
      _update(
        const AcpCompactionSummaryChunkView(
          compactionId: AcpCompactionId('compact'),
          content: AcpTextContentView(text: 'summary'),
        ),
      ),
    );
    _push(source, _page([_message(index, 'after duplicate and summary')]));
    await owner.source.waitFor((state) => state.content.length == index + 1);
    expect(owner.state.completedCompactions, 2);
  });

  test('completed Composer operation replay returns the original receipt without another row or active run', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final first = await owner.submitComposer('A', 'first', const []);
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    await owner.source.waitFor((state) => state.lastCompleted?.run == _run);
    port.run = _nextRun;
    await owner.submitComposer('B', 'second', const []);
    _push(source, _event(AcpCompletedEventView(_completion(_nextRun))));
    await owner.source.waitFor((state) => state.lastCompleted?.run == _nextRun);
    final replayed = await owner.submitComposer('A', 'first', const []);
    expect(replayed, same(first));
    expect(
      port.calls.where((call) => call.$1 == 'submitComposer'),
      hasLength(2),
    );
    expect(
      owner.state.content.whereType<AcpConversationMessageItem>(),
      hasLength(2),
    );
    expect(owner.state.activeRun, isNull);
    expect(owner.state.lastCompleted!.run, _nextRun);
  });

  test('a user chunk followed by a definite Busy rejection loses all pending attachment presentation', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final gate = Completer<AcpComposerReceipt>();
    final port = _port(source)..composerResult = gate;
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final sending = owner.submitComposer('reject', 'draft', const [
      AttachmentRef(
        id: 'f',
        filename: 'f.pdf',
        modality: AttachmentModalityView.file,
        mediaType: 'application/pdf',
        source: AttachmentSource.localFile('/f.pdf'),
      ),
    ]);
    final failed = expectLater(sending, throwsA(isA<AcpBusinessFailureView>()));
    _push(
      source,
      _page([_message(0, 'original peer fact', kind: AcpEntryKindView.user)]),
    );
    await owner.source.waitFor(
      (state) => state.content.whereType<AcpConversationMessageItem>().any(
        (item) => item.chunks.isNotEmpty,
      ),
    );
    gate.completeError(
      AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'Busy',
      ),
    );
    await failed;
    final rows = owner.state.content.whereType<AcpConversationMessageItem>();
    expect(
      rows.every(
        (row) => row.operationId == null && row.submittedAttachments.isEmpty,
      ),
      isTrue,
    );
    expect(rows.single.chunks, hasLength(1));
    expect(owner.state.sendPending, isFalse);
  });

  test(
    'only admitted first input projects session reference metadata',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      final block = AcpTextContentView(
        text: 'Session references',
        meta: AcpJsonObject({
          'anywork.dev/sessionReferences': AcpJsonArray([
            AcpJsonObject({
              'threadId': const AcpJsonString('origin'),
              'workspaceId': const AcpJsonString('project'),
              'title': const AcpJsonString('source'),
            }),
          ]),
        }),
      );
      _push(
        source,
        _page([
          for (var index = 0; index < 2; index++)
            AcpMessageEntryChangeView(
              index: index,
              part: 0,
              kind: AcpEntryKindView.user,
              operationId: index == 0 ? 'local' : null,
              chunks: [AcpContentChunkView(content: block)],
            ),
        ]),
      );
      await owner.source.waitFor((state) => state.content.length == 2);
      final rows = owner.state.content.whereType<AcpConversationMessageItem>();
      expect(rows.first.sessionReferences.single.threadId, 'origin');
      expect(rows.first.submittedContent, isEmpty);
      expect(rows.last.sessionReferences, isEmpty);
      expect(rows.last.submittedContent, isNull);
    },
  );

  test('a rejected compatibility send cannot disturb the in-flight Composer echo association', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final gate = Completer<AcpComposerReceipt>();
    final port = _port(source)..composerResult = gate;
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final sending = owner.submitComposer(
      'in-flight',
      'composer body',
      const [],
      sessionReferences: const [
        SessionReference(
          threadId: 'origin',
          title: 'source',
          workspaceId: 'project',
        ),
      ],
    );
    expect(
      owner.state.content
          .whereType<AcpConversationMessageItem>()
          .single
          .sessionReferences
          .single
          .threadId,
      'origin',
    );
    await expectLater(
      owner.send(const [AcpTextContentView(text: 'rejected')]),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    _push(
      source,
      _page([
        _message(
          0,
          'peer echo',
          kind: AcpEntryKindView.user,
          operationId: 'in-flight',
        ),
      ]),
    );
    await owner.source.waitFor(
      (state) => state.content.whereType<AcpConversationMessageItem>().any(
        (item) => item.chunks.isNotEmpty,
      ),
    );
    gate.complete(
      AcpComposerReceipt(
        operationId: 'in-flight',
        targetInstance: _target.instance,
        run: _run,
        submittedPresentation: const [],
      ),
    );
    await sending;
    final row = owner.state.content
        .whereType<AcpConversationMessageItem>()
        .single;
    expect(row.operationId, 'in-flight');
    expect(row.sessionReferences.single.threadId, 'origin');
    expect(row.chunks, hasLength(1));
    expect(
      (row.submittedContent!.single as AcpTextContentView).text,
      'composer body',
    );
  });

  test('freezing shared clipboard bytes copies once and repeated freeze and ACP request retain the frozen holder', () {
    final bytes = Uint8List.fromList([1, 2, 3]);
    final raw = AttachmentRef(
      id: 'clipboard',
      filename: 'image.png',
      modality: AttachmentModalityView.image,
      mediaType: 'image/png',
      previewBytes: bytes,
      source: AttachmentSource.bytes('image.png', bytes),
    );
    final frozen = raw.freeze();
    final data = (frozen.source as BytesAttachmentSource).bytes;
    expect(frozen.previewBytes, same(data));
    expect(frozen.freeze(), same(frozen));
    final request = AcpComposerRequest(
      target: _target,
      operationId: 'freeze',
      text: '',
      attachments: [frozen],
    );
    expect(request.attachments.single, same(frozen));
    bytes[0] = 9;
    expect(data, [1, 2, 3]);
    expect(() => data[0] = 5, throwsUnsupportedError);
  });

  test('a receipt arriving after completion settles its own attachment row before the next send', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final oldReceipt = Completer<AcpComposerReceipt>();
    final port = _port(source)..composerResult = oldReceipt;
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final first = owner.submitComposer('old-operation', 'old', const [
      AttachmentRef(
        id: 'old-ref',
        filename: 'original.pdf',
        mediaType: 'application/pdf',
        modality: AttachmentModalityView.file,
        source: AttachmentSource.localFile('/original.pdf'),
      ),
    ]);
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    await owner.source.waitFor((state) => state.lastCompleted?.run == _run);
    expect(owner.state.sendPending, isTrue);
    oldReceipt.complete(
      AcpComposerReceipt(
        operationId: 'old-operation',
        targetInstance: _target.instance,
        run: _run,
        submittedPresentation: const [
          AcpSubmittedAttachment(
            slot: 0,
            filename: 'final.pdf',
            mediaType: 'application/pdf',
            delivery: AcpAttachmentDelivery.locationText,
            fallbackReason: AcpAttachmentFallbackReason.unsupported,
          ),
        ],
      ),
    );
    await first;
    expect(owner.state.activeRun, isNull);
    port.composerResult = null;
    port.run = _nextRun;
    await owner.submitComposer('new-operation', 'new', const []);
    final rows = owner.state.content
        .whereType<AcpConversationMessageItem>()
        .toList();
    expect(rows, hasLength(2));
    expect(rows.first.operationId, 'old-operation');
    expect(rows.first.run, _run);
    expect(rows.first.submittedAttachments.single.filename, 'final.pdf');
    expect(rows.last.operationId, 'new-operation');
    expect(rows.last.run, _nextRun);
    expect(owner.state.activeRun, _nextRun);
  });

  for (final receiptFirst in [true, false]) {
    test(
      'Composer reconciles ${receiptFirst ? 'receipt before entry' : 'entry before receipt'} without duplicating cards',
      () async {
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _settled,
        ]);
        final port = _port(source)
          ..composerResult = Completer<AcpComposerReceipt>();
        final client = AcpSessionClient(port: port);
        addTearDown(client.dispose);
        final owner = await _open(client);
        final bytes = Uint8List.fromList([1, 2, 3]);
        final sending = owner.submitComposer('operation-7', 'original', [
          AttachmentRef(
            id: 'ref',
            filename: 'original.png',
            mediaType: 'image/png',
            modality: AttachmentModalityView.image,
            source: AttachmentSource.bytes('original.png', bytes),
          ),
        ]);
        final initial = owner.state.content
            .whereType<AcpConversationMessageItem>()
            .single;
        expect(initial.operationId, 'operation-7');
        expect(initial.targetInstance, _target.instance);
        expect(initial.submittedAttachments.single.filename, 'original.png');
        bytes[0] = 99;
        final request = port.calls.last.$2 as AcpComposerRequest;
        expect(
          (request.attachments.single.source as BytesAttachmentSource).bytes,
          [1, 2, 3],
        );

        void receipt() => port.composerResult!.complete(
          AcpComposerReceipt(
            operationId: 'operation-7',
            targetInstance: _target.instance,
            run: _run,
            submittedPresentation: const [
              AcpSubmittedAttachment(
                slot: 0,
                filename: 'sanitized.png',
                mediaType: 'image/png',
                delivery: AcpAttachmentDelivery.locationText,
                fallbackReason: AcpAttachmentFallbackReason.budget,
                previewAttachmentId: 'preview-7',
              ),
            ],
          ),
        );
        if (receiptFirst) {
          receipt();
          await sending;
          // Preparation cleanup arriving after the receipt must keep the row.
          expect(await owner.cancelComposer('operation-7'), isFalse);
          expect(
            port.calls.where((call) => call.$1 == 'cancelComposer'),
            isEmpty,
          );
          final admitted =
              owner.state.content.single as AcpConversationMessageItem;
          expect(admitted.run, _run);
          expect(
            admitted.submittedAttachments.single.filename,
            'sanitized.png',
          );
        }
        // An unrelated entry can be delivered after local submission. Equal
        // text and arrival order are insufficient to bind it to the draft.
        _push(
          source,
          _page([_message(0, 'original', kind: AcpEntryKindView.user)]),
        );
        await owner.source.waitFor((state) => state.content.length == 2);
        final annotated = AcpContentChunkView(
          content: AcpTextContentView(
            text: 'peer host instructions',
            annotations: AcpAnnotationsView(
              audience: [AcpContentRoleView.assistant],
            ),
          ),
        );
        _push(
          source,
          _page([
            AcpMessageEntryChangeView(
              index: 1,
              part: 0,
              kind: AcpEntryKindView.user,
              operationId: 'operation-7',
              chunks: [annotated],
            ),
          ]),
        );
        await owner.source.waitFor(
          (state) => (state.content.last as AcpConversationMessageItem)
              .chunks
              .isNotEmpty,
        );
        _push(
          source,
          _page([
            _message(1, 'peer attachment context', kind: AcpEntryKindView.user),
          ]),
        );
        await owner.source.waitFor(
          (state) => state.content.whereType<AcpConversationMessageItem>().any(
            (item) => item.chunks.length == 2,
          ),
        );
        if (!receiptFirst) {
          receipt();
          await sending;
        }
        final rows = owner.state.content
            .whereType<AcpConversationMessageItem>();
        expect(rows, hasLength(2));
        expect(rows.first.operationId, isNull);
        expect(rows.first.submittedContent, isNull);
        final item = rows.last;
        expect(item.operationId, 'operation-7');
        expect(item.chunks, hasLength(2));
        expect(item.chunks.first, same(annotated));
        expect(
          (item.submittedContent!.single as AcpTextContentView).text,
          'original',
        );
        expect(item.submittedAttachments.single.filename, 'sanitized.png');
        expect(
          item.submittedAttachments.single.previewAttachmentId,
          'preview-7',
        );
        expect(
          item.submittedAttachments.single.fallbackReason,
          AcpAttachmentFallbackReason.budget,
        );
        expect(item.run, _run);
        expect(item.targetInstance, isNot(_run.instance));
      },
    );
  }

  test(
    'late local receipt cannot change a cold instance displaying peer history',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final receipt = Completer<AcpComposerReceipt>();
      final port = _port(source)..composerResult = receipt;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final old = await _open(client);
      final sending = old.submitComposer('pending', 'local body', const []);
      await port.enteredComposer.future;
      _push(
        source,
        _event(const AcpGapEventView(AcpObservationGapView.disconnected)),
      );
      await old.source.waitFor((state) => state.observationEnded);

      final target = AcpSessionTargetView(
        sessionId: _target.sessionId,
        agentId: _target.agentId,
        threadId: _target.threadId,
        instance: _target.instance + BigInt.one,
      );
      port.sources.add(
        ControlledAcpObservation([
          AcpAcceptedFrameView(target: target, hasObservation: true),
          _page([_message(0, 'peer replay', kind: AcpEntryKindView.user)]),
          _ready(),
          _settled,
        ]),
      );
      final current = await client.openConversation(
        OpenAcpSessionRequestView(
          accountId: _request.accountId,
          expectedConnectionRevision: _request.expectedConnectionRevision,
          workspaceId: _request.workspaceId,
          threadId: _request.threadId,
          intent: const AcpRecoverIntentView(_remote),
        ),
      );
      await current.source.waitFor(
        (state) => state.ready && !state.openPending,
      );
      final beforeReceipt = current.state.content;
      final result = AcpComposerReceipt(
        operationId: 'pending',
        targetInstance: _target.instance,
        run: _run,
        submittedPresentation: const [],
      );
      receipt.complete(result);
      expect(await sending, same(result));
      expect(current.state.target, target);
      expect(current.state.content, same(beforeReceipt));
      expect(current.state.activeRun, isNull);
      final peer = beforeReceipt.single as AcpConversationMessageItem;
      expect(peer.submittedContent, isNull);
      expect(
        (peer.chunks.single.content as AcpTextContentView).text,
        'peer replay',
      );
    },
  );

  test('host skills follow the resident baseline and live updates', () async {
    final source = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeSkills: const [('project-communication', 'project')],
      ),
      _ready(),
      _settled,
    ]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.activeSkills, [('project-communication', 'project')]);

    _push(
      source,
      _event(
        AcpActiveSkillsUpdatedEventView([
          ('project-communication', 'project'),
          ('test-quality', 'system'),
        ]),
      ),
    );
    await owner.source.waitFor((state) => state.activeSkills.length == 2);
    expect(owner.state.activeSkills, [
      ('project-communication', 'project'),
      ('test-quality', 'system'),
    ]);
    _push(source, _text('unrelated timeline update'));
    await owner.source.waitFor((state) => state.content.isNotEmpty);
    expect(owner.state.activeSkills, [
      ('project-communication', 'project'),
      ('test-quality', 'system'),
    ]);
  });

  test('host decisions stay pending until the original observation retires the card', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final receipt = Completer<void>();
    final port = _port(source)..hostInteractionAnswerResult = receipt;
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    const card = AcpPendingPlanConfirmationView('plan-card');
    final answer = AcpHostInteractionAnswerRequestView(
      target: _target,
      interactionId: card.id,
      answer: const AcpHostApprovePlanView(),
    );

    _push(
      source,
      _event(
        AcpWorkflowStateUpdatedEventView(
          const AcpWorkflowStateView(pendingInteraction: card),
        ),
      ),
    );
    await owner.source.waitFor((state) => state.pendingHostInteraction == card);
    final submitted = owner.answerHostInteraction(answer);
    expect(owner.state.hostInteractionAnswerPending, isTrue);
    await expectLater(
      owner.answerHostInteraction(answer),
      throwsA(
        isA<AcpBusinessFailureView>().having(
          (error) => error.kind,
          'kind',
          AcpBusinessFailureKindView.busy,
        ),
      ),
    );
    receipt.complete();
    await submitted;
    expect(owner.state.hostInteractionAnswerPending, isTrue);

    _push(
      source,
      _event(AcpWorkflowStateUpdatedEventView(const AcpWorkflowStateView())),
    );
    await owner.source.waitFor((state) => state.pendingHostInteraction == null);
    expect(owner.state.hostInteractionAnswerPending, isFalse);
    await expectLater(
      owner.answerHostInteraction(answer),
      throwsA(
        isA<AcpBusinessFailureView>().having(
          (error) => error.kind,
          'kind',
          AcpBusinessFailureKindView.stale,
        ),
      ),
    );
    expect(
      port.calls.where((call) => call.$1 == 'answerHostInteraction').toList(),
      [('answerHostInteraction', answer)],
    );
  });

  test('text speed updates in flight, freezes on success and retains last valid value across sends and gaps', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.send(_input);
    const live = (estimatedOutputTokens: 8, responseMillis: 500);
    _push(
      source,
      _event(
        AcpUpdateEventView(
          const AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpAgentMessageChunkView(
              AcpContentChunkView(content: AcpTextContentView(text: 'hello')),
            ),
          ),
          textPerformance: live,
        ),
      ),
    );
    final running = await owner.source.waitFor(
      (state) => state.textPerformance == live,
    );
    expect(running.activeRun, _run);
    expect(running.metricsLive, isTrue);
    const finalSample = (estimatedOutputTokens: 8, responseMillis: 800);
    _push(
      source,
      _event(
        AcpCompletedEventView(_completion(_run, textPerformance: finalSample)),
      ),
    );
    final finished = await owner.source.waitFor(
      (state) => state.lastCompleted != null,
    );
    expect(finished.textPerformance, finalSample);
    expect(finished.completedTurns, 1);
    expect(finished.lastStopReasonRaw, 'endTurn');

    port.run = _nextRun;
    await owner.send(_input);
    expect(owner.state.textPerformance, finalSample);
    _push(
      source,
      _event(AcpGapEventView(AcpObservationGapView.windowExceeded)),
    );
    final gap = await owner.source.waitFor((state) => state.observationEnded);
    expect(gap.disconnected, isFalse);
    expect(gap.textPerformance, finalSample);
    expect(gap.metricsLive, isFalse);
  });

  test(
    'load replay usage hydrates baseline snapshot without marking metricsLive',
    () async {
      final report = AcpUsageUpdateView(
        used: BigInt.from(30),
        size: BigInt.from(100),
        cost: const AcpCostView(amount: '2', currency: 'USD'),
      );
      final source = ControlledAcpObservation([
        _accepted,
        _update(report),
        _page([AcpOtherEntryChangeView(index: 0, update: report)]),
        _ready(),
        _settled,
      ]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      expect(
        owner.state.content.whereType<AcpConversationUpdateItem>(),
        hasLength(1),
      );
      expect(owner.state.latestUsage?.used, BigInt.from(30));
      expect(owner.state.latestCost, (amount: '2', currency: 'USD'));
      expect(owner.state.metricsLive, isFalse);

      _push(
        source,
        _update(
          AcpUsageUpdateView(
            used: BigInt.from(45),
            size: BigInt.from(100),
            cost: const AcpCostView(amount: '2.5', currency: 'USD'),
          ),
        ),
      );
      await owner.source.waitFor((state) => state.metricsLive);
      expect(owner.state.latestUsage?.used, BigInt.from(45));
      expect(owner.state.previousContextUsed, BigInt.from(30));
      expect(owner.state.latestCost?.amount, '2.5');
    },
  );

  test('latest usage replaces reports, tracks delta, retains omitted cost and survives page observers', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.latestUsage, isNull);

    final zero = AcpUsageUpdateView(
      used: BigInt.zero,
      size: BigInt.from(100),
      cost: const AcpCostView(amount: '0', currency: 'USD'),
    );
    _push(source, _update(zero));
    await owner.source.waitFor((state) => state.latestUsage != null);
    expect(owner.state.latestUsage, (
      used: BigInt.zero,
      size: BigInt.from(100),
      cost: (amount: '0', currency: 'USD'),
    ));
    expect(owner.state.previousContextUsed, isNull);
    final page = owner.source.watch((_) {});
    page.cancel();
    _push(source, _text('unrelated content'));
    await owner.source.waitFor((state) => state.content.length == 1);
    expect(owner.state.latestUsage?.used, BigInt.zero);
    expect(client.conversationForThread('thread'), same(owner));
    expect(source.closeSignals, 0);
    expect(port.calls.map((call) => call.$1), ['open']);

    _push(
      source,
      _update(
        AcpUsageUpdateView(used: BigInt.from(25), size: BigInt.from(100)),
      ),
    );
    await owner.source.waitFor(
      (state) => state.latestUsage?.used == BigInt.from(25),
    );
    expect(owner.state.previousContextUsed, BigInt.zero);
    expect(owner.state.latestUsage?.cost, (amount: '0', currency: 'USD'));
    expect(owner.state.latestCost, (amount: '0', currency: 'USD'));
    _push(
      source,
      _update(AcpUsageUpdateView(used: BigInt.from(25), size: BigInt.zero)),
    );
    await owner.source.waitFor(
      (state) => state.latestUsage?.size == BigInt.zero,
    );
    expect(owner.state.latestUsage?.used, BigInt.from(25));
  });

  for (final end in ['gap', 'eof', 'failure']) {
    test(
      '$end retains last valid usage as non-live snapshot without rewriting retained history',
      () async {
        final report = AcpUsageUpdateView(
          used: BigInt.from(30),
          size: BigInt.from(100),
          cost: const AcpCostView(amount: '1.25', currency: 'USD'),
        );
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _update(report),
          _page([AcpOtherEntryChangeView(index: 0, update: report)]),
          _settled,
        ]);
        final client = AcpSessionClient(port: _port(source));
        addTearDown(client.dispose);
        final owner = await _open(client);
        expect(owner.state.latestUsage, isNotNull);
        expect(owner.state.metricsLive, isTrue);
        if (end == 'gap') {
          _push(
            source,
            _event(const AcpGapEventView(AcpObservationGapView.windowExceeded)),
          );
        } else if (end == 'eof') {
          _push(source, null);
        } else {
          source.read!.completeError(StateError('disconnected'));
        }
        await owner.source.waitFor((state) => state.observationEnded);
        expect(owner.state.disconnected, end == 'eof');
        expect(owner.state.metricsLive, isFalse);
        expect(owner.state.latestUsage?.used, BigInt.from(30));
        expect(owner.state.latestCost, (amount: '1.25', currency: 'USD'));
        expect(
          (owner.state.content.single as AcpConversationUpdateItem).update,
          same(report),
        );
      },
    );
  }

  test('a different session instance starts without previous usage', () async {
    final firstClient = AcpSessionClient(
      port: _port(
        ControlledAcpObservation([
          _accepted,
          _ready(),
          _update(AcpUsageUpdateView(used: BigInt.one, size: BigInt.two)),
          _settled,
        ]),
      ),
    );
    addTearDown(firstClient.dispose);
    final first = await _open(firstClient);
    expect(first.state.latestUsage, isNotNull);
    final target = AcpSessionTargetView(
      sessionId: _target.sessionId,
      agentId: _target.agentId,
      threadId: _target.threadId,
      instance: _target.instance + BigInt.one,
    );
    final secondClient = AcpSessionClient(
      port: _port(
        ControlledAcpObservation([
          AcpAcceptedFrameView(target: target, hasObservation: true),
          _ready(),
          _settled,
        ]),
      ),
    );
    addTearDown(secondClient.dispose);
    final second = await _open(secondClient);
    expect(second.state.target?.instance, target.instance);
    expect(second.state.latestUsage, isNull);
    expect(first.state.latestUsage, isNotNull);
  });

  test('pure text performance keeps the entry snapshot unchanged', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.send(_input);
    _push(source, _page([_message(0, 'body')]));
    final before = await owner.source.waitFor(
      (state) => state.content.isNotEmpty,
    );
    const performance = (estimatedOutputTokens: 12, responseMillis: 100);
    _push(
      source,
      _event(AcpTextPerformanceEventView(performance: performance, run: _run)),
    );
    final after = await owner.source.waitFor(
      (state) => state.textPerformance == performance,
    );
    expect(after.content, same(before.content));
    expect(after.activeRun, _run);
    expect(after.lastCompleted, isNull);
  });

  test('send and raw updates leave entries to the session', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.send(_input);
    expect(owner.state.content, isEmpty);
    _push(
      source,
      _update(
        const AcpUserMessageChunkView(
          AcpContentChunkView(
            content: AcpTextContentView(text: 'raw control payload'),
          ),
        ),
      ),
    );
    _push(
      source,
      _event(AcpActiveSkillsUpdatedEventView([('barrier', 'project')])),
    );
    await owner.source.waitFor((state) => state.activeSkills.isNotEmpty);
    expect(owner.state.content, isEmpty);
    _push(
      source,
      _page([_message(0, 'question', kind: AcpEntryKindView.user)]),
    );
    await owner.source.waitFor((state) => state.content.isNotEmpty);
    expect(
      (owner.state.content.single as AcpConversationMessageItem)
          .chunks
          .single
          .content,
      isA<AcpTextContentView>().having((text) => text.text, 'text', 'question'),
    );
  });

  test('reattachment carries the real completed run without changing the active run or splitting its text', () async {
    final first = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(first);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    _push(first, _event(const AcpGapEventView(AcpObservationGapView.encoding)));
    await owner.source.waitFor((state) => state.observationEnded);

    final prefix = _message(0, 'prefix ');
    final completed = _completion(_run);
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        activeRun: _nextRun,
        infoSnapshot: AcpSessionInfoSnapshotView(
          completedTurns: 1,
          updatedAt: 1,
        ),
      ),
      _page([prefix]),
      _event(AcpCompletedEventView(completed)),
      _ready(),
      _settled,
    ]);
    port.sources.add(replacement);
    final attached = await client.openConversation(
      OpenAcpSessionRequestView(
        accountId: _request.accountId,
        expectedConnectionRevision: _request.expectedConnectionRevision,
        workspaceId: _request.workspaceId,
        threadId: _request.threadId,
        intent: const AcpRecoverIntentView(_remote),
      ),
    );
    await attached.source.waitFor((state) => state.ready && !state.openPending);
    final baseline = attached.state;
    expect(baseline.lastCompleted, same(completed));
    expect(baseline.activeRun, _nextRun);
    expect(baseline.completedTurns, 1);

    _push(
      replacement,
      _timedText('suffix', (
        estimatedOutputTokens: 12,
        responseMillis: 200,
      ), run: _nextRun),
    );
    _push(replacement, _page([_message(0, 'suffix')]));
    _push(replacement, _event(AcpCompletedEventView(completed)));
    _push(
      replacement,
      _event(AcpActiveSkillsUpdatedEventView([('marker', 'project')])),
    );
    final live = await attached.source.waitFor(
      (state) => state.activeSkills.isNotEmpty,
    );
    expect(live.activeRun, _nextRun);
    expect(live.lastCompleted, same(completed));
    expect(live.completedTurns, 1);
    expect(
      (live.content.single as AcpConversationMessageItem).chunks.map(
        (chunk) => (chunk.content as AcpTextContentView).text,
      ),
      ['prefix ', 'suffix'],
    );
    expect(
      (baseline.content.single as AcpConversationMessageItem).chunks,
      hasLength(1),
    );
    _push(
      replacement,
      _page([for (var i = 1; i <= 130; i++) _message(0, '!')]),
    );
    final extended = await attached.source.waitFor(
      (state) =>
          (state.content.single as AcpConversationMessageItem)
              .parts
              .single
              .chunks
              .length ==
          132,
    );
    final output = extended.content.single as AcpConversationMessageItem;
    final outputChunks = output.parts.single.chunks;
    expect(output.chunks, hasLength(132));
    expect((outputChunks[64].content as AcpTextContentView).text, '!');
    expect(() => outputChunks[64] = outputChunks.first, throwsUnsupportedError);
    expect(() => extended.content.clear(), throwsUnsupportedError);
    expect(
      (live.content.single as AcpConversationMessageItem).chunks,
      hasLength(2),
    );
    expect(port.calls.map((call) => call.$1), ['open', 'open']);
  });

  test(
    'one owner and shared admission return before replay and Settled',
    () async {
      final source = ControlledAcpObservation([_accepted]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final first = client.openConversation(_request);
      final second = client.openConversation(_request);
      expect(second, same(first));
      final owner = await first;
      expect(owner.state.openPending, isTrue);
      expect(owner.state.ready, isFalse);
      expect(owner.state.target, same(_target));
      expect(client.conversationForThread('thread'), same(owner));
      expect(await client.openConversation(_request), same(owner));
      final published = <List<AcpConversationContentItem>>[];
      final watch = owner.source.watch((s) => published.add(s.content));
      addTearDown(watch.cancel);
      _push(
        source,
        _page([for (var i = 0; i < 70; i++) _message(i, 'part $i')]),
      );
      final firstPage = await owner.source.waitFor(
        (s) => s.content.length == 70,
      );
      expect(owner.state.openPending, isTrue);
      expect(owner.state.history, AcpConversationHistory.loadReplay);
      expect(published, [same(firstPage.content)]);
      _push(
        source,
        _page([_message(69, ' continued'), _message(70, 'part 70')]),
      );
      final secondPage = await owner.source.waitFor(
        (s) => s.content.length == 71,
      );
      final messages = secondPage.content.cast<AcpConversationMessageItem>();
      expect(
        messages.map(
          (item) => (item.chunks.first.content as AcpTextContentView).text,
        ),
        List.generate(71, (i) => 'part $i'),
      );
      expect(
        messages[69].chunks.map(
          (chunk) => (chunk.content as AcpTextContentView).text,
        ),
        ['part 69', ' continued'],
      );
      expect(
        (firstPage.content.last as AcpConversationMessageItem).chunks,
        hasLength(1),
      );
      expect(published, [same(firstPage.content), same(secondPage.content)]);
      _push(source, _ready());
      await owner.source.waitFor((s) => s.ready);
      _push(source, _settled);
      await owner.source.waitFor((s) => !s.openPending);
      expect(port.calls.map((c) => c.$1), ['open']);
      watch.cancel();
      _push(source, _page([_message(71, 'new turn after Ready')]));
      await owner.source.waitFor((s) => s.content.length == 72);
      _push(source, _page([_message(71, ' continues live')]));
      final live = await owner.source.waitFor((s) {
        final last = s.content.last as AcpConversationMessageItem;
        return last.chunks.length == 2;
      });
      expect(live.content, hasLength(72));
      expect(
        (live.content.last as AcpConversationMessageItem).chunks.map(
          (chunk) => (chunk.content as AcpTextContentView).text,
        ),
        ['new turn after Ready', ' continues live'],
      );
      expect(source.closeSignals, 0);
    },
  );

  test(
    'ordered setup and config replacement preserve unrelated identities',
    () async {
      final modes = AcpSessionModeStateView(
        currentModeId: const AcpModeId('ask'),
        availableModes: const [
          AcpSessionModeView(id: AcpModeId('ask'), name: 'Ask'),
        ],
      );
      final before = AcpConfigOptionsUpdateView(
        configOptions: const [
          AcpSessionConfigOptionView(
            id: _configId,
            name: 'Before',
            kind: AcpBooleanConfigView(currentValue: false),
          ),
        ],
      );
      final source = ControlledAcpObservation([
        _accepted,
        _update(before),
        _ready(configOptions: [], modes: modes),
        _settled,
      ]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      expect(
        owner.state.configOptions,
        isEmpty,
        reason: 'Ready replaces replay config',
      );
      expect(owner.state.usesLegacyModes, isFalse);
      await expectLater(
        () => owner.setMode(const AcpModeId('ask')),
        throwsA(isA<AcpBusinessFailureView>()),
      );
      final state = owner.state;
      _push(source, _text('body'));
      await owner.source.waitFor((s) => s.content.isNotEmpty);
      expect(owner.state.configOptions, same(state.configOptions));
      expect(owner.state.modes, same(state.modes));
      expect(owner.state.pendingPermissions, same(state.pendingPermissions));
      final content = owner.state.content;
      final plan = AcpPlanView(
        entries: const [
          AcpPlanEntryView(
            content: 'one',
            priority: AcpPlanPriorityView.high,
            status: AcpPlanStatusView.inProgress,
          ),
        ],
      );
      _push(source, _update(plan));
      await owner.source.waitFor((s) => s.plan != null);
      expect(owner.state.plan, same(plan));
      expect(owner.state.content, same(content));
      _push(source, _update(before));
      await owner.source.waitFor(
        (s) => identical(s.configOptions, before.configOptions),
      );
      expect(owner.state.content, same(content));
      expect(owner.state.plan, same(plan));
      expect(() => owner.state.content.clear(), throwsUnsupportedError);
    },
  );

  test('entry pages apply explicit parts, duplicate blocks and complete tool replacements by position', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    const duplicate = AcpContentChunkView(
      content: AcpTextContentView(text: 'duplicate'),
    );
    final firstTool = AcpToolCallView(
      toolCallId: const AcpToolCallId('same-id'),
      title: 'first',
      kind: AcpToolKindView.read,
      status: AcpToolCallStatusView.inProgress,
      rawOutput: const AcpJsonString('old'),
    );
    final finalTool = AcpToolCallView(
      toolCallId: const AcpToolCallId('same-id'),
      title: 'complete',
      kind: AcpToolKindView.read,
      status: AcpToolCallStatusView.completed,
    );
    _push(
      source,
      _page([
        _message(0, 'thought', kind: AcpEntryKindView.thought),
        _message(0, 'text', part: 1),
        AcpToolEntryChangeView(index: 1, call: firstTool),
        AcpToolEntryChangeView(index: 2, call: firstTool),
      ]),
    );
    final initial = await owner.source.waitFor(
      (state) => state.content.length == 3,
    );
    _push(
      source,
      _page([
        AcpMessageEntryChangeView(
          index: 0,
          part: 1,
          kind: AcpEntryKindView.text,
          chunks: [duplicate, duplicate],
        ),
        _message(0, 'another thought', part: 2, kind: AcpEntryKindView.thought),
        AcpToolEntryChangeView(index: 2, call: finalTool),
        AcpOtherEntryChangeView(
          index: 3,
          update: const AcpNoticeView(
            title: 'information',
            severity: AcpNoticeSeverityView.known(
              AcpNoticeSeverityKindView.info,
            ),
          ),
        ),
      ]),
    );
    final finalState = await owner.source.waitFor(
      (state) => state.content.length == 4,
    );
    final message = finalState.content.first as AcpConversationMessageItem;
    expect(message.parts.map((part) => part.kind), [
      AcpEntryKindView.thought,
      AcpEntryKindView.text,
      AcpEntryKindView.thought,
    ]);
    expect(message.parts[1].chunks.skip(1), [same(duplicate), same(duplicate)]);
    expect(
      (initial.content.first as AcpConversationMessageItem).parts[1].chunks,
      hasLength(1),
    );
    expect(finalState.content[1], same(initial.content[1]));
    expect(
      (finalState.content[2] as AcpConversationToolItem).fields.rawOutput,
      isNull,
    );
    expect(
      (finalState.content[2] as AcpConversationToolItem).fields.status,
      AcpToolCallStatusView.completed,
    );
  });

  test('config failure retains intervening notification and blocks first send until acknowledged', () async {
    final source = ControlledAcpObservation([
      _accepted,
      _ready(configOptions: []),
      _settled,
    ]);
    final port = _port(source)..configureResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final configure = owner.configure(_configId, _value);
    await expectLater(
      () => owner.configure(_configId, _value),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    final pushed = AcpConfigOptionsUpdateView(
      configOptions: const [
        AcpSessionConfigOptionView(
          id: _configId,
          name: 'Pushed',
          kind: AcpBooleanConfigView(currentValue: true),
        ),
      ],
    );
    _push(source, _update(pushed));
    await owner.source.waitFor(
      (s) => identical(s.configOptions, pushed.configOptions),
    );
    final failure = AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.invalidOption,
      message: 'set rejected',
    );
    final check = expectLater(configure, throwsA(same(failure)));
    port.configureResult!.completeError(failure);
    await check;
    expect(owner.state.configPending, isFalse);
    expect(owner.state.configOptions, same(pushed.configOptions));
    expect(owner.state.configError, same(failure));
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    expect(port.calls.where((c) => c.$1 == 'prompt'), isEmpty);
    owner.dismissError();
    expect(await owner.send(_input), same(_run));
    expect((port.calls.last.$2 as AcpPromptRequestView).target, same(_target));
  });

  test('config success waits for ordered result and does not roll back later pushes', () async {
    final source = ControlledAcpObservation([
      _accepted,
      _ready(configOptions: []),
      _settled,
    ]);
    final port = _port(source)..configureResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final configured = owner.configure(_configId, _value);
    port.configureResult!.complete();
    await configured;
    expect(
      owner.state.configPending,
      isTrue,
      reason: 'Command Future is not a configuration snapshot',
    );
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    final response = AcpConfiguredResponseView(configOptions: []);
    _push(source, _event(AcpConfiguredEventView(response)));
    await owner.source.waitFor((s) => !s.configPending);
    expect(owner.state.configOptions, same(response.configOptions));
    expect(owner.state.configError, isNull);
    final notification = AcpConfigOptionsUpdateView(
      configOptions: const [
        AcpSessionConfigOptionView(
          id: _configId,
          name: 'Newest',
          kind: AcpBooleanConfigView(currentValue: false),
        ),
      ],
    );
    _push(source, _update(notification));
    await owner.source.waitFor(
      (s) => identical(s.configOptions, notification.configOptions),
    );
    expect(await owner.send(_input), _run);
  });

  test('legacy mode uses formal command and notifications only when config is absent', () async {
    final modes = AcpSessionModeStateView(
      currentModeId: const AcpModeId('ask'),
      availableModes: const [
        AcpSessionModeView(id: AcpModeId('act'), name: 'Act'),
      ],
    );
    final source = ControlledAcpObservation([
      _accepted,
      _ready(modes: modes),
      _settled,
    ]);
    final port = _port(source)..modeResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.usesLegacyModes, isTrue);
    final set = owner.setMode(const AcpModeId('act'));
    _push(source, _event(const AcpModeSetEventView(AcpModeId('act'))));
    await owner.source.waitFor(
      (s) => s.modes?.currentModeId == const AcpModeId('act'),
    );
    expect(owner.state.configPending, isTrue);
    port.modeResult!.complete();
    await set;
    expect(owner.state.configPending, isFalse);
    expect(port.calls.last.$1, 'setMode');
    expect((port.calls.last.$2 as AcpSetModeRequestView).target, same(_target));
  });

  test('permission and interrupt continue during set; stale and unoffered answers never cross port', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source)..configureResult = Completer<void>();
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.send(_input);
    final set = owner.configure(_configId, _value);
    final permission = _permission();
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    expect(owner.state.pendingPermissions.single, same(permission));
    expect(owner.state.pendingPermissions.single.request.options.length, 2);
    await expectLater(
      owner.answerPermission(
        _permissionId,
        const AcpPermissionOptionId('invented'),
      ),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    await owner.answerPermission(
      _permissionId,
      const AcpPermissionOptionId('reject'),
    );
    final answer = port.calls.last.$2 as AcpPermissionAnswerRequestView;
    expect(answer.target, same(_target));
    expect(answer.permissionId, same(_permissionId));
    expect(answer.optionId, const AcpPermissionOptionId('reject'));
    expect(answer.rememberForSession, isFalse);
    await expectLater(
      owner.answerPermission(_permissionId, null),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    // Ineligible permission rejects rememberForSession without crossing port.
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    await expectLater(
      owner.answerPermission(
        _permissionId,
        const AcpPermissionOptionId('once'),
        rememberForSession: true,
      ),
      throwsA(
        isA<AcpBusinessFailureView>().having(
          (e) => e.kind,
          'kind',
          AcpBusinessFailureKindView.invalidOption,
        ),
      ),
    );
    await owner.answerPermission(_permissionId, null);
    // Eligible permission allows rememberForSession with unique allowOnce only.
    final rememberable = AcpPermissionEventView(
      id: _permissionId,
      request: permission.request,
      canRememberForSession: true,
    );
    _push(source, _event(rememberable));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    await expectLater(
      owner.answerPermission(
        _permissionId,
        const AcpPermissionOptionId('reject'),
        rememberForSession: true,
      ),
      throwsA(
        isA<AcpBusinessFailureView>().having(
          (e) => e.kind,
          'kind',
          AcpBusinessFailureKindView.invalidOption,
        ),
      ),
    );
    await owner.answerPermission(
      _permissionId,
      const AcpPermissionOptionId('once'),
      rememberForSession: true,
    );
    final rememberedAnswer =
        port.calls.last.$2 as AcpPermissionAnswerRequestView;
    expect(rememberedAnswer.optionId, const AcpPermissionOptionId('once'));
    expect(rememberedAnswer.rememberForSession, isTrue);
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    _push(source, _runningActivity(_run));
    await owner.source.waitFor((s) => s.activity.stoppableRun == _run);
    await owner.interrupt();
    expect(owner.state.pendingPermissions, isEmpty);
    expect(
      owner.state.activeRun,
      _run,
      reason: 'Interrupt is not prompt completion',
    );
    expect((port.calls.last.$2 as AcpInterruptRequestView).run, _run);
    final answerCalls = port.calls
        .where((call) => call.$1 == 'answerPermission')
        .length;
    _push(source, _event(permission));
    _push(source, _text('tail while configuring'));
    await owner.source.waitFor((s) => s.content.length == 1);
    expect(owner.state.pendingPermissions, isEmpty);
    await expectLater(
      owner.answerPermission(_permissionId, null),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    expect(
      port.calls.where((call) => call.$1 == 'answerPermission'),
      hasLength(answerCalls),
    );
    _push(
      source,
      _event(
        AcpConfiguredEventView(AcpConfiguredResponseView(configOptions: [])),
      ),
    );
    port.configureResult!.complete();
    await set;
    await owner.source.waitFor((s) => !s.configPending);
  });

  test(
    'Completed before prompt Future and late old Future cannot reset a new run',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final oldResult = Completer<AcpRunIdView>();
      final port = _port(source)..promptResult = oldResult;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      final first = owner.send(_input);
      expect(owner.state.sendPending, isTrue);
      final completed = _completion(_run);
      _push(source, _event(AcpCompletedEventView(completed)));
      await owner.source.waitFor((s) => s.lastCompleted != null);
      expect(owner.state.sendPending, isFalse);
      port.promptResult = null;
      port.run = _nextRun;
      expect(await owner.send(_input), _nextRun);
      oldResult.complete(_run);
      expect(await first, _run);
      expect(owner.state.activeRun, _nextRun);
      expect(owner.state.lastCompleted, same(completed));
      _push(source, _text('not completion'));
      await owner.source.waitFor((s) => s.content.length == 1);
      expect(owner.state.activeRun, _nextRun);
      _push(source, _event(AcpCompletedEventView(_completion(_nextRun))));
      await owner.source.waitFor((s) => s.activeRun == null);
    },
  );

  for (final hostCompletesFirst in [false, true]) {
    test('a delayed send receipt cannot restore a previous run '
        '(host completion first: $hostCompletesFirst)', () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final receipt = Completer<AcpRunIdView>();
      final port = _port(source)..promptResult = receipt;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);

      final sending = owner.send(_input);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      _push(source, _event(AcpHostPromptStartedEventView(_nextRun)));
      if (hostCompletesFirst) {
        _push(source, _event(AcpCompletedEventView(_completion(_nextRun))));
        await owner.source.waitFor((s) => s.lastCompleted?.run == _nextRun);
      } else {
        await owner.source.waitFor((s) => s.activeRun == _nextRun);
      }

      receipt.complete(_run);
      expect(await sending, _run);
      expect(owner.state.activeRun, hostCompletesFirst ? null : _nextRun);
    });
  }

  test(
    'a composer replacement holds its slot through old run completion',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final receipt = Completer<AcpComposerReceipt>();
      final port = _port(source)..composerResult = receipt;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      await owner.send(_input);

      final replacing = owner.submitComposer('replacement', 'next', []);
      await Future.any([port.enteredComposer.future, replacing]);
      final request =
          port.calls.singleWhere((call) => call.$1 == 'submitComposer').$2
              as AcpComposerRequest;
      expect(request.expectedActiveRun, _run);
      expect(request.target.instance, _target.instance);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted?.run == _run);
      expect(owner.state.activeRun, isNull);
      expect(owner.state.sendPending, isTrue);
      await expectLater(
        owner.submitComposer('duplicate', 'again', []),
        throwsA(
          isA<AcpBusinessFailureView>().having(
            (error) => error.kind,
            'kind',
            AcpBusinessFailureKindView.busy,
          ),
        ),
      );
      expect(
        port.calls.where((call) => call.$1 == 'prepareComposer'),
        hasLength(1),
      );
      receipt.complete(
        AcpComposerReceipt(
          operationId: 'replacement',
          targetInstance: _target.instance,
          run: _nextRun,
          submittedPresentation: [],
        ),
      );
      expect((await replacing).run, _nextRun);
      expect(owner.state.activeRun, _nextRun);
      expect(owner.state.sendPending, isFalse);
    },
  );

  test('a host prompt completion leaves a competing send pending', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final receipt = Completer<AcpRunIdView>();
    final client = AcpSessionClient(
      port: _port(source)..promptResult = receipt,
    );
    addTearDown(client.dispose);
    final owner = await _open(client);

    final sending = owner.send(_input);
    _push(source, _event(AcpHostPromptStartedEventView(_run)));
    _push(source, _text('host prompt output'));
    _push(source, _event(AcpCompletedEventView(_completion(_run))));
    await owner.source.waitFor((s) => s.lastCompleted?.run == _run);
    expect(owner.state.sendPending, isTrue);

    receipt.complete(_nextRun);
    expect(await sending, _nextRun);
    expect(owner.state.activeRun, _nextRun);
    expect(owner.state.sendPending, isFalse);
    _push(
      source,
      _page([_message(1, _input.single.text, kind: AcpEntryKindView.user)]),
    );
    final state = await owner.source.waitFor((s) => s.content.length == 2);
    final echoed = state.content.last as AcpConversationMessageItem;
    expect(echoed.kind, AcpConversationMessageKind.user);
    expect(
      echoed.chunks.single.content,
      isA<AcpTextContentView>().having(
        (chunk) => chunk.text,
        'text',
        _input.single.text,
      ),
    );
  });

  test(
    'an old interrupt receipt keeps the next host prompt permission',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final receipt = Completer<void>();
      final port = _port(source)..interruptResult = receipt;
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);

      _push(source, _event(AcpHostPromptStartedEventView(_run)));
      await owner.source.waitFor((s) => s.activeRun == _run);
      _push(source, _runningActivity(_run));
      await owner.source.waitFor((s) => s.activity.stoppableRun == _run);
      final stopping = owner.interrupt();
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      _push(source, _event(AcpHostPromptStartedEventView(_nextRun)));
      final permission = _permission();
      _push(source, _event(permission));
      await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);

      receipt.complete();
      await stopping;
      expect(owner.state.activeRun, _nextRun);
      expect(owner.state.pendingPermissions, [permission]);
    },
  );

  test('only initialized capabilities enable nontext blocks; capabilities stay nullable', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(owner.state.capabilities, isNull);
    const image = [AcpImageContentView(data: 'base64', mimeType: 'image/png')];
    await expectLater(
      owner.send(image),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    _push(source, _event(const AcpInitializedEventView(_capabilities)));
    await owner.source.waitFor((s) => s.capabilities != null);
    expect(owner.state.capabilities, same(_capabilities));
    await expectLater(
      owner.send(const [
        AcpAudioContentView(data: 'audio', mimeType: 'audio/wav'),
      ]),
      throwsA(isA<AcpBusinessFailureView>()),
    );
    expect(await owner.send(image), _run);
    expect(port.calls.where((c) => c.$1 == 'prompt').length, 1);
  });

  for (final end in ['gap', 'eof', 'failure']) {
    test(
      '$end preserves active run without success or automatic reopen',
      () async {
        final source = ControlledAcpObservation([
          _accepted,
          _ready(),
          _settled,
        ]);
        final port = _port(source);
        final client = AcpSessionClient(port: port);
        addTearDown(client.dispose);
        final owner = await _open(client);
        await owner.send(_input);
        if (end == 'gap') {
          _push(
            source,
            _event(const AcpGapEventView(AcpObservationGapView.windowExceeded)),
          );
        } else if (end == 'eof') {
          _push(source, null);
        } else {
          source.read!.completeError(StateError('disconnected'));
        }
        await owner.source.waitFor((s) => s.observationEnded);
        expect(owner.state.disconnected, end == 'eof');
        expect(owner.state.history, AcpConversationHistory.loadReplay);
        expect(owner.state.activeRun, _run);
        expect(owner.state.lastCompleted, isNull);
        await expectLater(
          owner.send(_input),
          throwsA(isA<AcpBusinessFailureView>()),
        );
        expect(port.calls.map((c) => c.$1), ['open', 'prompt']);
      },
    );
  }

  test('resource links do not require embedded context capability', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    const link = AcpResourceLinkView(name: 'file', uri: 'file:///example');
    expect(await owner.send(const [link]), _run);
    expect(owner.state.capabilities, isNull);
    expect(
      (port.calls.last.$2 as AcpPromptRequestView).content.single,
      same(link),
    );
  });

  test(
    'peer completion does not clear the original run cleanup identity',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      await owner.send(_input);
      _push(source, _event(AcpRunStoppingEventView(_run, true)));
      await owner.source.waitFor((s) => s.stoppingRun == _run);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted?.run == _run);
      expect(owner.state.activeRun, isNull);
      expect(owner.state.stoppingRun, _run);
      _push(
        source,
        _event(
          AcpActivityUpdatedEventView((
            kind: AcpSessionActivityKind.stopping,
            promptRun: _run,
            parkedRun: null,
            detail: null,
          )),
        ),
      );
      await owner.source.waitFor(
        (s) => s.activity.kind == AcpSessionActivityKind.stopping,
      );
      await owner.interrupt();
      expect((port.calls.last.$2 as AcpInterruptRequestView).run, _run);

      _push(source, _event(AcpActivityUpdatedEventView(acpIdleActivity)));
      _push(source, _event(AcpRunStoppingEventView(_run, false)));
      await owner.source.waitFor((s) => s.stoppingRun == null);
      port.run = _nextRun;
      await owner.send(_input);
      _push(source, _event(AcpRunStoppingEventView(_run, true)));
      _push(source, _event(AcpRunStoppingEventView(_nextRun, true)));
      await owner.source.waitFor((s) => s.stoppingRun == _nextRun);
      _push(source, _event(AcpRunStoppingEventView(_run, false)));
      _push(source, _event(AcpCompletedEventView(_completion(_nextRun))));
      await owner.source.waitFor((s) => s.lastCompleted?.run == _nextRun);
      expect(owner.state.stoppingRun, _nextRun);
    },
  );

  test(
    'late interrupt completion cannot clear the next run permission',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final port = _port(source)..interruptResult = Completer<void>();
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      await owner.send(_input);
      _push(source, _runningActivity(_run));
      await owner.source.waitFor((s) => s.activity.stoppableRun == _run);
      final interrupting = owner.interrupt();
      _push(source, _event(AcpActivityUpdatedEventView(acpIdleActivity)));
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted != null);
      port.run = _nextRun;
      await owner.send(_input);
      final permission = _permission();
      _push(source, _event(permission));
      await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
      port.interruptResult!.complete();
      await interrupting;
      expect(owner.state.activeRun, _nextRun);
      expect(owner.state.pendingPermissions.single, same(permission));
    },
  );

  test('permission failure retains request and explicit cancellation reaches original responder', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    addTearDown(client.dispose);
    final owner = await _open(client);
    final permission = _permission();
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    final error = StateError('answer failed');
    port.commandError = error;
    await expectLater(
      owner.answerPermission(_permissionId, null),
      throwsA(same(error)),
    );
    expect(owner.state.pendingPermissions.single, same(permission));
    port.commandError = null;
    await owner.answerPermission(_permissionId, null);
    expect(owner.state.pendingPermissions, isEmpty);
    final answer = port.calls.last.$2 as AcpPermissionAnswerRequestView;
    expect(answer.optionId, isNull);
    expect(answer.permissionId, same(_permissionId));
    _push(source, _event(permission));
    await owner.source.waitFor((s) => s.pendingPermissions.isNotEmpty);
    expect(await owner.closeMember(), same(port.closeValue));
    expect(owner.state.pendingPermissions, isEmpty);
    expect(owner.state.ready, isFalse);
    expect(
      source.closeSignals,
      0,
      reason: 'Business close is distinct from observation release',
    );
  });

  test(
    'Completed before same prompt Future cannot resurrect its active run',
    () async {
      final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
      final port = _port(source)..promptResult = Completer<AcpRunIdView>();
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await _open(client);
      final sending = owner.send(_input);
      _push(source, _event(AcpCompletedEventView(_completion(_run))));
      await owner.source.waitFor((s) => s.lastCompleted != null);
      port.promptResult!.complete(_run);
      await sending;
      expect(owner.state.sendPending, isFalse);
      expect(owner.state.activeRun, isNull);
    },
  );

  test(
    'resident without observation makes unavailable temporary history explicit',
    () async {
      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(target: _target, hasObservation: false),
        _settled,
      ])..eof = true;
      final port = _port(source);
      final client = AcpSessionClient(port: port);
      addTearDown(client.dispose);
      final owner = await client.openConversation(_request);
      await owner.source.waitFor((s) => s.observationEnded);
      expect(
        owner.state.history,
        AcpConversationHistory.residentWithoutObservation,
      );
      expect(owner.state.ready, isFalse);
      expect(owner.state.openPending, isFalse);
      expect(owner.state.content, isEmpty);
      expect(owner.state.capabilities, isNull);
      expect(port.calls.map((c) => c.$1), ['open']);
    },
  );

  test('Client dispose joins owner read and retains failed cleanup for retry without closing business', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final port = _port(source);
    final client = AcpSessionClient(port: port);
    final owner = await _open(client);
    source.cleanupError = StateError('release failed');
    await expectLater(client.dispose(), throwsStateError);
    expect(client.conversationForThread('thread'), same(owner));
    expect(source.read!.isCompleted, isTrue);
    source.cleanupError = null;
    source.cleanup = Completer<void>();
    var done = false;
    final disposing = client.dispose().then((_) => done = true);
    await Future<void>.delayed(Duration.zero);
    expect(done, isFalse);
    source.cleanup!.complete();
    await disposing;
    expect(client.conversationForThread('thread'), isNull);
    expect(port.calls.map((c) => c.$1), ['open']);
    await expectLater(
      owner.send(_input),
      throwsA(isA<AcpObservationDisposed>()),
    );
  });

  test('dispose during admission releases late resource and joins its owner admission', () async {
    final port = ControlledAcpBusinessPort()
      ..admission = Completer<AcpSessionObservationPort>();
    final client = AcpSessionClient(port: port);
    final opening = client.openConversation(_request);
    final rejected = expectLater(
      opening,
      throwsA(isA<AcpObservationDisposed>()),
    );
    final disposing = client.dispose();
    final source = ControlledAcpObservation([_accepted])
      ..cleanup = Completer<void>();
    port.admission!.complete(source);
    await rejected;
    var done = false;
    unawaited(disposing.then((_) => done = true));
    await Future<void>.delayed(Duration.zero);
    expect(done, isFalse);
    source.cleanup!.complete();
    await disposing;
    expect(source.closes, 1);
    expect(port.calls.map((c) => c.$1), ['open']);
  });

  test('resident replay does not regress the accepted usage and session info snapshot', () async {
    final snapshot = AcpSessionInfoSnapshotView(
      usage: AcpUsageSnapshotView(
        used: BigInt.from(48000),
        size: BigInt.from(200000),
        updatedAt: 1700000010,
      ),
      cost: const AcpCostSnapshotView(
        amount: '0.42',
        currency: 'USD',
        updatedAt: 1700000011,
      ),
      textPerformance: const AcpTextPerformanceSnapshotView(
        estimatedOutputTokens: 120,
        responseMillis: 2500,
        updatedAt: 1700000012,
      ),
      lastStopReason: 'endTurn',
      serverInfo: const AcpServerInfoView(
        name: 'claude-code',
        version: '1.4.5',
        title: 'Claude Code',
      ),
      activeConfig: const [
        AcpConfigItemSnapshotView(
          id: 'model',
          name: 'Model',
          category: 'model',
          valueId: 'sonnet',
          valueLabel: 'Claude Sonnet',
        ),
      ],
      completedTurns: 3,
      updatedAt: 1700000012,
    );
    final source = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: _target,
        hasObservation: true,
        infoSnapshot: snapshot,
      ),
      _page([
        AcpOtherEntryChangeView(
          index: 0,
          update: AcpUsageUpdateView(
            used: BigInt.from(1000),
            size: BigInt.from(10000),
            cost: const AcpCostView(amount: '0.1', currency: 'USD'),
          ),
        ),
      ]),
      _ready(),
      _settled,
    ]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    expect(
      (owner.state.content.single as AcpConversationUpdateItem).update,
      isA<AcpUsageUpdateView>().having(
        (usage) => usage.used,
        'historical usage',
        BigInt.from(1000),
      ),
    );
    expect(owner.state.metricsLive, isFalse);
    expect(owner.state.latestUsage?.used, BigInt.from(48000));
    expect(owner.state.latestUsage?.size, BigInt.from(200000));
    expect(owner.state.latestCost, (amount: '0.42', currency: 'USD'));
    expect(owner.state.textPerformance, (
      estimatedOutputTokens: 120,
      responseMillis: 2500,
    ));
    expect(owner.state.serverInfo?.version, '1.4.5');
    expect(owner.state.snapshotConfig.single.valueLabel, 'Claude Sonnet');
    expect(owner.state.lastStopReasonRaw, 'endTurn');
    expect(owner.state.completedTurns, 3);
    expect(
      owner.state.snapshotUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000012 * 1000, isUtc: true),
    );
    expect(
      owner.state.usageUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000010 * 1000, isUtc: true),
    );
    expect(
      owner.state.costUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000011 * 1000, isUtc: true),
    );
    expect(
      owner.state.textPerformanceUpdatedAt,
      DateTime.fromMillisecondsSinceEpoch(1700000012 * 1000, isUtc: true),
    );
  });

  test(
    'resident estimate keeps its run and progress across retained text',
    () async {
      const baseline = (estimatedOutputTokens: 120, responseMillis: 2500);
      const earlier = (estimatedOutputTokens: 10, responseMillis: 500);
      const live = (estimatedOutputTokens: 140, responseMillis: 2600);
      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(
          target: _target,
          hasObservation: true,
          infoSnapshot: AcpSessionInfoSnapshotView(
            textPerformance: const AcpTextPerformanceSnapshotView(
              estimatedOutputTokens: 120,
              responseMillis: 2500,
              updatedAt: 1700000012,
            ),
            textPerformanceRun: _nextRun,
            completedTurns: 1,
            updatedAt: 1700000012,
          ),
        ),
        _ready(),
        _settled,
      ]);
      final client = AcpSessionClient(port: _port(source));
      addTearDown(client.dispose);
      final owner = await _open(client);
      final baselineTime = owner.state.textPerformanceUpdatedAt;

      _push(source, _timedText('earlier run', earlier, run: _run));
      _push(
        source,
        _event(
          AcpCompletedEventView(_completion(_run, textPerformance: earlier)),
        ),
      );
      _push(
        source,
        _timedText('earlier in current run', earlier, run: _nextRun),
      );
      _push(
        source,
        _event(
          AcpActiveSkillsUpdatedEventView([('baseline consumed', 'project')]),
        ),
      );
      await owner.source.waitFor(
        (state) =>
            state.activeSkills.contains(('baseline consumed', 'project')),
      );
      expect(owner.state.lastCompleted, isNull);
      expect(owner.state.completedTurns, 1);
      expect(owner.state.textPerformance, baseline);
      expect(owner.state.textPerformanceUpdatedAt, baselineTime);

      _push(source, _timedText('current output', live, run: _nextRun));
      _push(
        source,
        _event(AcpActiveSkillsUpdatedEventView([('skill', 'project')])),
      );
      await owner.source.waitFor(
        (state) => state.activeSkills.contains(('skill', 'project')),
      );
      expect(owner.state.textPerformance, live);
    },
  );

  test('live metric timestamps advance independently when cost is omitted or performance updates', () async {
    final source = ControlledAcpObservation([_accepted, _ready(), _settled]);
    final client = AcpSessionClient(port: _port(source));
    addTearDown(client.dispose);
    final owner = await _open(client);
    await owner.source.waitFor((s) => s.ready);

    _push(
      source,
      _event(
        AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpUsageUpdateView(
              used: BigInt.from(100),
              size: BigInt.from(1000),
              cost: const AcpCostView(amount: '0.1', currency: 'USD'),
            ),
          ),
        ),
      ),
    );
    await owner.source.waitFor((s) => s.latestCost != null);
    final firstCostAt = owner.state.costUpdatedAt;
    final firstUsageAt = owner.state.usageUpdatedAt;
    expect(firstCostAt, isNotNull);
    expect(firstUsageAt, isNotNull);
    expect(owner.state.textPerformanceUpdatedAt, isNull);

    await Future<void>.delayed(const Duration(milliseconds: 5));
    _push(
      source,
      _event(
        AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpUsageUpdateView(
              used: BigInt.from(200),
              size: BigInt.from(1000),
            ),
          ),
        ),
      ),
    );
    await owner.source.waitFor((s) => s.latestUsage?.used == BigInt.from(200));
    expect(owner.state.usageUpdatedAt!.isAfter(firstUsageAt!), isTrue);
    expect(owner.state.costUpdatedAt, firstCostAt);
    expect(owner.state.textPerformanceUpdatedAt, isNull);

    _push(
      source,
      _event(
        const AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: _remote,
            update: AcpAgentMessageChunkView(
              AcpContentChunkView(content: AcpTextContentView(text: 'hi')),
            ),
          ),
          textPerformance: (estimatedOutputTokens: 16, responseMillis: 500),
        ),
      ),
    );
    await owner.source.waitFor((s) => s.textPerformanceUpdatedAt != null);
    expect(owner.state.costUpdatedAt, firstCostAt);
  });
}
