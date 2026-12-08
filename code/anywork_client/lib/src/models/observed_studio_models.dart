import 'collection_equality.dart';
import 'agent_profile_models.dart';
import 'command_receipts.dart' show ChildInteractionSummary;
import 'persistence_models.dart';
import 'runtime_models.dart';
import 'studio_state_snapshots.dart';

/// Complete agent directory for one session, distinct from the global directory.
final class SessionAgentsState {
  const SessionAgentsState(this.sessionId, this.directory);
  final String sessionId;
  final AgentDirectoryState directory;
}

/// Configuration snapshot; account/model catalog data has its own export.
final class SettingsConfigState {
  const SettingsConfigState(this.snapshot);
  final SettingsStateSnapshot snapshot;
}

/// Model catalog snapshot; its revision is independent of settings.
final class ModelCatalogState {
  const ModelCatalogState(this.snapshot);
  final SettingsStateSnapshot snapshot;
}

typedef SessionCostsSource = ({
  String ownerEpoch,
  String? sessionId,
  bool archived,
  BigInt ledgerRevision,
  BigInt directoryRevision,
  BigInt admittedTicket,
  BigInt processedTicket,
  BigInt writerStatusRevision,
});

/// 单个 root 会话的作用域费用状态。
///
/// `cost == null` 表示没有费用材料。相关会话是否存在可由源身份判断。
class SessionCostsStateView {
  const SessionCostsStateView({
    required this.sessionId,
    required this.revision,
    this.updatedAt,
    this.statisticsPending = false,
    this.statisticsGap = false,
    this.readFailed = false,
    this.cost,
    this.source,
  });

  final String sessionId;
  final int revision;
  final DateTime? updatedAt;
  final bool statisticsPending;
  final bool statisticsGap;
  final bool readFailed;
  final SessionCostView? cost;
  final SessionCostsSource? source;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SessionCostsStateView &&
          sessionId == other.sessionId &&
          revision == other.revision &&
          updatedAt == other.updatedAt &&
          statisticsPending == other.statisticsPending &&
          statisticsGap == other.statisticsGap &&
          readFailed == other.readFailed &&
          source == other.source &&
          cost == other.cost;

  @override
  int get hashCode => Object.hash(
    sessionId,
    revision,
    updatedAt,
    statisticsPending,
    statisticsGap,
    readFailed,
    cost,
    source,
  );
}

/// 一个宿主主会话可见的子任务待决交互投影。
///
/// 资源状态与集合领域水位来自原 owner；无值不表示空集合，也不能确认交互消失。
class ChildInteractionsStateView {
  const ChildInteractionsStateView({
    required this.hostThreadId,
    required this.state,
  });

  final String hostThreadId;
  final ObservedResource<ChildInteractionsData> state;

  /// 一条子任务决议是否已经在原交互事实上生效。
  ///
  /// 只有同一子会话与同一交互编号才有判断资格：交互已从集合消失，或它的
  /// revision 已越过调用方冻结的版本，都说明它不再等待这次决议。
  bool confirmsDecision({
    required String childThreadId,
    required String interactionId,
    required int revision,
  }) {
    final data = state.value;
    if (data == null) return false;
    for (final item in data.items) {
      if (item.childThreadId != childThreadId) continue;
      if (item.interactionId != interactionId) continue;
      return item.revision > revision;
    }
    return true;
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is ChildInteractionsStateView &&
          hostThreadId == other.hostThreadId &&
          state == other.state;

  @override
  int get hashCode => Object.hash(hostThreadId, state);
}

/// 直接、可见 child 的完整待决集合；child Plan 不进入集合。
class ChildInteractionsData {
  ChildInteractionsData({required List<ChildInteractionSummary> items})
    : items = List.unmodifiable(items);

  final List<ChildInteractionSummary> items;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is ChildInteractionsData && _itemsEqual(items, other.items);

  @override
  int get hashCode => Object.hashAll([
    for (final item in items)
      (item.childThreadId, item.interactionId, item.kind, item.revision),
  ]);
}

bool _itemsEqual(
  List<ChildInteractionSummary> left,
  List<ChildInteractionSummary> right,
) {
  if (identical(left, right)) return true;
  if (left.length != right.length) return false;
  for (var i = 0; i < left.length; i++) {
    final a = left[i];
    final b = right[i];
    if (a.childThreadId != b.childThreadId ||
        a.interactionId != b.interactionId ||
        a.kind != b.kind ||
        a.revision != b.revision) {
      return false;
    }
  }
  return true;
}

/// 持久化队列的 typed 观测：发布 revision + 时间基线 + 协调器真实观测。
///
/// `updatedAt` 是本次发布的时间基线；“最老待保存年龄”由基线与 payload 的现有
/// age 字段共同表达，不驱动每秒事件或轮询。
class PersistenceQueueStateView {
  const PersistenceQueueStateView({
    required this.revision,
    this.updatedAt,
    required this.queue,
  });

  final int revision;
  final DateTime? updatedAt;
  final PersistenceQueueSnapshot queue;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is PersistenceQueueStateView &&
          revision == other.revision &&
          updatedAt == other.updatedAt &&
          queue == other.queue;

  @override
  int get hashCode => Object.hash(revision, updatedAt, queue);
}

/// 单个 Profile 文件的诊断；只排除对应 Profile，不阻断其余配置。
class AgentProfileDiagnosticView {
  const AgentProfileDiagnosticView({required this.path, required this.message});

  final String path;
  final String message;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentProfileDiagnosticView &&
          path == other.path &&
          message == other.message;

  @override
  int get hashCode => Object.hash(path, message);
}

/// 配置级 Agent Profiles 的 canonical 数据；与运行期 Agent directory 互不替代。
class AgentProfilesDataView {
  const AgentProfilesDataView({
    this.profiles = const [],
    this.diagnostics = const [],
  });

  final List<AgentProfileView> profiles;
  final List<AgentProfileDiagnosticView> diagnostics;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentProfilesDataView &&
          listEquals(profiles, other.profiles) &&
          listEquals(diagnostics, other.diagnostics);

  @override
  int get hashCode => Object.hashAll([...profiles, ...diagnostics]);
}

/// 配置级 Agent Profiles 的 canonical 资源快照。
class AgentProfilesStateView {
  const AgentProfilesStateView({required this.state});

  final ObservedResource<AgentProfilesDataView> state;

  AgentProfilesDataView get data =>
      state.value ?? const AgentProfilesDataView();

  int get revision => state.revision;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentProfilesStateView &&
          _agentProfilesResourceEquals(state, other.state);

  @override
  int get hashCode =>
      Object.hash(state.revision, state.value ?? const AgentProfilesDataView());
}

/// `ObservedResource` 泛型没有内建值相等；Profiles 快照的值语义在这里显式展开，
/// 保证同内容快照不触发下游重建。
bool _agentProfilesResourceEquals(
  ObservedResource<AgentProfilesDataView> left,
  ObservedResource<AgentProfilesDataView> right,
) {
  if (identical(left, right)) return true;
  if (left.runtimeType != right.runtimeType) return false;
  if (left.revision != right.revision) return false;
  return switch ((left, right)) {
    (
      ReadyObservedResource<AgentProfilesDataView>(),
      ReadyObservedResource<AgentProfilesDataView>(),
    ) =>
      _readyProfilesEquals(
        left as ReadyObservedResource<AgentProfilesDataView>,
        right as ReadyObservedResource<AgentProfilesDataView>,
      ),
    (
      RefreshingObservedResource<AgentProfilesDataView>(),
      RefreshingObservedResource<AgentProfilesDataView>(),
    ) =>
      _refreshingProfilesEquals(
        left as RefreshingObservedResource<AgentProfilesDataView>,
        right as RefreshingObservedResource<AgentProfilesDataView>,
      ),
    (
      StaleObservedResource<AgentProfilesDataView>(),
      StaleObservedResource<AgentProfilesDataView>(),
    ) =>
      _staleProfilesEquals(
        left as StaleObservedResource<AgentProfilesDataView>,
        right as StaleObservedResource<AgentProfilesDataView>,
      ),
    (
      DegradedObservedResource<AgentProfilesDataView>(),
      DegradedObservedResource<AgentProfilesDataView>(),
    ) =>
      _degradedProfilesEquals(
        left as DegradedObservedResource<AgentProfilesDataView>,
        right as DegradedObservedResource<AgentProfilesDataView>,
      ),
    (
      LoadingObservedResource<AgentProfilesDataView>(),
      LoadingObservedResource<AgentProfilesDataView>(),
    ) =>
      _loadingProfilesEquals(
        left as LoadingObservedResource<AgentProfilesDataView>,
        right as LoadingObservedResource<AgentProfilesDataView>,
      ),
    (
      FailedObservedResource<AgentProfilesDataView>(),
      FailedObservedResource<AgentProfilesDataView>(),
    ) =>
      _failedProfilesEquals(
        left as FailedObservedResource<AgentProfilesDataView>,
        right as FailedObservedResource<AgentProfilesDataView>,
      ),
    (
      UninitializedObservedResource<AgentProfilesDataView>(),
      UninitializedObservedResource<AgentProfilesDataView>(),
    ) =>
      (left as UninitializedObservedResource<AgentProfilesDataView>)
              .updatedAt ==
          (right as UninitializedObservedResource<AgentProfilesDataView>)
              .updatedAt,
    (
      StoppedObservedResource<AgentProfilesDataView>(),
      StoppedObservedResource<AgentProfilesDataView>(),
    ) =>
      (left as StoppedObservedResource<AgentProfilesDataView>).stoppedAt ==
          (right as StoppedObservedResource<AgentProfilesDataView>).stoppedAt,
    _ => false,
  };
}

bool _readyProfilesEquals(
  ReadyObservedResource<AgentProfilesDataView> left,
  ReadyObservedResource<AgentProfilesDataView> right,
) {
  return left.updatedAt == right.updatedAt &&
      left.lastCheckedAt == right.lastCheckedAt &&
      left.value == right.value;
}

bool _refreshingProfilesEquals(
  RefreshingObservedResource<AgentProfilesDataView> left,
  RefreshingObservedResource<AgentProfilesDataView> right,
) {
  return left.operation == right.operation &&
      left.operationId == right.operationId &&
      left.startedAt == right.startedAt &&
      left.lastCheckedAt == right.lastCheckedAt &&
      left.value == right.value;
}

bool _staleProfilesEquals(
  StaleObservedResource<AgentProfilesDataView> left,
  StaleObservedResource<AgentProfilesDataView> right,
) {
  return left.staleAt == right.staleAt &&
      left.lastCheckedAt == right.lastCheckedAt &&
      left.value == right.value;
}

bool _degradedProfilesEquals(
  DegradedObservedResource<AgentProfilesDataView> left,
  DegradedObservedResource<AgentProfilesDataView> right,
) {
  return left.failedAt == right.failedAt &&
      left.lastCheckedAt == right.lastCheckedAt &&
      left.operation == right.operation &&
      left.value == right.value;
}

bool _failedProfilesEquals(
  FailedObservedResource<AgentProfilesDataView> left,
  FailedObservedResource<AgentProfilesDataView> right,
) {
  return left.failedAt == right.failedAt &&
      left.operation == right.operation &&
      left.error.code == right.error.code &&
      left.error.message == right.error.message &&
      left.error.retryable == right.error.retryable;
}

bool _loadingProfilesEquals(
  LoadingObservedResource<AgentProfilesDataView> left,
  LoadingObservedResource<AgentProfilesDataView> right,
) {
  return left.operation == right.operation &&
      left.operationId == right.operationId &&
      left.startedAt == right.startedAt;
}
