import 'package:anywork_client/models.dart';

import '../../rust/api/studio/types/presentation.dart' as frb_presentation;
import 'studio_numeric_converters.dart';

WorkGroupToolCall workGroupToolCallFromFrb(
  frb_presentation.BridgeWorkGroupMember_ToolCall row,
) => WorkGroupToolCall(
  id: row.id,
  seq: exactTimelineInt(row.seq, 'sequence'),
  callId: row.callId,
  turnId: row.turnId,
  toolName: row.toolName,
  presentationContract: row.presentationContract,
  execution: toolExecutionFromFrb(row.execution),
  status: row.status,
  summary: row.summary,
  arguments: row.arguments,
  resultPreview: row.resultPreview,
  payloadJson: row.payloadJson,
  waitJson: row.waitJson,
  startedAtMs: timelineMillisFromFrb(row.startedAtMs),
  finishedAtMs: timelineMillisFromFrb(row.finishedAtMs),
);

ToolExecutionMetadata? toolExecutionFromFrb(
  frb_presentation.BridgeToolExecutionMetadata? value,
) => value == null
    ? null
    : ToolExecutionMetadata(
        domain: value.domain,
        requestedDomain: value.requestedDomain,
        targetLabel: value.targetLabel,
        transport: value.transport,
        cwd: value.cwd,
      );
