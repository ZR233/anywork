import 'package:anywork_client/acp_sessions.dart' show AcpRunIdView;

import '../../timeline/state/timeline_display_models.dart' show WorkTiming;
import 'acp_timeline_row.dart';
import 'acp_view_state.dart';

/// 交互暂时接管实时位置，不代表工作段已经结束。
enum AcpLivePhase { generating, yielding, sealed }

typedef AcpTimelineSplit = ({
  List<AcpTimelineRow> history,
  AcpTimelineRow? live,
  bool barVisible,
});

/// 只为当前阅读窗口观察到的工作段计时，不从工具状态或回放速度推断时间。
final class AcpWorkSegments {
  static const _unknown = WorkTiming(startedAtMillis: null);
  final _closed = <String, WorkTiming>{};
  int? _generation;
  AcpRunIdView? _run;
  String? _historyEnd;
  String? _workingId;
  int? _startedAt;
  int? _pausedAt;

  AcpTimelineSplit resolve({
    required int generation,
    required AcpRunIdView? run,
    required List<AcpTimelineRow> rows,
    required AcpLivePhase phase,
    required int? observedAt,
  }) {
    final tail = rows.lastOrNull;
    final attached = _generation != generation;
    if (attached) {
      _generation = generation;
      _closed.clear();
      _workingId = null;
      _startedAt = null;
      _pausedAt = null;
      // 半途挂载时，已经结束的旧组不能当作新轮次的进度。
      _historyEnd = tail is AcpTimelineProcessRow && !tail.active
          ? tail.id
          : null;
    } else if (_run != run) {
      _closeWork(observedAt);
    }
    _run = run;
    if (phase == AcpLivePhase.sealed) _historyEnd = tail?.id;

    final current = _liveTail(tail);
    final workId = current is AcpTimelineProcessRow ? current.id : null;
    if (workId != _workingId) {
      _closeWork(observedAt);
      _workingId = workId;
      // 首帧已经有成员时没有观察到这一段的开始。
      _startedAt = workId == null || attached ? null : observedAt;
    }
    _updateClock(phase, observedAt);

    // 让位时保留可阅读的尾行，不封存；失去观察时也不伪装仍在生成。
    final visible = phase == AcpLivePhase.generating && observedAt != null;
    final live = visible ? current : null;
    return (
      history: live == null ? rows : rows.sublist(0, rows.length - 1),
      live: live,
      barVisible: visible,
    );
  }

  void _closeWork(int? observedAt) {
    final id = _workingId;
    if (id == null) return;
    final start = _startedAt;
    final end = _pausedAt ?? observedAt;
    _closed[id] =
        start == null || observedAt == null || end == null || end < start
        ? _unknown
        : WorkTiming(startedAtMillis: start, finishedAtMillis: end);
    _workingId = null;
    _startedAt = null;
    _pausedAt = null;
  }

  AcpTimelineRow? _liveTail(AcpTimelineRow? tail) {
    if (tail == null ||
        tail.id == _historyEnd ||
        _closed.containsKey(tail.id)) {
      return null;
    }
    return switch (tail) {
      AcpTimelineProcessRow() ||
      AcpTimelineMessageRow(
        item: AcpTimelineAssistantMessage(completedAt: null),
      ) => tail,
      _ => null,
    };
  }

  void _updateClock(AcpLivePhase phase, int? now) {
    final start = _startedAt;
    if (start == null) return;
    if (now == null || now < (_pausedAt ?? start)) {
      // 缺口内可能有未知的交互或工作边界，不再报告该段耗时。
      _startedAt = null;
      _pausedAt = null;
    } else if (phase == AcpLivePhase.yielding) {
      _pausedAt ??= now;
    } else if (_pausedAt case final paused?) {
      // 时钟仅供展示：向前平移起点，排除等待用户的时长。
      _startedAt = start + (now - paused);
      _pausedAt = null;
    }
  }

  WorkTiming timingOf(String rowId) => rowId == _workingId
      ? WorkTiming(startedAtMillis: _startedAt)
      : _closed[rowId] ?? _unknown;
}
