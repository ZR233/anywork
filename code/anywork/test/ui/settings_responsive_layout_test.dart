import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/routing/application_router.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/settings_form_dialog.dart';
import 'package:anywork/src/features/settings/settings_layout.dart';
import 'package:anywork/src/features/settings/settings_resource_row.dart';
import 'package:anywork/src/features/settings/settings_section.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/test_app_lifecycle.dart'
    show ClientCloseBudget, TestDemoStudioTransport, testAppGraph;
import '../support/test_statistics_feed.dart';

void main() {
  for (final locale in [const Locale('en'), const Locale('zh')]) {
    testWidgets(
      'compact grouped navigation selects, cancels and returns: $locale',
      (tester) async {
        _setWindow(tester, const Size(720, 520));
        final router = await _startSettings(tester, locale: locale, scale: 1.5);
        final menu = find.byKey(const ValueKey('settings-section-menu'));
        final l10n = AppLocalizations.of(tester.element(menu));
        await tester.tap(menu);
        await tester.pumpAndSettle();

        for (final label in [
          l10n.settingsModelsGroup,
          l10n.settingsExtensionsGroup,
          l10n.settingsPreferencesGroup,
        ]) {
          expect(find.text(label), findsOneWidget);
        }
        final entries = find.byWidgetPredicate(
          (widget) =>
              widget is PopupMenuItem<SettingsSection> && widget.enabled,
        );
        expect(
          tester
              .widgetList<PopupMenuItem<SettingsSection>>(entries)
              .map((entry) => entry.value),
          [
            SettingsSection.accounts,
            SettingsSection.agents,
            SettingsSection.instructions,
            SettingsSection.workModes,
            SettingsSection.skills,
            SettingsSection.mcp,
            SettingsSection.lsp,
            SettingsSection.ssh,
            SettingsSection.statistics,
            SettingsSection.security,
            SettingsSection.general,
            SettingsSection.bots,
          ],
        );
        final selectedEntry = find.byKey(
          StudioDriverKeys.settingsTab('instructions'),
        );
        expect(selectedEntry.hitTestable(), findsOneWidget);
        expect(
          find.descendant(
            of: selectedEntry,
            matching: find.byWidgetPredicate(
              (widget) =>
                  widget is Semantics && widget.properties.selected == true,
            ),
          ),
          findsOneWidget,
        );
        expect(
          find.descendant(
            of: selectedEntry,
            matching: find.byIcon(Icons.check),
          ),
          findsOneWidget,
        );
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(entries, findsNothing);
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.instructions).location,
        );

        await tester.tap(menu);
        await tester.pumpAndSettle();
        final lastEntry = find.byKey(StudioDriverKeys.settingsTab('bots'));
        await tester.ensureVisible(lastEntry);
        await tester.pumpAndSettle();
        expect(lastEntry.hitTestable(), findsOneWidget);
        expect(_hasVisibleFocusOutline(tester, lastEntry), isFalse);
        // Reach the real Material menu item through keyboard traversal, not by
        // reaching into a private FocusNode or invoking its callback directly.
        for (
          var step = 0;
          step < 20 && !_focusIsWithin(tester, lastEntry);
          step++
        ) {
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.pumpAndSettle();
        }
        expect(_focusIsWithin(tester, lastEntry), isTrue);
        expect(_hasVisibleFocusOutline(tester, lastEntry), isTrue);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.bots).location,
        );
        expect(
          find.descendant(of: menu, matching: find.text(l10n.settingsBotsTab)),
          findsOneWidget,
        );
        await tester.tap(menu);
        await tester.pumpAndSettle();
        expect(
          lastEntry.hitTestable(),
          findsOneWidget,
          reason: 'the current tail item is initially scrolled into view',
        );
        tester.view.physicalSize = const Size(1280, 720);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.bots).location,
        );
        final openMenuGeneral = find.byWidgetPredicate(
          (widget) =>
              widget is PopupMenuItem<SettingsSection> &&
              widget.value == SettingsSection.general,
        );
        await tester.ensureVisible(openMenuGeneral);
        await tester.pumpAndSettle();
        await tester.tap(openMenuGeneral);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.general).location,
        );
        tester.view.physicalSize = const Size(720, 520);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(StudioDriverKeys.settingsBack));
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const StudioRoute().location,
        );
        expect(tester.takeException(), isNull);
      },
    );

    testWidgets(
      'real instruction editor retains draft and active input on resize: $locale',
      (tester) async {
        _setWindow(tester, const Size(1280, 720));
        await _startSettings(tester, locale: locale, scale: 1.5);
        final editor = find.byKey(const ValueKey('instruction-editor-0'));
        await tester.ensureVisible(editor);
        await tester.tap(editor);
        await tester.enterText(editor, 'Unsaved draft / 尚未提交的输入');
        final before = _editable(tester, editor);
        expect(before.focusNode.hasFocus, isTrue);

        for (final size in [
          const Size(900, 560),
          const Size(720, 520),
          const Size(380, 420),
          const Size(420, 380),
          const Size(1280, 720),
        ]) {
          tester.view.physicalSize = size;
          await tester.pump();
          expect(
            tester.takeException(),
            isNull,
            reason: 'first resized frame: $size',
          );
          await tester.pumpAndSettle();
          final after = _editable(tester, editor);
          expect(after.controller, same(before.controller));
          expect(after.focusNode, same(before.focusNode));
          expect(
            after.focusNode.hasFocus,
            isTrue,
            reason: 'active input: $size',
          );
          expect(after.controller.text, 'Unsaved draft / 尚未提交的输入');
          expect(tester.takeException(), isNull, reason: '$size');
        }
        tester.testTextInput.enterText('Continued typing / 继续输入');
        await tester.pump();
        expect(
          _editable(tester, editor).controller.text,
          'Continued typing / 继续输入',
        );
      },
    );
  }

  testWidgets(
    'short wide sidebar reveals committed selection without fighting manual scroll',
    (tester) async {
      _setWindow(tester, const Size(1280, 360));
      final router = await _startSettings(tester);
      router.go(const SettingsRoute(section: SettingsSection.bots).location);
      await tester.pumpAndSettle();
      final tail = find.byKey(StudioDriverKeys.settingsTab('bots'));
      expect(tail.hitTestable(), findsOneWidget);
      final back = find.byKey(StudioDriverKeys.settingsBack);
      expect(back.hitTestable(), findsOneWidget);
      final navigation = find.byKey(
        const ValueKey('settings-navigation-scroll'),
      );
      await tester.drag(navigation, const Offset(0, 700));
      await tester.pumpAndSettle();
      expect(tail.hitTestable(), findsNothing);
      expect(back.hitTestable(), findsOneWidget);
      final scrollable = find.descendant(
        of: navigation,
        matching: find.byType(Scrollable),
      );
      final position = tester.state<ScrollableState>(scrollable).position;
      final manualOffset = position.pixels;
      router.refresh();
      await tester.pumpAndSettle();
      expect(position.pixels, manualOffset);
      expect(tail.hitTestable(), findsNothing);
      tester.view.physicalSize = const Size(1280, 280);
      await tester.pumpAndSettle();
      expect(tail.hitTestable(), findsOneWidget);
      expect(back.hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final scale in [1.0, 1.5]) {
    testWidgets(
      'wide sidebar keeps return and tail reachable after resizing: $scale',
      (tester) async {
        _setWindow(tester, const Size(1280, 720));
        final router = await _startSettings(tester, scale: scale);
        router.go(
          const SettingsRoute(section: SettingsSection.general).location,
        );
        await tester.pumpAndSettle();
        final back = find.byKey(StudioDriverKeys.settingsBack);
        tester.view.physicalSize = const Size(900, 560);
        await tester.pumpAndSettle();
        expect(
          find.byKey(StudioDriverKeys.settingsTab('general')).hitTestable(),
          findsOneWidget,
        );
        expect(back.hitTestable(), findsOneWidget);

        router.go(const SettingsRoute(section: SettingsSection.bots).location);
        await tester.pumpAndSettle();
        final tail = find.byKey(StudioDriverKeys.settingsTab('bots'));
        expect(tail.hitTestable(), findsOneWidget);
        expect(back.hitTestable(), findsOneWidget);
        tester.view.physicalSize = const Size(900, 120);
        await tester.pumpAndSettle();
        expect(tail.hitTestable(), findsOneWidget);
        expect(back.hitTestable(), findsOneWidget);
        final l10n = AppLocalizations.of(tester.element(back));
        expect(
          find.byTooltip(l10n.settingsBackToChat).hitTestable(),
          findsOneWidget,
        );
        expect(
          find.descendant(
            of: back,
            matching: find.text(l10n.settingsBackToChat),
          ),
          findsNothing,
          reason:
              'very short panels reserve directory space with the icon return',
        );
        expect(tester.takeException(), isNull);

        tester.view.physicalSize = const Size(900, 560);
        await tester.pumpAndSettle();
        await tester.tap(back);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const StudioRoute().location,
        );
        expect(tester.takeException(), isNull);
      },
    );

    for (final locale in const [Locale('en'), Locale('zh')]) {
      testWidgets(
        'real LSP header uses available action space: $locale $scale',
        (tester) async {
          _setWindow(tester, const Size(1280, 720));
          final router = await _startSettings(
            tester,
            locale: locale,
            scale: scale,
          );
          router.go(const SettingsRoute(section: SettingsSection.lsp).location);
          await tester.pumpAndSettle();
          final refresh = find.byKey(StudioDriverKeys.lspRefresh);
          final l10n = AppLocalizations.of(tester.element(refresh));
          final header = find.byWidgetPredicate(
            (widget) =>
                widget is SettingsHeader &&
                widget.title == l10n.settingsLspTitle,
          );
          final title = find.descendant(
            of: header,
            matching: find.text(l10n.settingsLspTitle),
          );
          final subtitle = find.descendant(
            of: header,
            matching: find.text(l10n.settingsLspSubtitle),
          );
          final bounds = tester.getRect(header);
          final actions = [
            tester.getRect(refresh),
            tester.getRect(find.byKey(StudioDriverKeys.lspProbe)),
            tester.getRect(find.byKey(StudioDriverKeys.lspResetWorkspace)),
          ];
          for (final action in actions) {
            expect(action.left, greaterThanOrEqualTo(bounds.left - 0.5));
            expect(action.right, lessThanOrEqualTo(bounds.right + 0.5));
          }
          if (scale == 1) {
            expect(actions[1].center.dy, closeTo(actions[0].center.dy, 0.5));
            // The test font makes Latin labels much wider than desktop fonts.
            // Check both fitting and wrapping without assuming a glyph width.
            final rowWidth =
                actions.fold<double>(0, (sum, rect) => sum + rect.width) +
                2 * 8;
            if (rowWidth + 360 + 16 <= bounds.width) {
              expect(actions[2].center.dy, closeTo(actions[0].center.dy, 0.5));
            } else {
              expect(actions[2].top, greaterThan(actions[0].bottom));
              expect(actions[2].bottom, lessThanOrEqualTo(bounds.bottom + 0.5));
            }
            expect(
              actions[0].left - bounds.left,
              greaterThanOrEqualTo(360 + 16 - 0.5),
            );
          } else {
            expect(
              actions[0].top,
              greaterThan(tester.getRect(subtitle).bottom),
            );
          }
          tester.view.physicalSize = const Size(900, 560);
          await tester.pumpAndSettle();
          expect(
            tester.getRect(refresh).top,
            greaterThan(tester.getRect(subtitle).bottom),
          );
          expect(title.hitTestable(), findsOneWidget);
          expect(subtitle.hitTestable(), findsOneWidget);
          expect(tester.takeException(), isNull);
        },
      );
    }
  }

  testWidgets(
    'panel padding and toolbar focus survive high to narrow-short and large text',
    (tester) async {
      _setWindow(tester, const Size(1280, 720));
      final page = Align(
        alignment: Alignment.topLeft,
        child: SizedBox(
          width: 660,
          child: SettingsPageLayout(
            header: const SettingsHeader(
              title: 'Panel heading',
              subtitle:
                  'A meaningful status that stays readable while the window '
                  'is resized and text becomes larger.',
            ),
            toolbar: const TextField(key: ValueKey('responsive-filter')),
            child: ListView(
              key: const ValueKey('responsive-retained-scroll'),
              children: [
                for (var index = 0; index < 20; index++)
                  SizedBox(height: 60, child: Text('Body $index')),
              ],
            ),
          ),
        ),
      );
      await tester.pumpWidget(_host(page));
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(find.text('Panel heading')).dx, 16);
      final headingTop = tester.getTopLeft(find.text('Panel heading')).dy;
      final body = find.byKey(const ValueKey('responsive-retained-scroll'));
      await tester.drag(body, const Offset(0, -280));
      await tester.pumpAndSettle();
      expect(
        tester.getTopLeft(find.text('Panel heading')).dy,
        headingTop,
        reason: 'the high window keeps heading and toolbar fixed',
      );
      final bodyScroll = find.descendant(
        of: body,
        matching: find.byType(Scrollable),
      );
      final bodyPosition = tester.state<ScrollableState>(bodyScroll).position;
      final bodyOffset = bodyPosition.pixels;
      expect(bodyOffset, greaterThan(0));
      final filter = find.byKey(const ValueKey('responsive-filter'));
      await tester.enterText(filter, 'retain filter');
      final before = _editable(tester, filter);
      tester.view.physicalSize = const Size(380, 360);
      await tester.pump();
      expect(tester.takeException(), isNull);
      await tester.pumpAndSettle();
      await tester.pumpWidget(_host(page, scale: 1.5));
      await tester.pumpAndSettle();
      final after = _editable(tester, filter);
      expect(after.controller, same(before.controller));
      expect(after.controller.text, 'retain filter');
      expect(after.focusNode, same(before.focusNode));
      expect(after.focusNode.hasFocus, isTrue);
      expect(
        tester.state<ScrollableState>(bodyScroll).position,
        same(bodyPosition),
      );
      expect(
        bodyPosition.pixels,
        bodyOffset,
        reason: 'resizing a short window must not reset its inner offset',
      );
      tester.testTextInput.enterText('filter continues');
      await tester.pump();
      expect(after.controller.text, 'filter continues');
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'short large-text body drag reaches real final actions and header again',
    (tester) async {
      _setWindow(tester, const Size(420, 380));
      var bodyActions = 0;
      var footerActions = 0;
      var headerActions = 0;
      const finalActionKey = ValueKey('responsive-final-action');
      const bodyKey = ValueKey('responsive-body');
      const footerKey = ValueKey('responsive-footer-action');
      const headerKey = ValueKey('responsive-header-action');
      await tester.pumpWidget(
        _host(
          SettingsPageLayout(
            header: SettingsHeader(
              title: 'Settings / 设置',
              subtitle: 'A meaningful status that remains available at large text sizes.',
              trailing: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  FilledButton(
                    key: headerKey,
                    onPressed: () => headerActions++,
                    child: const Text('Apply configuration / 应用配置'),
                  ),
                  OutlinedButton(
                    onPressed: () {},
                    child: const Text('Refresh / 刷新'),
                  ),
                ],
              ),
            ),
            toolbar: const TextField(
              decoration: InputDecoration(labelText: 'Filter / 筛选'),
            ),
            footer: Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                const Text('Long footer status / 页脚状态'),
                FilledButton(
                  key: footerKey,
                  onPressed: () => footerActions++,
                  child: const Text('Last footer operation / 末尾操作'),
                ),
              ],
            ),
            child: ListView(
              key: bodyKey,
              children: [
                for (var index = 0; index < 14; index++)
                  SettingsResourceRow(
                    title: 'Configuration $index / 配置 $index',
                    subtitle: 'Complete identifying information / 完整识别信息',
                    actions: [
                      OutlinedButton(
                        onPressed: () {},
                        child: const Text('Review configuration / 检查配置'),
                      ),
                    ],
                  ),
                FilledButton(
                  key: finalActionKey,
                  onPressed: () => bodyActions++,
                  child: const Text('Final body operation / 正文末尾操作'),
                ),
              ],
            ),
          ),
          scale: 1.5,
        ),
      );
      await tester.pumpAndSettle();
      final body = find.byKey(bodyKey);
      expect(
        find.text('Settings / 设置').hitTestable(),
        findsOneWidget,
        reason: 'a tall heading still opens at the top, never auto-scrolls',
      );
      // When the heading fills the viewport, begin in the visible outer area.
      // Once body content appears, subsequent gestures come from the real body.
      await tester.drag(find.byType(NestedScrollView), const Offset(0, -320));
      await tester.pumpAndSettle();
      expect(tester.getSize(body).height, greaterThan(0));
      final bodyScroll = find.descendant(
        of: body,
        matching: find.byType(Scrollable),
      );
      await tester.scrollUntilVisible(
        find.byKey(finalActionKey),
        180,
        scrollable: bodyScroll,
        maxScrolls: 60,
      );
      await tester.pumpAndSettle();
      expect(find.byKey(finalActionKey).hitTestable(), findsOneWidget);
      await tester.tap(find.byKey(finalActionKey));
      expect(bodyActions, 1);
      await tester.ensureVisible(find.byKey(footerKey));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(footerKey));
      expect(footerActions, 1);
      final heading = find.text('Settings / 设置');
      for (
        var gesture = 0;
        gesture < 60 && heading.hitTestable().evaluate().isEmpty;
        gesture++
      ) {
        await tester.drag(find.byType(NestedScrollView), const Offset(0, 240));
        await tester.pumpAndSettle();
      }
      expect(heading.hitTestable(), findsOneWidget);
      // A fully collapsed sliver is offstage. Include it only for the final
      // ensureVisible lookup; the assertions and tap still use normal finders.
      await tester.ensureVisible(find.byKey(headerKey, skipOffstage: false));
      await tester.pumpAndSettle();
      expect(find.byKey(headerKey).hitTestable(), findsOneWidget);
      await tester.tap(find.byKey(headerKey));
      expect(headerActions, 1);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'short editor dialog retains reachable content and wrapped actions',
    (tester) async {
      _setWindow(tester, const Size(380, 360));
      var submitted = 0;
      const submitKey = ValueKey('responsive-dialog-submit');
      await tester.pumpWidget(
        _host(
          SettingsFormDialog(
            title: const Text('Edit configuration / 编辑配置'),
            content: ListView(
              children: [
                for (var index = 0; index < 12; index++)
                  Text('Configuration field $index / 配置字段 $index'),
                const TextField(key: ValueKey('responsive-dialog-last-field')),
              ],
            ),
            actions: [
              TextButton(onPressed: () {}, child: const Text('Cancel / 取消')),
              FilledButton(
                key: submitKey,
                onPressed: () => submitted++,
                child: const Text('Save configuration changes / 保存配置改动'),
              ),
            ],
          ),
          scale: 1.5,
        ),
      );
      await tester.pumpAndSettle();
      final list = find.byType(ListView);
      await tester.scrollUntilVisible(
        find.byKey(const ValueKey('responsive-dialog-last-field')),
        80,
        scrollable: find.descendant(
          of: list,
          matching: find.byType(Scrollable),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find
            .byKey(const ValueKey('responsive-dialog-last-field'))
            .hitTestable(),
        findsOneWidget,
      );
      await tester.ensureVisible(find.byKey(submitKey));
      await tester.pumpAndSettle();
      expect(find.byKey(submitKey).hitTestable(), findsOneWidget);
      await tester.tap(find.byKey(submitKey));
      expect(submitted, 1);
      expect(tester.takeException(), isNull);
    },
  );
}

void _setWindow(WidgetTester tester, Size size) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

EditableText _editable(WidgetTester tester, Finder field) =>
    tester.widget<EditableText>(
      find.descendant(of: field, matching: find.byType(EditableText)),
    );

bool _focusIsWithin(WidgetTester tester, Finder widget) {
  final target = tester.element(widget);
  final focusContext = FocusManager.instance.primaryFocus?.context;
  var inside = focusContext == target;
  focusContext?.visitAncestorElements((element) {
    if (element == target) inside = true;
    return !inside;
  });
  return inside;
}

bool _hasVisibleFocusOutline(WidgetTester tester, Finder item) => tester
    .widgetList<DecoratedBox>(
      find.descendant(of: item, matching: find.byType(DecoratedBox)),
    )
    .any((widget) {
      final decoration = widget.decoration;
      return decoration is BoxDecoration &&
          decoration.border != null &&
          decoration.border!.top.color.a > 0;
    });

Widget _host(Widget child, {double scale = 1}) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('en'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context).copyWith(textScaler: TextScaler.linear(scale)),
    child: child!,
  ),
  home: Scaffold(body: child),
);

Future<GoRouter> _startSettings(
  WidgetTester tester, {
  Locale locale = const Locale('en'),
  double scale = 1,
}) async {
  final graph = testAppGraph(
    statisticsFeed: const TestStatisticsFeedPort(),
    transport: TestDemoStudioTransport(),
    clientId: 'settings-responsive',
  );
  final router = createApplicationRouter();
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'settings responsive teardown',
    );
    router.dispose();
  });
  await pumpClientFuture(
    tester,
    graph.client.bootstrap(),
    'settings responsive bootstrap',
  );
  router.go(
    const SettingsRoute(section: SettingsSection.instructions).location,
  );
  await tester.pumpWidget(
    ProviderScope(
      overrides: [appGraphProvider.overrideWithValue(graph)],
      child: MaterialApp.router(
        routerConfig: router,
        theme: pureStudioTheme(),
        locale: locale,
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(scale)),
          child: child!,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return router;
}
