import 'package:anywork_client/models.dart';
import 'package:flutter/scheduler.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../connectors/timeline_feed_body_connector.dart';
import '../state/tool_presentation.dart';
import '../tools/tool_item_view.dart';
import '../widgets/content_layout_witness.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_content_range_view.dart';
import '../widgets/timeline_expandable_item.dart';
import '../widgets/timeline_reasoning_view.dart';
import 'items/tool_member_item.dart';
import '../state/chat_item_presentation.dart';
import 'work_group_member_adapter.dart';
import 'work_group_member_registry.dart';

/// 实时工作组与历史工作组唯一的统一成员条目视图。
class WorkGroupMemberView extends StatelessWidget {
  const WorkGroupMemberView({
    required this.member,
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
    final activeRegistry = registry ?? workGroupMemberRegistry;
    final match = WorkGroupMemberMatchContext.fromMember(
      member,
      isLive: isLive,
    );
    final adapter = activeRegistry.resolve(match);
    // Standalone file receipts can be deferred. Without a feed body reader,
    // the live footer keeps the ordinary tool row for these members.
    final attachments =
        isLive && match.presentsFiles && TimelineFeedContent.of(context) == null
        ? null
        : attachmentBuilder;
    return adapter.build(
      WorkGroupMemberContext(
        buildContext: context,
        member: member,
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
                      initiallyExpanded: true,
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
}

/// Owns only the detail currently disclosed by this historical row.
class HistoricalWorkMemberView extends StatefulWidget {
  const HistoricalWorkMemberView({
    required this.head,
    required this.read,
    required this.isDisplayActive,
    this.forwardedCalls = const [],
    this.initiallyExpanded = false,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.monotonicMicros,
    this.onContentLayout,
    super.key,
  });

  final WorkMemberHead head;
  final Future<WorkGroupMember> Function(WorkMemberHead, bool Function()) read;
  final bool Function() isDisplayActive;
  final List<WorkMemberHead> forwardedCalls;
  final bool initiallyExpanded;
  final Widget Function(String, String)? bodyBuilder;
  final Widget Function(ChatItemPresentation)? attachmentBuilder;
  final int Function()? monotonicMicros;
  final void Function(String, int)? onContentLayout;

  @override
  State<HistoricalWorkMemberView> createState() => _HistoricalWorkMemberState();
}

class _HistoricalWorkMemberState extends State<HistoricalWorkMemberView> {
  Future<AsyncSnapshot<WorkGroupMember>>? _detail;
  ScrollPosition? _scroll;
  int _request = 0;
  late bool _expanded = widget.initiallyExpanded;
  bool _visible = false;
  bool _scheduled = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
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
        final member = await widget.read(widget.head, isCurrent);
        return AsyncSnapshot.withData(ConnectionState.done, member);
      } catch (error, stack) {
        return AsyncSnapshot<WorkGroupMember>.withError(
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
              final member = detail.data!;
              return TimelineBodyReadIntent(
                child: WorkGroupMemberView(
                  member: member,
                  detailsOnly: true,
                  bodyBuilder: widget.bodyBuilder,
                  attachmentBuilder: widget.attachmentBuilder,
                  isDisplayActive: widget.isDisplayActive,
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
                                isDisplayActive: widget.isDisplayActive,
                                initiallyExpanded: true,
                                bodyBuilder: widget.bodyBuilder,
                                attachmentBuilder: widget.attachmentBuilder,
                                monotonicMicros: widget.monotonicMicros,
                                onContentLayout: widget.onContentLayout,
                              ),
                          ],
                        ),
                ),
              );
            },
          );
    switch (head.kind) {
      case ToolMemberHead(presentsFiles: true)
          when widget.attachmentBuilder != null:
        return _detail == null ? const SizedBox(height: 28) : body;
      case ToolMemberHead(
        :final callId,
        :final toolName,
        :final status,
        :final presentationContract,
        :final exitCode,
      ):
        return TimelineToolItemView(
          item: TimelineToolPresentation(
            id: head.id,
            toolCallId: callId,
            name: toolName,
            presentationContract: presentationContract ?? '',
            statusString: normalizeWorkGroupToolStatus(status),
            arguments: '',
            output: '',
            createdAt: _time(head.startedAtMs),
            completedAt: _time(head.finishedAtMs),
            exitCode: exitCode,
          ),
          workGroupMember: true,
          staticObservation: true,
          initiallyExpanded: widget.initiallyExpanded,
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
          preview.isEmpty ? name : preview,
          body,
          issue: status == 'failed' || status == 'denied',
        );
      case FileChangeMemberHead(:final preview):
        return _row(
          Icons.description_outlined,
          preview == 'File change' ? l10n.workGroupFileChangeTitle : preview,
          body,
        );
      case SkillMemberHead(:final name):
        return _row(
          Icons.auto_awesome_outlined,
          l10n.workGroupSkillActivated(name),
          body,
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

  Widget _row(IconData icon, String label, Widget body, {bool issue = false}) =>
      TimelineExpandableItem(
        titleBuilder: (_, expanded) => TimelineActivityRow(
          icon: icon,
          label: label,
          isIssue: issue,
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
