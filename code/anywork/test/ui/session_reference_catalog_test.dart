import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/features/conversation/composer/widgets/session_reference_catalog.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/session_reference_widgets.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/directory_feed.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

void main() {
  testWidgets('本项目连续分页后只展示其他项目，过滤空页仍可前进并能原路返回', (tester) async {
    final transport = _CatalogTransport();
    final bootstrap = await pumpClientFuture(
      tester,
      transport.readBootstrap(),
      'read fixture identities',
    );
    final root = bootstrap.threadDirectory.rows.firstWhere(
      (row) => row.isRootRow && row.backend is NativeAgentBackendView,
    );
    transport.localWorkspace = root.workspaceId;
    transport.directoryProjects = bootstrap.projectDirectory.values.toList();
    for (final row in bootstrap.threadDirectory.rows) {
      transport.seedThread(row);
    }
    for (final (id, workspace, title) in [
      ('local-one', root.workspaceId, '本项目第一条'),
      ('local-two', root.workspaceId, '本项目第二条'),
      ('cross-one', 'other-workspace', '其他项目第一条'),
      ('cross-two', 'other-workspace', '其他项目第二条'),
    ]) {
      transport.seedThread(
        root.copyWith(
          threadId: id,
          sessionId: 'session-$id',
          workspaceId: workspace,
          title: title,
        ),
      );
    }
    final graph = testAppGraph(
      transport: transport,
      clientId: 'session-reference-pages',
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close reference catalog',
      );
      expect(report.complete, isTrue, reason: '${report.unresolved}');
    });
    await pumpClientFuture(
      tester,
      graph.client.bootstrap(),
      'bootstrap reference catalog',
    );
    late StateSetter rebuild;
    String? query = '';
    SessionReferenceOptions? latest;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [appGraphProvider.overrideWithValue(graph)],
        child: MaterialApp(
          locale: const Locale('en'),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: StatefulBuilder(
              builder: (context, setState) {
                rebuild = setState;
                return SessionReferenceCatalog(
                  query: query,
                  workspaceId: root.workspaceId,
                  threadId: root.threadId,
                  builder: (options) {
                    latest = options;
                    return Column(
                      children: [
                        for (final candidate in options.candidates)
                          Text(candidate.reference.title),
                        TextButton(
                          key: const ValueKey('previous'),
                          onPressed: options.onPrevious,
                          child: const Text('Previous'),
                        ),
                        TextButton(
                          key: const ValueKey('next'),
                          onPressed: options.onNext,
                          child: const Text('Next'),
                        ),
                      ],
                    );
                  },
                );
              },
            ),
          ),
        ),
      ),
    );
    Future<void> ready(String label) async {
      await tester.pump();
      await pumpClientUntil(
        tester,
        () => latest != null && !latest!.loading,
        label,
      );
    }

    await ready('first local page');
    expect(find.text('本项目第一条'), findsOneWidget);
    expect(find.text('其他项目第一条'), findsNothing);
    expect(transport.requests.last.$1.workspaceId, root.workspaceId);
    final first = latest!.onNext!;
    await tester.tap(find.byKey(const ValueKey('next')));
    await ready('second local page');
    expect(find.text('本项目第二条'), findsOneWidget);
    expect(find.text('本项目第一条'), findsNothing);
    expect(transport.requests.last.$2.before, 'local-tail');
    first(); // A retired page callback cannot push a second boundary.
    await tester.pump();
    expect(find.text('本项目第二条'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('next')));
    await ready('filtered global page');
    expect(latest!.candidates, isEmpty); // This page only repeats local IDs.
    expect(latest!.onNext, isNotNull);
    expect(latest!.onPrevious, isNotNull);
    expect(transport.requests.last.$1.workspaceId, isNull);
    expect(latest!.groupLabel, 'Other projects');
    await tester.tap(find.byKey(const ValueKey('next')));
    await ready('first other-project page');
    expect(find.text('其他项目第一条'), findsOneWidget);
    expect(find.text('本项目第一条'), findsNothing);
    expect(find.text('本项目第二条'), findsNothing);
    expect(transport.requests.last.$2.before, 'cross-first');
    await tester.tap(find.byKey(const ValueKey('next')));
    await ready('last other-project page');
    expect(find.text('其他项目第二条'), findsOneWidget);
    expect(find.text('其他项目第一条'), findsNothing);
    expect(latest!.onNext, isNull);

    await tester.tap(find.byKey(const ValueKey('previous')));
    await ready('return to previous cross-project page');
    expect(find.text('其他项目第一条'), findsOneWidget);
    final requestCount = transport.requests.length;
    rebuild(() => query = null);
    await tester.pumpAndSettle();
    expect(latest!.candidates, isEmpty);
    expect(latest!.onNext, isNull);
    await pumpClientUntil(
      tester,
      () => graph.client.threadDirectory.observedWindows.isEmpty,
      'release the completion directory demand',
    );
    expect(graph.client.threadDirectory.observedWindows, isEmpty);
    expect(transport.requests.length, requestCount);
    rebuild(() => query = '新的查询');
    await ready('query resets preferred project and cursor');
    expect(transport.requests.last.$1.workspaceId, root.workspaceId);
    expect(transport.requests.last.$1.search, '新的查询');
    expect(transport.requests.last.$2.before, isNull);
    final currentCount = transport.requests.length;
    first(); // Same first-page boundary, but a different query generation.
    await tester.pump();
    expect(transport.requests.length, currentCount);
    expect(transport.requests.last.$2.before, isNull);
  });
}

/// Reuse the existing owned directory fixture for metadata and resource cleanup.
/// Only the bounded list payloads are scripted; Client/provider paging is real.
class _CatalogTransport extends RecordingDemoTransport
    with DirectoryFeedFixture {
  late String localWorkspace;
  final requests = <(DirectoryQuery, DirectoryWindow)>[];
  @override
  ClientScope get lifecycleScope => contentScope;

  @override
  Future<ThreadsObservationHandle> openThreadsObservation(
    DirectoryQuery query,
    DirectoryWindow window, {
    required ClientResourceId resourceId,
  }) async {
    requests.add((query, window));
    final source = await super.openThreadsObservation(
      query,
      window,
      resourceId: resourceId,
    );
    final (ids, next) = query.workspaceId != null
        ? window.before == null
              ? (<String>['local-one'], 'local-tail')
              : (<String>['local-two'], null)
        : switch (window.before) {
            null => (<String>['local-one', 'local-two'], 'cross-first'),
            'cross-first' => (<String>['cross-one'], 'cross-last'),
            _ => (<String>['cross-two'], null),
          };
    return _ScriptedPage(source, ids, next);
  }
}

class _ScriptedPage implements ThreadsObservationHandle {
  _ScriptedPage(this.source, this.ids, this.cursor);
  final ThreadsObservationHandle source;
  final List<String> ids;
  final String? cursor;
  @override
  ClientResourceId get resourceId => source.resourceId;
  @override
  Future<ThreadDirectoryFrame?> next() async {
    final frame = await source.next();
    if (frame == null) return null;
    return ThreadDirectoryFrame(
      query: frame.query,
      window: frame.window,
      stamp: frame.stamp,
      threadIds: ids,
      nextCursor: cursor,
    );
  }

  @override
  void requestClose() => source.requestClose();
  @override
  Future<void> close() => source.close();
  @override
  Future<void> retryClose() => source.retryClose();
}
