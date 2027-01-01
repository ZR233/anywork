import 'package:anywork_client/models.dart';
import 'package:path/path.dart' as p;

import '../../../../platform/local_file_paths.dart';
import 'chat_payload_reading.dart';

/// Mirrors `can_launch` in `code/pl-studio-runtime/src/studio/runtime/file_display/desktop.rs`.
/// Used strictly as a conservative UI display hint, never as authorization;
/// final access checks still belong to the original receipt and backend.
const _deferredQuickLaunchExtensions = <String>{
  'doc',
  'docx',
  'xls',
  'xlsx',
  'ppt',
  'pptx',
  'odt',
  'ods',
  'odp',
  'pdf',
  'csv',
  'txt',
  'md',
  'markdown',
  'png',
  'jpg',
  'jpeg',
  'gif',
  'webp',
  'bmp',
  'tiff',
  'mp3',
  'mp4',
  'wav',
  'mov',
  'mkv',
  'psd',
  'blend',
};

enum TimelineFileOrigin { local, remote, archive }

/// Immutable presentation facts. Bytes belong to the original attachment owner,
/// not this value or the timeline's view state.
final class TimelineFileEntry {
  const TimelineFileEntry({
    required this.filename,
    this.attachment,
    this.resource,
    this.origin = TimelineFileOrigin.archive,
    this.localPath,
    this.remoteDocument,
    this.error,
    this.deferredSize,
    this.deferredPath,
    this.networkImageUrl,
  });

  factory TimelineFileEntry.archived(ThreadAttachmentView attachment) =>
      TimelineFileEntry(
        filename: attachment.filename ?? attachment.mediaType,
        attachment: attachment,
      );

  final String filename;
  final ThreadAttachmentView? attachment;
  final ResourceContentRef? resource;
  final TimelineFileOrigin origin;
  final String? localPath;
  final String? remoteDocument;
  final String? error;
  final int? deferredSize;

  /// Display/copy-only source path extracted from `target.canonicalPath`.
  /// Never pass this back to the backend as an authorization token.
  final String? deferredPath;
  final String? networkImageUrl;

  bool get isMarkdown =>
      const {'.md', '.markdown'}.contains(p.extension(filename).toLowerCase());

  bool get supportsDeferredQuickLaunch {
    final source = deferredPath;
    // Accept both remote path separators regardless of the UI host.
    final ext = p.windows.extension(
      source == null || source.isEmpty ? filename : source,
    );
    return ext.isNotEmpty &&
        _deferredQuickLaunchExtensions.contains(ext.substring(1).toLowerCase());
  }
}

final class TimelineFilesPresentation {
  const TimelineFilesPresentation({required this.files, this.caption});

  final String? caption;
  final List<TimelineFileEntry> files;

  static TimelineFilesPresentation fromPayload(Map<String, Object?> payload) {
    final entries = payload['files'];
    if (entries is! List) {
      throw const FormatException('files 必须是数组');
    }
    return TimelineFilesPresentation(
      caption: chatText(payload['caption']),
      files: List.unmodifiable(entries.map(_entry)),
    );
  }

  static TimelineFileEntry _entry(Object? value) {
    final item = chatObject(value, 'file');
    final filename = chatText(item['filename']) ?? '文件';
    if (item['status'] == 'failed') {
      return TimelineFileEntry(
        filename: filename,
        error: chatText(item['message']),
      );
    }
    if (item['status'] == 'deferred') {
      final target = chatObject(item['target'], 'file.target');
      final size = chatInteger(target['size'], 'file.target.size');
      if (size < 0) throw const FormatException('file.target.size 不能为负数');
      return TimelineFileEntry(
        filename: filename,
        origin: TimelineFileOrigin.remote,
        deferredSize: size,
        deferredPath: chatText(target['canonicalPath']),
      );
    }
    if (item['status'] == 'networkImage') {
      return TimelineFileEntry(
        filename: filename,
        networkImageUrl: chatString(item['url'], 'file.url'),
      );
    }
    if (item['status'] != 'ready') {
      throw const FormatException('未知文件展示状态');
    }
    final resource = chatResourceRef(item['resource']);
    if (resource == null) throw const FormatException('无效的文件资源引用');
    final origin = chatObject(item['origin'], 'file.origin');
    final kind = chatEnum(
      TimelineFileOrigin.values,
      origin['kind'],
      'file.origin.kind',
    );
    final path = kind == TimelineFileOrigin.local
        ? chatString(origin['path'], 'file.origin.path')
        : null;
    if (path != null && !isAbsoluteLocalFilePath(path)) {
      throw const FormatException('本地文件来源必须是当前设备绝对路径');
    }
    return TimelineFileEntry(
      filename: filename,
      origin: kind,
      resource: resource,
      localPath: path,
      remoteDocument: kind == TimelineFileOrigin.remote
          ? chatText(origin['document'])
          : null,
      attachment: ThreadAttachmentView(
        id: resource.resourceId,
        modality: chatEnum(
          AttachmentModalityView.values,
          item['modality'],
          'file.modality',
        ),
        mediaType: resource.mediaType,
        byteSize: resource.bytes,
        filename: filename,
      ),
    );
  }
}
