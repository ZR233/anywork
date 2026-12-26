import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_connector.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

const _threadId = 'thread-main';
const _pendingId = 'still-pending';
const _pendingLabel = 'Waiting to be included in a model request';
const _reference = SessionReference(
  threadId: 'source-reference-root',
  title: '发布计划',
  workspaceId: 'other-project',
);

final class _PendingTransport extends RecordingDemoTransport {
  @override
  SessionMetaSnapshot testMapSessionMeta(SessionMetaSnapshot snapshot) =>
      sessionMetaFixture(snapshot, pendingInputIds: const [_pendingId]);
}

void main() {
  testWidgets(
    'a historical input row only shows pending while its exact ID is unconsumed',
    (tester) async {
      final transport = _PendingTransport()
        ..onFeedOpened = (feed) {
          feed.mapReset = (reset) => TimelineReset(
            items: [
              TimelineUserMessage(
                id: 'msg:10',
                seq: 10,
                channel: 'user',
                inputId: 'already-consumed',
                text: '',
                sessionReferences: const [_reference],
                attachments: const [],
              ),
              TimelineUserMessage(
                id: 'msg:11',
                seq: 11,
                channel: 'user',
                inputId: _pendingId,
                text: 'Same input text',
                attachments: const [],
              ),
            ],
            hasMoreOlder: false,
            revision: reset.revision,
          );
        };
      final graph = testAppGraph(
        transport: transport,
        clientId: 'pending-timeline-input',
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: testCloseBudget()),
          'close timeline',
        );
        expect(report.complete, isTrue);
      });
      await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
      graph.timeline.updateReadDemand(chatDemand);
      graph.setConversationPageVisible(true);
      await pumpClientFuture(
        tester,
        graph.client.directoryCommands.selectThread(_threadId),
        'open saved session',
      );
      await pumpClientFuture(
        tester,
        timelineReady(graph.timeline, _threadId),
        'reconstruct the history and current input state',
      );

      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: MaterialApp(
            theme: pureStudioTheme(),
            locale: const Locale('en'),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            home: const Scaffold(body: TimelineConnector(threadId: _threadId)),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(tester.takeException(), isNull);

      final oldRow = find.byKey(StudioDriverKeys.timelineRow('msg:10'));
      final pendingRow = find.byKey(StudioDriverKeys.timelineRow('msg:11'));
      final badge = find.byTooltip(_pendingLabel);
      expect(oldRow, findsOneWidget);
      expect(pendingRow, findsOneWidget);
      expect(
        find.descendant(of: oldRow, matching: find.text('发布计划')),
        findsOneWidget,
      );
      // A reference-only accepted input must not be optimized away as empty.
      final referenceAgain = find.descendant(
        of: oldRow,
        matching: find.byTooltip('Reference again'),
      );
      expect(referenceAgain, findsOneWidget);
      await tester.tap(referenceAgain);
      await tester.pumpAndSettle();
      expect(
        graph.client.drafts
            .existingComposer(_threadId)!
            .state
            .sessionReferences,
        [_reference],
      );
      expect(badge, findsOneWidget);
      expect(find.descendant(of: pendingRow, matching: badge), findsOneWidget);
      final oldRowElement = tester.element(oldRow);
      final pendingRowElement = tester.element(pendingRow);

      final feed = transport.feedFor(_threadId);
      Future<void> publishInputState(List<String> pendingInputIds) async {
        final base = feed.sessionMetaSnapshot;
        await pumpClientFuture(
          tester,
          feed.emitAndWait(
            ConversationSessionMeta(
              snapshot: sessionMetaFixture(
                base,
                clearExecution: true,
                revision: base.revision + 1,
                pendingInputIds: pendingInputIds,
              ),
            ),
          ),
          'publish the original input membership',
        );
        await tester.pumpAndSettle();
      }

      // No active execution does not settle a previously accepted input.
      await publishInputState(const [_pendingId]);
      expect(find.descendant(of: pendingRow, matching: badge), findsOneWidget);

      // Model-request admission removes only the marker; no second history record
      // or resend is needed, and the original rows retain their identity.
      await publishInputState(const []);
      expect(badge, findsNothing);
      expect(tester.element(oldRow), same(oldRowElement));
      expect(tester.element(pendingRow), same(pendingRowElement));
    },
  );
}
