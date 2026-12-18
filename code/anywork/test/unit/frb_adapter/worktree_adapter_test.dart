import 'package:flutter_test/flutter_test.dart';
import 'package:anywork_client/studio_client.dart';

import '../../support/test_app_lifecycle.dart';

void main() {
  test('工作树端口区分「没有租约」与「未知项目」', () async {
    final transport = TestDemoStudioTransport();
    // 没有工作树租约的会话只报告其缺失事实，不伪造状态。
    expect(await transport.getThreadWorktreeStatus('unknown-thread'), isNull);
    expect(
      await transport.retryWorktreeMigration(
        ownerKind: WorktreeOwnerKind.session.id,
        ownerThreadId: 'unknown-thread',
      ),
      isNull,
    );
    // 未知项目与非法归属标签都由适配层显式拒绝。
    await expectLater(
      transport.listWorkspaceBranches('unknown-project'),
      throwsA(isA<StateError>()),
    );
    await expectLater(
      transport.retryWorktreeMigration(
        ownerKind: 'outside',
        ownerThreadId: 'unknown-thread',
      ),
      throwsA(isA<ArgumentError>()),
    );
  });
}
