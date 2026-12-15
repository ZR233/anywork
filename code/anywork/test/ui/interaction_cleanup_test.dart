import 'dart:ui' show CheckedState, PointerDeviceKind;

import 'package:anywork/src/features/conversation/interactions/state/interaction_payload.dart';
import 'package:anywork/src/features/conversation/interactions/views/user_input_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  testWidgets(
    'desktop consent has no default or free text and submits one exact label',
    (tester) async {
      UserInputResolutionCommand? submitted;
      await tester.pumpWidget(
        MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: UserInputView(
              enabled: true,
              onSubmit: (response) => submitted = response,
              payload: const InteractionPayloadSnapshot.userInput(
                questions: [
                  UserQuestionView(
                    id: 'mcp_decision',
                    header: 'DeepSeek Computer Use',
                    question: 'Allow this app?',
                    options: [
                      UserQuestionOptionView(
                        label: 'Allow once',
                        description: '',
                      ),
                      UserQuestionOptionView(label: 'Reject', description: ''),
                    ],
                  ),
                ],
              ),
            ),
          ),
        ),
      );
      expect(find.byType(TextField), findsNothing);
      expect(find.byIcon(Icons.radio_button_checked), findsNothing);
      await tester.tap(find.text('Allow once'));
      await tester.pump();
      await tester.tap(find.text('Reject'));
      await tester.pump();
      expect(find.byIcon(Icons.radio_button_checked), findsOneWidget);
      expect(submitted, isNull);
      await tester.tap(find.byKey(StudioDriverKeys.userInputSubmit));
      await tester.pump();
      expect(submitted!.answers.single.answers, ['Reject']);
    },
  );
  testWidgets('custom answers survive navigation and submit with choices', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    UserInputResolutionCommand? submitted;
    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: UserInputView(
            payload: const InteractionPayloadSnapshot(
              rawBody: '',
              summary: '',
              toolName: '',
              formattedArguments: '',
              workingDirectory: '',
              questions: [
                UserQuestionView(
                  id: 'choices',
                  header: 'Choose',
                  question: '**Which choice?**\n\nPublic details',

                  options: [
                    UserQuestionOptionView(
                      label: 'Alpha',
                      description: 'First choice',
                    ),
                  ],
                ),
                UserQuestionView(
                  id: 'label',
                  header: 'Release label',
                  question: '',

                  options: [],
                ),
              ],
            ),
            enabled: true,
            error: 'Submission failed',
            onSubmit: (value) => submitted = value,
          ),
        ),
      ),
    );

    final custom = find.byKey(StudioDriverKeys.userInputFirstText);
    final label = find.byKey(StudioDriverKeys.userInputText('label'));
    final next = find.byKey(StudioDriverKeys.userInputSubmit);
    expect(custom, findsOneWidget);
    await tester.tap(find.text('Alpha'));
    expect(find.text('Which choice?', findRichText: true), findsOneWidget);
    expect(
      tester.getTopLeft(find.text('Public details', findRichText: true)).dy,
      greaterThan(
        tester.getTopLeft(find.text('Which choice?', findRichText: true)).dy,
      ),
    );
    final selection = tester.state<SelectableRegionState>(
      find.byType(SelectableRegion),
    );
    selection.selectAll(SelectionChangedCause.keyboard);
    await tester.pump();
    selection.contextMenuButtonItems
        .firstWhere((item) => item.type == ContextMenuButtonType.copy)
        .onPressed!();
    await tester.pump();
    expect(clipboard.single, contains('Choose'));
    expect(clipboard.single, contains('Which choice?'));
    expect(clipboard.single, contains('Public details'));
    expect(clipboard.single, contains('First choice'));
    expect(clipboard.single, contains('Submission failed'));
    await tester.enterText(custom, '  Another answer  ');
    await tester.tap(find.byTooltip('Copy question'));
    await tester.pump();
    expect(
      clipboard.last,
      'Choose\n**Which choice?**\n\nPublic details\n- Alpha — First choice',
    );
    expect(find.byTooltip('Copied'), findsOneWidget);
    expect(find.byIcon(Icons.check_rounded), findsOneWidget);
    await tester.pump(const Duration(milliseconds: 1500));
    expect(find.byTooltip('Copy question'), findsOneWidget);
    await tester.tap(next);
    await tester.pump();
    expect(tester.widget<TextField>(label).obscureText, isFalse);
    await tester.enterText(label, 'release label');
    await tester.tap(find.byTooltip('Copy question'));
    await tester.pump();
    expect(clipboard.last, 'Release label');
    await tester.tap(find.widgetWithIcon(TextButton, Icons.chevron_left));
    await tester.pump();
    expect(find.text('  Another answer  '), findsOneWidget);
    await tester.tap(next);
    await tester.pump();
    await tester.tap(next);
    await tester.pump();

    expect(submitted!.answers.map((answer) => answer.questionId), [
      'choices',
      'label',
    ]);
    expect(submitted!.answers[0].answers, ['Alpha', 'Another answer']);
    expect(submitted!.answers[1].answers, ['release label']);
  });

  testWidgets(
    'question choices support multiple answers and keyboard toggling',
    (tester) async {
      final clipboard = _recordClipboard();
      // testWidgets enables semantics and owns the handle's full lifetime.
      UserInputResolutionCommand? submitted;
      await tester.pumpWidget(
        MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: UserInputView(
              payload: const InteractionPayloadSnapshot(
                rawBody: '',
                summary: '',
                toolName: '',
                formattedArguments: '',
                workingDirectory: '',
                questions: [
                  UserQuestionView(
                    id: 'choices',
                    header: 'Choose',
                    question: '',

                    options: [
                      UserQuestionOptionView(label: 'Alpha', description: ''),
                      UserQuestionOptionView(label: 'Beta', description: ''),
                    ],
                  ),
                ],
              ),
              enabled: true,
              onSubmit: (value) => submitted = value,
            ),
          ),
        ),
      );
      await tester.tap(find.text('Alpha'));
      await tester.tap(find.text('Beta'));
      await tester.pump();
      expect(
        // The text and checked state must be exposed by one merged node.
        tester
            .getSemantics(find.text('Alpha'))
            .getSemanticsData()
            .flagsCollection
            .isChecked,
        CheckedState.isTrue,
      );
      await tester.tap(find.byKey(StudioDriverKeys.userInputSubmit));
      expect(submitted!.answers.single.questionId, 'choices');
      expect(submitted!.answers.single.answers, ['Alpha', 'Beta']);

      final alpha = tester.getRect(find.text('Alpha'));
      final mouse = await tester.startGesture(
        alpha.centerLeft + const Offset(1, 0),
        kind: PointerDeviceKind.mouse,
      );
      await mouse.moveTo(alpha.centerRight - const Offset(1, 0));
      await mouse.up();
      await tester.pump();
      final selection = tester.state<SelectableRegionState>(
        find.byType(SelectableRegion),
      );
      selection.contextMenuButtonItems
          .firstWhere((item) => item.type == ContextMenuButtonType.copy)
          .onPressed!();
      await tester.pump();
      expect(clipboard.single, 'Alpha');
      expect(
        tester
            .getSemantics(find.text('Alpha'))
            .getSemanticsData()
            .flagsCollection
            .isChecked,
        CheckedState.isTrue,
      );

      Focus.of(tester.element(find.text('Alpha'))).requestFocus();
      await tester.pump();
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pump();
      expect(
        tester
            .getSemantics(find.text('Alpha'))
            .getSemanticsData()
            .flagsCollection
            .isChecked,
        CheckedState.isFalse,
      );
      expect(
        tester
            .getSemantics(find.text('Beta'))
            .getSemanticsData()
            .flagsCollection
            .isChecked,
        CheckedState.isTrue,
      );
      await tester.tap(find.byKey(StudioDriverKeys.userInputSubmit));
      expect(submitted!.answers.single.answers, ['Beta']);
    },
  );

  testWidgets(
    'fallback answer freezes while unavailable and retains its draft',
    (tester) async {
      final clipboard = _recordClipboard();
      UserInputResolutionCommand? submitted;
      Widget host({required bool enabled}) => MaterialApp(
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: UserInputView(
            payload: const InteractionPayloadSnapshot(
              rawBody: '  Provide a value  ',
              summary: '',
              toolName: '',
              formattedArguments: '',
              workingDirectory: '',
              questions: [],
            ),
            enabled: enabled,
            error: 'Try again',
            onSubmit: (value) => submitted = value,
          ),
        ),
      );

      final input = find.byKey(StudioDriverKeys.fallbackUserInput);
      final submit = find.byKey(StudioDriverKeys.fallbackUserInputSubmit);
      await tester.pumpWidget(host(enabled: true));
      final selection = tester.state<SelectableRegionState>(
        find.byType(SelectableRegion),
      );
      selection.selectAll(SelectionChangedCause.keyboard);
      await tester.pump();
      selection.contextMenuButtonItems
          .firstWhere((item) => item.type == ContextMenuButtonType.copy)
          .onPressed!();
      await tester.pump();
      expect(clipboard.single, contains('Try again'));
      await tester.enterText(input, 'retained answer');
      await tester.tap(find.byTooltip('Copy question'));
      await tester.pump();
      expect(clipboard.last, 'Provide a value');
      await tester.pumpWidget(host(enabled: false));
      expect(tester.widget<TextField>(input).enabled, isFalse);
      expect(
        tester.widget<TextField>(input).controller!.text,
        'retained answer',
      );
      await tester.tap(submit);
      expect(submitted, isNull);

      await tester.pumpWidget(host(enabled: true));
      await tester.tap(submit);
      expect(submitted!.answers.single.questionId, 'answer');
      expect(submitted!.answers.single.answers, ['retained answer']);
    },
  );
}

List<String> _recordClipboard() {
  final writes = <String>[];
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.setData') {
      writes.add((call.arguments as Map)['text'] as String);
    }
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
  return writes;
}
