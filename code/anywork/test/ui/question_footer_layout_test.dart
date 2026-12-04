import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/interactions/views/user_input_view.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

void main() {
  testWidgets('ordinary questions remain operable in a 720 px window', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 720));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    const threadId = 'thread-main';
    final transport = RecordingDemoTransport();
    final graph = testAppGraph(
      statisticsFeed: const TestStatisticsFeedPort(),
      transport: transport,
      clientId: 'question-footer-layout',
    );
    await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
    graph.timeline.updateReadDemand(chatDemand);
    graph.setConversationPageVisible(true);
    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.selectThread(threadId),
      'select thread',
    );
    final session = graph.client.conversations.session(threadId);
    await pumpClientUntil(tester, () => session.state.hasSnapshot, 'snapshot');
    await transport.publishWorkspace(
      session.state.workspace!.copyWith(
        interactions: [
          PendingInteraction(
            id: 'question-footer',
            threadId: threadId,
            turnId: 'question-turn',
            kind: InteractionKind.userInput,
            title: 'Release notes',
            body: '',
            payload: UserInputInteractionPayload(
              questions: [
                UserQuestionView(
                  id: 'style',
                  header: '展示风格',
                  question: '发布说明应该使用哪种展示风格？',
                  isSecret: false,
                  options: List.generate(
                    8,
                    (index) => UserQuestionOptionView(
                      label: '选项 ${index + 1}',
                      description: '发布说明示例 ${index + 1}，含结论与风险提示。',
                    ),
                  ),
                ),
                const UserQuestionView(
                  id: 'notes',
                  header: '交付说明',
                  question: '还有哪些说明需要保留？',
                  isSecret: false,
                  options: [],
                ),
              ],
            ),
          ),
        ],
      ),
    );
    try {
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: MaterialApp(
            theme: pureStudioTheme(),
            locale: const Locale('zh'),
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: const Scaffold(body: AgentWorkspacePane(threadId: threadId)),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);

      final dock = find.byType(UserInputView);
      final option = find.byKey(StudioDriverKeys.userInputFirstOption);
      final next = find.byKey(StudioDriverKeys.userInputSubmit);
      expect(dock, findsOneWidget);
      expect(option.hitTestable(), findsOneWidget);
      await tester.tap(option);
      await tester.pumpAndSettle();
      expect(next.hitTestable(), findsOneWidget);
      await tester.tap(next);
      await tester.pumpAndSettle();
      final notes = find.byKey(StudioDriverKeys.userInputText('notes'));
      expect(notes.hitTestable(), findsOneWidget);
      await tester.enterText(notes, '风险提示单独成句。');
      expect(tester.widget<TextField>(notes).controller!.text, '风险提示单独成句。');
      expect(next.hitTestable(), findsOneWidget);
      final l10n = AppLocalizations.of(tester.element(dock));
      final firstDot = find.byTooltip(l10n.interactionQuestionTooltip(1));
      await tester.ensureVisible(firstDot);
      await tester.pumpAndSettle();
      expect(tester.getSize(firstDot), const Size(24, 24));
      // Hit the 24 × 24 target outside the visible 8 × 8 inactive dot.
      await tester.tapAt(tester.getTopLeft(firstDot) + const Offset(2, 2));
      await tester.pumpAndSettle();
      expect(find.text('展示风格'), findsOneWidget);
      expect(tester.takeException(), isNull);
    } finally {
      await tester.pumpWidget(const SizedBox.shrink());
      await pumpClientFuture(
        tester,
        graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
        'close test graph',
      );
    }
  });
}
