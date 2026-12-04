import 'package:material_ui/material_ui.dart';
import 'package:anywork_client/models.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/composer_action_button.dart';
import '../../../../shared/conversation_composer.dart';
import '../../../../shared/studio_chrome.dart';
import '../state/acp_view_state.dart';

/// Binds ACP draft eligibility and diagnostics to the shared conversation editor.
class AcpStartComposerView extends StatelessWidget {
  const AcpStartComposerView({
    super.key,
    required this.state,
    required this.onDraftChanged,
    required this.onSubmit,
    this.configurationBar,
    this.onRetryPreparation,
    this.onCancelFirstInput,
    this.onRecoverFirstInput,
    this.onAbandonFirstInput,
    this.onSignIn,
    this.onRemoveAttachment,
    this.localCapabilities = const [],
    this.remoteCapabilities = const [],
    this.onPickLocal,
    this.onAddUrl,
    this.onPaste,
    this.onDropFiles,
  });

  final AcpStartComposerViewState state;
  final ValueChanged<String> onDraftChanged;
  final VoidCallback onSubmit;
  final Widget? configurationBar;
  final VoidCallback? onRetryPreparation;
  final VoidCallback? onCancelFirstInput;
  final VoidCallback? onRecoverFirstInput;
  final VoidCallback? onAbandonFirstInput;
  final VoidCallback? onSignIn;
  final ValueChanged<String>? onRemoveAttachment;
  final List<ModelInputCapabilityView> localCapabilities;
  final List<ModelInputCapabilityView> remoteCapabilities;
  final Future<void> Function(List<ModelInputCapabilityView>, bool Function())?
  onPickLocal;
  final Future<void> Function(String, bool Function())? onAddUrl;
  final void Function(Future<void> Function(), bool Function())? onPaste;
  final ComposerDropHandler? onDropFiles;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    return ConversationComposer(
      identity: ('acp-start', state.workspaceId),
      text: state.text,
      inputKey: ValueKey(AcpViewKeyValues.startInput(state.workspaceId)),
      onTextChanged: onDraftChanged,
      onSubmit: state.canCreate ? onSubmit : null,
      enabled: state.canEditDraft,
      autofocus: true,
      creationCard: true,
      configuration: configurationBar,
      attachments: state.stagedAttachments,
      onRemoveAttachment: state.canEditDraft ? onRemoveAttachment : null,
      canAttach: state.canEditDraft && onPickLocal != null,
      localCapabilities: localCapabilities,
      remoteCapabilities: remoteCapabilities,
      onPickLocal: onPickLocal,
      onAddUrl: onAddUrl,
      onPaste: onPaste,
      onDropFiles: onDropFiles,
      primaryAction: ComposerActionPresentation(
        buttonKey: ValueKey(AcpViewKeyValues.startSubmit(state.workspaceId)),
        state: state.submitting || state.preparing
            ? ComposerActionButtonState.busy
            : ComposerActionButtonState.send,
        tooltip: state.preparing
            ? l10n.acpComposerBlockerInitializing
            : state.submitting
            ? l10n.acpStartCreatingAction
            : l10n.composerSend,
        onPressed: state.canCreate ? onSubmit : null,
      ),
      diagnostics: [
        if (state.authenticationRequired)
          Row(
            children: [
              Expanded(child: Text(l10n.acpAuthRequiredTitle)),
              if (onSignIn != null)
                TextButton(onPressed: onSignIn, child: Text(l10n.acpAuthLogin)),
            ],
          ),
        if (state.configurationStale)
          Row(
            children: [
              Expanded(child: Text(l10n.acpInitialConfigurationStale)),
              if (onRetryPreparation != null)
                IconButton(
                  tooltip: l10n.acpHistoryRefresh,
                  onPressed: onRetryPreparation,
                  icon: const Icon(Icons.refresh),
                ),
            ],
          ),
        if (state.failureMessage case final failure?)
          Row(
            children: [
              Expanded(
                child: StudioInlineMessage(
                  icon: Icons.error_outline_rounded,
                  message: failure,
                  color: context.colors.error,
                ),
              ),
              if (onRetryPreparation != null &&
                  !state.configurationStale &&
                  !state.authenticationRequired &&
                  onRecoverFirstInput == null)
                IconButton(
                  tooltip: l10n.composerRetrySubmission,
                  onPressed: onRetryPreparation,
                  icon: const Icon(Icons.refresh),
                ),
            ],
          ),
        if (onCancelFirstInput != null ||
            onRecoverFirstInput != null ||
            onAbandonFirstInput != null)
          Wrap(
            spacing: 8,
            children: [
              if (onCancelFirstInput != null)
                TextButton(
                  onPressed: onCancelFirstInput,
                  child: Text(l10n.composerCancelPreparation),
                ),
              if (onRecoverFirstInput != null)
                TextButton(
                  onPressed: onRecoverFirstInput,
                  child: Text(l10n.sessionDraftRecover),
                ),
              if (onAbandonFirstInput != null)
                TextButton(
                  onPressed: onAbandonFirstInput,
                  child: Text(l10n.sessionDraftAbandon),
                ),
            ],
          ),
      ],
    );
  }
}
