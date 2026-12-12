/// Same-machine capabilities, deliberately separate from the HTTP transport.
library;

import 'dart:typed_data';

enum DesktopAction { status, mount, unmount, text, image, open, copy, reveal }

typedef DesktopSource = ({String document, String connection});
typedef FileReceipt = ({String itemId, int index});

class DesktopFile {
  const DesktopFile({
    required this.source,
    required this.connection,
    required this.bytes,
    required this.enabled,
    required this.remote,
    this.path,
    this.copyReason,
  });
  final String source;
  final String connection;
  final Uint8List bytes;
  final bool enabled;
  final bool remote;
  final String? path;
  final String? copyReason;
}

abstract interface class DesktopFiles {
  Future<bool> enabled();
  Future<void> setEnabled(bool enabled);
  Future<DesktopFile> access(
    String threadId,
    DesktopAction action, {
    String path = '',
    DesktopSource? base,
    FileReceipt? receipt,
  });
}
