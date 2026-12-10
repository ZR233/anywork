import 'package:anywork_client/models.dart';

/// 一次已恢复连接故障的展示折叠。
///
/// Native 把 `disconnected` 与 `reconnected` 作为两条独立边界事实按序交付；展示所有者
/// 只在**当前有界窗口内相邻**且共享同一稳定故障 `entityId` 时，把两者折叠成一行。
/// 折叠保留断连事实的稳定消息 ID，两条事实的原诊断与时长都留在折叠后的呈现里。
final class TimelineConnectionIncident {
  const TimelineConnectionIncident({
    required this.disconnected,
    required this.reconnected,
  });

  final TimelineConnectionNotice disconnected;
  final TimelineConnectionNotice reconnected;

  /// 折叠后的行沿用断连事实的稳定消息 ID。
  String get id => disconnected.id;
}

TimelineConnectionNotice? _incidentFact(TimelineItem? item, String state) =>
    item is TimelineConnectionNotice &&
        item.state == state &&
        (item.entityId?.isNotEmpty ?? false)
    ? item
    : null;

/// 判断按序相邻的 `previous` → `next` 是否构成同一次故障的断连与恢复。
///
/// 两行须在当前窗口内相邻，且恢复事实的上一真实边界必须是断连事实。
/// 因此不会跨分页接缝或被隐藏的恢复提示边界配对。
TimelineConnectionIncident? pairTimelineConnection(
  TimelineItem? previous,
  TimelineItem? next,
) {
  final disconnected = _incidentFact(previous, 'disconnected');
  final reconnected = _incidentFact(next, 'reconnected');
  if (disconnected == null || reconnected == null) return null;
  if (disconnected.entityId != reconnected.entityId) return null;
  if (disconnected.seq >= reconnected.seq ||
      disconnected.seq != reconnected.previousBoundarySeq) {
    return null;
  }
  return TimelineConnectionIncident(
    disconnected: disconnected,
    reconnected: reconnected,
  );
}
