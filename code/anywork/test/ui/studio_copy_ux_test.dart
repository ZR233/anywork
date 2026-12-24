import 'dart:ui' show PointerDeviceKind;

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/widgets/acp_permission_dock.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_view_state.dart';
import 'package:anywork/src/features/conversation/composer/views/composer_support_views.dart';
import 'package:anywork/src/features/conversation/interactions/state/interaction_payload.dart';
import 'package:anywork/src/features/conversation/interactions/views/tool_approval_view.dart';
import 'package:anywork/src/features/conversation/interactions/widgets/interaction_widgets.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/plan_detail_connector.dart';
import 'package:anywork/src/features/conversation/timeline/view_models/plan_document_view_model.dart';
import 'package:anywork/src/features/settings/settings_lsp_tab.dart';
import 'package:anywork/src/features/settings/mcp_catalog_view.dart';
import 'package:anywork/src/features/settings/settings_views.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/project_store.dart';
import 'package:anywork/src/shared/studio_code_block.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_messages.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  for (final language in [null, 'Dart']) {
    testWidgets('code copies verbatim with language=$language', (tester) async {
      final clipboard = _recordClipboard();
      const code = '  final value = 42;\n  print(value);\n';
      await tester.pumpWidget(
        _app(StudioCodeBlock(text: code, language: language)),
      );

      final copy = find.byTooltip('Copy code');
      await _tapCopy(tester, copy);
      expect(clipboard, [code]);
      expect(find.byTooltip('Copied!'), findsOneWidget);
      await tester.pump(const Duration(milliseconds: 1500));
      expect(copy, findsOneWidget);
    });
  }

  testWidgets('code block lets its parent own the copy action', (tester) async {
    await tester.pumpWidget(
      _app(const StudioCodeBlock(text: 'code', showCopyButton: false)),
    );

    expect(find.byTooltip('Copy code'), findsNothing);
    expect(find.text('code'), findsOneWidget);
  });

  testWidgets('danger notices select and copy, ordinary notices select only', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    const message = 'Service failed';
    await tester.pumpWidget(
      _app(
        const SelectionArea(
          child: StudioNotice(
            icon: Icons.error_outline,
            tone: StudioNoticeTone.danger,
            title: 'Error',
            message: message,
          ),
        ),
      ),
    );
    expect(find.byType(SelectableRegion), findsOneWidget);
    await _copySelection(tester, find.text(message));
    await _tapCopy(tester, find.byTooltip('Copy'));
    expect(clipboard, [message, 'Error\n$message']);

    await tester.pumpWidget(
      _app(const StudioNotice(icon: Icons.info_outline, message: message)),
    );
    expect(find.byTooltip('Copy'), findsNothing);
    await _copySelection(tester, find.text(message));
    expect(clipboard.last, message);
  });

  testWidgets('info chip text can be selected or copied as a whole', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    const path = '/workspace/repo';
    await tester.pumpWidget(
      _app(const InfoChip(icon: Icons.folder, label: path, copyable: true)),
    );

    await _copySelection(tester, find.text(path));
    await _tapCopy(tester, find.byTooltip('Copy'));
    expect(clipboard, [path, path]);
  });

  testWidgets('tool approval copies the directory and selects submit errors', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    final controller = TextEditingController();
    addTearDown(controller.dispose);
    const error = 'Approval failed';
    const path = '/workspace/tool';
    await tester.pumpWidget(
      _app(
        ToolApprovalView(
          payload: const InteractionPayloadSnapshot(
            rawBody: '',
            summary: '',
            toolName: 'tool',
            formattedArguments: '',
            workingDirectory: path,
            questions: [],
          ),
          enabled: true,
          error: error,
          reasonController: controller,
          onReasonChanged: (_) {},
          onApprove: () {},
          onDeny: () {},
        ),
      ),
    );

    await _tapCopy(tester, find.byTooltip('Copy'));
    await _copySelection(tester, find.text(error));
    expect(clipboard, [path, error]);
  });

  testWidgets('ACP permission keeps full paths copyable in a narrow dock', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    const path = '/workspace/my-long-directory/really-long/source/file.dart';
    const error = 'Request expired';
    await tester.pumpWidget(
      _app(
        SizedBox(
          width: 300,
          child: AcpPermissionDock(
            state: const AcpPermissionDockViewState(
              pendingCount: 2,
              errorMessage: error,
              activeRequest: AcpPermissionRequestPresentation(
                id: 'permission',
                title: 'Edit',
                locations: [path],
                options: [],
              ),
            ),
            onSelectOption: (_, _) {},
            onCancel: (_) {},
          ),
        ),
      ),
    );

    await _tapCopy(tester, find.byTooltip('Copy'));
    await _copySelection(tester, find.text(error));
    await _copySelection(tester, find.text('Edit'));
    expect(clipboard, [path, error, 'Edit']);
    expect(tester.takeException(), isNull);
  });

  testWidgets('plan load error selects and copies without replacing retry', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    const error = 'Invalid plan document';
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          planDocumentProvider('thread')
              .overrideWith((ref) async => throw const FormatException(error)),
        ],
        child: _app(
          const SizedBox(
            height: 400,
            child: PlanDetailConnector(threadId: 'thread', identity: 'plan'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await _copySelection(tester, find.text(error));
    await _tapCopy(tester, find.byTooltip('Copy'));
    expect(clipboard, [error, error]);
    expect(find.byKey(const ValueKey('plan-document-retry')), findsOneWidget);
  });

  testWidgets('composer details stay within a narrow, localized nested app', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    const error = 'Stop failed';
    const surfaceKey = ValueKey('composer-preview-surface');
    final copy = find.byKey(const ValueKey('composer-exception-copy'));
    await tester.pumpWidget(
      MaterialApp(
        home: Align(
          alignment: Alignment.centerLeft,
          child: SizedBox(
            key: surfaceKey,
            width: 320,
            height: 450,
            child: _app(
              const InteractionStopView(
                state: InteractionStopViewState(
                  executionId: null,
                  pending: false,
                  stopping: false,
                  failure: StudioFailure(
                    code: StudioFailureCode.conflict,
                    message: error,
                    retryable: true,
                    correlationId: '',
                  ),
                ),
                onStop: null,
              ),
            ),
          ),
        ),
      ),
    );

    expect(
      find.byKey(const ValueKey('interaction-stop-failure')),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const ValueKey('composer-exception-details')));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
    final viewport = tester.getRect(find.byKey(surfaceKey));
    final dialog = tester.getRect(find.byType(AlertDialog));
    expect(dialog.left, greaterThanOrEqualTo(viewport.left));
    expect(dialog.right, lessThanOrEqualTo(viewport.right));
    await tester.tap(copy);
    await tester.pump();
    expect(clipboard, [error]);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('MCP diagnostics select and copy; server error keeps its key', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    const configError = 'invalid-toml: Invalid table';
    const serverError = 'Missing executable';
    const info = 'Disabled by config';
    const scope = HostMcpScope();
    await tester.pumpWidget(
      _app(
        McpCatalogView(
          scope: scope,
          aliases: const [],
          ready: true,
          onScope: (_) {},
          onAdd: () {},
          onRefresh: () {},
          onRepair: (_) {},
          onDelete: (_, _, _) {},
          onDetect: () {},
          onChoose: () {},
          onToggle: (_, _) {},
          onEdit: (_, _) {},
          onDisable: (_) {},
          diagnostics: [
            McpDocumentDiagnostic(
              document: McpDocumentRef(
                scope: scope,
                relativePath: 'mcp/invalid.toml',
              ),
              code: 'invalid-toml',
              message: 'Invalid table',
            ),
          ],
          entries: [
            McpCatalogEntry(
              id: 'broken',
              configStatus: McpConfigStatusKind.missingPrereq,
              effectiveSource: McpEffectiveSource.hostServer,
              message: serverError,
            ),
            McpCatalogEntry(
              id: 'disabled',
              configStatus: McpConfigStatusKind.disabled,
              effectiveSource: McpEffectiveSource.hostServer,
              message: info,
            ),
          ],
        ),
      ),
    );
    await tester.pumpAndSettle();

    await _copySelection(tester, find.text(configError));
    await _tapCopy(
      tester,
      find.descendant(
        of: find.byKey(const ValueKey('mcp-diagnostic-mcp/invalid.toml')),
        matching: find.byTooltip('Copy'),
      ),
    );
    await _copySelection(
      tester,
      find.byKey(StudioDriverKeys.mcpServerError('broken')),
    );
    await _tapCopy(
      tester,
      find.descendant(
        of: find.byKey(StudioDriverKeys.mcpServerRow('broken')),
        matching: find.byTooltip('Copy'),
      ),
    );
    expect(find.text(info), findsNothing);
    await tester.ensureVisible(find.text('disabled'));
    await tester.tap(find.text('disabled'));
    await tester.pumpAndSettle();
    await _copySelection(tester, find.text(info));
    expect(
      find.descendant(
        of: find.byKey(StudioDriverKeys.mcpServerRow('disabled')),
        matching: find.byTooltip('Copy'),
      ),
      findsNothing,
    );
    expect(clipboard, [
      configError,
      configError,
      serverError,
      serverError,
      info,
    ]);
  });

  testWidgets(
    'narrow project MCP keeps searchable details folded and copyable',
    (tester) async {
      final clipboard = _recordClipboard();
      await tester.binding.setSurfaceSize(const Size(320, 720));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      const scope = SshMcpScope(sshAlias: 'gpu-box');
      final path = 'mcp/host/${List.filled(3, 'abcdef0123456789').join()}.toml';
      final command =
          '/opt/tools/${List.filled(3, 'long-command-argument').join()}';
      await tester.pumpWidget(
        _app(
          Builder(
            builder: (context) => MediaQuery(
              data: MediaQuery.of(context)
                  .copyWith(textScaler: const TextScaler.linear(1.5)),
              child: McpCatalogView.readOnly(
                scope: scope,
                ready: true,
                onManage: () {},
                diagnostics: const [],
                entries: [
                  McpCatalogEntry(
                    id: 'docs',
                    document: McpDocumentRef(
                      scope: const HostMcpScope(),
                      relativePath: path,
                    ),
                    configStatus: McpConfigStatusKind.disabled,
                    effectiveSource: McpEffectiveSource.inheritedHostServer,
                    inheritedFromHost: true,
                    executionLocation: const HostLocalMcpExecutionLocation(),
                    transport: 'stdio',
                    endpointSummary: command,
                  ),
                  const McpCatalogEntry(
                    id: 'other',
                    configStatus: McpConfigStatusKind.enabled,
                    effectiveSource: McpEffectiveSource.sshOverrideServer,
                  ),
                ],
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text(path), findsNothing);
      expect(find.text(command), findsNothing);
      expect(find.byType(Switch), findsNothing);
      expect(find.byKey(const ValueKey('mcp-more-docs')), findsNothing);
      expect(find.byKey(const ValueKey('mcp-create-document')), findsNothing);

      await tester.enterText(
        find.byKey(const ValueKey('mcp-search')),
        'long-command-argument',
      );
      await tester.pumpAndSettle();
      expect(find.text('other'), findsNothing);
      expect(find.text('From this computer'), findsOneWidget);
      expect(find.text('Disabled'), findsOneWidget);
      expect(find.text(command), findsNothing);
      await tester.tap(find.text('docs'));
      await tester.pumpAndSettle();

      for (final value in [path, command]) {
        final detail = find.ancestor(
          of: find.text(value),
          matching: find.byType(StudioDiagnosticText),
        );
        await _tapCopy(
          tester,
          find.descendant(of: detail, matching: find.byTooltip('Copy')),
        );
      }
      expect(clipboard, [path, command]);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('LSP diagnostics select text and copy unavailable errors', (
    tester,
  ) async {
    final clipboard = _recordClipboard();
    await tester.binding.setSurfaceSize(const Size(1100, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    const error = 'Binary not found';
    const activity = 'Indexing files';
    const info = 'Waiting for handshake';
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          projectStoreProvider.overrideWithValue(const ProjectStoreState()),
          settingsLspViewProvider((visible: true, workspaceId: null))
              .overrideWithValue(
                SettingsLspView(
                  workspaceId: null,
                  runtimeRevision: 0,
                  sync: DomainSyncStatus.ready,
                  runtime: LspStateSnapshot(
                    workspaces: const [
                      LspWorkspaceStateView(
                        executorId: 'host',
                        workspaceRoot: '/workspace',
                        servers: [
                          LspServerStateView(
                            id: 'broken',
                            displayName: 'Broken server',
                            configurationPath: '/config/broken.toml',
                            phase: 'ready',
                            state: LspUnavailableState(
                              checkedAt: 0,
                              code: 'missing',
                              message: error,
                              retryable: false,
                            ),
                          ),
                          LspServerStateView(
                            id: 'busy',
                            displayName: 'Busy server',
                            configurationPath: '/config/busy.toml',
                            phase: 'ready',
                            state: LspAvailableState(
                              checkedAt: 0,
                              diagnosticCount: 0,
                              activity: LspIndexingActivity(message: activity),
                            ),
                          ),
                          LspServerStateView(
                            id: 'checking',
                            displayName: 'Checking server',
                            configurationPath: '/config/checking.toml',
                            phase: 'initializing',
                            state: LspCheckingState(message: info),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
        ],
        child: _app(const LspTab(visible: true)),
      ),
    );

    await _copySelection(tester, find.text(error));
    await _tapCopy(tester, find.byTooltip('Copy'));
    await _copySelection(tester, find.text(activity));
    await _copySelection(tester, find.text(info));
    expect(clipboard, [error, error, activity, info]);
    expect(find.byIcon(Icons.content_copy_rounded), findsNothing);
  });
}

Widget _app(Widget child) => MaterialApp(
  theme: pureStudioTheme(),
  localizationsDelegates: AppLocalizations.localizationsDelegates,
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: Align(alignment: Alignment.topLeft, child: child),
  ),
);

Future<void> _tapCopy(WidgetTester tester, Finder button) async {
  expect(button, findsOneWidget);
  await tester.ensureVisible(button);
  await tester.tap(button);
  await tester.pump();
}

Future<void> _copySelection(WidgetTester tester, Finder text) async {
  expect(text, findsOneWidget);
  await tester.ensureVisible(text);
  await tester.pumpAndSettle();
  final rect = tester.getRect(text);
  final mouse = await tester.startGesture(
    rect.centerLeft + const Offset(1, 0),
    kind: PointerDeviceKind.mouse,
  );
  await mouse.moveTo(rect.centerRight - const Offset(1, 0));
  await mouse.up();
  await tester.pump();
  tester
      .state<SelectableRegionState>(
        find.ancestor(of: text, matching: find.byType(SelectableRegion)).first,
      )
      .contextMenuButtonItems
      .firstWhere((item) => item.type == ContextMenuButtonType.copy)
      .onPressed!();
  await tester.pump();
}

List<String> _recordClipboard() {
  final clipboard = <String>[];
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
    if (call.method == 'Clipboard.setData') {
      clipboard.add((call.arguments as Map)['text'] as String);
    }
    return null;
  });
  addTearDown(
    () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
  );
  return clipboard;
}
