import 'dart:async';

import 'package:anywork_client/desktop_files.dart';

import '../../domain/timeline_file_download.dart';
import '../../rust/api/studio/handlers/file_download.dart' as native;
import '../../rust/api/studio/types/error.dart' show BridgeError;
import 'studio_bridge_error.dart';

class FrbTimelineFileDownload implements TimelineFileDownload {
  FrbTimelineFileDownload._(this._handle) {
    unawaited(_observe());
  }

  factory FrbTimelineFileDownload.start({
    required Future<void> Function() ensureReady,
    required String threadId,
    required String itemId,
    required int index,
    required String destination,
  }) {
    return FrbTimelineFileDownload._(
      ensureReady().then(
        (_) => native.startFileDownload(
          threadId: threadId,
          itemId: itemId,
          index: index,
          destination: destination,
        ),
      ),
    );
  }

  final Future<native.BridgeFileDownload> _handle;
  final _progress = StreamController<int>();
  final _finished = Completer<void>();
  bool _disposed = false;

  @override
  Stream<int> get progress => _progress.stream;

  @override
  Future<void> get finished => _finished.future;

  @override
  Future<void> pause() async {
    final handle = await _handle;
    if (_disposed) return;
    await handle.setPaused(paused: true);
  }

  @override
  Future<void> resume() async {
    final handle = await _handle;
    if (_disposed) return;
    await handle.setPaused(paused: false);
  }

  @override
  Future<void> stop() async {
    final handle = await _handle;
    if (_disposed) return;
    await handle.close();
  }

  Future<void> _observe() async {
    try {
      final handle = await _handle;
      try {
        var revision = BigInt.zero;
        var written = 0;
        while (true) {
          final snapshot = await handle.nextStatus(afterRevision: revision);
          revision = snapshot.revision;
          final next = snapshot.written.toInt();
          if (written != next) {
            written = next;
            _progress.add(next);
          }
          switch (snapshot.phase) {
            case native.BridgeFileDownloadPhase.downloading:
            case native.BridgeFileDownloadPhase.paused:
              continue;
            case native.BridgeFileDownloadPhase.saved:
              break;
            case native.BridgeFileDownloadPhase.stopped:
              throw StateError('Download stopped');
            case native.BridgeFileDownloadPhase.failed:
              throw StateError(snapshot.error?.message ?? 'Download failed');
          }
          break;
        }
      } finally {
        try {
          if (!_disposed) await handle.close();
        } finally {
          if (!_disposed) {
            _disposed = true;
            handle.dispose();
          }
        }
      }
      _finished.complete();
    } catch (error, stack) {
      _finished.completeError(error, stack);
    } finally {
      unawaited(_progress.close());
    }
  }
}

class FrbDesktopFiles implements DesktopFiles {
  FrbDesktopFiles(this._ready);
  final Future<void> Function() _ready;

  @override
  Future<bool> enabled() async {
    await _ready();
    return native.desktopMountEnabled();
  }

  @override
  Future<void> setEnabled(bool enabled) async {
    await _ready();
    await native.setDesktopMountEnabled(enabled: enabled);
  }

  @override
  Future<DesktopFile> access(
    String threadId,
    DesktopAction action, {
    String path = '',
    DesktopSource? base,
    FileReceipt? receipt,
  }) async {
    await _ready();
    try {
      final value = await native.desktopFile(
        request: native.BridgeDesktopRequest(
          threadId: threadId,
          action: switch (action) {
            DesktopAction.status => native.BridgeDesktopAction.status,
            DesktopAction.mount => native.BridgeDesktopAction.mount,
            DesktopAction.unmount => native.BridgeDesktopAction.unmount,
            DesktopAction.text => native.BridgeDesktopAction.text,
            DesktopAction.image => native.BridgeDesktopAction.image,
            DesktopAction.open => native.BridgeDesktopAction.open,
            DesktopAction.copy => native.BridgeDesktopAction.copy,
            DesktopAction.reveal => native.BridgeDesktopAction.reveal,
          },
          path: path,
          connection: base?.connection,
          document: base?.document,
          itemId: receipt?.itemId,
          index: receipt?.index,
        ),
      );
      return DesktopFile(
        source: value.source,
        connection: value.connection,
        bytes: value.bytes,
        path: value.path,
        copyReason: value.copyReason,
        enabled: value.enabled,
        remote: value.remote,
      );
    } on BridgeError catch (error) {
      throw studioFailureFromBridge(error);
    }
  }
}
