import 'dart:async';

import 'package:anywork/src/features/conversation/acp/connectors/acp_start_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/platform/clipboard_attachments.dart';
import 'package:anywork/src/platform/desktop_drop_adapter.dart';
import 'package:anywork/src/platform/dropped_file.dart';
import 'package:anywork/src/platform/file_picking.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/message_attachment_previews.dart';
import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/acp_business_port.dart';
import '../support/pump_client_future.dart';
import 'acp_components_support.dart';

final class _Clipboard implements ClipboardAttachmentReader {
  Future<ClipboardAttachment?> Function() readNext = () async => null;

  @override
  Future<ClipboardAttachment?> read() => readNext();
}

Future<void> _paste(WidgetTester tester) async {
  final modifier = defaultTargetPlatform == TargetPlatform.macOS
      ? LogicalKeyboardKey.metaLeft
      : LogicalKeyboardKey.controlLeft;
  await tester.sendKeyDownEvent(modifier);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyV);
  await tester.sendKeyUpEvent(modifier);
  await tester.pumpAndSettle();
}

Future<void> _openAttachmentMenu(WidgetTester tester, Key entry) async {
  await tester.tap(find.byKey(StudioDriverKeys.attachmentEntry));
  await tester.pumpAndSettle();
  await tester.tap(find.byKey(entry));
  await tester.pumpAndSettle();
}

void main() {
  testWidgets(
    'ACP start composer admits chooser, URL, files and BMP paste, drop and removal in its workspace',
    (tester) async {
      final harness = await AcpComponentHarness.create();
      addTearDown(() => harness.close(tester));
      final clipboard = _Clipboard();
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async => switch (call.method) {
          'Clipboard.getData' => {'text': 'plain text'},
          'Clipboard.hasStrings' => {'value': true},
          _ => null,
        },
      );
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      await tester.pumpWidget(
        harness.scope(
          ProviderScope(
            overrides: [
              clipboardAttachmentReaderProvider.overrideWithValue(clipboard),
              attachmentPathPickerProvider.overrideWithValue(
                ({List<String> extensions = const []}) async => ['/chosen.pdf'],
              ),
            ],
            child: const AcpStartComposerConnector(workspaceId: 'workspace'),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final input = find.byKey(
        ValueKey(AcpViewKeyValues.startInput('workspace')),
      );
      await tester.enterText(input, 'keep ');
      await _openAttachmentMenu(tester, StudioDriverKeys.attachmentLocal);
      final board = harness.client.drafts.attachments;
      List<AttachmentRef> draft() =>
          board.state.newThread('workspace').attachments;
      expect(draft().single.localPath, '/chosen.pdf');

      await _openAttachmentMenu(tester, StudioDriverKeys.attachmentUrl);
      await tester.enterText(
        find.byKey(StudioDriverKeys.attachmentUrlInput),
        'https://example.com/reference.png',
      );
      await tester.tap(find.byKey(StudioDriverKeys.attachmentUrlSubmit));
      await tester.pumpAndSettle();
      expect(draft().last.source, isA<RemoteUrlAttachmentSource>());

      clipboard.readNext = () async =>
          const ClipboardAttachmentFiles(['/from-paste.md']);
      await tester.tap(input);
      await _paste(tester);
      expect(draft().last.localPath, '/from-paste.md');

      final bmp = attachmentPreviewBmp();
      clipboard.readNext = () async => ClipboardAttachmentImage(bmp);
      await _paste(tester);
      final bitmap = draft().last;
      expect(bitmap.modality, AttachmentModalityView.image);
      expect(bitmap.filename, endsWith('.bmp'));
      expect(bitmap.previewBytes, bmp);

      final drop = tester.widget<DesktopFileDropTarget>(
        find.byType(DesktopFileDropTarget),
      );
      await drop.onDrop(const [
        DroppedFileTransfer(name: 'dropped.txt', localPath: '/dropped.txt'),
      ]);
      await tester.pumpAndSettle();
      expect(draft().last.localPath, '/dropped.txt');
      await tester.tap(
        find.byKey(StudioDriverKeys.attachmentRemove(bitmap.id)),
      );
      await tester.pumpAndSettle();
      expect(draft().map((ref) => ref.filename), [
        'chosen.pdf',
        'reference.png',
        'from-paste.md',
        'dropped.txt',
      ]);
      expect(tester.widget<TextField>(input).controller!.text, 'keep ');
      clipboard.readNext = () async => null;
      final controller = tester.widget<TextField>(input).controller!;
      await tester.showKeyboard(input);
      controller.selection = TextSelection.collapsed(
        offset: controller.text.length,
      );
      await _paste(tester);
      expect(controller.text, 'keep plain text');
      expect(draft(), hasLength(4));
      expect(board.state.newThread('other').attachments, isEmpty);
    },
  );

  testWidgets(
    'ACP start discards pending picker and clipboard results after changing target',
    (tester) async {
      final harness = await AcpComponentHarness.create();
      addTearDown(() => harness.close(tester));
      final picker = Completer<List<String>>();
      final read = Completer<ClipboardAttachment?>();
      final target = ValueNotifier('workspace');
      addTearDown(target.dispose);
      final clipboard = _Clipboard()..readNext = () => read.future;
      await tester.pumpWidget(
        harness.scope(
          ProviderScope(
            overrides: [
              clipboardAttachmentReaderProvider.overrideWithValue(clipboard),
              attachmentPathPickerProvider.overrideWithValue(
                ({List<String> extensions = const []}) => picker.future,
              ),
            ],
            child: ValueListenableBuilder(
              valueListenable: target,
              builder: (_, workspaceId, _) =>
                  AcpStartComposerConnector(workspaceId: workspaceId),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await _openAttachmentMenu(tester, StudioDriverKeys.attachmentLocal);
      await tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.startInput('workspace'))),
      );
      await _paste(tester);
      target.value = 'other';
      await tester.pumpAndSettle();
      picker.complete(['/late.txt']);
      read.completeError(StateError('retired clipboard request'));
      await tester.pumpAndSettle();
      final board = harness.client.drafts.attachments.state;
      for (final workspaceId in ['workspace', 'other']) {
        expect(board.newThread(workspaceId).attachments, isEmpty);
        expect(board.newThread(workspaceId).failure, isNull);
      }
    },
  );

  testWidgets(
    'ACP start discards late attachments after the same account reconnects',
    (tester) async {
      final harness = await AcpComponentHarness.create();
      addTearDown(() => harness.close(tester));
      final accounts = harness.graph.accountDomains;
      accounts.adoptOwnerEpoch('attachment-test');
      void publishConnection(int revision) {
        accounts.acceptFrame(
          AccountSummariesFrame(
            ResourceStamp(
              resourceKey: 'settings',
              ownerEpoch: 'attachment-test',
              revision: revision,
            ),
            [
              AccountSummary(
                identity: const AcpAccountIdentity('account'),
                name: 'ACP',
                isDefault: false,
                acpEnabled: true,
                acpConnectionRevision: revision,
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
        );
      }

      for (final revision in [1, 2]) {
        final target = AcpSessionTargetView(
          sessionId: 'draft-session-$revision',
          agentId: 'draft-agent-$revision',
          threadId: 'draft-thread-$revision',
          instance: BigInt.from(revision + 10),
        );
        harness.port.sources.add(
          ControlledAcpObservation([
            AcpAcceptedFrameView(target: target, hasObservation: true),
            AcpEventFrameView(
              AcpReadyEventView(
                AcpNewSessionResponseView(sessionId: acpRemoteFixture),
              ),
            ),
            const AcpSettledFrameView(AcpSuccessView<void>(null)),
          ]),
        );
      }

      final draft = harness.client.drafts.startDraft;
      publishConnection(1);
      draft.setAcpService('workspace', 'account');
      bool readyFor(String threadId) =>
          switch (draft.state.acpPreparations['workspace']) {
            AcpDraftReady(threadId: final prepared) => prepared == threadId,
            _ => false,
          };
      await pumpClientUntil(
        tester,
        () => readyFor('draft-thread-1'),
        'first ACP preparation',
      );
      final picker = Completer<List<String>>();
      var pickCount = 0;
      await tester.pumpWidget(
        harness.scope(
          ProviderScope(
            overrides: [
              attachmentPathPickerProvider.overrideWithValue(({
                List<String> extensions = const [],
              }) {
                return ++pickCount == 1
                    ? picker.future
                    : Future.value(['/fresh.txt']);
              }),
            ],
            child: const AcpStartComposerConnector(workspaceId: 'workspace'),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await _openAttachmentMenu(tester, StudioDriverKeys.attachmentLocal);
      expect(pickCount, 1);

      publishConnection(2);
      await pumpClientUntil(
        tester,
        () => readyFor('draft-thread-2'),
        'replacement ACP preparation',
      );
      expect(draft.state.forProject('workspace').acpAccountId, 'account');
      picker.complete(['/late.txt']);
      await tester.pumpAndSettle();
      List<AttachmentRef> attachments() => harness
          .client
          .drafts
          .attachments
          .state
          .newThread('workspace')
          .attachments;
      expect(attachments(), isEmpty);
      await _openAttachmentMenu(tester, StudioDriverKeys.attachmentLocal);
      expect(attachments().single.localPath, '/fresh.txt');
    },
  );
}
