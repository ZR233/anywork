import 'dart:async';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_range_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

const _reference = ResourceContentRef(
  resourceId: 'resource',
  bytes: 7,
  mediaType: 'text/plain',
);

void main() {
  testWidgets(
    'body opens on demand, retries the same range and advances by bytes',
    (tester) async {
      final transport = RecordingDemoTransport();
      final graph = testAppGraph(
        transport: transport,
        clientId: 'timeline-body-feed',
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: testCloseBudget()),
          'close body Feed',
        );
        expect(report.complete, isTrue);
      });
      await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
      graph.timeline.updateReadDemand(chatDemand);
      graph.setConversationPageVisible(true);
      await pumpClientFuture(
        tester,
        graph.client.directoryCommands.selectThread('thread-main'),
        'open thread',
      );
      await pumpClientFuture(
        tester,
        timelineReady(graph.timeline, 'thread-main'),
        'initial reset',
      );
      final feed = transport.feedFor('thread-main');
      var requests = 0;
      feed.onReadResource = (_, _, offset, _) async {
        requests++;
        if (requests == 1) {
          throw StateError('body temporarily unavailable');
        }
        if (requests == 2) {
          return const ResourceWindow(
            offset: 0,
            text: '你',
            totalBytes: 7,
            eof: true,
          );
        }
        return offset == 0
            ? const ResourceWindow(
                offset: 0,
                text: '你',
                totalBytes: 7,
                eof: false,
              )
            : const ResourceWindow(
                offset: 3,
                text: 'tail',
                totalBytes: 7,
                eof: true,
              );
      };
      final lease = graph.timeline.lease('thread-main')!;
      await tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: TimelineResourceRangeView(
              itemId: 'row',
              field: 'body',
              label: 'Deferred body',
              resource: _reference,
              reader: (
                identity: lease,
                generation: null,
                isActive: () => lease.canRead,
                readResourceWindow: lease.readResourceWindow,
              ),
            ),
          ),
        ),
      );
      expect(feed.resourceRequests, isEmpty);
      await tester.tap(find.text('Deferred body'));
      await tester.pumpAndSettle();
      expect(feed.resourceRequests.single.resourceId, _reference.resourceId);
      expect(feed.resourceRequests.single.offset, 0);
      expect(
        find.textContaining('body temporarily unavailable'),
        findsOneWidget,
      );
      await tester.tap(find.textContaining('body temporarily unavailable'));
      await tester.pumpAndSettle();
      expect(
        find.textContaining(
          'Resource window does not match the requested interval',
        ),
        findsOneWidget,
      );
      expect(find.text('你'), findsNothing);
      await tester.tap(find.textContaining('Resource window does not match'));
      await tester.pumpAndSettle();
      expect(find.text('你'), findsOneWidget);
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
      await tester.tap(
        find.byKey(StudioDriverKeys.timelineContentCopyWindow('row', 'body')),
      );
      await tester.pump();
      expect(copied, '你');

      final next = find.byKey(
        StudioDriverKeys.timelineContentNextWindow('row', 'body'),
      );
      await tester.tap(next);
      await tester.pumpAndSettle();
      expect(find.text('tail'), findsOneWidget);
      expect(next, findsNothing);
      expect(feed.resourceRequests, [
        (
          threadId: 'thread-main',
          resourceId: _reference.resourceId,
          offset: 0,
          maxBytes: 8 * 1024,
        ),
        (
          threadId: 'thread-main',
          resourceId: _reference.resourceId,
          offset: 0,
          maxBytes: 8 * 1024,
        ),
        (
          threadId: 'thread-main',
          resourceId: _reference.resourceId,
          offset: 0,
          maxBytes: 8 * 1024,
        ),
        (
          threadId: 'thread-main',
          resourceId: _reference.resourceId,
          offset: 3,
          maxBytes: 8 * 1024,
        ),
      ]);

      final late = Completer<ResourceWindow>();
      feed.onReadResource = (_, _, _, _) => late.future;
      final pending = lease.readResourceWindow(
        _reference.resourceId,
        offset: 0,
        maxBytes: 64 * 1024,
      );
      final rejected = expectLater(
        pending,
        throwsA(
          isA<StateError>().having(
            (error) => error.message,
            'message',
            contains('retired'),
          ),
        ),
      );
      await pumpClientFuture(
        tester,
        graph.client.directoryCommands.selectThread('thread-alt'),
        'retire original Feed',
      );
      expect(lease.isRetired, isTrue);
      late.complete(
        const ResourceWindow(
          offset: 0,
          text: 'retired',
          totalBytes: 7,
          eof: true,
        ),
      );
      await pumpClientFuture(tester, rejected, 'retired read rejected');
      expect(find.text('retired'), findsNothing);
    },
  );
}
