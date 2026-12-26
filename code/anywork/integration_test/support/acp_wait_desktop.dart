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
import 'package:anywork/src/features/agent_info/views/subagent_list.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import 'presentation_capture.dart';
import 'production_studio_harness.dart';

String _required(String name) {
  final value = Platform.environment[name]?.trim();
  if (value == null || value.isEmpty) throw StateError('Supply $name');
  return value;
}

void runAcpWaitDesktop({required bool fiveChildren}) {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  WidgetController.hitTestWarningShouldBeFatal = true;
  testWidgets(
    fiveChildren
        ? 'real desktop waits for all five ACP children and displays their summary'
        : 'real desktop displays and resolves an ACP parked wait',
    (tester) async {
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
      final homeEntries = await Directory(home)
          .list(followLinks: false)
          .toList();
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
      if (fiveChildren) {
        expect(child && !stop, isTrue);
        expect(scenario, 'L3');
      }
      final workerFile = fiveChildren
          ? null
          : _required('ANYWORK_ACP_DESKTOP_WORKER_OUTPUT');
      final resultFile = fiveChildren
          ? null
          : _required('ANYWORK_ACP_DESKTOP_RESULT');
      for (final name in [workerFile, resultFile].nonNulls) {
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
            graph.accounts.state.value
                .account(identity)
                ?.acpConnectionRevision !=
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
        '[[acp-live-scenario:$scenario]]\n'
        '${fiveChildren ? 'Wait for all five children before summarizing their results.' : 'Park for the controlled fixture target.'}',
      );
      await tester.pumpAndSettle();
      await tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.startSubmit(workspace.id))),
      );
      if (fiveChildren) {
        final barrier = File(p.join(project, 'dispatch-barrier.json'));
        final composer = find.byType(AcpComposerConnector);
        addTearDown(() async {
          // Release blocked fixture peers on an assertion failure without
          // writing their result files or changing product shutdown.
          await File(p.join(project, 'abort-fixture')).writeAsString('abort');
        });
        late String thread;
        await scene.until(() {
          if (!barrier.existsSync() || composer.evaluate().length != 1) {
            return false;
          }
          thread = tester.widget<AcpComposerConnector>(composer).threadId;
          final state = graph.client.acpSessions
              .conversationForThread(thread)
              ?.state;
          return state?.activeRun != null;
        }, 'the five dispatches are accepted and the root run is observable');
        final owner = graph.client.acpSessions.conversationForThread(thread)!;
        final original = owner.state.activeRun;
        expect(original, isNotNull);
        expect(owner.state.lastCompleted, isNull);
        final refs = jsonDecode(await barrier.readAsString()) as List<dynamic>;
        expect(refs, hasLength(5));
        expect(refs, everyElement(startsWith('run.')));
        expect(refs.toSet(), hasLength(5));
        final files = [
          for (var index = 1; index <= 5; index++)
            File(p.join(project, 'child-$index.txt')),
        ];
        expect(files.any((file) => file.existsSync()), isFalse);
        final switcher = find.byKey(StudioDriverKeys.agentSwitcher);
        await scene.until(
          () => switcher.evaluate().length == 1,
          'the production member switcher is visible',
        );
        final memberCount = find.descendant(
          of: switcher,
          matching: find.text(
            tester.element(switcher).l10n.statusAgentsCount(6),
          ),
        );
        await scene.until(
          () => memberCount.evaluate().length == 1,
          'the production header lists the root and all five children',
        );
        await File(p.join(project, 'release-dispatch'))
            .writeAsString('release');
        await scene.until(
          files.first.existsSync,
          'a real child has finished, before the fifth child',
          timeout: const Duration(seconds: 60),
        );
        expect(files.last.existsSync(), isFalse);
        expect(owner.state.activeRun, original);
        expect(owner.state.lastCompleted, isNull);
        await tester.tap(switcher);
        await tester.pump(const Duration(milliseconds: 250));
        expect(files.last.existsSync(), isFalse);
        final list = find.byType(SubagentList);
        expect(tester.widget<SubagentList>(list).data.members, hasLength(6));
        expect(find.byType(AgentInfoPanelView), findsNothing);
        await scene.capture('l3-waiting-five-children');
        final member = tester
            .widget<SubagentList>(list)
            .data
            .members
            .firstWhere((row) => !row.current);
        await tester.tap(
          find.byKey(StudioDriverKeys.agentTaskSummary(member.threadId)),
        );
        final details = find.byType(AgentInfoPanelView);
        await scene.until(
          () =>
              details.evaluate().length == 1 &&
              tester.widget<AgentInfoPanelView>(details).data != null,
          'a member can be inspected without changing the conversation',
        );
        expect(graph.client.selection.state.selectedThreadId, thread);
        // Keep the host prompt and the local fixture path below the viewport.
        await configurePresentationWindow(
          tester,
          logicalHeight: 540,
          requireNativeResize: true,
        );
        await scene.capture('l3-member-details');
        final current = find.byKey(StudioDriverKeys.statusAgentInfoButton);
        await tester.tap(current);
        await scene.until(
          () =>
              details.evaluate().length == 1 &&
              tester.widget<AgentInfoPanelView>(details).data != null,
          'status bar opens the current agent directly',
        );
        expect(list, findsNothing);
        expect(graph.client.selection.state.selectedThreadId, thread);
        await scene.capture('l3-current-agent');
        await tester.tap(current);
        await configurePresentationWindow(tester, requireNativeResize: true);
        await scene.until(
          () =>
              owner.state.activeRun == null &&
              owner.state.lastCompleted != null,
          'the original prompt completes after the five reports',
          timeout: const Duration(seconds: 90),
        );
        final completed = owner.state.lastCompleted!;
        expect(completed.run, original);
        expect(completed.localStop, isNull);
        expect(
          completed.result,
          isA<AcpSuccessView<AcpPromptResponseView>>().having(
            (result) => result.value.stopReason,
            'normal completion',
            AcpStopReasonView.endTurn,
          ),
        );
        final markers = [
          for (var i = 0; i < files.length; i++)
            await File(p.join(project, '.acp-live-marker-${i + 1}'))
                .readAsString(),
        ];
        for (var i = 0; i < files.length; i++) {
          expect(await files[i].readAsString(), markers[i]);
        }
        final summary = find.textContaining(
          RegExp(
            r'ACPLIVE-L3-DONE[^\n]*' +
                markers.map(RegExp.escape).join(r'[^\n]*'),
          ),
          findRichText: true,
        );
        await scene.until(
          () => summary.evaluate().isNotEmpty,
          'the timeline displays all five real child markers in the summary',
        );
        await scene.capture('l3-completed-five-children');
        await closeHarness();
        return;
      }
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
        await File(p.join(project, 'release-dispatch'))
            .writeAsString('release');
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
        () =>
            stopAction.evaluate().length == 1 && owner.state.activeRun == null,
        'waiting with an exact Stop action, not model generation',
      );
      final target = owner.state.target!;
      expect(
        (await graph.client.acpSessions.readAgentInfo(target)).connectionStatus,
        'parked',
      );
      final worker = File(p.join(project, workerFile!));
      final result = File(p.join(project, resultFile!));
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
          (await graph.client.acpSessions.readAgentInfo(target))
              .connectionStatus,
          'ready',
        );
      }

      // The isolated peer may release automatically or, for a held fixture, via a release file
      // under the project. In the stop case release only after the UI has observed revocation.
      if (Platform.environment['ANYWORK_ACP_DESKTOP_RELEASE']
          case final name?) {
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
              owner.state.lastCompleted?.run != origin.run &&
              result.existsSync(),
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
    },
  );
}
