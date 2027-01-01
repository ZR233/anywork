import 'dart:async';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/mcp_catalog_view.dart';
import 'package:anywork/src/features/settings/settings_agent_profile_dialog.dart';
import 'package:anywork/src/features/settings/settings_security_tab.dart';
import 'package:anywork/src/features/settings/settings_ssh_server_dialog.dart';
import 'package:anywork/src/features/settings/settings_web_search.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  for (final language in ['en', 'zh']) {
    testWidgets('MCP scope and search survive panel resizing ($language)', (
      tester,
    ) async {
      await _setSize(tester, const Size(900, 560));
      McpScope scope = const HostMcpScope();
      await tester.pumpWidget(
        _app(
          language,
          StatefulBuilder(
            builder: (context, setState) => _mcpCatalog(
              scope: scope,
              onScope: (next) => setState(() => scope = next),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final search = find.byKey(const ValueKey('mcp-search'));
      final selector = find.byKey(const ValueKey('mcp-scope-selector'));
      await tester.enterText(search, 'unmatched service');
      await tester.pumpAndSettle();

      for (final size in [
        const Size(720, 520),
        const Size(380, 420),
        const Size(420, 380),
      ]) {
        await tester.binding.setSurfaceSize(size);
        await tester.pumpAndSettle();
        expect(_editable(tester, search).text, 'unmatched service');
        await tester.ensureVisible(selector);
        await tester.pumpAndSettle();
        expect(selector.hitTestable(), findsOneWidget);
        expect(tester.takeException(), isNull);
      }

      await tester.tap(selector);
      await tester.pumpAndSettle();
      await tester.tap(find.text('SSH · build-server').last);
      await tester.pumpAndSettle();
      expect(scope, const SshMcpScope(sshAlias: 'build-server'));
      await tester.binding.setSurfaceSize(const Size(1280, 720));
      await tester.pumpAndSettle();
      expect(_editable(tester, search).text, 'unmatched service');
      expect(
        tester.widget<DropdownButton<McpScope>>(selector).value,
        const SshMcpScope(sshAlias: 'build-server'),
      );
      expect(tester.takeException(), isNull);
    });

    testWidgets(
      'Unselected long MCP scope does not inflate toolbar ($language)',
      (tester) async {
        await _setSize(tester, const Size(1280, 720));
        const longAlias =
            'remote-development-server-with-a-long-project-and-workspace-name';
        var aliases = const ['build-server'];
        McpScope scope = const HostMcpScope();
        late StateSetter updateCatalog;
        await tester.pumpWidget(
          _app(
            language,
            StatefulBuilder(
              builder: (context, setState) {
                updateCatalog = setState;
                return _mcpCatalog(
                  scope: scope,
                  aliases: aliases,
                  onScope: (next) => setState(() => scope = next),
                );
              },
            ),
          ),
        );
        await tester.pumpAndSettle();
        final selector = find.byKey(const ValueKey('mcp-scope-selector'));
        final search = find.byKey(const ValueKey('mcp-search'));
        final shortHeight = tester.getSize(selector).height;

        updateCatalog(() => aliases = const ['build-server', longAlias]);
        await tester.pumpAndSettle();
        // Compare against the same short selection instead of assuming a line
        // height: Ahem makes even the English host label wrap at large text sizes.
        expect(tester.getSize(selector).height, closeTo(shortHeight, 0.01));
        expect(
          tester.getCenter(selector).dy,
          closeTo(tester.getCenter(search).dy, 0.5),
        );

        await tester.tap(selector);
        await tester.pumpAndSettle();
        final longOption = find.text('SSH · $longAlias').last;
        await tester.ensureVisible(longOption);
        await tester.pumpAndSettle();
        expect(longOption.hitTestable(), findsOneWidget);
        await tester.tap(longOption);
        await tester.pumpAndSettle();
        expect(scope, const SshMcpScope(sshAlias: longAlias));
        expect(find.text('SSH · $longAlias'), findsOneWidget);
        expect(tester.getSize(selector).height, greaterThan(shortHeight));
        expect(tester.takeException(), isNull);
      },
    );

    testWidgets('SSH draft reflows and submits only valid ports ($language)', (
      tester,
    ) async {
      await _setSize(tester, const Size(900, 560));
      SaveSshServerCommand? saved;
      await tester.pumpWidget(
        _app(
          language,
          Builder(
            builder: (context) => TextButton(
              onPressed: () => showDialog<void>(
                context: context,
                builder: (_) => SshServerDialog(
                  onSave: (command) async {
                    saved = command;
                  },
                ),
              ),
              child: const Text('open'),
            ),
          ),
        ),
      );
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      await _enter(tester, StudioDriverKeys.sshServerAliasInput, 'build');
      await _enter(tester, StudioDriverKeys.sshServerHostInput, 'test.invalid');
      await _enter(tester, StudioDriverKeys.sshServerUsernameInput, 'builder');
      await _enter(tester, StudioDriverKeys.sshServerPortInput, '65536');

      await tester.binding.setSurfaceSize(const Size(380, 420));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(StudioDriverKeys.sshServerSave));
      await tester.pumpAndSettle();
      expect(saved, isNull);
      final port = find.byKey(StudioDriverKeys.sshServerPortInput);
      await tester.ensureVisible(port);
      await tester.pumpAndSettle();
      expect(tester.widget<TextFormField>(port).controller!.text, '65536');
      expect(
        find.text(
          AppLocalizations.of(tester.element(port)).settingsSshPortInvalid,
        ),
        findsOneWidget,
      );
      await _enter(tester, StudioDriverKeys.sshServerPortInput, '2222');
      await tester.binding.setSurfaceSize(const Size(720, 520));
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<TextFormField>(
              find.byKey(StudioDriverKeys.sshServerUsernameInput),
            )
            .controller!
            .text,
        'builder',
      );
      await tester.tap(find.byKey(StudioDriverKeys.sshServerSave));
      await tester.pumpAndSettle();
      expect(saved?.alias, 'build');
      expect(saved?.username, 'builder');
      expect(saved?.port, 2222);
      expect(find.byType(SshServerDialog), findsNothing);
      expect(tester.takeException(), isNull);
    });

    testWidgets(
      'Web search keeps failed save draft across resizing ($language)',
      (tester) async {
        await _setSize(tester, const Size(420, 380));
        final pending = Completer<WebSearchSettingsView>();
        final submissions = <List<SettingsFieldCommand>>[];
        await tester.pumpWidget(
          _app(
            language,
            SingleChildScrollView(
              child: WebSearchSettingsCard(
                accountName: 'Research account',
                settings: const WebSearchSettingsView(
                  accountId: 'account-internal-id',
                  availability: 'accountUnsupported',
                ),
                onSave: (changes) {
                  submissions.add(changes);
                  if (submissions.length == 1) return pending.future;
                  return Future.value(
                    const WebSearchSettingsView(
                      availability: 'accountUnsupported',
                      allowedDomains: ['example.org'],
                    ),
                  );
                },
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        expect(find.text('Research account'), findsOneWidget);
        expect(find.textContaining('account-internal-id'), findsNothing);
        final domains = find.byKey(const ValueKey('web_search_domains'));
        final save = find.byKey(const ValueKey('web_search_save'));
        final l10n = AppLocalizations.of(tester.element(save));
        final title = find.text(l10n.settingsWebSearchTitle);
        final subtitle = find.text(l10n.settingsWebSearchSubtitle);
        final availability = find.widgetWithText(
          Chip,
          l10n.settingsWebSearchUnsupportedAccount,
        );
        expect(
          tester.getTopLeft(availability).dy,
          greaterThanOrEqualTo(tester.getBottomLeft(subtitle).dy),
        );
        await tester.ensureVisible(domains);
        await tester.enterText(domains, 'example.org');
        await tester.ensureVisible(save);
        await tester.pumpAndSettle();
        await tester.tap(save);
        await tester.pump();
        expect(submissions, hasLength(1));
        expect(
          submissions.single.single,
          isA<WebSearchAllowedDomainsCommand>(),
        );
        expect(
          (submissions.single.single as WebSearchAllowedDomainsCommand).value,
          ['example.org'],
        );
        expect(tester.widget<FilledButton>(save).onPressed, isNull);
        pending.completeError(StateError('save rejected'));
        await tester.pumpAndSettle();
        expect(find.textContaining('save rejected'), findsOneWidget);

        await tester.binding.setSurfaceSize(const Size(1280, 720));
        await tester.pumpAndSettle();
        expect(_editable(tester, domains).text, 'example.org');
        expect(
          tester.getTopLeft(availability).dx,
          greaterThan(tester.getBottomRight(subtitle).dx),
        );
        expect(
          tester.getTopLeft(availability).dy,
          lessThan(tester.getBottomLeft(subtitle).dy),
        );
        expect(
          tester.getBottomLeft(availability).dy,
          greaterThan(tester.getTopLeft(title).dy),
        );
        await tester.ensureVisible(save);
        await tester.pumpAndSettle();
        await tester.tap(save);
        await tester.pumpAndSettle();
        expect(submissions, hasLength(2));
        expect(find.textContaining('save rejected'), findsNothing);
        expect(_editable(tester, domains).text, 'example.org');
        expect(tester.takeException(), isNull);
      },
    );

    testWidgets(
      'Agent form draft and generic save survive resizing ($language)',
      (tester) async {
        await _setSize(tester, const Size(900, 560));
        await tester.pumpWidget(
          _app(
            language,
            AgentProfileDialog(accounts: const [], onSave: (_) async {}),
          ),
        );
        await tester.pumpAndSettle();
        final fields = find.byType(TextFormField);
        await tester.enterText(fields.first, 'reviewer');
        await tester.binding.setSurfaceSize(const Size(380, 420));
        await tester.pumpAndSettle();
        expect(
          tester.widget<TextFormField>(fields.first).controller!.text,
          'reviewer',
        );
        final enabled = find.byKey(const ValueKey('agent-profile-enabled'));
        final toggle = find.descendant(
          of: enabled,
          matching: find.byType(Switch),
        );
        await tester.ensureVisible(toggle);
        await tester.pumpAndSettle();
        expect(toggle.hitTestable(), findsOneWidget);
        await tester.tap(toggle);
        await tester.pumpAndSettle();
        expect(tester.widget<SwitchListTile>(enabled).value, isFalse);
        final save = find.byKey(const ValueKey('agent-profile-save'));
        final l10n = AppLocalizations.of(tester.element(save));
        expect(
          find.descendant(of: save, matching: find.text(l10n.settingsSave)),
          findsOneWidget,
        );
        await tester.binding.setSurfaceSize(const Size(1280, 720));
        await tester.pumpAndSettle();
        expect(tester.widget<SwitchListTile>(enabled).value, isFalse);
        expect(
          tester.widget<TextFormField>(fields.first).controller!.text,
          'reviewer',
        );
        expect(tester.takeException(), isNull);
      },
    );

    testWidgets('Security has one page title at large text ($language)', (
      tester,
    ) async {
      await _setSize(tester, const Size(380, 420));
      await tester.pumpWidget(_app(language, const SecurityTab()));
      await tester.pumpAndSettle();
      final l10n = AppLocalizations.of(
        tester.element(find.byType(SecurityTab)),
      );
      expect(find.text(l10n.settingsSecurityTitle), findsOneWidget);
      expect(find.text(l10n.settingsSecurityModeSubtitle), findsOneWidget);
      expect(tester.takeException(), isNull);
    });
  }
}

Widget _mcpCatalog({
  required McpScope scope,
  required ValueChanged<McpScope> onScope,
  List<String> aliases = const ['build-server'],
}) {
  return McpCatalogView(
    scope: scope,
    entries: const [],
    diagnostics: const [],
    aliases: aliases,
    ready: true,
    onScope: onScope,
    onAdd: () {},
    onRefresh: () {},
    onRepair: (_) {},
    onDelete: (_, _, _) {},
    onDetect: () {},
    onChoose: () {},
    onToggle: (_, _) {},
    onEdit: (_, _) {},
    onDisable: (_) {},
  );
}

Future<void> _setSize(WidgetTester tester, Size size) async {
  await tester.binding.setSurfaceSize(size);
  addTearDown(() => tester.binding.setSurfaceSize(null));
}

Widget _app(String language, Widget body) {
  return MaterialApp(
    theme: pureStudioTheme(),
    locale: Locale(language),
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
    builder: (context, child) => MediaQuery(
      data: MediaQuery.of(context).copyWith(textScaler: TextScaler.linear(1.5)),
      child: child!,
    ),
    home: Scaffold(body: body),
  );
}

TextEditingController _editable(WidgetTester tester, Finder field) {
  return tester
      .widget<EditableText>(
        find.descendant(of: field, matching: find.byType(EditableText)),
      )
      .controller;
}

Future<void> _enter(WidgetTester tester, Key key, String text) async {
  final field = find.byKey(key);
  await tester.ensureVisible(field);
  await tester.pumpAndSettle();
  await tester.enterText(field, text);
}
