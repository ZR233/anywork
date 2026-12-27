import 'package:anywork_client/models.dart';

import 'chat_payload_reading.dart';
import 'tool_data_value.dart';

/// A single decoded current-contract tool card, owned by one Message.metadata.
/// No history ordering, grouping or synthetic timestamps live in this value.
final class TimelineToolPresentation {
  const TimelineToolPresentation({
    required this.id,
    required this.toolCallId,
    required this.name,
    required this.presentationContract,
    required this.statusString,
    required this.arguments,
    required this.output,
    this.displayArguments,
    this.acpHostToolName,
    this.acpTitleToolName,
    this.acpProgram,
    this.acpResult,
    this.createdAt,
    this.completedAt,
    this.error,
    this.taskId,
    this.workingDirectory,
    this.execution,
    this.exitCode,
    this.timedOut = false,
    this.attachments = const [],
    this.payload = const {},
    this.livePreview,
    this.toolData = const ToolDataArtifactAbsent(),
    this.wait,
    this.executionPresent = true,
    this.frozenObservation = false,
    this.forwardedCallIds = const [],
  });
  final String id;
  final String toolCallId;
  final String name;

  /// Presentation-only Host MCP identity. Never changes the ACP contract,
  /// execution routing, result decoding or acceptance policy.
  final String? acpHostToolName;

  /// Exact title spelling only. It cannot identify the tool or its result.
  final String? acpTitleToolName;

  /// Lua source and observation provenance for the identified ACP host Program.
  /// The peer call may complete with a receipt; only the owner observes the Program.
  final ({bool ownerObservation, String? source})? acpProgram;

  /// Public result fields or MCP text delivered as typed ACP data, not inferred
  /// from the serialized [output]. No field here is an execution fact.
  final ({String? text, bool isError, Map<String, String> fields})? acpResult;
  final String presentationContract;
  final String statusString;
  final String arguments;

  /// Optional normalized argument JSON used only to derive compact row labels.
  /// [arguments] remains the original serialized input for expanded details.
  final String? displayArguments;
  final String output;
  final DateTime? createdAt;
  final DateTime? completedAt;
  final String? error;
  final String? taskId;
  final String? workingDirectory;
  final ToolExecutionMetadata? execution;
  final int? exitCode;
  final bool timedOut;
  final List<ThreadAttachmentView> attachments;
  final Map<String, Object?> payload;
  final String? livePreview;
  ResourceContentRef? resource(String field) => chatResourceRef(payload[field]);

  final ToolDataArtifact toolData;
  final ThreadWaitPresentationView? wait;
  final bool executionPresent;
  final bool frozenObservation;
  final List<String> forwardedCallIds;
  TimelineToolOutcome? get outcome => switch (statusString) {
    'succeeded' => TimelineToolOutcome.succeeded,
    'failed' => TimelineToolOutcome.failed,
    'denied' => TimelineToolOutcome.rejected,
    'cancelled' => TimelineToolOutcome.cancelled,
    'interrupted' => TimelineToolOutcome.interrupted,
    _ => null,
  };
}

enum TimelineToolOutcome { succeeded, failed, rejected, cancelled, interrupted }

bool acpToolIsActive(TimelineToolPresentation item) =>
    switch (item.statusString) {
      'pending' || 'running' || 'inProgress' => true,
      _ => false,
    };
