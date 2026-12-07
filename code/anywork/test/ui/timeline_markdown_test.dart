// Pure Markdown regressions retained from the retired timeline/group suite.
import 'dart:ui' as ui;

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:gpt_markdown/gpt_markdown.dart';

Widget host(Widget child) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);
void main() {
  testWidgets(
    'truncated source cannot copy until the exact full text is opened',
    (tester) async {
      final original = '${'  return true\n' * 16}-- tail  \n';
      String? copied;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      await tester.pumpWidget(
        host(
          SingleChildScrollView(
            child: StudioMarkdownCodeBlock(
              code: original,
              language: 'lua',
              limitPreview: true,
            ),
          ),
        ),
      );
      final preview = tester.widget<CodeField>(find.byType(CodeField));
      expect(preview.codes, isNot(contains('-- tail')));
      expect(preview.style.showCopyButton, isFalse);
      expect(preview.scalesItsOwnText, isTrue);
      await tester.tap(find.textContaining('…'));
      await tester.pumpAndSettle();
      final dialog = find.byType(AlertDialog);
      final fullField = find.descendant(
        of: dialog,
        matching: find.byType(CodeField),
      );
      expect(tester.widget<CodeField>(fullField).codes, original);
      await tester.tap(
        find.descendant(of: dialog, matching: find.byTooltip('复制代码')),
      );
      await tester.pumpAndSettle();
      expect(copied, original);
      await tester.pump(const Duration(seconds: 2));
    },
  );

  testWidgets(
    'literal native code blocks retain fences, links, math and exact copied LF',
    (tester) async {
      String? copied;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      for (final code in [
        'local value = 42',
        'local value = 42\n',
        'local value = 42\n\n',
        '```\n````\n[link](https://example.test)\n![image](https://example.test/img.png)\n'
            r'$x^2$ \frac{a}{b}'
            '\n',
        '',
      ]) {
        await tester.pumpWidget(
          host(
            SelectionArea(
              child: StudioMarkdownScope(
                policy: StudioMarkdownPolicy(
                  isSafeLink: (_) => true,
                  onLink: (_, _) => fail('literal code cannot open links'),
                  imageBuilder: (_, _) =>
                      throw StateError('literal code cannot load images'),
                ),
                child: StudioMarkdownCodeBlock(code: code, language: 'lua'),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        final field = tester.widget<CodeField>(find.byType(CodeField));
        expect(field.codes, code);
        expect(field.name, 'lua');
        expect(field.highlightCode, isTrue);
        if (code.startsWith('local value')) {
          final rich = tester.widget<RichText>(
            find.descendant(
              of: find.descendant(
                of: find.byType(CodeField),
                matching: find.byType(SingleChildScrollView),
              ),
              matching: find.byType(RichText),
            ),
          );
          final colors = <Color>{};
          void collect(InlineSpan span) {
            if (span is TextSpan) {
              if ((span.text ?? '').trim().isNotEmpty &&
                  span.style?.color != null) {
                colors.add(span.style!.color!);
              }
              for (final child in span.children ?? const <InlineSpan>[]) {
                collect(child);
              }
            }
          }

          collect(rich.text);
          expect(
            colors.length,
            greaterThan(1),
            reason: 'Lua keyword and number receive native syntax colors',
          );
        }
        expect(find.text('Code'), findsNothing);
        await tester.tap(find.byTooltip('复制代码'));
        await tester.pump();
        expect(copied, code);
        await tester.pump(const Duration(seconds: 3));
        expect(tester.takeException(), isNull);
      }
    },
  );

  testWidgets('code block palette follows an inherited dark theme', (
    tester,
  ) async {
    final base = pureStudioTheme();
    final scheme = ColorScheme.fromSeed(
      seedColor: Colors.blue,
      brightness: Brightness.dark,
    );
    await tester.pumpWidget(
      MaterialApp(
        theme: base.copyWith(brightness: Brightness.dark, colorScheme: scheme),
        home: const Scaffold(
          body: StudioMarkdownCodeBlock(code: '{"ok":true}', language: 'json'),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final field = tester.widget<CodeField>(find.byType(CodeField));
    expect(field.style.backgroundColor, scheme.surfaceContainerLow);
    expect(field.style.textColor, scheme.onSurface);
    expect(field.style.borderColor, scheme.outlineVariant);
  });

  testWidgets('热更新字面标记经 Markdown 行内代码保留完整四字形', (tester) async {
    var source = '热更新正文：';
    final markers = <String>[];
    for (var index = 0; index <= 20; index++) {
      if (index > 0) {
        final number = index.toString().padLeft(2, '0');
        source += ' `[$number]`';
        markers.add('[$number]');
      }
      await tester.pumpWidget(
        host(
          StudioMarkdown(
            id: 'hot-update-literal-markers',
            text: source,
            onLink: (_) => fail('字面标记不是链接'),
            isSafeLink: (_) => false,
            imageBuilder: (_, _) => throw StateError('没有图片'),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final paragraphs = find.descendant(
        of: find.byType(StudioMarkdown),
        matching: find.byWidgetPredicate((widget) => widget is RichText),
      );
      final texts = tester
          .widgetList<RichText>(paragraphs)
          .map((widget) => widget.text.toPlainText())
          .toList();
      expect(texts.any((text) => text.contains('热更新正文：')), isTrue);
      for (final marker in markers) {
        expect(
          texts.where((text) => text.contains(marker)),
          hasLength(1),
          reason: '正文必须绘制完整字面标记，而不是来源标签的占位符或编号',
        );
      }
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('Timeline Markdown 邮箱与不安全链接均无手势且保留源文', (tester) async {
    const source = 'user@example.test\n\n[危险链接](javascript:alert(1))';
    var launched = false;
    await tester.pumpWidget(
      host(
        SingleChildScrollView(
          child: StudioMarkdown(
            id: 'unsafe-links',
            text: source,
            onLink: (_) => launched = true,
            isSafeLink: (_) => false,
            imageBuilder: (_, _) => throw StateError('没有图片'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byType(GptMarkdown), findsOneWidget);
    expect(
      tester.widget<StudioMarkdown>(find.byType(StudioMarkdown)).text,
      source,
    );
    bool interactive(InlineSpan span) =>
        span is TextSpan &&
        (span.recognizer != null || (span.children?.any(interactive) ?? false));
    for (final rich in tester.widgetList<RichText>(
      find.descendant(
        of: find.byType(StudioMarkdown),
        matching: find.byType(RichText),
      ),
    )) {
      expect(interactive(rich.text), isFalse);
    }
    expect(find.text('user@example.test', findRichText: true), findsOneWidget);
    expect(find.text('危险链接', findRichText: true), findsOneWidget);
    await tester.tap(find.text('危险链接', findRichText: true));
    await tester.pumpAndSettle();
    expect(launched, isFalse);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Timeline Markdown HTML 链接无危险手势且图片经过受控入口', (tester) async {
    const source =
        '<b>HTML 正文</b>\n\n'
        '<a href="javascript:alert(1)">危险 HTML 链接</a>\n\n'
        '<script>隐藏脚本</script>\n\n'
        '<img src="https://fixture.invalid/html.png" alt="HTML 图片">\n\n'
        '![Markdown 图片](https://fixture.invalid/markdown.png)';
    final images = <String>{};
    await tester.pumpWidget(
      host(
        SingleChildScrollView(
          child: StudioMarkdown(
            id: 'html-safety',
            text: source,
            onLink: (_) => fail('危险 HTML 链接不应触发动作'),
            isSafeLink: (_) => false,
            imageBuilder: (_, url) {
              images.add(url);
              return SizedBox(key: ValueKey(url), width: 20, height: 20);
            },
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('HTML 正文', findRichText: true), findsOneWidget);
    expect(find.text('危险 HTML 链接', findRichText: true), findsOneWidget);
    expect(find.textContaining('隐藏脚本', findRichText: true), findsNothing);
    bool interactive(InlineSpan span) =>
        span is TextSpan &&
        (span.recognizer != null || (span.children?.any(interactive) ?? false));
    for (final rich in tester.widgetList<RichText>(
      find.descendant(
        of: find.byType(StudioMarkdown),
        matching: find.byType(RichText),
      ),
    )) {
      expect(interactive(rich.text), isFalse);
    }
    expect(images, {
      'https://fixture.invalid/html.png',
      'https://fixture.invalid/markdown.png',
    });
    for (final url in images) {
      expect(find.byKey(ValueKey(url)), findsOneWidget);
    }
    expect(tester.widget<GptMarkdown>(find.byType(GptMarkdown)).data, source);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Timeline Markdown 引用标签仅安全目标具有点击手势', (tester) async {
    const source =
        '安全引用 [1]，危险引用 [2]，无目标引用 [3]。\n\n'
        '[1]: https://fixture.invalid/source\n'
        '[2]: javascript:alert';
    final launched = <String>[];
    await tester.pumpWidget(
      host(
        StudioMarkdown(
          id: 'source-tag-safety',
          text: source,
          onLink: launched.add,
          isSafeLink: (url) => url == 'https://fixture.invalid/source',
          imageBuilder: (_, _) => throw StateError('没有图片'),
        ),
      ),
    );
    await tester.pumpAndSettle();

    for (final id in ['1', '2', '3']) {
      expect(find.text(id), findsOneWidget);
      final gestures = tester.widgetList<GestureDetector>(
        find.ancestor(
          of: find.text(id),
          matching: find.byType(GestureDetector),
        ),
      );
      expect(
        gestures.where((gesture) => gesture.onTap != null),
        hasLength(id == '1' ? 1 : 0),
        reason: '危险或无目标引用必须没有点击手势',
      );
    }
    await tester.tap(find.text('1'));
    await tester.pumpAndSettle();
    expect(launched, ['https://fixture.invalid/source']);
    expect(tester.widget<GptMarkdown>(find.byType(GptMarkdown)).data, source);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Timeline Markdown 标题遵循所在主题层级且完整可读', (tester) async {
    late TextTheme textTheme;
    await tester.pumpWidget(
      host(
        Builder(
          builder: (context) {
            textTheme = Theme.of(context).textTheme;
            return SingleChildScrollView(
              child: StudioMarkdown(
                id: 'headings',
                text: '# 一级标题\n\n## 二级标题\n\n### 三级标题\n\n普通正文',
                onLink: (_) => fail('没有链接'),
                isSafeLink: (_) => false,
                imageBuilder: (_, _) => throw StateError('没有图片'),
              ),
            );
          },
        ),
      ),
    );
    await tester.pumpAndSettle();

    for (final (label, size) in [
      ('一级标题', textTheme.headlineLarge!.fontSize!),
      ('二级标题', textTheme.headlineMedium!.fontSize!),
      ('三级标题', textTheme.headlineSmall!.fontSize!),
    ]) {
      final heading = tester.renderObject<RenderParagraph>(
        find.byWidgetPredicate(
          (widget) =>
              widget is RichText && widget.text.toPlainText().startsWith(label),
        ),
      );
      final span = heading.text.getSpanForPosition(
        const TextPosition(offset: 0),
      )!;
      expect(span.style?.fontSize, size, reason: '$label 必须使用所在主题的标题字号');
      expect(heading.size.height, greaterThan(textTheme.bodyMedium!.fontSize!));
      expect(heading.didExceedMaxLines, isFalse);
    }
  });

  for (final markdown in ['---', '前段\n\n---\n\n后段']) {
    testWidgets('Timeline Markdown 正确保留分隔线语法源文：$markdown', (tester) async {
      await tester.pumpWidget(
        host(
          SingleChildScrollView(
            child: StudioMarkdown(
              id: 'rule',
              text: markdown,
              onLink: (_) => fail('没有链接'),
              isSafeLink: (_) => false,
              imageBuilder: (_, _) => throw StateError('没有图片'),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.byType(GptMarkdown), findsOneWidget);
      expect(
        tester.getSize(find.byType(StudioMarkdown)).height,
        greaterThan(0),
      );
      expect(find.text('---', findRichText: true), findsNothing);
      expect(
        tester.widget<StudioMarkdown>(find.byType(StudioMarkdown)).text,
        markdown,
      );
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('共享 StudioMarkdown 正文增长解析列表并随窄宽窗口重排', (tester) async {
    final plain = List.filled(6, '流式文本需要按阅读列宽度自动换行').join(' ');
    const markdown = '**追加后的强调正文**\n\n- 新增的列表项\n';
    late StateSetter updateBody;
    String body = plain;

    Widget surface(double width) => host(
      Center(
        child: SizedBox(
          width: width,
          child: SingleChildScrollView(
            child: DefaultTextStyle.merge(
              softWrap: false,
              child: StatefulBuilder(
                builder: (context, setState) {
                  updateBody = setState;
                  return StudioMarkdown(
                    id: 'shared-body',
                    text: body,
                    onLink: (_) => fail('没有链接'),
                    isSafeLink: (_) => false,
                    imageBuilder: (_, _) => throw StateError('没有图片'),
                  );
                },
              ),
            ),
          ),
        ),
      ),
    );

    await tester.pumpWidget(surface(320));
    await tester.pumpAndSettle();
    RenderParagraph paragraph() => tester.renderObject<RenderParagraph>(
      find.byWidgetPredicate(
        (widget) => widget is RichText && widget.text.toPlainText() == plain,
      ),
    );
    int lines() => paragraph()
        .getBoxesForSelection(
          TextSelection(baseOffset: 0, extentOffset: plain.length),
        )
        .map((box) => box.top)
        .toSet()
        .length;
    final narrowPlainLines = lines();
    expect(narrowPlainLines, greaterThan(1), reason: '纯文本正文必须实际折行');
    expect(paragraph().didExceedMaxLines, isFalse);

    updateBody(() => body = markdown);
    await tester.pumpAndSettle();
    expect(tester.widget<GptMarkdown>(find.byType(GptMarkdown)).data, markdown);
    expect(find.text('新增的列表项', findRichText: true), findsOneWidget);
    final appendedText = '这是尚在增长中的正文内容'.padRight(160, '续');
    updateBody(() => body = '$markdown\n\n$appendedText');
    await tester.pumpAndSettle();
    expect(tester.widget<GptMarkdown>(find.byType(GptMarkdown)).data, body);
    final narrowParagraph = tester.renderObject<RenderParagraph>(
      find.byWidgetPredicate(
        (widget) =>
            widget is RichText &&
            widget.text.toPlainText().contains(appendedText),
      ),
    );
    final narrowParagraphText = narrowParagraph.text.toPlainText();
    final narrowLines = narrowParagraph
        .getBoxesForSelection(
          TextSelection(
            baseOffset: 0,
            extentOffset: narrowParagraphText.length,
          ),
        )
        .map((box) => box.top)
        .toSet()
        .length;
    expect(narrowLines, greaterThan(1), reason: '窄宽时同一正文段落实际换行');

    await tester.pumpWidget(surface(640));
    await tester.pumpAndSettle();
    final wideParagraph = tester.renderObject<RenderParagraph>(
      find.byWidgetPredicate(
        (widget) =>
            widget is RichText &&
            widget.text.toPlainText().contains(appendedText),
      ),
    );
    final wideParagraphText = wideParagraph.text.toPlainText();
    final wideLines = wideParagraph
        .getBoxesForSelection(
          TextSelection(baseOffset: 0, extentOffset: wideParagraphText.length),
        )
        .map((box) => box.top)
        .toSet()
        .length;
    expect(wideLines, lessThan(narrowLines), reason: '同一最终正文段落加宽后实际减少折行');
    expect(
      tester.widget<StudioMarkdown>(find.byType(StudioMarkdown)).text,
      body,
      reason: '软换行不改写正文源文',
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('Timeline Markdown 长链接、行内代码、表格在窄列折行，代码块横向滚动且保留原文', (
    tester,
  ) async {
    final token = 'LongUnbrokenValue' * 10;
    final code = '  final value = "$token";\n  print(value);';
    final markdown =
        '# 标题\n\n'
        '**强调文字**\n\n'
        '[$token](https://fixture.invalid/readme)\n\n'
        '`$token`\n\n'
        '```dart\n$code\n```\n\n'
        '| 第一列 | 第二列 |\n'
        '| --- | --- |\n'
        '| `$token` | [$token](https://fixture.invalid/readme) |\n';

    Widget surface(double width, String text) => host(
      Center(
        child: SizedBox(
          width: width,
          child: SingleChildScrollView(
            child: DefaultTextStyle.merge(
              softWrap: false,
              child: StudioMarkdown(
                id: 'rich-body',
                text: text,
                onLink: (_) => fail('未点击链接不应启动外部动作'),
                isSafeLink: (_) => true,
                imageBuilder: (_, _) => throw StateError('没有图片'),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpWidget(surface(320, markdown));
    await tester.pumpAndSettle();
    expect(find.text('强调文字', findRichText: true), findsOneWidget);
    expect(find.text('第二列', findRichText: true), findsOneWidget);
    expect(find.byType(StudioCodeBlock), findsNothing);
    expect(find.byType(CodeField), findsOneWidget);
    final codeField = tester.widget<CodeField>(find.byType(CodeField));
    expect(codeField.name, 'dart');
    expect(codeField.codes, code, reason: '代码块保留原始字符、缩进和换行');
    expect(tester.widget<GptMarkdown>(find.byType(GptMarkdown)).data, markdown);

    final narrowHeight = tester.getSize(find.byType(StudioMarkdown)).height;
    final codeRect = tester.getRect(find.byType(CodeField));
    final markdownRect = tester.getRect(find.byType(StudioMarkdown));
    expect(codeRect.left, greaterThanOrEqualTo(markdownRect.left - .5));
    expect(codeRect.right, lessThanOrEqualTo(markdownRect.right + .5));

    final codeScroll = find.descendant(
      of: find.byType(CodeField),
      matching: find.byType(SingleChildScrollView),
    );
    expect(codeScroll, findsOneWidget);
    expect(
      tester.widget<SingleChildScrollView>(codeScroll).scrollDirection,
      Axis.horizontal,
    );
    expect(
      tester
          .state<ScrollableState>(
            find.descendant(of: codeScroll, matching: find.byType(Scrollable)),
          )
          .position
          .maxScrollExtent,
      greaterThan(0),
      reason: '超长代码行应在原生代码块容器内横向滚动，不撑破窄列',
    );

    for (final element
        in find
            .descendant(
              of: find.byType(StudioMarkdown),
              matching: find.byWidgetPredicate((widget) => widget is RichText),
            )
            .evaluate()) {
      final isInsideHorizontalCode = find
          .ancestor(of: find.byWidget(element.widget), matching: codeScroll)
          .evaluate()
          .isNotEmpty;
      if (isInsideHorizontalCode) continue;
      final paragraph = element.renderObject! as RenderParagraph;
      final text = paragraph.text.toPlainText();
      expect(paragraph.didExceedMaxLines, isFalse);
      for (final box in paragraph.getBoxesForSelection(
        TextSelection(baseOffset: 0, extentOffset: text.length),
      )) {
        expect(box.right, lessThanOrEqualTo(paragraph.size.width + .5));
      }
    }
    expect(tester.takeException(), isNull);

    await tester.pumpWidget(surface(640, markdown));
    await tester.pumpAndSettle();
    expect(
      tester.getSize(find.byType(StudioMarkdown)).height,
      lessThan(narrowHeight),
    );

    await tester.pumpWidget(surface(320, token));
    await tester.pumpAndSettle();
    final plain = tester.renderObject<RenderParagraph>(find.byType(RichText));
    expect(
      plain
          .getBoxesForSelection(
            TextSelection(baseOffset: 0, extentOffset: token.length),
          )
          .map((box) => box.top)
          .toSet()
          .length,
      greaterThan(1),
    );
    expect(plain.text.toPlainText(), token);
    expect(tester.takeException(), isNull);
  });

  Future<void> pumpWrappedMarkdown(
    WidgetTester tester, {
    required String text,
    Size size = const Size(240, 640),
    int? maxLines,
    TextOverflow? overflow,
    double textScale = 1,
  }) async {
    await tester.binding.setSurfaceSize(size);
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await tester.pumpWidget(
      MaterialApp(
        theme: pureStudioTheme(locale: const Locale('zh')),
        locale: const Locale('zh'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: MediaQuery(
          data: MediaQueryData(
            size: size,
            textScaler: TextScaler.linear(textScale),
          ),
          child: Scaffold(
            body: SizedBox(
              key: const ValueKey('markdown-parent'),
              width: size.width,
              child: SelectionArea(
                child: StudioMarkdown(
                  id: 'wrap',
                  text: text,
                  onLink: (_) {},
                  isSafeLink: (_) => true,
                  imageBuilder: (_, url) => Text(url),
                  maxLines: maxLines,
                  overflow: overflow,
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
  }

  testWidgets('展开 Markdown 长无空格串按父宽换行，不横向溢出', (tester) async {
    const url =
        'https://example.test/very/long/path/without/spaces/abcdefghijklmnopqrstuvwxyz0123456789';
    await pumpWrappedMarkdown(tester, text: 'See `$url` and $url');
    expect(tester.takeException(), isNull);
    final markdown = tester.getRect(find.byType(StudioMarkdown));
    _expectWithinParent(tester, markdown);
    final paragraphs = _paragraphs(tester);
    expect(
      paragraphs.any((paragraph) => _lineCount(paragraph) > 1),
      isTrue,
      reason: 'the long inline content must actually wrap onto multiple lines',
    );
  });

  testWidgets('代码块在有限宽度下横向滚动，缩放后容器仍不溢出', (tester) async {
    const code =
        'fn very_long_identifier_without_spaces_abcdefghijklmnopqrstuvwxyz()';
    await pumpWrappedMarkdown(
      tester,
      text: '```rust\n$code\n```',
      textScale: 1.4,
      size: const Size(220, 640),
    );
    expect(tester.takeException(), isNull);
    final markdown = tester.getRect(find.byType(StudioMarkdown));
    _expectWithinParent(tester, markdown);
    expect(find.byType(CodeField), findsOneWidget);
    final codeFieldRect = tester.getRect(find.byType(CodeField));
    expect(codeFieldRect.left, greaterThanOrEqualTo(markdown.left - .5));
    expect(codeFieldRect.right, lessThanOrEqualTo(markdown.right + .5));
    final scrollView = find.descendant(
      of: find.byType(CodeField),
      matching: find.byType(SingleChildScrollView),
    );
    expect(scrollView, findsOneWidget);
    expect(
      tester.widget<SingleChildScrollView>(scrollView).scrollDirection,
      Axis.horizontal,
    );
    expect(
      tester
          .state<ScrollableState>(
            find.descendant(of: scrollView, matching: find.byType(Scrollable)),
          )
          .position
          .maxScrollExtent,
      greaterThan(0),
      reason:
          'the long code line scrolls horizontally without overflowing parent',
    );
  });

  testWidgets('代码块支持多语言语法高亮、语言标签与中文一键复制', (tester) async {
    const dartCode = 'void greet(String name) {\n  print("hello \$name");\n}';
    const rustCode = 'fn add(a: i32, b: i32) -> i32 {\n    a + b\n}';
    const jsonCode = '{"enabled": true, "count": 42}';
    const markdown =
        '```dart\n$dartCode\n```\n\n'
        '```rust\n$rustCode\n```\n\n'
        '```json\n$jsonCode\n```';

    String? copied;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );

    await pumpWrappedMarkdown(
      tester,
      text: markdown,
      size: const Size(640, 800),
    );
    expect(find.byType(CodeField), findsNWidgets(3));
    expect(find.text('dart'), findsOneWidget);
    expect(find.text('rust'), findsOneWidget);
    expect(find.text('json'), findsOneWidget);

    Set<Color?> collectColors(InlineSpan span) {
      final colors = <Color?>{};
      void visit(InlineSpan node) {
        if (node is TextSpan) {
          if ((node.text ?? '').trim().isNotEmpty &&
              node.style?.color != null) {
            colors.add(node.style!.color);
          }
          for (final child in node.children ?? const <InlineSpan>[]) {
            visit(child);
          }
        }
      }

      visit(span);
      return colors;
    }

    final codeFields = tester
        .widgetList<CodeField>(find.byType(CodeField))
        .toList();
    expect(codeFields[0].codes, dartCode);
    expect(codeFields[1].codes, rustCode);
    expect(codeFields[2].codes, jsonCode);

    final firstCodeRichText = tester.widget<RichText>(
      find.descendant(
        of: find.descendant(
          of: find.byType(CodeField).first,
          matching: find.byType(SingleChildScrollView),
        ),
        matching: find.bySubtype<RichText>(),
      ),
    );
    expect(firstCodeRichText.text.toPlainText(), dartCode);
    expect(
      collectColors(firstCodeRichText.text).length,
      greaterThanOrEqualTo(3),
      reason: '语法高亮应为不同词法元素应用多种前景色',
    );

    // 验证中文复制按钮提示与点击复制原文
    expect(find.byTooltip('复制代码'), findsNWidgets(3));
    await tester.tap(find.byTooltip('复制代码').first);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 200));
    expect(copied, dartCode);
    expect(find.byTooltip('已复制'), findsOneWidget);

    // 等待 CodeField 2 秒恢复定时器结束，避免挂起定时器检查失败
    await tester.pump(const Duration(seconds: 2));
    await tester.pumpAndSettle();
    expect(find.byTooltip('复制代码'), findsNWidgets(3));
    expect(tester.takeException(), isNull);
  });

  testWidgets('支持美元符号 LaTeX 公式并避免价格文本误判，单美元保持纯文本快路径', (tester) async {
    await pumpWrappedMarkdown(
      tester,
      text:
          r'行内 $E = mc^2$ 公式'
          '\n\n'
          r'$$\sum_{i=1}^n x_i$$',
      size: const Size(640, 640),
    );
    expect(tester.takeException(), isNull);
    expect(find.byType(GptMarkdown), findsOneWidget);
    expect(
      find.byWidgetPredicate(
        (widget) => widget.runtimeType.toString() == 'Math',
      ),
      findsNWidgets(2),
      reason: '行内 \$...\$ 与块级 \$\$...\$\$ 均应渲染为 LaTeX Math 组件',
    );
    expect(
      find.textContaining(r'$E = mc^2$', findRichText: true),
      findsNothing,
    );

    await pumpWrappedMarkdown(
      tester,
      text: r'Total between $5 and $10 today.',
      size: const Size(640, 320),
    );
    expect(tester.takeException(), isNull);
    expect(
      find.byWidgetPredicate(
        (widget) => widget.runtimeType.toString() == 'Math',
      ),
      findsNothing,
      reason: '价格成对美元符不应被误解析为数学公式',
    );
    expect(
      find.textContaining(r'$5 and $10', findRichText: true),
      findsOneWidget,
    );

    await pumpWrappedMarkdown(
      tester,
      text: r'Cost: $100',
      size: const Size(640, 320),
    );
    expect(tester.takeException(), isNull);
    expect(find.byType(StudioPlainText), findsOneWidget);
    expect(find.byType(GptMarkdown), findsNothing);
  });

  testWidgets('StudioMarkdownScope 默认只读与作用域策略继承按预期生效', (tester) async {
    const sample =
        '[安全](https://example.test/ok)\n\n![图](https://example.test/a.png)';
    // 无外层 Scope 时默认只读：不绑定链接手势，图片回退为 URL 文本
    await tester.pumpWidget(
      host(const StudioMarkdown(id: 'no-scope', text: sample)),
    );
    await tester.pumpAndSettle();
    expect(find.text('https://example.test/a.png'), findsOneWidget);
    bool hasGesture(InlineSpan span) =>
        span is TextSpan &&
        (span.recognizer != null || (span.children?.any(hasGesture) ?? false));
    for (final rich in tester.widgetList<RichText>(
      find.descendant(
        of: find.byType(StudioMarkdown),
        matching: find.byType(RichText),
      ),
    )) {
      expect(hasGesture(rich.text), isFalse);
    }

    // 注入 StudioMarkdownScope 后，子组件无需传参即可继承外链打开与自定义图片渲染
    final clicked = <String>[];
    await tester.pumpWidget(
      host(
        StudioMarkdownScope(
          policy: StudioMarkdownPolicy(
            isSafeLink: (url) => url.startsWith('https://'),
            onLink: (_, url) => clicked.add(url),
            imageBuilder: (_, url) => Text('img:$url'),
          ),
          child: const StudioMarkdown(id: 'with-scope', text: sample),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('img:https://example.test/a.png'), findsOneWidget);
    await tester.tap(find.text('安全', findRichText: true));
    await tester.pumpAndSettle();
    expect(clicked, ['https://example.test/ok']);
    expect(tester.takeException(), isNull);
  });

  testWidgets('StudioMarkdownVariant 语义预设保持统一主题并区分布局层级', (tester) async {
    const md = '# 标题\n\n正文内容。';
    await tester.pumpWidget(
      host(
        const SingleChildScrollView(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              StudioMarkdown(
                id: 'v-conv',
                text: md,
                variant: StudioMarkdownVariant.conversation,
              ),
              StudioMarkdown(
                id: 'v-doc',
                text: md,
                variant: StudioMarkdownVariant.document,
              ),
              StudioMarkdown(
                id: 'v-compact',
                text: md,
                variant: StudioMarkdownVariant.compact,
              ),
              StudioMarkdown(
                id: 'v-summary',
                text: '# 标题 正文内容',
                variant: StudioMarkdownVariant.singleLineSummary,
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final convContext = tester.element(
      find.byKey(const ValueKey('gpt-markdown-v-conv')),
    );
    final docContext = tester.element(
      find.byKey(const ValueKey('gpt-markdown-v-doc')),
    );
    final compactContext = tester.element(
      find.byKey(const ValueKey('gpt-markdown-v-compact')),
    );
    final summaryContext = tester.element(
      find.byKey(const ValueKey('gpt-markdown-v-summary')),
    );

    final convTheme = GptMarkdownTheme.of(convContext);
    final docTheme = GptMarkdownTheme.of(docContext);
    final compactTheme = GptMarkdownTheme.of(compactContext);
    final summaryTheme = GptMarkdownTheme.of(summaryContext);

    expect(docTheme.h1?.fontSize, 24);
    expect(docTheme.autoAddDividerLineAfterH1, isFalse);
    expect(docTheme.styleSheet, same(convTheme.styleSheet));

    expect(compactTheme.h1?.fontSize, 16);
    expect(compactTheme.autoAddDividerLineAfterH1, isFalse);
    expect(compactTheme.styleSheet, same(convTheme.styleSheet));

    expect(summaryTheme.autoAddDividerLineAfterH1, isFalse);
    expect(summaryTheme.styleSheet, same(convTheme.styleSheet));
    expect(tester.takeException(), isNull);
  });

  testWidgets('支持 GitHub Alerts 与任务列表原生渲染，单行摘要保持紧凑文本', (tester) async {
    await pumpWrappedMarkdown(
      tester,
      text: '> [!NOTE]\n> 提示内容\n\n- [x] 已完成\n- [ ] 待处理',
      size: const Size(480, 480),
    );
    expect(tester.takeException(), isNull);
    expect(find.textContaining('提示内容', findRichText: true), findsOneWidget);
    expect(find.textContaining('已完成', findRichText: true), findsOneWidget);
    expect(find.textContaining('待处理', findRichText: true), findsOneWidget);

    await pumpWrappedMarkdown(
      tester,
      text: '```dart\nprint(1);\n```',
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      size: const Size(240, 80),
    );
    expect(tester.takeException(), isNull);
    expect(find.byType(CodeField), findsNothing);
    expect(find.text('print(1);'), findsOneWidget);
  });

  testWidgets('摘要路径保持单行省略，不展开全文', (tester) async {
    const text =
        '**summary** that should stay on one line even when it is quite long';
    await pumpWrappedMarkdown(
      tester,
      text: text,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      size: const Size(180, 80),
    );
    expect(tester.takeException(), isNull);
    final markdown = tester.getRect(find.byType(StudioMarkdown));
    _expectWithinParent(tester, markdown);
    final summary = _paragraphs(tester).singleWhere(
      (paragraph) => paragraph.text.toPlainText().contains('summary'),
    );
    expect(summary.maxLines, 1);
    expect(summary.overflow, TextOverflow.ellipsis);
    expect(
      summary.didExceedMaxLines,
      isTrue,
      reason: 'the long summary is truncated, not expanded to its full height',
    );
  });

  testWidgets('外层正文选择包含代码块并保留代码缩进和内部换行', (tester) async {
    const code = 'void example() {\n  print("preserve indentation");\n}';
    String? copied;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await pumpWrappedMarkdown(
      tester,
      text: 'Before the code.\n\n```dart\n$code\n```\n\nAfter the code.',
      size: const Size(420, 640),
    );
    final selection = tester.state<SelectableRegionState>(
      find.byType(SelectableRegion),
    );
    selection.selectAll(SelectionChangedCause.keyboard);
    await tester.pump();
    final copy = selection.contextMenuButtonItems
        .firstWhere((item) => item.type == ContextMenuButtonType.copy)
        .onPressed;
    expect(copy, isNotNull);
    copy!();
    await tester.pump();
    expect(copied, contains(code));
    expect(
      copied!.indexOf('Before the code.'),
      lessThan(copied!.indexOf(code)),
    );
    expect(copied!.indexOf(code), lessThan(copied!.indexOf('After the code.')));
    expect(tester.takeException(), isNull);
  });

  testWidgets('生产多行普通正文原样显示并复制缩进、段落和尾随换行', (tester) async {
    const text = '    raw paragraph: user@example.test\n\nlast line  \r\n';
    String? copied;
    final messenger =
        TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
      if (call.method == 'Clipboard.setData') {
        copied = (call.arguments as Map)['text'] as String;
      }
      return null;
    });
    addTearDown(
      () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
    );
    await pumpWrappedMarkdown(tester, text: text);
    expect(
      tester.widget<Text>(find.byKey(const ValueKey('plain-text-wrap'))).data,
      text,
    );
    final selection = tester.state<SelectableRegionState>(
      find.byType(SelectableRegion),
    );
    selection.selectAll(SelectionChangedCause.keyboard);
    await tester.pump();
    final copy = selection.contextMenuButtonItems
        .firstWhere((item) => item.type == ContextMenuButtonType.copy)
        .onPressed;
    expect(copy, isNotNull);
    copy!();
    await tester.pump();
    expect(copied, text);
    expect(tester.takeException(), isNull);
  });
}

Iterable<RenderParagraph> _paragraphs(WidgetTester tester) =>
    tester.renderObjectList<RenderParagraph>(
      find.descendant(
        of: find.byType(StudioMarkdown),
        matching: find.bySubtype<RichText>(),
      ),
    );

int _lineCount(RenderParagraph paragraph) => paragraph
    .getBoxesForSelection(
      TextSelection(
        baseOffset: 0,
        extentOffset: paragraph.text.toPlainText().length,
      ),
      boxHeightStyle: ui.BoxHeightStyle.max,
    )
    .map((box) => box.top)
    .toSet()
    .length;

void _expectWithinParent(WidgetTester tester, Rect markdown) {
  final parent = tester.getRect(find.byKey(const ValueKey('markdown-parent')));
  expect(markdown.width, greaterThan(0));
  expect(markdown.height, greaterThan(0));
  expect(markdown.left, greaterThanOrEqualTo(parent.left));
  expect(markdown.right, lessThanOrEqualTo(parent.right));
  expect(markdown.top, greaterThanOrEqualTo(parent.top));
  expect(markdown.bottom, lessThanOrEqualTo(parent.bottom));
  for (final paragraph in _paragraphs(tester)) {
    final horizontalScrollAncestors = find.ancestor(
      of: find.byElementPredicate(
        (element) => element.renderObject == paragraph,
      ),
      matching: find.byWidgetPredicate(
        (widget) =>
            widget is SingleChildScrollView &&
            widget.scrollDirection == Axis.horizontal,
      ),
    );
    if (horizontalScrollAncestors.evaluate().isNotEmpty) {
      continue;
    }
    final rect = paragraph.localToGlobal(Offset.zero) & paragraph.size;
    expect(rect.left, greaterThanOrEqualTo(markdown.left));
    expect(rect.right, lessThanOrEqualTo(markdown.right));
  }
}
