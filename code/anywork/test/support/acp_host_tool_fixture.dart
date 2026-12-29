import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';

import 'work_group_forwarding_fixtures.dart';

AcpHostToolCallView hostTool(
  String id, {
  String? taskId,
  String tool = 'run_code',
  String status = 'succeeded',
  String? source,
  String? output,
  String? displayId,
  String? parentCallId,
  int seq = 1,
  bool historical = false,
  Object? forwarded,
}) {
  final contract = switch (tool) {
    'run_code' => 'builtin.run_code@3',
    'api' || 'wait' || 'task' => 'studio.host.$tool',
    'show_files' => 'builtin.show_files@1',
    _ => 'generic@1',
  };
  return AcpHostToolCallView(
    taskId: taskId ?? id,
    historical: historical,
    displayId: displayId,
    parentCallId: parentCallId,
    member: WorkGroupToolCall(
      id: 'call:$id',
      callId: id,
      toolName: tool,
      seq: seq,
      summary: tool,
      status: status,
      presentationContract: contract,
      arguments: source,
      resultPreview: output,
      payloadJson: forwarded == null
          ? '{}'
          : forwardingTool(
              callId: id,
              name: tool,
              contract: contract,
              seq: seq,
              arguments: source ?? '',
              result: output,
              status: status,
              forwardedCallIds: forwarded,
            ).payloadJson,
    ),
  );
}
