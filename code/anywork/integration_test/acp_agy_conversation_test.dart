import 'dart:convert';
import 'dart:io';

import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_content_view_model.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';
import 'package:anywork/src/features/settings/accounts/state/account_view_key_values.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_list_item.dart';
import 'package:anywork/src/features/settings/settings_section.dart'
    as settings;
import 'package:anywork/src/features/settings/statistics/state/statistics_view_state.dart'
    show StatisticsSection;
import 'package:anywork/src/features/settings/statistics/widgets/statistics_formatters.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/statistics.dart'
    show
        AgentKey,
        AgentStatisticsSnapshot,
        CompletedStatistics,
        ObservationUnit,
        StatisticsEvidence,
        StatisticsModelMatchState,
        StatisticsSample,
        StatisticsSource;
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/drafts_ports.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;

import 'support/agy_remote_workspace.dart';
import 'support/agy_host_evidence.dart';
import 'support/agy_host_programs.dart';
import 'support/agy_phase_runner.dart';
import 'support/agy_park_only.dart';
import 'support/agy_load_only.dart';
import 'support/agy_restart.dart';
import 'support/agy_title_only.dart';
import 'support/observed.dart';
import 'support/presentation_capture.dart';
import 'support/production_studio_harness.dart';

// Explicit live acceptance only. HOME is deliberately untouched: official agy
// owns authentication. The caller must provide an empty, disposable Studio home
// under ANYWORK_AGY_SANDBOX. A local project is under the same sandbox; the
// explicit SSH variant uses an independently provisioned remote fixture.
// Neither variant attempts login or writes SSH configuration.
void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  WidgetController.hitTestWarningShouldBeFatal = true;
  testWidgets(
    'logged-in agy through the complete production ACP conversation shell',
    (tester) async {
      if (Platform.environment['ANYWORK_AGY_LIVE'] != '1') {
        throw StateError('Explicit live opt-in requires ANYWORK_AGY_LIVE=1');
      }
      if (Platform.environment['ANYWORK_AGY_PROGRAM_REOPEN'] == '1') {
        await reopenAgyProgram(binding);
        return;
      }
      final parkOnly = Platform.environment['ANYWORK_AGY_PARK_ONLY'] == '1';
      if (parkOnly) {
        // Never silently select another live scenario when park was requested.
        requireAgyParkEnvironment(Platform.environment);
      }
      if (Platform.environment.containsKey('ANYWORK_AGY_RESTART_PHASE')) {
        await runAgyRestart(binding: binding, tester: tester);
        return;
      }
      if (Platform.environment['ANYWORK_AGY_USAGE_ONLY'] == '1') {
        await _verifyUsage(binding, tester);
        return;
      }
      final titleOnly = Platform.environment['ANYWORK_AGY_TITLE_ONLY'] == '1';
      final draftOnly = Platform.environment['ANYWORK_AGY_DRAFT_ONLY'] == '1';
      if (titleOnly &&
          (!Platform.isLinux ||
              Platform.environment['ANYWORK_AGY_MANAGED'] == '1' ||
              Platform.environment.containsKey('ANYWORK_AGY_SSH_ALIAS') ||
              Platform.environment.containsKey('ANYWORK_AGY_SSH_TARGET') ||
              Platform.environment.containsKey('ANYWORK_AGY_LOAD_THREAD') ||
              Platform.environment.containsKey('ANYWORK_AGY_LOAD_SESSION'))) {
        throw StateError('Title-only requires local, non-managed Linux New');
      }
      final load = AgyLoadRequest.fromEnvironment(Platform.environment);
      if (load != null) {
        await runAgyLoadOnly(binding: binding, request: load);
        return;
      }
      String requiredEnvironment(String name) {
        final value = Platform.environment[name]?.trim();
        if (value == null || value.isEmpty) throw StateError('Supply $name');
        return value;
      }

      final sandbox = await Directory(
        requiredEnvironment('ANYWORK_AGY_SANDBOX'),
      ).resolveSymbolicLinks();
      final home = await Directory(requiredEnvironment('ANYWORK_HOME'))
          .resolveSymbolicLinks();
      final remote = AgyRemoteWorkspace.fromEnvironment();
      final projectPath =
          remote?.path ??
          await Directory(requiredEnvironment('ANYWORK_AGY_PROJECT'))
              .resolveSymbolicLinks();
      expect(p.equals(home, p.join(sandbox, 'studio-home')), isTrue);
      if (remote == null) {
        expect(p.equals(projectPath, p.join(sandbox, 'project')), isTrue);
      }
      final existing = await Directory(home).list().toList();
      expect(
        existing.map((entry) => p.basename(entry.path)),
        everyElement('studio'),
      );
      expect(await Directory(p.join(home, 'data')).exists(), isFalse);
      expect(await File(p.join(home, 'config.toml')).exists(), isFalse);
      expect(await Directory(p.join(home, 'acp')).exists(), isFalse);
      if (remote == null) {
        expect(
          await File(p.join(projectPath, 'README.md')).readAsString(),
          'Disposable ACP live acceptance workspace. No private data.\n',
        );
      } else {
        await remote.verifyFixture();
      }
      // Managed acceptance uses the product template and a verified installation
      // prepared under this isolated home's studio directory, never a raw command.
      final managed = Platform.environment['ANYWORK_AGY_MANAGED'] == '1';
      final programOnly =
          Platform.environment['ANYWORK_AGY_PROGRAM_ONLY'] == '1';
      if (draftOnly &&
          (remote != null || managed || titleOnly || programOnly)) {
        throw StateError('Draft-only requires local, non-managed New');
      }
      if (programOnly && (remote != null || managed || titleOnly)) {
        throw StateError('Program acceptance requires local command ACP New');
      }
      final statisticsOnly =
          Platform.environment['ANYWORK_AGY_STATISTICS_ONLY'] == '1';
      final verifySpeed =
          remote == null &&
          (!managed || statisticsOnly) &&
          !titleOnly &&
          !draftOnly &&
          !programOnly &&
          !parkOnly;
      if (statisticsOnly && !verifySpeed) {
        throw StateError(
          'Statistics-only acceptance requires a local AGY conversation',
        );
      }
      if (remote != null && managed) {
        throw StateError(
          'Remote process evidence requires an explicit local '
          'ANYWORK_AGY_COMMAND; managed installation is a separate scenario',
        );
      }
      final command = managed
          ? null
          : requiredEnvironment('ANYWORK_AGY_COMMAND');
      List<String>? commandArgs;
      if (command != null) {
        expect(p.isAbsolute(command), isTrue);
        expect(await File(command).exists(), isTrue);
        final arguments = jsonDecode(
          Platform.environment['ANYWORK_AGY_ARGS'] ?? '["acp"]',
        ) as List<dynamic>;
        commandArgs = arguments.cast<String>();
        if (titleOnly || parkOnly) {
          // No login, permission bypass, alternate config or other CLI actions.
          expect(commandArgs, orderedEquals(['acp']));
        }
        if (remote != null) {
          expect(commandArgs.first, 'acp');
          expect(commandArgs, isNot(contains('--login')));
          expect(
            commandArgs,
            isNot(contains('--dangerously-skip-permissions')),
          );
        }
      }
      final harness = await ProductionStudioHarness.start(
        binding: binding,
        artifactsEnvironmentVariable: 'ANYWORK_AGY_ARTIFACTS',
      );
      Future<void>? shutdown;
      Future<void> closeHarness() => shutdown ??= harness.close();
      addTearDown(closeHarness);
      final scene = await harness.mount(tester);
      addTearDown(scene.dispose);
      final graph = harness.graph;
      final accounts = graph.accounts.observeSummaries();
      addTearDown(accounts.release);
      final evidence = titleOnly
          ? <String, Object?>{
              'kind': 'agy-title-only',
              'platform': Platform.operatingSystem,
              'startedUtc': DateTime.now().toUtc().toIso8601String(),
              'promptCount': 0,
              'verdict': 'running',
              'shutdown': 'notAttempted',
            }
          : <String, Object?>{
              'platform': Platform.operatingSystem,
              'launchKind': managed ? 'managedAntigravityTemplate' : 'agyCli',
              'workspaceKind': remote == null ? 'local' : 'ssh',
              if (remote != null) 'remoteProjectPath': remote.path,
              if (remote != null) 'sshAlias': remote.alias,
              'coverage': remote == null ? 'text-only conversation' : 'remote file/command/STDIN/cancel/ACP child/process closure',
              'verdict': 'running',
              'overallAcceptance':
                  'Native mixed-direction regression is separate',
              'guiPid': pid,
              'promptCount': 0,
              'permission': remote == null
                  ? 'not requested by the text-only prompt; not covered'
                  : 'no auto-approval; unexpected permission requests fail',
              'cancellation': remote == null
                  ? 'not attempted'
                  : 'pending evidence',
              'preparation':
                  'public Client save/openProject; all business controls UI',
            };
      Future<void> record(String stage) async {
        evidence['stage'] = stage;
        await File(p.join(harness.artifacts.path, 'agy-live-report.json'))
            .writeAsString(
              const JsonEncoder.withIndent('  ').convert(evidence),
              flush: true,
            );
        debugPrint('AGY_LIVE $stage');
      }

      await record('production-shell-mounted');
      if (remote != null) {
        await remote.verifyServer(await graph.client.remote.listSshServers());
      }
      if (!titleOnly) {
        evidence['geometry'] = await configurePresentationWindow(
          tester,
          logicalWidth: 1440,
          logicalHeight: 1000,
          // The local speed assertion uses the produced widget values and works
          // at the current viewport, including a native integration runner on Xvfb.
          requireNativeResize: !verifySpeed && !draftOnly,
        );
        await record('native-viewport-ready');
      }
      const serviceId = 'agy-live-acceptance';
      const serviceName = 'AGY live acceptance';
      const childProfileId = 'agy-live-acceptance-child';
      final saved = await graph.acp.save(
        AcpAccountUpdateView(
          accountId: serviceId,
          name: serviceName,
          template: managed ? AcpProviderView.antigravity : null,
          command: command,
          args: commandArgs,
        ),
        expectedDocumentRevision: null,
      );
      expect(saved.failurePhase, isNull);
      await record('isolated-account-save-returned');
      await scene.until(
        () => graph.accounts.state.value.accounts.any(
          (account) =>
              account.identity.accountId == serviceId &&
              account.acpEnabled == true,
        ),
        'saved isolated ACP definition is observed',
      );
      await record('isolated-account-directory-observed');
      if (remote != null) {
        // Isolated Studio configuration only, through the ordinary public
        // command also used by Settings. Never touch the operator's profiles.
        final profiles = graph.client.observe<AgentProfilesStateView>();
        try {
          await graph.client.settingsCommands.saveUserAgentProfile(
            const AgentProfileDraft(
              definition: AgentDefinitionView(
                definitionId: childProfileId,
                displayName: 'AGY acceptance child',
                description: 'Synthetic remote ACP collaboration acceptance',
                whenToUse: 'Only for the disposable live acceptance workspace',
                source: '',
                revision: '',
                contentHash: '',
              ),
              binding: AcpAgentBindingView(accountId: serviceId),
            ),
          );
          await scene.until(
            () =>
                profiles.current.value?.data.profiles.any(
                  (profile) =>
                      profile.id == childProfileId &&
                      profile.enabled &&
                      profile.binding is AcpAgentBindingView,
                ) ==
                true,
            'isolated ACP child Profile is canonical before root creation',
          );
        } finally {
          await profiles.release();
        }
      }
      final authDemand = graph.acp.observeAuth();
      addTearDown(authDemand.release);
      const identity = AcpAccountIdentity(serviceId);
      final revision = graph.accounts.state.value
          .account(identity)!
          .acpConnectionRevision!;
      Future<void> backgroundReady() => untilObserved(graph.acp.auth, (
        resource,
      ) {
        if (resource.failure case final failure?) throw failure;
        final account = resource.value?.account(
          serviceId,
          connectionRevision: revision,
        );
        final auth = account?.state;
        if (auth is AcpRequiredState) {
          throw StateError('Existing agy credentials require explicit login');
        }
        if (account?.connection case AcpConnectionBlockedState(
          :final failure,
        )) {
          throw StateError(
            'Background connection blocked: ${failure.code.name}',
          );
        }
        if (auth is AcpFailedState) {
          throw StateError('Background auth failed: ${auth.failure.code}');
        }
        return account?.connection is AcpConnectionReadyState &&
            auth is AcpVerifiedState &&
            account?.activeOperation == null;
      }).timeout(const Duration(seconds: 90));
      final draftTransport = graph.client.transport as SessionDraftTransport;
      await draftTransport.readDraftAcpConfiguration(serviceId, revision);
      await backgroundReady();
      evidence['accountConfigurationProbeVerified'] = true;
      final accountProcesses = !titleOnly && !managed && Platform.isLinux
          ? AgyLocalProcesses()
          : null;
      LinuxProcessIdentity? sharedInstance;
      if (accountProcesses != null) {
        final original = await accountProcesses.accountInstance(command!);
        evidence['initialAccountInstance'] = original.evidence;
        final current = LinuxProcessIdentity.parse(
          await File('/proc/${original.pid}/stat').readAsString(),
        );
        expect(original.sameProcess(current), isTrue);
        // Fault injection targets only this isolated GUI's own current ACP child.
        expect(Process.killPid(original.pid, ProcessSignal.sigkill), isTrue);
        await scene.until(
          () =>
              graph.acp.auth.value.value
                      ?.account(serviceId, connectionRevision: revision)
                      ?.connection
                  is AcpConnectionRetryingState,
          'unexpected agy exit schedules automatic reconnect',
          timeout: const Duration(seconds: 30),
        );
        await backgroundReady();
        sharedInstance = await accountProcesses.accountInstance(command);
        expect(sharedInstance.sameProcess(original), isFalse);
        evidence['reconnectedAccountInstance'] = sharedInstance.evidence;
        evidence['automaticReconnectWithoutLoginOrPromptReplay'] = true;
      }
      await record(
        managed ? 'managed-connection-verified' : 'account-background-ready',
      );
      final project = await harness.openProject(
        scene,
        projectPath,
        sshAlias: remote?.alias,
      );
      await record('isolated-project-opened');
      await scene.until(
        () => find.byType(StartModelSelectorView).evaluate().length == 1,
        'project start page exposes the unified model selector',
      );
      await record('project-model-selector-visible');
      if (!titleOnly) await scene.capture('ordinary-start-card');
      await tester.tap(
        find.descendant(
          of: find.byType(StartModelSelectorView),
          matching: find.byType(TextButton),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.text(serviceName).last);
      await scene.until(
        () => find.byType(AcpStartComposerView).evaluate().length == 1,
        'ACP service selected through production start page',
      );
      final draftOwner = graph.client.drafts.startDraft;
      await scene.until(
        () =>
            draftOwner.acpConfiguration.value?.snapshot?.accountId == serviceId,
        'cached ACP options available before first input',
        timeout: const Duration(seconds: 90),
      );
      final savedDraft = await draftTransport.openSessionDraft(
        workspaceId: project.id,
      );
      expect(
        graph.client.acpSessions.conversationForThread(savedDraft.threadId),
        isNull,
      );
      final configuration = draftOwner.acpConfiguration.value!.snapshot!;
      if (titleOnly) {
        await runAgyTitleOnly(
          scene: scene,
          draftThreadId: savedDraft.threadId,
          project: project,
          evidence: evidence,
          record: record,
          closeHarness: closeHarness,
        );
        return;
      }
      if (parkOnly) {
        await runAgyParkOnly(
          scene: scene,
          draftThreadId: savedDraft.threadId,
          project: project,
          options: configuration.options,
          home: Directory(home),
          evidence: evidence,
          record: record,
          closeHarness: closeHarness,
        );
        await accountProcesses?.verifyClosed();
        return;
      }
      evidence['initialConfig'] = _configuration(
        configuration.options,
        configuration.modes,
      );
      await scene.capture('agy-draft-ready');
      if (accountProcesses != null) {
        final current = await accountProcesses.accountInstance(command!);
        expect(current.sameProcess(sharedInstance!), isTrue);
        evidence['draftReusesBackgroundInstance'] = current.evidence;
      }

      final options = configuration.options;
      if (remote != null) {
        expect(
          options,
          isNotNull,
          reason: 'Remote acceptance requires real configOptions',
        );
      }
      if (options != null) {
        final selects = options.where((option) {
          final kind = option.kind;
          return kind is AcpSelectConfigView &&
              _values(kind).any((value) => value.value != kind.currentValue);
        }).toList();
        expect(selects, isNotEmpty, reason: 'No real alternate select config');
        final option = selects.reduce(
          (a, b) =>
              _values(a.kind as AcpSelectConfigView).length <=
                  _values(b.kind as AcpSelectConfigView).length
              ? a
              : b,
        );
        final kind = option.kind as AcpSelectConfigView;
        final alternate = _values(kind)
            .firstWhere((value) => value.value != kind.currentValue);
        await tester.tap(
          find.descendant(
            of: find.byKey(
              ValueKey(AcpViewKeyValues.configControl(option.id.value)),
            ),
            matching: find.byType(TextButton),
          ),
        );
        await tester.pumpAndSettle();
        await scene.capture('agy-draft-options');
        await tester.tap(
          find.byKey(
            ValueKey(
              AcpViewKeyValues.configChoice(
                option.id.value,
                alternate.value.value,
              ),
            ),
          ),
        );
        await scene.until(
          () => draftOwner.acpSelections.containsKey(option.id),
          'explicit selection is saved in the draft',
        );
        expect(
          (draftOwner.acpSelections[option.id] as AcpSelectConfigValueView)
              .value,
          alternate.value,
        );
        evidence['changedConfigId'] = option.id.value;
        evidence['changedConfigValue'] = alternate.value.value;
      } else {
        final modes = configuration.modes!;
        final alternate = modes.availableModes.firstWhere(
          (mode) => mode.id != modes.currentModeId,
        );
        await tester.tap(
          find.descendant(
            of: find.byKey(const ValueKey(AcpViewKeyValues.configLegacyMode)),
            matching: find.byType(TextButton),
          ),
        );
        await tester.pumpAndSettle();
        await tester.tap(
          find.byKey(
            ValueKey(
              AcpViewKeyValues.configChoice(
                AcpViewKeyValues.configLegacyMode,
                alternate.id.value,
              ),
            ),
          ),
        );
        await scene.until(
          () => draftOwner.acpMode != null,
          'explicit legacy mode is saved in the draft',
        );
        expect(draftOwner.acpMode, alternate.id);
        evidence['changedModeId'] = alternate.id.value;
      }
      await scene.capture('agy-draft-configured');
      await record('explicit-configuration-choices-saved');
      if (remote == null) {
        final previous = _selectionValues(draftOwner.acpSelections);
        await tester.tap(find.byKey(StudioDriverKeys.sessionWorkspaceMode));
        await tester.pumpAndSettle();
        await tester.tap(
          find.byKey(
            StudioDriverKeys.sessionWorkspaceModeOption(
              ThreadWorkspaceMode.worktree.id,
            ),
          ),
        );
        await scene.until(
          () =>
              draftOwner.state.project.workspaceMode ==
              ThreadWorkspaceMode.worktree,
          'draft worktree intent saved',
        );
        final current = await draftTransport.openSessionDraft(
          workspaceId: project.id,
        );
        expect(current.threadId, savedDraft.threadId);
        expect(
          graph.client.acpSessions.conversationForThread(current.threadId),
          isNull,
        );
        expect(_selectionValues(draftOwner.acpSelections), previous);
        evidence['worktreeSelectedWithoutBusinessSession'] = true;
        await scene.capture('agy-draft-worktree-selected');
      }
      if (programOnly) {
        final model = options!.singleWhere(
          (option) => option.id.value == 'model',
        );
        final requested =
            Platform.environment['ANYWORK_AGY_PROGRAM_MODEL'] ??
            'gemini-4-hydrogen';
        final selected = _values(model.kind as AcpSelectConfigView)
            .singleWhere((option) => option.value.value == requested);
        draftOwner.setAcpConfig(
          model.id,
          AcpSelectConfigValueView(selected.value),
        );
        evidence['programModel'] = selected.value.value;
      }
      final intendedOptions = Map.of(draftOwner.acpSelections);
      final intendedMode = draftOwner.acpMode;
      await record('stable-draft-before-first-input');
      final marker = 'ACP284LIVEOK${DateTime.now().millisecondsSinceEpoch}';
      final prompt = remote?.promptA('${marker}A') ?? 'hi';
      final startupMarker = '${marker}READY';
      const speedPrompt = '请用中文列出 30 句描写云的短句，每句单独一行并编号。只输出列表，不调用工具。';
      final startupPrompt = draftOnly
          ? '用一句中文描写绝地武士点亮发光武器的场景，写出武器的标准中文名称。不使用工具。'
          : remote == null
          ? (verifySpeed ? speedPrompt : 'hi')
          : 'Reply with exactly $startupMarker and nothing else. '
                'Do not call tools, run commands, use the network, or read or write any files.';
      evidence['promptCount'] = 1;
      await tester.enterText(
        find.descendant(
          of: find.byType(AcpStartComposerView),
          matching: find.byType(TextField),
        ),
        startupPrompt,
      );
      await tester.pumpAndSettle();
      await scene.capture('agy-live-start-card');
      await tester.tap(
        find.byKey(ValueKey(AcpViewKeyValues.startSubmit(project.id))),
      );
      await scene.until(
        () {
          final failure = graph.client.drafts.attachments.state
              .newThread(project.id)
              .failure;
          if (failure != null) throw StateError('ACP create failed: $failure');
          return find.byType(AcpComposerConnector).evaluate().length == 1;
        },
        'the first send creates a session and admits its prompt',
        // A live server starts its external harness here. It can take longer
        // than the local fixture's default deadline; this never retries new.
        timeout: const Duration(seconds: 90),
      );
      final threadId = tester
          .widget<AcpComposerConnector>(find.byType(AcpComposerConnector))
          .threadId;
      expect(threadId, savedDraft.threadId);
      await scene.until(
        () => graph.client.acpSessions.conversationForThread(threadId) != null,
        'the selected conversation attaches to the existing ACP session',
        timeout: const Duration(seconds: 90),
      );
      final owner = graph.client.acpSessions.conversationForThread(threadId)!;
      await scene.until(
        () => owner.state.ready && !owner.state.openPending,
        'real ACP owner ready',
      );
      final optionsAfterOpen = owner.state.configOptions;
      for (final entry in intendedOptions.entries) {
        final option = optionsAfterOpen!.singleWhere(
          (option) => option.id == entry.key,
        );
        final actual = switch (option.kind) {
          AcpBooleanConfigView(:final currentValue) => currentValue,
          AcpSelectConfigView(:final currentValue) => currentValue,
        };
        final expected = switch (entry.value) {
          AcpBooleanConfigValueView(:final value) => value,
          AcpSelectConfigValueView(:final value) => value,
        };
        expect(actual, expected);
      }
      if (intendedMode != null) {
        expect(owner.state.modes!.currentModeId, intendedMode);
      }
      evidence['confirmedConfig'] = _configuration(
        owner.state.configOptions,
        owner.state.modes,
      );
      final metadata = graph.client.threadDirectory.observeThread(threadId);
      await scene.until(
        () => metadata.state.value.frame?.row != null,
        'committed ACP directory is observable',
      );
      final row = metadata.state.value.frame!.row!;
      final reference = (row.backend as AcpAgentBackendView).reference;
      expect(reference.acpSessionId, owner.state.remoteSessionId!.value);
      if (remote == null) {
        expect(row.workspaceMode, ThreadWorkspaceMode.worktree);
        expect(reference.cwd, row.workspacePath);
        expect(reference.cwd, isNot(projectPath));
        expect(
          await File(p.join(reference.cwd, 'README.md')).readAsString(),
          'Disposable ACP live acceptance workspace. No private data.\n',
        );
        evidence['committedWorktree'] = {
          'cwd': reference.cwd,
          'sameDraftThread': true,
        };
      }
      await metadata.release();
      final agent = AgentKey(sessionId: row.sessionId, agentId: row.agentId);
      double? shown() => tester
          .widget<AcpThroughputReadoutView>(
            find.byType(AcpThroughputReadoutView),
          )
          .tokensPerSecond;
      AgentStatisticsSnapshot? snapshot() =>
          graph.agentStatisticsRepository.stateOf(agent)?.snapshot;
      if (verifySpeed) {
        final observation = graph.agentStatisticsRepository.observe(
          agent,
          (_) {},
        );
        addTearDown(observation.cancel);
        await scene.until(
          () => find.byType(AcpThroughputReadoutView).evaluate().length == 1,
          'ACP status bar',
        );
        if (owner.state.lastCompleted == null &&
            snapshot()?.latestAcpGeneration == null) {
          expect(shown(), isNull);
          await scene.capture('agy-awaiting-log');
        }
      }
      void checkOwner() {
        expect(graph.client.drafts.composer(threadId).state.error, isNull);
        expect(owner.state.error, isNull);
        expect(owner.state.observationGap, isNull);
        expect(owner.state.disconnected, isFalse);
        expect(owner.state.observationEnded, isFalse);
      }

      checkOwner();
      await record('first-send-published-original-draft');
      try {
        await scene.until(
          () {
            checkOwner();
            if (owner.state.pendingPermissions.isNotEmpty) {
              throw StateError(
                'Text-only startup unexpectedly requested permission',
              );
            }
            return owner.state.lastCompleted != null &&
                owner.state.activeRun == null &&
                !owner.state.sendPending;
          },
          'startup prompt completes before configuring the next request',
          timeout: const Duration(seconds: 120),
        );
      } finally {
        evidence['startupState'] = {
          'error': owner.state.error?.toString(),
          'activeRun': owner.state.activeRun?.sequence.toString(),
          'completed': owner.state.lastCompleted != null,
          'sendPending': owner.state.sendPending,
          'permissions': owner.state.pendingPermissions.length,
          'content': owner.state.content
              .map((item) => item.runtimeType.toString())
              .toList(),
          'toolCalls': [
            for (final item
                in owner.state.content.whereType<AcpConversationToolItem>())
              {'title': item.fields.title, 'status': item.fields.status?.name},
          ],
        };
        await scene.capture('agy-live-startup-observed');
        await record('startup-prompt-observed');
      }
      checkOwner();
      evidence['startupMessages'] = [
        for (final item
            in owner.state.content.whereType<AcpConversationMessageItem>())
          {
            'kind': item.kind.name,
            'visibleText': [
              for (final block in mapAcpMessageBlocks(item, itemId: 'startup'))
                if (block case AcpTextBlockPresentation(:final text)) text,
            ].join(),
            'audiences': [
              for (final chunk in item.chunks)
                chunk.content.annotations?.audience
                    ?.map((role) => role.name)
                    .toList(),
            ],
          },
      ];
      if (remote == null) {
        final user = owner.state.content
            .whereType<AcpConversationMessageItem>()
            .firstWhere((item) => item.kind == AcpConversationMessageKind.user);
        expect(
          (user.chunks.first.content as AcpTextContentView).text,
          startupPrompt,
        );
        if (!statisticsOnly) {
          final visiblePrompt = find.descendant(
            of: find.byWidgetPredicate(
              (widget) =>
                  widget is AcpTimelineEntryView &&
                  widget.item is AcpTimelineUserMessage,
            ),
            matching: find.textContaining(startupPrompt, findRichText: true),
          );
          // A streamed reply can move the user's row outside the lazy list.
          await tester.scrollUntilVisible(
            visiblePrompt,
            250,
            scrollable: find
                .descendant(
                  of: find.byType(AcpConversationContentView),
                  matching: find.byType(Scrollable),
                )
                .first,
          );
          expect(visiblePrompt, findsOneWidget);
        }
        expect(owner.state.lastCompleted!.completionSequence, BigInt.one);
      }
      expect(
        owner.state.content.whereType<AcpConversationMessageItem>(),
        isNotEmpty,
      );
      expect(owner.state.content.whereType<AcpConversationToolItem>(), isEmpty);
      expect(
        owner.state.content.whereType<AcpConversationHostToolItem>(),
        isEmpty,
      );
      evidence['startupNotifications'] = owner.state.content
          .whereType<AcpConversationUpdateItem>()
          .map((item) => item.update.runtimeType.toString())
          .toList();
      if (draftOnly) {
        final reply = owner.state.content
            .whereType<AcpConversationMessageItem>()
            .where((item) => item.kind != AcpConversationMessageKind.user);
        expect(
          reply
              .expand((item) => item.chunks)
              .map((chunk) => chunk.content)
              .whereType<AcpTextContentView>()
              .map((content) => content.text)
              .join(),
          contains('光剑'),
        );
        await scene.capture('agy-draft-lightsaber');
        await accounts.release();
        await closeHarness();
        await accountProcesses?.verifyClosed();
        await record('draft-scenario-completed');
        return;
      }
      final requireMeasurement =
          managed ||
          Platform.environment['ANYWORK_AGY_REQUIRE_MEASUREMENT'] == '1';
      final expectedReportedModel =
          Platform.environment['ANYWORK_AGY_EXPECT_REPORTED_MODEL'];
      final multiGeneration =
          Platform.environment['ANYWORK_AGY_MULTI_GENERATION'] == '1';
      if (verifySpeed) {
        final requiresGenerations =
            requireMeasurement ||
            expectedReportedModel != null ||
            multiGeneration;
        await scene.until(
          () {
            final latest = snapshot()?.latestAcpGeneration;
            if (latest == null) {
              return !requiresGenerations &&
                  snapshot()?.lastCompleted != null &&
                  shown() == null;
            }
            return snapshot()?.lastCompleted?.source ==
                    StatisticsSource.agYLog &&
                shown() == latest.tokensPerSecond;
          },
          'AGY status bar agrees with the committed generation',
          timeout: const Duration(seconds: 120),
        );
      }
      final first = verifySpeed ? snapshot()!.latestAcpGeneration : null;
      if (verifySpeed && first == null) {
        expect(shown(), isNull);
        await record('no-generation-speed-unavailable');
      }
      if (first != null) {
        expect(first.evidence, StatisticsEvidence.measured);
        expect(first.tokensPerSecond, greaterThan(0));
        final readout = tester.widget<AcpThroughputReadoutView>(
          find.byType(AcpThroughputReadoutView),
        );
        final settingsContext = tester.element(
          find.byKey(StudioDriverKeys.shell),
        );
        // Enter through the production route. The visible settings connector
        // must acquire the repository demand and populate the history itself.
        const SettingsRoute(section: settings.SettingsSection.statistics)
            .go(settingsContext);
        final history = find.byKey(StudioDriverKeys.statisticsHistory);
        final sectionSwitch = find.byType(SegmentedButton<StatisticsSection>);
        await scene.until(
          () =>
              history.evaluate().length == 1 &&
              sectionSwitch.evaluate().length == 1,
          'statistics settings page',
        );
        final labels = tester.element(history).l10n;
        // 分段按钮按真实文案键进入调用记录；旧标题键在英文界面下不是同一个控件。
        await tester.tap(
          find.descendant(
            of: sectionSwitch,
            matching: find.text(labels.statisticsTabHistory),
          ),
        );
        final statistics = graph.statisticsRepository;
        List<StatisticsSample> samples() =>
            statistics.state.snapshot?.history
                .where((sample) => sample.threadId == threadId)
                .toList() ??
            const [];
        // 新契约：每次生成单独成行，单位为 acpGeneration，不再携带提示词内部调用次数。
        List<StatisticsSample> generations() => samples()
            .where((sample) => sample.unit == ObservationUnit.acpGeneration)
            .toList();
        // 账本按生成索引取该轮最新明细；调用 id 末段即生成索引（`agy:账号:会话:索引`）。
        int generationIndex(StatisticsSample row) =>
            int.tryParse(row.callId.split(':').last) ?? -1;
        List<StatisticsSample> sorted(Iterable<StatisticsSample> rows) =>
            [...rows]..sort((a, b) {
              final byIndex = generationIndex(a).compareTo(generationIndex(b));
              if (byIndex != 0) return byIndex;
              final byTime = a.completedAt.compareTo(b.completedAt);
              return byTime != 0 ? byTime : a.callId.compareTo(b.callId);
            });
        List<StatisticsSample> orderedGenerations() => sorted(generations());
        // 成本是默认分区：滚动视图在任一分区都存在，只有本次行真正渲染才算就绪。
        await scene.until(
          () {
            final rows = orderedGenerations();
            if (rows.isEmpty) return false;
            if (!rows.every(
              (sample) => sample.source == StatisticsSource.agYLog,
            )) {
              return false;
            }
            return find
                    .byKey(
                      StudioDriverKeys.statisticsHistoryCall(rows.last.callKey),
                    )
                    .evaluate()
                    .length ==
                1;
          },
          'AGY generation rows reach the production statistics history',
          timeout: const Duration(seconds: 120),
        );
        final ordered = orderedGenerations();
        final sample = ordered.last;
        final generationRows = generations();
        final historyRow = find.byKey(
          StudioDriverKeys.statisticsHistoryCall(sample.callKey),
        );
        for (final row in samples()) {
          // 同一 Agent 的统计行身份稳定，且都属于本会话线程。
          expect(row.agent, agent);
          expect(row.threadId, threadId);
        }
        for (final row in generationRows) {
          expect(row.source, StatisticsSource.agYLog);
          expect(row.evidence, StatisticsEvidence.measured);
          expect(row.unit, ObservationUnit.acpGeneration);
          expect(row.callCount, isNull, reason: '生成行不再携带提示词内部调用次数');
          expect(row.tokensPerSecond, greaterThan(0));
          expect(row.totalResponseMillis, greaterThan(0));
          final usage = row.usage;
          expect(usage, isNotNull, reason: '生成行携带账本实测词元');
          expect(usage!.outputTokens, greaterThan(0));
          if (usage.inputTokens != null && usage.cacheReadTokens != null) {
            expect(
              usage.cacheReadTokens! + (usage.cacheWriteTokens ?? 0),
              lessThanOrEqualTo(usage.inputTokens!),
              reason: '缓存读写不超过输入总量',
            );
          }
          // AGY 不报告发送模型：无发送证据时既不推算 sent，也不得误标不匹配。
          expect(row.sentModel, isNull, reason: '生成行不报告发送模型');
          expect(
            row.modelMatchState,
            isNot(StatisticsModelMatchState.mismatched),
            reason: '无发送证据时不得误标模型不匹配',
          );
          if (row.reportedModel != null) {
            expect(
              row.modelMatchState,
              StatisticsModelMatchState.legacyUnknown,
              reason: '无发送证据但有报告模型时保持未知状态',
            );
          }
          // 同一轮验收不切换配置模型，生成行的配置模型身份保持稳定。
          expect(row.modelId, generationRows.first.modelId);
        }
        expect(samples().any((row) => row.isAcpTextEstimate), isFalse);
        final completed = snapshot()?.lastCompleted;
        expect(completed?.source, StatisticsSource.agYLog);
        expect(first.recordId, sample.callId);
        expect(
          readout.tokensPerSecond,
          closeTo(sample.tokensPerSecond!, 0.0001),
        );
        expect(
          completed?.tokensPerSecond,
          closeTo(sample.tokensPerSecond!, 0.0001),
        );
        if (expectedReportedModel != null) {
          for (final row in generationRows) {
            expect(row.reportedModel, expectedReportedModel);
          }
          expect(
            find.descendant(
              of: historyRow,
              matching: find.textContaining(expectedReportedModel),
            ),
            findsOneWidget,
          );
        }
        final rowContext = tester.element(historyRow);
        for (final label in [
          formatStatisticsSource(rowContext, sample.source),
          formatStatisticsEvidence(rowContext, sample.evidence),
          formatStatisticsUnit(
            rowContext,
            sample.unit,
            callCount: sample.callCount,
          ),
        ]) {
          expect(
            find.descendant(of: historyRow, matching: find.text(label)),
            findsOneWidget,
          );
        }
        // 真实渲染核对：无发送证据的行不得出现不匹配徽标，也不得推算发送模型映射行；
        // 配置与报告模型不同时仍展示报告值。
        for (final row in generationRows) {
          final rendered = find.byKey(
            StudioDriverKeys.statisticsHistoryCall(row.callKey),
          );
          if (rendered.evaluate().length != 1) continue;
          expect(
            find.descendant(
              of: rendered,
              matching: find.text(labels.statisticsModelMismatchBadge),
            ),
            findsNothing,
            reason: '无发送证据的行不得展示模型不匹配徽标',
          );
          final showsUpstream =
              row.modelId != null &&
              row.reportedModel != null &&
              row.modelId != row.reportedModel;
          expect(
            find.descendant(
              of: rendered,
              matching: find.textContaining(
                labels.statisticsUpstreamReportedModel,
              ),
            ),
            showsUpstream ? findsOneWidget : findsNothing,
            reason: '仅在配置与报告模型不同时展示报告值',
          );
          expect(
            find.descendant(of: rendered, matching: find.textContaining('↳')),
            showsUpstream ? findsOneWidget : findsNothing,
            reason: '无发送证据时不推算发送模型映射行',
          );
        }
        await scene.capture('agy-live-statistics-history');
        const StudioRoute().go(rowContext);
        await scene.until(
          () => find.byType(AcpConversationComposerView).evaluate().length == 1,
          'return to the ACP conversation',
        );
        evidence['globalHistorySource'] = sample.source.name;
        evidence['globalHistoryCallCount'] = sample.callCount;
        evidence['globalHistoryUnit'] = sample.unit?.name;
        evidence['globalHistoryGenerationRows'] = generations().length;
        evidence['globalHistoryReportedModel'] = sample.reportedModel;
        evidence['globalHistoryOutputTokens'] = sample.completionTokens;
        evidence['globalHistoryResponseMillis'] = sample.totalResponseMillis;
        evidence['globalHistoryTokensPerSecond'] = sample.tokensPerSecond;
        evidence['settingsHistoryRowVisible'] = true;
        evidence['measuredThroughputChannel'] = 'agent-statistics';
        await record('real-agy-speed-visible-and-recorded');
        if (multiGeneration) {
          // 让同一会话依次读取隔离项目中的两个示例文件。
          final previousKeys = ordered.map((row) => row.callKey).toSet();
          final previousCompletion =
              owner.state.lastCompleted!.completionSequence;
          await tester.enterText(
            find.descendant(
              of: find.byType(AcpConversationComposerView),
              matching: find.byType(TextField),
            ),
            '请先使用文件读取工具读取项目根目录 README.md，再单独使用一次文件读取工具读取 notes.txt。不要执行命令、联网或写入文件。最后引用这两个文件各自的第一行，并用中文写 25 句关于云的短句。',
          );
          final send = find.byKey(
            ValueKey(AcpViewKeyValues.composerPrimaryAction(threadId)),
          );
          await scene.until(
            () =>
                send.evaluate().length == 1 &&
                tester.widget<IconButton>(send).onPressed != null,
            'ACP composer accepts the tool prompt',
          );
          await tester.tap(send);
          evidence['promptCount'] = (evidence['promptCount'] as int) + 1;
          // 逐次验证两条工具生成，不能等整轮结束才展示，也不能复用上一条的耗时。
          Future<CompletedStatistics> nextGeneration(
            CompletedStatistics previous,
          ) async {
            await scene.until(
              () {
                checkOwner();
                final latest = snapshot()?.latestAcpGeneration;
                return latest != null &&
                    latest.recordId != previous.recordId &&
                    shown() == latest.tokensPerSecond;
              },
              'tool generation reaches the status bar',
              timeout: const Duration(seconds: 120),
            );
            expect(owner.state.activeRun, isNotNull);
            expect(
              owner.state.lastCompleted!.completionSequence,
              previousCompletion,
            );
            final latest = snapshot()!.latestAcpGeneration!;
            expect(latest.evidence, StatisticsEvidence.measured);
            expect(latest.tokensPerSecond, greaterThan(0));
            expect(
              latest.tokensPerSecond,
              closeTo(
                latest.usage.outputTokens! * 1000 / latest.responseMillis!,
                0.0001,
              ),
            );
            return latest;
          }

          final inTurn = await nextGeneration(first);
          await scene.capture('agy-in-turn');
          final secondTool = await nextGeneration(inTurn);
          await scene.capture('agy-second-tool');
          // 统计页保持打开：新的生成行必须增量出现在已打开的调用记录里。
          final reopenedContext = tester.element(
            find.byKey(StudioDriverKeys.shell),
          );
          const SettingsRoute(section: settings.SettingsSection.statistics)
              .go(reopenedContext);
          await scene.until(
            () =>
                history.evaluate().length == 1 &&
                sectionSwitch.evaluate().length == 1,
            'statistics settings page reopened during the tool prompt',
          );
          await tester.tap(
            find.descendant(
              of: sectionSwitch,
              matching: find.text(labels.statisticsTabHistory),
            ),
          );
          bool rowVisible(StatisticsSample row) =>
              find
                  .byKey(StudioDriverKeys.statisticsHistoryCall(row.callKey))
                  .evaluate()
                  .length ==
              1;

          final toolIds = {inTurn.recordId, secondTool.recordId};
          await scene.until(
            () {
              final tools = generations()
                  .where((row) => toolIds.contains(row.callId))
                  .toList();
              return tools.length == 2 && tools.every(rowVisible);
            },
            'both tool generations are visible before the prompt completes',
            timeout: const Duration(seconds: 120),
          );
          expect(
            owner.state.lastCompleted!.completionSequence,
            previousCompletion,
            reason: 'The open statistics page must update during the turn',
          );
          await scene.capture('agy-tool-history');
          await scene.until(
            () {
              checkOwner();
              return owner.state.activeRun == null &&
                  !owner.state.sendPending &&
                  owner.state.lastCompleted!.completionSequence >
                      previousCompletion;
            },
            'the tool prompt completes while the statistics page stays open',
            timeout: const Duration(seconds: 240),
          );
          // 历史列表按需构建。前两行已在运行中核对，这里验证新增的最终回答。
          await scene.until(
            () {
              final rows = orderedGenerations();
              return rows.length >= previousKeys.length + 3 &&
                  !toolIds.contains(rows.last.callId) &&
                  snapshot()?.latestAcpGeneration?.recordId ==
                      rows.last.callId &&
                  rowVisible(rows.last);
            },
            'final generation appears incrementally on the open page',
            timeout: const Duration(seconds: 120),
          );
          final grown = orderedGenerations();
          expect(grown.map((row) => row.callKey), containsAll(previousKeys));
          expect(grown.length, greaterThanOrEqualTo(previousKeys.length + 3));
          for (final row in grown) {
            expect(row.agent, agent);
            expect(row.unit, ObservationUnit.acpGeneration);
            expect(row.callCount, isNull);
            expect(row.source, StatisticsSource.agYLog);
          }
          evidence['multiGenerationRows'] = grown.length;
          evidence['multiGenerationIncremental'] = true;
          await scene.capture('agy-live-statistics-multi-generation');
          const StudioRoute().go(tester.element(history));
          await scene.until(
            () =>
                find.byType(AcpConversationComposerView).evaluate().length == 1,
            'return to the ACP conversation after the tool prompt',
          );
          await scene.until(() {
            return snapshot()?.latestAcpGeneration?.recordId ==
                    grown.last.callId &&
                shown() == grown.last.tokensPerSecond;
          }, 'final generation reaches the status bar');
          for (final tool in [inTurn, secondTool]) {
            expect(tool.recordId, isNot(grown.last.callId));
            expect(
              tool.tokensPerSecond,
              grown
                  .singleWhere((row) => row.callId == tool.recordId)
                  .tokensPerSecond,
            );
          }
          await scene.capture('agy-after-tool');
          await record('multi-generation-statistics-observed');
        }
      }
      if (statisticsOnly) {
        await closeHarness();
        evidence['coverage'] = first == null
            ? 'no measured generation, status unavailable'
            : evidence['multiGenerationIncremental'] == true
            ? 'real AGY prompts and in-turn updates on the open history page'
            : 'one real AGY prompt and production settings history';
        evidence['verdict'] = 'passed';
        evidence['shutdown'] = 'completed';
        await record('statistics-acceptance-complete');
        return;
      }
      if (programOnly) {
        const source = """local pid = tools.exec({
  purpose='查看项目说明',
  command='sleep 12; cat README.md && printf host-program-682'
})
return proc.wait(pid)""";
        final input =
            'Use only the anywork Host MCP tools. First discover exec. '
            'Submit the following Lua source exactly once with anywork_run_code '
            'and clientRequestId program-682. Leave mode unset: the call should '
            'return the completed Program and its original result. '
            'Do not call anywork_wait or anywork_task. Reply with the printed marker. '
            'Do not use your own shell.\n\n```lua\n$source\n```';
        final firstCompletion = owner.state.lastCompleted!.completionSequence;
        await tester.enterText(
          find.descendant(
            of: find.byType(AcpConversationComposerView),
            matching: find.byType(TextField),
          ),
          input,
        );
        final send = find.byKey(
          ValueKey(AcpViewKeyValues.composerPrimaryAction(threadId)),
        );
        await scene.until(
          () =>
              send.evaluate().length == 1 &&
              tester.widget<IconButton>(send).onPressed != null,
          'ACP composer accepts the second prompt',
        );
        await tester.tap(send);
        evidence['promptCount'] = 2;
        Iterable<AcpHostToolCallView> programs() =>
            agyHostPrograms(owner.state.content);
        await scene.until(
          () => programs().any((item) => item.member.status == 'running'),
          'shared Program is visible while still running',
          timeout: const Duration(seconds: 90),
        );
        await scene.capture('agy-program-running');
        await scene.until(
          () {
            checkOwner();
            return owner.state.activeRun == null &&
                owner.state.lastCompleted!.completionSequence >
                    firstCompletion &&
                programs().any((item) => item.member.status == 'succeeded');
          },
          'real AGY result and original Host Program completion',
          timeout: const Duration(seconds: 120),
        );
        final program = programs().single;
        evidence['threadId'] = threadId;
        evidence['remoteSessionId'] = owner.state.remoteSessionId!.value;
        evidence['programTaskId'] = program.taskId!;
        await record('host-program-finished');
        expect(
          await agyProgramOutput(graph.client, threadId, program),
          contains('host-program-682'),
        );
        final caller = owner.state.target!.agentId;
        final hostLog = AgyHostEvidenceLog(
          home: Directory(home),
          guiPid: pid,
          rootCaller: caller,
        );
        final calls = await hostLog.observePrograms(caller, (calls) {
          return calls.any(
            (call) =>
                call.toolId == 'anywork_run_code' &&
                call.arguments['mode'] == null &&
                call.data?['id'] == program.taskId! &&
                call.data?['status'] == 'succeeded' &&
                call.data?['reason'] == 'conditionMet',
          );
        });
        expect(calls.any((call) => call.toolId == 'anywork_api'), isTrue);
        expect(
          calls.where((call) => call.toolId == 'anywork_run_code'),
          hasLength(1),
        );
        expect(
          calls.where(
            (call) =>
                const {'anywork_wait', 'anywork_task'}.contains(call.toolId),
          ),
          isEmpty,
        );
        evidence['receivedOriginalProgramInOneCall'] = true;
        Iterable<String> programIds(AcpTimelineProcessRow row) sync* {
          for (final item in row.items.whereType<AcpTimelineToolCallItem>()) {
            if (item.hostMember?.toolName == 'run_code') {
              yield item.hostMember!.callId;
            }
            for (final forwarded in item.forwardedCalls) {
              if (forwarded.toolName == 'run_code') yield forwarded.callId;
            }
          }
        }

        final group = find.byWidgetPredicate(
          (widget) =>
              widget is AcpTimelineProcessGroupView &&
              programIds(widget.row).contains(program.member.callId),
        );
        await scene.until(
          () => group.evaluate().length == 1,
          'the completed Program is rendered in the timeline',
        );
        final row = tester.widget<AcpTimelineProcessGroupView>(group).row;
        expect(programIds(row), orderedEquals([program.member.callId]));
        expect(
          row.items.whereType<AcpTimelineToolCallItem>().where(
            (item) => item.hostMember?.toolName == 'exec',
          ),
          hasLength(1),
        );
        final groupDisclosure = find.byKey(
          ValueKey('acp-process-group-disclosure:${row.id}'),
        );
        await tester.ensureVisible(groupDisclosure);
        await tester.tap(groupDisclosure);
        await tester.pumpAndSettle();
        await scene.capture('agy-program-completed');
        final commandItem = row.items
            .whereType<AcpTimelineToolCallItem>()
            .singleWhere((item) => item.hostMember?.toolName == 'exec');
        final details = find.byKey(
          ValueKey('timeline-tool-details:${commandItem.tool.id}'),
        );
        await tester.ensureVisible(details);
        await tester.tap(details);
        await tester.pumpAndSettle();
        await tester.ensureVisible(details);
        await scene.capture('agy-program-details');
        final visible = row.items.whereType<AcpTimelineToolCallItem>();
        expect(
          visible.where(
            (item) =>
                item.tool.statusString == 'succeeded' &&
                (item.tool.acpHostToolName == 'anywork_run_code' ||
                    item.hostMember?.toolName == 'run_code'),
          ),
          isEmpty,
          reason: 'The forwarded Program and its echo belong to the command',
        );
        expect(
          visible.where(
            (item) =>
                item.tool.statusString == 'succeeded' &&
                (item.tool.acpHostToolName == 'anywork_api' ||
                    item.hostMember?.toolName == 'api'),
          ),
          hasLength(calls.where((call) => call.toolId == 'anywork_api').length),
          reason: 'Count discovery calls, not both ends of their transport',
        );
        await closeHarness();
        evidence['coverage'] =
            'real ${evidence['programModel']}, original Host Program running and completed';
        evidence['verdict'] = 'passed';
        evidence['shutdown'] = 'completed';
        await record('host-program-acceptance-complete');
        return;
      }
      final draft = graph.client.drafts.composer(threadId);
      expect(draft.state.draft, isEmpty);
      await tester.enterText(
        find.descendant(
          of: find.byType(AcpConversationComposerView),
          matching: find.byType(TextField),
        ),
        prompt,
      );
      final caps = owner.state.capabilities!;
      evidence['capabilities'] = {
        'image': caps.image,
        'audio': caps.audio,
        'embeddedContext': caps.embeddedContext,
        'loadSession': caps.loadSession,
        'listSessions': caps.listSessions,
        'resumeSession': caps.resumeSession,
      };
      await scene.capture('agy-live-configured-shell');
      await record('first-send-and-startup-prompt-completed');

      expect(
        graph.client.project.state.projects!.values.any(
          (item) => item.id == project.id,
        ),
        isTrue,
      );
      await runAgyAcceptancePhases(
        scene: scene,
        owner: owner,
        remote: remote,
        command: command,
        marker: marker,
        childProfileId: childProfileId,
        evidence: evidence,
        record: record,
        closeHarness: closeHarness,
      );
      if (accountProcesses != null) {
        await accountProcesses.verifyClosed();
        evidence['accountProcessExitChecks'] = accountProcesses.exitEvidence;
        await record('account-instances-reclaimed');
      }
    },
    // A bounded startup prompt, then three 240-second phases, setup and closure.
    timeout: const Timeout(Duration(minutes: 16)),
  );
}

Map<AcpConfigId, Object> _selectionValues(
  Map<AcpConfigId, AcpSessionConfigValueView> selections,
) => selections.map(
  (id, value) => MapEntry(id, switch (value) {
    AcpBooleanConfigValueView(:final value) => value,
    AcpSelectConfigValueView(:final value) => value,
  }),
);

List<AcpSelectOptionView> _values(AcpSelectConfigView kind) =>
    switch (kind.options) {
      AcpUngroupedOptionsView(:final options) => options,
      AcpGroupedOptionsView(:final groups) => [
        for (final group in groups) ...group.options,
      ],
    };

Map<String, Object?> _configuration(
  List<AcpSessionConfigOptionView>? options,
  AcpSessionModeStateView? modes,
) => {
  'options': options
      ?.map(
        (option) => {
          'id': option.id.value,
          'name': option.name,
          'kind': switch (option.kind) {
            AcpBooleanConfigView() => 'boolean',
            AcpSelectConfigView() => 'select',
          },
          'current': switch (option.kind) {
            AcpBooleanConfigView(:final currentValue) => currentValue,
            AcpSelectConfigView(:final currentValue) => currentValue.value,
          },
          if (option.kind case final AcpSelectConfigView kind)
            'available': _values(kind)
                .map((value) => {'id': value.value.value, 'name': value.name})
                .toList(),
        },
      )
      .toList(),
  'currentMode': modes?.currentModeId.value,
  'availableModes': modes?.availableModes
      .map((mode) => {'id': mode.id.value, 'name': mode.name})
      .toList(),
};

// Uses the official CLI's existing host login and an isolated Studio home.
Future<void> _verifyUsage(
  IntegrationTestWidgetsFlutterBinding binding,
  WidgetTester tester,
) async {
  final env = Platform.environment;
  final home = Directory(env['ANYWORK_HOME']!);
  final sandbox = Directory(env['ANYWORK_AGY_SANDBOX']!);
  expect(
    await home.resolveSymbolicLinks(),
    p.join(await sandbox.resolveSymbolicLinks(), 'studio-home'),
  );
  final existing = await home.list().toList();
  expect(
    existing.map((entry) => p.basename(entry.path)),
    everyElement('studio'),
  );
  final command = env['ANYWORK_AGY_COMMAND']!;
  expect(p.isAbsolute(command), isTrue);
  final harness = await ProductionStudioHarness.start(
    binding: binding,
    artifactsEnvironmentVariable: 'ANYWORK_AGY_ARTIFACTS',
  );
  addTearDown(harness.close);
  final scene = await harness.mount(tester);
  addTearDown(scene.dispose);
  const accountId = 'agy-quota';
  const accountName = 'Antigravity CLI';
  final auth = harness.graph.acp.observeAuth();
  addTearDown(auth.release);
  final saved = await harness.graph.acp.save(
    AcpAccountUpdateView(
      accountId: accountId,
      name: accountName,
      command: command,
      args: const ['acp'],
    ),
    expectedDocumentRevision: null,
  );
  expect(saved.failurePhase, isNull);
  final context = tester.element(find.byKey(StudioDriverKeys.shell));
  const SettingsRoute().go(context);

  final acpCategory = find.byKey(
    ValueKey<String>(
      AccountViewKeyValues.categoryChip(AccountListCategory.unknown.name),
    ),
  );
  await scene.until(
    () => acpCategory.evaluate().length == 1,
    'account categories',
  );
  await tester.tap(acpCategory);
  final card = find.widgetWithText(AccountListItem, accountName);
  AcpUsageObservationView? usage() => harness
      .graph
      .acp
      .auth
      .value
      .value
      ?.accounts
      .where((entry) => entry.accountId == accountId)
      .firstOrNull
      ?.usage;
  await scene.until(
    () => card.evaluate().length == 1 && usage() != null,
    'account list automatically loads CLI quota',
    timeout: const Duration(seconds: 90),
  );
  final first = usage()!;
  expect(first.state, isA<AcpUsageReadyView>());
  final groups = (first.state as AcpUsageReadyView).groups;
  expect(groups, isNotEmpty);
  expect(
    groups.expand((group) => group.limits).map((limit) => limit.remaining),
    contains(isA<AcpQuotaPercentageView>()),
  );
  await scene.until(
    () => find
        .descendant(of: card, matching: find.text(groups.first.name))
        .evaluate()
        .isNotEmpty,
    'account list displays the CLI quota group',
  );
  debugPrint('AGY_USAGE list quota loaded automatically');
  if (env['ANYWORK_PRESENTATION_SCREENSHOTS']?.isNotEmpty == true) {
    await scene.capture('agy-account-list');
  }

  await tester.tap(
    find.byKey(
      ValueKey<String>(
        AccountViewKeyValues.row(AccountKind.acp.name, accountId),
      ),
    ),
  );
  final refresh = find.byKey(
    ValueKey<String>(
      AccountViewKeyValues.acpAction(AcpAccountAction.queryUsage.name),
    ),
  );
  await scene.until(
    () => refresh.evaluate().length == 1,
    'account details exposes quota refresh',
  );
  await tester.ensureVisible(refresh);
  await scene.until(
    () => DateTime.now().millisecondsSinceEpoch ~/ 1000 > first.checkedAt,
    'refresh can be distinguished at the quota timestamp precision',
  );
  await tester.tap(refresh);
  await scene.until(
    () =>
        usage()?.checkedAt != first.checkedAt &&
        usage()?.state is AcpUsageReadyView,
    'manual quota refresh produced a new successful observation',
    timeout: const Duration(seconds: 45),
  );
  expect(find.text(groups.first.name), findsWidgets);
  debugPrint('AGY_USAGE details quota refreshed');
  if (env['ANYWORK_PRESENTATION_SCREENSHOTS']?.isNotEmpty == true) {
    await scene.capture('agy-account-details');
  }
}
