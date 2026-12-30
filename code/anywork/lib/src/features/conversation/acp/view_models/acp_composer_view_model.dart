import 'dart:typed_data';

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/observe_client.dart';
import '../state/acp_view_state.dart';
import 'acp_content_view_model.dart';
import 'acp_session_view_model.dart';

part 'acp_composer_view_model.g.dart';

AcpComposerBlocker? _computeBlocker({
  required bool hasState,
  required bool disconnected,
  required bool observationEnded,
  required bool openPending,
  required bool ready,
  required bool configPending,
  required Object? configError,
}) {
  if (!hasState) {
    return const AcpComposerBlocker(kind: AcpComposerBlockerKind.opening);
  }
  if (disconnected) {
    return const AcpComposerBlocker(kind: AcpComposerBlockerKind.disconnected);
  }
  if (observationEnded) {
    return const AcpComposerBlocker(
      kind: AcpComposerBlockerKind.observationEnded,
    );
  }
  if (openPending) {
    return const AcpComposerBlocker(kind: AcpComposerBlockerKind.initializing);
  }
  if (!ready) {
    return const AcpComposerBlocker(kind: AcpComposerBlockerKind.notReady);
  }
  if (configPending) {
    return const AcpComposerBlocker(kind: AcpComposerBlockerKind.configPending);
  }
  if (configError != null) {
    return AcpComposerBlocker(
      kind: AcpComposerBlockerKind.configError,
      detail: formatAcpError(configError),
    );
  }
  return null;
}

@riverpod
class AcpComposerViewModel extends _$AcpComposerViewModel {
  @override
  AcpComposerViewState build(String threadId) {
    final client = ref.watch(anyworkClientProvider);
    final draftOwner = client.drafts.composer(threadId);
    final draft = observeClient(
      ref,
      draftOwner.source,
      (_) => ref.invalidateSelf(),
    );
    final asyncState = ref.watch(acpConversationStateProvider(threadId));
    final state = asyncState.value;
    final canRecover =
        asyncState.hasError ||
        state?.disconnected == true ||
        state?.observationEnded == true ||
        (state?.error != null && state?.ready != true);
    final activity = state?.activity ?? acpIdleActivity;
    final interrupting =
        !canRecover &&
        (activity.kind == AcpSessionActivityKind.stopping ||
            (activity.promptRun != null &&
                activity.promptRun == state?.stoppingRun));
    final session = (
      hasState: state != null,
      disconnected: state?.disconnected ?? false,
      observationEnded: state?.observationEnded ?? false,
      openPending: state?.openPending ?? false,
      ready: state?.ready ?? false,
      configPending: state?.configPending ?? false,
      configError: state?.configError,
      sendPending: state?.sendPending ?? false,
      isRunning: activity.promptRun != null || interrupting,
    );

    final blocker = session.sendPending
        ? const AcpComposerBlocker(kind: AcpComposerBlockerKind.sending)
        : draft.isSubmissionPending && canRecover
        ? const AcpComposerBlocker(kind: AcpComposerBlockerKind.initializing)
        : _computeBlocker(
            hasState: session.hasState || asyncState.hasError,
            disconnected: session.disconnected,
            observationEnded: session.observationEnded,
            openPending: session.openPending,
            ready: session.ready,
            configPending: session.configPending,
            configError: session.configError,
          );
    final canAttach =
        session.ready && !session.disconnected && !session.observationEnded;
    // The ACP owner records a configuration failure before rethrowing the same
    // object to the draft. Only suppress that exact failure when the visible
    // blocker describes it; a matching message does not identify an error.
    final draftErrorAlreadyPresented =
        blocker?.kind == AcpComposerBlockerKind.configError &&
        identical(draft.failure, session.configError);

    final interruptTarget = _interruptIdentity(state?.interruptTarget);
    return AcpComposerViewState(
      threadId: threadId,
      sessionReferences: draft.sessionReferences,
      draftText: draft.draft,
      attachments: draft.attachments,
      supportsImagePaste: canAttach,
      canSend:
          (blocker == null || canRecover) &&
          !session.sendPending &&
          !draft.isSubmissionPending,
      isRunning: session.isRunning && !canRecover,
      interrupting: interrupting,
      interruptTarget: interruptTarget,
      canInterrupt:
          interruptTarget != null &&
          !session.sendPending &&
          !draft.isSubmissionPending &&
          !interrupting,
      canAttach: canAttach && !draft.isSubmissionPending,
      submitting: draft.isSubmissionPending,
      availableCommands: mapAcpSlashCommands(
        state?.availableCommands ?? const [],
      ),
      blocker: blocker,
      draftError: draftErrorAlreadyPresented ? null : draft.error,
    );
  }

  void updateSessionReferences(List<SessionReference> references) {
    ref
        .read(anyworkClientProvider)
        .drafts
        .composer(threadId)
        .updateSessionReferences(references);
  }

  void updateDraft(String text) {
    ref.read(anyworkClientProvider).drafts.composer(threadId).updateDraft(text);
  }

  void reportFailure(Object error) {
    ref
        .read(anyworkClientProvider)
        .drafts
        .composer(threadId)
        .reportFailure(error);
  }

  Future<void> submit() async {
    if (!state.canSend || !state.hasSendableInput) return;
    final draft = ref.read(anyworkClientProvider).drafts.composer(threadId);
    try {
      await draft.submit();
    } catch (error) {
      draft.reportFailure(error);
    }
  }

  Future<void> setThreadMode(String modeId) async {
    final client = ref.read(anyworkClientProvider);
    final draft = client.drafts.composer(threadId);
    try {
      await coordinateAcpSessionCommand(
        client,
        threadId,
        (owner) => owner.setThreadMode(modeId),
      );
    } catch (error) {
      draft.reportFailure(error);
    }
  }

  Future<void> cancelPreparation() => ref
      .read(anyworkClientProvider)
      .drafts
      .composer(threadId)
      .cancelSubmission();

  Future<void> interrupt(AcpInterruptIdentity? expected) async {
    if (!state.canInterrupt || expected == null) return;
    final client = ref.read(anyworkClientProvider);
    await coordinateAcpSessionCommand(client, threadId, (owner) async {
      final current = owner.state.interruptTarget;
      if (current == null || _interruptIdentity(current) != expected) {
        throw AcpBusinessFailureView(
          kind: AcpBusinessFailureKindView.stale,
          message: 'The displayed ACP run is no longer current',
        );
      }
      await owner.interrupt(expected: current);
    });
  }

  AcpInterruptIdentity? _interruptIdentity(AcpInterruptRequestView? request) {
    if (request == null) return null;
    return (
      sessionId: request.target.sessionId,
      agentId: request.target.agentId,
      threadId: request.target.threadId,
      targetInstance: request.target.instance,
      runInstance: request.run.instance,
      runSequence: request.run.sequence,
    );
  }

  Future<void> pickLocalAttachments(
    Future<List<String>> Function() choosePaths,
  ) async {
    // Bind to the originating thread's draft owner synchronously before
    // awaiting the picker so later thread switches cannot misattribute files
    // or failures.
    final original = ref.read(anyworkClientProvider).drafts.composer(threadId);
    try {
      final paths = await choosePaths();
      if (paths.isNotEmpty) {
        await original.addLocalAttachments(paths);
      }
    } catch (error) {
      original.reportFailure(error);
    }
  }

  Future<void> addLocalAttachments(List<String> paths) async {
    if (paths.isEmpty) return;
    final original = ref.read(anyworkClientProvider).drafts.composer(threadId);
    try {
      await original.addLocalAttachments(paths);
    } catch (error) {
      original.reportFailure(error);
    }
  }

  Future<void> addAttachmentSources(List<AttachmentSource> sources) => ref
      .read(anyworkClientProvider)
      .drafts
      .composer(threadId)
      .addAttachmentSources(sources);

  Future<void> addRemoteAttachment(String url) async {
    final original = ref.read(anyworkClientProvider).drafts.composer(threadId);
    try {
      await original.addRemoteAttachment(url);
    } catch (error) {
      original.reportFailure(error);
    }
  }

  Future<void> removeAttachment(String draftId) => ref
      .read(anyworkClientProvider)
      .drafts
      .composer(threadId)
      .removeAttachment(draftId);

  Future<void> pasteImage(Uint8List pngBytes) async {
    final original = ref.read(anyworkClientProvider).drafts.composer(threadId);
    try {
      await original.addClipboardImage(pngBytes);
    } catch (error) {
      original.reportFailure(error);
    }
  }
}
