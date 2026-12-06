import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/features/conversation/timeline/state/patch_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_patch_diff_view.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';

TimelinePatchLine _add(String text) =>
    TimelinePatchLine(kind: TimelinePatchLineKind.addition, text: text);
TimelinePatchLine _remove(String text) =>
    TimelinePatchLine(kind: TimelinePatchLineKind.deletion, text: text);
TimelinePatchLine _keep(String text) =>
    TimelinePatchLine(kind: TimelinePatchLineKind.context, text: text);
TimelinePatchChunk _chunk(List<TimelinePatchLine> lines, {String? context}) =>
    TimelinePatchChunk(context: context, lines: lines);

Widget _host(
  Widget child, {
  Size surface = const Size(800, 600),
  TextScaler? textScaler,
  Locale locale = const Locale('zh'),
}) => MaterialApp(
  locale: locale,
  theme: pureStudioTheme(),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context)
        .copyWith(textScaler: textScaler ?? MediaQuery.textScalerOf(context)),
    child: child!,
  ),
  home: Scaffold(
    body: Center(
      child: SizedBox.fromSize(
        size: surface,
        child: SingleChildScrollView(child: child),
      ),
    ),
  ),
);

TimelinePatchDiffView _view(List<TimelinePatchFile> files) =>
    TimelinePatchDiffView(document: TimelinePatchDocument(files: files));

List<Color> _rowBackgrounds(WidgetTester tester) => [
  for (final row in tester.widgetList<ColoredBox>(
    find.descendant(
      of: find.byType(TimelinePatchDiffView),
      matching: find.byType(ColoredBox),
    ),
  ))
    if (row.color.a != 0) row.color,
];

void main() {
  testWidgets(
    'resource window preserves partial lines and colors only wire markers',
    (tester) async {
      const text = 'line continued from prior page\n-before\n+after\n+partial';
      await tester.pumpWidget(_host(const TimelinePatchWindow(text)));
      expect(find.text('line continued from prior page'), findsOneWidget);
      expect(find.text('-before'), findsOneWidget);
      expect(find.text('+after'), findsOneWidget);
      expect(find.text('+partial'), findsOneWidget);
      final rows = tester
          .widgetList<ColoredBox>(
            find.descendant(
              of: find.byType(TimelinePatchWindow),
              matching: find.byType(ColoredBox),
            ),
          )
          .toList();
      expect(rows.map((row) => row.color).toSet(), hasLength(3));
      expect(rows.first.color, Colors.transparent);
      expect(rows[2].color, rows[3].color);
      expect(find.byType(SelectionArea), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  group('TimelinePatchDiffView', () {
    final panelPatch = [
      TimelinePatchFile(
        op: TimelinePatchFileOp.update,
        path: 'lib/old.dart',
        moveTo: 'lib/moved.dart',
        chunks: [
          _chunk([
            _keep('  int keep = 0;'),
            _remove('  int removed = 2;'),
            _add('  int added = 3;'),
            _keep('}'),
          ], context: 'class Old {'),
        ],
      ),
    ];

    testWidgets('renders headers, full-row backgrounds and selection', (
      tester,
    ) async {
      await tester.pumpWidget(_host(_view(panelPatch)));
      expect(tester.takeException(), isNull);
      expect(find.text('更新'), findsOneWidget);
      expect(find.text('lib/old.dart → lib/moved.dart'), findsOneWidget);

      // 删除、新增各占整行背景；上下文行保持中性面板底色。
      final backgrounds = _rowBackgrounds(tester);
      expect(backgrounds, hasLength(2));
      expect(backgrounds[0], isNot(backgrounds[1]));

      // 行背景铺满代码面板宽度（远宽于最短代码行），而不是只覆盖字形。
      final rowWidths = tester
          .renderObjectList<RenderBox>(
            find.descendant(
              of: find.byType(TimelinePatchDiffView),
              matching: find.byWidgetPredicate(
                (widget) => widget is ColoredBox && widget.color.a != 0,
              ),
            ),
          )
          .map((box) => box.size.width);
      expect(rowWidths, everyElement(greaterThan(600)));

      final plainText = tester
          .widgetList<RichText>(find.byType(RichText))
          .map((rich) => rich.text.toPlainText())
          .join('\n');
      expect(plainText, contains('+   int added = 3;'));
      expect(plainText, contains('-   int removed = 2;'));
      expect(plainText, contains('   int keep = 0;'));
      expect(find.text('⋯'), findsNothing);
      expect(find.byType(SelectionArea), findsOneWidget);
    });

    testWidgets('separates bare multiple chunks without line numbers', (
      tester,
    ) async {
      final twoChunks = [
        TimelinePatchFile(
          op: TimelinePatchFileOp.update,
          path: 'a',
          chunks: [
            _chunk([_remove('first')]),
            _chunk([_add('second')]),
          ],
        ),
      ];
      await tester.pumpWidget(_host(_view(twoChunks)));
      expect(tester.takeException(), isNull);
      expect(find.text('⋯'), findsOneWidget);
    });

    testWidgets('dark theme resolves the other background set', (tester) async {
      await tester.pumpWidget(_host(_view(panelPatch)));
      final light = _rowBackgrounds(tester);
      await tester.pumpWidget(
        _host(
          Theme(
            data: pureStudioTheme().copyWith(brightness: Brightness.dark),
            child: _view(panelPatch),
          ),
        ),
      );
      final dark = _rowBackgrounds(tester);
      expect(dark.toSet(), isNot(light.toSet()));
      expect(tester.takeException(), isNull);
    });

    testWidgets(
      'long lines scroll horizontally without overflow in narrow and large text',
      (tester) async {
        final patch = [
          TimelinePatchFile(
            op: TimelinePatchFileOp.update,
            path: 'a',
            chunks: [
              _chunk([_add('x' * 400)]),
            ],
          ),
        ];
        await tester.pumpWidget(
          _host(_view(patch), surface: const Size(360, 600)),
        );
        expect(tester.takeException(), isNull);
        final scroll = find.descendant(
          of: find.byType(TimelinePatchDiffView),
          matching: find.byType(SingleChildScrollView),
        );
        expect(
          tester.widget<SingleChildScrollView>(scroll).scrollDirection,
          Axis.horizontal,
        );

        await tester.pumpWidget(
          _host(
            _view(patch),
            surface: const Size(360, 600),
            textScaler: TextScaler.linear(1.6),
          ),
        );
        expect(tester.takeException(), isNull);
      },
    );

    testWidgets('localizes file operation labels in English', (tester) async {
      final patch = [
        TimelinePatchFile(
          op: TimelinePatchFileOp.add,
          path: 'lib/added.dart',
          chunks: [
            _chunk([_add('new line')]),
          ],
        ),
        TimelinePatchFile(
          op: TimelinePatchFileOp.update,
          path: 'lib/updated.dart',
          chunks: [
            _chunk([_remove('old'), _add('new')]),
          ],
        ),
        const TimelinePatchFile(
          op: TimelinePatchFileOp.delete,
          path: 'lib/removed.dart',
          chunks: [],
        ),
      ];
      await tester.pumpWidget(
        _host(
          Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [_view(patch)],
          ),
          locale: const Locale('en'),
        ),
      );
      expect(find.textContaining('Add'), findsWidgets);
      expect(find.textContaining('Update'), findsWidgets);
      expect(find.textContaining('Delete'), findsWidgets);
      expect(tester.takeException(), isNull);
    });
  });
}
