import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../state/chat_item_presentation.dart';
import '../../state/chat_payload_reading.dart';
import '../../state/timeline_feed_projection.dart';
import '../../state/tool_presentation.dart';
import '../../tools/support/tool_status_labels.dart';
import '../../tools/tool_item_view.dart';
import '../../widgets/content_layout_witness.dart';
import '../work_group_member_adapter.dart';

const _commandToolNames = {
  'exec',
  'exec_command',
  'shell',
  'write_stdin',
  'bash',
};

TimelineToolPresentation workGroupToolPresentationFromMember(
  WorkGroupToolCall member, {
  ChatItemPresentation? presentation,
  bool isLive = false,
}) {
  final item = presentation ?? timelineFeedMember(member);
  final status = normalizeWorkGroupToolStatus(member.status);
  final livePreview = isLive && isTimelineToolActive(status)
      ? member.resultPreview
      : null;
  final reading = readToolCard(item, execution: member.execution);
  if (reading is DecodedToolCard) {
    final base = reading.value;
    return TimelineToolPresentation(
      id: base.id,
      toolCallId: base.toolCallId,
      name: base.name,
      presentationContract: base.presentationContract,
      statusString: livePreview == null ? base.statusString : status,
      arguments: base.arguments,
      output: livePreview == null ? base.output : '',
      livePreview: livePreview,
      createdAt: _millisToDateTime(member.startedAtMs),
      completedAt: livePreview != null
          ? null
          : base.completedAt ?? _millisToDateTime(member.finishedAtMs),
      error: base.error,
      taskId: base.taskId,
      workingDirectory: base.workingDirectory,
      execution: base.execution,
      exitCode: base.exitCode,
      timedOut: base.timedOut,
      attachments: base.attachments,
      payload: base.payload,
      toolData: base.toolData,
      wait: base.wait,
      forwardedCallIds: base.forwardedCallIds,
    );
  }

  final statusString = normalizeWorkGroupToolStatus(member.status);
  final rawArgs = member.arguments ?? '';
  final trimmedSummary = member.summary.trim();
  final effectiveArgs =
      rawArgs.trim().isEmpty &&
          trimmedSummary.isNotEmpty &&
          trimmedSummary != member.toolName
      ? (member.toolName == 'run_code'
            ? jsonEncode({'code': trimmedSummary})
            : _commandToolNames.contains(member.toolName)
            ? jsonEncode({'command': trimmedSummary})
            : rawArgs)
      : rawArgs;
  return TimelineToolPresentation(
    id: member.id,
    toolCallId: member.callId,
    name: member.toolName,
    presentationContract: member.presentationContract ?? '',
    execution: member.execution,
    statusString: statusString,
    arguments: effectiveArgs,
    output: livePreview != null ? '' : (member.resultPreview ?? ''),
    livePreview: livePreview,
    createdAt: _millisToDateTime(member.startedAtMs),
    completedAt: _millisToDateTime(member.finishedAtMs),
    wait: _decodeWaitJson(member.waitJson),
    forwardedCallIds: _legacyExecForwarding(member, item),
  );
}

/// Old Lua `exec` atoms predate event envelopes. Read only their original
/// output relation, never infer forwarding from source or an unknown schema.
List<String> _legacyExecForwarding(
  WorkGroupToolCall member,
  ChatItemPresentation item,
) {
  if (member.toolName != 'exec' ||
      (member.presentationContract?.isNotEmpty ?? false) ||
      item.compatibility != ChatItemCompatibility.unknown) {
    return const [];
  }
  try {
    final raw = jsonDecode(member.payloadJson);
    if (raw is! Map || raw.containsKey('contract')) return const [];
    if (raw case {'data': {'state': final Map state}}) {
      final output = state['output'];
      if (output is! Map ||
          state.containsKey('kind') &&
              !const {'succeeded', 'completed'}.contains(state['kind']) ||
          output['exitCode'] != null && output['exitCode'] != 0) {
        return const [];
      }
      return verifiedForwardedCallIds(output['forwardedCallIds']);
    }
  } on FormatException {
    return const [];
  }
  return const [];
}

/// 渲染工作组内的工具调用，直接复用 [TimelineToolItemView] 与 [timelineToolItemRegistry]。
class ToolMemberItem extends WorkGroupMemberAdapter {
  const ToolMemberItem();

  @override
  String get id => 'work_group.tool_call';

  @override
  WorkGroupMemberMatcher get matcher =>
      const WorkGroupMemberMatcher.kind(WorkGroupMemberKind.toolCall);

  @override
  Widget build(WorkGroupMemberContext context) {
    if (context.presentedTool case final tool?) {
      return _buildView(context, tool);
    }
    final member = context.member as WorkGroupToolCall;
    final item = context.toolPresentation!;
    final tool = workGroupToolPresentationFromMember(
      member,
      presentation: item,
      isLive: context.isLive,
    );
    final additional = context.additionalContentBuilder;
    final attachments = context.attachmentBuilder;
    final hasAttachments = item.attachments.isNotEmpty && attachments != null;

    Widget witness(String text, Widget child) {
      final clock = context.monotonicMicros;
      final onLayout = context.onContentLayout;
      if (text.trim().isEmpty || clock == null || onLayout == null) {
        return child;
      }
      return ContentLayoutWitness(
        itemId: item.id,
        monotonicMicros: clock,
        onContentLayout: onLayout,
        isDisplayActive: context.isDisplayActive,
        child: child,
      );
    }

    return _buildView(
      context,
      tool,
      witness: witness,
      additionalContent: !hasAttachments && additional == null
          ? null
          : (_) => Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                if (additional != null) Builder(builder: additional),
                if (hasAttachments) attachments(item),
              ],
            ),
    );
  }

  Widget _buildView(
    WorkGroupMemberContext context,
    TimelineToolPresentation tool, {
    Widget Function(String, Widget)? witness,
    WidgetBuilder? additionalContent,
  }) {
    return TimelineToolItemView(
      key: ValueKey(tool.id),
      item: tool,
      workGroupMember: true,
      detailsOnly: context.detailsOnly,
      now: context.now,
      initiallyExpanded: context.initiallyExpanded,
      onExpansionChanged: context.onExpansionChanged,
      markdownBuilder: context.bodyBuilder,
      contentWitness: witness,
      additionalContentBuilder: additionalContent,
    );
  }
}

String normalizeWorkGroupToolStatus(String status) => switch (status) {
  'completed' => 'succeeded',
  'waitingApproval' => 'awaitingApproval',
  _ => status,
};

DateTime? _millisToDateTime(int? ms) =>
    ms != null && ms.abs() <= 8640000000000000
    ? DateTime.fromMillisecondsSinceEpoch(ms, isUtc: true)
    : null;

ThreadWaitPresentationView? _decodeWaitJson(String? waitJson) {
  if (waitJson == null || waitJson.trim().isEmpty) return null;
  try {
    return readThreadWaitPresentation(jsonDecode(waitJson));
  } on FormatException {
    return null;
  }
}
