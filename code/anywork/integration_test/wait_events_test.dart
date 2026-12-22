import 'dart:async';
import 'dart:io';

import 'package:anywork/src/app/anywork_app.dart';
import 'package:anywork/src/app/app_composition.dart';
import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/studio_shutdown.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_view_state.dart';
import 'package:anywork/src/features/conversation/composer/views/prompt_composer_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_payload_reading.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_feed_projection.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_surface_view.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_repository_provider.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as path;

import 'support/history_turns.dart';
import 'support/timeline_observation.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  WidgetController.hitTestWarningShouldBeFatal = true;

  testWidgets(
    'independent process survives its Turn and exits after a later Turn sends EOF',
    (tester) async {
      final projects = Platform.environment['ANYWORK_WAIT_PROJECTS'];
      expect(
        projects,
        isNotNull,
        reason:
            'Use cargo xtask test-project --suite desktop --case wait_events',
      );
      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final graph = createProductionAppGraph();
      final container = ProviderContainer(
        overrides: [
          appGraphProvider.overrideWithValue(graph),
          statisticsRepositoryProvider.overrideWithValue(
            graph.statisticsRepository,
          ),
        ],
      );
      var shutdownComplete = false;
      addTearDown(() async {
        if (shutdownComplete) return;
        await tester.pumpWidget(const SizedBox.shrink());
        await graph.close(
          budget: ClientCloseBudget(const Duration(seconds: 10)),
        );
        container.dispose();
      });

      await graph.initialize();
      tester.testTextInput.register();
      addTearDown(tester.testTextInput.unregister);
      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: container,
          child: const AnyworkApp(enableDesktopHost: false),
        ),
      );
      graph.setConversationPageVisible(true);
      await graph.client.directoryCommands.openProject(
        path.join(projects!, 'process-across-turns'),
      );

      await _until(tester, () {
        final selection = graph.client.selection.state;
        final composer = tester
            .widgetList<PromptComposerView>(find.byType(PromptComposerView))
            .where((widget) => widget.state.enabled)
            .where(
              (widget) => switch (widget.targetKey) {
                StartComposerTarget(:final workspaceId) =>
                  workspaceId == selection.selectedProjectId,
                ThreadComposerTarget(:final threadId) =>
                  threadId == selection.selectedThreadId,
                _ => false,
              },
            );
        return !selection.needsOpen && composer.length == 1;
      }, 'production composer');
      final input = find.byKey(const ValueKey('composer-input'));
      Future<void> send(String prompt) async {
        await tester.enterText(input, prompt);
        await tester.pump();
        expect(tester.widget<TextField>(input).controller!.text, prompt);
        await tester.tap(find.byKey(StudioDriverKeys.composerSubmit));
      }

      await send('[[process_across_turns_start]]');

      String? threadId;
      await _until(
        tester,
        () {
          final selected = graph.client.selection.state.selectedThreadId;
          if (selected == null ||
              graph.client.conversations.visibleThreadId.value != selected) {
            return false;
          }
          threadId = selected;
          return true;
        },
        'selected process Thread',
        diagnostic: () {
          final selected = graph.client.selection.state.selectedThreadId;
          final state = selected == null
              ? null
              : graph.client.conversations.sessionState(selected);
          return 'selected=$selected visible=${graph.client.conversations.visibleThreadId.value} '
              'sync=${state?.sync.phase.name} error=${state?.sync.errorMessage} '
              'active=${state?.activeTurn?.turnId} last=${state?.lastTurn?.turnId}';
        },
      );
      final id = threadId!;
      final started = await waitForCompletedTurn(
        feeds: graph.client.transport,
        threadId: id,
        matches: (turn) => turn.inputId != null,
        description: 'Turn that starts an independent process',
        timeout: const Duration(minutes: 2),
      );
      ThreadActivityView? activity() =>
          graph.client.conversations.sessionState(id)?.activity;
      await tester.tap(find.byKey(StudioDriverKeys.statusAgentInfoButton));
      await tester.pump();
      late ThreadActivityToolEntry process;
      final statusActivity = find.descendant(
        of: find.byType(LiveStatusSurfaceView),
        matching: find.byKey(const ValueKey('conversation-activity')),
      );
      Finder backgroundTaskRow(String? taskId) =>
          find.byKey(ValueKey('agent-info-background-task:$taskId'));
      await _until(
        tester,
        () {
          final current = activity();
          if (current?.kind != ThreadActivityKind.idle) return false;
          final tasks = current!.tools.active;
          if (tasks.length != 1) return false;
          final running = tasks.single;
          if (running.kind != ThreadActivityTaskKind.process ||
              running.state != ThreadActivityToolState.running ||
              running.taskId == null) {
            return false;
          }
          process = running;
          return backgroundTaskRow(process.taskId).evaluate().length == 1 &&
              statusActivity.evaluate().isEmpty;
        },
        'Idle hides detached process in status bar and shows it in Agent Info sidebar',
        diagnostic: () {
          final current = activity();
          final tasks = current?.tools.active
              .map(
                (task) => '${task.kind.name}/${task.state.name}/${task.taskId}',
              )
              .join(', ');
          final sections = find
              .byKey(const ValueKey('agent-info-background-tasks'))
              .evaluate()
              .length;
          final processRows = current?.tools.active
              .where((task) => task.kind == ThreadActivityTaskKind.process)
              .map((task) => backgroundTaskRow(task.taskId).evaluate().length)
              .join(', ');
          final live = graph.timeline.liveStatus.value;
          final presented = tester
              .widgetList<LiveStatusSurfaceView>(
                find.byType(LiveStatusSurfaceView),
              )
              .map((surface) => surface.state.runtimeType)
              .join(', ');
          return 'activity=${current?.kind.name} tasks=[$tasks] '
              'sidebarSections=$sections processRows=[$processRows] '
              'livePhase=${live?.snapshot.phase.runtimeType} '
              'liveRevision=${live?.snapshot.revision} '
              'presented=[$presented] statusBars=${statusActivity.evaluate().length}';
        },
      );
      expect(process.originTurnId, started.turnId);
      expect(process.originProgramId, isNotEmpty);
      expect(process.domain, 'workspace');
      final processRow = backgroundTaskRow(process.taskId);
      expect(processRow, findsOneWidget);
      expect(statusActivity, findsNothing);

      await send('[[process_across_turns_close]]');
      final finished = await waitForCompletedTurn(
        feeds: graph.client.transport,
        threadId: id,
        matches: (turn) =>
            turn.inputId != null && turn.turnId != started.turnId,
        description: 'later Turn that closes the original stdin',
        timeout: const Duration(minutes: 2),
      );
      expect(finished.inputId, isNot(started.inputId));
      await _until(
        tester,
        () {
          final current = activity();
          final settled =
              current == null ||
              (current.kind == ThreadActivityKind.idle &&
                  current.tools.active.isEmpty);
          return settled && processRow.evaluate().isEmpty;
        },
        'original process leaves Agent Info sidebar after the second Turn',
        diagnostic: () {
          final state = graph.client.conversations.sessionState(id);
          final current = state?.activity;
          final tasks = current?.tools.active
              .map(
                (task) => '${task.kind.name}/${task.state.name}/${task.taskId}',
              )
              .join(', ');
          final live = graph.timeline.liveStatus.value;
          return 'metaRevision=${state?.meta?.revision} '
              'lastTurnId=${state?.meta?.lastTurn?.turnId} '
              'activity=${current?.kind.name} tasks=[$tasks] '
              'processRows=${processRow.evaluate().length} '
              'livePhase=${live?.snapshot.phase.runtimeType} '
              'liveRevision=${live?.snapshot.revision}';
        },
      );

      await _until(
        tester,
        () => graph.timeline.lease(id) != null,
        'timeline for the completed process',
      );
      final lease = graph.timeline.lease(id)!;
      final observed = TimelineObservation(tester, () => lease);
      late WorkGroupToolCall original;
      await _until(tester, () async {
        final groups = observed.main.whereType<TimelineWorkGroup>().toList(
          growable: false,
        );
        final matches = <WorkGroupToolCall>[];
        for (final work in groups) {
          final members = (await lease.loadWorkGroupMembers(work)).members;
          for (final head in members) {
            if (head.kind case ToolMemberHead(callId: final id)
                when id == process.callId && head.finishedAtMs != null) {
              matches.add(
                (await lease.readWorkMember(head, isCurrent: () => true)).member
                    as WorkGroupToolCall,
              );
            }
          }
        }
        if (matches.isEmpty) return false;
        original = matches.single;
        return true;
      }, 'terminal process in the originating Turn’s history');
      expect(original.turnId, started.turnId);
      expect(original.toolName, 'exec');
      expect(original.presentationContract, 'builtin.exec@3');
      expect(original.status, 'succeeded');
      final card = timelineFeedMember(original).toolCard;
      expect(card, isA<DecodedToolCard>());
      final decoded = (card as DecodedToolCard).value;
      expect(decoded.taskId, process.taskId);
      expect(decoded.exitCode, 0);

      graph.setConversationPageVisible(false);
      await tester.pumpWidget(const SizedBox.shrink());
      await _until(tester, () => lease.isReleased, 'timeline released');
      final shutdown = await runStudioShutdown(
        graph.client.transport,
        (_) {},
        remainingMs: 30000,
        closeClient: (budget) => graph.close(budget: budget),
        closeRoot: graph.closeLifecycleRoot,
      );
      expect(shutdown.shutdown.isClean, isTrue);
      expect(shutdown.shutdown.issues, isEmpty);
      expect(
        shutdown.shutdown.persistence,
        isA<DrainedStudioPendingPersistence>(),
      );
      shutdownComplete = true;
      container.dispose();
    },
    timeout: const Timeout(Duration(minutes: 4)),
  );
}

Future<void> _until(
  WidgetTester tester,
  FutureOr<bool> Function() ready,
  String description, {
  Duration timeout = const Duration(seconds: 60),
  String Function()? diagnostic,
}) async {
  final clock = Stopwatch()..start();
  while (!await ready()) {
    if (clock.elapsed >= timeout) {
      fail('Timed out waiting for $description; ${diagnostic?.call() ?? ''}');
    }
    await tester.pump(const Duration(milliseconds: 50));
    expect(tester.takeException(), isNull);
  }
}
