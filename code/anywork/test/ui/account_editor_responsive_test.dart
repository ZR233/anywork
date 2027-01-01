import 'package:anywork/src/features/settings/accounts/widgets/account_editor_fields.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_editor_grid.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(double width, double height, {double textScale = 1}) =>
    MaterialApp(
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context)
            .copyWith(textScaler: TextScaler.linear(textScale)),
        child: child!,
      ),
      home: Scaffold(
        body: SizedBox(
          width: width,
          height: height,
          child: AccountEditorScaffold(
            title: 'Editor',
            scrollKey: const ValueKey('account-editor-scroll'),
            children: const [
              SizedBox(height: 900, child: Text('Fields')),
              Text('Save'),
            ],
          ),
        ),
      ),
    );

void main() {
  for (final (width, expectedContentWidth) in [
    (600.0, 568.0),
    (900.0, 844.0),
    (1280.0, 984.0),
  ]) {
    testWidgets(
      'account editor uses available width and caps the form at $width',
      (tester) async {
        _setWindow(tester, width, 720);
        await tester.pumpWidget(_host(width, 720));

        expect(tester.getSize(find.text('Editor')).width, expectedContentWidth);
        expect(tester.takeException(), isNull);
      },
    );
  }

  testWidgets('account editor keeps the final action scrollable when short', (
    tester,
  ) async {
    _setWindow(tester, 380, 420);
    await tester.pumpWidget(_host(380, 420, textScale: 1.5));

    final save = find.text('Save');
    await tester.ensureVisible(save);

    expect(tester.getTopLeft(save).dy, lessThan(420));
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'account editor grid spans single and odd trailing fields full width',
    (tester) async {
      _setWindow(tester, 960, 480);
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SizedBox(
              width: 800,
              child: Column(
                children: const [
                  AccountEditorGrid(fields: [Text('Solo')]),
                  AccountEditorGrid(
                    fields: [Text('First'), Text('Second'), Text('Third')],
                  ),
                ],
              ),
            ),
          ),
        ),
      );
      expect(tester.getSize(find.text('Solo')).width, closeTo(800, 0.5));
      expect(tester.getSize(find.text('First')).width, closeTo(392, 0.5));
      expect(tester.getSize(find.text('Second')).width, closeTo(392, 0.5));
      expect(tester.getSize(find.text('Third')).width, closeTo(800, 0.5));
      expect(tester.takeException(), isNull);
    },
  );
}

void _setWindow(WidgetTester tester, double width, double height) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = Size(width, height);
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}
