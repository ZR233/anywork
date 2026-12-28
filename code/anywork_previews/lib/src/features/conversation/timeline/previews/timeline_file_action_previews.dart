import 'dart:async';
import 'dart:typed_data';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/timeline_file_download.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/file_reading_panel.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_file_download.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_file_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_image_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/widgets/attachment_lightbox.dart';
import 'package:anywork_client/desktop_files.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'timeline_preview_fixtures.dart';

@Preview(
  name: '文件操作 / 混合文件列表（宽窗）',
  group: 'Timeline · 文件',
  size: Size(560, 600),
)
Widget timelineFileActionsMixedPreview() =>
    _host(const _TimelineFileActionsScene());

@Preview(name: '文件操作 / 长名窄窗', group: 'Timeline · 文件', size: Size(360, 340))
Widget timelineFileActionsNarrowPreview() =>
    _host(const _TimelineFileActionsScene(narrow: true));

@Preview(
  name: '文件操作 / English 窄窗',
  group: 'Timeline · 文件',
  size: Size(380, 340),
)
Widget timelineFileActionsEnglishPreview() => _host(
  const _TimelineFileActionsScene(narrow: true, english: true),
  locale: const Locale('en'),
);

Widget _host(Widget child, {Locale locale = const Locale('zh')}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  theme: pureStudioTheme(locale: locale),
  locale: locale,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: SafeArea(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: SingleChildScrollView(child: child),
      ),
    ),
  ),
);

class _TimelineFileActionsScene extends StatefulWidget {
  const _TimelineFileActionsScene({this.narrow = false, this.english = false});

  final bool narrow;
  final bool english;

  @override
  State<_TimelineFileActionsScene> createState() =>
      _TimelineFileActionsSceneState();
}

class _TimelineFileActionsSceneState extends State<_TimelineFileActionsScene> {
  static const _itemId = 'preview-file-actions';
  static const _archiveSize = 128000000;
  late final WorkspaceLinks _links = WorkspaceLinks(
    _PreviewDesktopFiles(),
    'preview-thread',
    () => mounted,
  );

  List<TimelineFileEntry> _files() => widget.narrow
      ? [
          TimelineFileEntry(
            filename: widget.english
                ? 'architecture-review-report-2026-final-approved.pdf'
                : '年度财务与研发成本核算汇总表-最终确认版-v12.pdf',
            origin: TimelineFileOrigin.remote,
            deferredSize: 6420480,
            deferredPath: '/srv/workspace/docs/report-2026-final.pdf',
          ),
          const TimelineFileEntry(
            filename: 'anywork-linux-x86_64-release-with-debug-symbols-20261228.tar.gz',
            origin: TimelineFileOrigin.remote,
            deferredSize: _archiveSize,
            deferredPath: '/srv/builds/anywork-linux-x86_64-release-with-debug-symbols-20261228.tar.gz',
          ),
          const TimelineFileEntry(
            filename: 'release-notes.md',
            origin: TimelineFileOrigin.remote,
            remoteDocument: 'docs/release-notes.md',
            attachment: ThreadAttachmentView(
              id: 'preview-md',
              filename: 'release-notes.md',
              modality: AttachmentModalityView.file,
              mediaType: 'text/markdown',
              byteSize: 12480,
            ),
          ),
        ]
      : [
          TimelineFileEntry(
            filename:
                TimelinePreviewFixtures.imageAttachment.filename ??
                'preview.png',
            origin: TimelineFileOrigin.local,
            localPath: '/workspace/artifacts/preview.png',
            attachment: TimelinePreviewFixtures.imageAttachment,
          ),
          const TimelineFileEntry(
            filename: 'Q4-架构演进与性能治理方案.md',
            origin: TimelineFileOrigin.remote,
            remoteDocument: 'docs/Q4-架构演进与性能治理方案.md',
            attachment: ThreadAttachmentView(
              id: 'preview-remote-md',
              filename: 'Q4-架构演进与性能治理方案.md',
              modality: AttachmentModalityView.file,
              mediaType: 'text/markdown',
              byteSize: 42300,
            ),
          ),
          const TimelineFileEntry(
            filename: '核心指标对比明细.xlsx',
            origin: TimelineFileOrigin.local,
            localPath: '/workspace/artifacts/核心指标对比明细.xlsx',
            attachment: ThreadAttachmentView(
              id: 'preview-local-xlsx',
              filename: '核心指标对比明细.xlsx',
              modality: AttachmentModalityView.file,
              mediaType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
              byteSize: 1843200,
            ),
          ),
          const TimelineFileEntry(
            filename: '架构演进评审报告-v2.pdf',
            origin: TimelineFileOrigin.remote,
            deferredSize: 6420480,
            deferredPath: '/srv/workspace/docs/架构演进评审报告-v2.pdf',
          ),
          const TimelineFileEntry(
            filename: 'anywork-linux-aarch64-release-symbols.tar.gz',
            origin: TimelineFileOrigin.remote,
            deferredSize: _archiveSize,
            deferredPath:
                '/srv/builds/anywork-linux-aarch64-release-symbols.tar.gz',
          ),
          const TimelineFileEntry(
            filename: 'sprint-retro.zip',
            origin: TimelineFileOrigin.archive,
            attachment: ThreadAttachmentView(
              id: 'preview-archive',
              filename: 'sprint-retro.zip',
              modality: AttachmentModalityView.file,
              mediaType: 'application/zip',
              byteSize: 409600,
            ),
          ),
          const TimelineFileEntry(
            filename: 'internal-audit.log',
            error: '读取失败：权限不足',
          ),
        ];

  @override
  Widget build(BuildContext context) {
    final files = _files();
    return TimelineFileDownloadScope(
      start: ({required itemId, required index, required destination}) =>
          _PreviewDownload(files[index].deferredSize!),
      links: _links,
      pickSavePath: (name) async => '/preview/$name',
      child: TimelineAttachmentsView(
        attachments: const [],
        caption: widget.english ? 'Delivered files' : '本次交付文件',
        itemId: _itemId,
        isActive: () => mounted,
        files: files,
        onOpen: (_) {},
        onOpenExternal: (_) {},
        onReveal: (_) {},
        onSave: (_) {},
        onOpenSaved: (_) {},
        onRevealSaved: (_) {},
        onCopyFile: (_) {},
        onCopyPath: (_) {},
        attachmentImageBuilder: (file) => AttachmentImage(
          filename: file.filename,
          image: MemoryImage(
            Uint8List.fromList(TimelinePreviewFixtures.imageBytes),
          ),
        ),
        imageBuilder: (attachment) => TimelineImageView(
          itemId: _itemId,
          attachment: attachment,
          isTool: true,
          active: true,
          imageIdentity: (_itemId, attachment.id),
          bytes: TimelinePreviewFixtures.imageBytes,
        ),
      ),
    );
  }
}

class _PreviewDownload implements TimelineFileDownload {
  _PreviewDownload(this.size);

  final int size;
  final _finished = Completer<void>();

  @override
  Stream<int> get progress => Stream<int>.value((size * 0.42).round());

  @override
  Future<void> get finished => _finished.future;

  @override
  Future<void> pause() async {}

  @override
  Future<void> resume() async {}

  @override
  Future<void> stop() async {
    if (!_finished.isCompleted) {
      _finished.completeError(StateError('stopped'));
    }
  }
}

class _PreviewDesktopFiles implements DesktopFiles {
  @override
  Future<bool> enabled() async => true;

  @override
  Future<void> setEnabled(bool enabled) async {}

  @override
  Future<DesktopFile> access(
    String threadId,
    DesktopAction action, {
    String path = '',
    DesktopSource? base,
    FileReceipt? receipt,
  }) => Future.error(StateError('预览环境不访问实际工作区'));
}
