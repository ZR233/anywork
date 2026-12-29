import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resource_reader.dart';
import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/work_group_member_view.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/work_group_members_view.dart';
import 'package:anywork/src/features/conversation/timeline/work_group/work_group_presentation.dart';

import '../support/fake_studio/studio_demo_api.dart' show demoWorkMemberHead;

import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/work_group_forwarding_fixtures.dart';

Widget _host(Widget child, {String language = 'en'}) => MaterialApp(
  locale: Locale(language),
  theme: pureStudioTheme(),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: SingleChildScrollView(child: child)),
);

void main() {
  test('failed historical show_files presents media only with a receipt', () {
    for (final (preview, expected) in [
      (<String, Object?>{'hasOutputArtifacts': true}, true),
      (<String, Object?>{}, false),
    ]) {
      expect(
        historicalToolPresentsFiles(
          ToolMemberHead(
            callId: 'show-files',
            toolName: 'show_files',
            status: 'failed',
            presentationContract: 'builtin.show_files@1',
            preview: preview,
          ),
        ),
        expected,
        reason: 'preview: $preview',
      );
    }
  });

  testWidgets(
    'forwarded Rust shell streams appear once before raw disclosure',
    (tester) async {
      final fixture =
          (jsonDecode(
            File('test/fixtures/tool_data_rust.json').readAsStringSync(),
          ) as List).cast<Map<String, Object?>>().singleWhere(
            (entry) => entry['name'] == 'exec_nonzero',
          );
      final output = fixture['output'] as Map<String, Object?>;
      final data =
          ((output['outputArtifacts'] as List).single as Map)['toolData']
              as Map;
      final stdout = data['stdout'] as String;
      final stderr = data['stderr'] as String;
      Map<String, Object?> ref(String id, String text) => resourceFields(
        ResourceContentRef(
          resourceId: id,
          bytes: utf8.encode(text).length,
          mediaType: 'text/plain',
        ),
      );
      final parent = forwardingExec(
        forwardedCallIds: ['child'],
        result: output['result'] as String,
      );
      final shell = forwardingTool(
        callId: 'child',
        seq: 2,
        name: 'exec',
        contract: 'builtin.exec@3',
        status: 'failed',
        arguments: '',
        result: null,
        fields: {
          'command': 'fixture',
          'exitCode': 7,
          'stdoutRef': ref('out', stdout),
          'stderrRef': ref('err', stderr),
        },
      );
      await tester.pumpWidget(
        _host(
          TimelineResourceScope(
            reader: (
              generation: null,
              identity: shell,
              isActive: () => true,
              readResourceWindow:
                  (id, {required offset, required maxBytes}) async {
                    final text = id == 'out' ? stdout : stderr;
                    expect(offset, 0);
                    return ResourceWindow(
                      offset: 0,
                      text: text,
                      totalBytes: utf8.encode(text).length,
                      eof: true,
                    );
                  },
            ),
            child: WorkGroupMembersView(members: [parent, shell]),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('fixture'), findsOneWidget);
      expect(find.byIcon(Icons.error_outline), findsOneWidget);
      await tester.tap(find.text('fixture'));
      await tester.pumpAndSettle();
      for (final label in ['Standard output', 'Standard error']) {
        final row = find.text(label);
        await tester.ensureVisible(row);
        await tester.tap(row);
        await tester.pumpAndSettle();
      }
      expect(find.text('return inspect_project()'), findsOneWidget);
      expect(find.text(stdout), findsOneWidget);
      expect(find.text(stderr), findsOneWidget);
      expect(find.text(output['result'] as String), findsNothing);
      final raw = find.byKey(ValueKey('timeline-exec-raw:${parent.id}'));
      await tester.ensureVisible(raw);
      await tester.tap(find.descendant(of: raw, matching: find.text('Result')));
      await tester.pumpAndSettle();
      expect(find.text(output['result'] as String), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  test(
    'single and multiple forwarding keeps display order and original identity',
    () {
      final parent = forwardingExec(forwardedCallIds: ['later', 'first']);
      final first = forwardingTool(callId: 'first', seq: 2);
      final later = forwardingTool(
        callId: 'later',
        seq: 3,
        name: 'Second operation',
      );
      final members = <WorkGroupMember>[parent, first, later];
      final rows = workGroupPresentation(members);
      expect(rows.map((row) => row.member), [first, later]);
      expect(rows.first.member, same(first));
      expect(rows.first.forwardedCalls.single, same(parent));
      expect(rows.last.forwardedCalls, isEmpty);
      expect(members, [parent, first, later]);
      final single = workGroupPresentation([
        first,
        forwardingExec(forwardedCallIds: ['first']),
      ]);
      expect(single.single.member, same(first));
      expect(single.single.forwardedCalls.single.callId, 'parent');

      for (final count in [17, 31, 64]) {
        final ids = List.generate(count, (index) => 'call-$index-${'x' * 32}');
        final forwarder = demoWorkMemberHead(
          forwardingExec(forwardedCallIds: ids),
        );
        final targetHeads = [
          for (final (index, callId) in ids.indexed)
            demoWorkMemberHead(
              forwardingTool(
                callId: callId,
                seq: index + 2,
                status: index == count - 1 ? 'failed' : 'succeeded',
              ),
            ),
        ];
        final expanded = historicalMemberRows([forwarder, ...targetHeads])
            .toList();
        expect(expanded.map((row) => row.$1), targetHeads);
        expect(expanded.first.$2, [forwarder]);
        if (count == 64) {
          final firstPage = [forwarder, ...targetHeads.take(31)];
          final partial = historicalMemberRows(firstPage).toList();
          expect(partial.map((row) => row.$1), firstPage);
          expect(partial.every((row) => row.$2.isEmpty), isTrue);
        }
      }
    },
  );

  test(
    'missing, independent, cross-group and non-contractual calls stay visible',
    () {
      final target = forwardingTool(callId: 'child', seq: 2);
      for (final ids in <Object?>[
        null,
        <String>[],
        ['outside'],
        ['child', 'outside'],
        ['child', 'child'],
        [''],
        [1],
        'child',
      ]) {
        final parent = forwardingExec(forwardedCallIds: ids);
        final rows = workGroupPresentation([parent, target]);
        expect(rows.map((row) => row.member), [parent, target], reason: '$ids');
        expect(rows.every((row) => row.forwardedCalls.isEmpty), isTrue);
      }
      final independent = forwardingExec(
        result: 'An independently authored result',
      );
      expect(workGroupPresentation([independent, target]).length, 2);
      final shell = forwardingTool(
        callId: 'shell',
        seq: 1,
        name: 'exec_command',
        contract: 'builtin.exec@2',
        forwardedCallIds: ['child'],
        arguments: '{"command":"cargo test"}',
      );
      expect(workGroupPresentation([shell, target]).length, 2);
      final chain = forwardingExec(
        callId: 'nested',
        seq: 2,
        forwardedCallIds: ['child'],
      );
      final outer = forwardingExec(forwardedCallIds: ['nested']);
      expect(
        workGroupPresentation([outer, chain, target]).map((row) => row.member),
        [outer, chain, target],
      );
      final duplicate = forwardingTool(callId: 'child', seq: 3);
      final linked = forwardingExec(forwardedCallIds: ['child']);
      expect(workGroupPresentation([linked, target, duplicate]).length, 3);
      WorkGroupToolCall legacy(Object ids, {String? contract}) =>
          WorkGroupToolCall(
            id: 'uncontracted',
            seq: 1,
            callId: 'parent',
            toolName: 'exec',
            status: 'succeeded',
            summary: 'exec',
            payloadJson: jsonEncode({
              'contract': ?contract,
              'data': {
                'state': {
                  'output': {'forwardedCallIds': ids},
                },
              },
            }),
          );
      final uncontracted = legacy(['child']);
      expect(
        workGroupPresentation([uncontracted, target]).single.member,
        same(target),
      );
      for (final malformed in [
        legacy(['child', 'child']),
        legacy(['child', 1]),
        legacy(['child', ' ']),
        legacy(['child'], contract: 'foreign.event/3'),
      ]) {
        expect(
          workGroupPresentation([malformed, target]).map((row) => row.member),
          [malformed, target],
        );
      }
    },
  );

  test(
    'all targets must be terminal and presentable; failures keep their own row',
    () {
      final first = forwardingTool(callId: 'first', seq: 2);
      final parent = forwardingExec(forwardedCallIds: ['first', 'second']);
      for (final status in [
        'running',
        'queued',
        'backgroundStarted',
        'backgrounded',
      ]) {
        final active = forwardingTool(callId: 'second', seq: 3, status: status);
        expect(
          workGroupPresentation([parent, first, active]).length,
          3,
          reason: status,
        );
      }
      final second = forwardingTool(callId: 'second', seq: 3);
      for (final status in ['failed', 'cancelled', 'interrupted', 'running']) {
        final failedParent = forwardingExec(
          forwardedCallIds: ['first', 'second'],
          status: status,
        );
        expect(
          workGroupPresentation([failedParent, first, second]).length,
          3,
          reason: status,
        );
      }
      final failedChild = forwardingTool(
        callId: 'second',
        seq: 3,
        status: 'failed',
      );
      final rows = workGroupPresentation([parent, first, failedChild]);
      expect(rows.map((row) => row.member), [first, failedChild]);
      expect(rows.first.forwardedCalls, hasLength(1));
      final malformed = WorkGroupToolCall(
        id: 'malformed',
        callId: 'second',
        seq: 3,
        toolName: 'Inspect project',
        status: 'succeeded',
        summary: '',
        payloadJson: jsonEncode({
          'contract': 'anywork.event/3',
          'type': 'tool',
          'data': {
            'invocation': {},
            'state': {'kind': 'succeeded'},
          },
        }),
      );
      expect(workGroupPresentation([parent, first, malformed]).length, 3);
    },
  );

  testWidgets('forwarding details are reachable once and read lazily', (
    tester,
  ) async {
    const result = 'Original parent result loaded on demand';
    final reference = ResourceContentRef(
      resourceId: 'parent-result',
      bytes: utf8.encode(result).length,
      mediaType: 'text/plain',
    );
    final parent = forwardingExec(
      forwardedCallIds: ['second', 'first'],
      result: null,
      resultResource: reference,
    );
    final first = forwardingTool(callId: 'first', seq: 2);
    final second = forwardingTool(
      callId: 'second',
      seq: 3,
      name: 'Second operation',
    );
    final members = <WorkGroupMember>[parent, first, second];
    final reads = <String>[];
    await tester.pumpWidget(
      _host(
        TimelineResourceScope(
          reader: (
            generation: null,
            identity: members,
            isActive: () => true,
            readResourceWindow:
                (ref, {required offset, required maxBytes}) async {
                  reads.add(ref);
                  return ResourceWindow(
                    offset: 0,
                    text: result,
                    totalBytes: utf8.encode(result).length,
                    eof: true,
                  );
                },
          ),
          child: WorkGroupMembersView(members: members),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byType(WorkGroupMemberView), findsNWidgets(2));
    expect(find.text('Inspect project'), findsOneWidget);
    expect(find.text('Second operation'), findsOneWidget);
    expect(find.text('exec'), findsNothing);
    expect(reads, isEmpty);

    await tester.tap(find.text('Second operation'));
    await tester.pumpAndSettle();
    expect(find.text('exec'), findsNothing);
    await tester.tap(find.text('Inspect project'));
    await tester.pumpAndSettle();
    expect(find.text('Original child result'), findsNWidgets(2));
    expect(find.text('exec'), findsNothing);
    expect(find.text('return inspect_project()'), findsOneWidget);
    expect(reads, isEmpty);
    final raw = find.byKey(ValueKey('timeline-exec-raw:${parent.id}'));
    await tester.ensureVisible(raw);
    await tester.tap(find.descendant(of: raw, matching: find.text('Result')));
    await tester.pumpAndSettle();
    expect(reads, [reference.resourceId]);
    expect(find.text(result), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'media keeps its inline attachment when forwarding details are added',
    (tester) async {
      final parent = forwardingExec(forwardedCallIds: ['media']);
      final media = forwardingTool(
        callId: 'media',
        seq: 2,
        name: 'show_files',
        contract: 'builtin.show_files@1',
      );
      await tester.pumpWidget(
        _host(
          TimelineResourceScope(
            reader: (
              generation: null,
              identity: media,
              isActive: () => true,
              readResourceWindow:
                  (_, {required offset, required maxBytes}) async =>
                      throw StateError(
                        'The inline media fixture has no external body',
                      ),
            ),
            child: WorkGroupMembersView(
              members: [parent, media],
              attachmentBuilder: (_) => const Text('Original media attachment'),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Original media attachment'), findsOneWidget);
      expect(find.text('exec'), findsNothing);
      await tester.tap(find.text('Show files'));
      await tester.pumpAndSettle();
      expect(find.text('Original media attachment'), findsOneWidget);
      expect(find.text('exec'), findsNothing);
      expect(find.text('return inspect_project()'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('live completion preserves the target disclosure and identity', (
    tester,
  ) async {
    final parent = forwardingExec(forwardedCallIds: ['child']);
    Widget display(String status) => _host(
      WorkGroupMembersView(
        members: [
          parent,
          forwardingTool(callId: 'child', seq: 2, status: status),
        ],
      ),
    );
    await tester.pumpWidget(display('running'));
    await tester.pump();
    expect(find.text('exec'), findsOneWidget);
    final target = find.byWidgetPredicate(
      (widget) =>
          widget is WorkGroupMemberView &&
          widget.key == const ValueKey('tool:child'),
    );
    final originalElement = tester.element(target);
    final targetRow = find
        .descendant(of: target, matching: find.byType(TimelineActivityRow))
        .first;
    await tester.tap(targetRow);
    await tester.pump(const Duration(milliseconds: 300));
    await tester.pumpWidget(display('succeeded'));
    await tester.pumpAndSettle();
    expect(tester.element(target), same(originalElement));
    final completedRow = find
        .descendant(of: target, matching: find.byType(TimelineActivityRow))
        .first;
    expect(tester.widget<TimelineActivityRow>(completedRow).expanded, isTrue);
    expect(
      find.descendant(
        of: target,
        matching: find.text('return inspect_project()'),
      ),
      findsOneWidget,
    );
    expect(find.text('Inspect project'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  for (final language in ['zh', 'en']) {
    testWidgets(
      'shell summary keeps target, elapsed and nonzero failure ($language)',
      (tester) async {
        for (final (status, exitCode) in [
          ('succeeded', 0),
          ('succeeded', 7),
          ('failed', 7),
        ]) {
          final shell = forwardingTool(
            callId: 'shell',
            seq: 1,
            name: 'exec_command',
            contract: 'builtin.exec@2',
            status: status,
            arguments: '{"command":"cargo test"}',
            exitCode: exitCode,
          );
          await tester.pumpWidget(
            _host(WorkGroupMemberView(member: shell), language: language),
          );
          await tester.pumpAndSettle();
          final row = tester.widget<TimelineActivityRow>(
            find.byType(TimelineActivityRow),
          );
          expect(row.label, 'cargo test');
          if (exitCode != 0) expect(row.essentialMeta, contains('7'));
          expect(row.meta, contains(language == 'zh' ? '用时 2 秒' : 'Took 2s'));
          expect(row.isIssue, exitCode != 0);
          expect(row.icon, Icons.terminal);
          final glyph = exitCode == 0 ? Icons.terminal : Icons.error_outline;
          expect(find.byIcon(glyph), findsOneWidget);
          if (exitCode != 0) {
            final icon = tester.widget<Icon>(find.byIcon(glyph));
            expect(
              icon.color,
              Theme.of(tester.element(find.byIcon(glyph))).colorScheme.error,
            );
          }
          if (exitCode != 0) expect(row.meta, contains('7'));
          expect(find.byType(TimelineToolItemView), findsOneWidget);
        }
      },
    );
  }
}
