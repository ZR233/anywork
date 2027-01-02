import 'package:anywork/src/app/anywork_app.dart';
import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/accounts/connectors/account_create_connector.dart';
import 'package:anywork/src/features/settings/settings_rows.dart';
import 'package:anywork/src/features/settings/settings_section.dart';
import 'package:anywork/src/features/settings/settings_speech.dart';
import 'package:anywork/src/features/settings/speech_settings_navigation.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

void main() {
  testWidgets(
    'one recovery action for both missing services opens account setup',
    (tester) async {
      final transport = RecordingDemoTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
        clientId: 'speech-settings-no-account',
      );
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'close account setup graph',
        );
        expect(report.complete, isTrue);
      });
      tester.platformDispatcher.localesTestValue = [const Locale('en')];
      addTearDown(tester.platformDispatcher.clearLocalesTestValue);
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: const AnyworkApp(),
        ),
      );
      await pumpClientFuture(
        tester,
        graph.initialize(),
        'bootstrap empty speech settings',
      );
      final composer = find.byKey(StudioDriverKeys.composerInput);
      await pumpClientUntil(
        tester,
        () => composer.evaluate().isNotEmpty,
        'composer',
      );
      const SettingsRoute(section: SettingsSection.general)
          .go(tester.element(composer));
      final add = find.text('Add DeepSeek account');
      await tester.pumpAndSettle();
      await tester.dragUntilVisible(
        find.byType(SpeechSettingsPanel),
        find.byKey(const ValueKey('settings-pane-scroll')),
        const Offset(0, -210),
        maxIteration: 8,
      );
      await pumpClientUntil(
        tester,
        () => add.evaluate().isNotEmpty,
        'shared recovery',
      );
      await tester.pumpAndSettle();
      expect(add, findsOneWidget);
      expect(find.text('Choose model'), findsNothing);
      await tester.ensureVisible(add);
      await tester.tap(add);
      await tester.pumpAndSettle();
      final editor = tester.widget<AccountCreateConnector>(
        find.byType(AccountCreateConnector),
      );
      expect(editor.guided, isTrue);
      expect(editor.deepSeek, isTrue);
      expect(transport.feeds, isEmpty);
    },
  );

  testWidgets(
    'speech settings are independent, canonical, and clearable in a narrow window',
    (tester) async {
      tester.view.physicalSize = const Size(360, 600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      var general = const GeneralSettingsView(
        readAloudAccountId: 'deleted-account-id',
        speechInputOptions: [
          SpeechOptionView(
            accountId: 'input-id',
            accountName: 'Microphone service',
          ),
        ],
        readAloudOptions: [
          SpeechOptionView(
            accountId: 'output-id',
            accountName: 'Narrator service',
          ),
        ],
      );
      var failNextInput = true;
      final commands = <SettingsFieldCommand>[];
      final locale = ValueNotifier(const Locale('en'));
      addTearDown(locale.dispose);
      await tester.pumpWidget(
        ProviderScope(
          child: ValueListenableBuilder(
            valueListenable: locale,
            builder: (context, value, _) => MaterialApp(
              theme: pureStudioTheme(),
              locale: value,
              localizationsDelegates: AppLocalizations.localizationsDelegates,
              supportedLocales: AppLocalizations.supportedLocales,
              home: Scaffold(
                body: StatefulBuilder(
                  builder: (context, setState) => ListView(
                    padding: const EdgeInsets.all(16),
                    children: [
                      SpeechSettingsPanel(
                        settings: general,
                        onCommand: (command) async {
                          commands.add(command);
                          if (command is GeneralSpeechInputAccountCommand &&
                              failNextInput) {
                            failNextInput = false;
                            throw StateError('Recorded settings rejection');
                          }
                          setState(() {
                            general = switch (command) {
                              GeneralSpeechInputAccountCommand(:final value) =>
                                general.copyWith(speechInputAccountId: value),
                              GeneralReadAloudAccountCommand(:final value) =>
                                general.copyWith(readAloudAccountId: value),
                              GeneralReadAloudVoiceCommand(:final value) =>
                                general.copyWith(readAloudVoice: value),
                              _ => throw StateError(
                                'Unexpected command: $command',
                              ),
                            };
                          });
                        },
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      final input = find.text('Voice input');
      final output = find.text('Read aloud');
      expect(general.speechInputAccountId, isNull);
      expect(general.readAloudAccountId, 'deleted-account-id');
      expect(find.text('deleted-account-id'), findsNothing);
      expect(find.text('Model unavailable'), findsOneWidget);
      // Traverse to the input selector, then open and select without a pointer.
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
      expect(Focus.of(tester.element(input)).hasFocus, isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(
        _menuChoice('DeepSeek Speech Recognition · Microphone service'),
        findsOneWidget,
      );
      expect(
        find.text('DeepSeek Speech Synthesis · Narrator service'),
        findsNothing,
      );
      expect(commands, isEmpty);
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(
        commands.single,
        isA<GeneralSpeechInputAccountCommand>().having(
          (command) => command.value,
          'account id',
          'input-id',
        ),
      );
      expect(general.speechInputAccountId, isNull);
      expect(
        find.textContaining('Recorded settings rejection'),
        findsOneWidget,
      );

      await _select(
        tester,
        input,
        'DeepSeek Speech Recognition · Microphone service',
      );
      expect(general.speechInputAccountId, 'input-id');
      expect(general.readAloudAccountId, 'deleted-account-id');
      expect(find.textContaining('Recorded settings rejection'), findsNothing);
      // Only the second row's clear action clears the stale read-aloud setting.
      await _select(tester, output, 'Clear selection');
      expect(
        commands.last,
        isA<GeneralReadAloudAccountCommand>().having(
          (command) => command.value,
          'value',
          isNull,
        ),
      );
      expect(general.speechInputAccountId, 'input-id');
      expect(
        find.text('DeepSeek Speech Recognition · Microphone service'),
        findsOneWidget,
      );
      expect(find.text('Model unavailable'), findsNothing);
      await _select(
        tester,
        output,
        'DeepSeek Speech Synthesis · Narrator service',
      );
      await _select(tester, input, 'Clear selection');
      expect(
        commands.last,
        isA<GeneralSpeechInputAccountCommand>().having(
          (command) => command.value,
          'value',
          isNull,
        ),
      );
      expect(general.speechInputAccountId, isNull);
      expect(general.readAloudAccountId, 'output-id');
      await _select(tester, find.text('Read-aloud voice'), 'Tide');

      locale.value = const Locale('zh');
      await tester.pumpAndSettle();
      expect(find.text('语音输入'), findsOneWidget);
      expect(find.text('朗读'), findsOneWidget);
      expect(general.readAloudVoice, 'tide');
      expect(find.text('暗潮'), findsOneWidget);
      expect(find.text('录音或正文会发送给所选服务，可能产生费用。'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'composer settings link reveals only the requested row and returns to the same draft',
    (tester) async {
      tester.view.physicalSize = const Size(960, 660);
      tester.view.devicePixelRatio = 1;
      tester.platformDispatcher.localesTestValue = [const Locale('en')];
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      addTearDown(tester.platformDispatcher.clearLocalesTestValue);
      final transport = RecordingDemoTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
        clientId: 'speech-settings-route',
      );
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
          'close speech settings test graph',
        );
        expect(report.complete, isTrue);
      });
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: const AnyworkApp(),
        ),
      );
      await pumpClientFuture(
        tester,
        graph.initialize(),
        'bootstrap speech settings',
      );
      final composer = find.byKey(StudioDriverKeys.composerInput);
      await pumpClientUntil(
        tester,
        () => composer.evaluate().isNotEmpty,
        'composer',
      );
      const draft = 'Unsent draft before opening speech settings';
      await tester.enterText(composer, draft);
      await tester.pump();

      for (final readAloud in [true, false]) {
        await _openFromComposer(tester, composer, readAloud: readAloud);
        if (!readAloud) {
          const SettingsRoute(section: SettingsSection.general)
              .go(tester.element(composer));
          await tester.pumpAndSettle();
          await _disableToggle(tester, 'Play a sound when I need to act');
          await _disableToggle(
            tester,
            'Keep the screen awake while a conversation is working',
          );
          await tester.tap(find.byKey(StudioDriverKeys.settingsBack));
          await tester.pumpAndSettle();
        }
        expect(tester.widget<TextField>(composer).controller!.text, draft);
      }

      final saved = await pumpClientFuture(
        tester,
        transport.readSettingsState(),
        'read saved General preferences',
      );
      expect(saved.general.interactionSound, isFalse);
      expect(saved.general.keepScreenAwake, isFalse);
      expect(transport.feeds, isEmpty);
    },
  );
}

Future<void> _openFromComposer(
  WidgetTester tester,
  Finder composer, {
  required bool readAloud,
}) async {
  final composerContext = tester.element(composer);
  final router = GoRouter.of(composerContext);
  openSpeechSettings(composerContext, readAloud: readAloud);
  final dialog = find.byType(AlertDialog);
  final add = find.text('Add DeepSeek account');
  await pumpClientUntil(
    tester,
    () => add.evaluate().isNotEmpty,
    'speech account setup',
  );
  await tester.pumpAndSettle();
  expect(dialog, findsOneWidget);
  expect(
    find.descendant(
      of: dialog,
      matching: find.text(readAloud ? 'Read aloud' : 'Voice input'),
    ),
    findsOneWidget,
  );
  expect(
    find.descendant(
      of: dialog,
      matching: find.text(readAloud ? 'Voice input' : 'Read aloud'),
    ),
    findsNothing,
  );
  expect(add.hitTestable(), findsOneWidget);
  expect(router.state.uri.path, isNot(contains('settings')));
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await tester.pumpAndSettle();
  expect(dialog, findsNothing);
  expect(composer.hitTestable(), findsOneWidget);
}

Future<void> _disableToggle(WidgetTester tester, String label) async {
  final toggle = find.descendant(
    of: find.widgetWithText(SettingsToggleRow, label),
    matching: find.byType(Switch),
  );
  await tester.ensureVisible(toggle);
  expect(tester.widget<Switch>(toggle).value, isTrue);
  await tester.tap(toggle);
  await pumpClientUntil(
    tester,
    () => !tester.widget<Switch>(toggle).value,
    'write $label preference',
  );
}

Future<void> _select(WidgetTester tester, Finder field, String label) async {
  await tester.ensureVisible(field);
  await tester.tap(field);
  await tester.pumpAndSettle();
  await tester.tap(_menuChoice(label));
  await tester.pumpAndSettle();
}

// CheckedPopupMenuItem ignores pointer events on its inner label; the menu
// item itself is the keyboard and pointer target.
Finder _menuChoice(String label) => find
    .ancestor(
      of: find.text(label),
      matching: find.byWidgetPredicate(
        (widget) => widget is CheckedPopupMenuItem,
      ),
    )
    .hitTestable();
