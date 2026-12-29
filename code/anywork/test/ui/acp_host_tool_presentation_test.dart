import 'dart:convert';

import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';

import 'package:anywork/src/features/conversation/acp/view_models/acp_tool_display_identity.dart';
import 'package:anywork/src/shared/markdown/studio_markdown_code_block.dart';
import 'package:gpt_markdown/custom_widgets/code_field.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_timeline_view_model.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_timeline_row.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_expandable_item.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/timeline/tools/support/run_code_detail_body.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_work_group_member_view.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_registry.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import 'acp_components_support.dart';
import '../support/acp_host_tool_fixture.dart';

AcpTimelineToolCallItem _card({
  String callId = 'host-call',
  String? name,
  AcpJsonValue? input,
  String? title,
  AcpJsonValue? output,
  AcpToolKindView kind = AcpToolKindView.other,
  AcpJsonObject? meta,
  AcpToolCallStatusView status = AcpToolCallStatusView.completed,
}) {
  final id = AcpToolCallId(callId);
  final tool = mapAcpToolPresentation(
    id,
    AcpToolCallUpdateFieldsView(
      name: name,
      title: title,
      kind: kind,
      status: status,
      rawInput: input,
      rawOutput: output,
    ),
    meta: meta,
  );
  return AcpTimelineItemPresentation.toolCall(
    id: id.value,
    toolCallId: id.value,
    tool: tool,
    status: mapAcpToolStatus(status),
    kindLabel: kind.name,
    rawName: name,
  ) as AcpTimelineToolCallItem;
}

void main() {
  for (final historical in [false, true]) {
    testWidgets(
      'Host forwarding uses real parents and terminal facts (history: $historical)',
      (tester) async {
        final harness = await AcpComponentHarness.create();
        addTearDown(() => harness.close(tester));
        final child = hostTool(
          'child',
          tool: 'inspect',
          parentCallId: 'program',
          historical: historical,
          output: 'child result',
        );
        final parent = hostTool(
          'program',
          taskId: 'task-id',
          source: 'return inspect()',
          historical: historical,
          seq: 7,
          forwarded: ['child'],
          output: 'child result',
        );
        harness.emit(AcpHostToolsUpdatedEventView([child, child, parent]));
        harness.emit(
          AcpHostToolsUpdatedEventView([
            hostTool(
              'program',
              taskId: 'task-id',
              status: 'running',
              seq: 8,
              historical: historical,
            ),
            hostTool(
              'program',
              taskId: 'task-id',
              status: 'failed',
              seq: 6,
              historical: historical,
            ),
            hostTool(
              'independent',
              source: 'return 12',
              output: '12',
              historical: historical,
            ),
            hostTool(
              'wrong-parent',
              forwarded: ['child'],
              historical: historical,
            ),
            hostTool(
              'failed',
              status: 'failed',
              forwarded: ['child'],
              historical: historical,
            ),
            hostTool(
              'missing',
              forwarded: ['not-present'],
              historical: historical,
            ),
            for (final tool in ['api', 'task', 'wait'])
              hostTool(tool, tool: tool, historical: historical),
          ]),
        );
        await pumpClientUntil(
          tester,
          () => harness.owner.state.content.length == 9,
          'unique host operations',
        );
        final row =
            mapAcpTimelineRows(
                  threadId: 'thread',
                  content: harness.owner.state.content,
                  running: false,
                ).single
                as AcpTimelineProcessRow;
        final items = row.items.cast<AcpTimelineToolCallItem>();
        expect(items.map((item) => item.toolCallId), [
          'child',
          'independent',
          'wrong-parent',
          'failed',
          'missing',
          'api',
          'task',
          'wait',
        ]);
        final forwarded = items.first.forwardedCalls.single;
        expect(forwarded.callId, 'program');
        expect(forwarded.status, 'succeeded');
        expect(items[1].tool.output, '12');
        expect(items[3].status, AcpToolStatusKind.failed);
        for (final control in items.skip(5)) {
          expect(
            timelineToolItemRegistry.lookupHostToolStyle(control.tool.name)?.id,
            control.tool.presentationContract,
          );
        }
        await tester.pumpWidget(
          acpTestApp(
            SingleChildScrollView(
              child: AcpWorkGroupMemberView(
                item: items.first,
                initiallyExpanded: true,
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        _expectNativeLua(tester, 'return inspect()');
        expect(find.text('child result'), findsOneWidget);
        expect(tester.takeException(), isNull);
      },
    );
  }

  testWidgets(
    'a failed peer entry and a same-name foreign tool survive Host updates',
    (tester) async {
      final harness = await AcpComponentHarness.create(
        entries: [
          for (final (index, name) in [
            'anywork_run_code',
            'mcp_other_anywork_run_code',
          ].indexed)
            AcpToolEntryChangeView(
              index: index,
              call: AcpToolCallView(
                toolCallId: AcpToolCallId('peer-$index'),
                title: 'MCP Tool anywork_run_code',
                name: name,
                kind: AcpToolKindView.execute,
                status: AcpToolCallStatusView.failed,
                rawOutput: const AcpJsonString('tool not enabled'),
              ),
            ),
        ],
      );
      addTearDown(() => harness.close(tester));
      harness.emit(
        AcpHostToolsUpdatedEventView([
          hostTool('own', source: 'return 12', output: '12'),
        ]),
      );
      await pumpClientUntil(
        tester,
        () => harness.owner.state.content.length == 3,
        'distinct peer and host records',
      );
      final row =
          mapAcpTimelineRows(
                threadId: 'thread',
                content: harness.owner.state.content,
                running: false,
              ).single
              as AcpTimelineProcessRow;
      final items = row.items.cast<AcpTimelineToolCallItem>();
      expect(items.map((item) => item.toolCallId), ['peer-0', 'peer-1', 'own']);
      for (final peer in items.take(2)) {
        expect(peer.hostMember, isNull);
        expect(peer.tool.output, contains('tool not enabled'));
        expect(peer.status, AcpToolStatusKind.failed);
      }
    },
  );

  for (final hostFirst in [false, true]) {
    testWidgets(
      'historical Programs follow their own turn across late replay (Host first: $hostFirst)',
      (tester) async {
        const lua = 'return inspect()';
        AcpToolEntryChangeView receipt(int index, String id, String taskId) =>
            AcpToolEntryChangeView(
              index: index,
              call: AcpToolCallView(
                toolCallId: AcpToolCallId(id),
                title: 'Program receipt',
                name: 'mcp_anywork_anywork_run_code',
                kind: AcpToolKindView.execute,
                status: AcpToolCallStatusView.completed,
                rawInput: AcpJsonObject({'input': const AcpJsonString(lua)}),
                rawOutput: AcpJsonObject({
                  'id': AcpJsonString(taskId),
                  'status': const AcpJsonString('running'),
                  'reason': const AcpJsonString('detached'),
                  'cursor': const AcpJsonString('cursor'),
                }),
              ),
            );
        final replay = [
          acpTextEntry(0, 'first question', kind: AcpEntryKindView.user),
          receipt(1, 'first-echo', 'task:first'),
          acpTextEntry(2, 'first answer'),
          acpTextEntry(3, 'second question', kind: AcpEntryKindView.user),
          receipt(4, 'second-echo', 'task:second'),
        ];
        final harness = await AcpComponentHarness.create(
          entries: hostFirst ? replay.take(3).toList() : replay,
        );
        addTearDown(() => harness.close(tester));
        final host = AcpHostToolsUpdatedEventView([
          hostTool(
            'operation',
            tool: 'inspect',
            parentCallId: 'second',
            historical: true,
            output: 'answer',
          ),
          hostTool(
            'second',
            taskId: 'task:second',
            source: lua,
            forwarded: ['operation'],
            historical: true,
          ),
          hostTool(
            'first',
            taskId: 'task:first',
            source: lua,
            output: 'independent result',
            historical: true,
          ),
          hostTool(
            'uncertain',
            taskId: 'task:unknown',
            source: lua,
            output: 'unplaced result',
            historical: true,
          ),
        ]);
        harness.emit(host);
        harness.emit(host);
        List<AcpTimelineRow> rows() => mapAcpTimelineRows(
          threadId: 'thread',
          content: harness.owner.state.content,
          running: false,
        );
        Iterable<String> ids(AcpTimelineRow row) =>
            (row as AcpTimelineProcessRow).items
                .cast<AcpTimelineToolCallItem>()
                .map((item) => item.toolCallId);
        if (hostFirst) {
          await pumpClientUntil(
            tester,
            () => harness.owner.state.content.length == 7,
            'partial replay',
          );
          final partial = rows();
          expect(partial, hasLength(4));
          expect(ids(partial[1]), ['first']);
          expect(ids(partial[3]), ['operation', 'uncertain']);
          harness.emit(AcpEntryPageEventView(replay.skip(3).toList()));
        }
        await pumpClientUntil(
          tester,
          () => harness.owner.state.content.length == 9,
          'both replayed turns and original calls',
        );
        final complete = rows();
        expect(complete, hasLength(6));
        expect(complete[0], isA<AcpTimelineMessageRow>());
        expect(ids(complete[1]), ['first']);
        expect(complete[2], isA<AcpTimelineMessageRow>());
        expect(complete[3], isA<AcpTimelineMessageRow>());
        expect(ids(complete[4]), ['operation']);
        final operation =
            (complete[4] as AcpTimelineProcessRow).items.single
                as AcpTimelineToolCallItem;
        expect(operation.forwardedCalls.single.callId, 'second');
        expect(ids(complete[5]), ['uncertain']);
        expect(
          harness.owner.state.content
              .whereType<AcpConversationHostToolItem>()
              .where((item) => item.unplaced)
              .map((item) => item.call.member.callId),
          ['uncertain'],
        );
        expect(
          harness.owner.state.content.whereType<AcpConversationToolItem>(),
          hasLength(2),
        );
        harness.entry(receipt(5, 'ambiguous-echo', 'task:second'));
        await pumpClientUntil(
          tester,
          () => harness.owner.state.content.length == 10,
          'ambiguous second receipt',
        );
        final ambiguous = rows();
        expect(ids(ambiguous[1]), ['first']);
        expect(ids(ambiguous[4]), ['second-echo', 'ambiguous-echo']);
        expect(ids(ambiguous[5]), ['operation', 'uncertain']);
      },
    );
  }

  testWidgets('only the receipt for the same owner Program is coalesced', (
    tester,
  ) async {
    const source = AcpJsonString('return 42');
    const diagnostic = AcpJsonString('peer 独有信息');
    AcpToolEntryChangeView receipt(
      int index,
      String id,
      String program, {
      Map<String, AcpJsonValue> extraOutput = const {},
      Map<String, AcpJsonValue> extraInput = const {},
      AcpJsonString input = source,
      bool structured = false,
      bool error = false,
      List<AcpToolCallContentView> content = const [],
      AcpJsonObject? meta,
      bool wrapped = false,
      bool extraWrapperField = false,
    }) {
      final payload = AcpJsonObject({
        'id': AcpJsonString(program),
        'reason': const AcpJsonString('detached'),
        'status': const AcpJsonString('running'),
        'cursor': const AcpJsonString('cursor'),
        ...extraOutput,
      });
      return AcpToolEntryChangeView(
        index: index,
        call: AcpToolCallView(
          toolCallId: AcpToolCallId(id),
          title: 'Run program',
          name: wrapped ? 'call_mcp_tool' : 'mcp_anywork_anywork_run_code',
          kind: AcpToolKindView.execute,
          status: AcpToolCallStatusView.completed,
          rawInput: wrapped
              ? AcpJsonObject({
                  'ServerName': const AcpJsonString('anywork'),
                  'ToolName': const AcpJsonString('anywork_run_code'),
                  'Arguments': AcpJsonObject({'input': input, ...extraInput}),
                  if (extraWrapperField)
                    'trace': const AcpJsonString('keep separate'),
                })
              : AcpJsonObject({'input': input, ...extraInput}),
          rawOutput: structured
              ? AcpJsonObject({
                  'structuredContent': payload,
                  'isError': AcpJsonBool(error),
                })
              : payload,
          content: content,
          meta: meta,
        ),
      );
    }

    AcpHostToolCallView owner(String id) => hostTool(id, source: source.value);
    final harness = await AcpComponentHarness.create(
      entries: [
        receipt(0, 'flat-pure-receipt', 'third-owner'),
        receipt(1, 'independent-call', 'other-program'),
        receipt(
          2,
          'plain-diagnostic',
          'owner-program',
          extraOutput: {'diagnostic': diagnostic},
        ),
        receipt(
          3,
          'structured-diagnostic',
          'owner-program',
          structured: true,
          extraOutput: {'diagnostic': diagnostic},
        ),
        receipt(
          4,
          'peer-parameters',
          'owner-program',
          extraInput: {'toolSummary': diagnostic},
        ),
        receipt(
          5,
          'source-conflict',
          'owner-program',
          input: const AcpJsonString('return 12'),
        ),
        receipt(
          6,
          'error-envelope',
          'owner-program',
          structured: true,
          error: true,
        ),
        receipt(
          7,
          'rich-content',
          'owner-program',
          content: const [
            AcpToolContentView(
              content: AcpTextContentView(text: 'rich detail'),
            ),
          ],
        ),
        receipt(
          8,
          'identity-conflict',
          'owner-program',
          meta: AcpJsonObject({
            'mcp': AcpJsonObject({
              'server': const AcpJsonString('other'),
              'tool': const AcpJsonString('anywork_run_code'),
            }),
          }),
        ),
        receipt(9, 'wrapped-pure-receipt', 'owner-program', wrapped: true),
        receipt(
          10,
          'wrapped-extra',
          'owner-program',
          wrapped: true,
          extraWrapperField: true,
        ),
        receipt(11, 'same-target-1', 'second-owner'),
        receipt(12, 'same-target-2', 'second-owner'),
      ],
    );
    addTearDown(() => harness.close(tester));
    harness.emit(
      AcpHostToolsUpdatedEventView([
        owner('owner-program'),
        owner('second-owner'),
        owner('third-owner'),
      ]),
    );
    await pumpClientUntil(
      tester,
      () => harness.owner.state.content.length == 16,
      'owner observations and all peer calls',
    );
    final row =
        mapAcpTimelineRows(
              threadId: 'thread',
              content: harness.owner.state.content,
              running: false,
            ).single
            as AcpTimelineProcessRow;
    final tools = {
      for (final tool in row.items.whereType<AcpTimelineToolCallItem>())
        tool.toolCallId: tool,
    };
    expect(tools.keys, [
      'independent-call',
      'plain-diagnostic',
      'structured-diagnostic',
      'peer-parameters',
      'source-conflict',
      'error-envelope',
      'rich-content',
      'identity-conflict',
      'wrapped-extra',
      'same-target-1',
      'same-target-2',
      'owner-program',
      'second-owner',
      'third-owner',
    ]);
    for (final id in ['plain-diagnostic', 'structured-diagnostic']) {
      expect(tools[id]!.tool.output, contains(diagnostic.value));
    }
    expect(
      tools['peer-parameters']!.tool.arguments,
      contains(diagnostic.value),
    );
    expect(tools['rich-content']!.contentBlocks, [
      const AcpTextBlockPresentation(text: 'rich detail'),
    ]);
  });

  testWidgets('exact MCP title aliases never override structured identity', (
    tester,
  ) async {
    const title = 'MCP Tool anywork_run_code';
    final conflicting = AcpJsonObject({
      'mcp': AcpJsonObject({
        'server': const AcpJsonString('different-server'),
        'tool': const AcpJsonString('anywork_run_code'),
      }),
    });
    for (final (text, meta, expected) in [
      (title, null, '运行代码'),
      (title, conflicting, title),
      ('$title details', null, '$title details'),
      ('MCP Tool anywork_unknown', null, 'MCP Tool anywork_unknown'),
    ]) {
      final item = _card(title: text, meta: meta);
      await tester.pumpWidget(acpTestApp(AcpWorkGroupMemberView(item: item)));
      expect(find.text(expected), findsOneWidget);
      expect(item.tool.acpHostToolName, isNull);
      expect(item.tool.acpProgramSource, isNull);
      expect(find.text('已受理'), findsNothing);
    }
  });

  testWidgets(
    'run_code lifecycle titles are localized without ACP category metadata',
    (tester) async {
      for (final (locale, label, queued, running, succeeded, failed) in [
        ('zh', '运行代码', '排队中', '运行中', null, '失败'),
        ('en', 'Run code', 'Queued', 'Running', null, 'Failed'),
      ]) {
        for (final (status, expected) in [
          (AcpToolCallStatusView.pending, queued),
          (AcpToolCallStatusView.inProgress, running),
          (AcpToolCallStatusView.completed, succeeded),
          (AcpToolCallStatusView.failed, failed),
          (null, null),
        ]) {
          final tool = mapAcpHostToolItem(
            'thread',
            hostTool(
              'localized-host',
              status: switch (status) {
                AcpToolCallStatusView.pending => 'queued',
                AcpToolCallStatusView.inProgress => 'running',
                AcpToolCallStatusView.completed => 'succeeded',
                AcpToolCallStatusView.failed => 'failed',
                null => 'unknown',
              },
            ),
          ).tool;
          await tester.pumpWidget(
            MaterialApp(
              theme: pureStudioTheme(),
              locale: Locale(locale),
              supportedLocales: AppLocalizations.supportedLocales,
              localizationsDelegates: [
                AppLocalizations.delegate,
                ...GlobalMaterialLocalizations.delegates,
              ],
              home: Scaffold(body: TimelineToolItemView(item: tool)),
            ),
          );
          await tester.pump();
          final row = tester.widget<TimelineActivityRow>(
            find.byType(TimelineActivityRow),
          );
          expect(row.label, label);
          expect(row.icon, Icons.code);
          expect(row.meta, expected);
          if (status == AcpToolCallStatusView.failed) {
            expect(row.essentialMeta, locale == 'zh' ? '失败' : 'Failed');
          }
        }
      }
    },
  );

  test(
    'bare anywork names require the Host owner and cannot override metadata',
    () {
      expect(_card(name: ' anywork_run_code ').tool.acpHostToolName, isNull);
      for (final meta in [
        AcpJsonObject({'is_mcp_tool_call': AcpJsonBool(false)}),
        AcpJsonObject({
          'mcp': AcpJsonObject({
            'server': AcpJsonString('other'),
            'tool': AcpJsonString('anywork_run_code'),
          }),
        }),
        AcpJsonObject({
          'mcp': AcpJsonObject({
            'server': AcpJsonString('anywork'),
            'tool': AcpJsonString('anywork_exec'),
          }),
        }),
      ]) {
        expect(
          acpToolDisplayIdentity(
            name: 'anywork_run_code',
            title: null,
            meta: meta,
          ).hostToolName,
          isNull,
        );
      }
    },
  );

  testWidgets(
    'ACP keeps typed fields and MCP text distinct from process facts',
    (tester) async {
      const literal = '  {"code":17,"status":"failed"}\n';
      final object = AcpJsonObject({
        'path': const AcpJsonString('/workspace/result.txt'),
        'code': AcpJsonInteger(BigInt.from(17)),
      });
      final mcp = AcpJsonObject({
        'content': AcpJsonArray([
          AcpJsonObject({
            'type': const AcpJsonString('text'),
            'text': const AcpJsonString(literal),
          }),
        ]),
      });
      for (final (output, structured) in [(object, true), (mcp, false)]) {
        final card = _card(
          name: 'mcp__anywork__anywork_run_code',
          kind: AcpToolKindView.execute,
          input: AcpJsonObject({'input': const AcpJsonString('return value')}),
          output: output,
        );
        await tester.pumpWidget(
          acpTestApp(
            SingleChildScrollView(
              child: AcpWorkGroupMemberView(
                key: ValueKey(structured),
                item: card,
                initiallyExpanded: true,
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(find.textContaining('已受理'), findsOneWidget);
        expect(find.textContaining('退出码'), findsNothing);
        final raw = formatAcpJsonText(output);
        expect(find.text(raw), findsOneWidget);
        if (structured) {
          expect(find.text('path'), findsOneWidget);
          expect(find.text('/workspace/result.txt'), findsOneWidget);
          expect(find.text('code'), findsOneWidget);
          expect(find.text('17'), findsOneWidget);
        } else {
          expect(find.text(literal), findsOneWidget);
          expect(find.text('17'), findsNothing);
        }
        expect(find.text('展开全部'), findsNothing);
        expect(tester.takeException(), isNull);
      }
    },
  );

  testWidgets('Host raw Lua and MCP RunInput share native run_code details', (
    tester,
  ) async {
    const lua =
        'local pid = tools["exec"]({command="pwd"})\nreturn proc.wait(pid)\n';
    for (final (name, host, input) in [
      ('anywork_run_code', true, const AcpJsonString(lua)),
      (
        'mcp__anywork__anywork_run_code',
        false,
        AcpJsonObject({
          'input': const AcpJsonString(lua),
          'clientRequestId': const AcpJsonString('id'),
        }),
      ),
    ]) {
      final card = host
          ? mapAcpHostToolItem(
              'thread',
              hostTool(
                'host-call',
                source: lua,
                output: '{"output":{"ok":true}}',
              ),
            )
          : _card(
              name: name,
              input: input,
              output: const AcpJsonString('{"output":{"ok":true}}'),
            );
      await tester.pumpWidget(
        acpTestApp(
          SingleChildScrollView(
            child: AcpWorkGroupMemberView(item: card, initiallyExpanded: true),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final row = tester
          .widgetList<TimelineActivityRow>(find.byType(TimelineActivityRow))
          .first;
      expect(row.label, '运行代码');
      expect(row.meta, host ? isNull : '已受理');
      expect(row.icon, Icons.code);
      expect(find.byType(TimelineExpandableItem), findsOneWidget);
      if (host) {
        _expectNativeLua(tester, lua);
      } else {
        final blocks = tester
            .widgetList<StudioCodeBlock>(find.byType(StudioCodeBlock))
            .toList();
        expect(blocks, hasLength(1));
        expect(blocks.single.language, 'lua');
        expect(blocks.single.text, lua);
      }
      expect(find.text('{"output":{"ok":true}}'), findsOneWidget);
      expect(
        tester
            .widget<TimelineToolItemView>(find.byType(TimelineToolItemView))
            .item
            .execution,
        isNull,
      );
    }
  });

  test('recognized run_code RunInput decodes Lua without widening payload matching', () {
    const input = '{"input":"return 42","clientRequestId":"request"}';
    expect(decodeRunCodeArguments(input).code, 'return 42');
    expect(hasCodeExecutionPayload(input), isFalse);
  });

  test('AGY connection aliases preserve the exact underlying host name', () {
    final card = _card(name: 'mcp_anywork_0127d502_anywork_run_code');
    expect(card.tool.acpHostToolName, 'anywork_run_code');
    expect(
      _card(title: 'Run mcp_anywork_0127d502_anywork_run_code').tool.name,
      'Run anywork_run_code',
    );
    expect(
      _card(name: 'mcp_other_0127d502_anywork_run_code').tool.acpHostToolName,
      isNull,
    );
  });

  testWidgets('call_mcp_tool uses only its checked top-level target', (
    tester,
  ) async {
    AcpJsonObject wrapped(
      String tool, [
      Map<String, AcpJsonValue> arguments = const {},
    ]) => AcpJsonObject({
      'ServerName': const AcpJsonString('anywork'),
      'ToolName': AcpJsonString(tool),
      'Arguments': AcpJsonObject(arguments),
    });

    for (final (tool, icon) in [
      ('anywork_run_code', Icons.code),
      ('anywork_task', Icons.task_alt),
      ('anywork_wait', Icons.hourglass_empty),
      ('anywork_api', Icons.manage_search),
    ]) {
      final card = _card(
        callId: 'wrapped-$tool',
        name: 'call_mcp_tool',
        title: 'MCP Tool $tool',
        kind: AcpToolKindView.execute,
        input: wrapped(tool),
      );
      expect(card.tool.acpHostToolName, tool);
      await tester.pumpWidget(acpTestApp(AcpWorkGroupMemberView(item: card)));
      expect(
        tester
            .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
            .icon,
        icon,
      );
    }
    final sampledApi = _card(
      callId: 'sampled-api',
      name: 'call_mcp_tool',
      title: 'MCP Tool anywork_api',
      kind: AcpToolKindView.execute,
      input: wrapped('anywork_api', {'group': AcpJsonString('workspace')}),
    );
    expect(sampledApi.tool.acpHostToolName, 'anywork_api');
    expect(sampledApi.tool.arguments, contains('"group"'));

    for (final (arguments, expected) in [
      (
        {
          'purpose': AcpJsonString('wrapped purpose'),
          'command': AcpJsonString('echo purpose'),
        },
        'wrapped purpose',
      ),
      ({'command': AcpJsonString('echo command-only')}, 'echo command-only'),
    ]) {
      final commandRow = _card(
        callId: 'exec-${expected.replaceAll(' ', '-')}',
        name: 'call_mcp_tool',
        title: 'MCP Tool anywork_exec_command',
        kind: AcpToolKindView.execute,
        input: wrapped('anywork_exec_command', arguments),
      );
      await tester.pumpWidget(
        acpTestApp(AcpWorkGroupMemberView(item: commandRow)),
      );
      expect(find.textContaining(expected), findsOneWidget);
    }

    const source = 'return 42';
    final command = _card(
      callId: 'wrapped-run-code-detail',
      name: 'call_mcp_tool',
      title: 'MCP Tool anywork_run_code',
      kind: AcpToolKindView.execute,
      input: wrapped('anywork_run_code', {
        'input': const AcpJsonString(source),
        'toolSummary': const AcpJsonString('kept in raw details'),
      }),
      output: const AcpJsonString('42'),
    );
    await tester.pumpWidget(
      acpTestApp(
        AcpWorkGroupMemberView(item: command, initiallyExpanded: true),
      ),
    );
    final codeTexts = tester
        .widgetList<StudioCodeBlock>(find.byType(StudioCodeBlock))
        .map((block) => block.text)
        .toList();
    expect(codeTexts, contains(source));
    expect(command.tool.arguments, contains('kept in raw details'));
    expect(jsonDecode(command.tool.displayArguments!), {
      'input': source,
      'toolSummary': 'kept in raw details',
    });
    final rawArguments =
        jsonDecode(command.tool.arguments) as Map<String, dynamic>;
    expect(rawArguments['ServerName'], 'anywork');
    expect(rawArguments['ToolName'], 'anywork_run_code');
    expect(
      rawArguments['Arguments'],
      containsPair('toolSummary', 'kept in raw details'),
    );
    expect(codeTexts, contains(command.tool.arguments));
  });

  testWidgets('unknown wrapped tool does not show the wrapper title', (
    tester,
  ) async {
    final unknown = _card(
      callId: 'unknown-wrapped-tool',
      name: 'call_mcp_tool',
      title: 'MCP Tool anywork_api',
      kind: AcpToolKindView.execute,
      input: AcpJsonObject({
        'ServerName': AcpJsonString('anywork'),
        'ToolName': AcpJsonString('anywork_unknown'),
        'Arguments': AcpJsonObject({'path': AcpJsonString('/x')}),
      }),
    );
    await tester.pumpWidget(acpTestApp(AcpWorkGroupMemberView(item: unknown)));
    expect(
      tester
          .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
          .label,
      'anywork_unknown',
    );
  });

  test('wrapped target aliases and malformed metadata stay conservative', () {
    AcpJsonObject wrapped(
      String tool, [
      Map<String, AcpJsonValue> arguments = const {},
    ]) => AcpJsonObject({
      'ServerName': const AcpJsonString('anywork'),
      'ToolName': AcpJsonString(tool),
      'Arguments': AcpJsonObject(arguments),
    });
    final malformed = _card(
      name: 'call_mcp_tool',
      input: AcpJsonObject({
        'ServerName': const AcpJsonString('anywork'),
        'server_name': const AcpJsonString('other'),
        'ToolName': const AcpJsonString('anywork_run_code'),
        'Arguments': AcpJsonObject({}),
      }),
    );
    expect(malformed.tool.acpHostToolName, isNull);
    final conflicting = _card(
      name: 'call_mcp_tool',
      input: wrapped('anywork_run_code'),
      meta: AcpJsonObject({
        'mcp': AcpJsonObject({
          'server': const AcpJsonString('anywork'),
          'tool': const AcpJsonString('anywork_task'),
        }),
      }),
    );
    expect(conflicting.tool.acpHostToolName, isNull);
    final aliases = _card(
      name: 'call_mcp_tool',
      input: AcpJsonObject({
        'serverName': AcpJsonString('anywork'),
        'tool_name': AcpJsonString('anywork_task'),
        'arguments': AcpJsonObject({}),
      }),
    );
    expect(aliases.tool.acpHostToolName, 'anywork_task');
    final equalArgumentAliases = _card(
      name: 'call_mcp_tool',
      input: AcpJsonObject({
        'ServerName': AcpJsonString('anywork'),
        'ToolName': AcpJsonString('anywork_task'),
        'Arguments': AcpJsonObject({
          'nested': AcpJsonObject({'value': AcpJsonString('same')}),
        }),
        'arguments': AcpJsonObject({
          'nested': AcpJsonObject({'value': AcpJsonString('same')}),
        }),
      }),
    );
    expect(equalArgumentAliases.tool.acpHostToolName, 'anywork_task');
    final unequalArgumentAliases = _card(
      name: 'call_mcp_tool',
      input: AcpJsonObject({
        'ServerName': AcpJsonString('anywork'),
        'ToolName': AcpJsonString('anywork_task'),
        'Arguments': AcpJsonObject({'input': AcpJsonString('one')}),
        'arguments': AcpJsonObject({'input': AcpJsonString('two')}),
      }),
    );
    expect(unequalArgumentAliases.tool.acpHostToolName, isNull);
    final missingArguments = _card(
      name: 'call_mcp_tool',
      input: AcpJsonObject({
        'ServerName': AcpJsonString('anywork'),
        'ToolName': AcpJsonString('anywork_task'),
      }),
    );
    expect(missingArguments.tool.acpHostToolName, isNull);
    final externalServer = _card(
      name: 'call_mcp_tool',
      input: AcpJsonObject({
        'ServerName': AcpJsonString('external'),
        'ToolName': AcpJsonString('anywork_run_code'),
        'Arguments': AcpJsonObject({}),
      }),
    );
    expect(externalServer.tool.acpHostToolName, isNull);
    final unknown = _card(
      name: 'call_mcp_tool',
      title: 'MCP Tool anywork_api',
      kind: AcpToolKindView.execute,
      input: wrapped('anywork_unknown', {'path': AcpJsonString('/x')}),
    );
    expect(unknown.tool.name, 'anywork_unknown');
    expect(unknown.tool.payload['acpTitle'], isNull);
    expect(
      _card(
        name: 'call_mcp_tool',
        input: wrapped('anywork_run_code'),
        meta: AcpJsonObject({'is_mcp_tool_call': AcpJsonBool(false)}),
      ).tool.acpHostToolName,
      isNull,
    );
    expect(
      _card(
        name: 'external_call_mcp_tool',
        input: wrapped('anywork_run_code'),
      ).tool.acpHostToolName,
      isNull,
    );
    expect(
      extractAcpFileDisplayId(
        AcpToolCallUpdateFieldsView(
          name: 'call_mcp_tool',
          status: AcpToolCallStatusView.completed,
          rawInput: wrapped('anywork_show_files'),
          rawOutput: AcpJsonObject({'displayId': AcpJsonString('delivery-1')}),
        ),
      ),
      'delivery-1',
    );
    expect(
      extractAcpFileDisplayId(
        AcpToolCallUpdateFieldsView(
          name: 'call_mcp_tool',
          status: AcpToolCallStatusView.completed,
          rawInput: wrapped('anywork_show_files'),
          rawOutput: AcpJsonObject({
            'result': AcpJsonObject({
              'businessPayload': AcpJsonObject({
                'displayId': const AcpJsonString('not-file-delivery'),
              }),
            }),
          }),
        ),
      ),
      isNull,
    );
  });

  testWidgets(
    'ACP provider receipt and owner terminal program show their own facts',
    (tester) async {
      const providerId = AcpToolCallId('provider-receipt');
      const ownerId = AcpToolCallId('owner-program');
      const source = '  return 42  ';
      final harness = await AcpComponentHarness.create(
        entries: [
          AcpToolEntryChangeView(
            index: 0,
            call: AcpToolCallView(
              toolCallId: providerId,
              title: "Peer program receipt",
              name: 'mcp_anywork_anywork_run_code',
              kind: AcpToolKindView.execute,
              status: AcpToolCallStatusView.completed,
              rawInput: AcpJsonObject({'input': const AcpJsonString(source)}),
              rawOutput: const AcpJsonString(
                '{"id":"owner-program","status":"queued"}',
              ),
            ),
          ),
        ],
      );
      addTearDown(() => harness.close(tester));
      harness.emit(
        AcpHostToolsUpdatedEventView([
          hostTool(ownerId.value, source: source, output: '42'),
        ]),
      );
      await pumpClientUntil(
        tester,
        () => harness.owner.state.content.length == 2,
        'provider and owner execution records',
      );

      for (final (id, status, value) in [
        (providerId, '已受理', '{"id":"owner-program","status":"queued"}'),
        (ownerId, null, '42'),
      ]) {
        final entry = harness.owner.state.content.singleWhere(
          (tool) => switch (tool) {
            AcpConversationToolItem(:final toolCallId) => toolCallId == id,
            AcpConversationHostToolItem(:final call) =>
              call.member.callId == id.value,
            _ => false,
          },
        );
        final view = mapAcpTimelineItem(
          threadId: 'thread',
          index: 0,
          item: entry,
          isLastAndRunning: false,
        ) as AcpTimelineToolCallItem;
        await tester.pumpWidget(
          acpTestApp(
            AcpWorkGroupMemberView(
              key: ValueKey(id),
              item: view,
              initiallyExpanded: true,
            ),
          ),
        );
        final row = tester.widget<TimelineActivityRow>(
          find.byType(TimelineActivityRow),
        );
        expect(row.label, '运行代码');
        expect(row.meta, status);
        expect(find.text('lua'), findsOneWidget);
        if (id == ownerId) {
          _expectNativeLua(tester, source);
        } else {
          final block = tester.widget<StudioCodeBlock>(
            find.byType(StudioCodeBlock),
          );
          expect(block.language, 'lua');
          expect(block.text, source);
        }
        expect(find.text(value), findsOneWidget);
      }
    },
  );

  testWidgets(
    'peer execute does not infer Lua, cwd or exit status from input or title',
    (tester) async {
      final card = _card(
        title: 'Run mcp_anywork_anywork_run_code',
        kind: AcpToolKindView.execute,
        input: AcpJsonObject({'code': const AcpJsonString('  preview only  ')}),
        output: const AcpJsonString(
          '{"exitCode":17,"cwd":"/peer","output":"literal"}',
        ),
      );
      await tester.pumpWidget(acpTestApp(AcpWorkGroupMemberView(item: card)));
      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      final row = tester.widget<TimelineActivityRow>(
        find.byType(TimelineActivityRow),
      );
      expect(row.isIssue, isFalse);
      expect(row.meta, isNull);
      expect(find.text('lua'), findsNothing);
      expect(find.text('  preview only  '), findsNothing);
      expect(find.text(card.tool.arguments), findsOneWidget);
      expect(find.text(card.tool.output), findsOneWidget);
      expect(find.text('退出码 17'), findsNothing);
    },
  );

  testWidgets(
    'host MCP rows reuse semantic names and icons without Native output',
    (tester) async {
      for (final (tool, label, icon) in [
        ('plan_current', '查询当前计划', Icons.checklist_rtl),
        ('workflow_transition', '推进工作流', Icons.route_outlined),
        ('exec', '执行命令', Icons.terminal),
        ('exec_command', '执行命令', Icons.terminal),
      ]) {
        final card = _card(
          name: 'mcp_anywork_anywork_$tool',
          title: 'Run mcp_anywork_anywork_$tool',
        );
        expect(
          timelineToolItemRegistry.resolveForPresentation(card.tool).id,
          'acp.tool',
        );
        await tester.pumpWidget(
          acpTestApp(AcpWorkGroupMemberView(key: ValueKey(tool), item: card)),
        );
        expect(
          tester
              .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
              .label,
          label,
          reason: tool,
        );
        expect(find.byIcon(icon), findsOneWidget, reason: tool);
        await tester.tap(find.byType(TimelineActivityRow));
        await tester.pumpAndSettle();
        expect(find.textContaining('不可用'), findsNothing);
        expect(find.textContaining('待确认'), findsNothing);
      }
    },
  );

  testWidgets(
    'unknown host tool keeps its own prefix; third party stays original',
    (tester) async {
      for (final (name, title, label) in [
        (
          'mcp_anywork_anywork_probe',
          'Run mcp_anywork_anywork_probe',
          'anywork_probe',
        ),
        (
          'mcp_anywork_probe_plain',
          'Run mcp_anywork_probe_plain',
          'Run mcp_anywork_probe_plain',
        ),
        ('mcp_external_anywork_exec', 'External command', 'External command'),
        (null, 'Run mcp_anywork_anywork_exec', 'Run anywork_exec'),
      ]) {
        await tester.pumpWidget(
          acpTestApp(
            AcpWorkGroupMemberView(
              item: _card(name: name, title: title),
            ),
          ),
        );
        expect(
          tester
              .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
              .label,
          label,
        );
        expect(find.byIcon(Icons.handyman_outlined), findsOneWidget);
      }
    },
  );

  test('only complete server namespaces are recognized, with all design separators', () {
    for (final sep in ['__', '_', ':', '/', '.', '-']) {
      for (final prefix in ['anywork$sep', 'mcp${sep}anywork$sep']) {
        final card = _card(name: '${prefix}anywork_exec');
        expect(card.tool.name, 'anywork_exec', reason: prefix);
        expect(card.tool.acpHostToolName, 'anywork_exec');
      }
    }
    for (final name in [
      'anywork_exec',
      'mcp_anywork_exec',
      'external_anywork_anywork_exec',
      'mcp_other_anywork_exec',
      'mcp_anywork_anywork_',
      'mcp_anywork_anywork_exec trailing',
      'mcp_anywork_anywork_exec\n',
    ]) {
      expect(_card(name: name).tool.acpHostToolName, isNull, reason: name);
    }
    expect(
      _card(name: 'mcp_anywork_anywork_anywork_probe').tool.name,
      'anywork_anywork_probe',
    );
  });

  testWidgets(
    'structured identity must be valid and agree with the programmatic name',
    (tester) async {
      AcpJsonObject mcp(String server, String tool) => AcpJsonObject({
        'server': AcpJsonString(server),
        'tool': AcpJsonString(tool),
      });
      final valid = mcp('anywork', 'anywork_plan_current');
      final cases = [
        (
          name: 'anywork_plan_current',
          meta: AcpJsonObject({'mcp': valid}),
          host: true,
        ),
        (name: null, meta: AcpJsonObject({'mcp': valid}), host: true),
        (
          name: 'mcp_anywork_anywork_plan_current',
          meta: AcpJsonObject({
            'mcp': valid,
            'is_mcp_tool_call': const AcpJsonBool(true),
          }),
          host: true,
        ),
        (
          name: 'mcp_anywork_anywork_plan_current',
          meta: AcpJsonObject({
            'mcp': valid,
            'is_mcp_tool_call': const AcpJsonBool(false),
          }),
          host: false,
        ),
        (
          name: 'mcp_anywork_anywork_plan_current',
          meta: AcpJsonObject({
            'is_mcp_tool_call': const AcpJsonString('true'),
          }),
          host: false,
        ),
        (
          name: 'mcp_anywork_anywork_plan_current',
          meta: AcpJsonObject({'mcp': mcp('other', 'anywork_plan_current')}),
          host: false,
        ),
        (
          name: 'mcp_anywork_anywork_plan_current',
          meta: AcpJsonObject({'mcp': mcp('anywork', 'anywork_exec')}),
          host: false,
        ),
        (
          name: 'mcp_other_anywork_plan_current',
          meta: AcpJsonObject({'mcp': valid}),
          host: false,
        ),
        (
          name: 'plan_current',
          meta: AcpJsonObject({'mcp': valid}),
          host: false,
        ),
        (
          name: null,
          meta: AcpJsonObject({'mcp': mcp('anywork', 'plan_current')}),
          host: false,
        ),
        (
          name: null,
          meta: AcpJsonObject({'mcp': mcp('anywork', 'anywork_exec invalid')}),
          host: false,
        ),
        (
          name: null,
          meta: AcpJsonObject({'mcp': const AcpJsonNull()}),
          host: false,
        ),
      ];
      for (final (index, spec) in cases.indexed) {
        final card = _card(
          name: spec.name,
          title: 'Peer title',
          meta: spec.meta,
        );
        await tester.pumpWidget(
          acpTestApp(AcpWorkGroupMemberView(key: ValueKey(index), item: card)),
        );
        expect(
          tester
              .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
              .label,
          spec.host ? '查询当前计划' : 'Peer title',
          reason: '$index',
        );
        expect(
          find.byIcon(
            spec.host ? Icons.checklist_rtl : Icons.handyman_outlined,
          ),
          findsOneWidget,
          reason: '$index',
        );
      }
      for (final malformed in [
        AcpJsonObject({'mcp': const AcpJsonString('anywork')}),
        AcpJsonObject({
          'mcp': AcpJsonObject({
            'server': const AcpJsonBool(true),
            'tool': const AcpJsonString('anywork_exec'),
          }),
        }),
        AcpJsonObject({
          'mcp': AcpJsonObject({'server': const AcpJsonString('anywork')}),
        }),
      ]) {
        expect(
          _card(
            name: 'mcp_anywork_anywork_exec',
            meta: malformed,
          ).tool.acpHostToolName,
          isNull,
        );
      }
      final unknown = _card(
        meta: AcpJsonObject({'mcp': mcp('anywork', 'anywork_unknown')}),
      );
      expect(unknown.tool.name, 'anywork_unknown');
    },
  );

  testWidgets(
    'title-only deduplication is literal, never semantic or a substring rewrite',
    (tester) async {
      for (final (title, expected, meta, name) in [
        ('anywork_anywork_exec', 'anywork_exec', null, null),
        ('Run anywork:anywork_exec', 'Run anywork_exec', null, null),
        (
          'Please Run mcp_anywork_anywork_exec now',
          'Please Run mcp_anywork_anywork_exec now',
          null,
          null,
        ),
        (
          'Run mcp_external_anywork_exec',
          'Run mcp_external_anywork_exec',
          null,
          null,
        ),
        (
          'Run mcp_anywork_anywork_exec',
          'Run mcp_anywork_anywork_exec',
          AcpJsonObject({'is_mcp_tool_call': const AcpJsonBool(false)}),
          null,
        ),
        (
          'Run mcp_anywork_anywork_exec',
          'Run mcp_anywork_anywork_exec',
          null,
          'third_party_exec',
        ),
      ]) {
        await tester.pumpWidget(
          acpTestApp(
            AcpWorkGroupMemberView(
              item: _card(name: name, title: title, meta: meta),
            ),
          ),
        );
        expect(
          tester
              .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
              .label,
          expected,
        );
        expect(find.byIcon(Icons.handyman_outlined), findsOneWidget);
      }
    },
  );

  testWidgets(
    'host styling keeps ACP failure, details and peer output instead of Native acceptance',
    (tester) async {
      const peerOutput = 'peer result, not a Native workflow envelope';
      final card = _card(
        name: 'mcp_anywork_anywork_workflow_transition',
        status: AcpToolCallStatusView.failed,
        output: const AcpJsonString(peerOutput),
      ).copyWith(locations: ['lib/main.dart:7'], terminals: ['peer-terminal']);
      await tester.pumpWidget(acpTestApp(AcpWorkGroupMemberView(item: card)));
      final row = tester.widget<TimelineActivityRow>(
        find.byType(TimelineActivityRow),
      );
      expect(row.label, '推进工作流');
      expect(row.isIssue, isTrue);
      expect(row.essentialMeta, isNull);
      expect(find.byIcon(Icons.route_outlined), findsOneWidget);
      expect(find.byIcon(Icons.error_outline), findsNothing);
      final semantics = tester.ensureSemantics();
      try {
        await tester.pump();
        expect(
          find.bySemanticsLabel(RegExp(r'推进工作流.*已失败', dotAll: true)),
          findsOneWidget,
        );
      } finally {
        semantics.dispose();
      }
      final output = find.text(peerOutput, findRichText: true);
      expect(output, findsNothing);
      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      expect(output, findsOneWidget);
      expect(find.text('lib/main.dart:7'), findsOneWidget);
      expect(find.textContaining('peer-terminal'), findsOneWidget);
      expect(find.textContaining('不可用'), findsNothing);
      expect(find.textContaining('待确认'), findsNothing);
      expect(find.textContaining('未接纳'), findsNothing);
    },
  );

  testWidgets(
    'replay and live merged snapshots share the display boundary without rewriting facts',
    (tester) async {
      final meta = AcpJsonObject({
        'mcp': AcpJsonObject({
          'server': const AcpJsonString('anywork'),
          'tool': const AcpJsonString('anywork_plan_current'),
        }),
      });
      const id = AcpToolCallId('merged-call');
      final harness = await AcpComponentHarness.create(
        entries: [
          AcpToolEntryChangeView(
            index: 0,
            call: AcpToolCallView(
              toolCallId: id,
              title: 'Run mcp_anywork_anywork_plan_current',
              kind: AcpToolKindView.other,
              status: AcpToolCallStatusView.inProgress,
              meta: meta,
            ),
          ),
        ],
      );
      addTearDown(() => harness.close(tester));
      await pumpClientUntil(
        tester,
        () => harness.owner.state.content.isNotEmpty,
        'replay tool',
      );
      AcpTimelineToolCallItem mapped() => mapAcpTimelineItem(
        threadId: 'thread',
        index: 0,
        item: harness.owner.state.content.single,
        isLastAndRunning: false,
      ) as AcpTimelineToolCallItem;
      await tester.pumpWidget(
        acpTestApp(AcpWorkGroupMemberView(item: mapped())),
      );
      expect(
        tester
            .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
            .label,
        '查询当前计划',
      );
      expect(
        tester
            .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
            .active,
        isTrue,
      );
      // EntryPage carries a merged call from the original protocol owner;
      // raw SessionUpdate tool deltas are not a second transcript input.
      harness.entry(
        AcpToolEntryChangeView(
          index: 0,
          call: AcpToolCallView(
            toolCallId: id,
            name: 'mcp_anywork_anywork_plan_current',
            title: 'Peer completed title',
            kind: AcpToolKindView.other,
            status: AcpToolCallStatusView.completed,
            rawOutput: const AcpJsonString('peer replay output'),
            meta: meta,
          ),
        ),
      );
      await pumpClientUntil(
        tester,
        () =>
            (harness.owner.state.content.single as AcpConversationToolItem)
                .fields
                .status ==
            AcpToolCallStatusView.completed,
        'merged live update',
      );
      final source =
          harness.owner.state.content.single as AcpConversationToolItem;
      expect(source.fields.name, 'mcp_anywork_anywork_plan_current');
      expect(source.fields.title, 'Peer completed title');
      expect(source.meta, same(meta));
      await tester.pumpWidget(
        acpTestApp(AcpWorkGroupMemberView(item: mapped())),
      );
      expect(
        tester
            .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
            .label,
        '查询当前计划',
      );
      expect(
        tester
            .widget<TimelineActivityRow>(find.byType(TimelineActivityRow))
            .active,
        isFalse,
      );
      await tester.tap(find.byType(TimelineActivityRow));
      await tester.pumpAndSettle();
      expect(find.textContaining('peer replay output'), findsWidgets);
    },
  );
}

void _expectNativeLua(WidgetTester tester, String source) {
  final lua = find.byWidgetPredicate(
    (widget) => widget is StudioMarkdownCodeBlock && widget.language == 'lua',
  );
  expect(lua, findsOneWidget);
  expect(tester.widget<StudioMarkdownCodeBlock>(lua).code, source);
  final fields = tester.widgetList<CodeField>(
    find.descendant(of: lua, matching: find.byType(CodeField)),
  );
  expect(fields.map((block) => (block.name, block.codes)), [('lua', source)]);
  expect(
    tester
        .widgetList<StudioCodeBlock>(find.byType(StudioCodeBlock))
        .where((block) => block.language == 'lua'),
    isEmpty,
  );
}
