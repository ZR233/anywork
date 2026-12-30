import 'dart:async';

import '../../composer/widgets/session_reference_catalog.dart';
import '../../../../presentation/providers/thread_directory_store.dart';

import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/clipboard_attachments.dart';
import '../../../../platform/clipboard_image_preprocessor.dart';
import '../../../../platform/desktop_drop_adapter.dart';
import '../../../../platform/dropped_attachments.dart';
import '../../../../platform/dropped_file.dart';
import '../../../../platform/file_picking.dart';
import '../../../../presentation/providers/mode_catalog_store.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../../shared/composer_notice.dart';
import '../../../status/session_selectors.dart';
import '../view_models/acp_composer_view_model.dart';
import '../view_models/acp_session_view_model.dart';
import '../views/acp_conversation_composer_view.dart';
import 'acp_configuration_connector.dart';

/// Thin Riverpod connector binding [AcpComposerViewModel], desktop file-drop,
/// native file pickers, and clipboard attachments to [AcpConversationComposerView].
class AcpComposerConnector extends ConsumerStatefulWidget {
  const AcpComposerConnector({
    super.key,
    required this.threadId,
    this.compact = false,
    this.hasStatusBar = false,
  });

  final String threadId;
  final bool compact;
  final bool hasStatusBar;

  @override
  ConsumerState<AcpComposerConnector> createState() =>
      _AcpComposerConnectorState();
}

class _AcpComposerConnectorState extends ConsumerState<AcpComposerConnector>
    with ComposerNotice<AcpComposerConnector> {
  bool _dragging = false;
  int _targetGeneration = 0;

  @override
  void didUpdateWidget(covariant AcpComposerConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.threadId != widget.threadId) {
      _dragging = false;
      _targetGeneration++;
      retireComposerNotice();
    }
  }

  Future<void> _pickLocalAttachments(String originThreadId) {
    final picker = ref.read(attachmentPathPickerProvider);
    final notifier = ref.read(
      acpComposerViewModelProvider(originThreadId).notifier,
    );
    return notifier.pickLocalAttachments(() => picker(extensions: const []));
  }

  Future<void> _handleDroppedFiles(
    String originThreadId,
    List<DroppedFileTransfer> files,
  ) async {
    final notifier = ref.read(
      acpComposerViewModelProvider(originThreadId).notifier,
    );
    try {
      await captureDroppedAttachments(files, notifier.addAttachmentSources);
    } catch (error) {
      notifier.reportFailure(error);
    }
  }

  Future<void> _handleClipboardPaste(
    String originThreadId,
    Future<void> Function() pasteText,
    bool supportsImages,
    bool Function() isInputCurrent,
  ) async {
    final generation = _targetGeneration;
    bool isCurrent() =>
        mounted &&
        widget.threadId == originThreadId &&
        _targetGeneration == generation &&
        isInputCurrent();
    if (!isCurrent()) return;
    await ClipboardImageWork.run('thread:$originThreadId', () async {
      await _handleClipboardPasteWork(
        originThreadId,
        pasteText,
        supportsImages,
        isCurrent,
      );
    });
  }

  Future<void> _handleClipboardPasteWork(
    String originThreadId,
    Future<void> Function() pasteText,
    bool supportsImages,
    bool Function() isCurrent,
  ) async {
    if (!isCurrent()) return;
    final l10n = context.l10n;
    final clipboard = ref.read(clipboardAttachmentReaderProvider);
    final notifier = ref.read(
      acpComposerViewModelProvider(originThreadId).notifier,
    );
    try {
      final attachment = await clipboard.read();
      if (!isCurrent()) return;
      switch (attachment) {
        case ClipboardAttachmentFiles(:final paths):
          await notifier.addLocalAttachments(paths);
        case ClipboardAttachmentImage(:final encodedBytes):
          final processed = await ClipboardImageWork.processImage(
            () => preprocessClipboardImage(encodedBytes),
          );
          if (!isCurrent()) return;
          await notifier.pasteImage(processed);
        case null:
          await pasteText();
      }
    } catch (error) {
      if (!isCurrent()) return;
      ClipboardImageWork.markFailed('thread:$originThreadId');
      showComposerNotice(
        error is ClipboardImageProcessingException
            ? l10n.composerClipboardImageProcessingFailed
            : l10n.composerClipboardReadFailed,
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final threadId = widget.threadId;
    final provider = acpComposerViewModelProvider(threadId);
    final state = ref.watch(provider);
    final notifier = ref.read(provider.notifier);
    final isChild = ref.watch(acpChildReadOnlyViewModelProvider(threadId));
    final workspaceId = ref.watch(
      threadMetadataStoreProvider(threadId)
          .select((state) => state.frame?.row?.workspaceId),
    );
    final session = ref.watch(
      acpConversationStateProvider(threadId).select(
        (value) => switch (value.value) {
          final current? => (
            ready: current.ready,
            configPending: current.configPending,
            disconnected: current.disconnected,
            observationEnded: current.observationEnded,
            workflowState: current.workflowState,
          ),
          null => null,
        },
      ),
    );
    final workflowState = session?.workflowState;
    final modeCatalog =
        ref.watch(modeCatalogStoreProvider).value ??
        const ThreadModeCatalogView(modes: []);
    final currentMode = ThreadModeId.fromId(
      workflowState?.modeId ?? ThreadModeId.auto.id,
    );
    final canSwitchMode =
        isChild == false &&
        !state.isRunning &&
        !state.submitting &&
        !state.interrupting &&
        session != null &&
        session.ready &&
        !session.configPending &&
        !session.disconnected &&
        !session.observationEnded;
    final inlineModeSelector = SessionModeSelector(
      catalog: modeCatalog,
      mode: currentMode,
      snapshotDisplayName: workflowState?.modeDisplayName,
      enabled: canSwitchMode,
      onSelected: (mode) => unawaited(notifier.setThreadMode(mode.id)),
    );
    final modeEntry = ComposerConfigurationEntry(
      id: 'acp-mode',
      inline: inlineModeSelector,
      measureInlineWidth: inlineModeSelector.measureInlineWidth,
      menuItem: SessionModeSelector(
        inMenu: true,
        catalog: modeCatalog,
        mode: currentMode,
        snapshotDisplayName: workflowState?.modeDisplayName,
        enabled: canSwitchMode,
        onSelected: (mode) => unawaited(notifier.setThreadMode(mode.id)),
      ),
    );

    return DesktopFileDropTarget(
      enabled: state.canAttach,
      onEnter: () => setState(() => _dragging = true),
      onLeave: () => setState(() => _dragging = false),
      onDrop: (files) {
        setState(() => _dragging = false);
        return _handleDroppedFiles(threadId, files);
      },
      child: AcpConversationComposerView(
        state: state,
        connectionStatusPresented:
            widget.hasStatusBar && session?.disconnected == true,
        compact: widget.compact,
        dragging: _dragging && state.canAttach,
        configurationBar: AcpConfigurationConnector(
          threadId: threadId,
          leadingEntries: [modeEntry],
        ),
        onDraftChanged: notifier.updateDraft,
        referenceProjectNames: state.sessionReferences.isEmpty
            ? const {}
            : sessionReferenceProjectNames(context, ref),
        onSessionReferencesChanged: isChild == false
            ? notifier.updateSessionReferences
            : null,
        sessionCatalogBuilder: workspaceId == null
            ? null
            : (query, builder) => SessionReferenceCatalog(
                query: query,
                workspaceId: workspaceId,
                threadId: threadId,
                builder: builder,
              ),
        onSubmit: () => unawaited(
          ClipboardImageWork.submitAfterPending('thread:$threadId', () async {
            if (mounted && widget.threadId == threadId) {
              await notifier.submit();
            }
          }),
        ),
        onInterrupt: () => unawaited(notifier.interrupt(state.interruptTarget)),
        onCancelPreparation: () => unawaited(notifier.cancelPreparation()),
        onPickLocalAttachments: () => _pickLocalAttachments(threadId),
        onAddRemoteAttachment: notifier.addRemoteAttachment,
        onRemoveAttachment: notifier.removeAttachment,
        onPasteClipboard: (defaultPaste, supportsImages, isCurrent) =>
            _handleClipboardPaste(
              threadId,
              defaultPaste,
              supportsImages,
              isCurrent,
            ),
      ),
    );
  }
}
