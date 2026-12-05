import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../../shared/studio_code_block.dart';
import '../../../../../shared/studio_markdown.dart';
import '../../connectors/timeline_feed_body_connector.dart';
import '../../state/chat_item_presentation.dart';
import '../../state/chat_payload_reading.dart';
import '../../state/timeline_feed_projection.dart';
import '../../state/tool_presentation.dart';
import '../../tools/support/tool_status_labels.dart';
import '../../tools/tool_item_registry.dart';
import '../../tools/tool_item_view.dart';
import '../../widgets/content_layout_witness.dart';
import '../../widgets/timeline_activity_row.dart';
import '../../widgets/timeline_content_range_view.dart';
import '../work_group_member_adapter.dart';

const _commandToolNames = {
  'exec',
  // Saved uncontracted command history may contain these old names. They only
  // control how its stored command summary is rendered, never live execution.
  'exec_command',
  'shell',
  'write_stdin',
  'bash',
};

/// 将 [WorkGroupToolCall] 归一为 [TimelineToolPresentation]，供实时工作组与历史工作组共用。
///
/// 优先使用 `timelineFeedMember(member)` 解码完整载荷；若 `payloadJson` 为空或缺少
/// `invocation`（例如实时轻量流式原子或精简测试样例），直接从成员字段构造合法卡片。
TimelineToolPresentation workGroupToolPresentationFromMember(
  WorkGroupToolCall member, {
  ChatItemPresentation? presentation,
  String? argumentsOverride,
  bool isLive = false,
}) {
  final item = presentation ?? timelineFeedMember(member);
  final reading = argumentsOverride == null && member.execution == null
      ? item.toolCard
      : readToolCard(
          item,
          arguments: argumentsOverride,
          execution: member.execution,
        );
  if (reading is DecodedToolCard) {
    return _enrichToolPresentation(reading.value, member, isLive: isLive);
  }

  final statusString = normalizeWorkGroupToolStatus(member.status);
  final rawArgs = argumentsOverride ?? member.arguments ?? '';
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
  final hasResultRef = member.bodies.any((b) => b.bodyKey == 'tool.result');
  final activeTailOnly =
      isLive && isTimelineToolActive(statusString) && !hasResultRef;

  return TimelineToolPresentation(
    id: member.id,
    toolCallId: member.callId,
    name: member.toolName,
    presentationContract: member.presentationContract ?? '',
    execution: member.execution,
    statusString: statusString,
    arguments: effectiveArgs,
    output: activeTailOnly ? '' : (member.resultPreview ?? ''),
    createdAt: _millisToDateTime(member.startedAtMs),
    completedAt: _millisToDateTime(member.finishedAtMs),
    wait: _decodeWaitJson(member.waitJson),
  );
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
    final member = context.member as WorkGroupToolCall;
    final item = timelineFeedMember(member);
    final known =
        item.presentationContract == null ||
        timelineToolItemRegistry.lookupExact(item.presentationContract) != null;
    final latest = item.eventContent;
    final start = context.startData;
    final latestRef = _boundedReference(latest, known);
    final startRef = _boundedReference(
      start,
      known &&
          (item.data['invocation'] == null ||
              member.execution == null && item.data['execution'] == null ||
              item.data['wait'] == null && member.waitJson != null),
    );
    if (latestRef != null || latest is InlineEventContent && startRef != null) {
      return TimelineVisibleRead<({Object? latest, Object? start})>(
        key: ValueKey((latestRef, startRef)),
        read: (feed, current) async => (
          latest: latestRef == null
              ? (latest as InlineEventContent).value
              : await feed.readEventData(latestRef, isCurrent: current),
          start: startRef == null
              ? _inlineValue(start)
              : await feed.readEventData(startRef, isCurrent: current),
        ),
        builder: (data) =>
            _buildResolvedTool(context, member, item, data.latest, data.start),
      );
    }
    if (latest is InlineEventContent && start is InlineEventContent && known) {
      return _buildResolvedTool(
        context,
        member,
        item,
        latest.value,
        start.value,
      );
    }
    return _buildForItem(context, member, item);
  }

  static Object? _inlineValue(EventContent? content) =>
      content is InlineEventContent ? content.value : null;

  static BodyRef? _boundedReference(EventContent? data, bool needed) =>
      data is ReferencedEventContent &&
          needed &&
          data.reference.byteLength <= timelineEventDataBudget
      ? data.reference
      : null;

  Widget _buildResolvedTool(
    WorkGroupMemberContext context,
    WorkGroupToolCall member,
    ChatItemPresentation item,
    Object? value,
    Object? earlier,
  ) => _buildForItem(
    context,
    member,
    item.withResolvedData(
      value,
      defaults: {
        if (earlier is Map<String, Object?>)
          for (final key in ['invocation', 'execution', 'wait'])
            if (earlier[key] != null) key: earlier[key],
        if (item.data['wait'] case final wait?) 'wait': wait,
      },
    ),
  );

  Widget _buildForItem(
    WorkGroupMemberContext context,
    WorkGroupToolCall member,
    ChatItemPresentation item, {
    String? argumentsOverride,
  }) {
    final argumentBody = item.body('tool.arguments');
    if (argumentBody?.feedReference case final reference?
        when argumentsOverride == null &&
            member.execution == null &&
            item.data['execution'] == null &&
            argumentBody!.hasInline == false &&
            reference.byteLength <= timelineBodyWindowMaxBytes) {
      return TimelineFeedBodyConnector(
        itemId: item.id,
        reference: reference,
        label: context.l10n.timelineToolArguments,
        disclosed: true,
        witness: (_, child) => child,
        bodyBuilder: (text) {
          if (utf8.encode(text).length != reference.byteLength) {
            return _unavailable(
              context.l10n.timelineToolArgumentsIncompleteTitle,
              context.l10n.timelineToolArgumentsIncompleteDetail,
            );
          }
          return _buildForItem(context, member, item, argumentsOverride: text);
        },
      );
    }

    final reading = argumentsOverride == null && member.execution == null
        ? item.toolCard
        : readToolCard(
            item,
            arguments: argumentsOverride,
            execution: member.execution,
          );

    if (reading is UnavailableToolCard &&
        item.eventContent is! ReferencedEventContent &&
        _hasToolEnvelope(member.payloadJson)) {
      final invocation = item.data['invocation'];
      final name =
          invocation is Map<String, Object?> && invocation['name'] is String
          ? invocation['name'] as String
          : (member.toolName.isNotEmpty
                ? member.toolName
                : context.l10n.timelineToolCallFallback);
      final label = switch (reading.kind) {
        ToolCardUnavailableKind.malformed =>
          context.l10n.timelineToolMalformedLabel(name),
        ToolCardUnavailableKind.deferred =>
          context.l10n.timelineToolDeferredLabel(name),
      };
      final detail = switch (reading.kind) {
        ToolCardUnavailableKind.deferred =>
          context.l10n.timelineToolDeferredReason,
        ToolCardUnavailableKind.malformed =>
          reading.detail != null
              ? context.l10n.timelineToolParseFailed(reading.detail!)
              : reading.reason,
      };
      return context.detailsOnly ? Text(detail) : _unavailable(label, detail);
    }

    final tool = workGroupToolPresentationFromMember(
      member,
      presentation: item,
      argumentsOverride: argumentsOverride,
      isLive: context.isLive,
    );
    final adapter = timelineToolItemRegistry.resolveForPresentation(tool);
    final outputReference = item.body('tool.result')?.feedReference;
    final feedContents = item.bodies.where(
      (body) =>
          body.feedReference != null &&
          !body.hasInline &&
          switch (body.key) {
            'tool.arguments' =>
              tool.argumentsReference != null ||
                  adapter.bodyPolicy.readsArgumentsWindow,
            'tool.result' => adapter.readsOutput(
              tool.statusString,
              output: tool.output,
              toolData: tool.toolData,
            ),
            'tool.output-artifacts' => adapter.readsToolData,
            _ => false,
          },
    );

    final hasLiveTail =
        context.isLive &&
        isTimelineToolActive(tool.statusString) &&
        feedContents.every((body) => body.key != 'tool.result') &&
        (member.resultPreview?.trim().isNotEmpty ?? false) &&
        // Canonical running payloads already carry this same tail as inline
        // tool.result. Lightweight members leave output empty and need the
        // additional tail below; neither path should render it twice.
        !(tool.output == member.resultPreview &&
            adapter.readsOutput(
              tool.statusString,
              output: tool.output,
              toolData: tool.toolData,
            ));
    final hasAttachments =
        item.attachments.isNotEmpty && context.attachmentBuilder != null;

    WidgetBuilder? additionalBuilder;
    if (hasLiveTail ||
        hasAttachments ||
        context.additionalContentBuilder != null) {
      additionalBuilder = (_) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (context.additionalContentBuilder case final builder?)
            Builder(builder: builder),
          if (hasLiveTail)
            StudioCodeBlock(
              text: member.resultPreview!,
              horizontalScroll: false,
            ),
          if (hasAttachments) context.attachmentBuilder!(item),
        ],
      );
    }

    return TimelineToolItemView(
      item: tool,
      workGroupMember: true,
      detailsOnly: context.detailsOnly,
      now: context.now,
      initiallyExpanded: context.initiallyExpanded,
      onExpansionChanged: context.onExpansionChanged,
      markdownBuilder: context.bodyBuilder,
      additionalContentBuilder: additionalBuilder,
      declaredContentIdentity: feedContents.isEmpty
          ? null
          : (
              tool.argumentsReference,
              outputReference,
              item.body('tool.output-artifacts')?.feedReference,
              true,
            ),
      declaredContentBuilder: feedContents.isEmpty
          ? null
          : (onOutputRead, onToolDataRead, acceptance) => [
              for (final body in feedContents)
                TimelineToolOutputWindow(
                  key: ValueKey('${item.id}:${body.key}'),
                  item: tool,
                  bodyKey: body.key,
                  child: TimelineBodyReadIntent(
                    scrollable: true,
                    onRead: switch (body.key) {
                      'tool.result' => onOutputRead,
                      'tool.output-artifacts' => (window) => onToolDataRead(
                        body.key,
                        body.byteLength,
                        window,
                      ),
                      _ => null,
                    },
                    bodyBuilder: body.key == 'tool.output-artifacts'
                        ? (_) => const SizedBox.shrink()
                        : (text) => timelineToolWindowBody(
                            context.buildContext,
                            tool,
                            text,
                            input: body.key == 'tool.arguments',
                            markdownBuilder: context.bodyBuilder,
                            acceptance: acceptance,
                          ),
                    child: _buildWindowBody(context, item, body),
                  ),
                ),
            ],
    );
  }

  Widget _buildWindowBody(
    WorkGroupMemberContext context,
    ChatItemPresentation item,
    ChatBodyPresentation body,
  ) {
    final id = '${item.id}:${body.key}';
    Widget render(String text) =>
        context.bodyBuilder?.call(id, text) ??
        StudioPlainText(id: id, text: text);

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

    return TimelineFeedBodyConnector(
      itemId: item.id,
      reference: body.feedReference!,
      label: '${body.key} · ${body.byteLength} 字节',
      disclosed: true,
      showCopy: true,
      bodyBuilder: render,
      witness: witness,
    );
  }

  Widget _unavailable(String title, String? detail) =>
      TimelineActivityTileTheme(
        child: TimelineActivityDisclosure(
          enabled: detail != null && detail.trim().isNotEmpty,
          titleBuilder: (_, expanded) => TimelineActivityRow(
            icon: Icons.info_outline,
            label: title,
            expanded: expanded,
            expandable: detail != null && detail.trim().isNotEmpty,
          ),
          children: [
            if (detail != null && detail.trim().isNotEmpty) Text(detail),
          ],
        ),
      );
}

TimelineToolPresentation _enrichToolPresentation(
  TimelineToolPresentation base,
  WorkGroupToolCall member, {
  bool isLive = false,
}) {
  final normalizedStatus = normalizeWorkGroupToolStatus(member.status);
  final statusString = isLive && isTimelineToolActive(normalizedStatus)
      ? normalizedStatus
      : base.statusString;
  final createdAt = base.createdAt ?? _millisToDateTime(member.startedAtMs);
  final completedAt = isLive && isTimelineToolActive(statusString)
      ? null
      : base.completedAt ?? _millisToDateTime(member.finishedAtMs);
  final execution = member.execution ?? base.execution;
  if (statusString == base.statusString &&
      createdAt == base.createdAt &&
      completedAt == base.completedAt &&
      execution == base.execution) {
    return base;
  }
  return TimelineToolPresentation(
    id: base.id,
    toolCallId: base.toolCallId,
    name: base.name,
    presentationContract: base.presentationContract,
    statusString: statusString,
    arguments: base.arguments,
    output: base.output,
    createdAt: createdAt,
    completedAt: completedAt,
    error: base.error,
    taskId: base.taskId,
    workingDirectory: base.workingDirectory,
    execution: execution,
    argumentsReference: base.argumentsReference,
    exitCode: base.exitCode,
    timedOut: base.timedOut,
    attachments: base.attachments,
    outputArtifacts: base.outputArtifacts,
    toolData: base.toolData,
    outputArtifactIdentity: base.outputArtifactIdentity,
    wait: base.wait,
    executionPresent: base.executionPresent,
    frozenObservation: base.frozenObservation,
    forwardedCallIds: base.forwardedCallIds,
  );
}

String normalizeWorkGroupToolStatus(String status) => switch (status) {
  'completed' => 'succeeded',
  'waitingApproval' => 'awaitingApproval',
  _ => status,
};

bool _hasToolEnvelope(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty || trimmed == '{}') return false;
  try {
    final decoded = jsonDecode(trimmed);
    if (decoded is! Map<String, dynamic>) return false;
    final data = decoded['data'];
    return data is Map<String, dynamic> && data.containsKey('invocation');
  } on FormatException {
    return false;
  }
}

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
