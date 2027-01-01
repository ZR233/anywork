import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/features/settings/settings_agent_profile_dialog.dart';
import 'package:anywork/src/features/settings/settings_agents_tab.dart';
import 'package:anywork/src/features/settings/settings_section.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/account_domains.dart';
import 'package:anywork/src/shared/account_display_label.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';
import '../unit/accounts_view_models_test.dart' show VmAccounts, vmSummary;

const _backendKey = ValueKey('agent-profile-backend');
const _connectionKey = ValueKey('agent-profile-acp-account');
const _modelKey = ValueKey('agent-profile-model');
const _effortKey = ValueKey('agent-profile-effort');
const _workspaceKey = ValueKey('agent-profile-workspace-mode');
const _saveKey = ValueKey('agent-profile-save');
const _addKey = ValueKey('agent-profile-add');

const _accountCapabilities = AccountCapabilities(
  setDefault: false,
  edit: true,
  remove: true,
  queryUsage: false,
  syncModels: false,
  editModels: false,
  acpAuth: true,
);

const _connection = AccountSummary(
  identity: AcpAccountIdentity('local-acp'),
  name: 'Local ACP service',
  isDefault: false,
  acpEnabled: true,
  capabilities: _accountCapabilities,
);

const _disabled = AccountSummary(
  identity: AcpAccountIdentity('disabled-acp'),
  name: 'Disabled service',
  isDefault: false,
  acpEnabled: false,
  capabilities: _accountCapabilities,
);

const _definition = AgentDefinitionView(
  definitionId: 'acp-reviewer',
  displayName: 'Reviewer profile',
  description: 'Checks a proposed change',
  whenToUse: 'Review requests',
  source: 'original.toml',
  revision: 'original-revision',
  contentHash: 'original-hash',
);

class _ProfileTransport extends RecordingDemoTransport {
  final drafts = <AgentProfileDraft>[];

  @override
  Future<SettingsCommandReply> saveUserAgentProfile(
    AgentProfileDraft draft, {
    required OperationId operationId,
  }) {
    drafts.add(draft);
    return super.saveUserAgentProfile(draft, operationId: operationId);
  }
}

void main() {
  testWidgets('account renames refresh labels without reopening the feed', (
    tester,
  ) async {
    final graph = await _graph(tester, _ProfileTransport());
    final accounts = VmAccounts();
    final container = ProviderContainer(
      overrides: [
        appGraphProvider.overrideWithValue(graph),
        accountsRepositoryProvider.overrideWithValue(accounts),
      ],
    );
    addTearDown(container.dispose);
    final names = container.listen(accountDisplayNamesProvider, (_, _) {});
    final summaries = container.listen(accountSummariesProvider, (_, _) {});
    expect(accounts.summaryDemands, hasLength(1));
    final lease = accounts.summaryDemands.single;

    for (final name in ['Original', 'Renamed']) {
      accounts.state.publish(
        _accounts([vmSummary(_connection.identity, name: name)]),
      );
      await tester.pump();
      expect(names.read(), {'local-acp': name});
      expect(summaries.read().account(_connection.identity)?.name, name);
      expect(accounts.summaryDemands, hasLength(1));
      expect(lease.releases, 0);
    }
    names.close();
    // This container isn't attached to a Flutter frame. Riverpod schedules
    // auto-disposal on a zero-duration timer in the test clock.
    await tester.pump(Duration.zero);
    expect(lease.releases, 0);
    accounts.state.publish(_accounts([]));
    await tester.pump();
    expect(summaries.read().accounts, isEmpty);
    summaries.close();
    await tester.pump(Duration.zero);
    await container.pump();
    expect(lease.releases, 1);
    expect(accounts.summaryDemands, hasLength(1));
  });

  test('untyped history never resolves an ambiguous account key by order', () {
    const native = AccountSummary(
      identity: NativeAccountIdentity('local-acp'),
      name: 'Native service',
      isDefault: false,
      capabilities: _accountCapabilities,
    );
    for (final pair in [
      [native, _connection],
      [_connection, native],
    ]) {
      final container = ProviderContainer(
        overrides: [
          accountSummariesProvider.overrideWithValue(
            _accounts([...pair, _disabled]),
          ),
        ],
      );
      addTearDown(container.dispose);
      expect(container.read(accountDisplayNamesProvider), {
        'disabled-acp': 'Disabled service',
      });
    }
  });

  test('labels prefer current names and reject historical ID placeholders', () {
    expect(
      accountDisplayLabel(
        accountId: 'internal-key',
        currentName: 'Renamed',
        historicalName: 'Original',
      ),
      'Renamed',
    );
    expect(
      accountDisplayLabel(
        accountId: 'internal-key',
        currentName: ' ',
        historicalName: 'Original',
      ),
      'Original',
    );
    for (final value in [null, '', '  ', 'internal-key']) {
      expect(
        accountDisplayLabel(accountId: 'internal-key', historicalName: value),
        isNull,
      );
    }
  });

  testWidgets('creates an ACP Profile and edits it using its saved revision', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1000, 850));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final transport = _ProfileTransport();
    final graph = await _graph(tester, transport);
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          appGraphProvider.overrideWithValue(graph),
          accountSummariesProvider.overrideWithValue(_accounts([_connection])),
        ],
        child: _host(const AgentsTab(tabIndex: 0)),
      ),
    );
    await tester.pumpAndSettle();
    await _tap(tester, find.byKey(_addKey));
    await _enter(tester, 'Agent ID', 'acp-helper');
    await _enter(tester, 'Display name', 'ACP helper');
    await _enter(tester, 'Description', 'Checks project metadata');
    await _enter(tester, 'Best for', 'Metadata requests');
    await _selectBackend(tester, 'ACP');
    await _tap(tester, find.byKey(_connectionKey));
    await _tap(tester, find.text('Local ACP service').last);
    await _tap(tester, find.byKey(_saveKey));

    expect(
      transport.drafts.single.binding,
      const AcpAgentBindingView(accountId: 'local-acp'),
    );
    expect(transport.drafts.single.definition.revision, isEmpty);
    final card = find.byKey(const ValueKey('agent-profile-card-acp-helper'));
    await tester.scrollUntilVisible(
      card,
      250,
      scrollable: find
          .descendant(
            of: find.byKey(const ValueKey('settings-pane-scroll')),
            matching: find.byType(Scrollable),
          )
          .first,
    );
    expect(
      find.descendant(of: card, matching: find.text('ACP · Local ACP service')),
      findsOneWidget,
    );
    expect(find.text('ACP · not executable'), findsNothing);
    expect(
      find.byKey(const ValueKey('agent-profile-edit-explorer')),
      findsNothing,
    );

    await _tap(
      tester,
      find.byKey(const ValueKey('agent-profile-edit-acp-helper')),
    );
    expect(find.text('Local ACP service'), findsOneWidget);
    expect(_field('System instructions'), findsNothing);
    final revision = tester
        .widget<AgentProfileDialog>(find.byType(AgentProfileDialog))
        .profile!
        .definition
        .revision;
    expect(revision, isNotEmpty);
    await _enter(tester, 'Display name', 'Edited ACP helper');
    await _tap(tester, find.byKey(_saveKey));
    expect(transport.drafts, hasLength(2));
    expect(transport.drafts.last.definition.revision, revision);
    expect(
      transport.drafts.last.binding,
      const AcpAgentBindingView(accountId: 'local-acp'),
    );
    expect(find.text('Edited ACP helper'), findsOneWidget);
    await tester.pumpWidget(const SizedBox.shrink());
  });

  testWidgets('backend switching keeps drafts and saves only ACP fields', (
    tester,
  ) async {
    const instructions = 'Edited Native instructions';
    AgentProfileDraft? saved;
    await _pumpEditor(
      tester,
      AgentProfileDialog(
        accounts: const [],
        acpAccounts: _accounts([_connection, _disabled]),
        profile: const AgentProfileView(
          definition: _definition,
          binding: NativeAgentBindingView(
            systemInstructions: 'Do not carry this instruction across backends',
            route: NewThreadModelRoute(
              accountId: 'native',
              modelId: 'original-model',
              effort: 'high',
            ),
          ),
          system: false,
          enabled: true,
          workspaceMode: AgentWorkspaceMode.review,
        ),
        onSave: (draft) async {
          saved = draft;
        },
      ),
    );
    await _enter(tester, 'System instructions', instructions);
    await _selectBackend(tester, 'ACP');
    expect(_field('System instructions'), findsNothing);
    expect(find.byKey(_modelKey), findsNothing);
    expect(find.byKey(_effortKey), findsNothing);
    final workspaceSelection = find.descendant(
      of: find.byKey(_workspaceKey),
      matching: find.byType(EditableText),
    );
    expect(
      tester.widget<EditableText>(workspaceSelection).controller.text,
      'Directory',
    );
    await _tap(
      tester,
      find.descendant(
        of: find.byKey(_workspaceKey),
        matching: find.byType(IconButton),
      ),
    );
    expect(find.widgetWithText(MenuItemButton, 'Review'), findsNothing);
    await _tap(tester, find.widgetWithText(MenuItemButton, 'Worktree'));
    await _selectBackend(tester, 'anywork');
    expect(
      tester.widget<TextField>(_field('System instructions')).controller?.text,
      instructions,
    );
    expect(
      find.descendant(
        of: find.byKey(_modelKey),
        matching: find.text('original-model (unavailable)'),
      ),
      findsOneWidget,
    );
    expect(
      tester
          .widget<EditableText>(
            find.descendant(
              of: find.byKey(_effortKey),
              matching: find.byType(EditableText),
            ),
          )
          .controller
          .text,
      'high',
    );
    expect(
      tester.widget<EditableText>(workspaceSelection).controller.text,
      'Review',
    );
    await _selectBackend(tester, 'ACP');
    expect(
      tester.widget<EditableText>(workspaceSelection).controller.text,
      'Worktree',
    );
    await _tap(tester, find.byKey(_connectionKey));
    expect(find.text('Disabled service (disabled)'), findsOneWidget);
    expect(find.textContaining('disabled-acp'), findsNothing);
    await _tap(tester, find.text('Disabled service (disabled)').last);
    await _tap(tester, find.byKey(_saveKey));
    expect(
      saved?.binding,
      const AcpAgentBindingView(accountId: 'disabled-acp'),
    );
    expect(saved?.workspaceMode, AgentWorkspaceMode.worktree);
    expect(saved?.definition.revision, 'original-revision');
  });

  testWidgets(
    'missing connection hides the ID but submits the original binding',
    (tester) async {
      AgentProfileDraft? attempted;
      await _pumpEditor(
        tester,
        AgentProfileDialog(
          accounts: const [],
          acpAccounts: _accounts([_connection]),
          profile: const AgentProfileView(
            definition: _definition,
            binding: AcpAgentBindingView(accountId: 'deleted-acp'),
            system: false,
            enabled: true,
            workspaceMode: AgentWorkspaceMode.directory,
          ),
          onSave: (draft) async {
            attempted = draft;
            throw StateError('Connection no longer exists');
          },
        ),
      );
      expect(find.text('Account unavailable'), findsOneWidget);
      expect(find.textContaining('deleted-acp'), findsNothing);
      await _enter(tester, 'Display name', 'Renamed reviewer');
      await _tap(tester, find.byKey(_saveKey));
      expect(
        attempted?.binding,
        const AcpAgentBindingView(accountId: 'deleted-acp'),
      );
      expect(attempted?.definition.revision, 'original-revision');
      expect(
        find.textContaining('Connection no longer exists'),
        findsOneWidget,
      );
      expect(find.text('Account unavailable'), findsOneWidget);
      expect(find.textContaining('deleted-acp'), findsNothing);
    },
  );

  testWidgets(
    'no configured ACP accounts links to the account settings route',
    (tester) async {
      final graph = await _graph(tester, _ProfileTransport());
      final agents = const SettingsRoute(section: SettingsSection.agents)
          .location;
      final accounts = const SettingsRoute().location;
      final router = GoRouter(
        initialLocation: agents,
        routes: [
          GoRoute(
            path: Uri.parse(accounts).path,
            builder: (context, state) => Scaffold(
              body: state.uri.toString() == agents
                  ? const AgentsTab(tabIndex: 1)
                  : const Text('Account settings destination'),
            ),
          ),
        ],
      );
      addTearDown(router.dispose);
      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            appGraphProvider.overrideWithValue(graph),
            accountSummariesProvider.overrideWithValue(_accounts([])),
          ],
          child: MaterialApp.router(
            routerConfig: router,
            locale: const Locale('en'),
            localizationsDelegates: _delegates,
            supportedLocales: AppLocalizations.supportedLocales,
          ),
        ),
      );
      await _tap(tester, find.byKey(_addKey));
      await _selectBackend(tester, 'ACP');
      await _tap(tester, find.text('Open ACP account settings'));
      expect(find.byType(AgentProfileDialog), findsNothing);
      expect(router.routeInformationProvider.value.uri.toString(), accounts);
      expect(find.text('Account settings destination'), findsOneWidget);
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );
}

AccountsState _accounts(List<AccountSummary> values) => AccountsState(
  stamp: const ResourceStamp(
    resourceKey: 'accounts',
    ownerEpoch: 'test',
    revision: 1,
  ),
  accounts: values,
);

Future<AppGraph> _graph(
  WidgetTester tester,
  _ProfileTransport transport,
) async {
  final graph = testAppGraph(
    transport: transport,
    clientId: 'settings-acp-profiles',
    statisticsFeed: const TestStatisticsFeedPort(),
  );
  addTearDown(() async {
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'close ACP Profile test graph',
    );
    expect(report.complete, isTrue);
  });
  await pumpClientFuture(
    tester,
    graph.client.bootstrap(),
    'bootstrap Profiles',
  );
  return graph;
}

const _delegates = [
  AppLocalizations.delegate,
  ...GlobalMaterialLocalizations.delegates,
];

Widget _host(Widget child) => MaterialApp(
  locale: const Locale('en'),
  localizationsDelegates: _delegates,
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await tester.ensureVisible(finder);
  await tester.tap(finder);
  await tester.pumpAndSettle();
}

Finder _field(String label) => find.byWidgetPredicate(
  (widget) => widget is TextField && widget.decoration?.labelText == label,
);

Future<void> _enter(WidgetTester tester, String label, String text) async {
  final field = _field(label);
  await tester.ensureVisible(field);
  await tester.enterText(field, text);
  await tester.pump();
}

Future<void> _selectBackend(WidgetTester tester, String label) async {
  await _tap(
    tester,
    find.descendant(
      of: find.byKey(_backendKey),
      matching: find.byType(IconButton),
    ),
  );
  await _tap(tester, find.widgetWithText(MenuItemButton, label));
}

Future<void> _pumpEditor(WidgetTester tester, AgentProfileDialog editor) async {
  await tester.pumpWidget(
    _host(
      Builder(
        builder: (context) => TextButton(
          onPressed: () =>
              showDialog<void>(context: context, builder: (_) => editor),
          child: const Text('Open test editor'),
        ),
      ),
    ),
  );
  await _tap(tester, find.text('Open test editor'));
}
