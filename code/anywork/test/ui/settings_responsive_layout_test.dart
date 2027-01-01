import 'dart:async';
import 'dart:ui' show PointerDeviceKind;

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/routing/application_router.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/settings_form_dialog.dart';
import 'package:anywork/src/features/settings/settings_layout.dart';
import 'package:anywork/src/features/settings/settings_skills_tab.dart';
import 'package:anywork/src/features/settings/settings_resource_row.dart';
import 'package:anywork/src/features/settings/settings_section.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/platform/file_picking.dart';
import 'package:anywork/src/presentation/providers/client_provider.dart';
import 'package:anywork/src/presentation/providers/typed_observation.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/skill_completion.dart';
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/studio_observation_fixture.dart';
import '../support/pump_client_future.dart';
import '../support/test_app_lifecycle.dart'
    show TestDemoStudioTransport, TestObservationFrames, testAppGraph;
import '../support/test_statistics_feed.dart';

void main() {
  testWidgets(
    'sidebar targets the clicked project; settings resize keeps the filter and chat',
    (tester) async {
      _setWindow(tester, const Size(1280, 720));
      final transport = _ScopedSettingsTransport();
      await transport.activateProject('project-local');
      await transport.saveSshServer(
        const SaveSshServerCommand(
          alias: 'test-box',
          hostName: 'box.test',
          port: 22,
          username: 'user',
        ),
      );
      final remote = await transport.openRemoteProject(
        'test-box',
        '/workspace/remote',
      );
      transport.lspSnapshot = LspStateSnapshot(
        workspaces: [
          LspWorkspaceStateView(
            executorId: 'observed-ssh',
            workspaceRoot: remote.path,
            projectIds: [remote.id],
            servers: [_fixtureLsp('Remote project status')],
          ),
        ],
      );
      const scope = SshMcpScope(sshAlias: 'test-box');
      await transport.createMcpDocument(
        scope: scope,
        id: 'ssh_only',
        rawToml:
            'schema_version = 1\nid = "ssh_only"\nkind = "server"\n'
            'transport = "stdio"\ncommand = "dart"\nenabled = true\n',
      );
      transport.skillCatalogs['project-local'] = _publishedSkills(
        'project-local',
        'local-skill',
      );
      transport.skillCatalogs[remote.id] = _publishedSkills(
        remote.id,
        'remote-skill',
        others: const ['runtime-review'],
      );
      final router = await _startSettings(tester, transport: transport);
      final settings = find.byKey(StudioDriverKeys.settingsPage);
      final departingSettings = tester.element(settings);
      final client = ProviderScope.containerOf(departingSettings)
          .read(anyworkClientProvider);
      await pumpClientFuture(
        tester,
        client.directoryCommands.selectThread('thread-main'),
        'select an existing chat',
      );
      final chat = client.selection.state;
      expect(chat.selectedProjectId, 'project-local');
      expect(chat.selectedThreadId, 'thread-main');
      expect(
        find.byKey(const ValueKey('settings-project-selector')),
        findsNothing,
      );
      bool at(String location) =>
          router.routeInformationProvider.value.uri.toString() == location;
      bool reachable(Finder finder) =>
          finder.hitTestable().evaluate().length == 1;
      final remoteRow = find.byKey(StudioDriverKeys.projectExpand(remote.id));
      await tester.tap(find.byKey(StudioDriverKeys.settingsBack));
      await _pumpUntil(
        tester,
        () =>
            at(const StudioRoute().location) &&
            !departingSettings.mounted &&
            reachable(remoteRow),
        'old settings route exits and chat shows the remote project row',
      );

      final draft = find.byKey(StudioDriverKeys.composerInput);
      await _pumpUntil(tester, () => reachable(draft), 'local chat editor');
      const unsent = r'未发送草稿 $';
      await tester.enterText(draft, unsent);
      await _pumpUntil(
        tester,
        () =>
            client.observations.demandCount<SkillsStateSnapshot>(
                  'project-local',
                ) ==
                1 &&
            find.text(r'$local-skill').hitTestable().evaluate().isNotEmpty,
        'focused local skill word observes its catalog',
      );
      final draftInput = _editable(tester, draft);
      expect(draftInput.focusNode.hasFocus, isTrue);
      final draftState = tester.state(
        find.descendant(of: draft, matching: find.byType(EditableText)),
      );

      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: tester.getCenter(remoteRow));
      addTearDown(mouse.removePointer);
      final projectMenu = find.byKey(StudioDriverKeys.projectMenu(remote.id));
      await _pumpUntil(
        tester,
        () => reachable(projectMenu),
        'hovered project menu',
      );
      await tester.tap(projectMenu);
      final projectSettings = find.byKey(
        const ValueKey('sidebar-project-settings'),
      );
      await _pumpUntil(
        tester,
        () => reachable(projectSettings),
        'Project settings action',
      );
      await tester.tap(projectSettings);

      SettingsRoute route(SettingsSection section) => SettingsRoute(
        scope: SettingsScope.project,
        section: section,
        projectId: remote.id,
      );
      await _pumpUntil(
        tester,
        () =>
            at(route(SettingsSection.skills).location) &&
            reachable(find.byKey(const ValueKey('settings-manage-skills'))) &&
            client.observations.demandCount<SkillsStateSnapshot>(remote.id) ==
                1 &&
            client.observations.demandCount<SkillsStateSnapshot>(
                  'project-local',
                ) ==
                0,
        'clicked project skills route, controls and observation',
      );
      expect(
        router.routeInformationProvider.value.uri.toString(),
        route(SettingsSection.skills).location,
      );
      expect(client.selection.state.selectedProjectId, chat.selectedProjectId);
      expect(client.selection.state.selectedThreadId, chat.selectedThreadId);
      expect(
        find.byKey(StudioDriverKeys.settingsTab('accounts')),
        findsNothing,
      );
      expect(
        find.byKey(const ValueKey('skill-enabled-runtime-review')),
        findsNothing,
      );
      expect(
        find.byKey(const ValueKey('settings-manage-skills')),
        findsOneWidget,
      );
      expect(
        client.observations.demandCount<SkillsStateSnapshot>(remote.id),
        1,
      );
      expect(
        client.observations.demandCount<SkillsStateSnapshot>('project-local'),
        0,
      );

      // The old workspace publishes after its route is covered. No observation
      // may be recreated and its data must not enter the remote projection.
      transport.publishSkills(
        'project-local',
        _publishedSkills('project-local', 'late-local-skill', revision: 2),
      );
      await tester.pumpAndSettle();
      expect(
        client.observations.demandCount<SkillsStateSnapshot>('project-local'),
        0,
      );
      expect(
        client.observations.demandCount<SkillsStateSnapshot>(remote.id),
        1,
      );
      expect(
        find.byKey(const PageStorageKey('skill-details-remote-skill')),
        findsOneWidget,
      );
      expect(find.textContaining('late-local-skill'), findsNothing);
      expect(find.byKey(SkillCompletion.optionsKey), findsNothing);
      expect(draftInput.controller.text, unsent);

      final filter = find.descendant(
        of: find.byType(SkillsTab),
        matching: find.byType(TextField),
      );
      await tester.enterText(filter, 'runtime-review');
      await tester.pump(const Duration(milliseconds: 160));
      final input = _editable(tester, filter);
      expect(input.focusNode.hasFocus, isTrue);
      tester.view.physicalSize = const Size(420, 480);
      final sections = find.byKey(const ValueKey('settings-section-menu'));
      await _pumpUntil(
        tester,
        () => reachable(sections),
        'compact section menu',
      );
      final narrowInput = _editable(tester, filter);
      expect(narrowInput.focusNode, same(input.focusNode));
      expect(narrowInput.focusNode.hasFocus, isTrue);
      expect(narrowInput.controller.text, 'runtime-review');
      expect(
        router.routeInformationProvider.value.uri.toString(),
        route(SettingsSection.skills).location,
      );

      final lspEntry = find.byKey(StudioDriverKeys.settingsTab('lsp'));
      await tester.tap(sections);
      await _pumpUntil(
        tester,
        () => reachable(lspEntry),
        'language services in compact menu',
      );
      expect(
        tester
            .widgetList<PopupMenuItem<SettingsSection>>(
              find.byWidgetPredicate(
                (w) => w is PopupMenuItem<SettingsSection> && w.enabled,
              ),
            )
            .map((item) => item.value),
        SettingsSection.projectSections,
      );
      await tester.tap(lspEntry);
      final probe = find.byKey(StudioDriverKeys.lspProbe);
      final reset = find.byKey(StudioDriverKeys.lspResetWorkspace);
      await _pumpUntil(
        tester,
        () =>
            at(route(SettingsSection.lsp).location) &&
            reachable(probe) &&
            reachable(reset),
        'language services controls',
      );
      await _pumpUntil(
        tester,
        () =>
            client.observations.demandCount<SkillsStateSnapshot>(remote.id) ==
            0,
        'leaving Skills settings releases the remote catalog',
      );
      expect(
        client.observations.demandCount<SkillsStateSnapshot>('project-local'),
        0,
      );
      await tester.tap(probe);
      await _pumpUntil(
        tester,
        () =>
            transport.lspTargets.isNotEmpty &&
            tester.widget<TextButton>(reset).onPressed != null,
        'probe completes on the clicked project',
      );
      await tester.tap(reset);
      await _pumpUntil(
        tester,
        () => transport.resetTargets.isNotEmpty,
        'reset reaches transport',
      );
      expect(transport.lspTargets, [
        ('probe', remote.id),
        ('reset', remote.id),
      ]);
      expect(transport.resetTargets.single.executorId, 'observed-ssh');
      expect(transport.resetTargets.single.workspaceRoot, remote.path);
      expect(find.byKey(StudioDriverKeys.lspRefresh), findsNothing);

      final previousMenuEntries = find.byWidgetPredicate(
        (widget) => widget is PopupMenuItem<SettingsSection>,
        skipOffstage: false,
      );
      await _pumpUntil(
        tester,
        () => previousMenuEntries.evaluate().isEmpty,
        'previous compact section menu exits',
      );
      final mcpEntry = find.byKey(StudioDriverKeys.settingsTab('mcp'));
      await tester.tap(sections);
      await _pumpUntil(
        tester,
        () => reachable(mcpEntry),
        'MCP in compact menu',
      );
      await tester.tap(mcpEntry);
      await _pumpUntil(
        tester,
        () =>
            at(route(SettingsSection.mcp).location) &&
            find
                .byKey(StudioDriverKeys.mcpServerRow('ssh_only'))
                .evaluate()
                .isNotEmpty,
        'project SSH catalog',
      );
      expect(
        router.routeInformationProvider.value.uri.toString(),
        route(SettingsSection.mcp).location,
      );
      expect(
        find.byKey(StudioDriverKeys.mcpServerRow('ssh_only')),
        findsOneWidget,
      );
      expect(find.byKey(const ValueKey('mcp-create-document')), findsNothing);
      expect(find.byKey(const ValueKey('mcp-toggle-ssh_only')), findsNothing);
      final manage = find.byKey(const ValueKey('settings-manage-mcp'));
      await tester.ensureVisible(manage);
      await tester.tap(manage);
      await _pumpUntil(
        tester,
        () =>
            at(
              SettingsRoute(
                section: SettingsSection.mcp,
                projectId: remote.id,
                mcpSshAlias: 'test-box',
              ).location,
            ) &&
            find
                .byKey(const ValueKey('mcp-toggle-ssh_only'))
                .evaluate()
                .isNotEmpty,
        'global editor for the same SSH environment',
      );
      expect(
        router.routeInformationProvider.value.uri.toString(),
        SettingsRoute(
          section: SettingsSection.mcp,
          projectId: remote.id,
          mcpSshAlias: 'test-box',
        ).location,
      );
      expect(
        find.byKey(const ValueKey('settings-project-selector')),
        findsNothing,
      );
      expect(find.byKey(const ValueKey('mcp-toggle-ssh_only')), findsOneWidget);
      router.go(
        const SettingsRoute(
          section: SettingsSection.mcp,
          mcpSshAlias: 'unknown-alias',
        ).location,
      );
      await _pumpUntil(
        tester,
        () => find
            .text('This SSH environment is unavailable.')
            .evaluate()
            .isNotEmpty,
        'unknown SSH environment error',
      );
      expect(find.text('This SSH environment is unavailable.'), findsOneWidget);
      expect(find.byKey(StudioDriverKeys.mcpServerRow('dart')), findsNothing);
      expect(
        tester
            .widget<FilledButton>(
              find.byKey(const ValueKey('mcp-create-document')),
            )
            .onPressed,
        isNull,
      );
      expect(client.selection.state.selectedProjectId, chat.selectedProjectId);
      expect(client.selection.state.selectedThreadId, chat.selectedThreadId);
      expect(tester.takeException(), isNull);

      router.go(const StudioRoute().location);
      await _pumpUntil(tester, () => reachable(draft), 'return to local chat');
      final restored = _editable(tester, draft);
      expect(restored.controller, same(draftInput.controller));
      expect(restored.focusNode, same(draftInput.focusNode));
      expect(
        tester.state(
          find.descendant(of: draft, matching: find.byType(EditableText)),
        ),
        same(draftState),
      );
      expect(restored.controller.text, unsent);
      // Clicking restores focus but places the caret at the click position.
      // Use the editor's normal document-end shortcut; never rewrite the draft.
      await tester.tap(draft);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.end);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pump();
      expect(restored.focusNode.hasFocus, isTrue);
      expect(
        restored.controller.selection,
        TextSelection.collapsed(offset: unsent.length),
      );
      expect(restored.controller.value.composing, TextRange.empty);
      expect(restored.controller.text, unsent);

      // Client retirement/reopening also uses the root async queue. Virtual
      // frames alone can leave the old ready snapshot visible indefinitely.
      await pumpClientUntil(
        tester,
        () =>
            client.observations.demandCount<SkillsStateSnapshot>(
              'project-local',
            ) ==
            1,
        'returning to focused skill word restores local demand',
      );
      final container = ProviderScope.containerOf(tester.element(draft));
      await pumpClientUntil(tester, () {
        final state = container.read(
          observe<SkillsStateSnapshot>('project-local'),
        );
        return state.stamp?.revision == 2 &&
            state.value?.revision == 2 &&
            state.value!.summaries.any(
              (skill) => skill.name == 'late-local-skill',
            );
      }, 'Client admits the current local Skills frame and catalog revision 2');
      await pumpClientUntil(
        tester,
        () =>
            find.text(r'$late-local-skill').hitTestable().evaluate().isNotEmpty,
        'current local catalog renders a tappable completion',
      );
      expect(
        client.observations.demandCount<SkillsStateSnapshot>(remote.id),
        0,
      );
      expect(client.selection.state.selectedProjectId, chat.selectedProjectId);
      expect(client.selection.state.selectedThreadId, chat.selectedThreadId);
      expect(restored.controller.text, unsent);
    },
  );

  testWidgets(
    'project LSP uses admitted ownership, not a matching path or server id',
    (tester) async {
      _setWindow(tester, const Size(1280, 720));
      final transport = _ScopedSettingsTransport();
      final remote = await transport.openRemoteProject(
        'test-box',
        '/workspace/same-root',
      );
      final pendingProbe = Completer<void>();
      transport.lspProbeGate = pendingProbe;
      transport.lspSnapshot = LspStateSnapshot(
        workspaces: [
          LspWorkspaceStateView(
            executorId: 'ssh-a',
            workspaceRoot: '/workspace/same-root',
            projectIds: [remote.id],
            servers: [_fixtureLsp('Remote project status')],
          ),
          LspWorkspaceStateView(
            executorId: 'ssh-b',
            workspaceRoot: '/workspace/same-root',
            projectIds: const ['other-ssh-project'],
            servers: [_fixtureLsp('Other SSH project status')],
          ),
          LspWorkspaceStateView(
            executorId: 'host',
            workspaceRoot: '/workspace/local',
            projectIds: const ['project-local'],
            servers: [_fixtureLsp('Local project status')],
          ),
        ],
      );
      final router = await _startSettings(tester, transport: transport);
      addTearDown(() {
        if (!pendingProbe.isCompleted) pendingProbe.complete();
      });

      router.go(
        SettingsRoute(
          scope: SettingsScope.project,
          section: SettingsSection.lsp,
          projectId: remote.id,
        ).location,
      );
      await tester.pumpAndSettle();
      expect(find.text('Remote project status'), findsOneWidget);
      expect(find.text('Other SSH project status'), findsNothing);
      expect(find.text('Local project status'), findsNothing);

      await tester.tap(find.byKey(StudioDriverKeys.lspProbe));
      await tester.pump();
      expect(transport.lspTargets, [('probe', remote.id)]);
      await tester.tap(find.byKey(const ValueKey('settings-project-selector')));
      // The original probe is pending and deliberately keeps its spinner active.
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      await tester.tap(
        find.byKey(const ValueKey('settings-project-project-local')),
      );
      await tester.pumpAndSettle();
      expect(find.text('Local project status'), findsOneWidget);
      expect(find.text('Remote project status'), findsNothing);
      pendingProbe.completeError(StateError('late project LSP error'));
      await tester.pumpAndSettle();
      expect(find.textContaining('late project LSP error'), findsNothing);

      router.go(const SettingsRoute(section: SettingsSection.lsp).location);
      await tester.pumpAndSettle();
      expect(find.text('Remote project status'), findsOneWidget);
      expect(find.text('Other SSH project status'), findsOneWidget);
      expect(find.text('Local project status'), findsOneWidget);
      expect(find.byKey(StudioDriverKeys.lspRefresh), findsOneWidget);
    },
  );

  testWidgets(
    'a removed target releases its observation; late search cannot reach the next target',
    (tester) async {
      _setWindow(tester, const Size(1280, 720));
      final transport = _ScopedSettingsTransport();
      final remote = await transport.openRemoteProject(
        'test-box',
        '/workspace/remote',
      );
      await transport.activateProject(remote.id);
      final lateSearch = Completer<void>();
      transport.deferLocalSearch = lateSearch;
      final router = await _startSettings(tester, transport: transport);
      addTearDown(() {
        if (!lateSearch.isCompleted) lateSearch.complete();
      });
      router.go(
        const SettingsRoute(
          scope: SettingsScope.project,
          section: SettingsSection.skills,
          projectId: 'project-local',
        ).location,
      );
      await tester.pumpAndSettle();
      final client = ProviderScope.containerOf(
        tester.element(find.byKey(StudioDriverKeys.settingsPage)),
      ).read(anyworkClientProvider);
      await tester.enterText(
        find.descendant(
          of: find.byType(SkillsTab),
          matching: find.byType(TextField),
        ),
        'runtime',
      );
      await tester.pump(const Duration(milliseconds: 160));
      expect(transport.searchTargets, ['project-local']);
      await transport.archiveProject('project-local');
      await tester.pumpAndSettle();
      expect(
        find.text(
          'This project is no longer available. Select another project.',
        ),
        findsOneWidget,
      );
      expect(find.byType(SkillsTab), findsNothing);
      expect(
        client.observations.demandCount<SkillsStateSnapshot>('project-local'),
        0,
      );
      expect(
        client.observations.demandCount<SkillsStateSnapshot>(remote.id),
        0,
      );

      await tester.tap(find.byKey(const ValueKey('settings-project-selector')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(ValueKey('settings-project-${remote.id}')));
      await tester.pumpAndSettle();
      expect(
        client.observations.demandCount<SkillsStateSnapshot>(remote.id),
        1,
      );
      lateSearch.complete();
      await tester.pumpAndSettle();
      expect(
        find.textContaining('late search for the previous project'),
        findsNothing,
      );
      await tester.tap(find.byKey(const ValueKey('settings-manage-skills')));
      await tester.pumpAndSettle();
      expect(
        router.routeInformationProvider.value.uri.toString(),
        SettingsRoute(
          section: SettingsSection.skills,
          projectId: remote.id,
          skillSourceProjectId: remote.id,
        ).location,
      );
      expect(
        find.byKey(const ValueKey('settings-skill-source-selector')),
        findsOneWidget,
      );
      expect(
        find.byKey(const ValueKey('skill-enabled-runtime-review')),
        findsOneWidget,
      );
      expect(client.selection.state.selectedProjectId, remote.id);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'empty project scope can open a project without selecting it in chat',
    (tester) async {
      _setWindow(tester, const Size(720, 560));
      final transport = _ScopedSettingsTransport();
      await transport.archiveProject('project-local');
      final router = await _startSettings(
        tester,
        transport: transport,
        projectPicker: () async => '/workspace/local',
      );
      final scope = find.byKey(const ValueKey('settings-scope'));
      await tester.tap(
        find.descendant(of: scope, matching: find.text('Project')),
      );
      await tester.pumpAndSettle();
      expect(find.text('No open projects'), findsOneWidget);
      final settings = find.byKey(StudioDriverKeys.settingsPage);
      final client = ProviderScope.containerOf(tester.element(settings))
          .read(anyworkClientProvider);
      final chat = client.selection.state;
      final activationCount = transport.activated.length;
      await tester.tap(find.widgetWithText(FilledButton, 'Open project'));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('add-project-local')));
      await tester.pumpAndSettle();
      await tester.tap(
        find.byKey(const ValueKey('add-project-continue-ready')),
      );
      await tester.pumpAndSettle();
      expect(client.selection.state.selectedProjectId, chat.selectedProjectId);
      expect(client.selection.state.selectedThreadId, chat.selectedThreadId);
      expect(transport.activated, hasLength(activationCount));
      final opened = transport.openedLocal;
      expect(opened?.id, 'project-local');
      expect(opened?.id, isNot(chat.selectedProjectId));
      expect(
        router.routeInformationProvider.value.uri.toString(),
        SettingsRoute(
          scope: SettingsScope.project,
          section: SettingsSection.skills,
          projectId: opened!.id,
        ).location,
      );
      expect(
        find.byKey(const ValueKey('settings-manage-skills')),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
    },
  );

  for (final locale in [const Locale('en'), const Locale('zh')]) {
    testWidgets(
      'compact grouped navigation selects, cancels and returns: $locale',
      (tester) async {
        _setWindow(tester, const Size(720, 520));
        final router = await _startSettings(tester, locale: locale, scale: 1.5);
        final menu = find.byKey(const ValueKey('settings-section-menu'));
        final l10n = AppLocalizations.of(tester.element(menu));
        await tester.tap(menu);
        await tester.pumpAndSettle();

        for (final label in [
          l10n.settingsModelsGroup,
          l10n.settingsExtensionsGroup,
          l10n.settingsPreferencesGroup,
        ]) {
          expect(find.text(label), findsOneWidget);
        }
        final entries = find.byWidgetPredicate(
          (widget) =>
              widget is PopupMenuItem<SettingsSection> && widget.enabled,
        );
        expect(
          tester
              .widgetList<PopupMenuItem<SettingsSection>>(entries)
              .map((entry) => entry.value),
          [
            SettingsSection.accounts,
            SettingsSection.agents,
            SettingsSection.instructions,
            SettingsSection.workModes,
            SettingsSection.skills,
            SettingsSection.mcp,
            SettingsSection.lsp,
            SettingsSection.ssh,
            SettingsSection.general,
            SettingsSection.statistics,
            SettingsSection.security,
            SettingsSection.bots,
          ],
        );
        final selectedEntry = find.byKey(
          StudioDriverKeys.settingsTab('instructions'),
        );
        expect(selectedEntry.hitTestable(), findsOneWidget);
        expect(
          find.descendant(
            of: selectedEntry,
            matching: find.byWidgetPredicate(
              (widget) =>
                  widget is Semantics && widget.properties.selected == true,
            ),
          ),
          findsOneWidget,
        );
        expect(
          find.descendant(
            of: selectedEntry,
            matching: find.byIcon(Icons.check),
          ),
          findsOneWidget,
        );
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(entries, findsNothing);
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.instructions).location,
        );

        await tester.tap(menu);
        await tester.pumpAndSettle();
        final lastEntry = find.byKey(StudioDriverKeys.settingsTab('bots'));
        await tester.ensureVisible(lastEntry);
        await tester.pumpAndSettle();
        expect(lastEntry.hitTestable(), findsOneWidget);
        expect(_hasVisibleFocusOutline(tester, lastEntry), isFalse);
        // Reach the real Material menu item through keyboard traversal, not by
        // reaching into a private FocusNode or invoking its callback directly.
        for (
          var step = 0;
          step < 20 && !_focusIsWithin(tester, lastEntry);
          step++
        ) {
          await tester.sendKeyEvent(LogicalKeyboardKey.tab);
          await tester.pumpAndSettle();
        }
        expect(_focusIsWithin(tester, lastEntry), isTrue);
        expect(_hasVisibleFocusOutline(tester, lastEntry), isTrue);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.bots).location,
        );
        expect(
          find.descendant(of: menu, matching: find.text(l10n.settingsBotsTab)),
          findsOneWidget,
        );
        await tester.tap(menu);
        await tester.pumpAndSettle();
        expect(
          lastEntry.hitTestable(),
          findsOneWidget,
          reason: 'the current tail item is initially scrolled into view',
        );
        tester.view.physicalSize = const Size(1280, 720);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.bots).location,
        );
        final openMenuGeneral = find.byWidgetPredicate(
          (widget) =>
              widget is PopupMenuItem<SettingsSection> &&
              widget.value == SettingsSection.general,
        );
        await tester.ensureVisible(openMenuGeneral);
        await tester.pumpAndSettle();
        await tester.tap(openMenuGeneral);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const SettingsRoute(section: SettingsSection.general).location,
        );
        tester.view.physicalSize = const Size(720, 520);
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(StudioDriverKeys.settingsBack));
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const StudioRoute().location,
        );
        expect(tester.takeException(), isNull);
      },
    );

    testWidgets(
      'real instruction editor retains draft and active input on resize: $locale',
      (tester) async {
        _setWindow(tester, const Size(1280, 720));
        await _startSettings(tester, locale: locale, scale: 1.5);
        final editor = find.byKey(const ValueKey('instruction-editor-0'));
        await tester.ensureVisible(editor);
        await tester.tap(editor);
        await tester.enterText(editor, 'Unsaved draft / 尚未提交的输入');
        final before = _editable(tester, editor);
        expect(before.focusNode.hasFocus, isTrue);

        for (final size in [
          const Size(900, 560),
          const Size(720, 520),
          const Size(380, 420),
          const Size(420, 380),
          const Size(1280, 720),
        ]) {
          tester.view.physicalSize = size;
          await tester.pump();
          expect(
            tester.takeException(),
            isNull,
            reason: 'first resized frame: $size',
          );
          await tester.pumpAndSettle();
          final after = _editable(tester, editor);
          expect(after.controller, same(before.controller));
          expect(after.focusNode, same(before.focusNode));
          expect(
            after.focusNode.hasFocus,
            isTrue,
            reason: 'active input: $size',
          );
          expect(after.controller.text, 'Unsaved draft / 尚未提交的输入');
          expect(tester.takeException(), isNull, reason: '$size');
        }
        tester.testTextInput.enterText('Continued typing / 继续输入');
        await tester.pump();
        expect(
          _editable(tester, editor).controller.text,
          'Continued typing / 继续输入',
        );
      },
    );
  }

  testWidgets(
    'short wide sidebar reveals committed selection without fighting manual scroll',
    (tester) async {
      _setWindow(tester, const Size(1280, 360));
      final router = await _startSettings(tester);
      router.go(const SettingsRoute(section: SettingsSection.bots).location);
      await tester.pumpAndSettle();
      final tail = find.byKey(StudioDriverKeys.settingsTab('bots'));
      expect(tail.hitTestable(), findsOneWidget);
      final back = find.byKey(StudioDriverKeys.settingsBack);
      expect(back.hitTestable(), findsOneWidget);
      final navigation = find.byKey(
        const ValueKey('settings-navigation-scroll'),
      );
      await tester.drag(navigation, const Offset(0, 700));
      await tester.pumpAndSettle();
      expect(tail.hitTestable(), findsNothing);
      expect(back.hitTestable(), findsOneWidget);
      final scrollable = find.descendant(
        of: navigation,
        matching: find.byType(Scrollable),
      );
      final position = tester.state<ScrollableState>(scrollable).position;
      final manualOffset = position.pixels;
      router.refresh();
      await tester.pumpAndSettle();
      expect(position.pixels, manualOffset);
      expect(tail.hitTestable(), findsNothing);
      tester.view.physicalSize = const Size(1280, 280);
      await tester.pumpAndSettle();
      expect(tail.hitTestable(), findsOneWidget);
      expect(back.hitTestable(), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  for (final scale in [1.0, 1.5]) {
    testWidgets(
      'wide sidebar keeps return and tail reachable after resizing: $scale',
      (tester) async {
        _setWindow(tester, const Size(1280, 720));
        final router = await _startSettings(tester, scale: scale);
        router.go(
          const SettingsRoute(section: SettingsSection.general).location,
        );
        await tester.pumpAndSettle();
        final back = find.byKey(StudioDriverKeys.settingsBack);
        final scope = find.byKey(const ValueKey('settings-scope'));
        expect(
          tester
              .getTopLeft(find.byKey(StudioDriverKeys.settingsTab('general')))
              .dy,
          lessThan(
            tester
                .getTopLeft(
                  find.byKey(StudioDriverKeys.settingsTab('statistics')),
                )
                .dy,
          ),
        );
        expect(
          tester.getBottomLeft(back).dy,
          lessThanOrEqualTo(tester.getTopLeft(scope).dy),
        );
        expect(tester.getSize(back).shortestSide, greaterThanOrEqualTo(48));
        tester.view.physicalSize = const Size(900, 560);
        await tester.pumpAndSettle();
        expect(
          find.byKey(StudioDriverKeys.settingsTab('general')).hitTestable(),
          findsOneWidget,
        );
        expect(back.hitTestable(), findsOneWidget);

        router.go(const SettingsRoute(section: SettingsSection.bots).location);
        await tester.pumpAndSettle();
        final tail = find.byKey(StudioDriverKeys.settingsTab('bots'));
        expect(tail.hitTestable(), findsOneWidget);
        expect(back.hitTestable(), findsOneWidget);
        tester.view.physicalSize = const Size(900, 120);
        await tester.pumpAndSettle();
        expect(tail.hitTestable(), findsOneWidget);
        expect(back.hitTestable(), findsOneWidget);
        final l10n = AppLocalizations.of(tester.element(back));
        expect(
          find.byTooltip(l10n.settingsBackToChat).hitTestable(),
          findsOneWidget,
        );
        expect(
          find.descendant(
            of: back,
            matching: find.text(l10n.settingsBackToChat),
          ),
          findsNothing,
          reason:
              'very short panels reserve directory space with the icon return',
        );
        expect(tester.takeException(), isNull);

        tester.view.physicalSize = const Size(900, 560);
        await tester.pumpAndSettle();
        await tester.tap(back);
        await tester.pumpAndSettle();
        expect(
          router.routeInformationProvider.value.uri.toString(),
          const StudioRoute().location,
        );
        expect(tester.takeException(), isNull);
      },
    );

    for (final locale in const [Locale('en'), Locale('zh')]) {
      testWidgets(
        'real LSP header uses available action space: $locale $scale',
        (tester) async {
          _setWindow(tester, const Size(1280, 720));
          final router = await _startSettings(
            tester,
            locale: locale,
            scale: scale,
          );
          router.go(const SettingsRoute(section: SettingsSection.lsp).location);
          await tester.pumpAndSettle();
          final refresh = find.byKey(StudioDriverKeys.lspRefresh);
          final l10n = AppLocalizations.of(tester.element(refresh));
          final header = find.byWidgetPredicate(
            (widget) =>
                widget is SettingsHeader &&
                widget.title == l10n.settingsLspTitle,
          );
          final title = find.descendant(
            of: header,
            matching: find.text(l10n.settingsLspTitle),
          );
          expect(find.byKey(StudioDriverKeys.lspProbe), findsNothing);
          expect(find.byKey(StudioDriverKeys.lspResetWorkspace), findsNothing);
          final bounds = tester.getRect(header);
          final action = tester.getRect(refresh);
          expect(action.left, greaterThanOrEqualTo(bounds.left - 0.5));
          expect(action.right, lessThanOrEqualTo(bounds.right + 0.5));
          tester.view.physicalSize = const Size(900, 560);
          await tester.pumpAndSettle();
          expect(
            tester.getRect(refresh).top,
            greaterThan(tester.getRect(title).bottom),
          );
          expect(title.hitTestable(), findsOneWidget);
          expect(tester.takeException(), isNull);
        },
      );
    }
  }

  testWidgets(
    'panel padding and toolbar focus survive high to narrow-short and large text',
    (tester) async {
      _setWindow(tester, const Size(1280, 720));
      final page = Align(
        alignment: Alignment.topLeft,
        child: SizedBox(
          width: 660,
          child: SettingsPageLayout(
            header: const SettingsHeader(
              title: 'Panel heading',
              subtitle:
                  'A meaningful status that stays readable while the window '
                  'is resized and text becomes larger.',
            ),
            toolbar: const TextField(key: ValueKey('responsive-filter')),
            child: ListView(
              key: const ValueKey('responsive-retained-scroll'),
              children: [
                for (var index = 0; index < 20; index++)
                  SizedBox(height: 60, child: Text('Body $index')),
              ],
            ),
          ),
        ),
      );
      await tester.pumpWidget(_host(page));
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(find.text('Panel heading')).dx, 16);
      final headingTop = tester.getTopLeft(find.text('Panel heading')).dy;
      final body = find.byKey(const ValueKey('responsive-retained-scroll'));
      await tester.drag(body, const Offset(0, -280));
      await tester.pumpAndSettle();
      expect(
        tester.getTopLeft(find.text('Panel heading')).dy,
        headingTop,
        reason: 'the high window keeps heading and toolbar fixed',
      );
      final bodyScroll = find.descendant(
        of: body,
        matching: find.byType(Scrollable),
      );
      final bodyPosition = tester.state<ScrollableState>(bodyScroll).position;
      final bodyOffset = bodyPosition.pixels;
      expect(bodyOffset, greaterThan(0));
      final filter = find.byKey(const ValueKey('responsive-filter'));
      await tester.enterText(filter, 'retain filter');
      final before = _editable(tester, filter);
      tester.view.physicalSize = const Size(380, 360);
      await tester.pump();
      expect(tester.takeException(), isNull);
      await tester.pumpAndSettle();
      await tester.pumpWidget(_host(page, scale: 1.5));
      await tester.pumpAndSettle();
      final after = _editable(tester, filter);
      expect(after.controller, same(before.controller));
      expect(after.controller.text, 'retain filter');
      expect(after.focusNode, same(before.focusNode));
      expect(after.focusNode.hasFocus, isTrue);
      expect(
        tester.state<ScrollableState>(bodyScroll).position,
        same(bodyPosition),
      );
      expect(
        bodyPosition.pixels,
        bodyOffset,
        reason: 'resizing a short window must not reset its inner offset',
      );
      tester.testTextInput.enterText('filter continues');
      await tester.pump();
      expect(after.controller.text, 'filter continues');
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'short large-text body drag reaches real final actions and header again',
    (tester) async {
      _setWindow(tester, const Size(420, 380));
      var bodyActions = 0;
      var footerActions = 0;
      var headerActions = 0;
      const finalActionKey = ValueKey('responsive-final-action');
      const bodyKey = ValueKey('responsive-body');
      const footerKey = ValueKey('responsive-footer-action');
      const headerKey = ValueKey('responsive-header-action');
      await tester.pumpWidget(
        _host(
          SettingsPageLayout(
            header: SettingsHeader(
              title: 'Settings / 设置',
              subtitle: 'A meaningful status that remains available at large text sizes.',
              trailing: Wrap(
                spacing: 8,
                runSpacing: 8,
                children: [
                  FilledButton(
                    key: headerKey,
                    onPressed: () => headerActions++,
                    child: const Text('Apply configuration / 应用配置'),
                  ),
                  OutlinedButton(
                    onPressed: () {},
                    child: const Text('Refresh / 刷新'),
                  ),
                ],
              ),
            ),
            toolbar: const TextField(
              decoration: InputDecoration(labelText: 'Filter / 筛选'),
            ),
            footer: Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                const Text('Long footer status / 页脚状态'),
                FilledButton(
                  key: footerKey,
                  onPressed: () => footerActions++,
                  child: const Text('Last footer operation / 末尾操作'),
                ),
              ],
            ),
            child: ListView(
              key: bodyKey,
              children: [
                for (var index = 0; index < 14; index++)
                  SettingsResourceRow(
                    title: 'Configuration $index / 配置 $index',
                    subtitle: 'Complete identifying information / 完整识别信息',
                    actions: [
                      OutlinedButton(
                        onPressed: () {},
                        child: const Text('Review configuration / 检查配置'),
                      ),
                    ],
                  ),
                FilledButton(
                  key: finalActionKey,
                  onPressed: () => bodyActions++,
                  child: const Text('Final body operation / 正文末尾操作'),
                ),
              ],
            ),
          ),
          scale: 1.5,
        ),
      );
      await tester.pumpAndSettle();
      final body = find.byKey(bodyKey);
      expect(
        find.text('Settings / 设置').hitTestable(),
        findsOneWidget,
        reason: 'a tall heading still opens at the top, never auto-scrolls',
      );
      // When the heading fills the viewport, begin in the visible outer area.
      // Once body content appears, subsequent gestures come from the real body.
      await tester.drag(find.byType(NestedScrollView), const Offset(0, -320));
      await tester.pumpAndSettle();
      expect(tester.getSize(body).height, greaterThan(0));
      final bodyScroll = find.descendant(
        of: body,
        matching: find.byType(Scrollable),
      );
      await tester.scrollUntilVisible(
        find.byKey(finalActionKey),
        180,
        scrollable: bodyScroll,
        maxScrolls: 60,
      );
      await tester.pumpAndSettle();
      expect(find.byKey(finalActionKey).hitTestable(), findsOneWidget);
      await tester.tap(find.byKey(finalActionKey));
      expect(bodyActions, 1);
      await tester.ensureVisible(find.byKey(footerKey));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(footerKey));
      expect(footerActions, 1);
      final heading = find.text('Settings / 设置');
      for (
        var gesture = 0;
        gesture < 60 && heading.hitTestable().evaluate().isEmpty;
        gesture++
      ) {
        await tester.drag(find.byType(NestedScrollView), const Offset(0, 240));
        await tester.pumpAndSettle();
      }
      expect(heading.hitTestable(), findsOneWidget);
      // A fully collapsed sliver is offstage. Include it only for the final
      // ensureVisible lookup; the assertions and tap still use normal finders.
      await tester.ensureVisible(find.byKey(headerKey, skipOffstage: false));
      await tester.pumpAndSettle();
      expect(find.byKey(headerKey).hitTestable(), findsOneWidget);
      await tester.tap(find.byKey(headerKey));
      expect(headerActions, 1);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'short editor dialog retains reachable content and wrapped actions',
    (tester) async {
      _setWindow(tester, const Size(380, 360));
      var submitted = 0;
      const submitKey = ValueKey('responsive-dialog-submit');
      await tester.pumpWidget(
        _host(
          SettingsFormDialog(
            title: const Text('Edit configuration / 编辑配置'),
            content: ListView(
              children: [
                for (var index = 0; index < 12; index++)
                  Text('Configuration field $index / 配置字段 $index'),
                const TextField(key: ValueKey('responsive-dialog-last-field')),
              ],
            ),
            actions: [
              TextButton(onPressed: () {}, child: const Text('Cancel / 取消')),
              FilledButton(
                key: submitKey,
                onPressed: () => submitted++,
                child: const Text('Save configuration changes / 保存配置改动'),
              ),
            ],
          ),
          scale: 1.5,
        ),
      );
      await tester.pumpAndSettle();
      final list = find.byType(ListView);
      await tester.scrollUntilVisible(
        find.byKey(const ValueKey('responsive-dialog-last-field')),
        80,
        scrollable: find.descendant(
          of: list,
          matching: find.byType(Scrollable),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find
            .byKey(const ValueKey('responsive-dialog-last-field'))
            .hitTestable(),
        findsOneWidget,
      );
      await tester.ensureVisible(find.byKey(submitKey));
      await tester.pumpAndSettle();
      expect(find.byKey(submitKey).hitTestable(), findsOneWidget);
      await tester.tap(find.byKey(submitKey));
      expect(submitted, 1);
      expect(tester.takeException(), isNull);
    },
  );
}

void _setWindow(WidgetTester tester, Size size) {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = size;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
}

EditableText _editable(WidgetTester tester, Finder field) =>
    tester.widget<EditableText>(
      find.descendant(of: field, matching: find.byType(EditableText)),
    );

bool _focusIsWithin(WidgetTester tester, Finder widget) {
  final target = tester.element(widget);
  final focusContext = FocusManager.instance.primaryFocus?.context;
  var inside = focusContext == target;
  focusContext?.visitAncestorElements((element) {
    if (element == target) inside = true;
    return !inside;
  });
  return inside;
}

bool _hasVisibleFocusOutline(WidgetTester tester, Finder item) => tester
    .widgetList<DecoratedBox>(
      find.descendant(of: item, matching: find.byType(DecoratedBox)),
    )
    .any((widget) {
      final decoration = widget.decoration;
      return decoration is BoxDecoration &&
          decoration.border != null &&
          decoration.border!.top.color.a > 0;
    });

Widget _host(Widget child, {double scale = 1}) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('en'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context).copyWith(textScaler: TextScaler.linear(scale)),
    child: child!,
  ),
  home: Scaffold(body: child),
);

LspServerStateView _fixtureLsp(String status) => LspServerStateView(
  id: 'reused-service-id',
  displayName: 'Same service name',
  configurationPath: '.anywork/lsp/fixture.toml',
  phase: 'failed',
  state: LspUnavailableState(
    checkedAt: 0,
    code: 'fixture',
    message: status,
    retryable: true,
  ),
);

SkillsStateSnapshot _publishedSkills(
  String id,
  String name, {
  List<String> others = const [],
  int revision = 1,
}) => SkillsStateSnapshot.fromState(
  workspaceId: id,
  state: ReadyObservedResource(
    revision: revision,
    updatedAt: 0,
    lastCheckedAt: null,
    value: SkillsStateData(
      configFingerprint: 'route-regression',
      catalogRevision: revision,
      skills: [name, ...others],
      warnings: const [],
      summaries: [
        for (final name in [name, ...others])
          SkillSummaryView(
            name: name,
            description: 'Route-specific skill',
            source: 'project',
            providerId: 'route-test',
            modelInvocable: true,
            userInvocable: true,
            resourceBase: const SkillResourceBaseView(
              SkillResourceBaseKind.opaque,
              'route-test',
            ),
          ),
      ],
    ),
  ),
);

class _ScopedSettingsTransport extends TestDemoStudioTransport {
  final activated = <String>[];
  final lspTargets = <(String, String)>[];
  final resetTargets = <LspProjectResetTarget>[];
  StudioProject? openedLocal;
  final searchTargets = <String>[];
  Completer<void>? deferLocalSearch;
  Completer<void>? lspProbeGate;
  LspStateSnapshot? lspSnapshot;
  final skillCatalogs = <String, SkillsStateSnapshot>{};
  final _skillSources = <String, Set<StreamController<ObservationRawFrame>>>{};

  void publishSkills(String id, SkillsStateSnapshot catalog) {
    skillCatalogs[id] = catalog;
    for (final source
        in _skillSources[id] ??
            const <StreamController<ObservationRawFrame>>{}) {
      if (!source.isClosed) {
        source.add(
          observationSnapshot(StudioObservation.skills.requestFor(id), catalog),
        );
      }
    }
  }

  @override
  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) {
    if (StudioObservation.of(topic) == StudioObservation.skills &&
        skillCatalogs.containsKey(topic.key)) {
      final id = topic.key as String;
      late final StreamController<ObservationRawFrame> controller;
      controller = StreamController<ObservationRawFrame>(
        onListen: () =>
            controller.add(observationSnapshot(topic, skillCatalogs[id]!)),
        onCancel: () {
          final sources = _skillSources[id];
          sources?.remove(controller);
          if (sources?.isEmpty ?? false) _skillSources.remove(id);
        },
      );
      (_skillSources[id] ??= {}).add(controller);
      return TestObservationFrames.controller(controller);
    }
    final state = lspSnapshot;
    if (state == null || StudioObservation.of(topic) != StudioObservation.lsp) {
      return upstream;
    }
    late final StreamController<ObservationRawFrame> controller;
    controller = StreamController<ObservationRawFrame>(
      onListen: () => controller.add(observationSnapshot(topic, state)),
    );
    return TestObservationFrames.controller(controller);
  }

  @override
  Future<StudioProject> openProject(String path) async {
    final project = await super.openProject(path);
    openedLocal = project;
    return project;
  }

  @override
  Future<void> activateProject(String workspaceId) async {
    activated.add(workspaceId);
    await super.activateProject(workspaceId);
  }

  @override
  Future<SkillSearchResultView> searchSkills(
    String workspaceId,
    String query, {
    int limit = 50,
  }) async {
    searchTargets.add(workspaceId);
    final delayed = deferLocalSearch;
    if (workspaceId == 'project-local' && delayed != null) {
      await delayed.future;
      throw StateError('late search for the previous project');
    }
    return super.searchSkills(workspaceId, query, limit: limit);
  }

  @override
  Future<void> probeLspServer(String workspaceId) async {
    lspTargets.add(('probe', workspaceId));
    final gate = lspProbeGate;
    if (gate != null) await gate.future;
    await super.probeLspServer(workspaceId);
  }

  @override
  Future<void> resetLspWorkspace(LspProjectResetTarget target) {
    lspTargets.add(('reset', target.workspaceId));
    resetTargets.add(target);
    return super.resetLspWorkspace(target);
  }
}

Future<void> _pumpUntil(
  WidgetTester tester,
  bool Function() ready,
  String description,
) async {
  for (var frame = 0; frame < 125; frame++) {
    if (ready()) return;
    await tester.pump(const Duration(milliseconds: 16));
  }
  expect(ready(), isTrue, reason: 'Timed out waiting for $description');
}

Future<GoRouter> _startSettings(
  WidgetTester tester, {
  Locale locale = const Locale('en'),
  double scale = 1,
  TestDemoStudioTransport? transport,
  ProjectDirectoryPicker? projectPicker,
}) async {
  final graph = testAppGraph(
    statisticsFeed: const TestStatisticsFeedPort(),
    transport: transport ?? TestDemoStudioTransport(),
    clientId: 'settings-responsive',
  );
  final router = createApplicationRouter();
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'settings responsive teardown',
    );
    router.dispose();
  });
  await pumpClientFuture(
    tester,
    graph.client.bootstrap(),
    'settings responsive bootstrap',
  );
  router.go(
    const SettingsRoute(section: SettingsSection.instructions).location,
  );
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        appGraphProvider.overrideWithValue(graph),
        if (projectPicker != null)
          projectDirectoryPickerProvider.overrideWithValue(projectPicker),
      ],
      child: MaterialApp.router(
        routerConfig: router,
        theme: pureStudioTheme(),
        locale: locale,
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(scale)),
          child: child!,
        ),
      ),
    ),
  );
  await tester.pumpAndSettle();
  return router;
}
