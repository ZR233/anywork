import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:anywork/src/platform/desktop_drop_adapter.dart';
import 'package:anywork/src/platform/dropped_attachments.dart';
import 'package:anywork/src/platform/dropped_file.dart';
import 'package:anywork_client/models.dart';
import 'package:desktop_drop/desktop_drop.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('local drops remain references while virtual streams are captured once in order', () async {
    var virtualReads = 0;
    final owner = Object();
    List<AttachmentSource>? captured;
    await captureDroppedAttachments(
      [
        DroppedFileTransfer(
          name: 'huge.mp4',
          localPath: '/missing/huge.mp4',
          openRead: () => throw StateError('Local references must not be read'),
        ),
        DroppedFileTransfer(
          name: 'virtual.png',
          openRead: () {
            virtualReads++;
            return Stream.fromIterable([
              [1, 2],
              [3],
            ]);
          },
        ),
      ],
      (sources) async {
        captured = sources;
        (sources.last as LocalFileAttachmentSource).lease!.retain(owner);
      },
    );
    expect(
      (captured!.first as LocalFileAttachmentSource).path,
      '/missing/huge.mp4',
    );
    final virtual = captured!.last as LocalFileAttachmentSource;
    expect(virtual.path, endsWith('/virtual.png'));
    expect(await File(virtual.path).readAsBytes(), [1, 2, 3]);
    expect(virtualReads, 1);
    await virtual.lease!.release(owner);
    expect(await File(virtual.path).parent.exists(), isFalse);
  });

  test(
    'virtual captures stream beyond 200 MiB and release after acceptance',
    () async {
      final chunk = Uint8List(64 * 1024);
      String? path;
      await captureDroppedAttachments(
        [
          DroppedFileTransfer(
            name: 'large.bin',
            openRead: () async* {
              for (var i = 0; i < 3216; i++) {
                yield chunk;
              }
            },
          ),
        ],
        (sources) async {
          final source = sources.single as LocalFileAttachmentSource;
          path = source.path;
          expect(await File(path!).length(), 201 * 1024 * 1024);
        },
      );
      expect(await File(path!).parent.exists(), isFalse);
    },
  );

  test(
    'virtual stream errors propagate without admitting a partial batch',
    () async {
      var accepted = false;
      await expectLater(
        captureDroppedAttachments(
          [
            DroppedFileTransfer(
              name: 'virtual.png',
              openRead: () => Stream.error(StateError('source expired')),
            ),
          ],
          (_) async {
            accepted = true;
          },
        ),
        throwsStateError,
      );
      expect(accepted, isFalse);
    },
  );

  testWidgets('拖放适配器保留异步完成责任，不提前结束文件借用', (tester) async {
    final gate = Completer<void>();
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: DesktopFileDropTarget(
          enabled: true,
          onEnter: () {},
          onLeave: () {},
          onDrop: (_) => gate.future,
          child: const SizedBox(width: 100, height: 100),
        ),
      ),
    );
    final target = tester.widget<DropTarget>(find.byType(DropTarget));
    final completion = target.onDrop(
      DropDetails(
        items: const [],
        localPosition: Offset.zero,
        globalPosition: Offset.zero,
        operation: DropOperation.copy,
      ),
    );
    expect(completion, isA<Future<void>>());
    var completed = false;
    final observed = Future<void>.value(completion)
        .then((_) => completed = true);
    await tester.pump();
    expect(completed, isFalse);
    gate.complete();
    await observed;
    expect(completed, isTrue);
    await tester.pumpWidget(const SizedBox.shrink());
  });
}
