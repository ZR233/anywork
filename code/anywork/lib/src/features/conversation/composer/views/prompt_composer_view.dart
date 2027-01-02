import '../../../../shared/skill_completion.dart';
import '../../../../shared/session_reference_widgets.dart';

import 'package:anywork_client/models.dart' show SkillSummaryView;
import 'package:material_ui/material_ui.dart';

import '../../../../domain/models/chat_model_setup.dart';
import '../../../../domain/models/composer_primary_action.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/composer_action_button.dart';
import '../../../../shared/conversation_composer.dart';
import '../../../../shared/composer_exceptions.dart';
import '../../../../shared/start_page_composer_view.dart';
import '../state/composer_input_state.dart';
import '../view_models/composer_actions.dart';
import '../widgets/chat_model_setup_flow.dart';
import 'prompt_composer_exceptions.dart';

class PromptComposerView extends StatelessWidget {
  const PromptComposerView({
    required this.state,
    required this.actions,
    required this.targetKey,
    this.selectorBar,
    this.environmentBar,
    this.diagnostics = const PromptComposerDiagnostics(),
    this.onPasteFailure,
    this.creationCard = false,
    this.compact = false,
    this.skills = const [],
    this.skillCatalogBuilder,
    this.sessionCatalogBuilder,
    this.receiverThreadId,
    this.referenceProjectNames = const {},
    this.skillCompletionScope,
    this.modelSetup,
    this.onModelSetupSubmit,
    super.key,
  });

  final ComposerInputState state;
  final ComposerActions actions;
  final Object targetKey;
  final Widget? selectorBar;
  final Widget? environmentBar;
  final PromptComposerDiagnostics diagnostics;
  final ValueChanged<Object>? onPasteFailure;
  final bool creationCard;
  final bool compact;
  final List<SkillSummaryView> skills;
  final SkillCatalogBuilder? skillCatalogBuilder;
  final SessionReferenceCatalogBuilder? sessionCatalogBuilder;
  final String? receiverThreadId;
  final Map<String, String> referenceProjectNames;
  final Object? skillCompletionScope;
  final ChatModelSetup? modelSetup;
  final VoidCallback? onModelSetupSubmit;

  @override
  Widget build(BuildContext context) {
    final composer = state.composer;
    final action = state.action;
    final attachmentEnabled = state.enabled;
    final editor = ConversationComposer(
      identity: targetKey,
      skillCompletionScope: skillCompletionScope,
      skills: skills,
      skillCatalogBuilder: skillCatalogBuilder,
      sessionCatalogBuilder: sessionCatalogBuilder,
      sessionReferences: state.sessionReferences,
      referenceProjectNames: referenceProjectNames,
      receiverThreadId: receiverThreadId,
      onSessionReferencesChanged: actions.updateSessionReferences,
      text: state.text,
      inputKey: StudioDriverKeys.composerInput,
      enabled: state.enabled,
      autofocus: creationCard,
      creationCard: creationCard,
      compact: compact,
      configuration: selectorBar,
      onTextChanged: actions.updateText,
      onSubmit:
          onModelSetupSubmit ??
          (modelSetup == null && state.enterSubmits ? actions.submit : null),
      attachments: composer.attachments,
      canAttach: attachmentEnabled,
      onRemoveAttachment: attachmentEnabled ? actions.removeAttachment : null,
      onPickLocal: (isCurrent) async {
        actions.pickAttachments(isCurrent);
      },
      onAddUrl: (url, isCurrent) async {
        if (isCurrent()) actions.addUrl(url);
      },
      onDropFiles: actions.dropAttachments,
      onPaste: (pasteText, isCurrent) => actions.paste(
        ComposerTextPaste(
          invoke: () async {
            if (isCurrent()) await pasteText();
          },
          isCurrent: isCurrent,
          onFailure: onPasteFailure,
        ),
      ),
      primaryAction:
          state.execution == null &&
              (state.submissionPending ||
                  state.preparingOperationId != null &&
                      state.text.trim().isEmpty &&
                      composer.attachments.isEmpty &&
                      state.sessionReferences.isEmpty)
          ? ComposerActionPresentation(
              buttonKey: StudioDriverKeys.composerStop,
              state: ComposerActionButtonState.stop,
              tooltip: context.l10n.composerCancelPreparation,
              onPressed: actions.cancelPreparation,
            )
          : _primaryActionButton(context, action),
    );
    final items = diagnostics.describe(context, state);
    if (environmentBar case final environment?) {
      return StartPageComposerView(
        environmentBar: environment,
        composer: editor,
        exceptions: items,
      );
    }
    return ComposerInputSection(composer: editor, exceptions: items);
  }

  /// 每种主动作占用同一个圆按钮槽，状态说明不挤占配置工具栏。
  ComposerActionPresentation _primaryActionButton(
    BuildContext context,
    ComposerPrimaryAction action,
  ) {
    final sendKind =
        action.kind == ComposerPrimaryActionKind.send ||
        action.kind == ComposerPrimaryActionKind.sendAndContinue;
    final enabled = sendKind
        ? onModelSetupSubmit != null || (modelSetup == null && action.enabled)
        : action.enabled;
    final key = switch (action.kind) {
      ComposerPrimaryActionKind.stop => StudioDriverKeys.composerStop,
      ComposerPrimaryActionKind.sendAndContinue ||
      ComposerPrimaryActionKind.send =>
        enabled
            ? StudioDriverKeys.composerSubmit
            : const ValueKey('composer-submit-disabled'),
      ComposerPrimaryActionKind.stopping => StudioDriverKeys.composerStopping,
      ComposerPrimaryActionKind.continuing =>
        StudioDriverKeys.composerContinuing,
      ComposerPrimaryActionKind.continueConversation =>
        StudioDriverKeys.composerContinue,
      ComposerPrimaryActionKind.readOnly => const ValueKey(
        'composer-submit-disabled',
      ),
    };
    final tooltip = switch (action.kind) {
      ComposerPrimaryActionKind.stop => context.l10n.composerStop,
      ComposerPrimaryActionKind.sendAndContinue =>
        context.l10n.composerSendAndContinue,
      ComposerPrimaryActionKind.send => context.l10n.composerSend,
      ComposerPrimaryActionKind.stopping => context.l10n.composerStopping,
      ComposerPrimaryActionKind.continuing => context.l10n.composerContinuing,
      ComposerPrimaryActionKind.continueConversation =>
        context.l10n.composerContinueTooltip,
      ComposerPrimaryActionKind.readOnly =>
        context.l10n.composerAgentReadOnlyTitle,
    };
    return ComposerActionPresentation(
      buttonKey: key,
      progressKey: StudioDriverKeys.composerPending,
      tooltip: sendKind && modelSetup != null
          ? chatModelSetupLabel(context, modelSetup!.step)
          : tooltip,
      state: action.busy
          ? ComposerActionButtonState.busy
          : switch (action.kind) {
              ComposerPrimaryActionKind.send => ComposerActionButtonState.send,
              ComposerPrimaryActionKind.sendAndContinue =>
                ComposerActionButtonState.sendAndContinue,
              ComposerPrimaryActionKind.stop => ComposerActionButtonState.stop,
              ComposerPrimaryActionKind.continueConversation =>
                ComposerActionButtonState.continueConversation,
              ComposerPrimaryActionKind.stopping ||
              ComposerPrimaryActionKind.continuing =>
                ComposerActionButtonState.busy,
              ComposerPrimaryActionKind.readOnly =>
                ComposerActionButtonState.readOnly,
            },
      onPressed: !enabled
          ? null
          : action.kind == ComposerPrimaryActionKind.stop
          ? () => actions.stop(state.execution!.id)
          : action.kind == ComposerPrimaryActionKind.continueConversation
          ? actions.continueConversation
          : sendKind
          ? onModelSetupSubmit ?? actions.submit
          : null,
    );
  }
}
