import 'package:anywork_client/models.dart' show SessionReference;
import 'package:material_ui/material_ui.dart';

import '../../../../shared/session_reference_widgets.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/composer_action_button.dart';
import '../../../../shared/conversation_composer.dart';
import '../../../../shared/composer_exceptions.dart';
import '../../../../shared/start_page_composer_view.dart';
import '../state/acp_view_state.dart';

/// Binds ACP draft eligibility and diagnostics to the shared conversation editor.
class AcpStartComposerView extends StatelessWidget {
  const AcpStartComposerView({
    super.key,
    required this.state,
    required this.onDraftChanged,
    this.referenceProjectNames = const {},
    this.onSessionReferencesChanged,
    this.sessionCatalogBuilder,
    required this.onSubmit,
    this.configurationBar,
    this.environmentBar,
    this.onRetryPreparation,
    this.onCancelFirstInput,
    this.onRecoverFirstInput,
    this.onAbandonFirstInput,
    this.onSignIn,
    this.onRemoveAttachment,
    this.onPickLocal,
    this.onAddUrl,
    this.onPaste,
    this.onDropFiles,
  });

  final AcpStartComposerViewState state;
  final ValueChanged<String> onDraftChanged;
  final Map<String, String> referenceProjectNames;
  final ValueChanged<List<SessionReference>>? onSessionReferencesChanged;
  final SessionReferenceCatalogBuilder? sessionCatalogBuilder;
  final VoidCallback onSubmit;
  final Widget? configurationBar;
  final Widget? environmentBar;
  final VoidCallback? onRetryPreparation;
  final VoidCallback? onCancelFirstInput;
  final VoidCallback? onRecoverFirstInput;
  final VoidCallback? onAbandonFirstInput;
  final VoidCallback? onSignIn;
  final Future<void> Function(String)? onRemoveAttachment;
  final Future<void> Function(bool Function())? onPickLocal;
  final Future<void> Function(String, bool Function())? onAddUrl;
  final void Function(Future<void> Function(), bool Function())? onPaste;
  final ComposerDropHandler? onDropFiles;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final editor = ConversationComposer(
      identity: ('acp-start', state.workspaceId),
      text: state.text,
      sessionCatalogBuilder: sessionCatalogBuilder,
      sessionReferences: state.sessionReferences,
      referenceProjectNames: referenceProjectNames,
      onSessionReferencesChanged: onSessionReferencesChanged,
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
    );

    final failure = state.failureMessage;
    final recover = onRecoverFirstInput;
    final retry = onRetryPreparation;
    final signIn = onSignIn;
    final cancel = onCancelFirstInput;
    final abandon = onAbandonFirstInput;
    final recovery = [
      if (state.retryInputId case final id?) ...[
        if (recover != null)
          ComposerExceptionAction(
            l10n.sessionDraftRecover,
            recover,
            id: (#recoverFirstInput, id),
          ),
        if (abandon != null)
          ComposerExceptionAction(
            l10n.sessionDraftAbandon,
            abandon,
            id: (#abandonFirstInput, id),
          ),
      ],
    ];
    final exceptions = [
      if (state.authenticationRequired)
        ComposerException(
          summary: l10n.acpAuthRequiredTitle,
          detail: failure,
          actions: recovery,
        )
      else if (state.configurationStale)
        ComposerException(
          summary: l10n.acpInitialConfigurationStale,
          detail: failure,
          actions: recovery,
        )
      else if (failure != null || recovery.isNotEmpty)
        ComposerException(
          summary: failure ?? l10n.preparationUnknownTitle,
          detail: failure,
          actions: [
            ...recovery,
            if (retry != null && recover == null)
              ComposerExceptionAction(
                l10n.acpHistoryRefresh,
                retry,
                id: (
                  #refreshPreparation,
                  state.workspaceId,
                  state.accountId,
                  failure,
                ),
              ),
          ],
        ),
    ];
    // ACP login and initial configuration repair belong to the service
    // workflow, not to the diagnostic or the next draft's submit action.
    final preparationActions = [
      if (state.authenticationRequired && signIn != null)
        TextButton(onPressed: signIn, child: Text(l10n.acpAuthLogin))
      else if (state.configurationStale && retry != null)
        TextButton(onPressed: retry, child: Text(l10n.acpHistoryRefresh)),
      if (cancel != null)
        TextButton(
          onPressed: cancel,
          child: Text(l10n.composerCancelPreparation),
        ),
    ];
    final controls = preparationActions.isEmpty
        ? null
        : Wrap(spacing: 8, children: preparationActions);
    if (environmentBar case final environment?) {
      return StartPageComposerView(
        environmentBar: environment,
        composer: editor,
        preparationControls: controls,
        exceptions: exceptions,
      );
    }
    return ComposerInputSection(
      exceptions: exceptions,
      composer: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [controls ?? const SizedBox.shrink(), editor],
      ),
    );
  }
}
