import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/features/agent_info/views/agent_info_panel_view.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/drafts_ports.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import 'support/presentation_capture.dart';
import 'support/production_studio_harness.dart';

String _required(String name) {
  final value = Platform.environment[name]?.trim();
  if (value == null || value.isEmpty) throw StateError('Supply $name');
  return value;
}

void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  WidgetController.hitTestWarningShouldBeFatal = true;
  testWidgets('real desktop displays and resolves an ACP parked wait', (
    tester,
  ) async {
    final sandbox = await Directory(_required('ANYWORK_ACP_DESKTOP_SANDBOX'))
        .resolveSymbolicLinks();
    final home = await Directory(_required('ANYWORK_HOME'))
        .resolveSymbolicLinks();
    final project = await Directory(p.join(sandbox, 'project'))
        .resolveSymbolicLinks();
    expect(home, p.join(sandbox, 'studio-home'));
    expect(project, p.join(sandbox, 'project'));
    final child = Platform.environment['ANYWORK_ACP_DESKTOP_CHILD'] == '1';
    final allowedHomeEntries = {
      'studio',
      if (child) ...{'acp', 'agents'},
    };
    final homeEntries = await Directory(home).list(followLinks: false).toList();
    for (final entry in homeEntries) {
      expect(entry, isA<Directory>());
      expect(allowedHomeEntries, contains(p.basename(entry.path)));
      expect(p.isWithin(home, await entry.resolveSymbolicLinks()), isTrue);
    }
    if (child) {
      for (final path in [
        'acp/desktop-acp-wait-child.toml',
        'agents/acp-live-fixture-child-profile.toml',
      ]) {
        final setup = File(p.join(home, path));
        expect(await setup.resolveSymbolicLinks(), setup.path);
        final directory = setup.parent;
        expect(
          (await directory.list(followLinks: false).toList()).map(
            (e) => e.path,
          ),
          [setup.path],
        );
      }
    }
    final command = _required('ANYWORK_ACP_DESKTOP_PEER');
    expect(
      p.isWithin(sandbox, await File(command).resolveSymbolicLinks()),
      isTrue,
    );
    final stop = Platform.environment['ANYWORK_ACP_DESKTOP_STOP'] == '1';
    final scenario = _required('ANYWORK_ACP_DESKTOP_SCENARIO');
    final workerFile = _required('ANYWORK_ACP_DESKTOP_WORKER_OUTPUT');
    final resultFile = _required('ANYWORK_ACP_DESKTOP_RESULT');
    for (final name in [workerFile, resultFile]) {
      expect(name, matches(RegExp(r'^[a-z][a-z0-9-]*\.txt$')));
    }

    final harness = await ProductionStudioHarness.start(
      binding: binding,
      artifactsEnvironmentVariable: 'ANYWORK_ACP_DESKTOP_ARTIFACTS',
    );
    Future<void>? shutdown;
    Future<void> closeHarness() => shutdown ??= harness.close();
    addTearDown(closeHarness);
    final scene = await harness.mount(tester);
    addTearDown(scene.dispose);
    await configurePresentationWindow(tester, requireNativeResize: true);
    final graph = harness.graph;
    final accounts = graph.accounts.observeSummaries();
    addTearDown(accounts.release);
    const accountId = 'desktop-acp-wait-fixture';
    const accountName = 'ACP wait fixture';
    final saved = await graph.acp.save(
      AcpAccountUpdateView(
        accountId: accountId,
        name: accountName,
        command: command,
      ),
      expectedDocumentRevision: null,
    );
    expect(saved.failurePhase, isNull);
    const identity = AcpAccountIdentity(accountId);
    await scene.until(
      () =>
          graph.accounts.state.value.account(identity)?.acpConnectionRevision !=
          null,
      'isolated fixture account is visible',
    );
    final revision = graph.accounts.state.value
        .account(identity)!
        .acpConnectionRevision!;
    final draftTransport = graph.client.transport as SessionDraftTransport;
    await draftTransport.readDraftAcpConfiguration(accountId, revision);
    final workspace = await harness.openProject(scene, project);
    await scene.until(
      () => find.byType(StartModelSelectorView).evaluate().length == 1,
      'the production ACP model selector is visible',
    );
    await tester.tap(
      find.descendant(
        of: find.byType(StartModelSelectorView),
        matching: find.byType(TextButton),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text(accountName).last);
    await scene.until(
      () =>
          graph
                  .client
                  .drafts
                  .startDraft
                  .acpConfiguration
                  .value
                  ?.snapshot
                  ?.accountId ==
              accountId &&
          find.byType(AcpStartComposerView).evaluate().length == 1,
      'fixture ACP selected',
    );

    await tester.enterText(
      find.descendant(
        of: find.byType(AcpStartComposerView),
        matching: find.byType(TextField),
      ),
      '[[acp-live-scenario:$scenario]]\nPark for the controlled fixture target.',
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.startSubmit(workspace.id))),
    );
    if (child) {
      // The deterministic peer publishes the actual returned child runRef
      // once dispatch was accepted. Keep that child held until after park.
      final barrier = File(p.join(project, 'dispatch-barrier.json'));
      await scene.until(
        barrier.existsSync,
        'the park child was accepted and is held',
      );
      final refs = jsonDecode(await barrier.readAsString());
      expect(
        refs,
        isA<List<dynamic>>().having((list) => list.length, 'size', 1),
      );
      expect((refs as List<dynamic>).single, startsWith('run.'));
      await File(p.join(project, 'release-dispatch')).writeAsString('release');
    }
    late String thread;
    await scene.until(() {
      final composer = find.byType(AcpComposerConnector);
      if (composer.evaluate().length != 1) return false;
      thread = tester.widget<AcpComposerConnector>(composer).threadId;
      final state = graph.client.acpSessions
          .conversationForThread(thread)
          ?.state;
      return state?.lastCompleted != null && state?.activeRun == null;
    }, 'original prompt ends normally before its target settles');
    final owner = graph.client.acpSessions.conversationForThread(thread)!;
    final origin = owner.state.lastCompleted!;
    expect(origin.localStop, isNull);
    expect(
      origin.result,
      isA<AcpSuccessView<AcpPromptResponseView>>().having(
        (result) => result.value.stopReason,
        'normal completion',
        AcpStopReasonView.endTurn,
      ),
    );

    final panelToggle = find.byKey(StudioDriverKeys.statusAgentInfoButton);
    await tester.tap(panelToggle);
    final l10n = tester.element(panelToggle).l10n;
    final panel = find.byType(AgentInfoPanelView);
    final stopAction = find.descendant(
      of: panel,
      matching: find.byTooltip(l10n.composerStop),
    );
    await scene.until(
      () => stopAction.evaluate().length == 1 && owner.state.activeRun == null,
      'waiting with an exact Stop action, not model generation',
    );
    final target = owner.state.target!;
    expect(
      (await graph.client.acpSessions.readAgentInfo(target)).connectionStatus,
      'parked',
    );
    final worker = File(p.join(project, workerFile));
    final result = File(p.join(project, resultFile));
    if (child) {
      expect(workerFile, 'child-done.txt');
      expect(resultFile, 'summary.txt');
      expect(_required('ANYWORK_ACP_DESKTOP_RELEASE'), 'release-child');
    }
    expect(await worker.exists(), isFalse);
    expect(await result.exists(), isFalse);
    await scene.capture(stop ? 'park-waiting-before-stop' : 'park-waiting');
    if (stop) {
      await tester.tap(stopAction);
      await scene.until(
        () =>
            stopAction.evaluate().isEmpty &&
            panel.evaluate().length == 1 &&
            tester.widget<AgentInfoPanelView>(panel).data != null,
        'the parked action was revoked and the panel refreshed',
      );
      expect(
        (await graph.client.acpSessions.readAgentInfo(target)).connectionStatus,
        'ready',
      );
    }

    // The isolated peer may release automatically or, for a held fixture, via a release file
    // under the project. In the stop case release only after the UI has observed revocation.
    if (Platform.environment['ANYWORK_ACP_DESKTOP_RELEASE'] case final name?) {
      expect(name, matches(RegExp(r'^[a-z][a-z0-9-]*$')));
      await File(p.join(project, name)).writeAsString('release');
    }
    await scene.until(
      () => worker.existsSync(),
      'the target completed after parking or revocation',
      timeout: const Duration(seconds: 90),
    );

    if (child) {
      final marker = await File(p.join(project, '.acp-live-marker-1'))
          .readAsString();
      expect(await worker.readAsString(), marker);
    }
    if (stop) {
      final until = DateTime.now().add(const Duration(seconds: 30));
      while (DateTime.now().isBefore(until)) {
        await tester.pump(const Duration(milliseconds: 50));
        expect(owner.state.activeRun, isNull);
        expect(owner.state.lastCompleted?.run, origin.run);
      }
      expect(await result.exists(), isFalse);
      await scene.capture('park-stopped-no-continuation');
    } else {
      await scene.until(
        () =>
            owner.state.lastCompleted?.run != origin.run && result.existsSync(),
        'host continuation finishes with the target result',
        timeout: const Duration(seconds: 90),
      );
      expect(
        owner.state.lastCompleted!.completionSequence,
        origin.completionSequence + BigInt.one,
      );
      expect(await result.readAsString(), await worker.readAsString());
      await scene.capture('park-continuation-completed');
    }
    await closeHarness();
  });
}
