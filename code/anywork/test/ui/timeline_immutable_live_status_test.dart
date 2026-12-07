import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/timeline_commands.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_connector.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/completion_run_connector.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_bar.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/views/timeline_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_attachments_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/completion_run_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/conversation_current_views.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/work_group_member_view.dart';
import 'package:anywork/src/infrastructure/demo/studio_demo_api.dart'
    show demoWorkMemberHead;
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/conversation_feed_fixtures.dart';
import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';
import '../support/work_group_forwarding_fixtures.dart';

const _threadId = 'thread-main';

class _ImageAttachmentTransport extends RecordingDemoTransport {
  _ImageAttachmentTransport(this.png);

  final Uint8List png;
  final reads = <(String, String)>[];

  @override
  Future<Uint8List> readThreadAttachment(
    String threadId,
    String attachmentId,
  ) async {
    reads.add((threadId, attachmentId));
    return png;
  }
}

void main() {
  testWidgets(
    'live footer folds background processes into Working and hides them outside Working',
    (tester) async {
      final transport = RecordingDemoTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
        clientId: 'live-status-background-command',
      );
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: testCloseBudget()),
          'close live footer fixture',
        );
        expect(report.complete, isTrue);
      });
      await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: MaterialApp(
            theme: pureStudioTheme(),
            locale: const Locale('en'),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            home: const Scaffold(
              body: Column(
                children: [
                  Expanded(child: TimelineConnector(threadId: _threadId)),
                  Flexible(child: LiveStatusBar(threadId: _threadId)),
                ],
              ),
            ),
          ),
        ),
      );
      graph.setConversationPageVisible(true);
      await pumpClientFuture(
        tester,
        graph.client.directoryCommands.selectThread(_threadId),
        'open conversation',
      );
      await pumpClientFuture(
        tester,
        timelineReady(graph.timeline, _threadId),
        'initial reset',
      );
      final feed = transport.feedFor(_threadId);
      final session = graph.client.conversations.session(_threadId);
      const background = ThreadActivityToolEntry(
        callId: 'background-command',
        taskId: 'background-pid',
        name: 'exec',
        summary: 'sleep 60',
        arguments: ThreadActivityArgumentsKind.commandLine,
        state: ThreadActivityToolState.running,
        kind: ThreadActivityTaskKind.process,
        originTurnId: 'previous-turn',
        originProgramId: 'previous-program',
        domain: 'host',
        outputPreview: 'Background output',
        backgroundExecution: ToolExecutionMetadata(
          domain: 'host',
          cwd: '/host/background',
        ),
      );
      const current = ThreadActivityToolEntry(
        callId: 'current-command',
        taskId: 'current-pid',
        name: 'exec',
        summary: 'pwd',
        arguments: ThreadActivityArgumentsKind.commandLine,
        state: ThreadActivityToolState.running,
        kind: ThreadActivityTaskKind.process,
        originTurnId: 'current-turn',
        originProgramId: 'current-program',
        domain: 'workspace',
      );
      var activityRevision = 0;
      Future<void> publishActivity(
        ThreadActivityKind? kind,
        List<ThreadActivityToolEntry> active,
        String? turnId,
      ) async {
        await pumpClientFuture(
          tester,
          transport.publishWorkspace(
            session.state.workspace!.copyWith(
              activity: kind == null
                  ? null
                  : ThreadActivityView(
                      threadId: _threadId,
                      identity: 'process-activity',
                      revision: ++activityRevision,
                      turnId: turnId,
                      kind: kind,
                      summary: '',
                      tools: ThreadActivityTools(
                        count: active.length,
                        active: active,
                      ),
                    ),
            ),
          ),
          'publish active processes in session metadata',
        );
        expect(session.state.activity?.tools.active ?? [], active);
      }

      var revision = feed.liveStatusSnapshot.revision;
      Future<void> show(LiveStatusPhase phase) async {
        await pumpClientFuture(
          tester,
          feed.emitAndWait(
            ConversationLiveStatus(
              snapshot: LiveStatusSnapshot(revision: ++revision, phase: phase),
            ),
          ),
          'deliver ${phase.runtimeType}',
        );
        await tester.pump();
      }

      Finder inFooter(Finder child) =>
          find.descendant(of: find.byType(LiveStatusBar), matching: child);
      final members = inFooter(find.byType(WorkGroupMemberView));
      final header = inFooter(
        find.byKey(const ValueKey('live-work-header:thread-main')),
      );
      final sleepText = inFooter(find.textContaining('sleep 60'));
      final pwdText = inFooter(find.textContaining('pwd'));

      await publishActivity(ThreadActivityKind.thinking, const [
        background,
        current,
      ], 'current-turn');
      await show(
        LiveStatusWorking(
          reasoningPreview: 'Checking current directory',
          items: [
            const WorkGroupReasoning(
              payloadJson: '{}',
              id: 'reasoning:current',
              seq: 1,
              text: 'Use the current worktree',
              summary: 'Checking current directory',
              outcome: 'running',
            ),
            WorkGroupToolCall(
              id: 'tool:current-command',
              seq: 2,
              callId: 'current-command',
              toolName: 'exec',
              presentationContract: 'builtin.exec@3',
              status: 'running',
              summary: 'pwd',
              arguments: '{"command":"pwd","cwd":"/workspace/current"}',
              payloadJson: '{}',
            ),
          ],
        ),
      );
      expect(header, findsOneWidget);
      expect(members, findsNothing);

      await tester.tap(header);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      expect(members, findsNWidgets(3));
      expect(pwdText, findsOneWidget);
      expect(sleepText, findsOneWidget);

      await publishActivity(ThreadActivityKind.responding, const [
        background,
      ], 'current-turn');
      await show(
        const LiveStatusStreamingText(
          attemptId: 'attempt-1',
          itemId: 'reply',
          text: 'Current reply',
        ),
      );
      final response = inFooter(find.byType(ConversationCurrentWindowView));
      expect(
        tester.widget<ConversationCurrentWindowView>(response).text,
        'Current reply',
      );
      expect(members, findsNothing);
      expect(sleepText, findsNothing);

      await publishActivity(ThreadActivityKind.idle, const [
        background,
      ], 'previous-turn');
      await show(const LiveStatusIdle());
      expect(response, findsNothing);
      expect(sleepText, findsNothing);
      expect(
        inFooter(find.byKey(const ValueKey('conversation-activity'))),
        findsNothing,
      );

      // Next Working turn brings the still-running background process back inside the work group.
      await publishActivity(ThreadActivityKind.thinking, const [
        background,
      ], 'next-turn');
      await show(LiveStatusWorking(items: const [], startedAtMs: 300));
      expect(header, findsOneWidget);
      expect(sleepText, findsOneWidget);

      await publishActivity(null, const [], null);
    },
  );

  testWidgets('live and loaded historical groups share forwarding disclosure', (
    tester,
  ) async {
    final parent = forwardingExec(
      seq: 2,
      forwardedCallIds: ['second', 'first'],
    );
    final first = forwardingTool(callId: 'first', seq: 3);
    final second = forwardingTool(
      callId: 'second',
      seq: 4,
      name: 'Second operation',
    );
    final members = <WorkGroupMember>[parent, first, second];
    final transport = RecordingDemoTransport()
      ..onFeedOpened = (feed) {
        feed.mapReset = (reset) => TimelineReset(
          items: [
            feedUser('msg:1', 1, 'Inspect the project', inputId: 'input-1'),
            const TimelineWorkGroup(
              id: 'work:2',
              firstSeq: 2,
              lastSeq: 4,
              afterBoundarySeq: 1,
              beforeBoundarySeq: 5,
              memberCount: 3,
              summary: '',
              status: WorkGroupStatus.completed,
            ),
            feedAssistant('msg:5', 5, 'Inspection finished', turnId: 'turn-1'),
          ],
          hasMoreOlder: false,
          revision: reset.revision,
        );
        final pageTwo = forwardingTool(
          callId: 'third',
          seq: 5,
          name: 'Page two tool',
        );
        feed.onReadWorkMember = (reference, _) async => WorkMemberDetail(
          [...members, pageTwo].singleWhere((member) => member.id == reference),
        );
        feed.onLoadMembers = (_, _, cursor) async => switch (cursor) {
          null => WorkGroupMemberPage(
            members: members.map(demoWorkMemberHead),
            next: 'page-two',
          ),
          'page-two' => WorkGroupMemberPage(
            members: [demoWorkMemberHead(pageTwo)],
          ),
          _ => throw StateError('Unexpected work group cursor'),
        };
      };
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
      clientId: 'forwarding-live-history',
    );
    await tester.binding.setSurfaceSize(const Size(1000, 1100));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    addTearDown(() async {
      await tester.pumpWidget(const SizedBox.shrink());
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close forwarding fixture',
      );
      expect(report.complete, isTrue);
    });
    await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
    await tester.pumpWidget(
      ProviderScope(
        overrides: [appGraphProvider.overrideWithValue(graph)],
        child: MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('en'),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: const Scaffold(
            body: Column(
              children: [
                Expanded(child: TimelineConnector(threadId: _threadId)),
                LiveStatusBar(threadId: _threadId),
              ],
            ),
          ),
        ),
      ),
    );
    graph.setConversationPageVisible(true);
    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.selectThread(_threadId),
      'select forwarding thread',
    );
    await pumpClientFuture(
      tester,
      timelineReady(graph.timeline, _threadId),
      'forwarding reset',
    );
    final lease = graph.timeline.lease(_threadId)!;
    final originalMessages = lease.controller.messages.toList();
    final feed = transport.feedFor(_threadId);
    expect(feed.memberRequests, isEmpty);
    feed.emit(
      ConversationLiveStatus(
        snapshot: LiveStatusSnapshot(
          revision: 10,
          phase: LiveStatusWorking(items: members),
        ),
      ),
    );
    final liveDisclosure = find.byKey(
      const ValueKey('live-work-disclosure:thread-main'),
    );
    await pumpClientUntil(
      tester,
      () => liveDisclosure.evaluate().isNotEmpty,
      'live group visible',
    );
    await tester.tap(liveDisclosure);
    await pumpClientUntil(
      tester,
      () => find.text('Inspect project · Completed').evaluate().isNotEmpty,
      'projected live members',
    );
    expect(find.text('Second operation · Completed'), findsOneWidget);
    expect(find.text('exec · Completed'), findsNothing);
    expect(feed.memberRequests, isEmpty);
    expect(feed.detailRequests, isEmpty);

    await tester.tap(
      find.byKey(const ValueKey('completion-run-header:work:2')),
    );
    await pumpClientUntil(
      tester,
      () => find.text('Inspect project · Completed').evaluate().length == 2,
      'projected historical members',
    );
    // Members mount at the start of the disclosure animation while still
    // clipped. Finish that animation before scrolling or hit-testing them.
    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('Second operation · Completed'), findsNWidgets(2));
    expect(find.text('exec · Completed'), findsNothing);
    expect(feed.memberRequests, [(afterSeq: 1, beforeSeq: 5, cursor: null)]);
    expect(feed.detailRequests, isEmpty);

    final nextPage = find.byTooltip('Next page');
    await tester.ensureVisible(nextPage);
    await tester.pump();
    await tester.tap(nextPage);
    await pumpClientUntil(
      tester,
      () => find.text('Page two tool · Completed').evaluate().isNotEmpty,
      'next historical member page',
    );
    expect(find.text('Inspect project · Completed'), findsOneWidget);
    expect(feed.detailRequests, isEmpty);
    expect(feed.memberRequests.last, (
      afterSeq: 1,
      beforeSeq: 5,
      cursor: 'page-two',
    ));

    final previousPage = find.byTooltip('Previous page');
    await tester.ensureVisible(previousPage);
    await tester.pump();
    await tester.tap(previousPage);
    await pumpClientUntil(
      tester,
      () => find.text('Inspect project · Completed').evaluate().length == 2,
      'previous historical member page',
    );
    expect(find.text('Page two tool · Completed'), findsNothing);
    expect(feed.detailRequests, isEmpty);
    expect(feed.memberRequests.last, (afterSeq: 1, beforeSeq: 5, cursor: null));

    for (final scope in [
      find.byType(CompletionRunConnector),
      find.byType(LiveStatusBar),
    ]) {
      final target = find.descendant(
        of: scope,
        matching: find.text('Inspect project · Completed'),
      );
      expect(target, findsOneWidget);
      await tester.ensureVisible(target);
      // Scrolling invalidates layout; hit-test only after the next frame.
      await tester.pump();
      expect(target.hitTestable(), findsOneWidget);
      await tester.tap(target.hitTestable());
      await tester.pump(const Duration(milliseconds: 300));
      if (scope.evaluate().single.widget is CompletionRunConnector) {
        final inlineParent = find.descendant(
          of: scope,
          matching: find.byKey(ValueKey(parent.id)),
        );
        await pumpClientUntil(
          tester,
          () => inlineParent.evaluate().isNotEmpty,
          'forwarding body mounted after the target detail loads',
        );
        await tester.ensureVisible(inlineParent);
        await tester.pump();
      }
      await pumpClientUntil(
        tester,
        () => find
            .descendant(
              of: scope,
              matching: find.text('return inspect_project()'),
            )
            .evaluate()
            .isNotEmpty,
        'forwarding detail appears on demand',
      );
      expect(
        find.descendant(
          of: scope,
          matching: find.text('return inspect_project()'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: scope,
          matching: find.text('Original child result'),
        ),
        findsOneWidget,
      );
    }
    final historicalParent = find.descendant(
      of: find.byType(CompletionRunConnector),
      matching: find.text('return inspect_project()'),
    );
    await tester.ensureVisible(historicalParent);
    await tester.pump();
    await pumpClientUntil(
      tester,
      () => feed.detailRequests.contains((parent.id, null)),
      'visible forwarding parent detail requested',
    );
    expect(feed.detailRequests, [(first.id, null), (parent.id, null)]);
    expect(find.text('exec · Completed'), findsNothing);
    expect(find.text('Original child result'), findsNWidgets(2));
    expect(lease.controller.messages, originalMessages);
    expect(members, [parent, first, second]);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'live work lazily displays a decoded tool image and leaves sealed rows intact',
    (tester) async {
      final png = base64Decode(
        'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC',
      );
      final transport = _ImageAttachmentTransport(png)
        ..onFeedOpened = (feed) {
          feed.mapReset = (reset) => TimelineReset(
            items: [feedUser('msg:1', 1, 'First prompt', inputId: 'input-1')],
            hasMoreOlder: false,
            revision: reset.revision,
          );
        };
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
        clientId: 'timeline-live-feed',
      );
      await tester.binding.setSurfaceSize(const Size(850, 850));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      addTearDown(() async {
        await tester.pumpWidget(const SizedBox.shrink());
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: testCloseBudget()),
          'close live status fixture',
        );
        expect(report.complete, isTrue);
      });
      await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
      await tester.pumpWidget(
        ProviderScope(
          overrides: [appGraphProvider.overrideWithValue(graph)],
          child: MaterialApp(
            theme: pureStudioTheme(),
            locale: const Locale('en'),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            home: const Scaffold(
              body: Column(
                children: [
                  Expanded(child: TimelineConnector(threadId: _threadId)),
                  LiveStatusBar(threadId: _threadId),
                ],
              ),
            ),
          ),
        ),
      );
      graph.setConversationPageVisible(true);
      await pumpClientFuture(
        tester,
        graph.client.directoryCommands.selectThread(_threadId),
        'open conversation',
      );
      await pumpClientFuture(
        tester,
        timelineReady(graph.timeline, _threadId),
        'initial reset',
      );
      final lease = graph.timeline.lease(_threadId)!;
      final feed = transport.feedFor(_threadId);
      final input = lease.controller.messages.single;
      var revision = 10;
      void status(LiveStatusPhase phase) => feed.emit(
        ConversationLiveStatus(
          snapshot: LiveStatusSnapshot(revision: revision++, phase: phase),
        ),
      );
      Finder liveText(String text) => find.descendant(
        of: find.byType(LiveStatusBar),
        matching: find.text(text, findRichText: true),
      );

      const imageCallId = 'call-2';
      const attachmentId = 'archived-chart';
      const contract = 'builtin.view_image@1';
      final image = chatPresentation(
        'work:2',
        type: 'tool',
        contract: 'anywork.event/3',
        data: {
          'invocation': {
            'toolCallId': imageCallId,
            'name': 'view_image',
            'presentationContract': contract,
          },
          'state': {
            'kind': 'succeeded',
            'output': {
              'attachments': [
                {
                  'id': attachmentId,
                  'modality': 'image',
                  'mediaType': 'image/png',
                  'byteSize': png.length,
                  'filename': 'chart.png',
                },
              ],
            },
          },
        },
        bodies: [inlineBody('tool.arguments', '{"path":"assets/chart.png"}')],
      );
      const fileCallId = 'call-deferred-files';
      const fileContract = 'builtin.show_files@1';
      final files = chatPresentation(
        'live-files',
        type: 'tool',
        contract: 'anywork.event/3',
        data: {
          'invocation': {
            'toolCallId': fileCallId,
            'name': 'show_files',
            'presentationContract': fileContract,
          },
          'state': {'kind': 'succeeded'},
        },
        bodies: [inlineBody('tool.arguments', '{"files":[]}')],
      );
      status(
        LiveStatusWorking(
          items: [
            WorkGroupToolCall(
              id: image.id,
              seq: 2,
              callId: imageCallId,
              toolName: 'view_image',
              presentationContract: contract,
              status: 'succeeded',
              summary: 'Read chart.png',
              payloadJson: image.raw!,
            ),
            WorkGroupToolCall(
              id: files.id,
              seq: 3,
              callId: fileCallId,
              toolName: 'show_files',
              presentationContract: fileContract,
              status: 'succeeded',
              summary: 'Show files',
              payloadJson: jsonEncode({
                ...jsonDecode(files.raw!) as Map<String, Object?>,
                'files': [
                  {
                    'status': 'failed',
                    'filename': 'chart.png',
                    'message': {
                      'resourceId': '01930bd0-6100-7000-8000-000000000004',
                      'bytes': 17000,
                      'mediaType': 'text/plain',
                    },
                  },
                ],
              }),
            ),
          ],
        ),
      );
      final liveWork = find.byKey(
        const ValueKey('live-work-disclosure:thread-main'),
      );
      await pumpClientUntil(
        tester,
        () => liveWork.evaluate().isNotEmpty,
        'working status',
      );
      final liveMember = find.descendant(
        of: find.byType(LiveStatusBar),
        matching: find.byType(WorkGroupMemberView),
      );
      expect(liveMember, findsNothing);
      expect(transport.reads, isEmpty);
      await tester.tap(liveWork);
      await pumpClientUntil(
        tester,
        () => liveMember.evaluate().length == 2,
        'working status members',
      );
      expect(
        find.descendant(
          of: liveMember,
          matching: find.byType(TimelineToolItemView),
        ),
        findsOneWidget,
      );
      final fileCard = find.descendant(
        of: liveMember,
        matching: find.byType(TimelineAttachmentsView),
      );
      expect(fileCard, findsOneWidget);
      expect(
        find.descendant(of: fileCard, matching: find.text('chart.png')),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('live-work-header:thread-main')),
          matching: find.byType(ListTile),
        ),
        findsNothing,
      );
      expect(lease.controller.messages.single, same(input));
      expect(feed.memberRequests, isEmpty);
      expect(transport.reads, isEmpty);

      final tool = find.descendant(
        of: liveMember,
        matching: find.byKey(StudioDriverKeys.viewImageTool(imageCallId)),
      );
      // The group mounts its members before the disclosure animation ends.
      await tester.pump(const Duration(milliseconds: 300));
      expect(tool.hitTestable(), findsOneWidget);
      await tester.tap(tool.hitTestable());
      await tester.pump();
      expect(transport.reads, [(_threadId, attachmentId)]);
      final thumbnail = find.descendant(of: tool, matching: find.byType(Image));
      // Mount the Image in the real async zone so the engine can finish decoding.
      await tester.runAsync(() async {
        await tester.pump();
        await precacheImage(
          tester.widget<Image>(thumbnail).image,
          tester.element(thumbnail),
        ).timeout(const Duration(seconds: 5));
      });
      await tester.pump(const Duration(milliseconds: 300));
      final decoded = find.descendant(
        of: thumbnail,
        matching: find.byType(RawImage),
      );
      expect(decoded.hitTestable(), findsOneWidget);
      final frame = tester.widget<RawImage>(decoded).image;
      expect((frame?.width, frame?.height), (1, 1));
      expect(transport.reads, [(_threadId, attachmentId)]);
      expect(liveWork, findsOneWidget);

      const streaming = LiveStatusStreamingText(
        attemptId: 'attempt-1',
        itemId: 'stream-1',
        text: 'Streaming draft',
      );
      status(streaming);
      await pumpClientUntil(
        tester,
        () => liveText('Streaming draft').evaluate().isNotEmpty,
        'streaming status',
      );
      expect(
        find.descendant(
          of: find.byType(TimelineConnector),
          matching: find.text('Streaming draft'),
        ),
        findsNothing,
      );
      expect(lease.controller.messages.single, same(input));
      expect(feed.resourceRequests, isEmpty);

      final session = graph.client.conversations.session(_threadId);
      await pumpClientFuture(
        tester,
        transport.publishWorkspace(
          session.state.workspace!.copyWith(
            interactions: const [
              PendingInteraction(
                id: 'int-suppress',
                threadId: _threadId,
                turnId: 'turn-1',
                kind: InteractionKind.toolApproval,
                title: 'Run shell',
                body: 'pwd',
                payload: UnknownInteractionPayload(),
              ),
            ],
          ),
        ),
        'publish pending interaction to suppress live surface',
      );
      await pumpClientUntil(
        tester,
        () => liveText('Streaming draft').evaluate().isEmpty,
        'interaction suppresses the live surface',
      );
      await pumpClientFuture(
        tester,
        transport.publishWorkspace(
          session.state.workspace!.copyWith(interactions: const []),
        ),
        'clear pending interaction',
      );
      expect(lease.controller.messages.single, same(input));

      final member = Completer<List<WorkGroupMember>>();
      addTearDown(() {
        if (!member.isCompleted) member.complete(const []);
      });
      feed.onLoadMembers = (_, _, _) async => WorkGroupMemberPage(
        members: (await member.future).map(demoWorkMemberHead),
      );
      final file = chatPresentation(
        'msg:4',
        type: 'tool',
        data: {
          'invocation': {
            'toolCallId': 'file-call',
            'name': 'show_files',
            'presentationContract': 'builtin.show_files@1',
          },
          'state': {'kind': 'succeeded'},
        },
      );
      final filePayload = jsonEncode({
        ...jsonDecode(file.raw!) as Map<String, Object?>,
        'caption': 'Delivery files',
        'files': [
          {
            'status': 'ready',
            'filename': 'notes.md',
            'modality': 'file',
            'resource': {
              'resourceId': '01930bd0-6100-7000-8000-000000000005',
              'bytes': 8,
              'mediaType': 'text/markdown',
            },
            'origin': {'kind': 'archive'},
          },
        ],
      });
      feed.emit(
        ConversationTimeline(
          patch: TimelineAppend(
            items: [
              const TimelineWorkGroup(
                id: 'work:2',
                firstSeq: 2,
                lastSeq: 3,
                afterBoundarySeq: 1,
                beforeBoundarySeq: 4,
                memberCount: 1,
                summary: 'Completed work',
                status: WorkGroupStatus.completed,
              ),
              TimelineStandaloneTool(
                id: 'msg:4',
                seq: 4,
                callId: 'file-call',
                toolName: 'show_files',
                presentationContract: 'builtin.show_files@1',
                state: 'succeeded',
                summary: 'Show files',
                payloadJson: filePayload,
              ),
              feedAssistant(
                'msg:5',
                5,
                'Final answer from turn 1',
                turnId: 'turn-1',
              ),
            ],
          ),
        ),
      );
      status(const LiveStatusIdle());
      await pumpClientUntil(
        tester,
        () => find
            .byKey(StudioDriverKeys.timelineRow('msg:4'))
            .evaluate()
            .isNotEmpty,
        'file row inserted alongside the sealed work group',
      );
      expect(find.byType(CompletionRunView), findsOneWidget);
      expect(find.text('notes.md'), findsOneWidget);
      expect(feed.resourceRequests, isEmpty);
      expect(lease.controller.messages.map((row) => row.id), [
        'msg:1',
        'work:2',
        'msg:4',
        'msg:5',
      ]);
      expect(lease.controller.messages.first, same(input));
      expect(lease.appliedSets, 1);
      expect(feed.memberRequests, isEmpty);
      final fileContent = find.descendant(
        of: find.byKey(StudioDriverKeys.timelineRow('msg:4')),
        matching: find.byType(ChatItemView),
      );
      final renderedFile = tester.widget<ChatItemView>(fileContent);
      await pumpClientFuture(
        tester,
        graph.timeline.enterHistory(_threadId),
        'pause live following',
      );
      final timeline = find.byType(TimelineView);
      await pumpClientUntil(
        tester,
        () =>
            tester.widget<TimelineView>(timeline).view.mode ==
            TimelineDisplayMode.history,
        'published history mode',
      );
      expect(tester.widget<ChatItemView>(fileContent), same(renderedFile));
      expect(find.text('notes.md'), findsOneWidget);

      final disclosure = find.byKey(
        const ValueKey('completion-run-header:work:2'),
      );
      await tester.tap(disclosure);
      await pumpClientUntil(
        tester,
        () => feed.memberRequests.isNotEmpty,
        'work group disclosed',
      );
      expect(feed.memberRequests, [(afterSeq: 1, beforeSeq: 4, cursor: null)]);
      await tester.tap(disclosure);
      await tester.pump();
      member.complete(const [
        WorkGroupReasoning(
          payloadJson: '{}',
          id: 'stale',
          seq: 2,
          text: 'Retired body',
          summary: 'Retired summary',
          outcome: 'completed',
        ),
      ]);
      await tester.pumpAndSettle();
      expect(find.text('Retired summary', findRichText: true), findsNothing);

      feed.onLoadMembers = (_, _, _) async => WorkGroupMemberPage(
        members: const [
          WorkMemberHead(
            id: 'reasoning-2',
            firstSeq: 2,
            reference: 'reasoning-2',
            kind: ReasoningMemberHead(
              outcome: 'completed',
              preview: 'Sealed reasoning',
            ),
          ),
        ],
      );
      await tester.tap(disclosure);
      await pumpClientUntil(
        tester,
        () => find
            .text('Sealed reasoning', findRichText: true)
            .evaluate()
            .isNotEmpty,
        'fresh work member visible',
      );
      expect(feed.memberRequests, [
        (afterSeq: 1, beforeSeq: 4, cursor: null),
        (afterSeq: 1, beforeSeq: 4, cursor: null),
      ]);
      expect(feed.detailRequests, isEmpty);
      final pendingDetail = Completer<WorkMemberDetail>();
      feed.onReadWorkMember = (_, _) => pendingDetail.future;
      final sealed = find.text('Sealed reasoning', findRichText: true);
      await tester.pumpAndSettle();
      await tester.ensureVisible(sealed);
      await tester.pump();
      await tester.tap(sealed);
      await pumpClientUntil(
        tester,
        () => feed.detailRequests.isNotEmpty,
        'single member detail requested',
      );
      expect(feed.detailRequests, [('reasoning-2', null)]);
      expect(feed.resourceRequests, isEmpty);
      await tester.tap(sealed);
      pendingDetail.complete(
        const WorkMemberDetail(
          WorkGroupReasoning(
            payloadJson: '{}',
            id: 'reasoning-2',
            seq: 2,
            text: 'Retired member detail',
            summary: 'Sealed reasoning',
            outcome: 'completed',
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.text('Retired member detail', findRichText: true),
        findsNothing,
      );
      feed.onReadWorkMember = (_, cursor) async => switch (cursor) {
        null => const WorkMemberDetail(
          WorkGroupReasoning(
            payloadJson: '{}',
            id: 'reasoning-2',
            seq: 3,
            text: 'Stable finished body',
            summary: 'Sealed reasoning',
            outcome: 'completed',
          ),
          next: 'stages-first',
        ),
        'stages-first' => const WorkMemberDetail(
          null,
          stages: [
            WorkMemberStage(
              seq: 2,
              eventId: 'phase-2',
              contract: 'test.phase@1',
              payloadJson: '{"text":"first-stage-value"}',
            ),
          ],
          next: 'stages-next',
        ),
        'stages-next' => const WorkMemberDetail(
          null,
          stages: [
            WorkMemberStage(
              seq: 3,
              eventId: 'phase-3',
              contract: 'test.phase@2',
              payloadJson: '{"text":"second-stage-value"}',
            ),
          ],
        ),
        _ => throw ArgumentError.value(cursor),
      };
      await tester.ensureVisible(sealed.first);
      await tester.tap(sealed.first);
      await pumpClientUntil(
        tester,
        () => find
            .text('Stable finished body', findRichText: true)
            .evaluate()
            .isNotEmpty,
        'stable member card',
      );
      final phases = find.text('Earlier recorded stages');
      expect(feed.detailRequests.map((request) => request.$2), [null, null]);
      await tester.pumpAndSettle();
      await tester.ensureVisible(phases);
      await tester.pumpAndSettle();
      await tester.tap(phases.hitTestable());
      final firstStage = find.text('{"text":"first-stage-value"}');
      final secondStage = find.text('{"text":"second-stage-value"}');
      await pumpClientUntil(
        tester,
        () => firstStage.evaluate().isNotEmpty,
        'first original stage',
      );
      final nextPhase = find.text('Next page');
      await tester.pumpAndSettle();
      await tester.ensureVisible(nextPhase);
      await tester.pumpAndSettle();
      await tester.tap(nextPhase.hitTestable());
      await pumpClientUntil(
        tester,
        () => secondStage.evaluate().isNotEmpty,
        'next original stage',
      );
      expect(
        find.text('Stable finished body', findRichText: true),
        findsOneWidget,
      );
      expect(firstStage, findsNothing);
      expect(feed.detailRequests.map((request) => request.$2), [
        null,
        null,
        'stages-first',
        'stages-next',
      ]);
      expect(
        find.text('Final answer from turn 1', findRichText: true),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
    },
  );
}
