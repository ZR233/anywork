import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:path/path.dart' as p;

import 'production_studio_harness.dart';

/// A second application process loads the original local worktree without
/// sending a prompt. The report identifies the task, not its expected output.
Future<void> reopenAgyProgram(
  IntegrationTestWidgetsFlutterBinding binding,
) async {
  final env = Platform.environment;
  final root = await Directory(env['ANYWORK_AGY_SANDBOX']!)
      .resolveSymbolicLinks();
  final home = await Directory(env['ANYWORK_HOME']!).resolveSymbolicLinks();
  expect(home, p.join(root, 'studio-home'));
  expect(env['ANYWORK_AGY_PROGRAM_ONLY'], '1');
  final report = jsonDecode(
    await File(p.join(env['ANYWORK_AGY_ARTIFACTS']!, 'agy-live-report.json'))
        .readAsString(),
  ) as Map<String, dynamic>;
  final threadId = report['threadId'] as String;
  final taskId = report['programTaskId'] as String;
  final harness = await ProductionStudioHarness.start(
    binding: binding,
    artifactsEnvironmentVariable: 'ANYWORK_AGY_ARTIFACTS',
  );
  addTearDown(harness.close);
  final client = harness.graph.client;
  final owner = await client.openAcpConversation(threadId, resume: false);
  await owner.source
      .waitFor(
        (state) =>
            state.error != null ||
            state.ready &&
                !state.openPending &&
                agyHostPrograms(state.content)
                    .any((call) => call.taskId == taskId),
      )
      .timeout(const Duration(seconds: 90));
  final state = owner.state;
  expect(state.error, isNull);
  expect(state.remoteSessionId!.value, report['remoteSessionId']);
  expect(state.activeRun, isNull);
  final program = agyHostPrograms(state.content)
      .singleWhere((call) => call.taskId == taskId);
  expect(program.historical, isTrue);
  expect(
    await agyProgramOutput(client, threadId, program),
    contains('host-program-682'),
  );
  expect(
    state.content.whereType<AcpConversationHostToolItem>().where(
      (item) =>
          item.call.parentCallId == program.member.callId &&
          item.call.member.toolName == 'exec' &&
          item.call.historical,
    ),
    hasLength(1),
  );
}

Iterable<AcpHostToolCallView> agyHostPrograms(
  Iterable<AcpConversationContentItem> content,
) => content
    .whereType<AcpConversationHostToolItem>()
    .map((item) => item.call)
    .where(
      (call) =>
          call.taskId != null &&
          call.parentCallId == null &&
          call.member.toolName == 'run_code',
    );

Future<String> agyProgramOutput(
  AnyworkClient client,
  String threadId,
  AcpHostToolCallView program,
) async {
  final output = mapAcpHostToolItem(
    threadId,
    program,
  ).tool.resource('outputRef')!;
  final page = await client.readResourceWindow(
    threadId,
    output.resourceId,
    offset: 0,
    maxBytes: 8192,
  );
  return page.text!;
}
