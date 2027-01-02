import 'dart:async';

import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/features/settings/accounts/account_setup.dart';
import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart'
    show AccountKind, AccountTemplateKey, NativeAccountField;
import 'package:anywork/src/features/settings/accounts/state/account_view_key_values.dart';
import 'package:anywork/src/features/settings/accounts/views/account_dialogs.dart';
import 'package:anywork/src/features/settings/accounts/views/native_account_editor_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/account_domains.dart';
import 'package:anywork/src/presentation/providers/account_operation_observation.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/studio_client.dart'
    show OperationPhase, OperationState;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';

import '../../support/pump_client_future.dart';
import '../../unit/accounts_view_models_test.dart'
    show
        VmAccounts,
        VmAcp,
        VmModels,
        VmUsage,
        failedVmOperation,
        nativeTemplate,
        openaiTemplate,
        savedVmOperation,
        vmNative,
        vmSummary;

const _sourceLocation = '/source?session=kept';
const _sourceKey = ValueKey('setup-source');
const _sourceDraft = ValueKey('setup-source-draft');
const _save = ValueKey('account-save');
const _cancel = ValueKey('account-cancel');

void main() {
  testWidgets(
    'enable account requires confirmation and keeps failures visible',
    (tester) async {
      final accounts = _GuidedAccounts()
        ..publishTemplates(
          includeDeepSeek: true,
          disabled: true,
          accountName: 'Work account',
        );
      await _withSource(tester, accounts, (router, sourceContext) async {
        Future<String?> open() => openAccountSetup(
          sourceContext,
          accountId: 'native',
          enableAccount: true,
        );

        await tester.enterText(find.byKey(_sourceDraft), 'keep this');
        final cancelled = open();
        await tester.pumpAndSettle();
        final dialog = find.byType(AlertDialog);
        final l10n = AppLocalizations.of(tester.element(dialog));
        expect(find.text('Work account'), findsOneWidget);
        expect(find.byType(NativeAccountEditorView), findsNothing);
        expect(accounts.patches, isEmpty);
        await tester.tap(find.text(l10n.commonCancel));
        expect(
          await pumpClientFuture(tester, cancelled, 'cancel enable'),
          isNull,
        );
        await tester.pumpAndSettle();
        expect(accounts.patches, isEmpty);

        accounts.patchWrite = () async => failedVmOperation(
          OperationPhase.rejected,
          id: 'guided-enable-rejected',
          error: StateError('rejected'),
        );
        final result = open();
        await tester.pumpAndSettle();
        await _tap(tester, find.text(l10n.accountsEnableAccount));
        expect(dialog, findsOneWidget);
        expect(
          find.text(l10n.settingsModelAutoCompactSaveFailed),
          findsOneWidget,
        );
        expect(accounts.patches.single.enabled, isTrue);
        expect(
          accounts.patches.single.secret.action,
          AccountSecretAction.preserve,
        );
        expect(accounts.patches.single.customModels, isA<AccountModelsKeep>());

        accounts.patchWrite = () async =>
            savedVmOperation('guided-enable-saved');
        await _tap(tester, find.text(l10n.accountsEnableAccount));
        expect(
          await pumpClientFuture(tester, result, 'enable receipt'),
          'native',
        );
        expect(find.text('keep this'), findsOneWidget);
        expect(router.state.uri.toString(), _sourceLocation);
      });
    },
  );

  testWidgets('DeepSeek waits for its template and returns only a saved id', (
    tester,
  ) async {
    final accounts = _GuidedAccounts();
    await _withSource(tester, accounts, (router, sourceContext) async {
      await tester.enterText(find.byKey(_sourceDraft), 'unsent draft');
      final source = tester.element(find.byKey(_sourceKey));
      final result = openAccountSetup(sourceContext, deepSeek: true);
      var returned = false;
      unawaited(
        result.then<void>((_) {
          returned = true;
        }),
      );
      await pumpClientUntil(
        tester,
        () =>
            router.routerDelegate.currentConfiguration.last
                is ImperativeRouteMatch,
        'pushed account entry',
      );
      expect(find.byType(NativeAccountEditorView), findsNothing);

      accounts.publishTemplates(includeDeepSeek: true);
      accounts.templateLoad.complete();
      await _waitForEditor(tester);
      final setup = _editor(tester);
      expect(setup.value.templateKey.id, 'deepseek');
      expect(setup.value.authentication.name, 'apiKey');
      expect(
        find.byKey(const ValueKey('account-set-default-on-create')),
        findsNothing,
      );

      final credential = _editorInput(tester, NativeAccountField.credential);
      await tester.ensureVisible(credential);
      await tester.enterText(credential, 'fixture-key');
      final active =
          router.routerDelegate.currentConfiguration.last
              as ImperativeRouteMatch;
      expect(active.matches.uri.toString(), isNot(contains('fixture-key')));

      accounts.createWrite = () async => failedVmOperation(
        OperationPhase.rejected,
        id: 'guided-reject',
        error: StateError('rejected'),
      );
      await _tap(tester, find.byKey(_save));
      expect(returned, isFalse);
      expect(_editor(tester).value.credential.raw, 'fixture-key');

      final accepted = Completer<OperationState>();
      accounts.createWrite = () => accepted.future;
      await _tap(tester, find.byKey(_save), settle: false);
      expect(returned, isFalse);
      accepted.complete(savedVmOperation('guided-create'));
      final newId = await pumpClientFuture(
        tester,
        result,
        'saved account result',
      );
      await tester.pumpAndSettle();
      expect(newId, accounts.creates.last.identity.accountId);
      expect(accounts.creates.last.templateId, 'deepseek');
      expect(
        accounts.creates.last.authentication,
        isA<SelectApiKeyAuthentication>(),
      );
      expect(accounts.patches, isEmpty);
      expect(accounts.defaultCalls, isEmpty);
      expect(router.state.uri.toString(), _sourceLocation);
      expect(tester.element(find.byKey(_sourceKey)), same(source));
      expect(find.text('unsent draft'), findsOneWidget);
    });
  });

  testWidgets('Back keeps a changed template until discard is confirmed', (
    tester,
  ) async {
    final accounts = _GuidedAccounts()
      ..publishTemplates(includeDeepSeek: true)
      ..templateLoad.complete();
    await _withSource(tester, accounts, (router, sourceContext) async {
      final result = openAccountSetup(sourceContext, deepSeek: true);
      await _waitForEditor(tester);
      final editor = _editor(tester);
      editor.onTemplateChanged(_openAiTemplateKey);
      await pumpClientUntil(
        tester,
        () =>
            tester
                .widgetList<NativeAccountEditorView>(
                  find.byType(NativeAccountEditorView),
                )
                .singleOrNull
                ?.value
                .templateKey ==
            _openAiTemplateKey,
        'manual template selection',
      );
      final name = _editorInput(tester, NativeAccountField.name);
      await tester.enterText(name, 'manual choice');
      accounts.publishTemplates(includeDeepSeek: true, revision: 'refreshed');
      await tester.pumpAndSettle();
      expect(_editor(tester).value.templateKey, _openAiTemplateKey);

      await tester.tap(find.byType(BackButton));
      await tester.pumpAndSettle();
      final dialog = find.byType(AccountUnsavedChangesDialog);
      expect(dialog, findsOneWidget);
      final l10n = AppLocalizations.of(tester.element(dialog));
      await tester.tap(
        find.descendant(
          of: dialog,
          matching: find.text(l10n.accountsKeepEditing),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        tester.widget<EditableText>(name).controller.text,
        'manual choice',
      );
      await _tap(tester, find.byKey(_cancel));
      await tester.tap(
        find.descendant(of: dialog, matching: find.text(l10n.accountsDiscard)),
      );

      expect(await pumpClientFuture(tester, result, 'discard result'), isNull);
      await tester.pumpAndSettle();
      expect(accounts.mutationCalls, isEmpty);
      expect(router.state.uri.toString(), _sourceLocation);
    });
  });

  testWidgets(
    'disabled account can receive a key and open add-model directly',
    (tester) async {
      const account = NativeAccountIdentity('native');
      final accounts = _GuidedAccounts()
        ..put(vmNative(enabled: false, hasBearerToken: false))
        ..publishTemplates(includeDeepSeek: true, disabled: true)
        ..templateLoad.complete();
      await _withSource(tester, accounts, (router, sourceContext) async {
        final edit = openAccountSetup(
          sourceContext,
          accountId: account.accountId,
        );
        await _waitForEditor(tester);
        final credential = _editorInput(tester, NativeAccountField.credential);
        expect(
          tester.widget<EditableText>(credential).focusNode.hasFocus,
          isTrue,
        );
        await tester.enterText(credential, 'new-fixture-key');
        await _tap(tester, find.byKey(_save), settle: false);
        expect(
          await pumpClientFuture(tester, edit, 'credential save'),
          account.accountId,
        );
        await tester.pumpAndSettle();
        expect(accounts.patches.single.enabled, isNull);
        expect(accounts.defaultCalls, isEmpty);

        final addModel = openAccountSetup(
          sourceContext,
          accountId: account.accountId,
          addModel: true,
        );
        await _waitForEditor(tester);
        await pumpClientUntil(
          tester,
          () => _editor(tester).value.manualModels.length == 1,
          'one add-model draft',
        );
        final row = _editor(tester).value.manualModels.single;
        final modelId = find.descendant(
          of: find.byKey(
            ValueKey(AccountViewKeyValues.manualField(row.editorKey, 'id')),
          ),
          matching: find.byType(EditableText),
        );
        await pumpClientUntil(
          tester,
          () =>
              modelId.evaluate().length == 1 &&
              tester.widget<EditableText>(modelId).focusNode.hasFocus,
          'add-model id focus',
        );
        await tester.enterText(modelId, 'manual-fixture');
        final modelName = find.descendant(
          of: find.byKey(
            ValueKey(AccountViewKeyValues.manualField(row.editorKey, 'name')),
          ),
          matching: find.byType(EditableText),
        );
        await tester.enterText(modelName, 'Manual fixture');
        await _tap(tester, find.byKey(_save), settle: false);
        expect(
          await pumpClientFuture(tester, addModel, 'add-model save'),
          account.accountId,
        );
        await tester.pumpAndSettle();
        expect(accounts.patches.last.enabled, isNull);
        final models = accounts.patches.last.customModels as AccountModelsSet;
        expect(models.models.single.modelId, 'manual-fixture');
        expect(router.state.uri.toString(), _sourceLocation);
      });
    },
  );
}

Future<void> _withSource(
  WidgetTester tester,
  VmAccounts accounts,
  Future<void> Function(GoRouter, BuildContext) run,
) async {
  final router = GoRouter(
    initialLocation: _sourceLocation,
    routes: [
      GoRoute(
        path: '/source',
        builder: (_, _) => const Scaffold(
          key: _sourceKey,
          body: TextField(key: _sourceDraft),
        ),
      ),
      ...$appRoutes,
    ],
  );
  tester.view.physicalSize = const Size(1440, 1200);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  try {
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          accountsRepositoryProvider.overrideWithValue(accounts),
          modelsRepositoryProvider.overrideWithValue(VmModels()),
          accountUsageRepositoryProvider.overrideWithValue(VmUsage()),
          acpServiceProvider.overrideWithValue(VmAcp()),
          accountOperationObservationProvider.overrideWithValue((_) => null),
        ],
        child: MaterialApp.router(
          routerConfig: router,
          locale: const Locale('en'),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
        ),
      ),
    );
    await tester.pumpAndSettle();
    await run(router, tester.element(find.byKey(_sourceKey)));
  } finally {
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pumpAndSettle();
    router.dispose();
  }
}

Future<void> _waitForEditor(WidgetTester tester) async {
  await pumpClientUntil(
    tester,
    () => find.byType(NativeAccountEditorView).evaluate().length == 1,
    'native editor',
  );
  await tester.pumpAndSettle();
}

NativeAccountEditorView _editor(WidgetTester tester) => tester
    .widget<NativeAccountEditorView>(find.byType(NativeAccountEditorView));

Finder _editorInput(WidgetTester tester, NativeAccountField field) =>
    find.descendant(
      of: find.byKey(
        ValueKey(
          AccountViewKeyValues.editorField(
            _editor(tester).value.editorId,
            field.name,
          ),
        ),
      ),
      matching: find.byType(EditableText),
    );

Future<void> _tap(
  WidgetTester tester,
  Finder finder, {
  bool settle = true,
}) async {
  await tester.ensureVisible(finder);
  await tester.pumpAndSettle();
  await tester.tap(finder);
  if (settle) {
    await tester.pumpAndSettle();
  } else {
    await tester.pump();
  }
}

const _openAiTemplateKey = AccountTemplateKey(
  kind: AccountKind.native,
  id: 'openai',
);
const _deepSeekTemplate = AccountTemplateView(
  id: 'deepseek',
  displayName: 'DeepSeek',
  description: '',
  baseUrl: 'https://api.deepseek.com',
  credentialLabel: 'API key',
  credentialEnv: 'DEEPSEEK_API_KEY',
  modelCatalogId: 'deepseek',
  protocol: 'open_ai',
  suggestedModelId: '',
  defaultBillingPolicy: BillingPolicy.noCharge(),
  supportsModelDiscovery: false,
  supportsUsageQuery: false,
);

class _GuidedAccounts extends VmAccounts {
  final templateLoad = Completer<void>();

  @override
  Future<void> loadTemplates() => templateLoad.future;

  void publishTemplates({
    required bool includeDeepSeek,
    bool disabled = false,
    String? accountName,
    String revision = 'catalog',
  }) {
    state.publish(
      AccountsState(
        stamp: state.value.stamp,
        accounts: [
          vmSummary(
            const NativeAccountIdentity('native'),
            name: accountName,
            nativeEnabled: !disabled,
            credentialReady: !disabled,
          ),
        ],
        templates: AccountCatalogView(
          schemaVersion: 1,
          revision: revision,
          templates: [
            nativeTemplate,
            openaiTemplate,
            if (includeDeepSeek) _deepSeekTemplate,
          ],
          modelCatalogs: const {},
        ),
      ),
    );
  }
}
