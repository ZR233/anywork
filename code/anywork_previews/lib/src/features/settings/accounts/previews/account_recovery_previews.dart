import 'package:anywork_client/models.dart' show BillingPolicy, OveragePolicy;
import 'package:anywork/src/features/settings/accounts/accounts_views.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import 'account_preview_fixtures.dart';
import 'account_preview_host.dart';

@Preview(
  name: 'ChatGPT subscription / online check / wide',
  group: 'Accounts · Recovery',
  size: Size(960, 900),
)
Widget accountChatGptSubscriptionDetailsPreview() => accountDetailsPreviewHost(
  _chatGptDetails(
    ChatGptConnectionState.connectedWithSubscription,
    const AccountCatalogPresentation(
      canSync: true,
      loginRefreshResult: ChatGptLoginRefreshResult.succeeded,
      loginRefreshCheckedLabel: '10/26 12:40',
    ),
  ),
);

@Preview(
  name: 'ChatGPT sign-in expired / narrow / English',
  group: 'Accounts · Recovery',
  size: Size(390, 844),
)
Widget accountChatGptReauthorizationDetailsPreview() =>
    accountDetailsPreviewHost(
      _chatGptDetails(
        ChatGptConnectionState.reauthorizationRequired,
        const AccountCatalogPresentation(
          canRetry: true,
          loginRefreshResult: ChatGptLoginRefreshResult.unauthorized,
          loginRefreshCheckedLabel: 'Oct 26, 12:40 PM',
        ),
      ),
      locale: const Locale('en'),
    );

@Preview(
  name: 'ACP connection in use / narrow inspector',
  group: 'Accounts · Recovery',
  size: Size(390, 844),
)
Widget accountAcpRestartBusyInspectorPreview() => _connectedInspector(
  error: 'Restart did not run: the connection was in use. Finish the active work and retry. No conversation was interrupted.',
);

@Preview(
  name: 'ACP connected / desktop inspector / 326',
  group: 'Accounts · Recovery',
  size: Size(326, 658),
)
Widget accountAcpConnectedInspectorPreview() => _connectedInspector();

Widget _connectedInspector({String? error}) => accountPreviewHost(
  (record) => AccountsInspectorPanel(
    value: const AccountRowPresentation(
      key: AccountDisplayKey(kind: AccountKind.acp, id: 'acp-restart-busy'),
      name: 'Antigravity',
      iconKey: 'antigravity',
      enabled: true,
      content: AccountRowContent.acp(
        status: 'Connected',
        phase: AcpPresentationPhase.connected,
        billing: AccountBilling.subscription,
        sourceLabel: 'Managed',
        versionLabel: 'v1.5.2',
      ),
      actions: [AccountRowAction.edit],
    ),
    acp: AcpAccountPresentation(
      phase: AcpPresentationPhase.connected,
      status: 'Connected',
      error: error,
      availableActions: const [
        AcpAccountAction.check,
        AcpAccountAction.restart,
      ],
      primaryAction: AcpAccountAction.check,
    ),
    canSelectPrev: true,
    canSelectNext: true,
    onPrev: () => record('previous'),
    onNext: () => record('next'),
    onClose: () => record('close'),
    onOpenDetails: () => record('details'),
    onAction: (action) => record(action.name),
    onAcpAction: (action) => record(action.name),
  ),
  scenarioIdentity: error == null ? 'acp-connected' : 'acp-restart-busy',
  locale: const Locale('en'),
);

@Preview(
  name: 'ACP connection failed / restart on first screen',
  group: 'Accounts · Recovery',
  size: Size(960, 900),
)
Widget accountAcpRestartRecoveryDetailsPreview() => accountDetailsPreviewHost(
  AccountPreviewFixtures.acpDetailsManagedUpdate.copyWith(
    content: const AccountDetailsContent.acp(
      AcpAccountPresentation(
        phase: AcpPresentationPhase.failed,
        status: '连接失败',
        error: 'ACP 服务意外退出。',
        availableActions: [AcpAccountAction.restart, AcpAccountAction.check],
        primaryAction: AcpAccountAction.restart,
      ),
    ),
  ),
);

AccountDetailsPresentation _chatGptDetails(
  ChatGptConnectionState connection,
  AccountCatalogPresentation catalog,
) {
  final fixture = AccountPreviewFixtures.details;
  final native = (fixture.content as NativeAccountDetailsContent).value;
  return fixture.copyWith(
    key: const AccountDisplayKey(
      kind: AccountKind.native,
      id: 'chatgpt-preview',
    ),
    name: 'ChatGPT Plus',
    iconKey: 'openai',
    enabled: true,
    endpoint: null,
    content: AccountDetailsContent.native(
      native.copyWith(
        authentication: AccountAuthenticationMethod.chatGpt,
        credentialReady:
            connection == ChatGptConnectionState.connectedWithSubscription,
        chatGptConnection: connection,
        identityLabel: 'sample@example.com',
        usage: const AccountUsagePresentation(
          phase: AccountQueryPhase.unsupported,
        ),
        billing: const AccountBillingPresentation(
          effective: BillingPolicy.subscription(OveragePolicy.unknown()),
        ),
        catalog: catalog.copyWith(
          models: const [
            AccountModelPresentation(
              key: AccountModelKey(
                account: AccountDisplayKey(
                  kind: AccountKind.native,
                  id: 'chatgpt-preview',
                ),
                modelId: 'gpt-5',
              ),
              name: 'GPT-5',
              origin: AccountModelOrigin.online,
              enabled: true,
            ),
          ],
        ),
      ),
    ),
  );
}
