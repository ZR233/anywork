import 'studio_enums.dart';
import 'delegation_models.dart';
import '../contracts/stamps.dart';

enum ThreadStatusView {
  idle,
  queued,
  running,
  waitingInteraction,
  cancelling,
  closing,
  closed,
  closeFailed,
  faulted;

  bool get isActive => switch (this) {
    queued || running || waitingInteraction || cancelling => true,
    idle || closing || closed || closeFailed || faulted => false,
  };

  /// Explicit final close is permanent; content remains readable independently.
  bool get blocksNewExecution =>
      this == closing || this == closed || this == closeFailed;
}

enum WorkspaceKind { project, standalone }

const Object _rowUnchanged = Object();

class StudioProject {
  const StudioProject({
    required this.id,
    required this.name,
    required this.path,
    this.kind = WorkspaceKind.project,
    this.sshAlias,
  });

  final String id;
  final String name;
  final String path;
  final WorkspaceKind kind;
  final String? sshAlias;

  bool get isStandalone => kind == WorkspaceKind.standalone;
}

/// 退役成员的角色判据：旧版 `planner` 子成员不再是合法角色。
///
/// 这是角色字符串的唯一判据；调用方只组合自己的上下文条件（例如该行是否为成员），
/// 不再重复写一遍角色比较，避免空白或措辞漂移出第二份事实。
bool isRetiredAgentRole(String role) => role.trim() == 'planner';

/// Profile 的执行绑定；ACP 仅引用账户定义，不冻结运行连接修订。
sealed class AgentBindingView {
  const AgentBindingView();
}

final class NativeAgentBindingView extends AgentBindingView {
  const NativeAgentBindingView({this.route, this.systemInstructions});

  final NewThreadModelRoute? route;
  final String? systemInstructions;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is NativeAgentBindingView &&
          route == other.route &&
          systemInstructions == other.systemInstructions;

  @override
  int get hashCode => Object.hash(runtimeType, route, systemInstructions);
}

final class AcpAgentBindingView extends AgentBindingView {
  const AcpAgentBindingView({required this.accountId});

  final String accountId;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AcpAgentBindingView && accountId == other.accountId;

  @override
  int get hashCode => Object.hash(runtimeType, accountId);
}

final class NativeAgentConfigView {
  const NativeAgentConfigView({this.route, this.systemInstructions});
  final NewThreadModelRoute? route;
  final String? systemInstructions;
  @override
  bool operator ==(Object other) =>
      other is NativeAgentConfigView &&
      route == other.route &&
      systemInstructions == other.systemInstructions;
  @override
  int get hashCode => Object.hash(route, systemInstructions);
}

final class AcpSessionReferenceView {
  const AcpSessionReferenceView({
    required this.accountId,
    required this.acpSessionId,
    required this.cwd,
  });
  final String accountId;
  final String acpSessionId;
  final String cwd;
  @override
  bool operator ==(Object other) =>
      other is AcpSessionReferenceView &&
      accountId == other.accountId &&
      acpSessionId == other.acpSessionId &&
      cwd == other.cwd;
  @override
  int get hashCode => Object.hash(accountId, acpSessionId, cwd);
}

sealed class AgentBackendView {
  const AgentBackendView();
}

final class NativeAgentBackendView extends AgentBackendView {
  const NativeAgentBackendView({required this.config, required this.status});
  final NativeAgentConfigView config;
  final ThreadStatusView status;
  NativeAgentBackendView copyWith({ThreadStatusView? status}) =>
      NativeAgentBackendView(config: config, status: status ?? this.status);
  @override
  bool operator ==(Object other) =>
      other is NativeAgentBackendView &&
      config == other.config &&
      status == other.status;
  @override
  int get hashCode => Object.hash(runtimeType, config, status);
}

final class AcpAgentBackendView extends AgentBackendView {
  const AcpAgentBackendView({required this.reference});
  final AcpSessionReferenceView reference;
  @override
  bool operator ==(Object other) =>
      other is AcpAgentBackendView && reference == other.reference;
  @override
  int get hashCode => Object.hash(runtimeType, reference);
}

enum AcpDirectoryActivity { running, waitingInteraction, parked, cancelling }

/// 会话目录行：typed 身份四元组加目录事实，是 root/child 与成员归属的唯一判据。
///
/// `parentAgentId == null` 即 root 行；child 行的 `sessionId` 指向所属会话，
/// 不从 Thread 快照或 ID 形状推导归属。
class SessionDirectoryRow {
  const SessionDirectoryRow({
    required this.sessionId,
    required this.agentId,
    this.parentAgentId,
    required this.threadId,
    required this.workspaceId,
    required this.title,
    required this.mode,
    required this.delegationMode,
    required this.delegationPreference,
    this.workspaceMode = ThreadWorkspaceMode.local,
    required this.workspacePath,
    this.role = 'planner',
    required this.backend,
    this.acpActivity,
    this.createdAt,
    required this.updatedAt,
    this.lastUserMessageAt,
    this.archived = false,
  });

  final String sessionId;
  final String agentId;
  final String? parentAgentId;
  final String threadId;
  final String workspaceId;
  final String title;
  final ThreadModeId? mode;
  final DelegationMode delegationMode;
  final DelegationPreference delegationPreference;

  /// Canonical 会话工作区模式，只读来自目录事实。
  final ThreadWorkspaceMode workspaceMode;

  /// Canonical 会话工作区地址；`local` 为项目目录，`worktree` 为工作树路径。
  final String workspacePath;

  /// 成员定义 ID：root 为内置根定义，child 为冻结 Profile ID。
  final String role;

  final AgentBackendView backend;
  final AcpDirectoryActivity? acpActivity;
  final DateTime? createdAt;
  final DateTime updatedAt;

  /// 服务端最近一次成功受理用户消息的时间；null 表示尚未有已受理用户消息。
  final DateTime? lastUserMessageAt;
  final bool archived;

  bool get isRootRow => parentAgentId == null;

  bool get isChildRow => parentAgentId != null;

  /// ACP 对端引用没有 Native 模型路由。
  NewThreadModelRoute? get frozenModel => switch (backend) {
    NativeAgentBackendView(:final config) => config.route,
    AcpAgentBackendView() => null,
  };

  DateTime get effectiveCreatedAt => createdAt ?? updatedAt;

  /// 会话目录排序键：最近用户消息时间，缺失时回落到创建时间（design/19 §19.1）。
  DateTime get directorySortTime => lastUserMessageAt ?? effectiveCreatedAt;

  /// 会话目录的 canonical 降序比较器：目录排序键降序，同秒按行 ID 降序破平。
  static int compareDirectoryOrder(
    SessionDirectoryRow a,
    SessionDirectoryRow b,
  ) {
    final time = b.directorySortTime.compareTo(a.directorySortTime);
    return time != 0 ? time : b.threadId.compareTo(a.threadId);
  }

  SessionDirectoryRow copyWith({
    String? sessionId,
    String? agentId,
    Object? parentAgentId = _rowUnchanged,
    String? threadId,
    String? workspaceId,
    String? title,
    Object? mode = _rowUnchanged,
    DateTime? createdAt,
    DateTime? lastUserMessageAt,
    DateTime? updatedAt,
    String? role,
    AgentBackendView? backend,
    Object? acpActivity = _rowUnchanged,
    bool? archived,
    String? workspacePath,
  }) {
    return SessionDirectoryRow(
      sessionId: sessionId ?? this.sessionId,
      agentId: agentId ?? this.agentId,
      parentAgentId: identical(parentAgentId, _rowUnchanged)
          ? this.parentAgentId
          : parentAgentId as String?,
      threadId: threadId ?? this.threadId,
      workspaceId: workspaceId ?? this.workspaceId,
      title: title ?? this.title,
      mode: identical(mode, _rowUnchanged) ? this.mode : mode as ThreadModeId?,
      delegationMode: delegationMode,
      delegationPreference: delegationPreference,
      workspaceMode: workspaceMode,
      workspacePath: workspacePath ?? this.workspacePath,
      role: role ?? this.role,
      backend: backend ?? this.backend,
      acpActivity: identical(acpActivity, _rowUnchanged)
          ? this.acpActivity
          : acpActivity as AcpDirectoryActivity?,
      createdAt: createdAt ?? this.createdAt,
      updatedAt: updatedAt ?? this.updatedAt,
      lastUserMessageAt: lastUserMessageAt ?? this.lastUserMessageAt,
      archived: archived ?? this.archived,
    );
  }
}

/// Native 执行域的 Thread 投影（会话快照/创建回执仍用它）。
///
/// 它是执行事实，不承担目录身份：root/child 判定、成员归属与会话归属一律读
/// [SessionDirectoryRow] 或智能体目录的 `sessionId`/`parentAgentId`。
class StudioThread {
  const StudioThread({
    required this.id,
    required this.workspaceId,
    required this.title,
    required this.mode,
    required this.delegationMode,
    required this.delegationPreference,
    this.frozenModel,
    required this.updatedAt,
    this.createdAt,
    this.lastUserMessageAt,
    this.parentThreadId,
    this.rootThreadId = '',
    this.agentPath = '',
    this.role = 'planner',
    this.status = ThreadStatusView.idle,
    this.archived = false,
    this.workspaceMode = ThreadWorkspaceMode.local,
    required this.workspacePath,
  });

  final String id;
  final String workspaceId;
  final String title;
  final ThreadModeId? mode;
  final DelegationMode delegationMode;
  final DelegationPreference delegationPreference;
  final NewThreadModelRoute? frozenModel;
  final DateTime? createdAt;
  final DateTime updatedAt;

  /// 服务端最近一次成功受理用户消息的时间；null 表示尚未有已受理用户消息。
  ///
  /// 只由成功受理推进；模型回复、工具、运行状态、标题与配置更新不改变它。
  final DateTime? lastUserMessageAt;
  final String? parentThreadId;
  final String rootThreadId;
  final String agentPath;
  final String role;
  final ThreadStatusView status;
  final bool archived;

  /// Canonical 会话工作区模式，只读来自 Thread 目录事实。
  final ThreadWorkspaceMode workspaceMode;

  /// Canonical 会话工作区地址；`local` 为项目目录，`worktree` 为工作树路径。
  ///
  /// 唯一决定会话级外部「打开工作区」入口（VS Code、Zed 与终端）的打开目标，
  /// GUI 不推导工作树布局。
  final String workspacePath;

  /// Native 执行投影自带的父子链接；只作执行事实展示，不用于成员归属判定。
  bool get isRoot => parentThreadId == null;

  bool get isAgent => parentThreadId != null;

  /// The former planner child role is retained for history, never execution.
  bool get isRetiredAgent => isAgent && isRetiredAgentRole(role);

  DateTime get effectiveCreatedAt => createdAt ?? updatedAt;

  StudioThread copyWith({
    String? title,
    Object? mode = _rowUnchanged,
    DateTime? createdAt,
    DateTime? lastUserMessageAt,
    DateTime? updatedAt,
    String? parentThreadId,
    String? rootThreadId,
    String? agentPath,
    String? role,
    ThreadStatusView? status,
    bool? archived,
    ThreadWorkspaceMode? workspaceMode,
    String? workspacePath,
  }) {
    return StudioThread(
      id: id,
      workspaceId: workspaceId,
      title: title ?? this.title,
      mode: identical(mode, _rowUnchanged) ? this.mode : mode as ThreadModeId?,
      delegationMode: delegationMode,
      delegationPreference: delegationPreference,
      frozenModel: frozenModel,
      createdAt: createdAt ?? this.createdAt,
      lastUserMessageAt: lastUserMessageAt ?? this.lastUserMessageAt,
      updatedAt: updatedAt ?? this.updatedAt,
      parentThreadId: parentThreadId ?? this.parentThreadId,
      rootThreadId: rootThreadId ?? this.rootThreadId,
      agentPath: agentPath ?? this.agentPath,
      role: role ?? this.role,
      status: status ?? this.status,
      archived: archived ?? this.archived,
      workspaceMode: workspaceMode ?? this.workspaceMode,
      workspacePath: workspacePath ?? this.workspacePath,
    );
  }
}

/// Bootstrap 的原始传输页；不注入或归约到 scoped 目录观察。
class ThreadDirectoryPage {
  const ThreadDirectoryPage({
    required this.rows,
    this.nextCursor,
    this.revision = 0,
  });

  final List<SessionDirectoryRow> rows;
  final String? nextCursor;
  final int revision;

  bool get hasMore => nextCursor != null;
}

final class DirectoryWindow {
  DirectoryWindow({this.before, this.limit = 20}) {
    if (limit < 1 || limit > maxLimit) {
      throw ArgumentError.value(
        limit,
        'limit',
        'must be between 1 and $maxLimit',
      );
    }
  }

  static const int maxLimit = 100;
  static const int maxFrameBytes = 256 * 1024;

  final String? before;
  final int limit;

  @override
  bool operator ==(Object other) =>
      other is DirectoryWindow &&
      before == other.before &&
      limit == other.limit;

  @override
  int get hashCode => Object.hash(before, limit);
}

final class DesktopActivity {
  const DesktopActivity({
    required this.hasWork,
    required this.interactionWatermark,
  }) : assert(interactionWatermark >= 0);

  final bool hasWork;

  /// Counts new human requests within this cut's owner epoch.
  final int interactionWatermark;
}

final class ThreadDirectoryFrame {
  ThreadDirectoryFrame({
    required this.query,
    required this.window,
    required this.stamp,
    required List<String> threadIds,
    List<String> workspaceIds = const [],
    this.nextCursor,
    this.desktopActivity,
  }) : threadIds = List.unmodifiable(threadIds),
       workspaceIds = List.unmodifiable(workspaceIds) {
    if (stamp.resourceKey != query.resourceKey) {
      throw ArgumentError.value(stamp.resourceKey, 'stamp.resourceKey');
    }
    if (query.desktopActivityOnly
        ? (desktopActivity == null ||
              desktopActivity!.interactionWatermark < 0 ||
              threadIds.isNotEmpty ||
              workspaceIds.isNotEmpty ||
              nextCursor != null ||
              window.limit != 1 ||
              window.before != null)
        : desktopActivity != null) {
      throw ArgumentError(
        'Desktop activity requires one unpaginated, rowless cut',
      );
    }
    if (query.groupByWorkspace
        ? threadIds.isNotEmpty
        : workspaceIds.isNotEmpty) {
      throw ArgumentError('Directory identities must match the grouping');
    }
    final ids = query.groupByWorkspace ? this.workspaceIds : this.threadIds;
    if (ids.any((id) => id.isEmpty) ||
        ids.toSet().length != ids.length ||
        ids.length > window.limit) {
      throw ArgumentError.value(
        ids,
        'ids',
        'Directory identities must be nonempty, unique and within the window',
      );
    }
  }

  final DirectoryQuery query;
  final DirectoryWindow window;
  final ResourceStamp stamp;
  final List<String> threadIds;
  final List<String> workspaceIds;
  final String? nextCursor;
  final DesktopActivity? desktopActivity;
}

final class ThreadMetadataFrame {
  ThreadMetadataFrame({
    required this.threadId,
    required this.stamp,
    required this.row,
    this.rootThreadId,
  }) {
    if (stamp.resourceKey != 'thread-directory') {
      throw ArgumentError.value(stamp.resourceKey, 'stamp.resourceKey');
    }
    if (row != null && row!.threadId != threadId) {
      throw ArgumentError.value(row!.threadId, 'row.threadId');
    }
  }

  final String threadId;
  final ResourceStamp stamp;
  final SessionDirectoryRow? row;

  /// Root Thread from the same directory index cut as [row].
  final String? rootThreadId;
}

/// 关机阶段的只读分类；canonical 状态由 [StudioShutdownProgress] 的 sealed variant 表达。
enum StudioShutdownPhase {
  stoppingSubscriptions,
  cancellingTurns,
  flushingPersistence,
  stoppingAgents,
  stoppingMcp,
  stoppingLsp,
  closingStores,
  stopped;

  int get index1 => index + 1;
}

/// 一次关机进度的 canonical 状态；仅持久化刷新状态承载 pending commit 数。
sealed class StudioShutdownProgress {
  const StudioShutdownProgress();

  StudioShutdownPhase get phase => switch (this) {
    StoppingSubscriptionsProgress() =>
      StudioShutdownPhase.stoppingSubscriptions,
    CancellingTurnsProgress() => StudioShutdownPhase.cancellingTurns,
    FlushingPersistenceProgress() => StudioShutdownPhase.flushingPersistence,
    StoppingAgentsProgress() => StudioShutdownPhase.stoppingAgents,
    StoppingMcpProgress() => StudioShutdownPhase.stoppingMcp,
    StoppingLspProgress() => StudioShutdownPhase.stoppingLsp,
    ClosingStoresProgress() => StudioShutdownPhase.closingStores,
    StoppedProgress() => StudioShutdownPhase.stopped,
  };
}

final class StoppingSubscriptionsProgress extends StudioShutdownProgress {
  const StoppingSubscriptionsProgress();
}

final class CancellingTurnsProgress extends StudioShutdownProgress {
  const CancellingTurnsProgress();
}

final class FlushingPersistenceProgress extends StudioShutdownProgress {
  const FlushingPersistenceProgress({required this.pendingCommits});

  final int pendingCommits;
}

final class StoppingAgentsProgress extends StudioShutdownProgress {
  const StoppingAgentsProgress();
}

final class StoppingMcpProgress extends StudioShutdownProgress {
  const StoppingMcpProgress();
}

final class StoppingLspProgress extends StudioShutdownProgress {
  const StoppingLspProgress();
}

final class ClosingStoresProgress extends StudioShutdownProgress {
  const ClosingStoresProgress();
}

final class StoppedProgress extends StudioShutdownProgress {
  const StoppedProgress();
}

enum DirectoryFilter { all, running, attention }

class DirectoryQuery {
  const DirectoryQuery({
    this.workspaceId,
    this.search,
    this.archived = false,
    this.filter = DirectoryFilter.all,
    this.groupByWorkspace = false,
  }) : threadIds = null,
       excludedThreadIds = const [],
       pinnedWorkspaceIds = const [],
       desktopActivityOnly = false;

  /// Fixed app-wide observation independent of all list demands.
  const DirectoryQuery.desktopActivity()
    : workspaceId = null,
      search = null,
      archived = false,
      filter = DirectoryFilter.all,
      groupByWorkspace = false,
      pinnedWorkspaceIds = const [],
      threadIds = null,
      excludedThreadIds = const [],
      desktopActivityOnly = true;

  factory DirectoryQuery.withThreadIds({
    String? workspaceId,
    String? search,
    bool archived = false,
    DirectoryFilter filter = DirectoryFilter.all,
    bool groupByWorkspace = false,
    Iterable<String>? threadIds,
    Iterable<String> excludedThreadIds = const [],
    Iterable<String> pinnedWorkspaceIds = const [],
  }) {
    return DirectoryQuery._(
      workspaceId: workspaceId,
      search: search,
      archived: archived,
      filter: filter,
      groupByWorkspace: groupByWorkspace,
      pinnedWorkspaceIds: _normalizeDirectoryIds(
        pinnedWorkspaceIds,
        'pinnedWorkspaceIds',
      ),
      threadIds: threadIds == null
          ? null
          : _normalizeDirectoryIds(threadIds, 'threadIds'),
      excludedThreadIds: _normalizeDirectoryIds(
        excludedThreadIds,
        'excludedThreadIds',
      ),
    );
  }

  const DirectoryQuery._({
    this.workspaceId,
    this.search,
    required this.archived,
    required this.filter,
    required this.groupByWorkspace,
    required this.pinnedWorkspaceIds,
    required this.threadIds,
    required this.excludedThreadIds,
  }) : desktopActivityOnly = false;

  static const int maxIdFilterItems = 64;

  final String? workspaceId;
  final String? search;
  final bool archived;
  final DirectoryFilter filter;
  final bool groupByWorkspace;
  final List<String> pinnedWorkspaceIds;
  final List<String>? threadIds;
  final List<String> excludedThreadIds;
  final bool desktopActivityOnly;

  String get resourceKey =>
      desktopActivityOnly ? 'desktop-activity' : 'thread-directory';

  @override
  bool operator ==(Object other) =>
      other is DirectoryQuery &&
      workspaceId == other.workspaceId &&
      search == other.search &&
      archived == other.archived &&
      filter == other.filter &&
      groupByWorkspace == other.groupByWorkspace &&
      desktopActivityOnly == other.desktopActivityOnly &&
      _stringListsEqual(pinnedWorkspaceIds, other.pinnedWorkspaceIds) &&
      _stringListsEqual(threadIds, other.threadIds) &&
      _stringListsEqual(excludedThreadIds, other.excludedThreadIds);

  @override
  int get hashCode => Object.hash(
    workspaceId,
    search,
    archived,
    filter,
    groupByWorkspace,
    desktopActivityOnly,
    Object.hashAll(pinnedWorkspaceIds),
    threadIds == null,
    Object.hashAll(threadIds ?? const <String>[]),
    Object.hashAll(excludedThreadIds),
  );
}

List<String> _normalizeDirectoryIds(
  Iterable<String> source,
  String argumentName,
) {
  final ids = List<String>.of(source);
  if (ids.length > DirectoryQuery.maxIdFilterItems ||
      ids.any((id) => id.trim().isEmpty)) {
    throw ArgumentError.value(
      source,
      argumentName,
      'requires at most 64 nonempty identities',
    );
  }
  ids.sort();
  return List.unmodifiable(ids.toSet());
}

bool _stringListsEqual(List<String>? left, List<String>? right) {
  if (identical(left, right)) return true;
  if (left == null || right == null || left.length != right.length) {
    return false;
  }
  for (var index = 0; index < left.length; index += 1) {
    if (left[index] != right[index]) return false;
  }
  return true;
}
