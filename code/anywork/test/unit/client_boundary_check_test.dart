import 'package:flutter_test/flutter_test.dart';

import '../../../../xtask/dart/client_boundary_check.dart';

const _client = 'code/anywork_client/lib/src/fixture.dart';
const _feature = 'code/anywork/lib/src/features/chat/chat_view.dart';
const _account = 'code/anywork/lib/src/presentation/providers/fixture.dart';
const _lifecycleHelper =
    'code/anywork/lib/src/presentation/providers/use_client_resource.dart';
const _accountsFeature = 'code/anywork/lib/src/features/settings/accounts/';
const _acpFeature = 'code/anywork/lib/src/features/conversation/acp/';
const _sharedWidgets = 'code/anywork/lib/src/shared/widgets/';

void main() {
  // These are parsed Dart programs, not examples of a rule's own regexp or
  // expected diagnostic text. The CLI and these tests use the same AST walk.
  for (final fixture in <({String name, String path, String source, String rule})>[
    for (final uri in [
      'package:anywork_client/accounts.dart',
      'package:flutter_riverpod/flutter_riverpod.dart',
      'package:nativeapi/nativeapi.dart',
      'dart:io',
      '../../presentation/providers/client_provider.dart',
      '../typed_json.dart',
    ])
      (
        name: 'Shared Widget cannot import owner or unclassified helper: $uri',
        path: '${_sharedWidgets}fixture.dart',
        source: "import '$uri' as hidden;",
        rule: 'UI-02',
      ),
    (
      name: 'Shared Widget cannot hide business in a conditional export',
      path: '${_sharedWidgets}fixture.dart',
      source:
          "export 'safe.dart' if (dart.library.io) "
          "'package:anywork_client/studio_client.dart';",
      rule: 'UI-02',
    ),
    for (final directive in ["part 'hidden.dart';", "part of '../owner.dart';"])
      (
        name: 'Shared Widget cannot bypass its library boundary: $directive',
        path: '${_sharedWidgets}fixture.dart',
        source: directive,
        rule: 'UI-02',
      ),
    for (final layer in ['state', 'view_models'])
      (
        name: 'Account $layer cannot depend on shared Widgets',
        path: '$_accountsFeature$layer/fixture.dart',
        source: "import 'package:anywork/src/shared/widgets/studio_menu_button.dart';",
        rule: 'UI-02',
      ),
    (
      name: 'Account View cannot import the mixed shared root',
      path: '${_accountsFeature}views/fixture.dart',
      source: "import '../../../../shared/typed_json.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Client cannot import Flutter',
      path: _client,
      source: "import 'package:flutter/widgets.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Client cannot hide Riverpod in a conditional export',
      path: _client,
      source:
          "export 'safe.dart' if (dart.library.io) "
          "'package:riverpod/riverpod.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Client cannot accept a account Ref',
      path: _client,
      source: 'void observe(Ref ref) {}',
      rule: 'OWN-01',
    ),
    (
      name: 'Feature cannot use relative FRB adapter imports',
      path: _feature,
      source: "import '../../infrastructure/frb/studio_api.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Feature cannot import generated wire DTOs',
      path: _feature,
      source: "import 'package:anywork/src/rust/api/studio/types/chat.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Feature cannot import public transport ports directly',
      path: _feature,
      source: "import 'package:anywork_client/studio_ports.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Account View cannot import a domain Repository',
      path: '${_accountsFeature}views/fixture.dart',
      source: "import 'package:anywork_client/accounts.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Pure entry cannot hide a Connector in a conditional export',
      path: '${_accountsFeature}accounts_views.dart',
      source:
          "export 'state/fixture.dart' if (dart.library.io) "
          "'connectors/fixture.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Preview cannot hide a Provider in a conditional import',
      path: '${_accountsFeature}previews/fixture.dart',
      source:
          "import 'fixture.dart' if (dart.library.io) "
          "'package:flutter_riverpod/flutter_riverpod.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Separate preview package cannot hide a Provider',
      path: 'code/anywork_previews/lib/src/features/settings/accounts/previews/fixture.dart',
      source: "import 'package:flutter_riverpod/flutter_riverpod.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Account Widget cannot import AppGraph through a relative path',
      path: '${_accountsFeature}widgets/fixture.dart',
      source: "import '../../../../app/app_graph.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Pure View cannot import a VM through a package path',
      path: '${_accountsFeature}views/fixture.dart',
      source:
          "import 'package:anywork/src/features/settings/accounts/"
          "view_models/fixture.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Pure View cannot use the aggregate app model export',
      path: '${_accountsFeature}views/fixture.dart',
      source: "import '../../../../domain/models/studio_models.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Account Widget cannot import the statistics repository surface',
      path: '${_accountsFeature}widgets/fixture.dart',
      source: "import 'package:anywork_client/statistics.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Account state cannot depend on Flutter controllers',
      path: '${_accountsFeature}state/fixture.dart',
      source: "import 'package:flutter/widgets.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Account state cannot carry an async resource',
      path: '${_accountsFeature}state/fixture.dart',
      source:
          'class ViewState { final Future<void> pending; '
          'ViewState(this.pending); }',
      rule: 'UI-02',
    ),
    (
      name: 'Account VM cannot import Widgets',
      path: '${_accountsFeature}view_models/fixture.dart',
      source: "import 'package:flutter/material.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Account VM cannot import the pure Widget barrel',
      path: '${_accountsFeature}view_models/fixture.dart',
      source: "import '../accounts_views.dart';",
      rule: 'UI-02',
    ),
    for (final package in ['material_ui', 'cupertino_ui'])
      for (final layer in ['state', 'view_models'])
        (
          name: 'Account $layer cannot import standalone $package Widgets',
          path: '$_accountsFeature$layer/fixture.dart',
          source: "import 'package:$package/$package.dart';",
          rule: 'UI-02',
        ),
    (
      name: 'Account VM cannot import domain transport ports',
      path: '${_accountsFeature}view_models/fixture.dart',
      source: "import 'package:anywork_client/accounts_ports.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Account VM cannot import a concrete adapter',
      path: '${_accountsFeature}view_models/fixture.dart',
      source: "import '../../../../infrastructure/frb/studio_api.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Account modules cannot hide dependencies in handwritten parts',
      path: '${_accountsFeature}view_models/fixture.dart',
      source: "part 'hidden.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Account View cannot become part of a Connector library',
      path: '${_accountsFeature}views/fixture.dart',
      source: "part of '../connectors/fixture.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'ACP View cannot import live ACP session owners',
      path: '${_acpFeature}views/fixture.dart',
      source: "import 'package:anywork_client/acp_sessions.dart';",
      rule: 'UI-02',
    ),
    (
      name:
          'Conversation workspace UI cannot import Riverpod or business owners',
      path: 'code/anywork/lib/src/features/conversation/workspace/fixture.dart',
      source: "import 'package:flutter_riverpod/flutter_riverpod.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'ACP Widget cannot import Riverpod or ViewModels',
      path: '${_acpFeature}widgets/fixture.dart',
      source: "import '../view_models/acp_session_view_model.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'Timeline tool adapter cannot import ACP presentation or Riverpod',
      path: 'code/anywork/lib/src/features/conversation/timeline/tools/items/acp/fixture.dart',
      source: "import '../../../../acp/widgets/acp_tool_card.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'ACP pure barrel cannot export a Connector',
      path: '${_acpFeature}acp_views.dart',
      source: "export 'connectors/acp_workspace_connector.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'ACP state cannot depend on Material UI widgets',
      path: '${_acpFeature}state/fixture.dart',
      source: "import 'package:material_ui/material_ui.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'ACP state cannot carry a StreamSubscription',
      path: '${_acpFeature}state/fixture.dart',
      source:
          'class AcpState { final StreamSubscription<int> sub; '
          'AcpState(this.sub); }',
      rule: 'UI-02',
    ),
    (
      name: 'ACP ViewModel cannot import Flutter widgets or views',
      path: '${_acpFeature}view_models/fixture.dart',
      source: "import '../views/acp_workspace_view.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'ACP ViewModel cannot import flutter_riverpod widget bindings',
      path: '${_acpFeature}view_models/fixture.dart',
      source: "import 'package:flutter_riverpod/flutter_riverpod.dart';",
      rule: 'UI-02',
    ),
    (
      name: 'App cannot reach private Client code',
      path: _account,
      source: "import 'package:anywork_client/src/chat/channel.dart';",
      rule: 'OWN-01',
    ),
    (
      name: 'Client map is not a module owner',
      path: _client,
      source: 'final entries = <String, Object>{};',
      rule: 'LIFE-01',
    ),
    (
      name: 'Static Thread cache is not an app owner',
      path: _account,
      source:
          'class Cache { static final threadSessions = <String, Object>{}; }',
      rule: 'LIFE-01',
    ),
    (
      name: 'AnyworkClient cannot be a module singleton',
      path: _account,
      source: 'final client = new AnyworkClient(transport: transport);',
      rule: 'LIFE-01',
    ),
    (
      name: 'Provider disposal cannot close a session',
      path: _account,
      source:
          'void bind(dynamic ref, dynamic session) { '
          'ref.onDispose(() { session.close(); }); }',
      rule: 'LIFE-02',
    ),
    (
      name: 'Provider cancellation cannot register a close tearoff',
      path: _account,
      source:
          'void bind(dynamic ref, dynamic session) { '
          'ref.onCancel(session.close); }',
      rule: 'LIFE-02',
    ),
    (
      name: 'Provider disposal cannot remove a business resource',
      path: _account,
      source:
          'void bind(dynamic ref, dynamic store) { '
          'ref.onDispose(() { store.remove("thread"); }); }',
      rule: 'LIFE-02',
    ),
    (
      name: 'Lifecycle helper cannot close the application owner',
      path: _lifecycleHelper,
      source:
          'void useClientResource(dynamic ref, dynamic owner) { '
          'final scope = ref.read(appGraphProvider); '
          'ref.onDispose(scope.requestClose); }',
      rule: 'LIFE-02',
    ),
    (
      name: 'Other providers cannot bypass the lifecycle helper',
      path: _account,
      source:
          'void useClientResource(dynamic ref, dynamic owner) { '
          'final scope = ref.read(appGraphProvider).uiResources.child(owner); '
          'ref.onDispose(scope.requestClose); }',
      rule: 'LIFE-02',
    ),
    for (final owner in ['session', 'composer', 'skills', 'sessionCosts'])
      (
        name: 'Provider cannot admit a $owner owner',
        path: _account,
        source:
            'Object observe(dynamic client, String id) => client.$owner(id);',
        rule: 'LIFE-03',
      ),
    (
      name: 'Provider cannot admit through a cascade',
      path: _account,
      source: 'void observe(dynamic client) { client..session("thread"); }',
      rule: 'LIFE-03',
    ),
    (
      name: 'Commands cannot reread aggregate state',
      path: 'code/anywork_client/lib/src/commands/thread_commands.dart',
      source:
          'Future<void> rename(dynamic transport) async { '
          'await transport.rename(); await transport.readStudioState(); }',
      rule: 'CMD-02',
    ),
    (
      name: 'View cannot combine Thread props with its own business read',
      path: _feature,
      source:
          'class ChatView { '
          'ChatView({required this.threadId}); final String threadId; '
          'void build(dynamic ref) { '
          'ref.watch(threadSessionStoreProvider(threadId)); } }',
      rule: 'UI-01',
    ),
    (
      name: 'Timeline cannot key a row by mutable content',
      path: _feature,
      source: 'Object rowKey(dynamic row) => new ValueKey(row.text);',
      rule: 'UI-01',
    ),
    (
      name: 'Dropped failure needs an explanation',
      path: _account,
      source: 'void update() { try { work(); } catch (error) {} }',
      rule: 'ERR-01',
    ),
  ]) {
    test(fixture.name, () {
      final diagnostics = checkClientSource(
        path: fixture.path,
        source: fixture.source,
      );
      expect(
        diagnostics.where((d) => d.rule == 'SYNTAX'),
        isEmpty,
        reason: 'A forbidden program must be valid Dart syntax',
      );
      expect(diagnostics.map((d) => d.rule), contains(fixture.rule));
      expect(diagnostics.every((d) => d.line > 0 && d.column > 0), isTrue);
    });
  }

  test(
    'SDK imports, instance owners and observation cancellation are allowed',
    () {
      expect(
        checkClientSource(
          path: _client,
          source: '''
import 'dart:async';
import 'package:anywork_client/anywork_client.dart';
class Owner {
  final sessions = <String, Object>{};
  final events = StreamController<Object>();
}
''',
        ),
        isEmpty,
      );
      expect(
        checkClientSource(
          path: _account,
          source: '''
void observe(dynamic ref, dynamic source) {
  final observation = source.watchLatest((next) {});
  ref.onDispose(observation.cancel);
  void changed() {}
  source.addListener(changed);
  ref.onDispose(() => source.removeListener(changed));
}
Object? existing(dynamic client, String id) => client.conversations.existingSession(id);
Object descriptor(String id) => new ThreadRuntimeTopic(id);
''',
        ),
        isEmpty,
      );
      expect(
        checkClientSource(
          path: _feature,
          source: '''
import 'package:anywork_client/studio_client.dart';
Object rowKey(String itemId) => new ValueKey(itemId);
''',
        ),
        isEmpty,
      );
    },
  );

  test('lifecycle helper may close only its locally created UI child', () {
    expect(
      checkClientSource(
        path: _lifecycleHelper,
        source: '''
void useClientResource(dynamic ref, dynamic owner) {
  final scope = ref.watch(appGraphProvider).uiResources.child(owner);
  ref.onDispose(scope.requestClose);
  scope.acquireLease(owner, () {});
}
''',
      ),
      isEmpty,
    );
  });

  test(
    'pure account presentation and injected VM dependencies are allowed',
    () {
      for (final fixture in <({String path, String source})>[
        (
          path: '${_sharedWidgets}fixture.dart',
          source: '''
import 'package:material_ui/material_ui.dart';
import 'package:flutter_svg/flutter_svg.dart';
import '../../app/theme/studio_tokens.dart';
import 'studio_menu_button.dart';
''',
        ),
        (
          path: '${_accountsFeature}views/fixture.dart',
          source: '''
import 'package:flutter/material.dart';
import '../state/fixture.dart';
import '../../../../shared/widgets/account_brand.dart';
import 'package:anywork/src/shared/widgets/studio_menu_button.dart' as menus;
''',
        ),
        (
          path: '${_accountsFeature}previews/fixture.dart',
          source: '''
import 'package:flutter/widget_previews.dart';
import '../accounts_views.dart';
import '../../../../app/theme/material3_theme.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
// import 'package:anywork_client/accounts.dart';
const example = "import 'package:flutter_riverpod/flutter_riverpod.dart';";
''',
        ),
        (
          path: '${_accountsFeature}state/fixture.dart',
          source: '''
import 'package:freezed_annotation/freezed_annotation.dart';
import 'package:anywork_client/models.dart' show BillingPolicy;
part 'fixture.freezed.dart';
class ViewState {
  final String raw;
  ViewState(this.raw);
}
''',
        ),
        (
          path: '${_accountsFeature}view_models/fixture.dart',
          source: '''
import 'dart:async';
import 'package:riverpod_annotation/riverpod_annotation.dart';
import 'package:anywork_client/accounts.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../state/fixture.dart';
part 'fixture.g.dart';
''',
        ),
        (
          path: '${_acpFeature}state/fixture.dart',
          source: '''
import 'package:anywork_client/models.dart';
import 'package:freezed_annotation/freezed_annotation.dart';
import '../../timeline/state/tool_presentation.dart';
part 'fixture.freezed.dart';
''',
        ),
        (
          path: '${_acpFeature}views/fixture.dart',
          source: '''
import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';
import '../../../../app/theme/studio_tokens.dart';
import '../../../../shared/studio_chrome.dart';
import '../state/fixture.dart';
import '../../composer/state/start_backend_view_state.dart';
import '../../composer/views/start_model_selector_view.dart';
import '../../workspace/conversation_workspace.dart';
''',
        ),
        (
          path: '${_acpFeature}view_models/fixture.dart',
          source: '''
import 'package:anywork_client/acp_sessions.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../state/fixture.dart';
part 'fixture.g.dart';
''',
        ),
      ]) {
        expect(
          checkClientSource(path: fixture.path, source: fixture.source),
          isEmpty,
          reason: fixture.path,
        );
      }
    },
  );

  test(
    'comments and string contents do not create imports or lifecycle calls',
    () {
      expect(
        checkClientSource(
          path: _account,
          source: '''
// ref.onDispose(() { session.close(); });
const example = "import 'package:anywork_client/src/private.dart';";
const command = 'readStudioState(); session.close();';
void ignore() {
  try { work(); } catch (error) {
    // Optional observation is already cancelled; no resource remains owned here.
  }
}
''',
        ),
        isEmpty,
      );
    },
  );

  test('invalid source fails closed with a positioned syntax diagnostic', () {
    final diagnostics = checkClientSource(path: _client, source: 'final = ;');
    expect(diagnostics.map((d) => d.rule), contains('SYNTAX'));
    expect(diagnostics.first.toString(), contains('$_client:1:'));
  });

  for (final hiddenEdge in [
    "import 'package:anywork_client/studio_client.dart' as hidden;",
    "export 'safe.dart' if (dart.library.io) 'package:flutter_riverpod/flutter_riverpod.dart';",
    "import '../../presentation/providers/client_provider.dart';",
    "import 'dart:ffi';",
  ]) {
    test(
      'Shared Widget closure checks theme helper dependencies: $hiddenEdge',
      () {
        const entry = '${_sharedWidgets}fixture.dart';
        const theme = 'code/anywork/lib/src/app/theme/tokens.dart';
        final sources = <String, String>{
          entry: "import '../../app/theme/tokens.dart';",
          theme: hiddenEdge,
          'code/anywork/lib/src/app/theme/safe.dart': '',
        };
        final diagnostics = checkPureWidgetImportClosure(
          entries: [entry],
          read: (path) => sources[path],
        );
        expect(diagnostics, hasLength(1));
        expect(diagnostics.single.rule, 'UI-02');
        expect(diagnostics.single.path, theme);
        expect(diagnostics.single.message, contains(entry));
      },
    );
  }

  test('Shared Widget closure follows parts and fails on missing sources', () {
    const entry = '${_sharedWidgets}fixture.dart';
    const theme = 'code/anywork/lib/src/app/theme/tokens.dart';
    const part = 'code/anywork/lib/src/app/theme/hidden.dart';
    final sources = <String, String>{
      entry: "import '../../app/theme/tokens.dart';",
      theme: "part 'hidden.dart';",
      part: "part of 'tokens.dart'; class Tint {}",
    };
    final diagnostics = checkPureWidgetImportClosure(
      entries: [entry],
      read: (path) => sources[path],
    );
    expect(diagnostics, isEmpty);

    sources.remove(part);
    final missing = checkPureWidgetImportClosure(
      entries: [entry],
      read: (path) => sources[path],
    );
    expect(missing, hasLength(1));
    expect(missing.single.path, part);
    expect(missing.single.message, contains('missing'));
  });

  test('Shared Widget closure permits pure cycles and shared dependencies', () {
    const first = '${_sharedWidgets}first.dart';
    const second = '${_sharedWidgets}second.dart';
    final sources = <String, String>{
      first: "export 'second.dart'; import 'package:material_ui/material_ui.dart';",
      second: "export 'first.dart'; import '../../app/theme/tokens.dart';",
      'code/anywork/lib/src/app/theme/tokens.dart':
          "import 'package:material_ui/material_ui.dart';",
    };
    expect(
      checkPureWidgetImportClosure(
        entries: [first, second],
        read: (path) => sources[path],
      ),
      isEmpty,
    );
  });

  test('UI import closure rejects a reachable FRB adapter', () {
    const entry = 'code/anywork/test/ui/page_test.dart';
    const page = 'code/anywork/lib/src/app/anywork_app.dart';
    final sources = <String, String>{
      entry: "import 'package:anywork/src/app/anywork_app.dart';",
      page: "import '../infrastructure/frb/studio_api.dart';",
    };
    final diagnostics = checkUiImportClosure(
      entries: [entry],
      read: (path) => sources[path],
    );
    expect(diagnostics.map((d) => d.rule), contains('UI-FRB'));
    expect(diagnostics.first.message, contains('studio_api.dart'));
  });

  test('UI import closure rejects a conditional FRB export', () {
    const entry = 'code/anywork/test/ui/page_test.dart';
    const page = 'code/anywork/lib/src/app/anywork_app.dart';
    const safe = 'code/anywork/lib/src/app/safe.dart';
    final sources = <String, String>{
      entry: "import 'package:anywork/src/app/anywork_app.dart';",
      page:
          "export 'safe.dart' if (dart.library.io) "
          "'package:flutter_rust_bridge/flutter_rust_bridge.dart';",
      safe: '',
    };
    final diagnostics = checkUiImportClosure(
      entries: [entry],
      read: (path) => sources[path],
    );
    expect(diagnostics.map((d) => d.rule), contains('UI-FRB'));
    expect(
      diagnostics.map((d) => d.message).join('\n'),
      contains('flutter_rust_bridge'),
    );
  });

  test('UI import closure follows the development preview package', () {
    const entry = 'code/anywork/test/ui/page_test.dart';
    const preview = 'code/anywork_previews/lib/src/fixture.dart';
    final sources = <String, String>{
      entry: "import 'package:anywork_previews/src/fixture.dart';",
      preview: "import 'package:anywork/src/rust/frb_generated.dart';",
    };
    expect(
      checkUiImportClosure(
        entries: [entry],
        read: (path) => sources[path],
      ).map((diagnostic) => diagnostic.rule),
      contains('UI-FRB'),
    );
  });

  test('UI import closure allows a Dart Demo transport', () {
    const entry = 'code/anywork/test/ui/page_test.dart';
    const support = 'code/anywork/test/support/recording_demo_transport.dart';
    const demo =
        'code/anywork/lib/src/infrastructure/demo/studio_demo_api.dart';
    final sources = <String, String>{
      entry: "import '../support/recording_demo_transport.dart';",
      support: "import 'package:anywork/src/infrastructure/demo/studio_demo_api.dart';",
      demo: "import 'package:anywork_client/studio_ports.dart';",
    };
    expect(
      checkUiImportClosure(entries: [entry], read: (path) => sources[path]),
      isEmpty,
    );
  });

  test('UI import closure catches cyclic FRB edge across sibling entries', () {
    const entryA = 'code/anywork/test/ui/a_test.dart';
    const entryB = 'code/anywork/test/ui/b_test.dart';
    const shared = 'code/anywork/lib/src/shared/shared.dart';
    const forbidden = 'code/anywork/lib/src/infrastructure/frb/studio_api.dart';
    final sources = <String, String>{
      entryA:
          "import 'package:anywork/src/shared/shared.dart';\n"
          "import 'package:anywork/src/infrastructure/frb/studio_api.dart';",
      entryB: "import 'package:anywork/src/shared/shared.dart';",
      shared: "import '../../../test/ui/a_test.dart';",
      forbidden: '',
    };
    var reads = 0;
    final diagnostics = checkUiImportClosure(
      entries: [entryA, entryB],
      read: (path) {
        reads++;
        return sources[path];
      },
    );
    expect(diagnostics.map((d) => d.rule), everyElement('UI-FRB'));
    expect(diagnostics.length, 2);
    expect(reads, 3);
  });
}
