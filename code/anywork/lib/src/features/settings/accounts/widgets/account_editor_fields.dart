import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/models.dart' show RemoteCompactionPolicy;

import '../../../../l10n/app_localizations.dart';
import '../../../../l10n/studio_l10n.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_editor_grid.dart';
import 'account_sections.dart';

/// Shared editor page geometry. Drafts, navigation and saving stay caller-owned.
/// Eager layout lets Flutter focus traversal reveal off-screen manual inputs.
class AccountEditorScaffold extends StatelessWidget {
  const AccountEditorScaffold({
    required this.title,
    required this.scrollKey,
    required this.children,
    this.titleTrailing,
    this.scrollController,
    super.key,
  });
  final String title;
  final Widget? titleTrailing;
  final Key scrollKey;
  final List<Widget> children;
  final ScrollController? scrollController;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final horizontalPadding = constraints.maxWidth < 700 ? 16.0 : 28.0;
      final heading = Text(
        title,
        style: Theme.of(context).textTheme.headlineMedium
            ?.copyWith(fontWeight: FontWeight.w700),
      );
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Expanded(
            child: SingleChildScrollView(
              key: scrollKey,
              controller: scrollController,
              padding: const EdgeInsets.symmetric(vertical: 24),
              child: Align(
                alignment: Alignment.topCenter,
                child: ConstrainedBox(
                  constraints: const BoxConstraints(maxWidth: 1040),
                  child: Padding(
                    padding: EdgeInsets.symmetric(
                      horizontal: horizontalPadding,
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        if (titleTrailing case final trailing?)
                          Wrap(
                            alignment: WrapAlignment.spaceBetween,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            spacing: 16,
                            runSpacing: 8,
                            children: [heading, trailing],
                          )
                        else
                          heading,
                        const SizedBox(height: 24),
                        ...children,
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ],
      );
    },
  );
}

class AccountConnectionControl extends StatelessWidget {
  const AccountConnectionControl({
    required this.value,
    required this.allowed,
    required this.onChanged,
    this.enabled = true,
    super.key,
  });
  final AccountConnection value;
  final List<AccountConnection> allowed;
  final ValueChanged<AccountConnection> onChanged;
  final bool enabled;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Wrap(
      spacing: 8,
      runSpacing: 8,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(l10n.accountsConnection),
        for (final connection in allowed)
          ChoiceChip(
            label: Text(accountConnectionLabel(l10n, connection)),
            selected: value == connection,
            onSelected: enabled ? (_) => onChanged(connection) : null,
          ),
      ],
    );
  }
}

class AccountNativeDisplayNameField extends StatelessWidget {
  const AccountNativeDisplayNameField({
    required this.value,
    required this.onChanged,
    super.key,
  });
  final NativeAccountEditorPresentation value;
  final void Function(NativeAccountField field, String raw) onChanged;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final isGemini = value.geminiConnection != null;
    return AccountRawTextField(
      key: ValueKey(
        AccountViewKeyValues.editorField(
          value.editorId,
          NativeAccountField.name.name,
        ),
      ),
      value: isGemini ? value.name.copyWith(helper: null) : value.name,
      enabled: !value.saving,
      label: l10n.settingsDisplayName,
      onChanged: (raw) => onChanged(NativeAccountField.name, raw),
    );
  }
}

class AccountNativeConnectionFields extends StatelessWidget {
  const AccountNativeConnectionFields({
    required this.value,
    required this.onChanged,
    this.onRemoteCompactionPolicyChanged,
    this.hideApiCredentials = false,
    this.focusCredential = false,
    super.key,
  });
  final NativeAccountEditorPresentation value;
  final void Function(NativeAccountField field, String raw) onChanged;
  final ValueChanged<RemoteCompactionPolicy>? onRemoteCompactionPolicyChanged;
  final bool hideApiCredentials;
  final bool focusCredential;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final gemini = value.geminiConnection;
    final isGemini = gemini != null;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        if (!hideApiCredentials)
          AccountEditorGrid(
            fields: [
              AccountRawTextField(
                key: ValueKey(
                  AccountViewKeyValues.editorField(
                    value.editorId,
                    NativeAccountField.endpoint.name,
                  ),
                ),
                value: value.endpoint,
                enabled: !value.saving,
                label: l10n.settingsBaseUrl,
                keyboardType: TextInputType.url,
                onChanged: (raw) => onChanged(NativeAccountField.endpoint, raw),
              ),
              AccountRawTextField(
                key: ValueKey(
                  AccountViewKeyValues.editorField(
                    value.editorId,
                    NativeAccountField.credential.name,
                  ),
                ),
                value: isGemini
                    ? value.credential.copyWith(helper: null)
                    : value.credential,
                enabled: !value.saving,
                label: value.hasStoredCredential
                    ? l10n.settingsApiKeyKeepCurrent
                    : isGemini
                    ? gemini.mode == AccountGeminiGuidanceMode.vertexAi
                          ? l10n.accountsGeminiCredentialLabelVertex
                          : l10n.accountsGeminiCredentialLabelAiStudio
                    : value.credentialRequired
                    ? l10n.settingsApiKey
                    : l10n.settingsApiKeyOptional,
                obscure: true,
                autofocus: focusCredential,
                onChanged: (raw) =>
                    onChanged(NativeAccountField.credential, raw),
              ),
            ],
          ),
        AccountEditorGrid(
          fields: [
            if (value.showRemoteCompactionPolicy)
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 4,
                children: [
                  DropdownButtonFormField<RemoteCompactionPolicy>(
                    key: const ValueKey('account-remote-compaction-policy'),
                    initialValue: value.remoteCompactionPolicy,
                    isExpanded: true,
                    decoration: InputDecoration(
                      labelText: l10n.remoteCompactionPolicy,
                    ),
                    items: [
                      DropdownMenuItem(
                        value: RemoteCompactionPolicy.auto,
                        child: Text(l10n.remoteCompactionAuto),
                      ),
                      DropdownMenuItem(
                        value: RemoteCompactionPolicy.enabled,
                        child: Text(l10n.remoteCompactionEnabled),
                      ),
                      DropdownMenuItem(
                        value: RemoteCompactionPolicy.disabled,
                        child: Text(l10n.remoteCompactionDisabled),
                      ),
                    ],
                    onChanged:
                        value.saving || onRemoteCompactionPolicyChanged == null
                        ? null
                        : (policy) {
                            if (policy != null) {
                              onRemoteCompactionPolicyChanged!(policy);
                            }
                          },
                  ),
                  Text(l10n.remoteCompactionResponsesOnly),
                ],
              ),
            AccountRawTextField(
              key: ValueKey(
                AccountViewKeyValues.editorField(
                  value.editorId,
                  NativeAccountField.responseIdleTimeout.name,
                ),
              ),
              value: value.responseIdleTimeout,
              label: l10n.accountResponseIdleTimeout,
              hint: '300',
              suffix: l10n.accountResponseIdleTimeoutUnit,
              keyboardType: TextInputType.number,
              enabled: !value.saving,
              onChanged: (raw) =>
                  onChanged(NativeAccountField.responseIdleTimeout, raw),
            ),
          ],
        ),
      ],
    );
  }
}

class AccountNativeAdvancedSection extends StatelessWidget {
  const AccountNativeAdvancedSection({required this.value, super.key});
  final NativeAccountEditorPresentation value;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return ExpansionTile(
      key: PageStorageKey('native-editor-advanced:${value.editorId}'),
      title: Text(l10n.accountsAdvancedSection),
      tilePadding: EdgeInsets.zero,
      shape: const Border(),
      collapsedShape: const Border(),
      children: [
        AccountFacts(
          facts: [
            AccountDisplayFact(
              label: l10n.settingsAccountTemplate,
              value: value.templateKey.id,
            ),
            AccountDisplayFact(
              label: l10n.settingsAccountProtocol,
              value: context.protocolKindLabel(value.protocolLabel),
            ),
          ],
        ),
      ],
    );
  }
}

enum AccountManualModelFocus { id, name }

class AccountManualModelEditor extends StatefulWidget {
  const AccountManualModelEditor({
    required this.value,
    required this.onFieldChanged,
    required this.onConnectionChanged,
    required this.onWireApiChanged,
    required this.onRemove,
    this.focusField,
    super.key,
  });
  final ManualAccountModelPresentation value;
  final void Function(ManualModelField field, String raw) onFieldChanged;
  final ValueChanged<AccountConnection> onConnectionChanged;
  final ValueChanged<AccountWireApi> onWireApiChanged;
  final VoidCallback onRemove;
  final AccountManualModelFocus? focusField;

  @override
  State<AccountManualModelEditor> createState() =>
      _AccountManualModelEditorState();
}

class _AccountManualModelEditorState extends State<AccountManualModelEditor> {
  final FocusNode _idFocus = FocusNode();
  final FocusNode _nameFocus = FocusNode();
  Object? _focusRequest;

  @override
  void initState() {
    super.initState();
    _scheduleFocus();
  }

  @override
  void didUpdateWidget(covariant AccountManualModelEditor oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.focusField != widget.focusField ||
        oldWidget.value.editorKey != widget.value.editorKey) {
      _scheduleFocus();
    }
  }

  void _scheduleFocus() {
    final request = _focusRequest = Object();
    final node = switch (widget.focusField) {
      AccountManualModelFocus.id => _idFocus,
      AccountManualModelFocus.name => _nameFocus,
      null => null,
    };
    if (node == null) return;
    // The field must be attached and laid out. Replaced targets and disposed
    // rows cannot use an earlier request to steal focus from the current input.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted ||
          !identical(_focusRequest, request) ||
          node.context == null) {
        return;
      }
      FocusTraversalPolicy.defaultTraversalRequestFocusCallback(
        node,
        alignment: .15,
        duration: Duration.zero,
      );
    });
  }

  @override
  void dispose() {
    _idFocus.dispose();
    _nameFocus.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final value = widget.value;
    final onFieldChanged = widget.onFieldChanged;
    final onConnectionChanged = widget.onConnectionChanged;
    final onWireApiChanged = widget.onWireApiChanged;
    final onRemove = widget.onRemove;
    final l10n = AppLocalizations.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        LayoutBuilder(
          builder: (context, constraints) {
            final width = constraints.maxWidth >= 660
                ? (constraints.maxWidth - 16) / 2
                : constraints.maxWidth;
            return Wrap(
              spacing: 16,
              runSpacing: 16,
              children: [
                for (final field in [
                  (ManualModelField.id, value.id, l10n.settingsModelId),
                  (ManualModelField.name, value.name, l10n.settingsDisplayName),
                  (
                    ManualModelField.contextWindow,
                    value.contextWindow,
                    l10n.settingsContextBudget,
                  ),
                  (
                    ManualModelField.maxOutputTokens,
                    value.maxOutputTokens,
                    l10n.settingsOutputBudget,
                  ),
                ])
                  SizedBox(
                    width: width,
                    child: AccountRawTextField(
                      key: ValueKey(
                        AccountViewKeyValues.manualField(
                          value.editorKey,
                          field.$1.name,
                        ),
                      ),
                      value: field.$2,
                      focusNode: switch (field.$1) {
                        ManualModelField.id => _idFocus,
                        ManualModelField.name => _nameFocus,
                        _ => null,
                      },
                      label: field.$3,
                      enabled:
                          field.$1 != ManualModelField.id || value.canEditId,
                      keyboardType:
                          field.$1 == ManualModelField.contextWindow ||
                              field.$1 == ManualModelField.maxOutputTokens
                          ? TextInputType.number
                          : TextInputType.text,
                      onChanged: (raw) => onFieldChanged(field.$1, raw),
                    ),
                  ),
              ],
            );
          },
        ),
        const SizedBox(height: 12),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            Text(l10n.settingsProtocolType),
            for (final api in value.allowedWireApis)
              ChoiceChip(
                label: Text(switch (api) {
                  AccountWireApi.chatCompletions =>
                    l10n.settingsProtocolChatCompletionsHttp,
                  AccountWireApi.responses =>
                    l10n.settingsProtocolResponsesHttp,
                  AccountWireApi.geminiGenerateContent =>
                    l10n.settingsProtocolGeminiGenerateContentHttp,
                }),
                selected: value.wireApi == api,
                onSelected: (_) => onWireApiChanged(api),
              ),
          ],
        ),
        const SizedBox(height: 12),
        AccountConnectionControl(
          value: value.connection,
          allowed: value.allowedConnections,
          onChanged: onConnectionChanged,
        ),
        if (value.canRemove)
          Align(
            alignment: AlignmentDirectional.centerStart,
            child: TextButton.icon(
              onPressed: onRemove,
              icon: const Icon(Icons.delete_outline),
              label: Text(l10n.settingsRemoveModel),
            ),
          ),
        if (value.error != null) AccountInlineError(message: value.error!),
      ],
    );
  }
}

class AccountEditorFooter extends StatelessWidget {
  const AccountEditorFooter({
    required this.saving,
    required this.canSave,
    required this.onSave,
    required this.onCancel,
    this.saveLabel,
    super.key,
  });
  final bool saving;
  final bool canSave;
  final VoidCallback onSave;
  final VoidCallback onCancel;
  final String? saveLabel;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return Material(
      type: MaterialType.transparency,
      child: SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Wrap(
            alignment: WrapAlignment.end,
            crossAxisAlignment: WrapCrossAlignment.center,
            spacing: 12,
            runSpacing: 8,
            children: [
              if (saving)
                const SizedBox.square(
                  dimension: 20,
                  child: CircularProgressIndicator(strokeWidth: 2),
                ),
              OutlinedButton(
                key: const ValueKey<String>('account-cancel'),
                onPressed: onCancel,
                child: Text(l10n.commonCancel),
              ),
              FilledButton(
                key: const ValueKey<String>('account-save'),
                onPressed: canSave && !saving ? onSave : null,
                child: Text(saveLabel ?? l10n.commonSave),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
