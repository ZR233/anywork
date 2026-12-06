import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/features/shell/sidebar/studio_sidebar.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path/path.dart' as p;
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

import 'support/production_studio_harness.dart';
import 'support/sidebar_fixture.dart';

// Real AppGraph/FRB/SQLite, production routes and production Studio shell.
// The caller supplies an isolated ANYWORK_HOME, a disposable project root and
// this Thread's artifact directory. No Driver requestData protocol or copied
// sidebar renderer participates.
void main() {
  final binding = IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  WidgetController.hitTestWarningShouldBeFatal = true;

  final projectsRoot = Platform.environment['ANYWORK_SIDEBAR_PROJECTS'];
  if (Platform.environment['ANYWORK_HOME'] case final home?
      when home.trim().isNotEmpty) {
    // The production composition consumes this isolated home.
  } else {
    throw StateError('Supply an isolated ANYWORK_HOME');
  }
  if (projectsRoot == null || projectsRoot.trim().isEmpty) {
    throw StateError('Supply ANYWORK_SIDEBAR_PROJECTS');
  }

  late ProductionStudioHarness harness;
  late SidebarFixture fixture;
  late String projectPath;
  var harnessReady = false;
  var fixtureReady = false;
  const longTitle = '侧栏原生集成长标题用于验证抽屉内会话行在放大字体和狭窄窗口下仍保持单行省略且不会产生布局溢出';

  setUpAll(() async {
    final project = Directory(
      p.join(projectsRoot, 'sidebar-project-with-a-very-long-visible-name'),
    );
    await _prepareSyntheticGitProject(project);
    projectPath = await project.resolveSymbolicLinks();
    harness = await ProductionStudioHarness.start(
      binding: binding,
      artifactsEnvironmentVariable: 'ANYWORK_SIDEBAR_ARTIFACTS',
    );
    harnessReady = true;
    fixture = await SidebarFixture.create(
      graph: harness.graph,
      projectPath: projectPath,
    );
    fixtureReady = true;
  });

  tearDownAll(() async {
    try {
      if (fixtureReady) {
        try {
          await fixture.settle(harness.graph);
        } finally {
          await fixture.close();
        }
      }
    } finally {
      if (harnessReady) await harness.close();
    }
  });

  testWidgets(
    'production sidebar interactions, project archive, and confirmed delete update canonical Client state',
    (tester) async {
      final scene = await harness.mount(tester);
      addTearDown(scene.dispose);
      final captureRequested =
          Platform
              .environment['ANYWORK_PRESENTATION_SCREENSHOTS']
              ?.isNotEmpty ??
          false;
      final project = fixture.project;
      final projectRow = find.byKey(StudioDriverKeys.projectRow(project.id));
      final threadRow = find.byKey(
        StudioDriverKeys.threadRow(fixture.thread.id),
      );
      final runningRow = find.byKey(
        StudioDriverKeys.threadRow(fixture.runningThread.id),
      );
      final attentionRow = find.byKey(
        StudioDriverKeys.threadRow(fixture.attentionThread.id),
      );
      await scene.until(
        () {
          final idle = fixture.threadSnapshot(fixture.thread.id);
          final running = fixture.threadSnapshot(fixture.runningThread.id);
          final attention = fixture.threadSnapshot(fixture.attentionThread.id);
          final idleBackend = idle?.backend;
          final runningBackend = running?.backend;
          final attentionBackend = attention?.backend;
          return projectRow.evaluate().length == 1 &&
              idleBackend is NativeAgentBackendView &&
              idleBackend.status == ThreadStatusView.idle &&
              idle?.workspaceMode.isWorktree == true &&
              runningBackend is NativeAgentBackendView &&
              runningBackend.status.isActive &&
              runningBackend.status != ThreadStatusView.waitingInteraction &&
              attentionBackend is NativeAgentBackendView &&
              attentionBackend.status == ThreadStatusView.waitingInteraction;
        },
        'canonical idle/worktree, running and attention threads are visible',
        timeout: const Duration(seconds: 60),
      );
      await scene.until(
        () => fixture.provider.requests > 0,
        'root thread exercised the loopback provider',
      );
      expect(
        find.byKey(StudioDriverKeys.threadWorkspaceMode(fixture.thread.id)),
        findsOneWidget,
      );
      if (captureRequested) {
        await scene.capture('sidebar-wide');
      }

      await tester.tap(
        find.byKey(const ValueKey<String>('sidebar-filter-running')),
      );
      await scene.until(
        () =>
            runningRow.evaluate().length == 1 &&
            threadRow.evaluate().isEmpty &&
            attentionRow.evaluate().isEmpty,
        'running filter is backed by canonical active status',
      );
      final runningFrame = await _queryDirectory(
        scene,
        DirectoryQuery(
          workspaceId: project.id,
          filter: DirectoryFilter.running,
        ),
      );
      expect(runningFrame.threadIds, contains(fixture.runningThread.id));
      expect(
        runningFrame.threadIds,
        isNot(contains(fixture.attentionThread.id)),
      );

      await tester.tap(
        find.byKey(const ValueKey<String>('sidebar-filter-attention')),
      );
      await scene.until(
        () =>
            attentionRow.evaluate().length == 1 &&
            threadRow.evaluate().isEmpty &&
            runningRow.evaluate().isEmpty,
        'attention filter is backed by waitingInteraction status',
      );
      final attentionFrame = await _queryDirectory(
        scene,
        DirectoryQuery(
          workspaceId: project.id,
          filter: DirectoryFilter.attention,
        ),
      );
      expect(attentionFrame.threadIds, contains(fixture.attentionThread.id));

      await tester.tap(
        find.byKey(const ValueKey<String>('sidebar-filter-all')),
      );
      await scene.until(
        () =>
            threadRow.evaluate().length == 1 &&
            runningRow.evaluate().length == 1 &&
            attentionRow.evaluate().length == 1,
        'all filter restores all canonical status classes',
      );

      // In touch layout the center of the row can belong to a quick action.
      final threadTitle = find.descendant(
        of: threadRow,
        matching: find.text(fixture.thread.title),
      );
      await tester.ensureVisible(threadTitle);
      await tester.tap(threadTitle.hitTestable());
      await scene.until(
        () =>
            scene.graph.client.selection.state.selectedThreadId ==
            fixture.thread.id,
        'thread row selects the canonical Client thread',
      );

      final pointer = await tester.createGesture(
        kind: ui.PointerDeviceKind.mouse,
      );
      await pointer.addPointer(location: tester.getCenter(threadRow));
      addTearDown(pointer.removePointer);
      await pointer.moveTo(tester.getCenter(threadRow));
      await tester.pump();
      await tester.tap(
        find.byKey(StudioDriverKeys.pinThread(fixture.thread.id)),
      );
      await scene.until(
        () =>
            scene
                .graph
                .client
                .settings
                .state
                .canonical
                ?.state
                .value
                ?.general
                .pinnedThreadIds
                .contains(fixture.thread.id) ==
            true,
        'pin reaches canonical Client settings',
      );
      await scene.until(
        () => threadRow.evaluate().length == 1,
        'pinned demand renders the canonical thread row',
      );
      await pointer.moveTo(tester.getCenter(threadRow));
      await tester.pump();

      Future<void> openThreadMenu() async {
        final visibleRow = threadRow.hitTestable();
        await tester.ensureVisible(threadRow);
        await scene.until(
          () => visibleRow.evaluate().length == 1,
          'thread row is in the interactive sidebar',
        );
        // A reopened drawer can place a new row under the last mouse position.
        // Enter the current row after its layout is ready to expose its actions.
        await pointer.moveTo(
          tester.getTopLeft(visibleRow) - const Offset(0, 2),
        );
        await tester.pump();
        await pointer.moveTo(tester.getCenter(visibleRow));
        final menu = find.descendant(
          of: visibleRow,
          matching: find.byKey(StudioDriverKeys.threadMenu(fixture.thread.id)),
        );
        final button = find.descendant(
          of: menu,
          matching: find.byType(IconButton),
        );
        final trigger = button.hitTestable();
        try {
          await scene.until(
            () => trigger.evaluate().length == 1,
            'thread menu trigger receives pointer events',
          );
        } on StateError catch (error) {
          throw StateError(
            '$error. Mounted triggers: ${button.evaluate().length}, '
            'hit-testable rows: ${visibleRow.evaluate().length}',
          );
        }
        await pointer.moveTo(tester.getCenter(trigger));
        await tester.pump();
        await pointer.down(tester.getCenter(trigger));
        await pointer.up();
      }

      await openThreadMenu();
      final renameAction = find
          .byKey(StudioDriverKeys.renameThread(fixture.thread.id))
          .hitTestable();
      await scene.until(
        () => renameAction.evaluate().length == 1,
        'thread menu rename action receives pointer events',
      );
      await tester.tap(renameAction);
      final renameInput = find.byKey(
        StudioDriverKeys.renameThreadInput(fixture.thread.id),
      );
      await scene.until(
        () => renameInput.evaluate().length == 1,
        'rename dialog opens',
      );
      await tester.enterText(renameInput, longTitle);
      await tester.tap(
        find.byKey(StudioDriverKeys.renameThreadSave(fixture.thread.id)),
      );
      await scene.until(
        () => fixture.threadSnapshot(fixture.thread.id)?.title == longTitle,
        'renamed title reaches the canonical directory',
      );

      await openThreadMenu();
      final archiveAction = find
          .byKey(StudioDriverKeys.archiveThread(fixture.thread.id))
          .hitTestable();
      await scene.until(
        () => archiveAction.evaluate().length == 1,
        'thread menu archive action receives pointer events',
      );
      await tester.tap(archiveAction);
      await scene.until(
        () =>
            find
                .byKey(StudioDriverKeys.archiveThreadConfirm)
                .evaluate()
                .length ==
            1,
        'archive confirmation opens',
      );
      final archiveL10n = tester
          .element(find.byKey(StudioDriverKeys.archiveThreadConfirm))
          .l10n;
      expect(
        find.text(archiveL10n.sidebarArchiveSessionConfirmBody),
        findsOneWidget,
      );
      expect(
        find.text(archiveL10n.sidebarDeleteSessionConfirmBody),
        findsNothing,
      );
      final archivedToggle = find.byKey(
        const ValueKey<String>('sidebar-archived'),
      );
      await tester.tap(find.byKey(StudioDriverKeys.archiveThreadConfirm));
      await scene.until(
        () =>
            threadRow.evaluate().isEmpty &&
            archivedToggle.hitTestable().evaluate().length == 1,
        'archived canonical thread leaves the live directory and navigation is ready',
      );
      final archivedFrame = await _queryDirectory(
        scene,
        DirectoryQuery(workspaceId: project.id, archived: true),
      );
      expect(archivedFrame.threadIds, contains(fixture.thread.id));

      await tester.tap(archivedToggle, kind: ui.PointerDeviceKind.mouse);
      await scene.until(
        () =>
            threadRow.evaluate().length == 1 &&
            find
                    .byKey(StudioDriverKeys.threadMenu(fixture.thread.id))
                    .evaluate()
                    .length ==
                1,
        'archived view loads the canonical archived thread and workspace',
      );
      await pointer.moveTo(tester.getCenter(threadRow));
      await tester.pump();
      if (captureRequested) {
        await scene.capture('sidebar-archived');
      }
      expect(
        find.byKey(ValueKey('thread-restore-${fixture.thread.id}')),
        findsOneWidget,
      );
      await tester.tap(
        find.byKey(ValueKey('thread-restore-${fixture.thread.id}')),
      );
      await scene.until(
        () => threadRow.evaluate().isEmpty,
        'restore removes the thread from the archived query',
      );
      final afterRestore = await _queryDirectory(
        scene,
        DirectoryQuery(workspaceId: project.id, archived: true),
      );
      expect(afterRestore.threadIds, isNot(contains(fixture.thread.id)));
      await tester.tap(find.byKey(const ValueKey<String>('sidebar-archived')));
      await scene.until(
        () =>
            threadRow.evaluate().length == 1 &&
            fixture.threadSnapshot(fixture.thread.id)?.archived == false &&
            fixture.threadSnapshot(fixture.thread.id)?.title == longTitle,
        'restored thread returns to the live canonical directory',
      );

      // Project archive confirmation preserves or removes only the canonical target.
      final archiveDirectory = Directory(
        '${Directory(projectPath).parent.path}/sidebar-project-close-target',
      );
      await _prepareSyntheticGitProject(archiveDirectory);
      final archiveProject = await harness.openProject(
        scene,
        archiveDirectory.absolute.path,
      );
      final archiveProjectRow = find.byKey(
        StudioDriverKeys.projectRow(archiveProject.id),
      );
      try {
        await scene.until(
          () => archiveProjectRow.evaluate().length == 1,
          'independent canonical project appears in the compact drawer',
        );
      } catch (error, stack) {
        await _writeArchiveTargetDiagnostic(scene, tester, archiveProject.id);
        Error.throwWithStackTrace(error, stack);
      }
      await tester.ensureVisible(archiveProjectRow);
      await pointer.moveTo(tester.getCenter(archiveProjectRow));
      await tester.pump();

      final projectMenu = find.byKey(
        StudioDriverKeys.projectMenu(archiveProject.id),
      );
      Finder projectMenuTrigger() =>
          find.descendant(of: projectMenu, matching: find.byType(IconButton));
      Future<void> openProjectArchiveDialog() async {
        await tester.tap(projectMenuTrigger());
        final archiveProjectAction = find
            .byKey(const ValueKey<String>('project-close'))
            .hitTestable();
        await scene.until(
          () => archiveProjectAction.evaluate().length == 1,
          'project menu archive action receives pointer events',
        );
        await tester.tap(archiveProjectAction);
        await scene.until(
          () =>
              find
                  .byKey(const ValueKey<String>('archive-project-dialog'))
                  .evaluate()
                  .length ==
              1,
          'project archive warning opens',
        );
        expect(
          find.descendant(
            of: find.byKey(const ValueKey<String>('archive-project-dialog')),
            matching: find.textContaining(archiveProject.name),
          ),
          findsWidgets,
        );
      }

      await openProjectArchiveDialog();
      await tester.tap(
        find.byKey(const ValueKey<String>('archive-project-cancel')),
      );
      await scene.until(
        () =>
            find
                .byKey(const ValueKey<String>('archive-project-dialog'))
                .evaluate()
                .isEmpty &&
            (scene.graph.client.project.state.projects?.values ?? const []).any(
              (project) => project.id == archiveProject.id,
            ) &&
            archiveProjectRow.evaluate().length == 1,
        'cancel preserves the canonical project',
      );

      await pointer.moveTo(tester.getCenter(archiveProjectRow));
      await tester.pump();
      await openProjectArchiveDialog();
      await tester.tap(
        find.byKey(const ValueKey<String>('archive-project-confirm')),
      );
      await scene.until(
        () =>
            (scene.graph.client.project.state.projects?.values ?? const [])
                .every((project) => project.id != archiveProject.id) &&
            (scene.graph.client.project.state.projects?.values ?? const []).any(
              (project) => project.id == fixture.project.id,
            ) &&
            archiveProjectRow.evaluate().isEmpty,
        'confirm removes only the target from the canonical project directory',
      );

      // Confirmed delete commits and its canonical directory observation removes the root.
      final client = scene.graph.client;
      final deletedThreadId = fixture.thread.id;
      final target = fixture.threadSnapshot(deletedThreadId);
      if (target == null) {
        throw StateError('Delete target has no canonical metadata');
      }
      final targetTitle = target.title;
      final query = DirectoryQuery(workspaceId: project.id);
      final directory = client.threadDirectory.observeThreads(
        query,
        DirectoryWindow(),
      );
      try {
        var baseline = directory.state.value;
        if (baseline.frame == null &&
            baseline.error == null &&
            !baseline.closed) {
          baseline = await directory.state
              .waitFor(
                (state) =>
                    state.frame != null || state.error != null || state.closed,
              )
              .timeout(const Duration(seconds: 30));
        }
        if (baseline.error case final error?) {
          throw StateError('Delete baseline directory failed: $error');
        }
        final baselineFrame = baseline.frame;
        if (baseline.closed || baselineFrame == null) {
          throw StateError(
            'Delete baseline directory closed without a canonical frame',
          );
        }
        expect(
          baselineFrame.threadIds.contains(deletedThreadId),
          isTrue,
          reason: 'the held canonical directory must first contain the target',
        );

        final compact =
            tester.view.physicalSize.width / tester.view.devicePixelRatio < 960;
        if (compact) {
          final shell = find.byKey(StudioDriverKeys.shell);
          final scaffold = find
              .ancestor(of: shell, matching: find.byType(Scaffold))
              .first;
          final scaffoldState = tester.state<ScaffoldState>(scaffold);
          if (!scaffoldState.isDrawerOpen) {
            await tester.tap(
              find.byKey(const ValueKey<String>('sidebar-toggle')),
            );
            await scene.until(
              () => scaffoldState.isDrawerOpen,
              'compact shell opens the production navigation drawer',
            );
          }
        }

        await scene.until(
          () => projectRow.evaluate().length == 1,
          'target project appears in the actual sidebar',
        );
        if (threadRow.evaluate().isEmpty) {
          await tester.tap(
            find.byKey(StudioDriverKeys.projectExpand(project.id)),
          );
        }
        await scene.until(
          () => threadRow.evaluate().length == 1,
          'target root is available in the actual sidebar',
        );
        await openThreadMenu();
        final deleteAction = find
            .byKey(StudioDriverKeys.deleteThread(deletedThreadId))
            .hitTestable();
        await scene.until(
          () => deleteAction.evaluate().length == 1,
          'thread menu delete action receives pointer events',
        );
        await tester.tap(deleteAction, kind: ui.PointerDeviceKind.mouse);
        final dialog = find.byKey(
          StudioDriverKeys.deleteThreadDialog(deletedThreadId),
        );
        await scene.until(
          () => dialog.evaluate().length == 1,
          'permanent delete confirmation opens',
        );
        final dialogL10n = tester.element(dialog).l10n;
        expect(
          find.text(dialogL10n.sidebarDeleteSessionConfirmTitle(targetTitle)),
          findsOneWidget,
        );
        expect(
          find.text(dialogL10n.sidebarDeleteSessionConfirmBody),
          findsOneWidget,
        );
        expect(
          find.text(dialogL10n.sidebarArchiveSessionConfirmBody),
          findsNothing,
        );

        await tester.tap(
          find.byKey(StudioDriverKeys.deleteThreadConfirm(deletedThreadId)),
        );
        await scene.until(
          () => dialog.evaluate().isEmpty,
          'delete confirmation closes',
        );
        await scene.until(
          () {
            final operation = client.mutations
                .latest('delete:$deletedThreadId')
                ?.state
                .value;
            return operation?.receipt != null ||
                operation?.failurePhase != null;
          },
          'delete command settles',
          timeout: const Duration(seconds: 60),
        );
        final operation = client.mutations
            .latest('delete:$deletedThreadId')
            ?.state
            .value;
        if (operation == null) {
          throw StateError('Delete command did not register a mutation');
        }
        if (operation.failurePhase case final failure?) {
          throw StateError(
            'Delete command failed in $failure: ${operation.error}',
          );
        }
        final receipt = operation.receipt;
        if (receipt == null) {
          throw StateError('Delete command settled without a commit receipt');
        }
        final directoryTargets = receipt.targets
            .where((stamp) => stamp.resourceKey == 'thread-directory')
            .toList(growable: false);
        if (directoryTargets.isEmpty) {
          throw StateError(
            'Delete receipt is missing a thread-directory stamp',
          );
        }
        final deletionStamp = directoryTargets.first;

        final deletedState = await directory.state
            .waitFor((state) {
              if (state.error != null || state.closed) return true;
              final frame = state.frame;
              return frame != null &&
                  frame.stamp.covers(deletionStamp) &&
                  !frame.threadIds.contains(deletedThreadId);
            })
            .timeout(const Duration(seconds: 60));
        if (deletedState.error case final error?) {
          throw StateError('Delete directory observation failed: $error');
        }
        if (deletedState.closed) {
          throw StateError(
            'Delete directory observation closed before confirming removal',
          );
        }
        final deletedFrame = deletedState.frame;
        if (deletedFrame == null ||
            !deletedFrame.stamp.covers(deletionStamp) ||
            deletedFrame.threadIds.contains(deletedThreadId)) {
          throw StateError(
            'Canonical directory did not confirm deletion of $deletedThreadId',
          );
        }
        expect(tester.takeException(), isNull);
      } finally {
        await directory.release();
      }
    },
    timeout: const Timeout(Duration(minutes: 6)),
  );
}

Future<ThreadDirectoryFrame> _queryDirectory(
  ProductionStudioScene scene,
  DirectoryQuery query,
) async {
  final observation = scene.graph.client.threadDirectory.observeThreads(
    query,
    DirectoryWindow(),
  );
  try {
    final state = await observation.state
        .waitFor(
          (state) => state.frame != null || state.error != null || state.closed,
        )
        .timeout(const Duration(seconds: 30));
    if (state.error case final error?) {
      throw StateError('Sidebar directory query failed: $error');
    }
    final frame = state.frame;
    if (state.closed || frame == null) {
      throw StateError('Sidebar directory query closed without a frame');
    }
    return frame;
  } finally {
    await observation.release();
  }
}

Future<void> _writeArchiveTargetDiagnostic(
  ProductionStudioScene scene,
  WidgetTester tester,
  String targetProjectId,
) async {
  final canonicalProjects =
      scene.graph.client.project.state.projects?.values ??
      const <StudioProject>[];
  final sidebarFinder = find.byType(StudioSidebar);
  final sidebar = sidebarFinder.evaluate().length == 1
      ? tester.widget<StudioSidebar>(sidebarFinder)
      : null;
  final data = sidebar?.data;
  final filters = find.byType(SidebarFilters);
  final footer = find.byType(SidebarFooter);
  final search = find.byKey(const ValueKey<String>('sidebar-search'));
  final statuses = tester.widgetList<SidebarPageStatus>(
    find.byType(SidebarPageStatus),
  );
  Map<String, Object?> windows(String prefix) => {
    for (final status in statuses.where((status) => status.keyPrefix == prefix))
      status.workspaceId: {
        'threadIds': status.window.threadIds,
        'loading': status.window.loading,
        'error': status.window.error,
        'loaded': status.window.loaded,
        'hasMore': status.window.hasMore,
        'hasPrevious': status.window.hasPrevious,
      },
  };

  await File(
    '${scene.harness.artifacts.path}/sidebar-archive-target-diagnostic.json',
  ).writeAsString(
    const JsonEncoder.withIndent('  ').convert({
      'targetProjectId': targetProjectId,
      'canonicalProjectIds': canonicalProjects
          .map((project) => project.id)
          .toList(growable: false),
      'viewProjectIds': data?.projectIds,
      'renderedCanonicalProjectIds': canonicalProjects
          .where(
            (project) => find
                .byKey(StudioDriverKeys.projectRow(project.id))
                .evaluate()
                .isNotEmpty,
          )
          .map((project) => project.id)
          .toList(growable: false),
      'selectedProjectId': data?.selectedProjectId,
      'selectedThreadId': scene.graph.client.selection.state.selectedThreadId,
      'filter': filters.evaluate().length == 1
          ? tester.widget<SidebarFilters>(filters).selected.name
          : null,
      'archived': footer.evaluate().length == 1
          ? tester.widget<SidebarFooter>(footer).archived
          : null,
      'search': search.evaluate().length == 1
          ? tester.widget<TextField>(search).controller?.text
          : null,
      'windows': windows('sidebar'),
      'pinnedWindows': windows('sidebar-pinned'),
    }),
    flush: true,
  );
}

Future<void> _prepareSyntheticGitProject(Directory project) async {
  if (await project.exists()) {
    throw StateError('Synthetic project path must be new: ${project.path}');
  }
  await project.create(recursive: true);
  await File('${project.path}/README.md')
      .writeAsString('# Sidebar integration fixture\n', flush: true);
  await _runGit(project, [
    '-c',
    'init.templateDir=',
    'init',
    '--quiet',
    '--initial-branch=main',
  ]);
  await _runGit(project, ['add', 'README.md']);
  await _runGit(project, [
    '-c',
    'user.name=Sidebar Integration',
    '-c',
    'user.email=sidebar-integration.invalid',
    '-c',
    'commit.gpgSign=false',
    '-c',
    'core.hooksPath=/dev/null',
    'commit',
    '--quiet',
    '-m',
    'fixture',
  ]);
}

Future<void> _runGit(Directory project, List<String> arguments) async {
  final result = await Process.run(
    'git',
    arguments,
    workingDirectory: project.path,
  );
  if (result.exitCode == 0) return;
  throw StateError(
    'Synthetic fixture git ${arguments.join(' ')} failed '
    '(${result.exitCode}): ${result.stderr}',
  );
}
