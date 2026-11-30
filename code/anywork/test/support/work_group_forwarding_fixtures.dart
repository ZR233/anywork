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
  List<BodyRef> bodies = const [],
  Object? toolData,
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
  bodies: bodies,
  payloadJson: jsonEncode({
    'contract': 'anywork.chat/1',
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
    'bodies': [
      if (toolData != null)
        inlineBody(
          'tool.output-artifacts',
          jsonEncode([
            {'toolData': toolData},
          ]),
        ),
    ],
  }),
);

WorkGroupToolCall forwardingExec({
  String callId = 'parent',
  int seq = 1,
  Object? forwardedCallIds,
  String status = 'succeeded',
  String? result = 'Original forwarding result',
  int? exitCode,
  List<BodyRef> bodies = const [],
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
  bodies: bodies,
  toolData: toolData,
);
