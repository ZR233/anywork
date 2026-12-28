import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/widget_previews.dart';
import 'package:flutter_chat_core/flutter_chat_core.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/app/theme/studio_tokens.dart';
import 'package:anywork/src/domain/models/timeline_commands.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_reader.dart';
import 'package:anywork/src/domain/timeline_file_download.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_file_download.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_media_connector.dart';
import 'package:anywork/src/shared/widgets/attachment_lightbox.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_state.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_surface_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_payload_reading.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_display_unit.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_feed_projection.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_file_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_image_resources.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_outcome_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_ui_controllers.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_view_state.dart';
import 'package:anywork/src/features/conversation/timeline/views/timeline_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/plan_summary_card.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/conversation_activity_bar.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/conversation_current_views.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_children_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_range_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_display_unit_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_image_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_outcome_card.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/tool_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_wait_blocks.dart';
import 'package:anywork/src/shared/latest_scroll.dart';
import 'package:anywork/src/shared/studio_markdown.dart';

import 'timeline_preview_fixtures.dart';
import 'model_request_wait_preview.dart';

Widget _timelinePreviewHost(
  Widget child, {
  double maxWidth = StudioLayout.conversationWidth,
  double textScale = 1,
}) => MaterialApp(
  debugShowCheckedModeBanner: false,
  locale: const Locale('zh'),
  theme: pureStudioTheme(locale: const Locale('zh')),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, appChild) => MediaQuery(
    data: MediaQuery.of(context)
        .copyWith(textScaler: TextScaler.linear(textScale)),
    child: ListTileTheme(
      data: Theme.of(context).listTileTheme,
      child: appChild!,
    ),
  ),
  home: Scaffold(
    body: Center(
      child: ConstrainedBox(
        constraints: BoxConstraints(maxWidth: maxWidth),
        child: Padding(padding: const EdgeInsets.all(20), child: child),
      ),
    ),
  ),
);

Widget _chatItem(
  ChatItemPresentation item, {
  String? resourceErrorAttachmentId,
  VoidCallback? onResourceRetry,
  bool initiallyExpanded = false,
}) => ChatItemView(
  key: ValueKey(item.id),
  item: item,
  initiallyExpanded: initiallyExpanded,
  bodyBuilder: _previewMarkdown,
  attachmentBuilder: (item) => _previewAttachments(
    item.id,
    item.attachments,
    isTool: item.type == 'tool',
    resourceErrorAttachmentId: resourceErrorAttachmentId,
    onResourceRetry: onResourceRetry,
  ),
);

Widget _previewMarkdown(String id, String text) => StudioMarkdown(
  id: id,
  text: text,
  isSafeLink: (url) => Uri.tryParse(url)?.scheme == 'https',
  imageBuilder: (_, _) => const Text('外部图片需要显式加载'),
);

@Preview(name: '用户长输入 / 临时发送回显', group: 'Timeline · 历史组件', size: Size(820, 720))
@Preview(
  name: '用户长输入 / 临时发送回显 · 窄窗口',
  group: 'Timeline · 历史组件',
  size: Size(360, 720),
)
Widget timelineLongUserSubmissionPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: ComposerSubmissionList(
      submissions: [
        TimelinePreviewFixtures.longUserSubmission(
          ComposerSubmissionPhase.sending,
        ),
      ],
      bodyBuilder: _previewMarkdown,
    ),
  ),
);

@Preview(
  name: '用户长输入 / 正式 Input',
  group: 'Timeline · 历史组件',
  size: Size(820, 720),
)
@Preview(
  name: '用户长输入 / 正式 Input · 窄窗口',
  group: 'Timeline · 历史组件',
  size: Size(360, 720),
)
Widget timelineLongUserInputPreview() {
  return _timelinePreviewHost(
    SelectionArea(
      child: SingleChildScrollView(
        child: ChatItemView(
          item: TimelinePreviewFixtures.longUserInputItem,
          bodyBuilder: _previewMarkdown,
        ),
      ),
    ),
  );
}

@Preview(
  name: '正文 / 长中文 Markdown',
  group: 'Timeline · 历史组件',
  size: Size(820, 720),
)
Widget timelineLongBodyPreview() {
  final text =
      '# 长正文直接阅读\n\n'
      '**正文内容**与短消息使用相同的排版、选择和换行。\n\n'
      '- 标题、粗体和列表保持 Markdown 语义\n'
      '- 原文可直接阅读\n\n'
      '| 内容 | 行为 |\n| --- | --- |\n| 长中文 | 自动换行 |\n| 普通文字 | 可选择复制 |\n\n'
      '${'这一行没有人为插入换行，窄窗口会按照实际宽度自然排列。' * 30}\n\n'
      '${'较长的中文正文仍然直接显示，不再出现额外的正文加载折叠。阅读时可以选择任意文字并复制，原文内容不会被插入额外字符。\n\n' * 30}';
  final bytes = utf8.encode(text);
  final item = TimelinePreviewFixtures.item(
    'preview-long-body',
    'text',
    const {'channel': 'final', 'attachments': []},
    bodies: [
      {'key': 'body', 'byteLength': bytes.length, 'inline': bytes},
    ],
  );
  return _timelinePreviewHost(
    SelectionArea(
      child: SingleChildScrollView(
        child: ChatItemView(item: item, bodyBuilder: _previewMarkdown),
      ),
    ),
  );
}

const _nativeMarkdownCapabilitiesSample = r'''
# Markdown 原生能力展示

支持 **多语言语法高亮**、语言标签、一键复制、`$...$` / `$$...$$` 公式、GitHub Alerts、任务列表与自动折行表格。

## 1. 代码块语法高亮与横向滚动

```dart
/// 计算斐波那契数列并验证超长单行在代码块容器内的横向滚动表现
int fibonacci(int n) {
  if (n <= 1) return n;
  final result = fibonacci(n - 1) + fibonacci(n - 2);
  debugPrint('fibonacci_very_long_diagnostic_identifier_without_wrapping_overflow($n) => $result');
  return result;
}
```

```rust
pub fn render_summary(items: &[&str]) -> String {
    items.iter().enumerate().map(|(idx, s)| format!("{idx}: {s}")).collect::<Vec<_>>().join(", ")
}
```

```json
{
  "renderer": "gpt_markdown",
  "version": "1.4.1",
  "features": ["syntax_highlight", "copy_button", "dollar_latex", "alerts"]
}
```

```
plain_text_block_without_language_tag = true
```

## 2. 数学公式与价格保护

爱因斯坦质能方程：$E = mc^2$；价格文本保留原样：Total between $5 and $10 today.

$$\sum_{i=1}^{n} x_i = \frac{n(n+1)}{2}$$

## 3. GitHub Alerts、任务列表与表格

> [!NOTE]
> 代码块使用高对比中性浅底色与横向滚动；正文、链接、行内代码与表格随可用宽度自动折行。

> [!WARNING]
> 非 HTTP(S) 链接保持纯文本不可点击：[unsafe](javascript:alert(1))；安全链接可点击：[Flutter](https://flutter.dev)。

- [x] 释放 55 种语言语法高亮与一键复制
- [x] 开启 `$...$` / `$$...$$` LaTeX 公式渲染
- [ ] 在窄列下验证横向滚动不撑破布局

| 能力 | 窄列布局策略 | 复制行为 |
| --- | --- | --- |
| 代码块 | 容器内 LTR 横向滚动 | 保留原始缩进与换行 |
| 正文与表格 | 按父宽自动折行 | 支持跨段连续选择 |
''';

@Preview(
  name: '正文 / Markdown 原生能力展示（宽列）',
  group: 'Timeline · 历史组件',
  size: Size(820, 960),
)
Widget timelineNativeMarkdownCapabilitiesWidePreview() => _timelinePreviewHost(
  SelectionArea(
    child: SingleChildScrollView(
      child: _previewMarkdown(
        'preview-native-capabilities-wide',
        _nativeMarkdownCapabilitiesSample,
      ),
    ),
  ),
);

@Preview(
  name: '正文 / Markdown 原生能力展示（窄列）',
  group: 'Timeline · 历史组件',
  size: Size(360, 760),
)
Widget timelineNativeMarkdownCapabilitiesNarrowPreview() =>
    _timelinePreviewHost(
      SelectionArea(
        child: SingleChildScrollView(
          child: _previewMarkdown(
            'preview-native-capabilities-narrow',
            _nativeMarkdownCapabilitiesSample,
          ),
        ),
      ),
      maxWidth: 320,
    );

Widget _previewAttachments(
  String itemId,
  List<ThreadAttachmentView> values, {
  bool isTool = false,
  String? resourceErrorAttachmentId,
  VoidCallback? onResourceRetry,
}) => TimelineAttachmentsView(
  attachments: values,
  imageBuilder: (attachment) => TimelineImageView(
    itemId: itemId,
    attachment: attachment,
    isTool: isTool,
    active: true,
    imageIdentity: ('preview', itemId, attachment.id),
    bytes: attachment.id == resourceErrorAttachmentId
        ? null
        : TimelinePreviewFixtures.imageBytes,
    error: attachment.id == resourceErrorAttachmentId ? '合成读取失败' : null,
    onRetry: attachment.id == resourceErrorAttachmentId
        ? onResourceRetry
        : null,
  ),
);

@Preview(name: '文件 / 多文件连续列表卡', group: 'Timeline · 文件', size: Size(820, 480))
@Preview(name: '文件 / 窄窗自然换行', group: 'Timeline · 文件', size: Size(360, 700))
Widget timelineFilesPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: TimelineAttachmentsView(
      attachments: const [],
      caption: '本次交付',
      files: [
        TimelineFileEntry.archived(TimelinePreviewFixtures.imageAttachment),
        const TimelineFileEntry(
          filename: 'Q4-架构演进评审报告.markdown',
          origin: TimelineFileOrigin.local,
          localPath: '/workspace/artifacts/Q4-架构演进评审报告.markdown',
          attachment: ThreadAttachmentView(
            id: 'preview-markdown',
            filename: 'Q4-架构演进评审报告.markdown',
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
            id: 'preview-xlsx',
            filename: '核心指标对比明细.xlsx',
            modality: AttachmentModalityView.file,
            mediaType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
            byteSize: 1843200,
          ),
        ),
        const TimelineFileEntry(
          filename: 'project-delivery.zip',
          attachment: ThreadAttachmentView(
            id: 'preview-archive',
            modality: AttachmentModalityView.file,
            mediaType: 'application/zip',
            byteSize: 4096,
          ),
        ),
        const TimelineFileEntry(
          filename: 'missing-report.pdf',
          error: '文件不可读取',
        ),
      ],
      attachmentImageBuilder: (file) => AttachmentImage(
        filename: file.filename,
        image: MemoryImage(
          Uint8List.fromList(TimelinePreviewFixtures.imageBytes),
        ),
      ),
      imageBuilder: (attachment) => TimelineImageView(
        itemId: 'preview-files',
        attachment: attachment,
        isTool: true,
        active: true,
        imageIdentity: ('preview-files', attachment.id),
        bytes: TimelinePreviewFixtures.imageBytes,
      ),
      onSave: (_) {},
      onOpen: (_) {},
      onOpenExternal: (_) {},
      onReveal: (_) {},
      onOpenSaved: (_) {},
      onRevealSaved: (_) {},
      onCopyFile: (_) {},
      onCopyPath: (_) {},
    ),
  ),
);

@Preview(name: '文件 / 多图画廊与远程下载', group: 'Timeline · 文件', size: Size(820, 560))
Widget timelineGalleryAndDownloadPreview() {
  final galleryFiles = [
    for (var i = 1; i <= 4; i++)
      TimelineFileEntry(
        filename: 'chart-$i.png',
        origin: TimelineFileOrigin.local,
        localPath: '/workspace/artifacts/chart-$i.png',
        attachment: ThreadAttachmentView(
          id: 'gallery-$i',
          filename: 'chart-$i.png',
          modality: AttachmentModalityView.image,
          mediaType: 'image/png',
          byteSize: TimelinePreviewFixtures.imageBytes.length,
        ),
      ),
    const TimelineFileEntry(
      filename: 'release-linux-x64.tar.gz',
      origin: TimelineFileOrigin.remote,
      deferredSize: 130547712,
      deferredPath: '/srv/workspace/release-linux-x64.tar.gz',
    ),
  ];
  return _timelinePreviewHost(
    TimelineFileDownloadScope(
      pickSavePath: (name) async => '/tmp/$name',
      start: ({required itemId, required index, required destination}) =>
          _PreviewDownload(),
      child: SingleChildScrollView(
        child: TimelineAttachmentsView(
          attachments: const [],
          itemId: 'preview-gallery',
          isActive: () => true,
          files: galleryFiles,
          attachmentImageBuilder: (file) => AttachmentImage(
            filename: file.filename,
            image: MemoryImage(
              Uint8List.fromList(TimelinePreviewFixtures.imageBytes),
            ),
          ),
          imageBuilder: (_) => const SizedBox.shrink(),
          onSave: (_) {},
          onOpenExternal: (_) {},
          onReveal: (_) {},
          onOpenSaved: (_) {},
          onRevealSaved: (_) {},
          onCopyFile: (_) {},
          onCopyPath: (_) {},
        ),
      ),
    ),
  );
}

class _PreviewDownload implements TimelineFileDownload {
  @override
  Stream<int> get progress => Stream<int>.value(64000000);

  @override
  Future<void> get finished => Completer<void>().future;

  @override
  Future<void> pause() async {}

  @override
  Future<void> resume() async {}

  @override
  Future<void> stop() async {}
}

@Preview(name: '历史 / 正文、思考与工具', group: 'Timeline · 历史组件', size: Size(820, 720))
Widget timelineHistoryTypesPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _chatItem(TimelinePreviewFixtures.user),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.assistant),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.reasoning),
        _chatItem(TimelinePreviewFixtures.tool),
        _chatItem(TimelinePreviewFixtures.waiting),
      ],
    ),
  ),
);

@Preview(
  name: '历史 / 交互状态卡片（折叠总览）',
  group: 'Timeline · 历史组件',
  size: Size(760, 480),
)
Widget timelineReceiptsPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PlanSummaryCard(title: '优化项目搜索体验', expanded: false, onToggle: () {}),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.planReceipt),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.planApprovedReceipt),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.planCancelledReceipt),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.questionReceipt),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.questionCancelledReceipt),
      ],
    ),
  ),
);

@Preview(
  name: '历史 / 交互状态卡片（展开关键工况）',
  group: 'Timeline · 历史组件',
  size: Size(760, 760),
)
Widget timelineReceiptsExpandedPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _chatItem(TimelinePreviewFixtures.planReceipt, initiallyExpanded: true),
        const SizedBox(height: 12),
        _chatItem(
          TimelinePreviewFixtures.questionReceipt,
          initiallyExpanded: true,
        ),
      ],
    ),
  ),
);

@Preview(
  name: '历史 / 交互状态卡片 · 窄窗 150%',
  group: 'Timeline · 历史组件',
  size: Size(360, 760),
)
Widget timelineReceiptsNarrowPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        PlanSummaryCard(
          title: '优化项目搜索体验与窄窗文字放大自适应排版',
          expanded: false,
          onToggle: () {},
        ),
        const SizedBox(height: 12),
        _chatItem(TimelinePreviewFixtures.planReceipt, initiallyExpanded: true),
        const SizedBox(height: 12),
        _chatItem(
          TimelinePreviewFixtures.questionReceipt,
          initiallyExpanded: true,
        ),
      ],
    ),
  ),
  maxWidth: 360,
  textScale: 1.5,
);

@Preview(
  name: '工作组 / 模型请求等待（交接后单行）',
  group: 'Timeline · 原子工作组',
  size: Size(760, 360),
)
Widget timelineAtomicLiveGroupPreview() =>
    _timelinePreviewHost(const ModelRequestWaitPreview());

@Preview(name: '工作组 / 工作与正文交替', group: 'Timeline · 原子工作组', size: Size(760, 600))
Widget timelineAtomicStoryPreview() => _timelinePreviewHost(
  const _AtomicGroupPreview(
    key: ValueKey('atomic-story'),
    live: false,
    executionPresent: false,
  ),
);

@Preview(name: '工作组 / 窄窗 160%', group: 'Timeline · 原子工作组', size: Size(390, 540))
Widget timelineAtomicNarrowPreview() => _timelinePreviewHost(
  const _AtomicGroupPreview(
    key: ValueKey('atomic-narrow'),
    live: false,
    executionPresent: false,
  ),
  textScale: 1.6,
);

@Preview(
  name: '工作组 / 保存的 current 无执行 owner',
  group: 'Timeline · 原子工作组',
  size: Size(760, 360),
)
Widget timelineAtomicSavedCurrentPreview() => _timelinePreviewHost(
  const _AtomicGroupPreview(
    key: ValueKey('atomic-saved-current'),
    live: true,
    executionPresent: false,
  ),
);

@Preview(
  name: '工作组 / 零活动等待后继边界',
  group: 'Timeline · 原子工作组',
  size: Size(760, 420),
)
Widget timelineAtomicOpenIdlePreview() => _timelinePreviewHost(
  const _AtomicGroupPreview(
    key: ValueKey('atomic-open-idle'),
    live: true,
    executionPresent: true,
    waitingForBoundary: true,
  ),
);

@Preview(
  name: '工作组 / 零活动等待后继边界 390 / 160%',
  group: 'Timeline · 原子工作组',
  size: Size(390, 540),
)
Widget timelineAtomicOpenIdleNarrowPreview() => _timelinePreviewHost(
  const _AtomicGroupPreview(
    key: ValueKey('atomic-open-idle-narrow'),
    live: true,
    executionPresent: true,
    waitingForBoundary: true,
  ),
  textScale: 1.6,
);

/// Static presentation inputs only. The real shared group/item widgets own
/// disclosure; no preview reducer simulates admission or source completion.
class _AtomicGroupPreview extends StatefulWidget {
  const _AtomicGroupPreview({
    required this.live,
    required this.executionPresent,
    this.waitingForBoundary = false,
    super.key,
  });
  final bool live;
  final bool executionPresent;
  final bool waitingForBoundary;
  @override
  State<_AtomicGroupPreview> createState() => _AtomicGroupPreviewState();
}

class _AtomicGroupPreviewState extends State<_AtomicGroupPreview> {
  late final groups = [
    for (var index = 0; index < (widget.live ? 1 : 2); index++) _work(index),
  ];

  TimelineDisplayUnit _work(int index) {
    final unit = TimelinePreviewFixtures.runUnit(
      TimelinePreviewFixtures.runEntry(
        'preview-group-$index',
        index * 4 + 2,
        count: index == 0 ? (widget.live ? 2 : 3) : 1,
        active: widget.live && widget.executionPresent,
        startedAtMs: widget.live ? null : 100_000,
      ),
    );
    return unit;
  }

  @override
  void dispose() {
    for (final group in groups) {
      group.expansion.dispose();
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var index = 0; index < groups.length; index++) ...[
          TimelineDisplayUnitView(
            key: ValueKey(groups[index].id),
            unit: groups[index],
            childBuilder: (_) => Column(
              children: [
                if (index == 0)
                  _chatItem(
                    timelineFeedMember(
                      TimelinePreviewFixtures.completedCommand,
                    ),
                  ),
                if (widget.live && !widget.waitingForBoundary)
                  _activeReasoningWindow()
                else
                  _chatItem(
                    timelineFeedMember(
                      index == 0
                          ? TimelinePreviewFixtures.completedReasoning
                          : TimelinePreviewFixtures.secondCompletedReasoning,
                    ),
                  ),
                if (!widget.live && index == 0)
                  _chatItem(TimelinePreviewFixtures.applyPatchTool),
              ],
            ),
          ),
          if (!widget.live)
            _chatItem(
              TimelinePreviewFixtures.item(
                'preview-answer-$index',
                'text',
                const {'channel': 'final', 'attachments': []},
                sealedAt: index == 0 ? 1735689602 : 1735689604,
                bodies: [
                  TimelinePreviewFixtures.body(
                    'part.text.0',
                    index == 0 ? '已确认共享组件与交接边界，接下来检查收尾。' : '收尾检查完成，工作组与正文分别保留。',
                  ),
                ],
              ),
            ),
        ],
      ],
    ),
  );
}

// Already accepted live text mounted through the production window view.
// No preview content owner, subscription or query is reconstructed here.
Widget _activeReasoningWindow() {
  final window = TimelinePreviewFixtures.activeReasoningWindow;
  return ConversationCurrentWindowView(
    id: TimelinePreviewFixtures.activeReasoning.id,
    text: window.text!,
    offset: window.offset,
    end: window.offset + utf8.encode(window.text!).length,
    availableThrough: window.totalBytes,
  );
}

@Preview(
  name: 'Current / A07 R 未结束、T 已结束',
  group: 'Timeline · 原子工作组',
  size: Size(760, 480),
)
Widget timelineAtomicOverlapPreview() =>
    _timelinePreviewHost(const _OverlapCurrentPreview());

@Preview(
  name: 'Current / A07 390 / 160%',
  group: 'Timeline · 原子工作组',
  size: Size(390, 600),
)
Widget timelineAtomicOverlapNarrowPreview() =>
    _timelinePreviewHost(const _OverlapCurrentPreview(), textScale: 1.6);

/// Only the local group + following text composition, not a complete current
/// dock. R → T is the fixture's given order, never a computed committed prefix.
class _OverlapCurrentPreview extends StatelessWidget {
  const _OverlapCurrentPreview();

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _chatItem(
          chatItemPresentationOf(
            timelineFeedMessage(TimelinePreviewFixtures.overlapTextAtom),
          )!,
        ),
        _activeReasoningWindow(),
      ],
    ),
  );
}

@Preview(
  name: '工作组 / 读取图片与异常状态',
  group: 'Timeline · 原子工作组',
  size: Size(760, 620),
)
Widget timelineAtomicMediaPreview() =>
    _timelinePreviewHost(const _MediaGroupPreview());

@Preview(
  name: '工作组 / 读取图片 390 / 160%',
  group: 'Timeline · 原子工作组',
  size: Size(390, 640),
)
Widget timelineAtomicMediaNarrowPreview() =>
    _timelinePreviewHost(const _MediaGroupPreview(), textScale: 1.6);

class _MediaGroupPreview extends StatefulWidget {
  const _MediaGroupPreview();
  @override
  State<_MediaGroupPreview> createState() => _MediaGroupPreviewState();
}

class _MediaGroupPreviewState extends State<_MediaGroupPreview> {
  final unit = TimelinePreviewFixtures.runUnit(
    TimelinePreviewFixtures.mediaGroup,
  );
  bool _resourceFailed = true;

  @override
  void dispose() {
    unit.expansion.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => SingleChildScrollView(
    child: TimelineDisplayUnitView(
      unit: unit,
      childBuilder: (_) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _chatItem(timelineFeedMember(TimelinePreviewFixtures.mediaTool)),
          _chatItem(
            timelineFeedMember(TimelinePreviewFixtures.failedImageTool),
          ),
          _chatItem(
            timelineFeedMember(TimelinePreviewFixtures.resourceErrorTool),
            resourceErrorAttachmentId: _resourceFailed
                ? 'preview-resource-error-image'
                : null,
            onResourceRetry: () => setState(() => _resourceFailed = false),
          ),
          _chatItem(
            timelineFeedMember(TimelinePreviewFixtures.missingImageTool),
          ),
        ],
      ),
    ),
  );
}

@Preview(
  name: '内容窗口 / UTF-8 分页',
  group: 'Timeline · 资源纯视图',
  size: Size(720, 460),
)
Widget timelineContentWindowPreview() {
  final resource = chatResourceRef(TimelinePreviewFixtures.contentWindow)!;
  return _timelinePreviewHost(
    SingleChildScrollView(
      child: TimelineResourceRangeView(
        itemId: 'preview-deferred',
        field: 'text',
        label: '查看正文',
        resource: resource,
        reader: TimelinePreviewFixtures.resourceReader(resource, () => true),
      ),
    ),
  );
}

@Preview(name: '媒体 / 缩略图与原图弹层', group: 'Timeline · 资源纯视图', size: Size(420, 320))
Widget timelineImagePreview() => _timelinePreviewHost(
  Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      const Text('合成 PNG · 320 × 180'),
      const SizedBox(height: 8),
      TimelineImageView(
        itemId: 'preview-media-item',
        attachment: TimelinePreviewFixtures.imageAttachment,
        isTool: false,
        active: true,
        imageIdentity: const ('preview', 'preview-image'),
        bytes: TimelinePreviewFixtures.imageBytes,
      ),
    ],
  ),
  maxWidth: 320,
);

@Preview(name: '附件 / 同一生产排列', group: 'Timeline · 资源纯视图', size: Size(640, 260))
Widget timelineAttachmentsPreview() => _timelinePreviewHost(
  _previewAttachments('preview-attachments', [
    TimelinePreviewFixtures.imageAttachment,
    const ThreadAttachmentView(
      id: 'preview-video',
      modality: AttachmentModalityView.video,
      mediaType: 'video/mp4',
      byteSize: 4096,
      filename: 'synthetic-video.mp4',
    ),
  ]),
);

@Preview(
  name: '附件 / Snapshot 与 Location',
  group: 'Timeline · 资源纯视图',
  size: Size(720, 620),
)
@Preview(name: '附件 / 存储类型窄窗', group: 'Timeline · 资源纯视图', size: Size(360, 720))
Widget timelineAttachmentStoragePreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: TimelineAttachmentsView(
      attachments: [
        TimelinePreviewFixtures.imageAttachment,
        ...TimelinePreviewFixtures.locationAttachments,
      ],
      errors: const {'preview-workspace-location': '文件缺失或不可达'},
      imageBuilder: (attachment) => TimelineImageView(
        itemId: 'preview-storage',
        attachment: attachment,
        isTool: false,
        active: true,
        imageIdentity: ('preview-storage', attachment.id),
        bytes: TimelinePreviewFixtures.imageBytes,
      ),
      onSave: (_) {},
    ),
  ),
);

@Preview(name: '正文 / Markdown', group: 'Timeline · 历史组件', size: Size(720, 320))
Widget timelineMarkdownPreview() => _timelinePreviewHost(
  StudioMarkdown(
    id: 'preview-markdown',
    text:
        '## 有界阅读\n\n正文与 **强调**、`代码`、列表共享生产排版。\n\n'
        '- [官方文档](https://api.flutter.dev/)\n- 长行自然换行，不截断正文。',
    isSafeLink: (url) => Uri.tryParse(url)?.scheme == 'https',
    imageBuilder: (_, _) => const Text('外部图片需要显式加载'),
  ),
);

@Preview(name: '正文 / 纯文本', group: 'Timeline · 历史组件', size: Size(340, 180))
Widget timelinePlainTextPreview() => _timelinePreviewHost(
  const StudioPlainText(
    id: 'preview-plain',
    text: '不含 Markdown 的正文使用标准 Flutter 文本排版。窄窗口下这段合成文本仍应自然换行，并保留完整内容。',
  ),
);

@Preview(name: '过程 / 基础行与语义', group: 'Timeline · 历史组件', size: Size(600, 180))
Widget timelineActivityRowPreview() => _timelinePreviewHost(
  const Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      TimelineActivityRow(icon: Icons.check, label: '已完成'),
      TimelineActivityRow(icon: Icons.stop_circle_outlined, label: '已停止'),
      TimelineActivityRow(label: '真实失败', isIssue: true),
    ],
  ),
);

@Preview(name: '工具 / 参数与结果', group: 'Timeline · 历史组件', size: Size(760, 400))
Widget timelineToolDetailsPreview() => _timelinePreviewHost(
  TimelineActivityTileTheme(
    child: TimelineToolItemView(
      item: (TimelinePreviewFixtures.tool.toolCard as DecodedToolCard).value,
    ),
  ),
);

@Preview(
  name: '工具 / apply_patch 修改片段',
  group: 'Timeline · 历史组件',
  size: Size(760, 560),
)
@Preview(
  name: '工具 / apply_patch 修改片段 · 窄窗口',
  group: 'Timeline · 历史组件',
  size: Size(360, 720),
)
Widget timelineApplyPatchPreview() =>
    _resourceToolPreview(TimelinePreviewFixtures.applyPatchTool);

@Preview(
  name: 'Schema 28 / exec 双流（各 >64 KiB）',
  group: 'Timeline · 资源分页',
  size: Size(920, 720),
)
Widget timelineLargeExecResourcesPreview() =>
    _resourceToolPreview(TimelinePreviewFixtures.tool);

@Preview(
  name: 'Schema 28 / 实时预览 → 归档内容',
  group: 'Timeline · 资源分页',
  size: Size(920, 700),
)
Widget timelineExecResourceHandoffPreview() =>
    _timelinePreviewHost(const _ExecResourceHandoffFixture());

class _ExecResourceHandoffFixture extends StatefulWidget {
  const _ExecResourceHandoffFixture();
  @override
  State<_ExecResourceHandoffFixture> createState() =>
      _ExecResourceHandoffState();
}

class _ExecResourceHandoffState extends State<_ExecResourceHandoffFixture> {
  late final resultRef = TimelinePreviewFixtures.resource(
    'preview-exec-handoff-result',
    List.generate(520, (index) => '归档结果 ${index + 1}：验证已完成。\\n').join(),
  );
  bool settled = false;

  @override
  Widget build(BuildContext context) => TimelineResourceScope(
    reader: TimelinePreviewFixtures.resourceReader(this, () => mounted),
    child: SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Align(
            alignment: AlignmentDirectional.centerStart,
            child: OutlinedButton(
              onPressed: settled ? null : () => setState(() => settled = true),
              child: const Text('完成并归档'),
            ),
          ),
          TimelineToolItemView(
            key: const ValueKey('preview-exec-handoff'),
            initiallyExpanded: true,
            item: TimelineToolPresentation(
              id: 'preview-exec-handoff',
              toolCallId: 'preview-exec-handoff-call',
              name: 'exec',
              presentationContract: 'builtin.exec@3',
              statusString: settled ? 'succeeded' : 'running',
              arguments: '',
              output: '',
              livePreview: settled ? null : '正在核对记录…\\n' * 42,
              payload: settled
                  ? {...TimelinePreviewFixtures.execFields, 'result': resultRef}
                  : const {'command': 'demo-verify --verbose'},
            ),
          ),
        ],
      ),
    ),
  );
}

Widget _resourceToolPreview(ChatItemPresentation item) => _timelinePreviewHost(
  TimelineResourceScope(
    reader: TimelinePreviewFixtures.resourceReader(item, () => true),
    child: SingleChildScrollView(
      child: TimelineActivityTileTheme(
        child: TimelineToolItemView(
          item: (item.toolCard as DecodedToolCard).value,
          initiallyExpanded: true,
        ),
      ),
    ),
  ),
);

@Preview(name: '工具 / 网页搜索', group: 'Timeline · 历史组件', size: Size(720, 320))
Widget timelineWebSearchPreview() => _timelinePreviewHost(
  TimelineActivityTileTheme(
    child: TimelineToolItemView(
      item:
          (TimelinePreviewFixtures.webSearch.toolCard as DecodedToolCard).value,
    ),
  ),
);

@Preview(name: '等待 / 折叠过程', group: 'Timeline · 历史组件', size: Size(720, 360))
Widget timelineWaitToolPreview() => _timelinePreviewHost(
  TimelineActivityTileTheme(
    child: TimelineToolItemView(
      item: (TimelinePreviewFixtures.waiting.toolCard as DecodedToolCard).value,
    ),
  ),
);

@Preview(name: '等待 / 来源与规则', group: 'Timeline · 历史组件', size: Size(720, 360))
Widget timelineWaitDetailsPreview() => _timelinePreviewHost(
  TimelineWaitDetails(
    identity: 'preview-wait-details',
    presentation: (TimelinePreviewFixtures.waiting.toolCard as DecodedToolCard)
        .value
        .wait!,
  ),
);

@Preview(
  name: 'Children / 独立列表呈现',
  group: 'Timeline · 资源纯视图',
  size: Size(760, 400),
)
Widget timelineChildrenPreview() => _timelinePreviewHost(
  const SingleChildScrollView(child: _TimelineChildrenPreview()),
);

// Only the borrowed UI controller needs a local lifetime. No domain owner,
// provider, paging simulation or expansion mirror is constructed here.
class _TimelineChildrenPreview extends StatefulWidget {
  const _TimelineChildrenPreview();

  @override
  State<_TimelineChildrenPreview> createState() =>
      _TimelineChildrenPreviewState();
}

class _TimelineChildrenPreviewState extends State<_TimelineChildrenPreview> {
  late final controller = InMemoryChatController(
    messages: TimelinePreviewFixtures.messages(),
  );

  @override
  void dispose() {
    controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => TimelineChildrenView(
    controller: controller,
    generation: 1,
    isDisplayActive: () => true,
  );
}

@Preview(name: '降级 / 未知展示契约', group: 'Timeline · 历史组件', size: Size(720, 220))
Widget timelineFallbackPreview() =>
    _timelinePreviewHost(_chatItem(TimelinePreviewFixtures.fallback));

@Preview(
  name: 'ChatGPT / 订阅资格与用量限制',
  group: 'Timeline · 历史组件',
  size: Size(740, 460),
)
Widget chatGptSubscriptionFailuresPreview() => _timelinePreviewHost(
  ListView(
    children: [
      for (final (kind, code, status) in const [
        ('authorization', 'subscription_sharing_user_not_eligible', 403),
        ('quota', 'subscription_sharing_usage_limit_exceeded', 429),
      ])
        Padding(
          padding: const EdgeInsets.only(bottom: 16),
          child: TimelineErrorCard.failure(
            itemId: code,
            summary: parseTimelineOutcome({
              'kind': 'failed',
              'data': {
                'failure': {
                  'category': 'provider',
                  'providerKind': kind,
                  'code': code,
                  'httpStatus': status,
                  'message': 'ChatGPT plan request declined.',
                  'retry': {'kind': 'permanent'},
                },
              },
            }),
          ),
        ),
    ],
  ),
);

@Preview(
  name: '错误与结果 / 直接展示错误信息',
  group: 'Timeline · 历史组件',
  size: Size(860, 860),
)
Widget timelineErrorShowcasePreview() => _timelinePreviewHost(
  SelectionArea(
    child: SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Align(
            alignment: AlignmentDirectional.centerEnd,
            child: ConstrainedBox(
              constraints: const BoxConstraints(
                maxWidth: StudioLayout.conversationPromptWidth,
              ),
              child: ChatItemView(
                item: TimelinePreviewFixtures.user,
                promptBubble: true,
                bodyBuilder: _previewMarkdown,
              ),
            ),
          ),
          const SizedBox(height: 16),
          _chatItem(TimelinePreviewFixtures.failedTurnOverloaded),
          const SizedBox(height: 16),
          TimelineErrorCard.failure(
            itemId: 'preview-turn-failed-503-expanded',
            summary: parseTimelineOutcome(
              TimelinePreviewFixtures.failedTurnRetryable503.data['outcome'],
            ),
            initiallyDetailsExpanded: true,
          ),
          const SizedBox(height: 16),
          _chatItem(TimelinePreviewFixtures.budgetLimitedTurn),
          const SizedBox(height: 12),
          _chatItem(TimelinePreviewFixtures.cancelledTurn),
        ],
      ),
    ),
  ),
);

@Preview(name: '错误与结果 / 窄窗 150%', group: 'Timeline · 响应式', size: Size(390, 780))
Widget timelineErrorNarrowPreview() => _timelinePreviewHost(
  SelectionArea(
    child: SingleChildScrollView(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _chatItem(TimelinePreviewFixtures.failedTurnOverloaded),
          const SizedBox(height: 12),
          TimelineErrorCard.failure(
            itemId: 'preview-turn-failed-503-narrow',
            summary: parseTimelineOutcome(
              TimelinePreviewFixtures.failedTurnRetryable503.data['outcome'],
            ),
            initiallyDetailsExpanded: true,
          ),
          const SizedBox(height: 12),
          _chatItem(TimelinePreviewFixtures.budgetLimitedTurn),
        ],
      ),
    ),
  ),
  maxWidth: 360,
  textScale: 1.5,
);

@Preview(name: '窄窗 / 150% 字体缩放', group: 'Timeline · 响应式', size: Size(340, 720))
Widget timelineNarrowScaledPreview() => _timelinePreviewHost(
  SingleChildScrollView(
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _chatItem(TimelinePreviewFixtures.assistant),
        _chatItem(TimelinePreviewFixtures.tool),
        _chatItem(TimelinePreviewFixtures.questionReceipt),
      ],
    ),
  ),
  maxWidth: 300,
  textScale: 1.5,
);

@Preview(
  name: '组合 TimelineView / 合成历史',
  group: 'Timeline · 组合视图',
  size: Size(1120, 820),
)
Widget timelineCombinedPreview() =>
    _timelinePreviewHost(const _TimelineCombinedPreview());

@Preview(
  name: '子智能体 / 上级委派与补充消息',
  group: 'Timeline · 组合视图',
  size: Size(900, 620),
)
@Preview(
  name: '子智能体 / 上级消息 · 窄窗口',
  group: 'Timeline · 组合视图',
  size: Size(390, 720),
)
Widget timelineParentAgentPreview() => _timelinePreviewHost(
  const _TimelineCombinedPreview(
    messages: TimelinePreviewFixtures.parentAgentMessages,
  ),
);

@Preview(name: '间距 / 正文与工作组', group: 'Timeline · 组合视图', size: Size(1040, 680))
Widget timelineSpacingPreview() => _timelinePreviewHost(
  const _TimelineCombinedPreview(
    messages: TimelinePreviewFixtures.spacingMessages,
  ),
);

@Preview(name: '间距 / 窄窗大字', group: 'Timeline · 组合视图', size: Size(390, 1040))
Widget timelineSpacingNarrowPreview() => _timelinePreviewHost(
  const _TimelineCombinedPreview(
    messages: TimelinePreviewFixtures.spacingMessages,
  ),
  textScale: 1.6,
);

@Preview(name: '正文 / 复制操作', group: 'Timeline · 组合视图', size: Size(820, 420))
@Preview(
  name: '正文 / 复制操作 · 窄窗口',
  group: 'Timeline · 组合视图',
  size: Size(390, 580),
)
Widget timelineTextCopyPreview() => _timelinePreviewHost(
  const _TimelineCombinedPreview(
    messages: TimelinePreviewFixtures.copyActionMessages,
  ),
);

@Preview(
  name: '回到最新 / 主时间线与实时正文',
  group: 'Timeline · 组合视图',
  size: Size(960, 720),
)
Widget timelineFollowLatestPreview() =>
    _timelinePreviewHost(const _FollowLatestPreview());

@Preview(name: '文件交付 / 主时间线与实时状态', group: 'Timeline · 文件', size: Size(820, 480))
Widget timelineFileHandoffPreview() =>
    _timelinePreviewHost(const _FileHandoffPreview());

class _FileHandoffPreview extends StatefulWidget {
  const _FileHandoffPreview();

  @override
  State<_FileHandoffPreview> createState() => _FileHandoffPreviewState();
}

class _FileHandoffPreviewState extends State<_FileHandoffPreview> {
  static const _thread = 'file-handoff-preview';
  final _images = TimelineImageResources(threadId: _thread);
  final _controls = _PreviewTimelineControls(
    messages: [
      timelineFeedMessage(
        TimelineUserMessage(
          id: 'msg:1',
          seq: 1,
          channel: 'user',
          text: '请展示核对后的清单、验收记录和预览图。',
          attachments: const [],
        ),
      ),
    ],
  );
  bool _delivered = false;

  Future<void> _showFiles() async {
    setState(() => _delivered = true);
    final image = TimelinePreviewFixtures.imageAttachment;
    final row = TimelinePreviewFixtures.item(
      'msg:3',
      'tool',
      {
        'invocation': {
          'toolCallId': 'show-files',
          'name': 'show_files',
          'presentationContract': 'builtin.show_files@1',
        },
        'state': {'kind': 'succeeded'},
      },
      fields: {
        'caption': '核对结果',
        'files': [
          for (final (id, name, type, length, modality) in [
            ('notes', '验收记录.md', 'text/markdown', 2048, 'file'),
            ('summary', '出库核对清单.csv', 'text/csv', 4096, 'file'),
            (image.id, '清单预览.png', 'image/png', image.byteSize!, 'image'),
          ])
            {
              'status': 'ready',
              'filename': name,
              'modality': modality,
              'resource': {
                'resourceId': id,
                'bytes': length,
                'mediaType': type,
              },
              'origin': {'kind': 'archive'},
            },
        ],
      },
    );
    await _controls.controller.insertAllMessages([
      timelineFeedMessage(
        TimelineStandaloneTool(
          id: row.id,
          seq: 3,
          callId: 'show-files',
          toolName: 'show_files',
          presentationContract: 'builtin.show_files@1',
          state: 'succeeded',
          summary: '展示文件',
          payloadJson: row.raw!,
        ),
      ),
      timelineFeedMessage(
        const TimelineAssistantText(
          id: 'msg:4',
          seq: 4,
          text: '清单已核对。验收记录列出了两项待复查的批号。',
          channel: 'final',
          isFinalTurnDelivery: true,
          outcome: 'completed',
        ),
      ),
    ], animated: false);
  }

  @override
  void dispose() {
    _controls.dispose();
    _images.release();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => Column(
    children: [
      Expanded(
        child: TimelineView(
          threadId: _thread,
          view: const TimelineSessionViewState(
            threadId: _thread,
            generation: 1,
            mode: TimelineDisplayMode.live,
            connection: TimelineConnectionPhase.ready,
          ),
          controls: _controls,
          onLoadOlder: () async {},
          onRetryOlder: () async {},
          onReturnLive: () async => true,
          onEnterHistory: () {},
          onRetryConnection: () {},
          onLink: (_) {},
          isSafeLink: (_) => false,
          remoteImageBuilder: (_, _) => const SizedBox.shrink(),
          attachmentBuilder: _attachments,
        ),
      ),
      if (!_delivered) ...[
        LiveStatusSurfaceView(
          state: LiveStatusWorkingState(threadId: _thread, items: const []),
        ),
        TextButton(onPressed: _showFiles, child: const Text('提交文件结果')),
      ],
    ],
  );

  Widget _attachments(ChatItemPresentation item) =>
      TimelineAttachmentsConnector(
        item: item,
        resources: _images,
        readAttachment: (_) async => TimelinePreviewFixtures.imageBytes,
        isActive: () => mounted,
      );
}

class _FollowLatestPreview extends StatefulWidget {
  const _FollowLatestPreview();

  @override
  State<_FollowLatestPreview> createState() => _FollowLatestPreviewState();
}

class _FollowLatestPreviewState extends State<_FollowLatestPreview> {
  static const _thread = 'follow-latest-preview';
  static const _reports = [
    ('数据源', '加载两份区域出库清单，字段和编码均可读取。'),
    ('必填项', '商品编号、数量和目的地字段通过校验。'),
    ('异常记录', '发现两条缺少批号的记录，已移入待核实列表。'),
    ('库存核对', '确认预留库存，等待复核重复单号。'),
    ('重复单据', '已定位来源相同的单据，保留较早确认的版本。'),
    ('数量复核', '清单小计与分仓汇总一致。'),
    ('装运安排', '已核对计划发车时间，补录两条备注。'),
    ('导出预检', '文件名和输出目录已准备，正在核对最后一批。'),
    ('当前结果', '通过 48 条，待核实 2 条。'),
  ];
  static const _response =
      '正在检查最后一批出库数据。\n\n'
      '华东仓的清单已完成交叉核对，目的地与发货计划一致。\n\n'
      '华南仓有两条记录需要补批号。已标记这两条，其他记录可以继续处理。\n\n'
      '抽查了重复单据的来源，保留较早确认的版本。\n\n'
      '当前进度：准备汇总本次检查的异常记录。';
  final _controls = _PreviewTimelineControls(
    messages: [
      for (final (index, (title, text)) in _reports.indexed)
        _report(index, title, text),
    ],
  );
  var _mode = TimelineDisplayMode.live;
  var _output = 0;
  final _pending = <Message>[];

  static Message _report(int index, String title, String text) {
    final value = TimelinePreviewFixtures.item(
      'follow-report-$index',
      'text',
      const {'channel': 'final'},
      sealedAt: 1735689600 + index * 60,
      bodies: [
        TimelinePreviewFixtures.body('part.text.0', '**$title**\n\n$text'),
      ],
    );
    return Message.custom(
      id: value.id,
      authorId: value.authorId,
      createdAt: value.createdAt,
      metadata: {chatItemPresentationKey: value},
    );
  }

  Future<void> _append() async {
    setState(() => _output++);
    final report = _report(
      _reports.length + _output,
      '最新校验结果',
      '第 $_output 批补充结果已写入，异常记录已汇总。',
    );
    if (_mode == TimelineDisplayMode.history) {
      setState(() => _pending.add(report));
    } else {
      await _controls.controller.insertMessage(report, animated: false);
    }
  }

  Future<bool> _resume() async {
    if (_pending.isNotEmpty) {
      final messages = List<Message>.of(_pending);
      await _controls.controller.insertAllMessages(messages, animated: false);
      if (!mounted) return false;
      _pending.removeRange(0, messages.length);
    }
    if (!mounted) return false;
    setState(() => _mode = TimelineDisplayMode.live);
    return true;
  }

  @override
  void dispose() {
    _controls.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => LatestScrollScope(
    child: Column(
      children: [
        Align(
          alignment: AlignmentDirectional.centerEnd,
          child: TextButton(onPressed: _append, child: const Text('追加模拟输出')),
        ),
        Expanded(
          child: TimelineView(
            threadId: _thread,
            view: TimelineSessionViewState(
              threadId: _thread,
              generation: 1,
              mode: _mode,
              connection: TimelineConnectionPhase.ready,
              hasNewOutput: _pending.isNotEmpty,
            ),
            controls: _controls,
            onLoadOlder: () async {},
            onRetryOlder: () async {},
            onReturnLive: _resume,
            onEnterHistory: () =>
                setState(() => _mode = TimelineDisplayMode.history),
            onRetryConnection: () {},
            onLink: (_) {},
            isSafeLink: (_) => false,
            remoteImageBuilder: (_, _) => const SizedBox.shrink(),
          ),
        ),
        const ReturnToLatestButton(),
        SizedBox(
          height: 192,
          child: ConversationActivityBar(
            children: [
              Flexible(
                child: ConversationResponseView(
                  child: StudioMarkdown(
                    id: 'follow-live-output',
                    text:
                        '$_response${[for (var i = 1; i <= _output; i++) '\n\n已接收第 $i 批补充结果。'].join()}',
                    imageBuilder: (_, _) => const SizedBox.shrink(),
                  ),
                ),
              ),
            ],
          ),
        ),
      ],
    ),
  );
}

class _TimelineCombinedPreview extends StatefulWidget {
  const _TimelineCombinedPreview({this.messages});
  final List<Message> Function()? messages;

  @override
  State<_TimelineCombinedPreview> createState() =>
      _TimelineCombinedPreviewState();
}

class _TimelineCombinedPreviewState extends State<_TimelineCombinedPreview> {
  late final _PreviewTimelineControls controls = _PreviewTimelineControls(
    messages: widget.messages?.call(),
  );

  @override
  void dispose() {
    controls.dispose();
    members.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => TimelineResourceScope(
    reader: TimelinePreviewFixtures.resourceReader(controls, () => mounted),
    child: TimelineView(
      threadId: 'preview-thread',
      view: const TimelineSessionViewState(
        threadId: 'preview-thread',
        generation: 1,
        mode: TimelineDisplayMode.live,
        connection: TimelineConnectionPhase.ready,
      ),
      controls: controls,
      onLoadOlder: () async {},
      onRetryOlder: () async {},
      onReturnLive: () async => true,
      onEnterHistory: () {},
      onRetryConnection: () {},
      onLink: (_) {},
      isSafeLink: (url) => Uri.tryParse(url)?.scheme == 'https',
      remoteImageBuilder: (_, _) => const Text('外部图片需要显式加载'),
      groupMembersBuilder: (_) => TimelineChildrenView(
        controller: members,
        generation: 1,
        isDisplayActive: () => true,
      ),
      attachmentBuilder: (item) =>
          _previewAttachments(item.id, item.attachments),
    ),
  );

  late final members = InMemoryChatController(
    messages: TimelinePreviewFixtures.commandMessages(),
  );
}

final class _PreviewTimelineControls implements TimelineUiControllers {
  _PreviewTimelineControls({List<Message>? messages})
    : controller = InMemoryChatController(
        messages: messages ?? TimelinePreviewFixtures.messages(),
      );

  @override
  final Key chatKey = const ValueKey('timeline-preview-chat');

  @override
  final InMemoryChatController controller;

  @override
  final ScrollController scrollController = ScrollController();

  @override
  bool get isRetired => false;

  @override
  void bind() {}

  @override
  Future<void> unbind() async {}

  void dispose() {
    for (final message in controller.messages) {
      chatItemPresentationOf(message)?.displayUnit?.expansion.dispose();
    }
    controller.dispose();
    scrollController.dispose();
  }
}
