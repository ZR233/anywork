import 'dart:typed_data';

import 'package:riverpod_annotation/riverpod_annotation.dart';
import 'package:anywork_client/studio_client.dart';

import '../../../../presentation/providers/attachment_drafts.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/observe_client.dart';
import '../../../../presentation/providers/start_session_controller.dart';
import '../state/acp_view_state.dart';
import '../../composer/view_models/start_backend_view_model.dart';
import 'acp_session_view_model.dart';
import 'acp_configuration_view_model.dart';

part 'acp_start_composer_view_model.g.dart';

@riverpod
class AcpStartComposerViewModel extends _$AcpStartComposerViewModel {
  @override
  AcpStartComposerViewState build(String workspaceId) {
    final sessionDraft = ref.watch(startSessionControllerProvider);
    final draft = (
      project: sessionDraft.forProject(workspaceId),
      submitting: sessionDraft.submitting,
    );
    final composer = ref
        .watch(attachmentReferencesProvider)
        .newThread(workspaceId);
    final failure = composer.failure;
    final owner = ref.read(anyworkClientProvider).drafts.startDraft;
    final cache = observeClient(
      ref,
      owner.acpConfiguration,
      (_) => ref.invalidateSelf(),
    );
    final accountId = draft.project.acpAccountId;
    final service = ref
        .watch(startBackendViewModelProvider(workspaceId))
        .selectedService;
    final configuration = cache?.snapshot;
    final phase = cache?.phase;
    final authenticationRequired =
        phase == DraftAcpCachePhase.authenticationRequired;
    final preparation = sessionDraft.preparations[workspaceId];
    return AcpStartComposerViewState(
      workspaceId: workspaceId,
      sessionReferences: draft.project.sessionReferences,
      text: draft.project.text,
      accountId: accountId,
      serviceName: service?.name,
      brandKey: service?.brandKey,
      submitting: draft.submitting,
      draftFrozen: sessionDraft.frozen,
      preparing: phase == DraftAcpCachePhase.loading,
      configurationStale: phase == DraftAcpCachePhase.stale,
      authenticationRequired: authenticationRequired,
      retryInputId: sessionDraft.frozen && !draft.submitting
          ? preparation?.inputId
          : null,
      serviceEnabled: service?.enabled == true,
      ready: service?.enabled == true && !authenticationRequired,
      configurationControls: configuration?.accountId == accountId
          ? mapAcpConfigControls(
              options: configuration?.options,
              modes: configuration?.modes,
              selections: owner.acpSelections,
              legacyMode: owner.acpMode,
            )
          : const [],
      stagedAttachments: composer.attachments,
      failureMessage: failure == null
          ? cache?.failure?.message
          : formatAcpError(failure),
    );
  }

  void updateSessionReferences(List<SessionReference> references) {
    ref
        .read(anyworkClientProvider)
        .drafts
        .startDraft
        .updateSessionReferences(workspaceId, references);
  }

  void updateDraft(String text) {
    ref
        .read(anyworkClientProvider)
        .drafts
        .startDraft
        .updateDraft(workspaceId, text);
  }

  void setMode(ThreadModeId mode) {
    ref
        .read(anyworkClientProvider)
        .drafts
        .startDraft
        .setMode(workspaceId, mode);
  }

  Future<void> refreshConfiguration() => ref
      .read(anyworkClientProvider)
      .drafts
      .startDraft
      .refreshAcpConfiguration();

  Future<void> cancelFirstInput() => ref
      .read(anyworkClientProvider)
      .drafts
      .startDraft
      .cancelSubmission(workspaceId);

  Future<void> recoverFirstInput(String inputId) async {
    if (!ref.mounted) return;
    await ref
        .read(anyworkClientProvider)
        .drafts
        .startDraft
        .recoverFirstInput(workspaceId, inputId);
  }

  Future<void> abandonFirstInput(String inputId) async {
    if (!ref.mounted) return;
    final client = ref.read(anyworkClientProvider);
    try {
      await client.drafts.startDraft.abandonFirstInput(workspaceId, inputId);
    } catch (error) {
      if (ref.mounted) {
        client.drafts.attachments.reportNewThreadFailure(workspaceId, error);
      }
    }
  }

  Future<bool> submit() {
    return ref
        .read(anyworkClientProvider)
        .threadCommands
        .submitSessionDraft(workspaceId);
  }

  Future<void> removeAttachment(String draftId) => ref
      .read(anyworkClientProvider)
      .drafts
      .attachments
      .removeNewThreadDraft(workspaceId, draftId);

  Future<void> pickLocalAttachments(
    Future<List<String>> Function() pick,
    ThreadModeId mode,
    bool Function() isCurrent,
  ) async {
    if (!isCurrent()) return;
    try {
      final paths = await pick();
      if (isCurrent() && paths.isNotEmpty) {
        await addLocalAttachments(paths, mode, isCurrent);
      }
    } catch (error) {
      if (isCurrent()) reportFailure(error);
    }
  }

  Future<void> addLocalAttachments(
    List<String> paths,
    ThreadModeId mode,
    bool Function() isCurrent,
  ) => addAttachmentSources(
    [for (final path in paths) AttachmentSource.localFile(path)],
    mode,
    isCurrent,
  );

  Future<void> addAttachmentSources(
    List<AttachmentSource> sources,
    ThreadModeId mode,
    bool Function() isCurrent,
  ) => _add(
    isCurrent,
    (attachments) => attachments.admitNewThread(
      workspaceId: workspaceId,
      mode: mode,
      sources: sources,
    ),
  );

  Future<void> addRemoteAttachment(
    String url,
    ThreadModeId mode,
    bool Function() isCurrent,
  ) => _add(
    isCurrent,
    (attachments) => attachments.addNewThreadRemote(
      workspaceId: workspaceId,
      mode: mode,
      url: url,
    ),
  );

  Future<void> pasteImage(
    Uint8List bytes,
    ThreadModeId mode,
    bool Function() isCurrent,
  ) => _add(
    isCurrent,
    (attachments) => attachments.addNewThreadClipboard(
      workspaceId: workspaceId,
      mode: mode,
      pngBytes: bytes,
    ),
  );

  Future<void> _add(
    bool Function() isCurrent,
    Future<void> Function(AttachmentReferencesOwner) add,
  ) async {
    if (!isCurrent()) return;
    try {
      await add(ref.read(anyworkClientProvider).drafts.attachments);
    } catch (error) {
      if (isCurrent()) reportFailure(error);
    }
  }

  void reportFailure(Object error) => ref
      .read(anyworkClientProvider)
      .drafts
      .attachments
      .reportNewThreadFailure(workspaceId, error);
}
