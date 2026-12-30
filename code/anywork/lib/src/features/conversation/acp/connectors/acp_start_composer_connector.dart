import 'dart:async';

import '../../composer/widgets/session_reference_catalog.dart';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/routing/app_route.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/clipboard_attachments.dart';
import '../../../../platform/clipboard_image_preprocessor.dart';
import '../../../../platform/dropped_attachments.dart';
import '../../../../platform/dropped_file.dart';
import '../../../../platform/file_picking.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/mode_catalog_store.dart';
import '../../../../presentation/providers/start_session_controller.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../../shared/composer_notice.dart';
import '../../../status/session_selectors.dart';
import '../../../shell/thread_preparation_card.dart';
import '../../../settings/accounts/state/account_presentations.dart';
import '../../composer/widgets/start_model_selector.dart';
import '../state/acp_view_state.dart';
import '../view_models/acp_start_composer_view_model.dart';
import '../views/acp_start_composer_view.dart';
import '../widgets/acp_configuration_bar.dart';
import 'acp_model_reference_connector.dart';

import 'package:anywork_client/models.dart';
import 'package:anywork_client/acp_sessions.dart';

/// Thin Riverpod connector binding [AcpStartComposerViewModel] to the pure
/// [AcpStartComposerView] start-page creation card.
class AcpStartComposerConnector extends ConsumerStatefulWidget {
  const AcpStartComposerConnector({
    super.key,
    required this.workspaceId,
    this.environmentBar,
  });

  final String workspaceId;
  final Widget? environmentBar;

  @override
  ConsumerState<AcpStartComposerConnector> createState() =>
      _AcpStartComposerConnectorState();
}

class _AcpStartComposerConnectorState
    extends ConsumerState<AcpStartComposerConnector>
    with ComposerNotice<AcpStartComposerConnector> {
  int _attachmentGeneration = 0;

  @override
  void didUpdateWidget(covariant AcpStartComposerConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.workspaceId != widget.workspaceId) {
      _attachmentGeneration++;
      retireComposerNotice();
    }
  }

  Future<void> _confirmAbandon(
    AcpStartComposerViewModel notifier,
    String expectedInputId,
  ) async {
    if (await confirmAbandonFirstInput(context) && mounted) {
      await notifier.abandonFirstInput(expectedInputId);
    }
  }

  Future<void> _paste(
    AcpStartComposerViewModel notifier,
    ThreadModeId mode,
    Future<void> Function() pasteText,
    bool Function() isCurrent,
  ) async {
    if (!isCurrent()) return;
    final workKey = 'start:${widget.workspaceId}';
    await ClipboardImageWork.run(workKey, () async {
      await _pasteWork(notifier, mode, pasteText, isCurrent);
    });
  }

  Future<void> _pasteWork(
    AcpStartComposerViewModel notifier,
    ThreadModeId mode,
    Future<void> Function() pasteText,
    bool Function() isCurrent,
  ) async {
    if (!isCurrent()) return;
    final failure = context.l10n.composerClipboardReadFailed;
    final imageFailure = context.l10n.composerClipboardImageProcessingFailed;
    try {
      final attachment = await ref
          .read(clipboardAttachmentReaderProvider)
          .read();
      if (!isCurrent()) return;
      switch (attachment) {
        case ClipboardAttachmentFiles(:final paths):
          await notifier.addLocalAttachments(paths, mode, isCurrent);
        case ClipboardAttachmentImage(:final encodedBytes):
          final processed = await ClipboardImageWork.processImage(
            () => preprocessClipboardImage(encodedBytes),
          );
          if (!isCurrent()) return;
          await notifier.pasteImage(processed, mode, isCurrent);
        case null:
          await pasteText();
      }
    } catch (error) {
      if (isCurrent()) {
        ClipboardImageWork.markFailed('start:${widget.workspaceId}');
        showComposerNotice(
          error is ClipboardImageProcessingException ? imageFailure : failure,
        );
      }
    }
  }

  Future<void> _drop(
    AcpStartComposerViewModel notifier,
    ThreadModeId mode,
    List<DroppedFileTransfer> files,
    bool Function() isCurrent,
  ) async {
    if (!isCurrent()) return;
    try {
      await captureDroppedAttachments(
        files,
        (sources) => notifier.addAttachmentSources(sources, mode, isCurrent),
      );
    } catch (error) {
      if (isCurrent()) notifier.reportFailure(error);
    }
  }

  @override
  Widget build(BuildContext context) {
    final workspaceId = widget.workspaceId;
    final provider = acpStartComposerViewModelProvider(workspaceId);
    final state = ref.watch(provider);
    final selectedMode = ref.watch(
      startSessionControllerProvider.select(
        (value) => value.forProject(workspaceId).mode,
      ),
    );
    ref.listen(
      startSessionControllerProvider.select((value) {
        final project = value.forProject(workspaceId);
        return (project.mode, project.acpAccountId, value.locked);
      }),
      (previous, next) {
        _attachmentGeneration++;
        if (previous?.$2 != next.$2) retireComposerNotice();
      },
    );
    ref.listen(
      accountsStateProvider.select(
        (value) => value.accounts
            .where((account) => account.identity.accountId == state.accountId)
            .firstOrNull
            ?.acpConnectionRevision,
      ),
      (_, _) => _attachmentGeneration++,
    );
    final startDraft = ref.read(anyworkClientProvider).drafts.startDraft;
    final generation = _attachmentGeneration;
    bool Function() qualify(bool Function() isInputCurrent) =>
        () =>
            mounted &&
            widget.workspaceId == workspaceId &&
            generation == _attachmentGeneration &&
            state.canEditDraft &&
            isInputCurrent();
    final modeCatalog =
        ref.watch(modeCatalogStoreProvider).value ??
        const ThreadModeCatalogView(modes: []);
    final notifier = ref.read(provider.notifier);
    final inlineModeSelector = SessionModeSelector(
      catalog: modeCatalog,
      mode: selectedMode,
      enabled: state.canEditDraft,
      onSelected: notifier.setMode,
    );
    final modeEntry = ComposerConfigurationEntry(
      id: 'acp-start-mode',
      inline: inlineModeSelector,
      measureInlineWidth: inlineModeSelector.measureInlineWidth,
      menuItem: SessionModeSelector(
        inMenu: true,
        catalog: modeCatalog,
        mode: selectedMode,
        enabled: state.canEditDraft,
        onSelected: notifier.setMode,
      ),
    );
    final serviceEntry = startModelConfigurationEntry(
      id: 'start-service',
      context: context,
      ref: ref,
      workspaceId: workspaceId,
    );
    return AcpStartComposerView(
      state: state,
      environmentBar: widget.environmentBar,
      onPickLocal: (isCurrent) => notifier.pickLocalAttachments(
        () => ref.read(attachmentPathPickerProvider)(extensions: const []),
        selectedMode,
        qualify(isCurrent),
      ),
      onAddUrl: (url, isCurrent) =>
          notifier.addRemoteAttachment(url, selectedMode, qualify(isCurrent)),
      onPaste: (pasteText, isCurrent) => unawaited(
        _paste(notifier, selectedMode, pasteText, qualify(isCurrent)),
      ),
      onDropFiles: (files, isCurrent) =>
          _drop(notifier, selectedMode, files, qualify(isCurrent)),
      configurationBar: AcpConfigurationBar(
        references: watchAcpModelReferences(
          ref,
          state.accountId,
          state.configurationControls,
        ),
        leadingEntries: [modeEntry, serviceEntry],
        state: AcpConfigurationViewState(
          enabled: state.canEditDraft,
          controls: state.configurationControls,
        ),
        onSelectValue: (id, value) => startDraft.setAcpConfig(
          AcpConfigId(id),
          AcpSelectConfigValueView(AcpConfigValueId(value)),
        ),
        onBooleanChanged: (id, value) => startDraft.setAcpConfig(
          AcpConfigId(id),
          AcpBooleanConfigValueView(value),
        ),
        onSelectLegacyMode: (id) => startDraft.setAcpMode(AcpModeId(id)),
      ),
      onRetryPreparation: () => unawaited(notifier.refreshConfiguration()),
      onCancelFirstInput: state.submitting
          ? () => unawaited(notifier.cancelFirstInput())
          : null,
      onRecoverFirstInput: state.retryInputId != null
          ? () => unawaited(notifier.recoverFirstInput(state.retryInputId!))
          : null,
      onAbandonFirstInput: state.retryInputId != null
          ? () => unawaited(_confirmAbandon(notifier, state.retryInputId!))
          : null,
      onSignIn: state.authenticationRequired && state.accountId != null
          ? () => AccountDetailsRoute(
              kind: AccountKind.acp,
              accountId: state.accountId!,
            ).push<void>(context)
          : null,
      onDraftChanged: notifier.updateDraft,
      referenceProjectNames: state.sessionReferences.isEmpty
          ? const {}
          : sessionReferenceProjectNames(context, ref),
      onSessionReferencesChanged: notifier.updateSessionReferences,
      sessionCatalogBuilder: (query, builder) => SessionReferenceCatalog(
        query: query,
        workspaceId: workspaceId,
        threadId: null,
        builder: builder,
      ),
      onSubmit: () => unawaited(
        ClipboardImageWork.submitAfterPending('start:$workspaceId', () async {
          if (mounted && widget.workspaceId == workspaceId) {
            await ref.read(provider.notifier).submit();
          }
        }),
      ),
      onRemoveAttachment: notifier.removeAttachment,
    );
  }
}
