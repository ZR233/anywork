import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_reader.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/tool_data_value.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_reasoning_view.dart';
import 'package:anywork/src/shared/studio_markdown.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/agent_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/fallback_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/file_change_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/media_tool_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/reasoning_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/skill_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/items/tool_member_item.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/work_group_member_adapter.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/work_group_member_registry.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/work_group_member_view.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/historical_work_member_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_badges.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';

Widget _host(Widget child, {Locale locale = const Locale('zh')}) => MaterialApp(
  theme: pureStudioTheme(),
  locale: locale,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: SingleChildScrollView(child: child)),
);

String _showFilesEnvelope() => jsonEncode({
  'contract': 'anywork.event/3',
  'type': 'tool',
  'meta': {'presentationContract': 'builtin.show_files@1'},
  'data': {
    'invocation': {
      'toolCallId': 'call-media',
      'name': 'show_files',
      'presentationContract': 'builtin.show_files@1',
    },
    'state': {
      'kind': 'succeeded',
      'completedAt': 10,
      'output': {'attachments': []},
    },
  },
});

void main() {
  testWidgets(
    'skill activation keeps its source beside the title and its path in details',
    (tester) async {
      await tester.pumpWidget(
        _host(
          const WorkGroupMemberView(
            isLive: true,
            member: WorkGroupSkill(
              id: 's',
              seq: 1,
              name: 'review',
              summary: 'review',
              payloadJson: '{"data":{"activation":{"name":"review","source":"project","resourceBase":{"kind":"directory","path":".agents/skills/review"}}}}',
            ),
          ),
        ),
      );
      expect(find.text('项目'), findsOneWidget);
      expect(find.textContaining('.agents/skills/review'), findsNothing);
      await tester.tap(find.text('review'));
      await tester.pumpAndSettle();
      expect(find.text('项目'), findsOneWidget);
      expect(find.textContaining('.agents/skills/review'), findsWidgets);
      expect(find.text('project'), findsNothing);
    },
  );

  testWidgets('historical skill badges use the head without reading details', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        Column(
          children: [
            for (final source in ['system', 'external', 'user', null])
              HistoricalWorkMemberView(
                head: WorkMemberHead(
                  reference: 'ref-$source',
                  id: 'id-$source',
                  firstSeq: 1,
                  kind: SkillMemberHead(
                    name: 'review',
                    preview: 'review',
                    source: source,
                  ),
                ),
                read: (_, _, _) =>
                    fail('collapsed rows must not load the body'),
                isDisplayActive: () => true,
              ),
          ],
        ),
      ),
    );
    expect(find.text('review'), findsNWidgets(4));
    for (final label in ['内置', '外部', '用户']) {
      expect(find.text(label), findsOneWidget);
    }
    expect(find.text('项目'), findsNothing);
  });

  testWidgets(
    'execution summary precedes large argument reads and survives a failed window',
    (tester) async {
      const reference = ResourceContentRef(
        resourceId: 'args',
        bytes: 70000,
        mediaType: 'text/plain',
      );
      final call = WorkGroupToolCall(
        id: 'call:command',
        seq: 1,
        callId: 'command',
        toolName: 'exec_command',
        status: 'succeeded',
        summary: 'exec_command',
        presentationContract: 'builtin.exec@2',
        payloadJson: jsonEncode({
          'contract': 'anywork.event/3',
          'meta': {},
          'type': 'tool',
          'command': resourceFields(reference),
          'domain': 'host',
          'cwd': '/host/probe',
          'data': {
            'invocation': {
              'toolCallId': 'command',
              'name': 'exec_command',
              'presentationContract': 'builtin.exec@2',
            },
            'state': {'kind': 'succeeded'},
            'execution': {'domain': 'host', 'cwd': '/host/probe'},
          },
        }),
      );
      var reads = 0;
      await tester.pumpWidget(
        _host(
          TimelineResourceScope(
            reader: (
              generation: null,
              identity: call,
              isActive: () => true,
              readResourceWindow:
                  (ref, {required offset, required maxBytes}) async {
                    reads++;
                    expect(ref, reference.resourceId);
                    throw StateError('argument storage offline');
                  },
            ),
            child: WorkGroupMemberView(member: call),
          ),
        ),
      );
      expect(reads, 0);
      expect(find.textContaining('/host/probe'), findsNothing);
      final summary = find.ancestor(
        of: find.textContaining('host · '),
        matching: find.byType(TimelineActivityRow),
      );
      expect(summary, findsOneWidget);
      await tester.ensureVisible(summary);
      expect(reads, 0);
      expect(find.textContaining('argument storage offline'), findsNothing);
      await tester.tap(summary);
      await tester.pumpAndSettle();
      expect(reads, 1);
      expect(find.textContaining('argument storage offline'), findsOneWidget);
      expect(find.text('/host/probe'), findsOneWidget);
      expect(find.textContaining('host · '), findsOneWidget);
    },
  );

  testWidgets(
    'execution target arrives on a quiet call and survives history decoding',
    (tester) async {
      const requested = '{"command":"pwd","domain":"host","cwd":"sub"}';
      const actual = ToolExecutionMetadata(
        requestedDomain: 'host',
        domain: 'workspace',
        cwd: '/repo/sub',
      );
      Future<void> show(
        String status, {
        ToolExecutionMetadata? execution,
        Map<String, Object?>? saved,
      }) => tester.pumpWidget(
        _host(
          WorkGroupMemberView(
            member: WorkGroupToolCall(
              id: 'call:pwd',
              seq: 1,
              callId: 'pwd',
              toolName: 'exec_command',
              presentationContract: 'builtin.exec@2',
              status: status,
              summary: 'pwd',
              arguments: requested,
              execution: execution,
              payloadJson: jsonEncode({
                'contract': 'anywork.event/3',
                'type': 'tool',
                'meta': {'entityId': 'pwd'},
                'domain': ?saved?['domain'],
                'cwd': ?saved?['cwd'],
                'data': {
                  'invocation': {
                    'toolCallId': 'pwd',
                    'name': 'exec_command',
                    'presentationContract': 'builtin.exec@2',
                  },
                  'state': {'kind': status},
                  'execution': ?saved,
                },
                'arguments': requested,
              }),
            ),
          ),
        ),
      );
      await show('succeeded');
      expect(find.textContaining('host'), findsNothing);
      expect(find.textContaining('workspace'), findsNothing);
      for (final state in ['running', 'backgroundStarted']) {
        await show(state, execution: actual);
        expect(
          tester
              .widget<TimelineToolItemView>(find.byType(TimelineToolItemView))
              .item
              .execution,
          actual,
        );
        expect(find.textContaining('workspace'), findsNothing);
        expect(find.textContaining('/repo/sub'), findsNothing);
        expect(find.textContaining('host'), findsNothing);
        expect(
          tester
              .widget<TimelineActivityRow>(
                find.byType(TimelineActivityRow).first,
              )
              .label,
          'pwd',
        );
        await tester.tap(find.byType(TimelineActivityRow).first);
        await tester.pump(const Duration(milliseconds: 300));
        expect(find.text('/repo/sub'), findsOneWidget);
        await tester.tap(find.byType(TimelineActivityRow).first);
        await tester.pump(const Duration(milliseconds: 300));
        expect(find.textContaining('/repo/sub'), findsNothing);
      }
      await show(
        'succeeded',
        saved: {
          'requestedDomain': 'host',
          'domain': 'workspace',
          'cwd': '/repo/sub',
        },
      );
      expect(
        tester
            .widget<TimelineToolItemView>(find.byType(TimelineToolItemView))
            .item
            .execution,
        actual,
      );
      expect(find.textContaining('workspace'), findsNothing);
      expect(find.textContaining('/repo/sub'), findsNothing);
      await tester.tap(find.text('pwd'));
      await tester.pumpAndSettle();
      expect(find.text('/repo/sub'), findsOneWidget);
    },
  );

  testWidgets(
    'stopped work-group tool keeps authored result, reason, and external tool data',
    (tester) async {
      const data = {'messageAccepted': false};
      final artifacts = jsonEncode(data);
      final artifactBytes = utf8.encode(artifacts);
      final artifactRef = ResourceContentRef(
        resourceId: 'stopped-member:tool.output-artifacts',
        bytes: artifactBytes.length,
        mediaType: 'application/json',
      );
      final payload = jsonEncode({
        'contract': 'anywork.event/3',
        'meta': {},
        'type': 'tool',
        'data': {
          'invocation': {
            'toolCallId': 'stopped-call',
            'name': 'spawn_agent',
            'presentationContract': 'builtin.spawn_agent@1',
          },
          'state': {
            'kind': 'cancelled',
            'reason': 'user stopped the task',
            'output': {'attachments': <Object?>[]},
          },
        },
        'arguments': '{"taskSummary":"Inspect files"}',
        'result': 'Author result kept intact.',
        'toolDataRef': resourceFields(artifactRef),
      });
      final member = WorkGroupToolCall(
        id: 'stopped-member',
        seq: 1,
        callId: 'stopped-call',
        toolName: 'spawn_agent',
        presentationContract: 'builtin.spawn_agent@1',
        status: 'cancelled',
        summary: 'Inspect files',
        payloadJson: payload,
      );
      final reads = <String>[];
      await tester.pumpWidget(
        _host(
          TimelineResourceScope(
            reader: (
              generation: null,
              identity: member,
              isActive: () => true,
              readResourceWindow:
                  (reference, {required offset, required maxBytes}) {
                    reads.add(reference);
                    return Future.value(
                      ResourceWindow(
                        offset: offset,
                        text: utf8.decode(
                          artifactBytes.skip(offset).take(maxBytes).toList(),
                        ),
                        totalBytes: artifactBytes.length,
                        eof: offset + maxBytes >= artifactBytes.length,
                      ),
                    );
                  },
            ),
            child: WorkGroupMemberView(member: member, initiallyExpanded: true),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(reads, isEmpty);
      await tester.ensureVisible(find.text('JSON'));
      await tester.tap(find.text('JSON'));
      await tester.pumpAndSettle();
      final row = tester.widget<TimelineActivityRow>(
        find.byType(TimelineActivityRow).first,
      );
      expect(row.label, 'Inspect files');
      expect(row.essentialMeta, contains('取消'));
      expect(row.label, isNot(contains('未接纳')));
      expect(row.essentialMeta, isNot(contains('未接纳')));
      expect(reads, hasLength(1));
      expect(reads.single, artifactRef.resourceId);
      expect(
        workGroupToolPresentationFromMember(member).output,
        'Author result kept intact.',
      );
      expect(find.text('Author result kept intact.'), findsOneWidget);
      expect(find.text('user stopped the task'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  test('work-group tool cards read producer toolData and keep result text separate', () {
    final fixture = jsonDecode(
      File('test/fixtures/tool_data_rust.json').readAsStringSync(),
    ) as List<Object?>;
    final exec = fixture.cast<Map<String, Object?>>().singleWhere(
      (entry) => entry['name'] == 'exec_nonzero',
    );
    final output = exec['output'] as Map<String, Object?>;
    final artifacts = output['outputArtifacts'] as List<Object?>;
    final payload = jsonEncode({
      'contract': 'anywork.event/3',
      'meta': {},
      'type': 'tool',
      'data': {
        'invocation': {
          'toolCallId': 'exec-call',
          'name': 'exec_command',
          'presentationContract': 'builtin.exec@2',
        },
        'state': {
          'kind': 'failed',
          'failedAt': 2,
          'output': {'attachments': <Object?>[]},
        },
      },
      'command': 'fixture',
      'result': output['result'],
      'toolData': (artifacts as List).single['toolData'],
    });
    final member = WorkGroupToolCall(
      id: 'exec-member',
      seq: 1,
      callId: 'exec-call',
      toolName: 'exec_command',
      presentationContract: 'builtin.exec@2',
      status: 'failed',
      summary: 'exec_command',
      payloadJson: payload,
      startedAtMs: 1,
      finishedAtMs: 2,
    );

    final presentation = workGroupToolPresentationFromMember(member);
    expect(presentation.toolData, isA<ToolDataArtifactPresent>());
    final data = (presentation.toolData as ToolDataArtifactPresent).value;
    expect(data, {
      'taskId': 'task:command',
      'exitCode': 7,
      'stdout': 'hello\n',
      'stderr': 'failure\n',
    });
    expect(presentation.output, output['result']);
  });

  test(
    'timelineMarkdownPlainText strips markdown markers and folds newlines',
    () {
      expect(
        timelineMarkdownPlainText(
          '**First** `__code__`\r\n*em* ~~old~~ [Docs](https://example.com)',
        ),
        'First code em old Docs',
      );
      expect(
        timelineMarkdownPlainText('**A****B** read_file'),
        'A B read_file',
      );
    },
  );

  test('workGroupMemberRegistry registers all adapters and rejects duplicate kinds', () {
    expect(workGroupMemberRegistry.adapters.length, 7);
    expect(
      workGroupMemberRegistry.exactKinds,
      containsAll(WorkGroupMemberKind.values),
    );
    expect(
      () => WorkGroupMemberRegistry(
        adapters: const [ReasoningMemberItem(), ReasoningMemberItem()],
      ),
      throwsArgumentError,
    );

    expect(
      workGroupMemberRegistry.resolveForMember(
        const WorkGroupReasoning(
          payloadJson: '{}',
          id: 'r1',
          seq: 1,
          text: '',
          summary: 'Plan',
          outcome: 'completed',
        ),
      ),
      isA<ReasoningMemberItem>(),
    );
    expect(
      workGroupMemberRegistry.resolveForMember(
        WorkGroupToolCall(
          id: 't1',
          seq: 2,
          callId: 'c1',
          toolName: 'exec',
          status: 'running',
          summary: 'exec',
          payloadJson: '{}',
        ),
      ),
      isA<ToolMemberItem>(),
    );
    expect(
      workGroupMemberRegistry.resolveForMember(
        WorkGroupToolCall(
          id: 't2',
          seq: 3,
          callId: 'c2',
          toolName: 'show_files',
          presentationContract: 'builtin.show_files@1',
          status: 'succeeded',
          summary: 'show_files',
          payloadJson: _showFilesEnvelope(),
        ),
      ),
      isA<MediaToolMemberItem>(),
    );
    expect(
      workGroupMemberRegistry.resolveForMember(
        const WorkGroupAgent(
          id: 'a1',
          seq: 4,
          agentId: 'thread-1',
          name: 'reviewer',
          status: 'running',
          summary: 'review diff',
          payloadJson: '{}',
        ),
      ),
      isA<AgentMemberItem>(),
    );
    expect(
      workGroupMemberRegistry.resolveForMember(
        WorkGroupFileChange(
          id: 'f1',
          seq: 5,
          summary: 'lib/main.dart',
          payloadJson: '{}',
        ),
      ),
      isA<FileChangeMemberItem>(),
    );
    expect(
      workGroupMemberRegistry.resolveForMember(
        const WorkGroupSkill(
          id: 's1',
          seq: 6,
          name: 'add-tool',
          summary: 'add-tool',
          payloadJson: '{}',
        ),
      ),
      isA<SkillMemberItem>(),
    );
    expect(
      workGroupMemberRegistry.resolveForMember(
        const WorkGroupFallback(
          id: 'fb1',
          seq: 7,
          eventId: 'e1',
          eventKind: 'custom',
          reason: 'unsupported',
        ),
      ),
      isA<FallbackWorkGroupMemberItem>(),
    );
  });

  testWidgets(
    'ReasoningMemberItem renders markdown summary, duration, and clean semantics',
    (tester) async {
      await tester.pumpWidget(
        _host(
          WorkGroupMemberView(
            isLive: true,
            member: const WorkGroupReasoning(
              payloadJson: '{}',
              id: 'r1',
              seq: 1,
              text: 'Body **details**',
              summary: '**Phase A****Phase B**',
              outcome: 'completed',
              startedAtMs: 1000,
              finishedAtMs: 3000,
            ),
            bodyBuilder: (id, text) => StudioMarkdown(
              id: id,
              text: text,
              imageBuilder: (_, url) => Text(url),
            ),
          ),
        ),
      );

      expect(find.byType(TimelineReasoningView), findsOneWidget);
      expect(find.byType(TimelineReasoningSummary), findsOneWidget);
      expect(find.textContaining('思考 ·'), findsNothing);
      expect(find.byIcon(Icons.psychology_alt_outlined), findsOneWidget);
      expect(find.byIcon(Icons.check_circle_outline), findsNothing);
      expect(find.text('用时 2 秒'), findsOneWidget);

      final row = tester.widget<TimelineActivityRow>(
        find.byType(TimelineActivityRow),
      );
      expect(row.label, 'Phase A Phase B');
      expect(row.semanticsLabel, 'Phase A Phase B，用时 2 秒');
      expect(find.byType(Tooltip), findsNothing);

      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      expect(find.text('Body details', findRichText: true), findsOneWidget);
    },
  );

  for (final payload in [
    '{}',
    jsonEncode({
      'contract': 'anywork.event/3',
      'meta': {},
      'type': 'tool',
      'data': {
        'invocation': {
          'toolCallId': '1',
          'name': 'exec_command',
          'presentationContract': 'builtin.exec@2',
        },
        'state': {'kind': 'running'},
      },
    }),
  ]) {
    testWidgets(
      'ToolMemberItem shows live tail once (${payload == '{}' ? 'lightweight' : 'canonical'})',
      (tester) async {
        await tester.pumpWidget(
          _host(
            WorkGroupMemberView(
              isLive: true,
              now: () => DateTime.fromMillisecondsSinceEpoch(3000, isUtc: true),
              member: WorkGroupToolCall(
                id: 'call:1',
                seq: 1,
                callId: '1',
                toolName: 'exec',
                presentationContract: 'builtin.exec@2',
                status: 'running',
                summary: 'exec',
                arguments: '{"command":"cargo test"}',
                resultPreview: '[stdout]  starting\n[stderr] compiling crate\n',
                payloadJson: payload,
                startedAtMs: 1000,
              ),
            ),
          ),
        );

        expect(find.byType(TimelineToolItemView), findsOneWidget);
        expect(find.text('cargo test'), findsOneWidget);
        expect(find.text('运行中 · 用时 2 秒'), findsOneWidget);
        expect(find.textContaining('[stderr]'), findsNothing);

        await tester.tap(find.byType(TimelineActivityRow));
        await tester.pump(const Duration(milliseconds: 300));
        expect(
          find.byWidgetPredicate(
            (widget) =>
                widget is StudioMarkdownCodeBlock &&
                widget.code == 'cargo test',
          ),
          findsOneWidget,
        );
        expect(
          find.text('[stdout]  starting\n[stderr] compiling crate\n'),
          findsOneWidget,
        );
        expect(find.textContaining('[stderr] compiling crate'), findsOneWidget);
      },
    );
  }

  testWidgets('MediaToolMemberItem routes to attachmentBuilder when provided', (
    tester,
  ) async {
    ChatItemPresentation? captured;
    await tester.pumpWidget(
      _host(
        WorkGroupMemberView(
          member: WorkGroupToolCall(
            id: 'call:media',
            seq: 1,
            callId: 'media',
            toolName: 'show_files',
            presentationContract: 'builtin.show_files@1',
            status: 'succeeded',
            summary: 'show_files',
            payloadJson: _showFilesEnvelope(),
          ),
          attachmentBuilder: (item) {
            captured = item;
            return const Text('media-attachment-widget');
          },
        ),
      ),
    );

    expect(captured, isNotNull);
    expect(find.text('media-attachment-widget'), findsOneWidget);
  });

  testWidgets(
    'AgentMemberItem shows recorded ACP backend without exposing raw thread IDs',
    (tester) async {
      await tester.pumpWidget(
        _host(
          Column(
            children: [
              WorkGroupMemberView(
                member: WorkGroupAgent(
                  id: 'a1',
                  seq: 1,
                  agentId: 'thread-66137d7bee82c-14',
                  name: 'thread-66137d7bee82c-14',
                  status: 'completed',
                  summary: '审查阶段 B 变更',
                  payloadJson: jsonEncode({
                    'contract': 'anywork.event/3',
                    'type': 'agent',
                    'data': {
                      'identity': {
                        'role': 'reviewer',
                        'taskSummary': '审查阶段 B 变更',
                        'backend': 'acp',
                      },
                      'outcome': {'kind': 'completed'},
                    },
                  }),
                  startedAtMs: 1000,
                  finishedAtMs: 4000,
                ),
              ),
              const WorkGroupMemberView(
                member: WorkGroupAgent(
                  id: 'a2',
                  seq: 2,
                  agentId: 'thread-999999999999-1',
                  name: 'thread-999999999999-1',
                  status: 'failed',
                  summary: 'thread-999999999999-1',
                  payloadJson: '{}',
                ),
              ),
            ],
          ),
        ),
      );

      expect(find.byType(StudioCompactChip), findsOneWidget);
      expect(find.text('ACP · reviewer'), findsOneWidget);
      expect(find.text('审查阶段 B 变更'), findsOneWidget);
      expect(find.text('用时 3 秒'), findsOneWidget);
      expect(find.byIcon(Icons.smart_toy_outlined), findsOneWidget);
      expect(find.byIcon(Icons.check_circle_outline), findsNothing);

      expect(find.text('子智能体'), findsOneWidget);
      final failedAgent = tester
          .widgetList<TimelineActivityRow>(find.byType(TimelineActivityRow))
          .singleWhere((row) => row.label == '子智能体');
      expect(failedAgent.essentialMeta, '失败');
      expect(failedAgent.isIssue, isTrue);
      expect(find.textContaining('thread-999999999999-1'), findsNothing);
      expect(find.byIcon(Icons.error_outline), findsOneWidget);
    },
  );

  testWidgets(
    'historical adapters read real details using their shared Data scope',
    (tester) async {
      const agent = WorkGroupAgent(
        id: 'agent',
        seq: 1,
        agentId: 'agent-id',
        name: 'Actual reviewer',
        status: 'failed',
        summary: 'Public preview',
        payloadJson: '{"data":null}',
      );
      const skill = WorkGroupSkill(
        id: 'skill',
        seq: 2,
        name: 'Actual skill',
        summary: 'Public preview',
        payloadJson: '{"data":null}',
      );
      final file = WorkGroupFileChange(
        id: 'file',
        seq: 3,
        summary: 'src/main.rs',
        payloadJson: '{"data":null}',
      );
      final cases = <(WorkGroupMember, Map<String, Object?>, List<String>)>[
        (
          agent,
          {
            'identity': {
              'role': 'reviewer-role',
              'taskSummary': 'real delegated task',
            },
            'outcome': {
              'kind': 'failed',
              'data': {'reason': 'real explanation'},
            },
          },
          ['reviewer-role', 'real delegated task', 'real explanation'],
        ),
        (
          skill,
          {
            'activation': {
              'name': 'Actual skill',
              'source': 'project scope',
              'description': 'real skill description',
            },
          },
          ['Actual skill', 'project scope', 'real skill description'],
        ),
        (
          file,
          {'path': 'src/main.rs', 'action': 'replaced'},
          ['src/main.rs', 'replaced'],
        ),
      ];
      for (final (member, data, details) in cases) {
        final original = 'x' * 5130;
        final reference = ResourceContentRef(
          resourceId: 'extension',
          bytes: original.length,
          mediaType: 'text/plain',
        );
        for (final extension in [original, resourceFields(reference)]) {
          final payload = jsonEncode({
            'contract': 'anywork.event/3',
            'meta': {},
            'type': 'raw',
            'data': data,
            'content': {'extension': extension},
          });
          await tester.pumpWidget(
            _host(
              WorkGroupMemberView(
                key: ValueKey(extension),
                member: member,
                latestData: jsonDecode(payload) as Map<String, Object?>,
                detailsOnly: true,
              ),
            ),
          );
          await tester.pumpAndSettle();
          for (final expected in details) {
            expect(find.textContaining(expected), findsWidgets);
          }
          expect(tester.takeException(), isNull);
        }
      }
    },
  );

  testWidgets('file change opens the published body window on demand', (
    tester,
  ) async {
    const changeBody = 'Original file change';
    final reference = ResourceContentRef(
      resourceId: 'file-body',
      bytes: changeBody.length,
      mediaType: 'text/plain',
    );
    final member = WorkGroupFileChange(
      id: 'file-member',
      seq: 1,
      summary: 'src/main.rs',
      payloadJson: jsonEncode({
        'text': resourceFields(reference),
        'data': {
          'path': 'src/main.rs',
          'mediaType': 'text/x-rust',
          'completedAt': 1000500,
          'action': 'modified',
        },
      }),
    );
    final reads = <String>[];
    await tester.pumpWidget(
      _host(
        TimelineResourceScope(
          reader: (
            generation: null,
            identity: member,
            isActive: () => true,
            readResourceWindow:
                (ref, {required offset, required maxBytes}) async {
                  reads.add(ref);
                  return ResourceWindow(
                    offset: offset,
                    text: changeBody,
                    totalBytes: reference.bytes,
                    eof: true,
                  );
                },
          ),
          child: WorkGroupMemberView(member: member),
        ),
      ),
    );
    expect(reads, isEmpty);
    await tester.tap(find.text('main.rs'));
    await tester.pumpAndSettle();
    expect(reads, [reference.resourceId]);
    expect(find.text('modified'), findsOneWidget);
    expect(find.text(changeBody), findsOneWidget);
  });

  testWidgets('FileChange, Skill, and Fallback render clean single-line rows', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        Column(
          children: [
            WorkGroupMemberView(
              member: WorkGroupFileChange(
                id: 'f1',
                seq: 1,
                summary: 'lib/foo.dart',
                payloadJson: '{}',
              ),
            ),
            const WorkGroupMemberView(
              member: WorkGroupSkill(
                id: 's1',
                seq: 2,
                name: 'add-tool',
                summary: 'add-tool',
                payloadJson: '{}',
              ),
            ),
            const WorkGroupMemberView(
              member: WorkGroupFallback(
                id: 'fb1',
                seq: 3,
                eventId: 'ev-1',
                eventKind: 'unknownEvent',
                reason: 'unrecognized payload',
              ),
            ),
          ],
        ),
      ),
    );

    expect(find.text('foo.dart'), findsOneWidget);
    expect(find.byIcon(Icons.description_outlined), findsOneWidget);

    expect(find.text('add-tool'), findsOneWidget);
    expect(find.byIcon(Icons.auto_awesome_outlined), findsOneWidget);

    expect(find.text('unknownEvent · unrecognized payload'), findsOneWidget);
    expect(find.byIcon(Icons.info_outline), findsOneWidget);
  });
}
