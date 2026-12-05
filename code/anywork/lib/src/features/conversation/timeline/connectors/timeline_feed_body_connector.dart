import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../state/timeline_display_unit.dart';
import '../widgets/content_layout_witness.dart';
import '../widgets/timeline_content_range_view.dart';

const timelineEventDataBudget = 512 * 1024;

typedef TimelineFeedBodyReader = ({
  Object identity,
  int? generation,
  bool Function() isActive,
  Future<BodyWindow> Function(
    BodyRef, {
    required int offset,
    required int maxBytes,
  })
  readBodyWindow,
});

class TimelineFeedContent extends InheritedWidget {
  const TimelineFeedContent({
    required this.identity,
    required this.isActive,
    required this.readBodyWindow,
    required super.child,
    this.generation,
    this.readBoundaryDetail,
    this.readEventContents,
    super.key,
  });

  final Object identity;
  final int? generation;
  final Future<TimelineItem> Function(String)? readBoundaryDetail;
  final Future<TimelineContentPage> Function(
    String, {
    String? cursor,
    List<String> keys,
  })?
  readEventContents;
  final bool Function() isActive;
  final Future<BodyWindow> Function(
    BodyRef, {
    required int offset,
    required int maxBytes,
  })
  readBodyWindow;

  TimelineFeedBodyReader get bodyReader => (
    identity: identity,
    generation: generation,
    isActive: isActive,
    readBodyWindow: readBodyWindow,
  );

  /// Reads one fixed reference for an explicit copy action without advancing
  /// the displayed window. The consumer may become inactive between reads.
  Future<String?> readCompleteText(
    BodyRef reference, {
    required bool Function() isCurrent,
  }) async {
    final bytes = BytesBuilder();
    while (isActive() && isCurrent()) {
      final offset = bytes.length;
      final window = await readBodyWindow(
        reference,
        offset: offset,
        maxBytes: timelineBodyWindowMaxBytes,
      );
      if (!isActive() || !isCurrent()) return null;
      bytes.add(_checkedWindowBytes(window, reference, offset));
      if (window.eof) return utf8.decode(bytes.takeBytes());
    }
    return null;
  }

  Future<Object?> readEventData(
    BodyRef reference, {
    required bool Function() isCurrent,
  }) async {
    if (reference.byteLength > timelineEventDataBudget) {
      throw StateError('History Data exceeds the presentation budget');
    }
    final text = await readCompleteText(reference, isCurrent: isCurrent);
    if (text == null) throw StateError('History content read retired');
    return jsonDecode(text);
  }

  static TimelineFeedContent? of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<TimelineFeedContent>();

  @override
  bool updateShouldNotify(TimelineFeedContent oldWidget) =>
      !identical(identity, oldWidget.identity) ||
      generation != oldWidget.generation;
}

/// Owns one visible immutable read. The feed still owns the native request.
class TimelineVisibleRead<T> extends StatefulWidget {
  const TimelineVisibleRead({
    super.key,
    required this.read,
    required this.builder,
    this.pending,
    this.retainWhileMounted = false,
  });

  final Future<T> Function(TimelineFeedContent, bool Function()) read;
  final Widget Function(T) builder;
  final Widget? pending;
  final bool retainWhileMounted;

  @override
  State<TimelineVisibleRead<T>> createState() => _TimelineVisibleReadState<T>();
}

class _TimelineVisibleReadState<T> extends State<TimelineVisibleRead<T>> {
  TimelineFeedContent? _feed;
  ScrollPosition? _scroll;
  Future<T>? _request;
  int _generation = 0;
  bool _scheduled = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final feed = TimelineFeedContent.of(context);
    if (!identical(feed?.identity, _feed?.identity) ||
        feed?.generation != _feed?.generation) {
      _retire();
    }
    _feed = feed;
    final scroll = Scrollable.maybeOf(context)?.position;
    if (scroll != _scroll) {
      _scroll?.removeListener(_schedule);
      _scroll = scroll;
      _scroll?.addListener(_schedule);
    }
  }

  @override
  void dispose() {
    _scroll?.removeListener(_schedule);
    super.dispose();
  }

  void _retire() {
    _generation++;
    _request = null;
  }

  void _schedule() {
    if (_scheduled) return;
    _scheduled = true;
    SchedulerBinding.instance.addPostFrameCallback((_) {
      _scheduled = false;
      if (!mounted) return;
      final feed = _feed;
      final render = context.findRenderObject();
      final visible =
          feed != null &&
          feed.isActive() &&
          render is RenderBox &&
          render.hasSize &&
          timelinePaintRectVisible(render, Offset.zero & render.size);
      if (!visible && _request != null && !widget.retainWhileMounted) {
        setState(_retire);
      }
      if (visible && _request == null) {
        final generation = ++_generation;
        final request = Future<T>.sync(
          () => widget.read(
            feed,
            () => mounted && generation == _generation && feed.isActive(),
          ),
        );
        setState(() {
          _request = request;
        });
      }
    });
  }

  @override
  Widget build(BuildContext context) => TimelinePaintObserver(
    onComposition: _schedule,
    child: FutureBuilder<T>(
      future: _request,
      builder: (context, snapshot) {
        if (snapshot.connectionState != ConnectionState.done) {
          return widget.pending ?? const LinearProgressIndicator(minHeight: 1);
        }
        if (snapshot.hasError) {
          return TextButton(
            onPressed: () {
              setState(_retire);
              _schedule();
            },
            child: Text(
              '${context.l10n.timelineItemBodyRetry} · ${snapshot.error}',
            ),
          );
        }
        return widget.builder(snapshot.data as T);
      },
    ),
  );
}

List<int> _checkedWindowBytes(
  BodyWindow window,
  BodyRef reference,
  int offset,
) {
  final encoded = window.bytesBase64;
  final bytes = encoded == null
      ? utf8.encode(window.text ?? '')
      : base64Decode(encoded);
  if (window.offset != offset || (!window.eof && bytes.isEmpty)) {
    throw StateError('Body window did not advance');
  }
  if (window.totalBytes != reference.byteLength ||
      bytes.length > timelineBodyWindowMaxBytes ||
      window.offset + bytes.length > window.totalBytes ||
      window.eof != (window.offset + bytes.length == window.totalBytes)) {
    throw StateError('Body window does not match its fixed reference');
  }
  return bytes;
}

class TimelineFeedBodyConnector extends StatefulWidget {
  const TimelineFeedBodyConnector({
    super.key,
    required this.itemId,
    required this.reference,
    required this.label,
    required this.witness,
    this.disclosed = false,
    this.showCopy = true,
    this.showInlineCopy = false,
    this.bodyBuilder,
    this.frameBody,
  });

  final String itemId;
  final BodyRef reference;
  final String label;
  final bool disclosed;
  final bool showCopy;
  final bool showInlineCopy;
  final Widget Function(String text)? bodyBuilder;
  final Widget Function(Widget body)? frameBody;
  final Widget Function(String text, Widget child) witness;

  @override
  State<TimelineFeedBodyConnector> createState() => _TimelineFeedBodyState();
}

class _TimelineFeedBodyState extends State<TimelineFeedBodyConnector> {
  TimelineFeedContent? _content;
  TimelineExpansionIntent? _group;
  Object? _groupGeneration;
  Object? _qualification;
  BodyWindow? _window;
  int _byteLength = 0;
  Object? _error;
  int _request = 0;
  bool _loading = false;
  bool _expanded = false;

  bool get _disclosed => widget.disclosed || TimelineBodyReadIntent.of(context);
  bool get _active =>
      mounted &&
      (_content?.isActive() ?? false) &&
      (_group == null ||
          _group!.bodyActive &&
              identical(_groupGeneration, _group!.bodyGeneration));

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final content = TimelineFeedContent.of(context);
    final group = TimelineGroupBodyIntent.of(context);
    final qualification = TimelineBodyReadQualification.of(context);
    if (!identical(_group, group)) {
      _group?.removeListener(_groupChanged);
      _group = group;
      _groupGeneration = group?.bodyGeneration;
      group?.addListener(_groupChanged);
      _reset();
    }
    if (!identical(_content?.identity, content?.identity) ||
        _content?.generation != content?.generation ||
        !identical(_qualification, qualification)) {
      _reset();
    }
    _content = content;
    _qualification = qualification;
    _scheduleInitial();
  }

  void _groupChanged() {
    _groupGeneration = _group?.bodyGeneration;
    _reset();
    _scheduleInitial();
  }

  @override
  void dispose() {
    _group?.removeListener(_groupChanged);
    super.dispose();
  }

  @override
  void didUpdateWidget(TimelineFeedBodyConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.reference != widget.reference) _reset();
    _scheduleInitial();
  }

  void _reset() {
    _request++;
    _window = null;
    _byteLength = 0;
    _error = null;
    _loading = false;
  }

  void _scheduleInitial() {
    if (!_active ||
        (!_disclosed && !_expanded) ||
        _window != null ||
        _error != null ||
        _loading) {
      return;
    }
    final request = _request;
    scheduleMicrotask(() {
      if (_active && request == _request && !_loading) unawaited(_read(0));
    });
  }

  Future<void> _read(int offset) async {
    final content = _content;
    if (!_active || content == null || _loading) return;
    final request = ++_request;
    final reference = widget.reference;
    final onRead = TimelineBodyReadIntent.onReadOf(context);
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final value = await content.readBodyWindow(
        reference,
        offset: offset,
        maxBytes: timelineBodyWindowMaxBytes,
      );
      if (!_active || request != _request) return;
      final bytes = _checkedWindowBytes(value, reference, offset);
      setState(() {
        _window = value;
        _byteLength = bytes.length;
        _loading = false;
      });
      onRead?.call(value);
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
    final window = _window;
    return TimelineContentRangeView(
      itemId: widget.itemId,
      contentKey: widget.reference.logicalKey ?? widget.reference.bodyKey,
      label: widget.label,
      disclosed: _disclosed,
      loading: _loading,
      active: _active,
      canRead: _active,
      window: window,
      error: _error,
      showInlineCopy: widget.showInlineCopy,
      bodyBuilder:
          TimelineBodyReadIntent.bodyBuilderOf(context) ?? widget.bodyBuilder,
      frameBody: widget.frameBody,
      witness: widget.witness,
      onExpansionChanged: (expanded) {
        _expanded = expanded;
        if (expanded && _window == null) unawaited(_read(0));
        if (!expanded && !_disclosed) setState(_reset);
      },
      onNext: window == null
          ? null
          : () => unawaited(_read(window.offset + _byteLength)),
      onCopy: window == null || !widget.showCopy
          ? null
          : () {
              unawaited(
                Clipboard.setData(
                  ClipboardData(
                    text:
                        window.text ??
                        utf8.decode(
                          base64Decode(window.bytesBase64 ?? ''),
                          allowMalformed: true,
                        ),
                  ),
                ),
              );
            },
    );
  }
}
