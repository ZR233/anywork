import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

void main() {
  String commit(String seed) => seed.padRight(40, '0');

  test('仓库分支列表按值比较并暴露当前检出分支', () {
    final listing = RepositoryBranchListing(
      currentBranch: 'main',
      headCommit: commit('a'),
      branches: [
        BranchInfo(name: 'main', commit: commit('a'), isHead: true),
        BranchInfo(name: 'feature/demo', commit: commit('b'), isHead: false),
      ],
    );
    expect(listing.headBranch?.name, 'main');
    expect(
      listing,
      RepositoryBranchListing(
        currentBranch: 'main',
        headCommit: commit('a'),
        branches: [
          BranchInfo(name: 'main', commit: commit('a'), isHead: true),
          BranchInfo(name: 'feature/demo', commit: commit('b'), isHead: false),
        ],
      ),
    );
    expect(
      const RepositoryBranchListing(
        currentBranch: null,
        headCommit: null,
        branches: [],
      ).headBranch,
      isNull,
    );
  });

  test('工作树状态区分待迁移、可快照恢复与缺失', () {
    final status = ThreadWorktreeStatus(
      inspection: WorktreeInspection.missing,
      path: '/repo-worktrees/thread-1',
      repositoryRoot: '/repo',
      baseRef: 'feature/demo',
      baseCommit: commit('a'),
      headCommit: commit('b'),
      branchName: null,
      dirty: null,
      changedCount: null,
      hasSnapshot: true,
      migrationState: 'pendingLocalMove',
      state: 'preserved',
    );
    expect(status.isMissing, isTrue);
    expect(status.isAvailable, isFalse);
    expect(status.hasPendingMigration, isTrue);
    expect(status.canRestoreSnapshot, isTrue);
    expect(
      status,
      ThreadWorktreeStatus(
        inspection: WorktreeInspection.missing,
        path: '/repo-worktrees/thread-1',
        repositoryRoot: '/repo',
        baseRef: 'feature/demo',
        baseCommit: commit('a'),
        headCommit: commit('b'),
        branchName: null,
        dirty: null,
        changedCount: null,
        hasSnapshot: true,
        migrationState: 'pendingLocalMove',
        state: 'preserved',
      ),
    );
  });

  test('起始草稿的起始引用可被显式清空，其他编辑保留它', () {
    const project = StartSessionProjectDraft(
      workspaceMode: ThreadWorkspaceMode.worktree,
      worktreeBaseRef: 'feature/demo',
    );
    expect(project.copyWith(text: 'hello').worktreeBaseRef, 'feature/demo');
    expect(project.copyWith(worktreeBaseRef: null).worktreeBaseRef, isNull);
    expect(
      project.copyWith(workspaceMode: ThreadWorkspaceMode.local),
      isNot(project),
    );
    final draft = StartSessionDraft(project: project);
    expect(draft.worktreeBaseRef, 'feature/demo');
    expect(draft.forProject('project-1').worktreeBaseRef, 'feature/demo');
    expect(draft.forProject(null).worktreeBaseRef, isNull);
  });
}
