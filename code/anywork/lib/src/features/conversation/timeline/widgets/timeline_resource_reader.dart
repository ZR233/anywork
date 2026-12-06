import 'dart:convert';
import 'dart:typed_data';

import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../state/timeline_resource_handoff.dart';

const timelineResourcePageBytes = 8 * 1024;

/// Presentation callback supplied by the owner of the active timeline lease.
typedef TimelineResourceReader = ({
  Object identity,
  int? generation,
  bool Function() isActive,
  Future<ResourceWindow> Function(
    String resourceId, {
    required int offset,
    required int maxBytes,
  })
  readResourceWindow,
});

class TimelineResourceScope extends InheritedWidget {
  const TimelineResourceScope({
    required this.reader,
    this.handoff,
    required super.child,
    super.key,
  });

  final TimelineResourceReader reader;
  final TimelineResourceHandoff? handoff;

  static TimelineResourceReader? of(BuildContext context) => context
      .dependOnInheritedWidgetOfExactType<TimelineResourceScope>()
      ?.reader;

  static TimelineResourceHandoff? handoffOf(BuildContext context) => context
      .dependOnInheritedWidgetOfExactType<TimelineResourceScope>()
      ?.handoff;

  @override
  bool updateShouldNotify(TimelineResourceScope oldWidget) =>
      !sameTimelineResourceReader(reader, oldWidget.reader) ||
      !identical(handoff, oldWidget.handoff);
}

bool sameTimelineResourceReader(
  TimelineResourceReader? a,
  TimelineResourceReader? b,
) => identical(a?.identity, b?.identity) && a?.generation == b?.generation;

/// The returned start may precede the request by up to three UTF-8 bytes.
/// Progress is determined by the returned byte interval, not the budget.
({List<int> bytes, int end}) timelineResourceInterval(
  ResourceContentRef resource,
  int requested,
  ResourceWindow window,
) {
  final bytes = switch ((window.text, window.bytesBase64)) {
    (final String text, null) => utf8.encode(text),
    (null, final String encoded) => base64Decode(encoded),
    _ => throw StateError('Invalid resource window encoding'),
  };
  final end = window.offset + bytes.length;
  if (window.offset < 0 ||
      window.offset > requested ||
      requested - window.offset > 3 ||
      (!window.eof && end <= requested) ||
      end < requested ||
      window.totalBytes != resource.bytes ||
      end > window.totalBytes ||
      window.eof != (end == window.totalBytes)) {
    throw StateError('Resource window does not match the requested interval');
  }
  return (bytes: bytes, end: end);
}

/// For an explicit copy, media decode or download, independent of the cursor
/// on screen. Drop a late response when the caller's presentation is retired.
Future<Uint8List?> readTimelineResourceBytes(
  TimelineResourceReader reader,
  ResourceContentRef resource, {
  required bool Function() isCurrent,
}) async {
  final bytes = BytesBuilder(copy: false);
  var offset = 0;
  while (reader.isActive() && isCurrent()) {
    final window = await reader.readResourceWindow(
      resource.resourceId,
      offset: offset,
      maxBytes: 64 * 1024,
    );
    if (!reader.isActive() || !isCurrent()) return null;
    final interval = timelineResourceInterval(resource, offset, window);
    bytes.add(interval.bytes.sublist(offset - window.offset));
    offset = interval.end;
    if (window.eof) return bytes.takeBytes();
  }
  return null;
}
