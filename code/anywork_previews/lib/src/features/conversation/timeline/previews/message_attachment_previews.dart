import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_media_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_image_resources.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/widgets/attachment_lightbox.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'timeline_preview_fixtures.dart';

/// A synthetic uncompressed 24-bit BMP with four color bands.
Uint8List attachmentPreviewBmp() {
  const width = 128;
  const height = 96;
  const stride = width * 3;
  final bitmap = ByteData(54 + stride * height)
    ..setUint16(0, 0x4d42, Endian.little)
    ..setUint32(2, 54 + stride * height, Endian.little)
    ..setUint32(10, 54, Endian.little)
    ..setUint32(14, 40, Endian.little)
    ..setInt32(18, width, Endian.little)
    ..setInt32(22, height, Endian.little)
    ..setUint16(26, 1, Endian.little)
    ..setUint16(28, 24, Endian.little)
    ..setUint32(34, stride * height, Endian.little);
  const colors = [0x368b92, 0x94c9a2, 0xffd690, 0xd36961];
  for (var y = 0; y < height; y++) {
    for (var x = 0; x < width; x++) {
      final color = colors[((x + y) ~/ 36) % colors.length];
      final offset = 54 + y * stride + x * 3;
      bitmap
        ..setUint8(offset, color & 0xff)
        ..setUint8(offset + 1, (color >> 8) & 0xff)
        ..setUint8(offset + 2, color >> 16);
    }
  }
  return bitmap.buffer.asUint8List();
}

@Preview(name: 'Native / 位置预览单图', group: '消息附件', size: Size(610, 330))
Widget nativeLocationImagePreview() =>
    _preview(const _NativeMessage(multiple: false));

@Preview(name: 'Native / 多图与文件', group: '消息附件', size: Size(610, 320))
Widget nativeImageGridPreview() =>
    _preview(const _NativeMessage(multiple: true));

@Preview(name: 'ACP / 已提交 BMP 单图', group: '消息附件', size: Size(610, 300))
Widget acpSubmittedImagePreview() => _preview(_acpMessage(multiple: false));

@Preview(name: 'ACP / 位置、协议多图与文件', group: '消息附件', size: Size(610, 330))
Widget acpImageGridPreview() => _preview(_acpMessage(multiple: true));

Widget _preview(Widget bubble) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: SingleChildScrollView(
      padding: const EdgeInsets.all(24),
      child: bubble,
    ),
  ),
);

class _NativeMessage extends StatefulWidget {
  const _NativeMessage({required this.multiple});

  final bool multiple;

  @override
  State<_NativeMessage> createState() => _NativeMessageState();
}

class _NativeMessageState extends State<_NativeMessage> {
  final _resources = TimelineImageResources(threadId: 'preview-thread');

  @override
  void dispose() {
    _resources.release();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final item = ChatItemPresentation(
      id: 'native-attachment-preview',
      authorId: 'user',
      compatibility: ChatItemCompatibility.current,
      type: 'text',
      bodies: const [],
      data: {
        'attachments': [
          {
            'id': 'landscape',
            'filename': 'landscape.bmp',
            'modality': 'image',
            'mediaType': 'image/bmp',
            'storage': {
              'kind': 'location',
              'domain': 'workspace',
              'hasPreview': true,
            },
          },
          if (widget.multiple) ...[
            {
              'id': 'bands',
              'filename': 'bands.bmp',
              'modality': 'image',
              'mediaType': 'image/bmp',
            },
            {
              'id': 'notes',
              'filename': 'notes.md',
              'modality': 'file',
              'mediaType': 'text/markdown',
              'byteSize': 1460,
            },
          ],
        ],
      },
    );
    return ChatItemView(
      item: item,
      promptBubble: true,
      attachmentBuilder: (value) => TimelineAttachmentsConnector(
        item: value,
        resources: _resources,
        readAttachment: (id) async => id == 'bands'
            ? attachmentPreviewBmp()
            : TimelinePreviewFixtures.imageBytes,
        isActive: () => mounted,
      ),
    );
  }
}

Widget _acpMessage({required bool multiple}) => AcpTimelineEntryView(
  item: AcpTimelineItemPresentation.userMessage(
    id: 'acp-attachment-preview',
    blocks: [
      AcpContentBlockPresentation.submittedAttachment(
        attachment: AcpSubmittedAttachment(
          slot: 0,
          filename: 'landscape.bmp',
          mediaType: 'image/bmp',
          delivery: multiple
              ? AcpAttachmentDelivery.locationLink
              : AcpAttachmentDelivery.direct,
          domain: multiple ? AttachmentDomain.workspace : null,
          previewAttachmentId: 'acp-landscape',
        ),
      ),
      if (multiple) ...[
        AcpContentBlockPresentation.blobResource(
          uri: 'file:///bands.bmp',
          mimeType: 'image/bmp',
          byteCount: attachmentPreviewBmp().length,
          imageDataBase64: base64Encode(attachmentPreviewBmp()),
        ),
        const AcpContentBlockPresentation.submittedAttachment(
          attachment: AcpSubmittedAttachment(
            slot: 1,
            filename: 'summary.pdf',
            mediaType: 'application/pdf',
            delivery: AcpAttachmentDelivery.direct,
          ),
        ),
      ],
    ],
  ),
  submittedImageBuilder: (attachment, _) => AttachmentImage(
    filename: attachment.filename,
    image: MemoryImage(TimelinePreviewFixtures.imageBytes),
  ),
);
