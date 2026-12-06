import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

/// `ThreadMcpStore` 按 Rust 为逻辑 threadId 发布的观察水位合并帧。
///
/// `generation` 跨物理实例单调递增，冷态读取返回最后水位，因此迟到或较低水位的帧
/// 不得覆盖已采纳的事实；`active` 是 owner 存在性的权威结果，同
/// `threadId` 关闭后重开只会带来更高水位的新帧。
const _threadId = 'thread-mcp-store';

ThreadMcpStateSnapshot _frame({
  required int generation,
  required bool active,
}) => ThreadMcpStateSnapshot(
  threadId: _threadId,
  generation: generation,
  active: active,
);

void main() {
  test('a first frame is adopted even at generation zero', () {
    final store = ThreadMcpStore(_threadId);
    expect(store.state.loaded, isFalse);

    store.apply(_frame(generation: 0, active: false));

    expect(store.state.loaded, isTrue);
    expect(store.state.revision, 0);
    expect(store.state.value?.active, isFalse);
    expect(store.state.sync.isReady, isTrue, reason: '收到帧即视为已连接');
  });

  test('only a strictly higher generation replaces the accepted frame', () {
    final store = ThreadMcpStore(_threadId);
    store.apply(_frame(generation: 4, active: true));

    store.apply(_frame(generation: 5, active: false));
    expect(store.state.value?.active, isFalse);
    expect(store.state.revision, 5);

    // 同水位幂等丢弃：重复投递不能改写已采纳的事实。
    store.apply(_frame(generation: 5, active: true));
    expect(store.state.value?.active, isFalse);
    expect(store.state.revision, 5);

    // 更低水位来自被替换的旧实例，必须丢弃。
    store.apply(_frame(generation: 3, active: true));
    expect(store.state.value?.active, isFalse);
    expect(store.state.revision, 5);
  });

  test('a same-id reopen is adopted from its higher generation', () {
    final store = ThreadMcpStore(_threadId);

    // 打开：有 owner，即使 0 台 server 也是活跃态。
    store.apply(_frame(generation: 7, active: true));
    expect(store.state.value?.active, isTrue);

    // 关闭：owner 退出。空列表此时表示“没有 owner”，不是“0 个服务”。
    store.apply(_frame(generation: 8, active: false));
    expect(store.state.value?.active, isFalse);

    // 同 threadId 重开：新实例发布更高水位，客户端不需要清钟特例。
    store.apply(_frame(generation: 9, active: true));
    expect(store.state.value?.active, isTrue);
    expect(store.state.revision, 9);

    // 关闭帧若迟到（旧实例晚到），不能把重开后的活性事实改回未活动。
    store.apply(_frame(generation: 8, active: false));
    expect(store.state.value?.active, isTrue);
    expect(store.state.revision, 9);
  });

  test(
    'a transport failure keeps the accepted value and a new frame clears it',
    () {
      final store = ThreadMcpStore(_threadId);
      store.apply(_frame(generation: 2, active: true));
      final accepted = store.state.value;
      expect(accepted, isNotNull);

      store.applyTransport(
        const DomainSyncStatus(
          phase: DomainSyncPhase.failed,
          errorMessage: 'thread mcp observation unavailable',
          retryExhausted: true,
        ),
      );
      expect(store.state.sync.phase, DomainSyncPhase.failed);
      expect(store.state.sync.retryExhausted, isTrue);
      expect(
        store.state.value,
        same(accepted),
        reason: '同步失败不产生新事实，也不丢弃最后确认的帧',
      );
      expect(store.state.revision, 2);

      // 重新取得同一水位的事实仍会清除失败状态，因为它已经是被确认的连接。
      store.apply(_frame(generation: 2, active: true));
      expect(store.state.sync.isReady, isFalse, reason: '同水位帧被丢弃，不冒充重新连接');

      store.apply(_frame(generation: 3, active: true));
      expect(store.state.sync.isReady, isTrue);
      expect(store.state.revision, 3);
    },
  );
}
