import 'dart:io';

import 'package:anywork_client/models.dart';
import 'package:path/path.dart' as p;

import 'dropped_file.dart';

/// Only one-shot virtual streams are captured. Their platform borrow remains
/// active until the stream has been written and draft ownership has transferred.
Future<void> captureDroppedAttachments(
  Iterable<DroppedFileTransfer> files,
  Future<void> Function(List<AttachmentSource> sources) accept,
) async {
  final sources = <AttachmentSource>[];
  final captures = <AttachmentFileLease>[];
  final captureOwner = Object();
  try {
    for (final item in files) {
      final path = item.localPath;
      if (path != null && path.isNotEmpty) {
        sources.add(AttachmentSource.localFile(path));
        continue;
      }
      final openRead = item.openRead;
      if (openRead == null) {
        throw const FormatException('Dropped file has no readable content.');
      }
      final directory = await Directory.systemTemp.createTemp('anywork-drop-');
      final lease = AttachmentFileLease(
        dispose: () async {
          if (await directory.exists()) await directory.delete(recursive: true);
        },
      )..retain(captureOwner);
      captures.add(lease);
      final name = item.name
          .replaceAll('\\', '/')
          .split('/')
          .last
          .replaceAll(RegExp(r'[<>:"|?*\x00-\x1f]'), '_');
      if (name.isEmpty || name == '.' || name == '..') {
        throw const FormatException('Dropped file has no valid filename.');
      }
      final file = File(p.join(directory.path, name));
      final sink = file.openWrite();
      try {
        await sink.addStream(openRead());
      } catch (error, stack) {
        try {
          await sink.close();
        } catch (_) {
          // addStream can already have closed the sink after its source failed.
        }
        Error.throwWithStackTrace(error, stack);
      }
      await sink.close();
      sources.add(AttachmentSource.localFile(file.path, lease: lease));
    }
    if (sources.isNotEmpty) await accept(sources);
  } finally {
    await Future.wait(captures.map((lease) => lease.release(captureOwner)));
  }
}
