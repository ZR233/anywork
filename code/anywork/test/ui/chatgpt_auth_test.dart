import '../support/test_app_lifecycle.dart';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/routing/application_router.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/accounts/connectors/account_editor_connector.dart';
import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';
import 'package:anywork/src/features/settings/accounts/state/account_view_key_values.dart';
import 'package:anywork/src/features/settings/accounts/views/account_details_view.dart';
import 'package:anywork/src/features/settings/accounts/views/native_account_editor_view.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_template_selector.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_repository_provider.dart';

import '../support/fake_studio/statistics/demo_statistics_feed.dart';

import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/platform/external_url_launcher.dart';
import 'package:anywork_client/accounts.dart' as domain;
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/chatgpt_scene_transport.dart';
import '../support/pump_client_future.dart';
import '../support/observed.dart';

void main() {
  WidgetController.hitTestWarningShouldBeFatal = true;

  testWidgets(
    'ChatGPT connection, consent, sign-out, migration and API-key switch',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      Future<void> observe<T>(
        ValueObservation<T> source,
        bool Function(T) predicate,
      ) => pumpClientFuture(
        tester,
        untilObserved(source, predicate),
        'ChatGPT canonical observation',
      );

      var transport = ChatGptSceneTransport();
      final openedLinks = <String>[];
      var graph = testAppGraph(
        transport: transport,
        statisticsFeed: DemoStatisticsFeedPort(),
      );
      ProviderContainer createContainer(AppGraph graph) => ProviderContainer(
        overrides: [
          appGraphProvider.overrideWithValue(graph),
          externalUrlLauncherProvider.overrideWithValue((url) async {
            openedLinks.add(url);
          }),
          statisticsRepositoryProvider.overrideWithValue(
            graph.statisticsRepository,
          ),
        ],
      );
      var container = createContainer(graph);
      var router = createApplicationRouter();
      var summaries = graph.accounts.observeSummaries();
      final planConfirmed = find.text('你正在使用 ChatGPT 订阅');
      Future<List<String>> confirmedUsers() async {
        final settings = await pumpClientFuture(
          tester,
          transport.readSettingsState(),
          'persisted ChatGPT plan acknowledgements',
        );
        return settings.general.chatGptPlanAcknowledgedUsers;
      }

      tester.testTextInput.register();
      var sceneOpen = true;
      Future<void> closeScene() async {
        if (!sceneOpen) return;
        sceneOpen = false;
        await tester.pumpWidget(const SizedBox());
        router.dispose();
        await pumpClientFuture(
          tester,
          summaries.release(),
          'ChatGPT summaries release',
        );
        final closed = await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 30))),
          'ChatGPT authentication graph close',
        );
        expect(closed.unresolved, isEmpty);
        container.dispose();
      }

      addTearDown(() async {
        await closeScene();
        tester.testTextInput.unregister();
      });
      Future<void> mountScene() async {
        await pumpClientFuture(
          tester,
          graph.initialize(),
          'ChatGPT graph initialize',
        );
        await observe(graph.accounts.state, (value) => value.loaded);
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: MaterialApp.router(
              theme: pureStudioTheme(),
              locale: const Locale('zh'),
              localizationsDelegates: [
                AppLocalizations.delegate,
                ...GlobalMaterialLocalizations.delegates,
              ],
              supportedLocales: AppLocalizations.supportedLocales,
              routerConfig: router,
            ),
          ),
        );
      }

      await mountScene();
      router.go(const SettingsRoute().location);
      await tester.pumpAndSettle();

      Future<void> tap(String key, {bool duplicate = false}) async {
        final finder = find.byKey(ValueKey(key));
        expect(finder, findsOneWidget, reason: key);
        await tester.ensureVisible(finder);
        await tester.pump();
        // Details uses MaterialPage, which slides in from the right. Vertical
        // ensureVisible cannot wait for that translation, and tapping while the
        // center is still off-stage is fatal in this suite.
        final hitTestable = finder.hitTestable();
        for (var frame = 0; frame < 128; frame++) {
          if (hitTestable.evaluate().isNotEmpty) break;
          if (frame == 127) {
            fail(
              '$key was never hit-testable; center=${tester.getCenter(finder)}',
            );
          }
          await tester.pump(const Duration(milliseconds: 16));
        }
        await tester.tap(finder);
        if (duplicate) await tester.tap(finder);
        await tester.pump();
      }

      NativeAccountEditorPresentation editor() => tester
          .widget<NativeAccountEditorView>(find.byType(NativeAccountEditorView))
          .value;
      Future<void> field(String key, String text) async {
        final finder = find.descendant(
          of: find.byKey(
            ValueKey(AccountViewKeyValues.editorField(editor().editorId, key)),
          ),
          matching: find.byType(TextField),
        );
        await tester.ensureVisible(finder);
        await tester.enterText(finder, text);
        await tester.pump();
      }

      Future<void> method(String label) async {
        await tester.ensureVisible(find.text(label));
        await tester.pump();
        await tester.tap(find.text(label));
        await tester.pump();
      }

      Future<void> login(domain.ChatGptLoginPhase phase) async {
        final id = transport.logins.keys.last;
        debugPrint(
          'CHATGPT_JOURNEY login expected=$phase '
          'observed=${graph.accounts.chatGptLogin(id).value.value?.phase}',
        );
        await observe(graph.accounts.chatGptLogin(id), (resource) {
          if (resource.failure case final error?) throw error;
          return resource.value?.phase == phase;
        });
        await tester.pump();
      }

      Future<void> confirm({bool accept = true}) async {
        await tester.pumpAndSettle();
        final action = find.descendant(
          of: find.byType(AlertDialog),
          matching: accept ? find.byType(FilledButton) : find.text('取消'),
        );
        await tester.tap(action);
        await tester.pumpAndSettle();
      }

      Future<void> openOpenAi() async {
        await tap('account-add');
        await observe(
          graph.accounts.state,
          (value) => value.templates.isUsable,
        );
        await tester.pumpAndSettle();
        final selector = find.byType(AccountTemplateSelector);
        await tester.tap(
          find.descendant(of: selector, matching: find.byType(IconButton)),
        );
        await tester.pumpAndSettle();
        await tap(AccountViewKeyValues.template('native', 'openai'));
        await tester.pumpAndSettle();
        // Selecting a template does not modify the untouched creation draft.
        expect(find.text('放弃更改'), findsNothing);
        expect(editor().isOpenAiTemplate, isTrue);
      }

      await openOpenAi();
      debugPrint('CHATGPT_JOURNEY OpenAI template selected');
      await field('name', '订阅账户');
      await field('endpoint', 'https://custom.example.test/v1');
      await field('credential', 'api-secret-must-not-survive');
      await method('ChatGPT 订阅');
      final unregistered = find.text('尚未关联 ChatGPT 账号');
      final startLogin = find.byKey(const ValueKey('chatgpt-login-start'));
      expect(unregistered, findsOneWidget);
      expect(
        tester.getCenter(startLogin).dy,
        closeTo(tester.getCenter(unregistered).dy, 1),
      );
      expect(editor().credential.raw, isEmpty);
      expect(editor().canSave, isFalse);
      expect(find.text('https://custom.example.test/v1'), findsNothing);
      final connector = tester.widget<AccountEditorConnector>(
        find.byType(AccountEditorConnector),
      );
      final identity = domain.NativeAccountIdentity(connector.editor.target.id);
      expect(identity.accountId, isNot('openai'));

      await tap('chatgpt-login-start', duplicate: true);
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      expect(transport.starts, 1);
      expect(editor().canSave, isFalse);
      await tap('chatgpt-login-cancel');
      await login(domain.ChatGptLoginPhase.cancelled);
      final cancelled = transport.logins.keys.last;
      transport.loginPhase(
        cancelled,
        domain.ChatGptLoginPhase.succeeded,
        revision: 1,
      );
      await tester.pumpAndSettle();
      expect(editor().chatGptLogin?.phase, ChatGptLoginPhase.cancelled);
      expect(editor().canSave, isFalse);

      await tap('chatgpt-login-start');
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      transport.loginPhase(
        transport.logins.keys.last,
        domain.ChatGptLoginPhase.failed,
        issued: true,
        failure: const domain.ChatGptLoginFailure(
          code: domain.ChatGptLoginFailureCode.network,
          retryable: true,
        ),
      );
      await login(domain.ChatGptLoginPhase.failed);
      expect(editor().canSave, isFalse);
      expect(find.text('无法完成 ChatGPT 登录，请重试。'), findsOneWidget);
      expect(find.text('注册待验证'), findsOneWidget);
      expect(transport.pending[identity.accountId], isNotNull);
      await tap('chatgpt-discard-registration');
      await tester.pumpAndSettle();
      expect(transport.discardedRegistrations, [identity.accountId]);
      expect(transport.pending, isEmpty);
      expect(find.text('尚未关联 ChatGPT 账号'), findsOneWidget);

      await tap('chatgpt-login-start');
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      transport.loginPhase(
        transport.logins.keys.last,
        domain.ChatGptLoginPhase.succeeded,
      );
      await login(domain.ChatGptLoginPhase.succeeded);
      expect(editor().canSave, isTrue);
      await method('API 密钥');
      expect(editor().credential.raw, isEmpty);
      expect(editor().endpoint.raw, 'https://custom.example.test/v1');
      expect(
        editor().canSave,
        isFalse,
        reason: 'Switching authentication requires a fresh API key',
      );
      await method('ChatGPT 订阅');
      expect(editor().canSave, isFalse);
      await tap('chatgpt-login-start');
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      transport.loginPhase(
        transport.logins.keys.last,
        domain.ChatGptLoginPhase.succeeded,
        account: ChatGptSceneTransport.accountWithoutPlan,
      );
      await login(domain.ChatGptLoginPhase.succeeded);
      await tap('account-save', duplicate: true);
      debugPrint('CHATGPT_JOURNEY save submitted');
      await observe(
        graph.accounts.state,
        (value) => value.account(identity)?.chatgptAccount != null,
      );
      expect(planConfirmed, findsNothing);
      expect(await confirmedUsers(), isEmpty);
      expect(
        transport.created!.authentication,
        isA<domain.SelectChatGptAuthentication>(),
      );
      final intent =
          transport.created!.authentication
              as domain.SelectChatGptAuthentication;
      expect(transport.creates, 1);
      expect(intent.editorId, connector.editor.editorId);
      expect(intent.loginId, transport.logins.keys.last);
      expect(transport.created!.baseUrl, 'https://api.openai.com/v1');
      expect(transport.created!.secret.action, AccountSecretAction.preserve);
      expect(transport.created!.secret.value, isNull);

      final detailsLocation = AccountDetailsRoute(
        kind: AccountKind.native,
        accountId: identity.accountId,
      ).location;
      Future<void> openDetails() async {
        router.go(detailsLocation);
        await observe(
          graph.accounts.details(identity),
          (value) => value.loaded,
        );
        await tester.pumpAndSettle();
      }

      Future<void> openEditor() async {
        await openDetails();
        await tap('account-edit');
        await tester.pumpAndSettle();
      }

      Future<void> connection(domain.ChatGptConnectionState state) async {
        await observe(
          graph.accounts.state,
          (value) => value.account(identity)?.chatgptConnection == state,
        );
        await tester.pumpAndSettle();
      }

      await openDetails();
      final content =
          (tester
                      .widget<AccountDetailsView>(
                        find.byType(AccountDetailsView),
                      )
                      .value
                      .content
                  as NativeAccountDetailsContent)
              .value;
      expect(content.identityLabel, 'subscriber@example.test');
      expect(content.usage.phase, AccountQueryPhase.unsupported);
      expect(content.usage.quotas, isEmpty);
      expect(find.byKey(const ValueKey('account-usage-check')), findsNothing);
      expect(find.textContaining('%'), findsNothing);
      expect(transport.queries, 0);
      expect(find.text('管理用量'), findsNothing);

      await openEditor();
      expect(find.byType(AccountTemplateSelector), findsNothing);
      expect(find.text('API · OpenAI'), findsOneWidget);
      expect(find.text('已连接，未授权使用订阅'), findsOneWidget);
      await tap('chatgpt-login-start');
      expect(transport.loginOptions.last.requestPlanConsent, isFalse);
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      await tap('chatgpt-login-cancel');
      await login(domain.ChatGptLoginPhase.cancelled);
      final starts = transport.starts;
      await tap('chatgpt-plan-consent');
      await confirm(accept: false);
      expect(transport.starts, starts);
      expect(await confirmedUsers(), isEmpty);
      await tap('chatgpt-plan-consent');
      await confirm();
      expect(transport.loginOptions.last.requestPlanConsent, isTrue);
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      transport.loginPhase(
        transport.logins.keys.last,
        domain.ChatGptLoginPhase.succeeded,
      );
      await login(domain.ChatGptLoginPhase.succeeded);
      expect(planConfirmed, findsNothing);
      transport.failNextPatch = true;
      await tap('account-save');
      await tester.pumpAndSettle();
      expect(editor().canSave, isTrue);
      expect(planConfirmed, findsNothing);
      expect(await confirmedUsers(), isEmpty);
      await tap('account-save');
      await connection(domain.ChatGptConnectionState.connectedWithSubscription);
      expect(planConfirmed, findsOneWidget);
      expect(await confirmedUsers(), isEmpty);
      await confirm();
      await observe(
        graph.client.settings.source,
        (value) =>
            value.canonical?.general.chatGptPlanAcknowledgedUsers.length == 1,
      );
      final storedAcknowledgements = await confirmedUsers();
      expect(storedAcknowledgements, hasLength(1));
      router.go(const SettingsRoute().location);
      await tester.pumpAndSettle();
      expect(find.text('管理用量'), findsOneWidget);
      await method('管理用量');
      expect(openedLinks, ['https://chatgpt.com/settings/usage']);

      await openEditor();
      expect(
        editor().savedChatGptConnection,
        ChatGptConnectionState.connectedWithSubscription,
      );
      expect(find.text('已授权使用 ChatGPT 订阅'), findsOneWidget);
      expect(find.byKey(const ValueKey('chatgpt-plan-consent')), findsNothing);
      await tap('chatgpt-sign-out');
      await confirm();
      await connection(domain.ChatGptConnectionState.signedOut);
      expect(transport.signOuts, [identity.accountId]);
      expect(find.text('已退出登录'), findsOneWidget);
      expect(find.text('已退出登录，ChatGPT 已确认断开连接。'), findsOneWidget);

      // These are backend states, not a projection of the account email.
      await pumpClientFuture(
        tester,
        transport.setConnection(
          identity.accountId,
          domain.ChatGptConnectionState.reauthorizationRequired,
        ),
        'ChatGPT reauthorization state',
      );
      await connection(domain.ChatGptConnectionState.reauthorizationRequired);
      expect(find.text('需要重新授权'), findsOneWidget);
      transport.signOutResult = domain.ChatGptSignOutResult.localOnly;
      await tap('chatgpt-sign-out');
      await confirm();
      await connection(domain.ChatGptConnectionState.signedOut);
      expect(transport.signOuts, [identity.accountId, identity.accountId]);
      // The first acknowledgement can still occupy the snackbar queue.
      await tester.pump(const Duration(seconds: 5));
      await tester.pumpAndSettle();
      expect(find.textContaining('ChatGPT 未确认断开连接'), findsOneWidget);
      await method('打开 ChatGPT 设置');
      expect(openedLinks.last, 'https://chatgpt.com/#settings');

      await pumpClientFuture(
        tester,
        transport.setConnection(
          identity.accountId,
          domain.ChatGptConnectionState.needsMigration,
        ),
        'ChatGPT legacy migration state',
      );
      await connection(domain.ChatGptConnectionState.needsMigration);
      expect(find.text('旧连接待迁移'), findsOneWidget);
      final beforeMigration = transport.starts;
      await tap('chatgpt-login-start');
      await confirm(accept: false);
      expect(transport.starts, beforeMigration);
      await tap('chatgpt-login-start');
      await tester.pumpAndSettle();
      expect(find.text('确认 ChatGPT 工作区'), findsOneWidget);
      await confirm();
      expect(transport.loginOptions.last, (
        confirmLegacyRebind: true,
        requestPlanConsent: false,
      ));
      await login(domain.ChatGptLoginPhase.awaitingBrowser);
      transport.loginPhase(
        transport.logins.keys.last,
        domain.ChatGptLoginPhase.succeeded,
      );
      await login(domain.ChatGptLoginPhase.succeeded);
      expect(
        graph.accounts.state.value.account(identity)?.chatgptConnection,
        domain.ChatGptConnectionState.needsMigration,
      );
      await tap('account-save');
      await connection(domain.ChatGptConnectionState.connectedWithSubscription);
      expect(planConfirmed, findsNothing);
      expect(await confirmedUsers(), storedAcknowledgements);
      await openEditor();
      await field('name', '订阅账户改名');
      await tap('account-save');
      await observe(
        graph.accounts.state,
        (value) => value.account(identity)?.name == '订阅账户改名',
      );
      expect(
        transport.patched!.authentication,
        isA<domain.KeepAccountAuthentication>(),
      );
      expect(transport.patched!.secret.action, AccountSecretAction.preserve);
      router.go(detailsLocation);
      await tester.pumpAndSettle();
      await tap('account-edit');
      await tester.pumpAndSettle();
      await method('API 密钥');
      expect(editor().credential.raw, isEmpty);
      expect(editor().endpoint.raw, 'https://api.openai.com/v1');
      expect(editor().canSave, isFalse);
      await field('credential', 'fresh-api-key');
      expect(editor().canSave, isTrue);
      await tap('account-save');
      await observe(
        graph.accounts.details(identity),
        (resource) =>
            resource.value is domain.NativeAccountDetails &&
            (resource.value as domain.NativeAccountDetails).authentication ==
                domain.AccountAuthenticationMethod.apiKey,
      );
      expect(
        transport.patched!.authentication,
        isA<domain.SelectApiKeyAuthentication>(),
      );
      expect(transport.patched!.secret.action, AccountSecretAction.replace);
      expect(transport.patched!.secret.value, 'fresh-api-key');
      router.go(detailsLocation);
      await tester.pumpAndSettle();

      await tap('account-details-menu');
      await tester.pumpAndSettle();
      await tap('account-details-delete');
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byType(AlertDialog),
          matching: find.byType(FilledButton),
        ),
      );
      await observe(
        graph.accounts.state,
        (value) => value.account(identity) == null,
      );
      await tester.pumpAndSettle();
      expect(
        graph.accountUsage.state.value.value?.containsKey(identity),
        isFalse,
      );
      router.go(const SettingsRoute().location);
      await tester.pumpAndSettle();
      await openOpenAi();
      final next = tester.widget<AccountEditorConnector>(
        find.byType(AccountEditorConnector),
      );
      expect(
        next.editor.target.id,
        isNot(identity.accountId),
        reason: 'A new account must not reuse a protected credential alias',
      );

      // Boot fresh Client, router, and Flutter providers. Restore only the
      // persisted UI preference, not any prior login, editor, or widget state.
      await closeScene();
      transport = ChatGptSceneTransport()
        ..restoreChatGptPlanAcknowledgements(storedAcknowledgements);
      graph = testAppGraph(
        transport: transport,
        statisticsFeed: DemoStatisticsFeedPort(),
      );
      container = createContainer(graph);
      router = createApplicationRouter();
      summaries = graph.accounts.observeSummaries();
      sceneOpen = true;
      addTearDown(closeScene);
      await mountScene();
      for (final account in [
        ChatGptSceneTransport.accountInfo,
        const domain.ChatGptAccountInfo(
          issuer: 'https://auth.openai.com',
          subject: 'different-user',
          issuedClientId: 'different-registration',
          grantedScopes: ['openid', 'chatgpt.tokens.use.direct'],
        ),
      ]) {
        router.go(const SettingsRoute().location);
        await tester.pumpAndSettle();
        await openOpenAi();
        await field('name', account.subject);
        await method('ChatGPT 订阅');
        await tap('chatgpt-login-start');
        await login(domain.ChatGptLoginPhase.awaitingBrowser);
        transport.loginPhase(
          transport.logins.keys.last,
          domain.ChatGptLoginPhase.succeeded,
          account: account,
        );
        await login(domain.ChatGptLoginPhase.succeeded);
        await tap('account-save');
        await observe(
          graph.accounts.state,
          (value) => value.accounts.any(
            (row) => row.chatgptAccount?.subject == account.subject,
          ),
        );
        await tester.pumpAndSettle();
        if (account == ChatGptSceneTransport.accountInfo) {
          expect(planConfirmed, findsNothing);
          expect(await confirmedUsers(), storedAcknowledgements);
        } else {
          expect(planConfirmed, findsOneWidget);
          expect(find.text('管理用量'), findsNothing);
          await confirm();
          await observe(
            graph.client.settings.source,
            (value) =>
                value.canonical?.general.chatGptPlanAcknowledgedUsers.length ==
                2,
          );
          expect(await confirmedUsers(), hasLength(2));
        }
      }
    },
    timeout: const Timeout(Duration(minutes: 2)),
  );
}
