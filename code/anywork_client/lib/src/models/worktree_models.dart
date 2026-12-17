import 'collection_equality.dart';
import 'recovery_models.dart';

/// 一个本地分支及它指向的提交。
class BranchInfo {
  const BranchInfo({
    required this.name,
    required this.commit,
    required this.isHead,
  });

  final String name;
  final String commit;

  /// 仅当检出点 `HEAD` 正指向该分支时为真。
  final bool isHead;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is BranchInfo &&
          name == other.name &&
          commit == other.commit &&
          isHead == other.isHead;

  @override
  int get hashCode => Object.hash(name, commit, isHead);
}

/// 仓库的本地分支列表与当前检出点事实，一次读取得到。
class RepositoryBranchListing {
  const RepositoryBranchListing({
    required this.currentBranch,
    required this.headCommit,
    required this.branches,
  });

  /// 未诞生分支保留其名称；detached `HEAD` 时为 null。
  final String? currentBranch;

  /// `HEAD` 尚未诞生时为 null。
  final String? headCommit;

  final List<BranchInfo> branches;

  /// 当前检出点指向的分支；detached 或未诞生时为 null。
  BranchInfo? get headBranch {
    for (final branch in branches) {
      if (branch.isHead) return branch;
    }
    return null;
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is RepositoryBranchListing &&
          currentBranch == other.currentBranch &&
          headCommit == other.headCommit &&
          listEquals(branches, other.branches);

  @override
  int get hashCode =>
      Object.hash(currentBranch, headCommit, Object.hashAll(branches));
}

/// 单个会话工作树的当前状态：物理检查结论、Git 事实与归属迁移状态。
class ThreadWorktreeStatus {
  const ThreadWorktreeStatus({
    required this.inspection,
    required this.path,
    required this.repositoryRoot,
    this.baseRef,
    required this.baseCommit,
    this.headCommit,
    this.branchName,
    this.dirty,
    this.changedCount,
    required this.hasSnapshot,
    required this.migrationState,
    required this.state,
  });

  /// 受管路径的物理检查结论；缺失或身份不符不代表租约事实丢失。
  final WorktreeInspection inspection;
  final String path;
  final String repositoryRoot;

  /// 创建时选择的起始分支或引用；null 表示当时使用仓库 `HEAD`。
  final String? baseRef;

  /// 创建时冻结的起始提交。
  final String baseCommit;

  /// 最近记录到的 `HEAD` 提交。
  final String? headCommit;

  /// 当前检出或归档前的具名分支；detached 时为 null。
  final String? branchName;

  /// 仅当能够确认检出点状态时给出。
  final bool? dirty;

  /// 已修改、未跟踪文件数量（不含忽略内容）。
  final int? changedCount;

  /// 主仓库是否保留该会话的归档恢复快照引用。
  final bool hasSnapshot;

  /// 旧工作树池的一次性位置迁移状态标签（如 `none`、`pendingLocalMove`）。
  final String migrationState;

  /// 租约状态标签，便于界面区分活动、已保留与已清理。
  final String state;

  bool get isAvailable => inspection == WorktreeInspection.available;
  bool get isMissing => inspection == WorktreeInspection.missing;

  /// 该工作树仍待或已失败于一次性位置迁移。
  bool get hasPendingMigration => migrationState != 'none';

  /// 归档恢复快照可用于重建缺失的工作树。
  bool get canRestoreSnapshot => hasSnapshot && isMissing;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is ThreadWorktreeStatus &&
          inspection == other.inspection &&
          path == other.path &&
          repositoryRoot == other.repositoryRoot &&
          baseRef == other.baseRef &&
          baseCommit == other.baseCommit &&
          headCommit == other.headCommit &&
          branchName == other.branchName &&
          dirty == other.dirty &&
          changedCount == other.changedCount &&
          hasSnapshot == other.hasSnapshot &&
          migrationState == other.migrationState &&
          state == other.state;

  @override
  int get hashCode => Object.hash(
    inspection,
    path,
    repositoryRoot,
    baseRef,
    baseCommit,
    headCommit,
    branchName,
    dirty,
    changedCount,
    hasSnapshot,
    migrationState,
    state,
  );
}
