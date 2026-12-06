/// Stable across a tool's live item and its differently keyed archive row.
typedef TimelineHandoffId = ({String id, bool isToolCall});

TimelineHandoffId timelineHandoffId(String itemId, [String? callId]) =>
    callId == null || callId.isEmpty
    ? (id: itemId, isToolCall: false)
    : (id: callId, isToolCall: true);

typedef TimelineWindowPosition = ({
  bool expanded,
  String? resourceId,
  int offset,
  double scrollOffset,
});

const timelineToolDisclosureField = 'tool.disclosure';

/// Lease-local LRU of presentation positions, not resource contents or keys
/// that could reparent a mounted widget. The receiving view re-reads its page.
final class TimelineResourceHandoff {
  final _entries = <(TimelineHandoffId, String), TimelineWindowPosition>{};
  bool _retired = false;
  static const _capacity = 128;

  TimelineWindowPosition? read(TimelineHandoffId id, String field) {
    final key = (id, field);
    final value = _entries.remove(key);
    if (value != null) _entries[key] = value;
    return value;
  }

  void write(TimelineHandoffId id, String field, TimelineWindowPosition value) {
    if (_retired) return;
    final key = (id, field);
    final previous = _entries[key];
    // An outgoing live preview can overlap its archive while animating out.
    if (previous?.resourceId != null && value.resourceId == null) return;
    _entries.remove(key);
    _entries[key] = value;
    if (_entries.length > _capacity) _entries.remove(_entries.keys.first);
  }

  bool? toolExpanded(TimelineHandoffId id) =>
      read(id, timelineToolDisclosureField)?.expanded;

  void setToolExpanded(TimelineHandoffId id, bool expanded) => write(
    id,
    timelineToolDisclosureField,
    (expanded: expanded, resourceId: null, offset: 0, scrollOffset: 0),
  );

  void retire() {
    _retired = true;
    _entries.clear();
  }
}
