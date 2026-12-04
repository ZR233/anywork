import 'dart:io';

import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/drafts_ports.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

import 'support/production_studio_harness.dart';

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  testWidgets('real Native model sends the persisted draft in a worktree', (
    tester,
  ) async {
    final environment = Platform.environment;
    if (environment['ANYWORK_DRAFT_NATIVE_LIVE'] != '1') return;
    final projectPath = environment['ANYWORK_DRAFT_NATIVE_PROJECT']!;
    final account = environment['ANYWORK_DRAFT_NATIVE_ACCOUNT']!;
    const model = 'gpt-6-luna';
    const effort = 'medium';
    final harness = await ProductionStudioHarness.start(
      binding: binding,
      artifactsEnvironmentVariable: 'ANYWORK_DRAFT_NATIVE_ARTIFACTS',
    );
    Future<void>? closing;
    Future<void> close() => closing ??= harness.close();
    addTearDown(close);
    final scene = await harness.mount(tester);
    addTearDown(scene.dispose);
    final client = harness.graph.client;
    final project = await harness.openProject(scene, projectPath);
    final owner = client.drafts.startDraft;
    await owner.open(project.id);
    final transport = client.transport as SessionDraftTransport;
    final draft = await transport.openSessionDraft();
    final metadata = client.threadDirectory.observeThread(draft.threadId);
    addTearDown(metadata.release);
    await scene.until(
      () => metadata.state.value.frame != null,
      'draft identity has a directory observation',
    );
    expect(metadata.state.value.frame!.row, isNull);
    await scene.until(
      () => client.modelAccounts.any(
        (entry) =>
            entry.id == account &&
            entry.models.any(
              (entry) =>
                  entry.modelId == model &&
                  entry.enabled &&
                  entry.reasoningEfforts.contains(effort),
            ),
      ),
      'the account declares the selected GPT-6 Luna reasoning effort',
      timeout: const Duration(seconds: 60),
    );
    owner.setModelIntent(ThreadModeId.auto, account, model);
    owner.setEffortIntent(ThreadModeId.auto, effort);
    owner.setWorkspaceMode(project.id, ThreadWorkspaceMode.worktree);
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      '用一句中文描写绝地武士点亮发光武器的场景，写出武器的标准中文名称。不使用工具。',
    );
    await tester.pumpAndSettle();
    await scene.capture('native-luna-draft');
    await tester.tap(find.byKey(StudioDriverKeys.composerSubmit));
    await scene.until(
      () => client.selection.state.selectedThreadId == draft.threadId,
      'first Native input published the original thread',
      timeout: const Duration(seconds: 120),
    );
    await scene.until(
      () => find.textContaining('光剑', findRichText: true).evaluate().isNotEmpty,
      'real GPT-6 Luna response is visible',
      timeout: const Duration(seconds: 120),
    );
    final row = metadata.state.value.frame!.row!;
    expect(row.threadId, draft.threadId);
    expect(row.sessionId, draft.sessionId);
    expect(row.agentId, draft.agentId);
    expect(row.workspaceMode, ThreadWorkspaceMode.worktree);
    expect(row.workspacePath, isNot(projectPath));
    expect(await Directory(row.workspacePath).exists(), isTrue);
    await scene.capture('native-luna-lightsaber');
    final session = client.conversations.session(draft.threadId);
    bool completedNormally() => switch (session.state.lastTurn?.state) {
      CompletedStudioTurnState(completion: StudioTurnCompletion.normal) => true,
      _ => false,
    };
    await scene.until(
      () => completedNormally() && session.state.modelRoute?.available == true,
      'the first input finishes and the saved route remains available',
      timeout: const Duration(seconds: 120),
    );
    await scene.capture('native-luna-complete');
    final firstTurnId = session.state.lastTurn!.turnId;
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      '请用一句话描述光剑的颜色。',
    );
    await scene.until(
      () => find.byKey(StudioDriverKeys.composerSubmit).evaluate().isNotEmpty,
      'the composer enables sending after the second input is entered',
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerSubmit));
    await scene.until(
      () =>
          session.state.lastTurn?.turnId != firstTurnId && completedNormally(),
      'the same conversation finishes a subsequent input',
      timeout: const Duration(seconds: 120),
    );
    await metadata.release();
    await scene.dispose();
    await close();
  }, timeout: const Timeout(Duration(minutes: 12)));
}
