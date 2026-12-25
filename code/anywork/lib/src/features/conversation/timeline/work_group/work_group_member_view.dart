import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter/scheduler.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/resource_labels.dart';
import '../widgets/timeline_resource_reader.dart';
import '../state/tool_presentation.dart';
import '../state/timeline_feed_projection.dart';
import '../state/timeline_resource_handoff.dart';
import '../tools/items/media/view_image_tool_item.dart';
import '../tools/tool_item_view.dart';
import '../tools/support/tool_detail_values.dart';
import '../widgets/content_layout_witness.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_resource_range_view.dart';
import '../widgets/timeline_expandable_item.dart';
import 'work_member_stage_pager.dart';
import '../state/chat_payload_reading.dart';
import '../widgets/timeline_reasoning_view.dart';
import 'items/tool_member_item.dart';
import '../state/chat_item_presentation.dart';
import 'work_group_member_adapter.dart';
import 'work_group_member_registry.dart';
import 'work_group_presentation.dart';

/// 实时工作组与历史工作组唯一的统一成员条目视图。
class WorkGroupMemberView extends StatelessWidget {
  const WorkGroupMemberView({
    required this.member,
    this.startData,
    this.latestData,
    this.forwardedCalls = const [],
    this.additionalContentBuilder,
    this.isLive = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.isDisplayActive,
    this.monotonicMicros,
    this.onContentLayout,
    this.detailsOnly = false,
    this.initiallyExpanded = false,
    this.onExpansionChanged,
    this.registry,
    super.key,
  });

  final WorkGroupMember member;
  final Map<String, Object?>? startData;
  final Map<String, Object?>? latestData;
  final List<WorkGroupToolCall> forwardedCalls;
  final WidgetBuilder? additionalContentBuilder;
  final bool isLive;
  final DateTime Function()? now;
  final Widget Function(String id, String text)? bodyBuilder;
  final Widget Function(ChatItemPresentation item)? attachmentBuilder;
  final bool Function()? isDisplayActive;
  final int Function()? monotonicMicros;
  final void Function(String itemId, int layoutCompletedMicros)?
  onContentLayout;
  final bool detailsOnly;
  final bool initiallyExpanded;
  final ValueChanged<bool>? onExpansionChanged;
  final WorkGroupMemberRegistry? registry;

  @override
  Widget build(BuildContext context) {
    Widget render(
      BuildContext context,
      Map<String, Object?>? latest,
      Map<String, Object?>? start,
    ) {
      final tool = switch (member) {
        WorkGroupToolCall member => WorkGroupMemberContext.resolveTool(
          member,
          latest,
          start,
        ),
        _ => null,
      };
      final match = WorkGroupMemberMatchContext.fromMember(
        member,
        isLive: isLive,
        toolPresentation: tool,
      );
      final adapter = (registry ?? workGroupMemberRegistry).resolve(match);
      final attachments =
          isLive &&
              match.presentsFiles &&
              TimelineResourceScope.of(context) == null
          ? null
          : attachmentBuilder;
      return adapter.build(
        WorkGroupMemberContext(
          buildContext: context,
          member: member,
          startData: start,
          latestData: latest,
          toolPresentation: tool,
          isLive: isLive,
          now: now,
          bodyBuilder: bodyBuilder,
          attachmentBuilder: attachments,
          isDisplayActive: isDisplayActive,
          monotonicMicros: monotonicMicros,
          onContentLayout: onContentLayout,
          detailsOnly: detailsOnly,
          initiallyExpanded: initiallyExpanded,
          onExpansionChanged: onExpansionChanged,
          additionalContentBuilder: forwardedCalls.isEmpty
              ? additionalContentBuilder
              : (_) => Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    for (final parent in forwardedCalls)
                      WorkGroupMemberView(
                        key: ValueKey(parent.id),
                        member: parent,
                        detailsOnly: true,
                        isLive: isLive,
                        now: now,
                        bodyBuilder: bodyBuilder,
                        attachmentBuilder: attachmentBuilder,
                        isDisplayActive: isDisplayActive,
                        monotonicMicros: monotonicMicros,
                        onContentLayout: onContentLayout,
                      ),
                  ],
                ),
        ),
      );
    }

    return render(context, latestData, startData);
  }
}

/// Owns only the detail currently disclosed by this historical row.
class HistoricalWorkMemberView extends StatefulWidget {
  const HistoricalWorkMemberView({
    required this.head,
    required this.read,
    required this.isDisplayActive,
    this.forwardedCalls = const [],
    this.initiallyExpanded = false,
    this.inlineForwarded = false,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.monotonicMicros,
    this.onContentLayout,
    super.key,
  });

  final WorkMemberHead head;
  final Future<WorkMemberDetail> Function(
    WorkMemberHead,
    bool Function(),
    String?,
  )
  read;
  final bool Function() isDisplayActive;
  final List<WorkMemberHead> forwardedCalls;
  final bool initiallyExpanded;
  final bool inlineForwarded;
  final Widget Function(String, String)? bodyBuilder;
  final Widget Function(ChatItemPresentation)? attachmentBuilder;
  final int Function()? monotonicMicros;
  final void Function(String, int)? onContentLayout;

  @override
  State<HistoricalWorkMemberView> createState() => _HistoricalWorkMemberState();
}

class _HistoricalWorkMemberState extends State<HistoricalWorkMemberView> {
  Future<AsyncSnapshot<WorkMemberDetail>>? _detail;
  ScrollPosition? _scroll;
  int _request = 0;
  late bool _expanded;
  bool _hasInitialExpansion = false;
  bool _visible = false;
  bool _scheduled = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_hasInitialExpansion) {
      _hasInitialExpansion = true;
      final head = widget.head;
      final handoff = TimelineResourceScope.handoffOf(context);
      _expanded =
          widget.inlineForwarded ||
          switch (head.kind) {
            ToolMemberHead(:final callId) =>
              handoff?.toolExpanded(timelineHandoffId(head.id, callId)) ??
                  widget.initiallyExpanded,
            _ => widget.initiallyExpanded,
          };
    }
    final scroll = Scrollable.maybeOf(context)?.position;
    if (scroll != _scroll) {
      _scroll?.removeListener(_scheduleVisibility);
      _scroll = scroll;
      _scroll?.addListener(_scheduleVisibility);
    }
  }

  @override
  void didUpdateWidget(HistoricalWorkMemberView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.head.reference != oldWidget.head.reference) {
      _visible = false;
      _retireDetail();
    }
  }

  @override
  void dispose() {
    _scroll?.removeListener(_scheduleVisibility);
    super.dispose();
  }

  void _scheduleVisibility() {
    if (_scheduled || !_expanded) return;
    _scheduled = true;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      _scheduled = false;
      if (!mounted || !_expanded) return;
      final render = context.findRenderObject();
      final visible =
          widget.isDisplayActive() &&
          render is RenderBox &&
          render.hasSize &&
          timelinePaintRectVisible(render, Offset.zero & render.size);
      if (visible == _visible) return;
      setState(() {
        _visible = visible;
        if (visible) {
          _load();
        } else {
          _retireDetail();
        }
      });
    });
  }

  void _retireDetail() {
    _request++;
    _detail = null;
  }

  void _load() {
    final request = ++_request;
    final reference = widget.head.reference;
    bool isCurrent() =>
        mounted &&
        _request == request &&
        widget.head.reference == reference &&
        widget.isDisplayActive();
    _detail = () async {
      try {
        final member = await widget.read(widget.head, isCurrent, null);
        return AsyncSnapshot.withData(ConnectionState.done, member);
      } catch (error, stack) {
        return AsyncSnapshot<WorkMemberDetail>.withError(
          ConnectionState.done,
          error,
          stack,
        );
      }
    }();
  }

  void _expansionChanged(bool expanded) => setState(() {
    _expanded = expanded;
    _visible = false;
    if (expanded) {
      _scheduleVisibility();
    } else {
      _retireDetail();
    }
  });

  @override
  Widget build(BuildContext context) {
    _scheduleVisibility();
    return TimelinePaintObserver(
      onComposition: _scheduleVisibility,
      child: _buildMember(context),
    );
  }

  Widget _buildMember(BuildContext context) {
    final head = widget.head;
    final l10n = context.l10n;
    final body = _detail == null
        ? const SizedBox.shrink()
        : FutureBuilder(
            future: _detail,
            builder: (context, snapshot) {
              if (!widget.isDisplayActive()) return const SizedBox.shrink();
              if (snapshot.connectionState != ConnectionState.done) {
                return const LinearProgressIndicator(minHeight: 1);
              }
              final detail = snapshot.data!;
              if (detail.hasError) {
                return TextButton(
                  onPressed: () => setState(_load),
                  child: Text(
                    '${l10n.timelineItemBodyRetry} · ${detail.error}',
                  ),
                );
              }
              final page = detail.data!;
              final member = page.member!;
              final request = _request;
              final reference = head.reference;
              bool isCurrent() =>
                  mounted &&
                  _request == request &&
                  widget.head.reference == reference &&
                  widget.isDisplayActive();
              final start = _stagePayload(page.start);
              final latest = _stagePayload(page.latest);
              final memberPayload = timelineFeedMember(member).payload;
              final currentLeaves = {
                ...chatResourceLeaves(memberPayload),
                ...chatResourceLeaves(latest),
              };
              final extraLeaves = {
                for (final leaf in chatResourceLeaves(start))
                  if (!currentLeaves.contains(leaf)) leaf,
                if (member is WorkGroupAgent || member is WorkGroupSkill)
                  ...currentLeaves,
              };
              final compactImageResult =
                  member is WorkGroupToolCall &&
                  member.presentationContract == ViewImageToolItem.contractId &&
                  normalizeWorkGroupToolStatus(member.status) == 'succeeded';
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  WorkGroupMemberView(
                    member: member,
                    startData: start,
                    latestData: latest,
                    detailsOnly: true,
                    bodyBuilder: widget.bodyBuilder,
                    attachmentBuilder: widget.attachmentBuilder,
                    isDisplayActive: isCurrent,
                    monotonicMicros: widget.monotonicMicros,
                    onContentLayout: widget.onContentLayout,
                    additionalContentBuilder: widget.forwardedCalls.isEmpty
                        ? null
                        : (_) => Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            children: [
                              for (final parent in widget.forwardedCalls)
                                HistoricalWorkMemberView(
                                  key: ValueKey(parent.id),
                                  head: parent,
                                  read: widget.read,
                                  isDisplayActive: isCurrent,
                                  inlineForwarded: true,
                                  bodyBuilder: widget.bodyBuilder,
                                  attachmentBuilder: widget.attachmentBuilder,
                                  monotonicMicros: widget.monotonicMicros,
                                  onContentLayout: widget.onContentLayout,
                                ),
                            ],
                          ),
                  ),
                  for (final leaf in extraLeaves)
                    TimelineResourceRangeView(
                      key: ValueKey((leaf.path, leaf.resource.resourceId)),
                      itemId: head.id,
                      field: 'stage:${leaf.path}',
                      label: leaf.path,
                      resource: leaf.resource,
                      isDisplayActive: isCurrent,
                    ),
                  if (page.next case final stagesStart?
                      when !compactImageResult)
                    WorkMemberStagePager<WorkMemberDetail>(
                      key: ValueKey(stagesStart),
                      label: l10n.timelineMemberEarlierStages,
                      read: (cursor) =>
                          widget.read(head, isCurrent, cursor ?? stagesStart),
                      next: (page) => page.next,
                      entries: (page) => [
                        for (final stage in page.stages)
                          _buildStage(context, head.id, stage),
                      ],
                    ),
                ],
              );
            },
          );
    if (widget.inlineForwarded) {
      // Keep a stable paint target throughout the request. With no title
      // row, replacing the placeholder with a 1px loading indicator can
      // retire the request while the disclosure is still settling.
      return ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 28),
        child: SizedBox(width: double.infinity, child: body),
      );
    }
    switch (head.kind) {
      case final ToolMemberHead tool
          when historicalToolPresentsFiles(tool) &&
              widget.attachmentBuilder != null:
        return _detail == null ? const SizedBox(height: 28) : body;
      case ToolMemberHead(
            :final callId,
            :final toolName,
            :final status,
            :final presentationContract,
            :final preview,
          ) &&
          final ToolMemberHead tool:
        final facts = preview is Map
            ? Map<String, Object?>.from(preview)
            : <String, Object?>{};
        final arguments = facts['arguments'];
        return TimelineToolItemView(
          item: TimelineToolPresentation(
            id: head.id,
            toolCallId: callId,
            name: toolName,
            presentationContract: presentationContract ?? '',
            statusString: normalizeWorkGroupToolStatus(status),
            arguments: arguments is String
                ? arguments
                : jsonEncode(arguments is Map ? arguments : facts),
            output: '',
            payload: facts,
            error: facts['error'] is String ? facts['error'] as String : null,
            execution: facts['domain'] == 'host'
                ? const ToolExecutionMetadata(domain: 'host')
                : null,
            createdAt: _time(head.startedAtMs),
            completedAt: _time(head.finishedAtMs),
            exitCode: historicalToolExitCode(tool),
          ),
          workGroupMember: true,
          staticObservation: true,
          initiallyExpanded: _expanded,
          onExpansionChanged: _expansionChanged,
          deferredBody: body,
        );
      case ReasoningMemberHead(
        :final outcome,
        :final preview,
        :final hasDetail,
      ):
        return TimelineReasoningView(
          summary: preview,
          outcome: outcome,
          body: hasDetail ? body : null,
          startedAtMs: head.startedAtMs,
          finishedAtMs: head.finishedAtMs,
          initiallyExpanded: widget.initiallyExpanded,
          onExpansionChanged: _expansionChanged,
        );
      case AgentMemberHead(:final name, :final status, :final preview):
        return _row(
          Icons.smart_toy_outlined,
          preview.isEmpty
              ? (name.startsWith('thread-') ? l10n.liveWorkKindAgent : name)
              : preview,
          body,
          issue: status == 'failed' || status == 'denied',
          state: switch (status) {
            'failed' => l10n.toolStatusFailed,
            'denied' => l10n.toolStatusDenied,
            'cancelled' => l10n.toolStatusCancelled,
            'interrupted' => l10n.timelineToolStateInterrupted,
            _ => null,
          },
        );
      case FileChangeMemberHead(:final preview):
        return _row(
          Icons.description_outlined,
          preview == 'File change'
              ? l10n.workGroupFileChangeTitle
              : toolPathBasename(preview) ?? preview,
          body,
        );
      case SkillMemberHead(:final name, :final source):
        return _row(
          Icons.auto_awesome_outlined,
          name,
          body,
          badge: ResourceLabel.fromSkill(source),
        );
      case FallbackMemberHead(:final eventKind, :final reason):
        return TimelineActivityRow(
          icon: Icons.warning_amber_rounded,
          label: eventKind,
          meta: reason,
          isIssue: true,
          expandable: false,
        );
    }
  }

  Widget _row(
    IconData icon,
    String label,
    Widget body, {
    bool issue = false,
    String? state,
    ResourceLabel? badge,
  }) => TimelineExpandableItem(
    titleBuilder: (_, expanded) => TimelineActivityRow(
      icon: icon,
      label: label,
      isIssue: issue,
      essentialMeta: state,
      trailing: badge?.badge(context),
      trailingMinWidth: 148,
      trailingSemantics: badge?.text(context),
      expanded: expanded,
      expandable: true,
    ),
    initiallyExpanded: widget.initiallyExpanded,
    onExpansionChanged: _expansionChanged,
    children: [body],
  );

  DateTime? _time(int? value) =>
      value == null ? null : DateTime.fromMillisecondsSinceEpoch(value);
}

Map<String, Object?>? _stagePayload(WorkMemberStage? stage) {
  if (stage == null) return null;
  try {
    final value = jsonDecode(stage.payloadJson);
    return value is Map<String, Object?> ? value : null;
  } on FormatException {
    return null;
  }
}

Widget _buildStage(
  BuildContext context,
  String memberId,
  WorkMemberStage stage,
) => Column(
  key: ValueKey(stage.eventId),
  crossAxisAlignment: CrossAxisAlignment.stretch,
  children: [
    Text('${stage.seq} · ${stage.contract}'),
    SelectableText(stage.payloadJson),
    for (final leaf in chatResourceLeaves(_stagePayload(stage)))
      TimelineResourceRangeView(
        key: ValueKey(leaf.path),
        itemId: '$memberId:${stage.eventId}',
        field: leaf.path,
        label: leaf.path,
        resource: leaf.resource,
      ),
  ],
);
