import 'package:anywork_client/models.dart'
    show BillingPolicy, RemoteCompactionPolicy;
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../../../../shared/widgets/account_brand.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import '../widgets/account_models_view.dart';
import '../widgets/account_editor_fields.dart';
import '../widgets/account_gemini_connection.dart';
import '../widgets/account_sections.dart';
import '../widgets/account_template_selector.dart';
import '../widgets/chatgpt_connection_labels.dart';

class NativeAccountEditorView extends StatelessWidget {
  const NativeAccountEditorView({
    required this.value,
    required this.onFieldChanged,
    required this.onTemplateChanged,
    required this.onBillingChanged,
    this.onRemoteCompactionPolicyChanged,
    required this.onResetBilling,
    required this.onAddModel,
    required this.onManualModelFieldChanged,
    required this.onManualModelConnectionChanged,
    required this.onManualModelWireApiChanged,
    required this.onRemoveManualModel,
    required this.modelActions,
    required this.onSave,
    required this.onCancel,
    this.scrollController,
    this.templateSelector,
    this.manualSectionKey,
    this.focusManualModelEditorKey,
    this.focusManualModelId = false,
    this.guided = false,
    this.focusCredential = false,
    this.onSetDefaultOnCreateChanged,
    this.onAuthenticationChanged,
    this.onStartChatGptLogin,
    this.onCancelChatGptLogin,
    this.onRequestChatGptPlanConsent,
    this.onDiscardChatGptPendingRegistration,
    this.onSignOutChatGpt,
    super.key,
  });
  final NativeAccountEditorPresentation value;
  final void Function(NativeAccountField field, String raw) onFieldChanged;
  final ValueChanged<AccountTemplateKey> onTemplateChanged;
  final ValueChanged<BillingPolicy> onBillingChanged;
  final ValueChanged<RemoteCompactionPolicy>? onRemoteCompactionPolicyChanged;
  final VoidCallback onResetBilling;
  final VoidCallback onAddModel;
  final void Function(String editorKey, ManualModelField field, String raw)
  onManualModelFieldChanged;
  final void Function(String editorKey, AccountConnection connection)
  onManualModelConnectionChanged;
  final void Function(String editorKey, AccountWireApi wireApi)
  onManualModelWireApiChanged;
  final ValueChanged<String> onRemoveManualModel;
  final AccountModelActions modelActions;
  final VoidCallback onSave;
  final VoidCallback onCancel;
  final ScrollController? scrollController;
  final Widget? templateSelector;
  final Key? manualSectionKey;
  final String? focusManualModelEditorKey;
  final bool focusManualModelId;
  final bool guided;
  final bool focusCredential;
  final ValueChanged<bool>? onSetDefaultOnCreateChanged;
  final ValueChanged<AccountAuthenticationMethod>? onAuthenticationChanged;
  final VoidCallback? onStartChatGptLogin;
  final VoidCallback? onCancelChatGptLogin;
  final VoidCallback? onRequestChatGptPlanConsent;
  final VoidCallback? onDiscardChatGptPendingRegistration;
  final VoidCallback? onSignOutChatGpt;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final offersChatGpt =
        value.isOpenAiTemplate || value.savedChatGptConnection != null;
    final usesChatGpt =
        offersChatGpt &&
        value.authentication == AccountAuthenticationMethod.chatGpt;
    final showFixedIdentity =
        offersChatGpt &&
        value.accountKey != null &&
        !value.canChangeTemplate &&
        templateSelector == null;
    final templateName = showFixedIdentity
        ? value.templates
                  .where((template) => template.key == value.templateKey)
                  .firstOrNull
                  ?.name ??
              value.templateKey.id
        : '';
    final colors = Theme.of(context).colorScheme;
    return AccountEditorScaffold(
      title: value.accountKey == null
          ? l10n.settingsAddAccount
          : l10n.settingsEditAccount,
      titleTrailing: showFixedIdentity
          ? Semantics(
              excludeSemantics: true,
              label: templateName.isEmpty
                  ? l10n.accountsApi
                  : '${l10n.accountsApi}, ${l10n.settingsAccountTemplate}: $templateName',
              child: Text(
                templateName.isEmpty
                    ? l10n.accountsApi
                    : '${l10n.accountsApi} · $templateName',
                style: Theme.of(context).textTheme.labelLarge,
              ),
            )
          : null,
      scrollKey: PageStorageKey<String>(
        AccountViewKeyValues.editorScroll(
          AccountKind.native.name,
          value.editorId,
        ),
      ),
      scrollController: scrollController,
      children: [
        AccountSection(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (!showFixedIdentity) ...[
                templateSelector ??
                    AccountTemplateSelector(
                      templates: value.templates,
                      selected: value.templateKey,
                      enabled: value.canChangeTemplate && !value.saving,
                      onSelected: onTemplateChanged,
                    ),
                const SizedBox(height: 16),
              ],
              AccountNativeDisplayNameField(
                value: value,
                onChanged: onFieldChanged,
              ),
              if (value.error != null) ...[
                const SizedBox(height: 8),
                AccountInlineError(message: value.error!),
              ],
            ],
          ),
        ),
        AccountSection(
          title: usesChatGpt
              ? l10n.accountsChatGptIdentity
              : l10n.accountsConnection,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (offersChatGpt) ...[
                SegmentedButton<AccountAuthenticationMethod>(
                  style: SegmentedButton.styleFrom(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    backgroundColor: colors.surfaceContainerLow,
                    selectedBackgroundColor: colors.primaryContainer,
                    selectedForegroundColor: colors.onPrimaryContainer,
                    foregroundColor: colors.onSurfaceVariant,
                    side: BorderSide(
                      color: colors.outlineVariant.withValues(alpha: 0.55),
                    ),
                    visualDensity: VisualDensity.compact,
                  ),
                  showSelectedIcon: false,
                  segments: [
                    ButtonSegment(
                      value: AccountAuthenticationMethod.apiKey,
                      label: Text(l10n.accountsAuthApiKey),
                    ),
                    ButtonSegment(
                      value: AccountAuthenticationMethod.chatGpt,
                      label: Text(l10n.accountsAuthChatGpt),
                    ),
                  ],
                  selected: {value.authentication},
                  onSelectionChanged:
                      value.saving ||
                          value.chatGptCommandPending ||
                          onAuthenticationChanged == null
                      ? null
                      : (selection) =>
                            onAuthenticationChanged!(selection.single),
                ),
                const SizedBox(height: 16),
              ],
              if (usesChatGpt) ...[
                _ChatGptConnection(
                  value: value,
                  onStart: onStartChatGptLogin,
                  onCancel: onCancelChatGptLogin,
                  onRequestPlanConsent: onRequestChatGptPlanConsent,
                  onDiscardPending: onDiscardChatGptPendingRegistration,
                  onSignOut: onSignOutChatGpt,
                ),
                const SizedBox(height: 16),
              ],
              if (value.geminiConnection case final connection?) ...[
                AccountGeminiConnectionPanel(
                  value: connection,
                  saving: value.saving,
                  onTemplateChanged: onTemplateChanged,
                  onEndpointPresetSelected: (endpoint) =>
                      onFieldChanged(NativeAccountField.endpoint, endpoint),
                ),
                const SizedBox(height: 16),
              ],
              AccountNativeConnectionFields(
                value: value,
                onChanged: onFieldChanged,
                hideApiCredentials: usesChatGpt,
                focusCredential: focusCredential,
                onRemoteCompactionPolicyChanged:
                    onRemoteCompactionPolicyChanged,
              ),
            ],
          ),
        ),
        AccountSection(
          title: l10n.accountsBillingColumn,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              AccountBillingControl(
                value: value.billing,
                onChanged: onBillingChanged,
                onReset: onResetBilling,
                fieldLayout: true,
              ),
              if (!guided && value.showSetDefaultOnCreate) ...[
                const SizedBox(height: 12),
                Divider(
                  height: 1,
                  color: colors.outlineVariant.withValues(alpha: 0.5),
                ),
                SwitchListTile(
                  key: const ValueKey('account-set-default-on-create'),
                  contentPadding: EdgeInsets.zero,
                  title: Text(l10n.accountsSetDefaultOnCreate),
                  value: value.setDefaultOnCreate,
                  onChanged: value.saving ? null : onSetDefaultOnCreateChanged,
                ),
              ],
              Divider(
                height: 1,
                color: colors.outlineVariant.withValues(alpha: 0.5),
              ),
              AccountNativeAdvancedSection(value: value),
            ],
          ),
        ),
        Padding(
          padding: const EdgeInsets.only(bottom: 24),
          child: AccountEditorFooter(
            saving: value.saving,
            canSave: value.canSave,
            saveLabel: value.accountKey == null
                ? l10n.settingsAddAccount
                : null,
            onSave: onSave,
            onCancel: onCancel,
          ),
        ),
        if (!guided && value.declaredModels.isNotEmpty)
          AccountSection(
            title: l10n.settingsAccountModelsTitle,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                for (final model in value.declaredModels)
                  AccountModelListItem(
                    key: ValueKey<String>(
                      AccountViewKeyValues.modelItem(
                        model.key.account.kind.name,
                        model.key.account.id,
                        model.key.modelId,
                      ),
                    ),
                    value: model,
                    actions: modelActions,
                  ),
              ],
            ),
          ),
        AccountSection(
          key: manualSectionKey,
          title: l10n.settingsAccountCustomModelsTitle,
          actions: [
            OutlinedButton.icon(
              onPressed: value.canAddModel ? onAddModel : null,
              icon: const Icon(Icons.add),
              label: Text(l10n.settingsAddModel),
            ),
          ],
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (value.manualModels.isEmpty) Text(l10n.settingsNoCustomModels),
              for (final model in value.manualModels)
                Padding(
                  key: ValueKey((value.editorId, model.editorKey)),
                  padding: const EdgeInsets.only(bottom: 20),
                  child: KeyedSubtree(
                    key: ValueKey(
                      AccountViewKeyValues.manualItem(model.editorKey),
                    ),
                    child: AccountManualModelEditor(
                      value: model,
                      focusField: focusManualModelEditorKey == model.editorKey
                          ? focusManualModelId
                                ? AccountManualModelFocus.id
                                : AccountManualModelFocus.name
                          : null,
                      onFieldChanged: (field, raw) => onManualModelFieldChanged(
                        model.editorKey,
                        field,
                        raw,
                      ),
                      onConnectionChanged: (connection) =>
                          onManualModelConnectionChanged(
                            model.editorKey,
                            connection,
                          ),
                      onWireApiChanged: (api) =>
                          onManualModelWireApiChanged(model.editorKey, api),
                      onRemove: () => onRemoveManualModel(model.editorKey),
                    ),
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

class _ChatGptConnection extends StatelessWidget {
  const _ChatGptConnection({
    required this.value,
    required this.onStart,
    required this.onCancel,
    required this.onRequestPlanConsent,
    required this.onDiscardPending,
    required this.onSignOut,
  });

  final NativeAccountEditorPresentation value;
  final VoidCallback? onStart;
  final VoidCallback? onCancel;
  final VoidCallback? onRequestPlanConsent;
  final VoidCallback? onDiscardPending;
  final VoidCallback? onSignOut;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final login = value.chatGptLogin;
    final phase = login?.phase;
    final inLogin =
        phase == ChatGptLoginPhase.preparing ||
        phase == ChatGptLoginPhase.awaitingBrowser ||
        phase == ChatGptLoginPhase.exchangingCode;
    final verified = phase == ChatGptLoginPhase.succeeded;
    final saved = value.savedChatGptConnection;
    final pending =
        saved == ChatGptConnectionState.pendingVerification ||
        login?.hasPendingRegistration == true;
    final connection = verified
        ? (login!.hasSubscriptionPermission
              ? ChatGptConnectionState.connectedWithSubscription
              : ChatGptConnectionState.connectedWithoutSubscription)
        : saved != null && saved != ChatGptConnectionState.unregistered
        ? saved
        : pending
        ? ChatGptConnectionState.pendingVerification
        : ChatGptConnectionState.unregistered;
    final notice = switch (phase) {
      ChatGptLoginPhase.preparing => l10n.accountsChatGptPreparing,
      ChatGptLoginPhase.awaitingBrowser => l10n.accountsChatGptWaitingBrowser,
      ChatGptLoginPhase.exchangingCode => l10n.accountsChatGptChecking,
      ChatGptLoginPhase.succeeded => l10n.accountsChatGptVerified,
      ChatGptLoginPhase.cancelled => l10n.accountsChatGptCancelled,
      ChatGptLoginPhase.failed => switch (login?.failure) {
        ChatGptLoginFailureCode.authorizationDenied =>
          l10n.accountsChatGptAuthorizationDenied,
        ChatGptLoginFailureCode.invalidClient =>
          l10n.accountsChatGptInvalidClient,
        ChatGptLoginFailureCode.browserUnavailable =>
          l10n.accountsChatGptBrowserUnavailable,
        ChatGptLoginFailureCode.expired => l10n.accountsChatGptExpired,
        _ => l10n.accountsChatGptFailed,
      },
      null => null,
    };
    final email = verified ? login?.email : value.savedChatGptEmail;
    final canAct = !value.saving && !value.chatGptCommandPending && !inLogin;
    final startLabel = switch (connection) {
      ChatGptConnectionState.needsMigration => l10n.accountsChatGptMigrate,
      ChatGptConnectionState.pendingVerification =>
        l10n.accountsChatGptRetryVerification,
      ChatGptConnectionState.reauthorizationRequired =>
        l10n.accountsChatGptSignInAgain,
      ChatGptConnectionState.connectedWithSubscription ||
      ChatGptConnectionState.connectedWithoutSubscription =>
        l10n.accountsChatGptReauthorize,
      _ => l10n.accountsChatGptLogin,
    };
    final startButton =
        !inLogin &&
            !verified &&
            login?.failure != ChatGptLoginFailureCode.invalidClient
        ? OutlinedButton.icon(
            key: const ValueKey('chatgpt-login-start'),
            onPressed: canAct ? onStart : null,
            icon: const AccountBrandMark(
              fallbackName: 'ChatGPT',
              iconKey: 'openai',
              size: 18,
            ),
            label: Text(startLabel),
          )
        : null;
    final inlineStart =
        connection == ChatGptConnectionState.unregistered &&
        startButton != null;
    final status = Text(chatGptConnectionLabel(l10n, connection));
    final actions = [
      if (inLogin)
        OutlinedButton(
          key: const ValueKey('chatgpt-login-cancel'),
          onPressed: onCancel,
          child: Text(l10n.accountsChatGptCancel),
        ),
      if (!inlineStart) ?startButton,
      if (!inLogin &&
          !verified &&
          canRequestChatGptPlanConsent(saved, login?.failure))
        FilledButton(
          key: const ValueKey('chatgpt-plan-consent'),
          onPressed: canAct ? onRequestPlanConsent : null,
          child: Text(l10n.accountsChatGptEnablePlanUsage),
        ),
      if (!inLogin && !verified && pending)
        TextButton(
          key: const ValueKey('chatgpt-discard-registration'),
          onPressed: canAct ? onDiscardPending : null,
          child: Text(l10n.accountsChatGptDiscardRegistration),
        ),
      if (!inLogin && !verified && canSignOutChatGpt(saved))
        TextButton(
          key: const ValueKey('chatgpt-sign-out'),
          onPressed: canAct ? onSignOut : null,
          child: Text(l10n.accountsChatGptSignOut),
        ),
    ];
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (inlineStart)
          Wrap(
            spacing: 12,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [status, startButton],
          )
        else
          status,
        if (pending &&
            !verified &&
            !inLogin &&
            connection != ChatGptConnectionState.pendingVerification)
          Text(l10n.accountsChatGptPending),
        if (email != null && email.isNotEmpty)
          Text(email, style: Theme.of(context).textTheme.bodySmall),
        if (notice != null) ...[const SizedBox(height: 4), Text(notice)],
        if (actions.isNotEmpty) ...[
          const SizedBox(height: 8),
          Wrap(spacing: 8, runSpacing: 8, children: actions),
        ],
      ],
    );
  }
}
