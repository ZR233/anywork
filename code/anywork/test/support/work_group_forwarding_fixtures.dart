import 'dart:convert';

import 'package:anywork_client/models.dart';

import 'chat_fixtures.dart';

WorkGroupToolCall forwardingTool({
  required String callId,
  required int seq,
  String name = 'Inspect project',
  String contract = 'generic@1',
  String status = 'succeeded',
  String arguments = '{}',
  String? result = 'Original child result',
  Object? forwardedCallIds,
  int? exitCode,
  ResourceContentRef? resultResource,
  Object? toolData,
  Map<String, Object?> fields = const {},
}) => WorkGroupToolCall(
  id: 'tool:$callId',
  callId: callId,
  seq: seq,
  toolName: name,
  presentationContract: contract,
  status: status,
  summary: name,
  arguments: arguments,
  resultPreview: result,
  startedAtMs: 1000,
  finishedAtMs: status == 'running' ? null : 3000,
  payloadJson: jsonEncode({
    'contract': 'anywork.event/3',
    'meta': {
      'tool': {'callId': callId, 'name': name},
    },
    'arguments': arguments,
    'result': ?(resultResource == null
        ? result
        : resourceFields(resultResource)),
    'toolData': ?toolData,
    ...fields,
    'type': 'tool',
    'data': {
      'invocation': {
        'toolCallId': callId,
        'name': name,
        'presentationContract': contract,
      },
      'state': {
        'kind': status,
        if (status == 'succeeded') 'completedAt': 3,
        if (status == 'failed') 'failedAt': 3,
        'output': {
          'attachments': <Object?>[],
          'forwardedCallIds': ?forwardedCallIds,
          'exitCode': ?exitCode,
        },
      },
    },
  }),
);

WorkGroupToolCall forwardingExec({
  String callId = 'parent',
  int seq = 1,
  Object? forwardedCallIds,
  String status = 'succeeded',
  String? result = 'Original forwarding result',
  int? exitCode,
  ResourceContentRef? resultResource,
  Object? toolData,
}) => forwardingTool(
  callId: callId,
  seq: seq,
  name: 'exec',
  contract: 'generic@1',
  arguments: '{"code":"return inspect_project()"}',
  status: status,
  result: result,
  forwardedCallIds: forwardedCallIds,
  exitCode: exitCode,
  resultResource: resultResource,
  toolData: toolData,
);
