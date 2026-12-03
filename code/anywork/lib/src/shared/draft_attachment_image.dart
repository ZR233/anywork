import 'dart:io';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:flutter/painting.dart';

ImageProvider<Object>? draftAttachmentImage(AttachmentRef attachment) {
  if (attachment.modality != AttachmentModalityView.image) return null;
  return localAttachmentImage(
    previewBytes: attachment.previewBytes,
    localPath: attachment.localPath,
  );
}

ImageProvider<Object>? localAttachmentImage({
  required Uint8List? previewBytes,
  required String? localPath,
}) {
  if (previewBytes != null && previewBytes.isNotEmpty) {
    return MemoryImage(previewBytes);
  }
  if (localPath != null && localPath.isNotEmpty) {
    return FileImage(File(localPath));
  }
  return null;
}
