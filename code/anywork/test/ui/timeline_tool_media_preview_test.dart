import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_patch_diff_view.dart';
import 'package:anywork_previews/src/features/conversation/timeline/previews/tool_detail_previews.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('apply_patch 预览将结构化 files 呈现为补丁文件而非文件回执', (tester) async {
    await tester.pumpWidget(applyPatchToolDetailPreview());
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.text('docs/verification-log.md'), findsWidgets);
    expect(find.text('docs/verification-notes.md'), findsOneWidget);
    final stats = tester.widgetList<TimelineDiffStatBadge>(
      find.byType(TimelineDiffStatBadge),
    );
    expect(stats.map((badge) => (badge.additions, badge.deletions)), [
      (2, 1),
      (2, 0),
    ]);
    expect(find.byType(TimelineAttachmentsView), findsNothing);
  });

  testWidgets('show_files 预览渲染文件回执中的图片、文件名和说明', (tester) async {
    await tester.pumpWidget(showFilesToolDetailPreview());
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    final receipt = find.byType(TimelineAttachmentsView);
    expect(receipt, findsOneWidget);
    for (final content in [
      find.byType(Image),
      find.text('synthetic-landscape-320x180.png'),
      find.text('搜索结果摘要附件'),
    ]) {
      expect(find.descendant(of: receipt, matching: content), findsWidgets);
    }
  });

  testWidgets('view_image 单图标题显示张数，展开显示缩略图', (tester) async {
    await tester.pumpWidget(viewImageToolDetailPreview());
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    expect(find.byType(Image), findsOneWidget);
    expect(find.text('已读取 1 张图片'), findsOneWidget);
    expect(find.textContaining('chart.png'), findsNothing);
    expect(
      find.textContaining('/workspace/sample-project/assets/'),
      findsNothing,
    );
    expect(
      find.textContaining('synthetic-landscape-320x180.png'),
      findsNothing,
    );
    expect(find.textContaining('工具返回的合成图片附件'), findsNothing);
  });
}
