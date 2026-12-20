import '../../../models.dart';
import '../../../anywork_client.dart' show ReadModel;
import 'domain_sync.dart';
import 'canonical_clock.dart';

class ThreadMcpStore
    extends ReadModel<CanonicalClockState<ThreadMcpStateSnapshot>> {
  ThreadMcpStore(this.threadId)
    : super(CanonicalClockState<ThreadMcpStateSnapshot>());

  final String threadId;
  bool _retired = false;

  bool get isRetired => _retired;

  /// `generation` 是 Rust 为逻辑 threadId 发布的观察水位：同一 Thread 关闭后
  /// 重开仍继续递增，冷态读取返回最后水位。因此这里与其他领域一样按单调
  /// 时钟裁决，迟到的旧实例快照不会覆盖新实例；不需要“重开即清钟”的特例。
  void apply(ThreadMcpStateSnapshot next) {
    if (_retired) return;
    state = state.applyRevision(next, next.generation);
  }

  void retire() {
    _retired = true;
    state = const CanonicalClockState<ThreadMcpStateSnapshot>();
    source.close();
  }

  void applyTransport(DomainSyncStatus sync) {
    if (_retired) return;
    state = state.withSync(sync);
  }
}
