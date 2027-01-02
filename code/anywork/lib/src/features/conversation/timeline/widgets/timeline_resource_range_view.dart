import 'dart:async';
import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import 'timeline_resource_reader.dart';
import '../state/timeline_display_unit.dart';
import '../state/timeline_resource_handoff.dart';
import 'content_layout_witness.dart';
import 'message_actions.dart';
import 'timeline_activity_row.dart';
import 'timeline_expandable_item.dart';

typedef TimelineResourcePage = ({
  int start,
  int end,
  int total,
  bool eof,
  String text,
});

/// A bounded reader for one semantic field. Its key is the item and field,
/// never the resource digest. A live preview is not an archive byte range.
class TimelineResourceRangeView extends StatefulWidget {
  const TimelineResourceRangeView({
    required this.itemId,
    required this.field,
    required this.label,
    this.handoffId,
    this.resource,
    this.text,
    this.reader,
    this.disclosed = false,
    this.showCopy = true,
    this.messageActions = false,
    this.readAloud = false,
    this.completedAt,
    this.summary = false,
    this.maxBodyHeight,
    this.bodyBuilder,
    this.pageBodyBuilder,
    this.frameBody,
    this.witness,
    this.isDisplayActive,
    super.key,
  });

  final String itemId;
  final String field;
  final String label;
  final TimelineHandoffId? handoffId;
  final ResourceContentRef? resource;
  final String? text;
  final TimelineResourceReader? reader;
  final bool disclosed;
  final bool showCopy;
  final bool messageActions;
  final bool readAloud;
  final DateTime? completedAt;
  final bool summary;
  final double? maxBodyHeight;
  final Widget Function(String)? bodyBuilder;
  final Widget Function(TimelineResourcePage)? pageBodyBuilder;
  final Widget Function(Widget)? frameBody;
  final Widget Function(String, Widget)? witness;
  final bool Function()? isDisplayActive;

  @override
  State<TimelineResourceRangeView> createState() =>
      _TimelineResourceRangeState();
}

class _TimelineResourceRangeState extends State<TimelineResourceRangeView> {
  TimelineResourceReader? _reader;
  TimelineResourceHandoff? _handoff;
  TimelineExpansionIntent? _group;
  Object? _groupGeneration;
  ScrollPosition? _scroll;
  final _bodyScroll = ScrollController(keepScrollOffset: false);
  TimelineResourcePage? _page;
  String? _retainedPreview;
  Object? _error;
  int _request = 0;
  int _requestedOffset = 0;
  int _resumeOffset = 0;
  double? _restoreScroll;
  bool _loading = false;
  bool _expanded = false;
  bool _scheduled = false;
  bool _scrollRestoreScheduled = false;
  bool _initialized = false;

  TimelineHandoffId get _handoffId =>
      widget.handoffId ?? timelineHandoffId(widget.itemId);

  bool get _active =>
      mounted &&
      (widget.isDisplayActive?.call() ?? true) &&
      (_reader?.isActive() ?? false) &&
      (_group == null ||
          (_group!.bodyActive &&
              identical(_group!.bodyGeneration, _groupGeneration)));

  bool get _open => widget.disclosed || _expanded;

  @override
  void initState() {
    super.initState();
    _bodyScroll.addListener(_remember);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    var changed = _bindReader();
    final group = TimelineGroupBodyIntent.of(context);
    if (!identical(_group, group)) {
      _group?.removeListener(_groupChanged);
      _group = group;
      _groupGeneration = group?.bodyGeneration;
      group?.addListener(_groupChanged);
      changed = true;
    }
    if (changed || !_initialized) {
      _retire();
      _restore(disclosure: !_initialized);
      _initialized = true;
    }
    final scroll = Scrollable.maybeOf(context)?.position;
    if (_scroll != scroll) {
      _scroll?.removeListener(_schedule);
      _scroll = scroll;
      scroll?.addListener(_schedule);
    }
  }

  bool _bindReader() {
    final reader = widget.reader ?? TimelineResourceScope.of(context);
    final handoff = TimelineResourceScope.handoffOf(context);
    final changed =
        !sameTimelineResourceReader(reader, _reader) ||
        !identical(handoff, _handoff);
    _reader = reader;
    _handoff = handoff;
    return changed;
  }

  @override
  void didUpdateWidget(TimelineResourceRangeView oldWidget) {
    super.didUpdateWidget(oldWidget);
    final readerChanged = _bindReader();
    final identityChanged =
        oldWidget.field != widget.field ||
        (oldWidget.handoffId ?? timelineHandoffId(oldWidget.itemId)) !=
            _handoffId;
    if (readerChanged ||
        identityChanged ||
        oldWidget.resource != widget.resource) {
      _retire();
      _restore(disclosure: identityChanged);
      // Keep the live text visible until the first archived page is ready.
      // It is never appended to that page or used to seed the byte cursor.
      if (!identityChanged &&
          oldWidget.resource == null &&
          widget.resource != null) {
        _retainedPreview = oldWidget.text;
      }
    }
  }

  void _groupChanged() {
    if (identical(_groupGeneration, _group?.bodyGeneration) &&
        _group?.bodyActive == true) {
      return;
    }
    _groupGeneration = _group?.bodyGeneration;
    _retire();
    _restore();
    SchedulerBinding.instance.addPostFrameCallback((_) {
      if (mounted) setState(() {});
    });
    SchedulerBinding.instance.ensureVisualUpdate();
  }

  void _retire() {
    _request++;
    _requestedOffset = 0;
    _resumeOffset = 0;
    _restoreScroll = null;
    _page = null;
    _retainedPreview = null;
    _error = null;
    _loading = false;
  }

  void _restore({bool disclosure = false}) {
    final saved = _handoff?.read(_handoffId, widget.field);
    if (disclosure) _expanded = saved?.expanded ?? false;
    final resource = widget.resource;
    if (resource != null &&
        saved != null &&
        saved.resourceId == resource.resourceId &&
        saved.offset < resource.bytes) {
      _resumeOffset = saved.offset;
    }
    _restoreScroll = saved?.scrollOffset;
  }

  void _remember() {
    if (!_active) return;
    _handoff?.write(_handoffId, widget.field, (
      expanded: _expanded,
      resourceId: widget.resource?.resourceId,
      offset: _page?.start ?? _resumeOffset,
      scrollOffset:
          _restoreScroll ?? (_bodyScroll.hasClients ? _bodyScroll.offset : 0),
    ));
  }

  void _scheduleScrollRestore() {
    if (_scrollRestoreScheduled ||
        _restoreScroll == null ||
        !_open ||
        !_active ||
        (widget.resource != null && _page == null)) {
      return;
    }
    if (widget.maxBodyHeight == null) {
      _restoreScroll = null;
      return;
    }
    _scrollRestoreScheduled = true;
    final request = _request;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      _scrollRestoreScheduled = false;
      if (!_open || !_active || request != _request) return;
      final offset = _restoreScroll;
      if (offset == null || !_bodyScroll.hasClients) return;
      final position = _bodyScroll.position;
      if (!position.hasContentDimensions) return;
      _restoreScroll = null;
      _bodyScroll.jumpTo(
        offset.clamp(position.minScrollExtent, position.maxScrollExtent),
      );
      _remember();
    });
  }

  @override
  void dispose() {
    _group?.removeListener(_groupChanged);
    _scroll?.removeListener(_schedule);
    _bodyScroll.dispose();
    super.dispose();
  }

  void _schedule() {
    _scheduleScrollRestore();
    if (_scheduled ||
        !_open ||
        widget.resource == null ||
        _page != null ||
        _loading ||
        _error != null ||
        !_active) {
      return;
    }
    _scheduled = true;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      _scheduled = false;
      if (!_open || !_active || _page != null || _error != null) return;
      final render = context.findRenderObject();
      if (render is RenderBox &&
          render.hasSize &&
          timelinePaintRectVisible(render, Offset.zero & render.size)) {
        unawaited(_read(_resumeOffset, restoring: true));
      }
    });
  }

  Future<void> _read(int offset, {bool restoring = false}) async {
    final reader = _reader;
    final resource = widget.resource;
    if (!_active || !_open || _loading || reader == null || resource == null) {
      return;
    }
    final request = ++_request;
    setState(() {
      _loading = true;
      _error = null;
      _requestedOffset = offset;
    });
    try {
      final window = await reader.readResourceWindow(
        resource.resourceId,
        offset: offset,
        maxBytes: widget.summary ? 512 : timelineResourcePageBytes,
      );
      if (!_active || request != _request) return;
      final interval = timelineResourceInterval(resource, offset, window);
      // Only explicit advances reset scroll. A remount re-reads the saved page.
      if (!restoring) _restoreScroll = 0;
      final text =
          window.text ?? utf8.decode(interval.bytes, allowMalformed: true);
      setState(() {
        _page = (
          start: window.offset,
          end: interval.end,
          total: window.totalBytes,
          eof: window.eof,
          text: text,
        );
        _retainedPreview = null;
        _loading = false;
      });
      _remember();
    } catch (error) {
      if (!_active || request != _request) return;
      setState(() {
        _error = error;
        _loading = false;
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final resource = widget.resource;
    final page = _page;
    final text = resource == null
        ? widget.text
        : page?.text ?? _retainedPreview ?? widget.text;
    final rendered =
        (page == null ? null : widget.pageBodyBuilder?.call(page)) ??
        widget.bodyBuilder?.call(text ?? '') ??
        SelectableText(text ?? '');
    final witnessed = widget.witness?.call(text ?? '', rendered) ?? rendered;
    Widget content = KeyedSubtree(
      key: StudioDriverKeys.timelineContentWindow(widget.itemId, widget.field),
      child: witnessed,
    );
    if (widget.maxBodyHeight case final height?) {
      content = ConstrainedBox(
        constraints: BoxConstraints(maxHeight: height),
        child: Scrollbar(
          controller: _bodyScroll,
          child: SingleChildScrollView(
            primary: false,
            controller: _bodyScroll,
            child: content,
          ),
        ),
      );
    }
    final hasNext = page != null && !page.eof && !widget.summary;
    final canCopy =
        widget.showCopy &&
        !widget.summary &&
        text != null &&
        text.isNotEmpty &&
        (resource == null || page != null);
    final inlineCopy = canCopy && !widget.messageActions;
    Widget openBody = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (page != null &&
            !widget.summary &&
            (!page.eof || page.start > 0 || !widget.disclosed))
          Text(
            '字节 ${page.start}–${page.end} / ${page.total}',
            style: context.text.labelSmall,
          ),
        widget.frameBody?.call(content) ?? content,
        if (resource != null && !widget.summary)
          if (_error case final error?)
            TextButton(
              onPressed: _active
                  ? () => unawaited(
                      _read(_requestedOffset, restoring: _page == null),
                    )
                  : null,
              child: Text('${context.l10n.timelineItemBodyRetry} · $error'),
            )
          else if (_loading || (page == null && _active))
            const LinearProgressIndicator(minHeight: 1)
          else if (!_active && page == null)
            Text(context.l10n.timelineToolDeferredReason),
        if (hasNext || inlineCopy)
          Wrap(
            alignment: widget.frameBody == null
                ? WrapAlignment.start
                : WrapAlignment.end,
            children: [
              if (hasNext)
                TextButton(
                  key: StudioDriverKeys.timelineContentNextWindow(
                    widget.itemId,
                    widget.field,
                  ),
                  onPressed: _active && !_loading
                      ? () => unawaited(_read(page.end))
                      : null,
                  child: const Text('下一段'),
                ),
              if (inlineCopy)
                IconButton(
                  key: StudioDriverKeys.timelineContentCopyWindow(
                    widget.itemId,
                    widget.field,
                  ),
                  tooltip: MaterialLocalizations.of(context).copyButtonLabel,
                  onPressed:
                      (widget.isDisplayActive?.call() ?? true) &&
                          (resource == null || _active)
                      ? () => unawaited(
                          Clipboard.setData(ClipboardData(text: text)),
                        )
                      : null,
                  icon: const Icon(Icons.copy_rounded, size: 14),
                ),
            ],
          ),
      ],
    );
    if (canCopy &&
        widget.messageActions &&
        (widget.isDisplayActive?.call() ?? true) &&
        (resource == null || _active)) {
      openBody = MessageActions(
        buttonKey: StudioDriverKeys.timelineContentCopyWindow(
          widget.itemId,
          widget.field,
        ),
        text: text,
        readAloudText: widget.readAloud ? text : null,
        readAloudId: (_handoffId, widget.field),
        completedAt: widget.completedAt,
        trailing: widget.frameBody != null,
        child: openBody,
      );
    }
    final child = widget.disclosed
        ? openBody
        : TimelineExpandableItem(
            key: ValueKey((_handoffId, widget.field)),
            initiallyExpanded: _expanded,
            onExpansionChanged: (expanded) {
              setState(() => _expanded = expanded);
              _remember();
            },
            titleBuilder: (_, expanded) => TimelineActivityRow(
              icon: Icons.description_outlined,
              label: widget.label,
              expanded: expanded,
              expandable: true,
            ),
            children: [openBody],
          );
    return TimelinePaintObserver(onComposition: _schedule, child: child);
  }
}
