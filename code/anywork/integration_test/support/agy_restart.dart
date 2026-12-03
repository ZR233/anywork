import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork_client/acp.dart' show AcpAccountIdentity;
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/drafts_ports.dart';
import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import 'agy_remote_workspace.dart';
import 'observed.dart';
import 'production_studio_harness.dart';

// Two separate test-project invocations, never two graphs in the same process.
// This manifest is only a correlation witness; directory rows remain canonical.
Future<void> runAgyRestart({
  required IntegrationTestWidgetsFlutterBinding binding,
  required WidgetTester tester,
}) async {
  final env = Platform.environment;
  String input(String key) {
    final value = env[key]?.trim();
    if (value == null || value.isEmpty) throw StateError('Supply $key');
    return value;
  }

  final phase = input('ANYWORK_AGY_RESTART_PHASE');
  if (!{'seed', 'continue'}.contains(phase) ||
      env['ANYWORK_AGY_MANAGED'] != '1' ||
      [
        'ANYWORK_AGY_COMMAND',
        'ANYWORK_AGY_ARGS',
        'ANYWORK_AGY_SSH_ALIAS',
        'ANYWORK_AGY_SSH_TARGET',
        'ANYWORK_AGY_LOAD_THREAD',
        'ANYWORK_AGY_LOAD_SESSION',
        'ANYWORK_AGY_TITLE_ONLY',
      ].any(env.containsKey)) {
    throw StateError('Restart requires exclusive local managed seed/continue');
  }
  final sandbox = await Directory(input('ANYWORK_AGY_SANDBOX'))
      .resolveSymbolicLinks();
  final home = await Directory(input('ANYWORK_HOME')).resolveSymbolicLinks();
  final projectPath = await Directory(input('ANYWORK_AGY_PROJECT'))
      .resolveSymbolicLinks();
  final artifacts = Directory(input('ANYWORK_AGY_ARTIFACTS'));
  final userHome = env['HOME'];
  if (userHome == null ||
      p.equals(home, await Directory(userHome).resolveSymbolicLinks()) ||
      !p.equals(home, p.join(sandbox, 'studio-home')) ||
      !p.equals(projectPath, p.join(sandbox, 'project')) ||
      !await Directory(p.join(home, 'studio', 'acp-servers')).exists() ||
      await File(p.join(projectPath, 'README.md')).readAsString() !=
          'Disposable ACP live acceptance workspace. No private data.\n') {
    throw StateError('Restart requires the disposable managed fixture');
  }
  if (await artifacts.exists() && !await artifacts.list().isEmpty) {
    throw StateError('Restart artifacts must be new and empty');
  }
  await artifacts.create(recursive: true);
  if (p.equals(sandbox, await artifacts.resolveSymbolicLinks()) ||
      p.isWithin(sandbox, await artifacts.resolveSymbolicLinks())) {
    throw StateError('Restart artifacts must resolve outside the sandbox');
  }
  final witness = File(p.join(sandbox, 'agy-restart-witness.json'));
  Map<String, dynamic>? previous;
  if (phase == 'seed') {
    expect(await witness.exists(), isFalse);
    expect(
      (await Directory(
        home,
      ).list().toList()).map((entry) => p.basename(entry.path)),
      everyElement('studio'),
    );
  } else {
    previous = jsonDecode(await witness.readAsString()) as Map<String, dynamic>;
    expect(previous['home'], home);
    expect(previous['project'], projectPath);
    expect(previous['harnessShutdownClean'], isTrue);
    expect(previous['guiPid'], isNot(pid));
    expect(await Directory(p.join(home, 'data')).exists(), isTrue);
  }
  final report = <String, Object?>{
    'kind': 'managed-agy-product-restart',
    'phase': phase,
    'guiPid': pid,
    'home': home,
    'project': projectPath,
    'promptCount': 0,
    'verdict': 'running',
    'faultCoverage': 'not requested; no isolated executable identity supplied',
    'nativeExitEvidence': 'separate test-project process/exit report required',
  };
  if (Platform.isLinux) {
    final gui = LinuxProcessIdentity.parse(
      await File('/proc/$pid/stat').readAsString(),
    );
    await gui.readExecutable();
    report['guiIdentity'] = gui.evidence;
  }
  Future<void> record(String stage) async {
    report['stage'] = stage;
    await File(p.join(artifacts.path, 'agy-restart-report.json')).writeAsString(
      const JsonEncoder.withIndent('  ').convert(report),
      flush: true,
    );
  }

  final harness = await ProductionStudioHarness.start(
    binding: binding,
    artifactsEnvironmentVariable: 'ANYWORK_AGY_ARTIFACTS',
  );
  Future<void>? shutdown;
  Future<void> close() => shutdown ??= harness.close();
  addTearDown(close);
  final scene = await harness.mount(tester);
  addTearDown(scene.dispose);
  final client = harness.graph.client;
  const accountId = 'agy-live-acceptance';
  const accountName = 'AGY live acceptance';
  late AcpConversationSession owner;
  late final String threadId;
  late final String remoteId;
  AgyLocalProcesses? processes;
  try {
    await record('production-shell-mounted');
    if (phase == 'seed') {
      final saved = await harness.graph.acp.save(
        const AcpAccountUpdateView(
          accountId: accountId,
          name: accountName,
          template: AcpProviderView.antigravity,
        ),
        expectedDocumentRevision: null,
      );
      expect(saved.failurePhase, isNull);
      await _requireManagedConnection(harness, scene, accountId);
      await record('managed-account-verified');
      final project = await harness.openProject(scene, projectPath);
      await scene.until(
        () => find.byType(StartModelSelectorView).evaluate().length == 1,
        'production model selector',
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
            client
                .drafts
                .startDraft
                .acpConfiguration
                .value
                ?.snapshot
                ?.accountId ==
            accountId,
        'managed account options available',
        timeout: const Duration(seconds: 120),
      );
      final draft = await (client.transport as SessionDraftTransport)
          .openSessionDraft();
      threadId = draft.threadId;
      expect(client.acpSessions.conversationForThread(threadId), isNull);
      await record('stable-draft-before-first-input');
      final prompt = _prompt('SEED');
      await tester.enterText(
        find.descendant(
          of: find.byType(AcpStartComposerView),
          matching: find.byType(TextField),
        ),
        prompt,
      );
      await tester.pump();
      await tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.startSubmit(project.id))),
      );
      report['promptCount'] = 1;
      owner = await _completed(scene, threadId, prompt, null, report);
      remoteId = owner.state.remoteSessionId!.value;
      report.addAll({'threadId': threadId, 'remoteSessionId': remoteId});
    } else {
      await _requireManagedConnection(harness, scene, accountId);
      await record('managed-account-verified');
      threadId = previous!['threadId'] as String;
      remoteId = previous['remoteSessionId'] as String;
      report.addAll({'threadId': threadId, 'remoteSessionId': remoteId});
      // Read persisted directory before selection can activate the original UI.
      final demand = client.threadDirectory.observeThread(threadId);
      try {
        await scene.until(
          () => demand.state.value.frame != null,
          'original thread directory',
        );
        final row = demand.state.value.frame!.row!;
        final reference = (row.backend as AcpAgentBackendView).reference;
        expect(row.archived, isFalse);
        expect(reference.accountId, accountId);
        expect(reference.acpSessionId, remoteId);
        expect(reference.cwd, previous['cwd']);
        expect(row.sessionId, previous['sessionId']);
        expect(row.agentId, previous['agentId']);
        final project = client.project.state.projects!.values.singleWhere(
          (project) => project.id == row.workspaceId,
        );
        expect(project.path, projectPath);
        expect(project.sshAlias, isNull);
      } finally {
        await demand.release();
      }
      await client.directoryCommands.selectThread(threadId);
      await scene.until(
        () => find.byType(AcpComposerConnector).evaluate().length == 1,
        'original production composer mounted',
        timeout: const Duration(seconds: 120),
      );
      expect(
        tester
            .widget<AcpComposerConnector>(find.byType(AcpComposerConnector))
            .threadId,
        threadId,
      );
      // Send is the recovery action, including failed lazy opens.
      owner = await _send(scene, threadId, _prompt('CONTINUE'), report);
    }
    expect(owner.state.target!.threadId, threadId);
    expect(owner.state.remoteSessionId!.value, remoteId);
    final demand = client.threadDirectory.observeThread(threadId);
    try {
      await scene.until(
        () => demand.state.value.frame?.row != null,
        'completed thread durable association',
      );
      final row = demand.state.value.frame!.row!;
      final reference = (row.backend as AcpAgentBackendView).reference;
      expect(reference.acpSessionId, remoteId);
      report.addAll({
        'threadId': threadId,
        'remoteSessionId': remoteId,
        'sessionId': row.sessionId,
        'agentId': row.agentId,
        'cwd': reference.cwd,
      });
    } finally {
      await demand.release();
    }
    if (phase == 'continue' && env.containsKey('ANYWORK_AGY_RESTART_EXE')) {
      final executable = await File(input('ANYWORK_AGY_RESTART_EXE'))
          .resolveSymbolicLinks();
      if (!Platform.isLinux ||
          !p.isWithin(p.join(home, 'studio'), executable)) {
        throw StateError(
          'Fault executable must be inside isolated managed home',
        );
      }
      final candidateProcesses = AgyLocalProcesses();
      LinuxProcessIdentity? child;
      try {
        child = await candidateProcesses.accountInstance(executable);
      } on StateError {
        report['faultCoverage'] =
            'gap: no uniquely verified direct managed child; no signal sent';
      }
      if (child != null) {
        processes = candidateProcesses;
        addTearDown(() async {
          await close();
          await candidateProcesses.verifyClosed();
        });
        expect(await child.readExecutable(), isTrue);
        expect(child.lastExecutable, executable);
        expect(child.parentPid, pid);
        report['faultTarget'] = child.evidence;
        var disconnected = false;
        final watch = owner.source.watch((state) {
          disconnected |= state.disconnected || state.observationEnded;
        });
        try {
          await record('isolated-child-verified-before-signal');
          expect(await Link('/proc/${child.pid}/exe').target(), executable);
          final current = LinuxProcessIdentity.parse(
            await File('/proc/${child.pid}/stat').readAsString(),
          );
          expect(child.sameProcess(current), isTrue);
          expect(current.parentPid, pid);
          expect(Process.killPid(child.pid, ProcessSignal.sigkill), isTrue);
          await scene.until(
            () => disconnected,
            'real original member disconnect',
          );
          owner = await _send(scene, threadId, _prompt('RECOVER'), report);
          expect(owner.state.remoteSessionId!.value, remoteId);
          await processes.capture(executable);
          report['faultCoverage'] = 'same remote session recovered by UI send';
        } finally {
          watch.cancel();
        }
      }
    }
    await record('prompts-completed-before-product-shutdown');
    // No closeMember: preserve membership for the next actual product launch.
    await close();
    report['harnessShutdownClean'] = true;
    if (processes != null) {
      await processes.verifyClosed();
      report['ownedProcessExitChecks'] = processes.exitEvidence;
    }
    report['verdict'] = 'phase-completed-native-exit-report-still-required';
    await record('normal-product-harness-shutdown');
    if (phase == 'seed') {
      await witness.writeAsString(jsonEncode(report), flush: true);
    }
  } catch (error) {
    report['verdict'] = 'failed';
    report['failureType'] = error.runtimeType.toString();
    if (error is AcpBusinessFailureView) {
      report['failureKind'] = error.kind.name;
      report['rpcCode'] = error.rpcCode;
    }
    await record('failed');
    rethrow;
  }
}

Future<void> _requireManagedConnection(
  ProductionStudioHarness harness,
  ProductionStudioScene scene,
  String accountId,
) async {
  final graph = harness.graph;
  final accounts = graph.accounts.observeSummaries();
  final authDemand = graph.acp.observeAuth();
  final identity = AcpAccountIdentity(accountId);
  try {
    await scene.until(
      () =>
          graph.accounts.state.value.account(identity)?.acpConnectionRevision !=
          null,
      'managed account appears in the directory',
    );
    final revision = graph.accounts.state.value
        .account(identity)!
        .acpConnectionRevision!;
    await (graph.client.transport as SessionDraftTransport)
        .readDraftAcpConfiguration(accountId, revision, refresh: true);
    await untilObserved(graph.acp.auth, (reading) {
      if (reading.failure case final failure?) throw failure;
      final account = reading.value?.account(
        accountId,
        connectionRevision: revision,
      );
      final auth = account?.state;
      if (auth is AcpRequiredState) {
        throw StateError('Managed ACP requires an explicit login');
      }
      if (account?.connection case AcpConnectionBlockedState(:final failure)) {
        throw StateError(
          'Managed ACP connection blocked: ${failure.code.name}',
        );
      }
      if (auth is AcpFailedState) {
        throw StateError(
          'Managed ACP authentication failed: ${auth.failure.code}',
        );
      }
      return account?.connection is AcpConnectionReadyState &&
          auth is AcpVerifiedState &&
          account?.activeOperation == null;
    }).timeout(const Duration(seconds: 90));
  } finally {
    await authDemand.release();
    await accounts.release();
  }
}

String _prompt(String phase) =>
    'Reply with exactly AGYRESTART${phase}OK and nothing else. '
    'Do not use tools, run commands, use the network, or read or write files.';

Future<AcpConversationSession> _send(
  ProductionStudioScene scene,
  String threadId,
  String prompt,
  Map<String, Object?> report,
) async {
  final previousRun = scene.graph.client.acpSessions
      .conversationForThread(threadId)
      ?.state
      .lastCompleted
      ?.run;
  await scene.tester.enterText(
    find.descendant(
      of: find.byType(AcpConversationComposerView),
      matching: find.byType(TextField),
    ),
    prompt,
  );
  final send = find.byKey(
    ValueKey(AcpViewKeyValues.composerPrimaryAction(threadId)),
  );
  final client = scene.graph.client;
  await scene.until(() {
    final conversation = client.acpSessions.conversationForThread(threadId);
    report['beforeSend'] = _connectionState(conversation?.state);
    return send.evaluate().length == 1 &&
        scene.tester.widget<IconButton>(send).onPressed != null &&
        find
            .descendant(
              of: send,
              matching: find.byIcon(Icons.arrow_upward_rounded),
            )
            .evaluate()
            .isNotEmpty;
  }, 'original ACP Send button available');
  await scene.tester.tap(send);
  report['promptCount'] = (report['promptCount']! as int) + 1;
  return _completed(scene, threadId, prompt, previousRun, report);
}

Future<AcpConversationSession> _completed(
  ProductionStudioScene scene,
  String threadId,
  String prompt,
  AcpRunIdView? previousRun,
  Map<String, Object?> report,
) async {
  AcpConversationSession? current() =>
      scene.graph.client.acpSessions.conversationForThread(threadId);
  final expected = prompt.split(' ')[3];
  String text(AcpConversationMessageItem item) => mapAcpMessageBlocks(
    item,
    itemId: 'restart',
  ).whereType<AcpTextBlockPresentation>().map((block) => block.text).join();
  await scene.until(
    () {
      final state = current()?.state;
      report['afterSend'] = _connectionState(state);
      final draft = scene.graph.client.drafts.composer(threadId).state;
      if (draft.error case final error? when !draft.isSubmissionPending) {
        throw error;
      }
      if (state == null) return false;
      if (state.pendingPermissions.isNotEmpty) {
        throw StateError('Synthetic text unexpectedly requested permissions');
      }
      return state.lastCompleted != null &&
          state.lastCompleted!.run != previousRun &&
          state.activeRun == null &&
          !state.sendPending;
    },
    'new synthetic prompt completes',
    timeout: const Duration(seconds: 120),
  );
  final state = current()!.state;
  expect(state.error, isNull);
  expect(state.observationGap, isNull);
  expect(state.disconnected || state.observationEnded, isFalse);
  expect(state.content.whereType<AcpConversationToolItem>(), isEmpty);
  expect(
    state.content.whereType<AcpConversationMessageItem>().where(
      (item) =>
          item.kind == AcpConversationMessageKind.user && text(item) == prompt,
    ),
    hasLength(1),
  );
  expect(
    state.content.whereType<AcpConversationMessageItem>().where(
      (item) =>
          item.kind == AcpConversationMessageKind.assistant &&
          text(item).trim() == expected,
    ),
    hasLength(1),
  );
  final completed = state.lastCompleted!;
  expect(completed.result, isA<AcpSuccessView<AcpPromptResponseView>>());
  final runs = report.putIfAbsent(
    'completedPrompts',
    () => <Object?>[],
  ) as List<Object?>;
  runs.add({
    'promptUtf16Length': prompt.length,
    'promptSha256': sha256.convert(utf8.encode(prompt)).toString(),
    'runInstance': completed.run.instance.toString(),
    'runSequence': completed.run.sequence.toString(),
    'completionSequence': completed.completionSequence.toString(),
    'exactSyntheticResponse': true,
  });
  return current()!;
}

Map<String, Object?> _connectionState(AcpConversationState? state) => {
  'ready': state?.ready,
  'openPending': state?.openPending,
  'disconnected': state?.disconnected,
  'observationEnded': state?.observationEnded,
  'observationGap': state?.observationGap?.name,
  'loadSession': state?.capabilities?.loadSession,
  'resumeSession': state?.capabilities?.resumeSession,
  'sendPending': state?.sendPending,
  'activeRun': state?.activeRun != null,
  'errorKind': switch (state?.error) {
    AcpBusinessFailureView(:final kind) => kind.name,
    final Object error => error.runtimeType.toString(),
    null => null,
  },
};
