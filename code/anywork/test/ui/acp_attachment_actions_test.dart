import 'dart:async';
import 'dart:convert';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_composer_view_model.dart';
import 'package:anywork/src/platform/clipboard_attachments.dart';
import 'package:anywork/src/platform/clipboard_image_preprocessor.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import 'acp_components_support.dart';

/// 1x1 GIF 有效性先经 clipboard_attachments_test 验证，此处复用同一编码。
const _clipboardGifBase64 =
    'R0lGODdhAQABAIEAAB9/QQAAAAAAAAAAACwAAAAAAQABAAAIBAABBAQAOw==';

final class _GateClipboardReader implements ClipboardAttachmentReader {
  _GateClipboardReader(this.gate);

  final Completer<ClipboardAttachment> gate;

  @override
  Future<ClipboardAttachment?> read() => gate.future;
}

void main() {
  testWidgets('附件选择取消不改草稿，异步错误归入原 thread 草稿', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));
    final container = ProviderContainer(
      overrides: [appGraphProvider.overrideWithValue(harness.graph)],
    );

    final original = harness.client.drafts.composer('thread');
    original.updateDraft('原草稿');
    final subscription = container.listen(
      acpComposerViewModelProvider('thread'),
      (_, _) {},
    );
    try {
      final notifier = container.read(
        acpComposerViewModelProvider('thread').notifier,
      );
      await notifier.pickLocalAttachments(() async => []);
      expect(original.state.draft, '原草稿');
      expect(original.state.failure, isNull);

      final picker = Completer<List<String>>();
      final pending = notifier.pickLocalAttachments(() => picker.future);
      final other = harness.client.drafts.composer('other-thread');
      other.updateDraft('另一草稿');
      final error = StateError('picker failed');
      picker.completeError(error);
      await pending;
      expect(original.state.draft, '原草稿');
      expect(original.state.failure, same(error));
      expect(other.state.draft, '另一草稿');
      expect(other.state.failure, isNull);
      expect(harness.port.calls.map((call) => call.$1), ['open']);
    } finally {
      subscription.close();
      container.dispose();
      await tester.pump();
    }
  });

  testWidgets('图片粘贴在途时提交等待，处理后草稿收图并随后提交', (tester) async {
    final harness = await AcpComponentHarness.create();
    addTearDown(() => harness.close(tester));

    final readGate = Completer<ClipboardAttachment>();
    final encoded = base64Decode(_clipboardGifBase64);
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          appGraphProvider.overrideWithValue(harness.graph),
          clipboardAttachmentReaderProvider.overrideWithValue(
            _GateClipboardReader(readGate),
          ),
        ],
        child: acpTestApp(AcpComposerConnector(threadId: 'thread')),
      ),
    );
    await tester.pumpAndSettle();

    harness.client.drafts.composer('thread').updateDraft('含图草稿');
    await tester.pumpAndSettle();

    await tester.showKeyboard(
      find.byKey(ValueKey(AcpViewKeyValues.composerInput('thread'))),
    );
    Actions.invoke(
      tester
          .state<EditableTextState>(find.byType(EditableText))
          .widget
          .focusNode
          .context!,
      const PasteTextIntent(SelectionChangedCause.keyboard),
    );
    await tester.pump();

    // 粘贴工作在途：提交必须等它结束，不能先派发 submitComposer。
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    await tester.pumpAndSettle();

    expect(readGate.isCompleted, isFalse);
    expect(
      harness.port.calls.where((call) => call.$1 == 'submitComposer'),
      isEmpty,
    );

    readGate.complete(ClipboardAttachmentImage(encoded));
    final workReady = await tester.runAsync(
      () => ClipboardImageWork.wait('thread:thread'),
    );
    expect(workReady, isTrue);
    await tester.pumpAndSettle();

    final draft = harness.client.drafts.composer('thread').state;
    expect(draft.attachments, hasLength(1));
    expect(draft.attachments.single.mediaType, startsWith('image/'));
    expect(draft.draft, '含图草稿');

    final submitCalls = harness.port.calls
        .where((call) => call.$1 == 'submitComposer')
        .toList();
    expect(submitCalls, hasLength(1));
    final request = submitCalls.single.$2 as AcpComposerRequest;
    expect(request.text, '含图草稿');
    expect(request.attachments, hasLength(1));
    expect(request.attachments.single.mediaType, startsWith('image/'));
  });
}
