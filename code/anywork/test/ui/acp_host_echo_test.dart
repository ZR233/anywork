import 'dart:convert';

import 'package:anywork/src/features/conversation/acp/state/acp_timeline_row.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_timeline_view_model.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_work_group_member_view.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/acp_host_tool_fixture.dart';
import '../support/pump_client_future.dart';
import 'acp_components_support.dart';

const _source = 'return inspect()';
const _task = 'task:program-682';
const _api = '{"tools":[{"name":"exec","available":true}],"nextCursor":null}';

void main() {
  for (final historical in [false, true]) {
    testWidgets(
      'Program echo follows the visible operation (history: $historical)',
      (tester) async {
        final raw = _result();
        final harness = await AcpComponentHarness.create(
          entries: [
            acpTextEntry(0, 'question', kind: AcpEntryKindView.user),
            _echo(1, raw),
          ],
        );
        addTearDown(() => harness.close(tester));
        final calls = AcpHostToolsUpdatedEventView([
          hostTool(
            'operation',
            tool: 'inspect',
            parentCallId: 'parent',
            historical: historical,
            output: 'actual output',
          ),
          hostTool(
            'parent',
            source: _source,
            taskId: _task,
            historical: historical,
            forwarded: ['operation'],
          ),
        ]);
        harness.emit(calls);
        harness.emit(calls);
        await pumpClientUntil(
          tester,
          () => harness.owner.state.content.length == 4,
          'original entries coexist with the Host calls',
        );
        final row = _groups(harness).single;
        final visible = row.items.single as AcpTimelineToolCallItem;
        expect(visible.hostMember!.callId, 'operation');
        expect(visible.forwardedCalls.single.callId, 'parent');
        final echoes = row.echoesFor(visible);
        final echo = echoes.single;
        expect(echo.tool.arguments, contains('program-682'));
        expect(echo.tool.output, raw);
        expect(echo.contentBlocks, [AcpTextBlockPresentation(text: raw)]);
        expect(
          harness.owner.state.content
              .whereType<AcpConversationHostToolItem>()
              .every((entry) => !entry.unplaced),
          isTrue,
        );
        await tester.pumpWidget(
          acpTestApp(
            SingleChildScrollView(
              child: AcpWorkGroupMemberView(
                item: visible,
                hostEchoes: echoes,
                initiallyExpanded: true,
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(find.text('actual output'), findsOneWidget);
        expect(find.text(raw), findsNothing);
        final disclosure = find.byKey(
          ValueKey('acp-tool-raw-payload:${echo.id}'),
        );
        await tester.ensureVisible(disclosure);
        await tester.tap(disclosure);
        await tester.pumpAndSettle();
        final blocks = tester.widgetList<StudioCodeBlock>(
          find.descendant(
            of: disclosure,
            matching: find.byType(StudioCodeBlock),
          ),
        );
        expect(blocks.map((block) => block.text), [echo.tool.arguments, raw]);
        expect(tester.takeException(), isNull);
        harness.entry(_echo(2, raw));
        await pumpClientUntil(
          tester,
          () => harness.owner.state.content.length == 5,
          'a second peer entry invalidates the association',
        );
        expect(
          _groups(harness)
              .expand((group) => group.items)
              .whereType<AcpTimelineToolCallItem>()
              .where((item) => item.hostMember == null),
          hasLength(2),
        );
      },
    );
  }

  testWidgets('API requires exact unique input and output in the same group', (
    tester,
  ) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        _echo(0, _api, api: true),
        acpTextEntry(1, 'next question', kind: AcpEntryKindView.user),
        _echo(2, _api, api: true),
        _echo(3, _api, api: true, input: 'wait'),
        _echo(4, '{"tools":[],"nextCursor":null}', api: true),
        _echo(5, _api, api: true, server: 'other'),
      ],
    );
    addTearDown(() => harness.close(tester));
    AcpHostToolCallView api(String id) => hostTool(
      id,
      tool: 'api',
      source: '{ "query": "exec" }',
      output: '{"nextCursor":null,"tools":[{"available":true,"name":"exec"}]}',
    );
    harness.emit(AcpHostToolsUpdatedEventView([api('first')]));
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 7,
      'first direct API',
    );
    final groups = _groups(harness);
    expect(groups.first.items.single.id, 'thread:peer:peer-0');
    expect(groups.last.items.map((item) => item.id), [
      'thread:peer:peer-3',
      'thread:peer:peer-4',
      'thread:peer:peer-5',
      'thread:host:first',
    ]);
    expect(
      groups.last.echoesFor(groups.last.items.last).single.tool.output,
      _api,
    );
    harness.emit(AcpHostToolsUpdatedEventView([api('second')]));
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 8,
      'ambiguous API',
    );
    expect(_groups(harness).last.items, hasLength(6));
  });

  testWidgets('unconfirmed or conflicting completion remains independent', (
    tester,
  ) async {
    final raw = _result();
    final harness = await AcpComponentHarness.create(
      entries: [
        _echo(0, raw),
        _echo(1, _result(resultTask: 'other')),
        _echo(2, raw, input: 'return somethingElse()'),
        _echo(3, raw, content: 'independent output'),
        _echo(4, raw, server: 'other'),
        _echo(5, _result(error: 'failure')),
        _echo(6, '$raw\nextra diagnostics'),
        _echo(7, raw, failed: true),
      ],
    );
    addTearDown(() => harness.close(tester));
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 8,
      'all peer records',
    );
    final peers = harness.owner.state.content
        .whereType<AcpConversationToolItem>();
    Map<AcpConversationToolItem, Object> matches(
      String status,
      String output,
    ) => matchedAcpHostEchoes([
      hostTool(
        'owner',
        source: _source,
        taskId: _task,
        status: status,
        output: output,
      ),
    ], peers);
    expect(
      matches('succeeded', 'actual output').keys.single,
      same(peers.first),
    );
    expect(matches('succeeded', 'other output'), isEmpty);
    expect(matches('running', 'actual output'), isEmpty);
    expect(matches('failed', 'actual output'), isEmpty);
  });
}

String _result({String resultTask = _task, String? error}) {
  final result = jsonEncode({
    'id': _task,
    'status': 'succeeded',
    'reason': 'conditionMet',
    'cursor': 'cursor',
    'hasMore': false,
    'events': [
      {'id': _task, 'type': 'task_completed', 'status': 'succeeded'},
    ],
    'result': {
      'taskId': resultTask,
      'truncated': false,
      'data': {'output': 'actual output', 'error': error},
      'details': {
        'nestedCallIds': ['operation'],
      },
    },
  });
  return '$result\nResource reference: {"resourceId":"pl.studio.resource:original","bytes":13,"mediaType":"application/octet-stream"}';
}

AcpToolEntryChangeView _echo(
  int index,
  String output, {
  String server = 'anywork',
  bool api = false,
  String? input,
  String? content,
  bool failed = false,
}) => AcpToolEntryChangeView(
  index: index,
  call: AcpToolCallView(
    toolCallId: AcpToolCallId('peer-$index'),
    title: 'MCP Tool ${api ? 'anywork_api' : 'anywork_run_code'}',
    name: 'call_mcp_tool',
    kind: AcpToolKindView.execute,
    status: failed
        ? AcpToolCallStatusView.failed
        : AcpToolCallStatusView.completed,
    rawInput: AcpJsonObject({
      'ServerName': AcpJsonString(server),
      'ToolName': AcpJsonString(api ? 'anywork_api' : 'anywork_run_code'),
      'Arguments': AcpJsonObject(
        api
            ? {'query': AcpJsonString(input ?? 'exec')}
            : {
                'clientRequestId': const AcpJsonString('program-682'),
                'input': AcpJsonString(input ?? _source),
              },
      ),
    }),
    rawOutput: AcpJsonString(output),
    content: [
      AcpToolContentView(content: AcpTextContentView(text: content ?? output)),
    ],
  ),
);

List<AcpTimelineProcessRow> _groups(AcpComponentHarness harness) =>
    mapAcpTimelineRows(
      threadId: 'thread',
      content: harness.owner.state.content,
      running: false,
    ).whereType<AcpTimelineProcessRow>().toList();
