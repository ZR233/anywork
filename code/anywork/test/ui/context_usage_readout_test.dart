import 'package:anywork/src/domain/models/studio_reactive_projections.dart';
import 'package:anywork/src/features/status/context_usage_readout.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  testWidgets('Native hover keeps compaction and exact threshold states', (
    tester,
  ) async {
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    addTearDown(mouse.removePointer);
    await mouse.addPointer(location: Offset.zero);
    var compactRequests = 0;

    Future<void> openDetail({
      required int? used,
      required int? limit,
      bool compacting = false,
      bool failed = false,
    }) async {
      await mouse.moveTo(Offset.zero);
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: Center(
              child: ContextUsageReadout(
                projection: StudioContextProjection(
                  contextTokens: used,
                  maxContextWindow: 200000,
                  autoCompactLimit: limit,
                  hasUsage: used != null,
                ),
                onCompact: used == null || compacting
                    ? null
                    : () => compactRequests++,
                compacting: compacting,
                compactionFailed: failed,
              ),
            ),
          ),
        ),
      );
      await mouse.moveTo(
        tester.getCenter(find.byKey(StudioDriverKeys.contextUsage())),
      );
      await tester.pump(const Duration(milliseconds: 140));
      await tester.pump(const Duration(milliseconds: 250));
    }

    final button = find.byKey(StudioDriverKeys.compactContext());
    await openDetail(used: null, limit: null);
    expect(find.text('0%'), findsNothing);
    expect(tester.widget<TextButton>(button).onPressed, isNull);

    await openDetail(used: 120000, limit: 100000, compacting: true);
    final detail = find.byKey(StudioDriverKeys.contextUsageDetail());
    expect(
      find.descendant(of: detail, matching: find.text('120%')),
      findsOneWidget,
    );
    expect(tester.widget<TextButton>(button).onPressed, isNull);
    expect(
      find.descendant(
        of: detail,
        matching: find.byType(CircularProgressIndicator),
      ),
      findsOneWidget,
    );

    await openDetail(used: 120000, limit: 100000, failed: true);
    expect(find.text('压缩失败，请重试。'), findsOneWidget);
    expect(find.text('标准费用'), findsNothing);
    expect(find.text('会话费用（按账号）'), findsNothing);
    await tester.tap(button);
    expect(compactRequests, 1);
    expect(tester.takeException(), isNull);
  });
}
