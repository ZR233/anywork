import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_permission_connector.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_timeline_connector.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_workspace_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_configuration_view_model.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_plan_card_view_model.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_status_bar_view_model.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/platform/clipboard_attachments.dart';
import 'package:anywork/src/shared/composer_configuration_bar.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/widgets/attachment_display.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/message_attachment_previews.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/timeline_preview_fixtures.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart'
    show AttachmentRef, AttachmentModalityView, AttachmentSource;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'acp_components_support.dart';
import '../support/pump_client_future.dart';
import '../../../anywork_client/test/support/timeline_transport.dart'
    show TestConversationTransport;

final class _DelayedClipboardReader implements ClipboardAttachmentReader {
  var result = Completer<ClipboardAttachment?>();

  @override
  Future<ClipboardAttachment?> read() => result.future;
}

final class _AttachmentTransport extends TestConversationTransport {
  final cancelledOperations = <String>[];
  final previewReads = <(String, String)>[];
  final Map<String, String> acpFileDisplays = {};

  @override
  Future<Uint8List> readThreadAttachment(
    String threadId,
    String attachmentId,
  ) async {
    previewReads.add((threadId, attachmentId));
    return TimelinePreviewFixtures.imageBytes;
  }

  @override
  Future<String?> readAcpFileDisplay(String threadId, String displayId) async =>
      acpFileDisplays[displayId];

  @override
  Future<bool> cancelComposerOperation(String operationId) async {
    cancelledOperations.add(operationId);
    return true;
  }
}

AcpActivityUpdatedEventView _promptActivity(
  AcpRunIdView run, {
  AcpSessionActivityKind kind = AcpSessionActivityKind.running,
}) => AcpActivityUpdatedEventView((
  kind: kind,
  promptRun: run,
  parkedRun: null,
  detail: null,
));

IconButton _sendButtonWidget(WidgetTester tester, String threadId) {
  final primary = find.byKey(
    ValueKey(AcpViewKeyValues.composerPrimaryAction(threadId)),
  );
  return tester.widget<IconButton>(primary);
}

Future<void> _pasteShortcut(WidgetTester tester) async {
  final modifier = defaultTargetPlatform == TargetPlatform.macOS
      ? LogicalKeyboardKey.metaLeft
      : LogicalKeyboardKey.controlLeft;
  await tester.sendKeyDownEvent(modifier);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
  await tester.sendKeyUpEvent(modifier);
}

void main() {
  testWidgets(
    'ACP cancels the original idle submission while awaiting its receipt',
    (tester) async {
      final transport = _AttachmentTransport();
      final harness = await AcpComponentHarness.create(transport: transport);
      addTearDown(() => harness.close(tester));
      harness.port.composerResult = Completer<AcpComposerReceipt>();
      addTearDown(() {
        if (!harness.port.composerResult!.isCompleted) {
          harness.port.composerResult!.completeError(
            AcpBusinessFailureView(
              kind: AcpBusinessFailureKindView.busy,
              message: 'test teardown',
            ),
          );
        }
      });
      final draft = harness.client.drafts.composer('thread');
      draft.updateDraft('keep the submitted draft on failure');
      await tester.pumpWidget(
        harness.scope(const AcpComposerConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      final action = find.byKey(
        ValueKey(AcpViewKeyValues.composerPrimaryAction('thread')),
      );
      await tester.tap(action);
      await pumpClientFuture(
        tester,
        harness.port.enteredComposer.future,
        'real composer dispatch',
      );
      expect(harness.owner.state.activeRun, isNull);
      final request =
          harness.port.calls
                  .singleWhere((call) => call.$1 == 'submitComposer')
                  .$2
              as AcpComposerRequest;
      final button = _sendButtonWidget(tester, 'thread');
      expect(button.onPressed, isNotNull);
      expect(button.tooltip, '取消发送准备');
      harness.port.onCancelComposer = (cancelled) async {
        expect(cancelled, same(request));
        harness.port.composerResult!.completeError(
          AcpBusinessFailureView(
            kind: AcpBusinessFailureKindView.cancelled,
            message: 'not admitted',
          ),
        );
        return true;
      };
      await tester.tap(action);
      expect(
        harness.port.calls.where((call) => call.$1 == 'interrupt'),
        isEmpty,
      );
      expect(
        harness.port.calls.where((call) => call.$1 == 'submitComposer'),
        hasLength(1),
      );
      expect(transport.cancelledOperations, isEmpty);
      await pumpClientUntil(
        tester,
        () => !draft.state.isSubmissionPending,
        'cancelled submit settled',
      );
      expect(harness.port.calls.where((call) => call.$1 == 'cancelComposer'), [
        ('cancelComposer', request),
      ]);
      expect(harness.owner.state.activeRun, isNull);
      expect(harness.owner.state.content, isEmpty);
      expect(draft.state.draft, 'keep the submitted draft on failure');
    },
  );

  testWidgets('ACP preparing before activeRun shows an enabled cancel action', (
    tester,
  ) async {
    var cancelled = 0;
    await tester.pumpWidget(
      acpTestApp(
        AcpConversationComposerView(
          state: const AcpComposerViewState(
            threadId: 'thread',
            submitting: true,
          ),
          onDraftChanged: (_) {},
          onSubmit: () => fail('must not send again'),
          onInterrupt: () => fail('no active run'),
          onCancelPreparation: () => cancelled++,
          onPickLocalAttachments: () async {},
          onAddRemoteAttachment: (_) async {},
          onRemoveAttachment: (_) async {},
        ),
      ),
    );
    final button = _sendButtonWidget(tester, 'thread');
    expect(button.onPressed, isNotNull);
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    expect(cancelled, 1);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  for (final viaKeyboard in [true, false]) {
    testWidgets(viaKeyboard ? 'ACP 运行中按回车提交文本替换' : 'ACP 运行中点击提交仅含附件的替换', (
      tester,
    ) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      final oldRun = AcpRunIdView(
        instance: BigInt.from(8),
        sequence: BigInt.one,
      );
      final nextRun = AcpRunIdView(
        instance: oldRun.instance,
        sequence: BigInt.two,
      );
      final result = Completer<AcpComposerReceipt>();
      h.port.composerResult = result;
      final draft = h.client.drafts.composer('thread');
      await tester.pumpWidget(
        h.scope(const AcpComposerConnector(threadId: 'thread')),
      );
      h.emit(_promptActivity(oldRun));
      h.emit(AcpHostPromptStartedEventView(oldRun));
      await tester.pumpAndSettle();
      final action = find.byKey(
        ValueKey(AcpViewKeyValues.composerPrimaryAction('thread')),
      );
      final input = find.byKey(
        ValueKey(AcpViewKeyValues.composerInput('thread')),
      );
      expect(find.byTooltip('中断'), findsOneWidget);
      if (viaKeyboard) {
        await tester.enterText(input, 'new prompt');
      } else {
        await pumpClientFuture(
          tester,
          draft.addRemoteAttachment('https://example.test/context.pdf'),
          'add remote attachment to the real draft',
        );
      }
      await tester.pump();
      expect(find.byTooltip('发送并继续'), findsOneWidget);
      expect(find.byTooltip('中断'), findsNothing);
      if (viaKeyboard) {
        await tester.testTextInput.receiveAction(TextInputAction.send);
      } else {
        await tester.tap(action);
      }
      await pumpClientFuture(
        tester,
        h.port.enteredComposer.future,
        'replacement dispatch',
      );
      final request =
          h.port.calls.singleWhere((call) => call.$1 == 'submitComposer').$2
              as AcpComposerRequest;
      expect(request.expectedActiveRun, oldRun);
      expect(request.text, viaKeyboard ? 'new prompt' : '');
      expect(
        request.attachments.map((ref) => ref.filename),
        viaKeyboard ? [] : ['context.pdf'],
      );
      expect(_sendButtonWidget(tester, 'thread').tooltip, '取消发送准备');
      await tester.enterText(input, 'later draft');
      await tester.testTextInput.receiveAction(TextInputAction.send);
      await tester.pump();
      expect(
        h.port.calls.where((call) => call.$1 == 'submitComposer'),
        hasLength(1),
      );
      expect(h.port.calls.where((call) => call.$1 == 'interrupt'), isEmpty);
      expect(
        h.port.calls.where((call) => call.$1 == 'cancelComposer'),
        isEmpty,
      );
      h.emit(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: oldRun,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.cancelled),
            ),
            summary: '',
            truncated: false,
            localStop: AcpLocalStopView.replacement,
          ),
        ),
      );
      await tester.pump();
      expect(h.owner.state.lastCompleted?.run, oldRun);
      expect(h.owner.state.lastStopReasonRaw, 'cancelled');
      expect(draft.state.isSubmissionPending, isTrue);
      final container = ProviderScope.containerOf(
        tester.element(find.byType(AcpComposerConnector)),
      );
      expect(
        container
            .read(acpSessionDetailViewModelProvider('thread'))
            .lastStopReason,
        isNull,
      );
      result.complete(
        AcpComposerReceipt(
          operationId: request.operationId,
          targetInstance: request.target.instance,
          run: nextRun,
          submittedPresentation: [],
        ),
      );
      await pumpClientUntil(
        tester,
        () => !draft.state.isSubmissionPending,
        'replacement receipt',
      );
      await tester.pumpAndSettle();
      expect(h.owner.state.activeRun, nextRun);
      expect(draft.state.draft, 'later draft');
    });
  }

  testWidgets('ACP 运行中输入文本后点击主按钮提交替换', (tester) async {
    final h = await AcpComponentHarness.create();
    addTearDown(() => h.close(tester));
    final previous = AcpRunIdView(
      instance: BigInt.from(8),
      sequence: BigInt.one,
    );
    final next = AcpRunIdView(
      instance: previous.instance,
      sequence: BigInt.two,
    );
    h.port.run = next;
    final draft = h.client.drafts.composer('thread');
    await tester.pumpWidget(
      h.scope(const AcpComposerConnector(threadId: 'thread')),
    );
    h.emit(_promptActivity(previous));
    h.emit(AcpHostPromptStartedEventView(previous));
    await tester.pumpAndSettle();
    expect(h.owner.state.activeRun, previous);
    expect(find.byTooltip('中断'), findsOneWidget);
    final action = find.byKey(
      ValueKey(AcpViewKeyValues.composerPrimaryAction('thread')),
    );
    final input = find.byKey(
      ValueKey(AcpViewKeyValues.composerInput('thread')),
    );
    await tester.enterText(input, 'one new input');
    await tester.pump();
    expect(find.byTooltip('发送并继续'), findsOneWidget);
    expect(find.byTooltip('中断'), findsNothing);
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);

    await tester.tap(action);
    await pumpClientUntil(
      tester,
      () => h.owner.state.activeRun == next && draft.state.draft.isEmpty,
      'the submitted text receipt advances the original running session',
    );
    final requests = h.port.calls
        .where((call) => call.$1 == 'submitComposer')
        .toList();
    expect(requests, hasLength(1));
    final request = requests.single.$2 as AcpComposerRequest;
    expect(request.expectedActiveRun, previous);
    expect(request.text, 'one new input');
    expect(h.port.calls.where((call) => call.$1 == 'interrupt'), isEmpty);
  });

  testWidgets('ACP 普通发送等待会话条目并原样显示对端块', (tester) async {
    final harness = await AcpComponentHarness.create();
    harness.port.run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    await harness.owner.send([const AcpTextContentView(text: 'hi')]);
    await tester.pumpAndSettle();
    expect(find.text('hi'), findsNothing);
    harness.entry(acpTextEntry(0, 'hi', kind: AcpEntryKindView.user));
    final host = AcpContentChunkView(
      content: AcpTextContentView(
        text: '[Studio Host State] 对端回放',
        annotations: AcpAnnotationsView(
          audience: [AcpContentRoleView.assistant],
        ),
      ),
    );
    harness.entry(
      AcpMessageEntryChangeView(
        index: 1,
        part: 0,
        kind: AcpEntryKindView.user,
        chunks: [host],
      ),
    );
    await tester.pump();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('hi'), findsOneWidget);
    expect(find.text('[Studio Host State] 对端回放'), findsOneWidget);
    final last = harness.owner.state.content.last as AcpConversationMessageItem;
    expect(last.parts.single.chunks.single, same(host));
  });

  testWidgets('ACP 本地发送用原正文和附件回执接管同一用户气泡', (tester) async {
    final transport = _AttachmentTransport();
    final harness = await AcpComponentHarness.create(transport: transport);
    addTearDown(() => harness.close(tester));
    final gate = harness.port.composerResult = Completer<AcpComposerReceipt>();
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();

    final bitmap = attachmentPreviewBmp();
    final directory = Directory.systemTemp.createTempSync('acp-pending-image');
    addTearDown(() => directory.deleteSync(recursive: true));
    final localImage = File.fromUri(directory.uri.resolve('location.bmp'))
      ..writeAsBytesSync(bitmap);
    final sending = harness.owner.submitComposer('operation', 'hi', [
      const AttachmentRef(
        id: 'source',
        filename: '原始文件.pdf',
        mediaType: 'application/pdf',
        modality: AttachmentModalityView.file,
        source: AttachmentSource.localFile('/original.pdf'),
      ),
      AttachmentRef(
        id: 'direct',
        filename: '直投.bmp',
        mediaType: 'image/bmp',
        modality: AttachmentModalityView.image,
        source: const AttachmentSource.localFile('/direct.bmp'),
        previewBytes: bitmap,
      ),
      AttachmentRef(
        id: 'location',
        filename: '位置.bmp',
        mediaType: 'image/bmp',
        modality: AttachmentModalityView.image,
        source: AttachmentSource.localFile(localImage.path),
      ),
    ]);
    await tester.pumpAndSettle();
    expect(find.text('hi'), findsOneWidget);
    expect(find.text('原始文件.pdf'), findsOneWidget);
    expect(find.byType(AttachmentThumbnail), findsNWidgets(2));
    expect(find.byType(Image), findsNWidgets(2));
    final pendingProviders = [
      for (final image in tester.widgetList<Image>(find.byType(Image)))
        (image.image as ResizeImage).imageProvider,
    ];
    expect(pendingProviders.first, isA<MemoryImage>());
    expect(pendingProviders.last, FileImage(localImage));
    expect(transport.previewReads, isEmpty);
    expect(find.text('待确认'), findsNothing);

    const raw = AcpContentChunkView(
      content: AcpTextContentView(text: '[Studio Host State] 对端回显'),
    );
    harness.entry(
      AcpMessageEntryChangeView(
        index: 0,
        part: 0,
        kind: AcpEntryKindView.user,
        operationId: 'operation',
        chunks: [raw],
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('hi'), findsOneWidget);
    expect(find.text('[Studio Host State] 对端回显'), findsNothing);
    expect(
      (harness.owner.state.content.single as AcpConversationMessageItem)
          .chunks
          .single,
      same(raw),
    );

    gate.complete(
      AcpComposerReceipt(
        operationId: 'operation',
        targetInstance: harness.owner.state.target!.instance,
        run: AcpRunIdView(instance: BigInt.one, sequence: BigInt.one),
        submittedPresentation: const [
          AcpSubmittedAttachment(
            slot: 0,
            filename: '回执文件.pdf',
            mediaType: 'application/pdf',
            delivery: AcpAttachmentDelivery.locationText,
            fallbackReason: AcpAttachmentFallbackReason.budget,
          ),
          AcpSubmittedAttachment(
            slot: 1,
            filename: '直投.bmp',
            mediaType: 'image/png',
            delivery: AcpAttachmentDelivery.direct,
            previewAttachmentId: 'direct-preview',
          ),
          AcpSubmittedAttachment(
            slot: 2,
            filename: '位置.bmp',
            mediaType: 'image/bmp',
            delivery: AcpAttachmentDelivery.locationLink,
            previewAttachmentId: 'location-preview',
          ),
        ],
      ),
    );
    await pumpClientFuture(tester, sending, 'Composer receipt');
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('hi'), findsOneWidget);
    expect(find.text('原始文件.pdf'), findsNothing);
    expect(find.text('回执文件.pdf'), findsOneWidget);
    expect(find.text('位置引用'), findsNothing);
    expect(find.text('直投.bmp'), findsNothing);
    expect(find.text('位置.bmp'), findsNothing);
    expect(transport.previewReads, [
      ('thread', 'direct-preview'),
      ('thread', 'location-preview'),
    ]);
    expect(find.byType(Image), findsNWidgets(2));
    final locationThumbnail = find.byKey(
      StudioDriverKeys.viewImageThumbnail('location-preview'),
    );
    expect(tester.getSize(locationThumbnail), const Size.square(112));
    await tester.tap(locationThumbnail);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('位置.bmp'), findsOneWidget);
    expect(find.text('2 / 2'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowLeft);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('直投.bmp'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 250));
    expect(find.text('待确认'), findsNothing);
  });

  testWidgets('ACP 取消发送准备和停止原位切换，保留无障碍提示及错误', (tester) async {
    var submissions = 0;
    var interrupts = 0;
    var cancellations = 0;
    Widget composer(AcpComposerViewState state) => acpTestApp(
      SizedBox(
        width: 300,
        child: AcpConversationComposerView(
          state: state,
          onDraftChanged: (_) {},
          onSubmit: () => submissions++,
          onInterrupt: () => interrupts++,
          onCancelPreparation: () => cancellations++,
          onPickLocalAttachments: () async {},
          onAddRemoteAttachment: (_) async {},
          onRemoveAttachment: (_) async {},
        ),
      ),
    );
    await tester.pumpWidget(
      composer(
        const AcpComposerViewState(
          threadId: 'thread',
          submitting: true,
          blocker: AcpComposerBlocker(kind: AcpComposerBlockerKind.sending),
          draftError: 'attachment could not be read',
        ),
      ),
    );
    final primary = find.byKey(
      ValueKey(AcpViewKeyValues.composerPrimaryAction('thread')),
    );
    final button = tester.widget<IconButton>(primary);
    expectAcpPrimaryGeometry(tester, primary);
    expect(button.onPressed, isNotNull);
    expect(button.tooltip, '取消发送准备');
    expect(find.text(button.tooltip!), findsNothing);
    expect(
      find.semantics.byPredicate(
        (node) => node.getSemanticsData().tooltip == button.tooltip,
      ),
      findsOne,
    );
    expect(find.text('attachment could not be read'), findsOneWidget);
    await tester.tap(primary);
    expect(cancellations, 1);
    expect(submissions, 0);
    expect(interrupts, 0);
    final sendingRect = tester.getRect(primary);
    await tester.pumpWidget(
      composer(
        const AcpComposerViewState(
          threadId: 'thread',
          isRunning: true,
          canInterrupt: true,
        ),
      ),
    );
    final stop = tester.widget<IconButton>(primary);
    expectAcpPrimaryGeometry(tester, primary);
    expect(tester.getRect(primary).size, sendingRect.size);
    expect(tester.getRect(primary).left, sendingRect.left);
    expect(find.text(stop.tooltip!), findsNothing);
    expect(
      find.semantics.byPredicate(
        (node) => node.getSemanticsData().tooltip == stop.tooltip,
      ),
      findsOne,
    );
    await tester.tap(primary);
    expect(interrupts, 1);
    await tester.pumpWidget(
      composer(
        const AcpComposerViewState(
          threadId: 'thread',
          isRunning: true,
          canInterrupt: true,
          interrupting: true,
        ),
      ),
    );
    expectAcpPrimaryGeometry(tester, primary);
    expect(tester.widget<IconButton>(primary).onPressed, isNull);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);
    await tester.tap(primary);
    expect(interrupts, 1);
    expect(tester.takeException(), isNull);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('ACP 异步粘贴与换行沿官方编辑动作更新原草稿', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    final reader = _DelayedClipboardReader();
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async => switch (call.method) {
        'Clipboard.getData' => {'text': 'pasted'},
        'Clipboard.hasStrings' => {'value': true},
        _ => null,
      },
    );
    addTearDown(
      () => tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        null,
      ),
    );
    Widget host(String threadId) => ProviderScope(
      overrides: [
        appGraphProvider.overrideWithValue(harness.graph),
        clipboardAttachmentReaderProvider.overrideWithValue(reader),
      ],
      child: acpTestApp(AcpComposerConnector(threadId: threadId)),
    );
    await tester.pumpWidget(host('thread'));
    await tester.pumpAndSettle();
    final input = find.byKey(
      ValueKey(AcpViewKeyValues.composerInput('thread')),
    );
    await tester.enterText(input, 'abcd');
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'abcd',
        selection: TextSelection(baseOffset: 1, extentOffset: 3),
      ),
    );
    await tester.pump();
    await _pasteShortcut(tester);
    await tester.pump();
    final draft = harness.client.drafts.composer('thread');
    expect(draft.state.draft, 'abcd');
    reader.result.complete(null);
    await tester.pumpAndSettle();
    expect(draft.state.draft, 'apastedd');
    final controller = tester.widget<TextField>(input).controller!;
    expect(controller.selection, const TextSelection.collapsed(offset: 7));
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pump();
    expect(draft.state.draft, 'apasted\nd');
    for (final staleAttachment in <ClipboardAttachment?>[
      null,
      ClipboardAttachmentImage(Uint8List(1)),
      const ClipboardAttachmentFiles(['/clipboard/late.txt']),
    ]) {
      reader.result = Completer<ClipboardAttachment?>();
      await _pasteShortcut(tester);
      await tester.pump();
      await tester.pumpWidget(host('other-thread'));
      await tester.pumpAndSettle();
      await tester.pumpWidget(host('thread'));
      await tester.pumpAndSettle();
      reader.result.complete(staleAttachment);
      await tester.pumpAndSettle();
      expect(draft.state.draft, 'apasted\nd');
      expect(draft.state.failure, isNull);
      expect(draft.state.attachments, isEmpty);
      expect(tester.takeException(), isNull);
      await tester.tap(input);
    }
    expect(
      harness.port.calls.where((call) => call.$1 == 'submitComposer'),
      isEmpty,
    );
    await tester.pumpWidget(const SizedBox.shrink());
  }, variant: TargetPlatformVariant.only(TargetPlatform.windows));

  testWidgets('ACP Ctrl+V 将多个文件交给原会话准入并保留名称', (tester) async {
    final transport = _AttachmentTransport();
    final harness = await AcpComponentHarness.create(transport: transport);
    addTearDown(() => harness.close(tester));
    harness.emit(
      const AcpInitializedEventView(
        AcpAgentCapabilitiesView(
          image: false,
          audio: false,
          embeddedContext: true,
          loadSession: true,
          listSessions: false,
          resumeSession: false,
        ),
      ),
    );
    final reader = _DelayedClipboardReader();
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          appGraphProvider.overrideWithValue(harness.graph),
          clipboardAttachmentReaderProvider.overrideWithValue(reader),
        ],
        child: acpTestApp(const AcpComposerConnector(threadId: 'thread')),
      ),
    );
    await tester.pumpAndSettle();
    final input = find.byType(TextField);
    await tester.enterText(input, '保留草稿');
    await _pasteShortcut(tester);
    const paths = ['/clipboard/项目说明.txt', '/clipboard/review.md'];
    reader.result.complete(const ClipboardAttachmentFiles(paths));
    await tester.pumpAndSettle();

    final draft = harness.client.drafts.composer('thread');
    expect(draft.state.attachments.map((item) => item.localPath), paths);
    expect(draft.state.attachments.map((item) => item.filename), [
      '项目说明.txt',
      'review.md',
    ]);
    expect(draft.state.draft, '保留草稿');
    expect(draft.state.failure, isNull);
    expect(tester.widget<TextField>(input).focusNode!.hasFocus, isTrue);
    expect(
      harness.port.calls.where((call) => call.$1 == 'submitComposer'),
      isEmpty,
    );
  });

  testWidgets('ACP 离开输入焦点使迟到附件、文本和错误失效', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    final reader = _DelayedClipboardReader();
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          appGraphProvider.overrideWithValue(harness.graph),
          clipboardAttachmentReaderProvider.overrideWithValue(reader),
        ],
        child: acpTestApp(const AcpComposerConnector(threadId: 'thread')),
      ),
    );
    await tester.pumpAndSettle();
    final input = find.byType(TextField);
    await tester.enterText(input, '保留草稿');
    final draft = harness.client.drafts.composer('thread');
    final other = harness.client.drafts.composer('other-thread');
    other.updateDraft('另一草稿');
    for (final result in <Object?>[
      null,
      const ClipboardAttachmentFiles(['/clipboard/late.txt']),
      ClipboardAttachmentImage(Uint8List(1)),
      StateError('late clipboard failure'),
    ]) {
      reader.result = Completer<ClipboardAttachment?>();
      await tester.showKeyboard(input);
      await _pasteShortcut(tester);
      tester.widget<TextField>(input).focusNode!.unfocus();
      await tester.pump();
      await tester.showKeyboard(input);
      if (result is ClipboardAttachment?) {
        reader.result.complete(result);
      } else {
        reader.result.completeError(result);
      }
      await tester.pumpAndSettle();
      expect(draft.state.draft, '保留草稿');
      expect(draft.state.attachments, isEmpty);
      expect(draft.state.failure, isNull);
      expect(other.state.draft, '另一草稿');
      expect(other.state.attachments, isEmpty);
      expect(other.state.failure, isNull);
      expect(tester.takeException(), isNull);
    }

    reader.result = Completer<ClipboardAttachment?>();
    await _pasteShortcut(tester);
    reader.result.completeError(StateError('clipboard unavailable'));
    await tester.pumpAndSettle();
    expect(find.textContaining('无法读取剪贴板。'), findsOneWidget);
    expect(draft.state.draft, '保留草稿');
    expect(draft.state.attachments, isEmpty);
    final bmp = attachmentPreviewBmp();
    reader.result = Completer<ClipboardAttachment?>();
    await tester.showKeyboard(input);
    await _pasteShortcut(tester);
    reader.result.complete(ClipboardAttachmentImage(bmp));
    await tester.pumpAndSettle();
    expect(draft.state.attachments.single.previewBytes, bmp);
    expect(draft.state.attachments.single.filename, endsWith('.bmp'));
    expect(draft.state.draft, '保留草稿');
  });

  testWidgets('仅音频模型仍可添加图片和文件引用', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpComposerConnector(threadId: 'thread')),
    );
    harness.emit(
      const AcpInitializedEventView(
        AcpAgentCapabilitiesView(
          image: false,
          audio: true,
          embeddedContext: false,
          loadSession: true,
          listSessions: false,
          resumeSession: false,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<IconButton>(
            find.widgetWithIcon(IconButton, Icons.attach_file),
          )
          .onPressed,
      isNotNull,
    );
    expect(
      harness.port.calls.where((call) => call.$1 == 'submitComposer'),
      isEmpty,
    );
  });

  testWidgets('流式内容局部刷新，Plan/配置选择不随文本 chunk 通知', (tester) async {
    final harness = await AcpComponentHarness.create(
      options: [acpBooleanFixture],
      updates: [
        AcpPlanView(
          entries: const [
            AcpPlanEntryView(
              content: '读取项目',
              priority: AcpPlanPriorityView.high,
              status: AcpPlanStatusView.inProgress,
            ),
          ],
        ),
      ],
      entries: [acpTextEntry(0, '第一段')],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpWorkspaceConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(find.text('第一段'), findsOneWidget);
    expect(find.byKey(const ValueKey('acp-plan-status-pill')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('acp-plan-status-pill')));
    await tester.pumpAndSettle();
    expect(find.text('读取项目'), findsOneWidget);
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AcpWorkspaceConnector)),
    );
    var planChanges = 0;
    var configChanges = 0;
    final planWatch = container.listen(
      acpPlanCardViewModelProvider('thread'),
      (_, _) => planChanges++,
    );
    final configWatch = container.listen(
      acpConfigurationViewModelProvider('thread'),
      (_, _) => configChanges++,
    );
    addTearDown(planWatch.close);
    addTearDown(configWatch.close);
    harness.entry(acpTextEntry(0, '后续'));
    await tester.pumpAndSettle();
    expect(find.text('第一段后续'), findsOneWidget);
    expect(planChanges, 0);
    expect(configChanges, 0);
    expect(harness.port.calls.map((call) => call.$1), ['open']);
    await tester.pumpWidget(const SizedBox.shrink());
    expect(
      harness.source.closeSignals,
      0,
      reason: 'Unmount cancels display watches, not the Client owner',
    );
  });

  testWidgets('权限显示全部真实选项，提交原 permission 和 optionId', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    final permission = AcpPermissionIdView(
      instance: BigInt.from(3),
      sequence: BigInt.from(8),
    );
    harness.emit(
      AcpPermissionEventView(
        id: permission,
        request: AcpPermissionRequestView(
          sessionId: acpRemoteFixture,
          toolCall: AcpToolCallUpdateView(
            toolCallId: const AcpToolCallId('permission-tool'),
            fields: AcpToolCallUpdateFieldsView(title: '读取文件'),
          ),
          options: const [
            AcpPermissionOptionView(
              optionId: AcpPermissionOptionId('allow/server-once'),
              name: '仅此次允许',
              kind: AcpPermissionOptionKindView.allowOnce,
            ),
            AcpPermissionOptionView(
              optionId: AcpPermissionOptionId('allow/server-always'),
              name: '总是允许',
              kind: AcpPermissionOptionKindView.allowAlways,
            ),
            AcpPermissionOptionView(
              optionId: AcpPermissionOptionId('deny/server-once'),
              name: '仅此次拒绝',
              kind: AcpPermissionOptionKindView.rejectOnce,
            ),
            AcpPermissionOptionView(
              optionId: AcpPermissionOptionId('deny/server-always'),
              name: '总是拒绝',
              kind: AcpPermissionOptionKindView.rejectAlways,
            ),
          ],
        ),
      ),
    );
    await tester.pumpWidget(
      harness.scope(
        const SingleChildScrollView(
          child: AcpPermissionConnector(threadId: 'thread'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    for (final label in ['仅此次允许', '总是允许', '仅此次拒绝', '总是拒绝']) {
      expect(find.text(label), findsOneWidget);
    }
    await tester.tap(find.text('总是拒绝'));
    await tester.pumpAndSettle();
    final answer = harness.port.calls.last.$2 as AcpPermissionAnswerRequestView;
    expect(answer.permissionId, same(permission));
    expect(answer.optionId, const AcpPermissionOptionId('deny/server-always'));
    expect(harness.owner.state.pendingPermissions, isEmpty);
    expect(find.text('总是拒绝'), findsNothing);
  });

  testWidgets('配置在途阻止旧配置发送；消息更新保留输入光标', (tester) async {
    final harness = await AcpComponentHarness.create(
      options: [acpBooleanFixture],
    );
    addTearDown(() => harness.close(tester));
    harness.client.drafts.composer('thread').updateDraft('保留我的草稿');
    await tester.pumpWidget(
      harness.scope(
        const SingleChildScrollView(
          child: AcpComposerConnector(threadId: 'thread', compact: true),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final field = tester.widget<TextField>(find.byType(TextField));
    field.controller!.value = const TextEditingValue(
      text: '保留我的草稿',
      selection: TextSelection.collapsed(offset: 2),
      composing: TextRange(start: 1, end: 3),
    );
    final configuration = Completer<void>();
    harness.port.configureResult = configuration;
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    final booleanControl = find.byKey(
      ValueKey(AcpViewKeyValues.configControl(acpBooleanFixture.id.value)),
    );
    final booleanOption = find.descendant(
      of: booleanControl,
      matching: find.byType(CheckboxMenuButton),
    );
    expect(booleanOption, findsOneWidget);
    await tester.tap(booleanOption);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(harness.owner.state.configPending, isTrue);
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNull);
    expect(find.byTooltip('正在应用配置，完成前不能发送消息'), findsOneWidget);
    expect(find.text('正在应用配置，完成前不能发送消息'), findsNothing);
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    await tester.pump();
    expect(
      harness.port.calls.any((call) => call.$1 == 'submitComposer'),
      isFalse,
    );
    harness.entry(acpTextEntry(0, '异步内容'));
    await tester.pump();
    expect(field.controller!.text, '保留我的草稿');
    expect(field.controller!.selection.baseOffset, 2);
    expect(
      field.controller!.value.composing,
      const TextRange(start: 1, end: 3),
    );
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    expect(
      tester.widget<CheckboxMenuButton>(booleanOption).onChanged,
      isNull,
      reason: '配置请求在途时，真实菜单选项必须不可交互',
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    harness.emit(
      AcpConfiguredEventView(
        AcpConfiguredResponseView(configOptions: [acpBooleanFixture]),
      ),
    );
    configuration.complete();
    await tester.pumpAndSettle();
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);
    expect(
      harness.port.calls.any((call) => call.$1 == 'submitComposer'),
      isFalse,
    );
  });

  testWidgets('Resume 历史来源与观察缺口各自呈现', (tester) async {
    final harness = await AcpComponentHarness.create(resume: true);
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpWorkspaceConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('不能据此认为历史完整'), findsOneWidget);
    expect(find.text('外部继续'), findsOneWidget);
    harness.emit(const AcpGapEventView(AcpObservationGapView.windowExceeded));
    await tester.pumpAndSettle();
    expect(find.textContaining('观察出现缺口'), findsOneWidget);
    expect(find.textContaining('当前内容可能缺失'), findsOneWidget);
    expect(find.textContaining('不能据此认为历史完整'), findsOneWidget);
    expect(find.textContaining('ACP 连接已断开'), findsNothing);
    expect(find.text('ACP 会话观察已结束。'), findsNothing);
    expect(find.textContaining('历史记录未完整加载'), findsNothing);
  });

  testWidgets('发送走真实草稿 owner，冻结正文且受理后清空草稿', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    harness.port.run = AcpRunIdView(
      instance: BigInt.from(5),
      sequence: BigInt.from(2),
    );
    final draft = harness.client.drafts.composer('thread');
    draft.updateDraft('从草稿发送');
    await tester.pumpWidget(
      harness.scope(
        const AcpComposerConnector(threadId: 'thread', compact: true),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    await tester.pumpAndSettle();
    final prompts = harness.port.calls.where(
      (call) => call.$1 == 'submitComposer',
    );
    expect(prompts, hasLength(1));
    final prompt = prompts.single.$2 as AcpComposerRequest;
    expect(prompt.target, same(harness.owner.state.target));
    expect(prompt.text, '从草稿发送');
    expect(draft.state.draft, isEmpty);
    expect(draft.state.submissionRevision, greaterThan(0));
    harness.emit(_promptActivity(harness.port.run));
    await tester.pumpAndSettle();
    expect(find.text('中断'), findsNothing);
    expect(find.byTooltip('中断'), findsOneWidget);
  });

  for (final completionFirst in [false, true]) {
    testWidgets('发送和停止期间继续编辑，${completionFirst ? '运行先结束' : '中断先返回'}仍等真实双边完成', (
      tester,
    ) async {
      await tester.binding.setSurfaceSize(const Size(300, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final harness = await AcpComponentHarness.create(
        options: [acpBooleanFixture],
      );
      addTearDown(() => harness.close(tester));
      final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
      harness.port.run = run;
      final sending = Completer<AcpRunIdView>();
      harness.port.promptResult = sending;
      final interrupting = Completer<void>();
      harness.port.interruptResult = interrupting;
      final draft = harness.client.drafts.composer('thread');
      draft.updateDraft('本次发送');
      await tester.pumpWidget(
        harness.scope(const AcpComposerConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      final input = find.byKey(
        ValueKey(AcpViewKeyValues.composerInput('thread')),
      );
      final action = find.byKey(
        ValueKey(AcpViewKeyValues.composerPrimaryAction('thread')),
      );
      final originalRect = tester.getRect(action);
      expect(originalRect.size, const Size(34, 34));
      final moreAction = find.byKey(ComposerConfigurationBar.moreKey);
      final moreRect = tester.getRect(moreAction);
      await tester.tap(action);
      await tester.pump();
      expect(tester.widget<TextField>(input).enabled, isNot(false));
      expect(_sendButtonWidget(tester, 'thread').tooltip, '取消发送准备');
      await tester.enterText(input, '下一条草稿');
      await tester.pump();
      final controller = tester.widget<TextField>(input).controller!;
      controller.value = const TextEditingValue(
        text: '下一条草稿',
        selection: TextSelection.collapsed(offset: 3),
        composing: TextRange(start: 1, end: 3),
      );
      sending.complete(run);
      harness.emit(_promptActivity(run));
      await tester.pump();
      expect(harness.owner.state.activeRun, run);
      expect(draft.state.draft, '下一条草稿');
      expect(controller.value.composing, const TextRange(start: 1, end: 3));
      expect(controller.selection.baseOffset, 3);
      expect(tester.getRect(action), originalRect);
      expect(tester.getRect(moreAction), moreRect);
      expect(find.byTooltip('发送并继续'), findsOneWidget);
      await tester.enterText(input, '');
      await tester.pump();
      await tester.tap(action);
      await tester.pump();
      harness.emit(AcpRunStoppingEventView(run, true));
      harness.emit(_promptActivity(run, kind: AcpSessionActivityKind.stopping));
      await tester.pump();
      expect(find.byTooltip('正在中断'), findsWidgets);
      expect(_sendButtonWidget(tester, 'thread').onPressed, isNull);
      expect(find.byType(CircularProgressIndicator), findsOneWidget);
      // A second stop intent must not escape while the first is pending.
      await tester.tap(action);
      await tester.pump();
      expect(
        harness.port.calls.where((call) => call.$1 == 'interrupt'),
        hasLength(1),
      );
      await tester.enterText(input, '停止时继续编辑');
      await tester.pump();
      void completeRun() => harness.emit(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: run,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.cancelled),
            ),
            summary: '',
            truncated: false,
          ),
        ),
      );
      if (completionFirst) {
        completeRun();
      } else {
        interrupting.complete();
      }
      await tester.pump();
      expect(harness.owner.state.stoppingRun, run);
      expect(_sendButtonWidget(tester, 'thread').tooltip, '发送并继续');
      expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);
      expect(tester.getRect(action), originalRect);
      expect(tester.getRect(moreAction), moreRect);
      if (completionFirst) {
        interrupting.complete();
      } else {
        completeRun();
      }
      harness.emit(AcpRunStoppingEventView(run, false));
      harness.emit(
        const AcpActivityUpdatedEventView((
          kind: AcpSessionActivityKind.cancelled,
          promptRun: null,
          parkedRun: null,
          detail: null,
        )),
      );
      await tester.pumpAndSettle();
      expect(harness.owner.state.activeRun, isNull);
      expect(harness.owner.state.stoppingRun, isNull);
      expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);
      expect(tester.getRect(moreAction), moreRect);
      expect(draft.state.draft, '停止时继续编辑');
      expect(find.byType(CircularProgressIndicator), findsNothing);
      expect(
        harness.port.calls.where((call) => call.$1 == 'submitComposer'),
        hasLength(1),
      );
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('已打开的 ACP composer 可中断尚无输出的宿主提醒', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    final draft = harness.client.drafts.composer('thread');
    draft.updateDraft('下一条草稿');
    await tester.pumpWidget(
      harness.scope(const AcpComposerConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);
    expect(find.byTooltip('中断'), findsNothing);

    final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.two);
    harness.emit(_promptActivity(run));
    harness.emit(AcpHostPromptStartedEventView(run));
    await tester.pumpAndSettle();
    final stop = find.byTooltip('中断');
    expect(find.byTooltip('发送并继续'), findsOneWidget);
    expect(stop, findsNothing);
    final input = find.byKey(
      ValueKey(AcpViewKeyValues.composerInput('thread')),
    );
    await tester.enterText(input, '');
    await tester.pump();
    expect(stop, findsOneWidget);
    await tester.tap(stop);
    await tester.pump();
    await tester.enterText(input, '下一条草稿');
    await tester.pump();
    final request =
        harness.port.calls.singleWhere((call) => call.$1 == 'interrupt').$2
            as AcpInterruptRequestView;
    expect(request.run, run);
    expect(request.target, harness.owner.state.target);
    expect(harness.port.calls.where((call) => call.$1 == 'prompt'), isEmpty);
    expect(_sendButtonWidget(tester, 'thread').tooltip, '发送并继续');
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);
    expect(harness.owner.state.stoppingRun, run);

    harness.emit(
      AcpCompletedEventView(
        AcpCompletedRunView(
          run: run,
          completionSequence: BigInt.two,
          result: const AcpSuccessView(
            AcpPromptResponseView(stopReason: AcpStopReasonView.cancelled),
          ),
          summary: '',
          truncated: false,
        ),
      ),
    );
    harness.emit(AcpRunStoppingEventView(run, false));
    harness.emit(
      const AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.cancelled,
        promptRun: null,
        parkedRun: null,
        detail: null,
      )),
    );
    await tester.pumpAndSettle();
    expect(stop, findsNothing);
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNotNull);
    expect(draft.state.draft, '下一条草稿');
  });

  testWidgets('配置失败明确显示并保留草稿，不能按旧配置发送', (tester) async {
    final harness = await AcpComponentHarness.create(
      options: [acpBooleanFixture],
    );
    addTearDown(() => harness.close(tester));
    harness.client.drafts.composer('thread').updateDraft('不能丢失的输入');
    await tester.pumpWidget(
      harness.scope(
        const SingleChildScrollView(
          child: AcpComposerConnector(threadId: 'thread', compact: true),
        ),
      ),
    );
    await tester.pumpAndSettle();
    harness.port.commandError = StateError('server rejected config');
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    final booleanOption = find.descendant(
      of: find.byKey(
        ValueKey(AcpViewKeyValues.configControl(acpBooleanFixture.id.value)),
      ),
      matching: find.byType(CheckboxMenuButton),
    );
    expect(booleanOption, findsOneWidget);
    await tester.tap(booleanOption);
    await tester.pumpAndSettle();
    expect(find.textContaining('配置失败：'), findsWidgets);
    expect(_sendButtonWidget(tester, 'thread').onPressed, isNull);
    expect(harness.client.drafts.composer('thread').state.draft, '不能丢失的输入');
    expect(
      harness.port.calls.where((call) => call.$1 == 'configure'),
      hasLength(1),
    );
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    await tester.pump();
    expect(
      harness.port.calls.any((call) => call.$1 == 'submitComposer'),
      isFalse,
    );

    final draft = harness.client.drafts.composer('thread');
    final configFailure = harness.owner.state.configError!;
    final detailsButton = find.byKey(
      const ValueKey('composer-exception-details'),
    );
    Finder diagnostics(bool Function(String?) matches) => find.descendant(
      of: find.byType(AlertDialog),
      matching: find.byWidgetPredicate(
        (widget) => widget is SelectableText && matches(widget.data),
      ),
    );

    draft.reportFailure(configFailure);
    await tester.pumpAndSettle();
    await tester.tap(detailsButton);
    await tester.pumpAndSettle();
    expect(
      diagnostics((text) => text?.contains('$configFailure') ?? false),
      findsOneWidget,
      reason: '同一个配置失败对象被草稿记录时只呈现一次',
    );
    tester.state<NavigatorState>(find.byType(Navigator)).pop();
    await tester.pumpAndSettle();

    final independentFailure = StateError('server rejected config');
    expect('$independentFailure', '$configFailure');
    draft.reportFailure(independentFailure);
    await tester.pumpAndSettle();
    await tester.tap(detailsButton);
    await tester.pumpAndSettle();
    expect(
      diagnostics((text) => text == '$independentFailure'),
      findsOneWidget,
      reason: '独立的草稿失败即使与配置失败的原文相同也可查看',
    );
    expect(
      diagnostics((text) => text?.contains('$configFailure') ?? false),
      findsNWidgets(2),
    );
    expect(draft.state.draft, '不能丢失的输入');
    tester.state<NavigatorState>(find.byType(Navigator)).pop();
    await tester.pumpAndSettle();
  });

  testWidgets('实时栏接管 ACP 断线时，不隐藏文案相同的独立草稿失败', (tester) async {
    await tester.pumpWidget(
      acpTestApp(
        Builder(
          builder: (context) => AcpConversationComposerView(
            connectionStatusPresented: true,
            state: AcpComposerViewState(
              threadId: 'thread',
              draftText: '保留草稿',
              blocker: const AcpComposerBlocker(
                kind: AcpComposerBlockerKind.disconnected,
              ),
              draftError: context.l10n.acpComposerBlockerDisconnected,
            ),
            onDraftChanged: (_) {},
            onSubmit: () => fail('A diagnostic must not submit the draft'),
            onInterrupt: () {},
            onPickLocalAttachments: () async {},
            onAddRemoteAttachment: (_) async {},
            onRemoveAttachment: (_) async {},
          ),
        ),
      ),
    );
    final view = tester.element(find.byType(AcpConversationComposerView));
    final draftError = view.l10n.acpComposerBlockerDisconnected;
    expect(find.text(draftError), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('composer-exception-details')));
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byWidgetPredicate(
          (widget) => widget is SelectableText && widget.data == draftError,
        ),
      ),
      findsOneWidget,
    );
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      '保留草稿',
    );
  });

  testWidgets('ACP 输入保留编辑值并遵循平台提交与焦点行为', (tester) async {
    var submissions = 0;
    Widget input() => acpTestApp(
      AcpConversationComposerView(
        state: const AcpComposerViewState(
          threadId: 'thread',
          draftText: '输入中的草稿',
          canSend: true,
        ),
        onDraftChanged: (_) {},
        onSubmit: () => submissions++,
        onInterrupt: () {},
        onPickLocalAttachments: () async {},
        onAddRemoteAttachment: (_) async {},
        onRemoveAttachment: (_) async {},
      ),
    );
    await tester.pumpWidget(input());
    await tester.showKeyboard(find.byType(TextField));
    final controller = tester
        .widget<TextField>(find.byType(TextField))
        .controller!;
    controller.value = const TextEditingValue(
      text: '输入中的草稿',
      selection: TextSelection.collapsed(offset: 3),
      composing: TextRange(start: 1, end: 3),
    );
    await tester.pumpWidget(input());
    expect(controller.selection.baseOffset, 3);
    expect(controller.value.composing, const TextRange(start: 1, end: 3));
    // The platform confirms composition before reporting a send action.
    tester.testTextInput.updateEditingValue(
      controller.value.copyWith(composing: TextRange.empty),
    );
    await tester.testTextInput.receiveAction(TextInputAction.send);
    expect(submissions, 1);
    expect(
      tester.widget<EditableText>(find.byType(EditableText)).focusNode.hasFocus,
      isFalse,
    );
    await tester.showKeyboard(find.byType(TextField));
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    expect(controller.text, '输入中\n的草稿');
    expect(submissions, 1);
  });

  testWidgets(
    'ACP anywork_show_files promotes completed call and renders file list + image gallery',
    (tester) async {
      final transport = _AttachmentTransport();
      const imageResourceId = '01930bd0-6100-7000-8000-000000000001';
      transport.acpFileDisplays['disp-acp-1'] = jsonEncode({
        'caption': '生成产物',
        'files': [
          {
            'status': 'ready',
            'filename': 'chart.png',
            'modality': 'image',
            'origin': {'kind': 'archive'},
            'resource': {
              'resourceId': imageResourceId,
              'mediaType': 'image/png',
              'bytes': TimelinePreviewFixtures.imageBytes.length,
            },
          },
          {
            'status': 'ready',
            'filename': 'report.md',
            'modality': 'file',
            'origin': {'kind': 'archive'},
            'resource': {
              'resourceId': '01930bd0-6100-7000-8000-000000000002',
              'mediaType': 'text/markdown',
              'bytes': 42,
            },
          },
          {
            'status': 'ready',
            'filename': 'summary.pdf',
            'modality': 'file',
            'origin': {'kind': 'local', 'path': '/tmp/summary.pdf'},
            'resource': {
              'resourceId': '01930bd0-6100-7000-8000-000000000003',
              'mediaType': 'application/pdf',
              'bytes': 1024,
            },
          },
        ],
      });
      final meta = AcpJsonObject({
        'is_mcp_tool_call': const AcpJsonBool(true),
        'mcp': AcpJsonObject({
          'server': const AcpJsonString('anywork'),
          'tool': const AcpJsonString('anywork_show_files'),
        }),
      });
      final harness = await AcpComponentHarness.create(
        transport: transport,
        entries: [
          AcpToolEntryChangeView(
            index: 0,
            call: AcpToolCallView(
              toolCallId: const AcpToolCallId('call-show-files'),
              title: 'Run anywork_show_files',
              name: 'anywork_show_files',
              kind: AcpToolKindView.other,
              status: AcpToolCallStatusView.completed,
              meta: meta,
              rawOutput: AcpJsonObject({
                'displayId': const AcpJsonString('disp-acp-1'),
                'summary': const AcpJsonString('File display: 3 archived.'),
              }),
            ),
          ),
        ],
      );
      addTearDown(() => harness.close(tester));

      await tester.pumpWidget(
        harness.scope(const AcpTimelineConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      harness.emit(
        AcpHostToolsUpdatedEventView([
          AcpToolCallView(
            toolCallId: const AcpToolCallId('owner-display-not-peer-id'),
            name: 'anywork_show_files',
            title: 'anywork_show_files',
            kind: AcpToolKindView.execute,
            status: AcpToolCallStatusView.completed,
            rawOutput: AcpJsonObject({
              'displayId': const AcpJsonString('disp-acp-1'),
            }),
          ),
        ]),
      );
      await pumpClientUntil(
        tester,
        () =>
            harness.owner.state.content
                .whereType<AcpConversationToolItem>()
                .length ==
            2,
        'peer and owner both report the stored delivery',
      );
      await tester.pumpAndSettle();

      expect(find.byType(TimelineAttachmentsView), findsOneWidget);
      expect(
        tester
            .widget<AcpConversationContentView>(
              find.byType(AcpConversationContentView),
            )
            .rows,
        hasLength(1),
      );
      expect(find.text('生成产物'), findsOneWidget);
      expect(find.text('report.md'), findsOneWidget);
      expect(find.text('summary.pdf'), findsOneWidget);
      expect(find.text('快照'), findsNothing);
      expect(transport.previewReads, [('thread', imageResourceId)]);
    },
  );
}
