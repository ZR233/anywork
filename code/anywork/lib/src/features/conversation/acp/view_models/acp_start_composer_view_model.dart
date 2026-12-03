import 'dart:typed_data';

import 'package:riverpod_annotation/riverpod_annotation.dart';
import 'package:anywork_client/studio_client.dart';

import '../../../../presentation/providers/attachment_drafts.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/start_session_controller.dart';
import '../state/acp_view_state.dart';
import '../../composer/view_models/start_backend_view_model.dart';
import 'acp_session_view_model.dart';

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
    final accountId = draft.project.acpAccountId;
    final service = ref
        .watch(startBackendViewModelProvider(workspaceId))
        .selectedService;
    final preparation = sessionDraft.acpPreparations[workspaceId];
    final threadId = switch (preparation) {
      AcpDraftReady(:final threadId) ||
      AcpDraftNeedsConfiguration(:final threadId) => threadId,
      _ => null,
    };
    final session = threadId == null
        ? null
        : ref.watch(acpConversationStateProvider(threadId)).value;
    final preparationError = switch (preparation) {
      AcpDraftFailed(:final error) ||
      AcpDraftNeedsConfiguration(:final error) => error,
      _ => null,
    };
    return AcpStartComposerViewState(
      workspaceId: workspaceId,
      text: draft.project.text,
      accountId: accountId,
      serviceName: service?.name,
      brandKey: service?.brandKey,
      submitting: draft.submitting,
      serviceEnabled: service?.enabled == true,
      preparing: preparation is AcpDraftPreparing,
      preparedThreadId: threadId,
      ready:
          preparation is AcpDraftReady &&
          session?.ready == true &&
          session?.configPending == false &&
          session?.configError == null &&
          session?.disconnected == false &&
          session?.observationEnded == false,
      stagedAttachments: composer.attachments,
      failureMessage:
          (preparationError ?? session?.configError ?? session?.error) != null
          ? formatAcpError(
              (preparationError ?? session?.configError ?? session?.error)!,
            )
          : failure == null
          ? null
          : formatAcpError(failure),
    );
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

  Future<void> retryPreparation() => ref
      .read(anyworkClientProvider)
      .drafts
      .startDraft
      .prepareAcp(workspaceId, retry: true);
  void acceptConfiguration() => ref
      .read(anyworkClientProvider)
      .drafts
      .startDraft
      .acceptAcpConfiguration(workspaceId);

  Future<bool> submit() {
    return ref
        .read(anyworkClientProvider)
        .drafts
        .startDraft
        .submit(workspaceId);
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
