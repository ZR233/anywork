import 'dart:async';

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:riverpod/riverpod.dart' show Provider, ProviderListenableSelect;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/observe_client.dart';
import '../../../../presentation/providers/thread_directory_store.dart';

part 'acp_session_view_model.g.dart';

/// A missing directory row is unknown, never evidence that a member is root.
final acpChildReadOnlyViewModelProvider = Provider.autoDispose
    .family<bool?, String>((ref, threadId) {
      return ref.watch(
        threadMetadataStoreProvider(threadId).select((state) {
          final member = projectThreadMember(
            threadId,
            directoryRow: state.frame?.row,
            isCurrent: !state.closed && state.error == null && !state.isLoading,
          );
          return switch (member.identity) {
            AgentMemberIdentity.unknown => null,
            AgentMemberIdentity.child => true,
            AgentMemberIdentity.root => false,
          };
        }),
      );
    });

final _acpResidentOwnerProvider = Provider.autoDispose
    .family<AcpConversationSession?, String>((ref, threadId) {
      final sessions = ref.watch(anyworkClientProvider).acpSessions;
      final owner = sessions.conversationForThread(threadId);
      final observation = sessions.conversationOwners.watch((owners) {
        if (!identical(owners[threadId], owner)) ref.invalidateSelf();
      });
      ref.onDispose(observation.cancel);
      return owner;
    });

Duration? _neverRetryAcpOpen(int retryCount, Object error) => null;

/// Admits through the application's exact directory identity. Re-entering a
/// page borrows the existing Client owner; Ref never closes business membership.
@Riverpod(retry: _neverRetryAcpOpen)
Future<AcpConversationSession> acpConversationOwner(
  Ref ref,
  String threadId,
) async {
  final client = ref.watch(anyworkClientProvider);
  final existing = ref.watch(_acpResidentOwnerProvider(threadId));
  if (existing != null) return existing;

  final metadata = await _waitForWhileMounted(
    ref,
    ref.watch(threadMetadataDemandProvider(threadId)).state,
    (state) => !state.isLoading || state.error != null || state.closed,
  );
  if (metadata.error case final error?) throw error;

  // Directory rows identify members, but the session-agent snapshot owns the
  // explicit-close flag. Wait for the visible session's first snapshot rather
  // than treating a still-loading snapshot as permission to recover.
  final sessionId = metadata.frame?.row?.sessionId;
  final members = sessionId == null
      ? null
      : client.sessionAgentSource(sessionId);
  if (members != null) {
    await _waitForWhileMounted(
      ref,
      members,
      (state) => state.loaded || state.sync.phase == DomainSyncPhase.failed,
    );
  }

  final resident = client.acpSessions.conversationForThread(threadId);
  if (resident != null) return resident;
  final member = projectThreadMember(
    threadId,
    directoryRow: metadata.frame?.row,
    agent: client.observedAgent(threadId),
    isCurrent: !metadata.closed && metadata.frame?.row != null,
  );
  if (member.identity == AgentMemberIdentity.unknown) {
    throw StateError('The ACP member identity is unavailable');
  }
  if (member.blocksExecution) {
    throw AcpBusinessFailureView(
      kind: AcpBusinessFailureKindView.closed,
      message: '',
    );
  }
  return client.openAcpConversation(threadId);
}

bool _isClosedAcpFailure(Object? error) =>
    error is AcpBusinessFailureView &&
    error.kind == AcpBusinessFailureKindView.closed;

final acpConversationClosedProvider = Provider.autoDispose.family<bool, String>(
  (ref, threadId) {
    return ref.watch(
      acpConversationStateProvider(threadId).select(
        (state) =>
            _isClosedAcpFailure(state.error) ||
            _isClosedAcpFailure(state.value?.error),
      ),
    );
  },
);

/// Shared single-subscription observation of [AcpConversationState] for one
/// [threadId]. Downstream component ViewModels use `.select(...)` so streaming
/// message chunks only notify the active item rather than configuration, plan,
/// or composer controls.
@riverpod
AsyncValue<AcpConversationState> acpConversationState(
  Ref ref,
  String threadId,
) {
  final owner = ref.watch(acpConversationOwnerProvider(threadId));
  return owner.whenData(
    (session) =>
        observeClient(ref, session.source, (_) => ref.invalidateSelf()),
  );
}

String formatAcpError(Object error) {
  if (error is AcpBusinessFailureView) {
    final trimmed = error.message.trim();
    return trimmed.isEmpty ? error.toString() : trimmed;
  }
  if (error is StudioFailure) {
    final trimmed = error.message.trim();
    return trimmed.isEmpty ? error.toString() : trimmed;
  }
  return error.toString();
}

Future<void> coordinateAcpSessionCommand(
  AnyworkClient client,
  String threadId,
  Future<void> Function(AcpConversationSession owner) operation,
) async {
  final draft = client.drafts.composer(threadId);
  try {
    final owner = client.acpSessions.conversationForThread(threadId);
    if (owner == null) {
      throw StateError('ACP 会话尚未打开');
    }
    await operation(owner);
  } catch (error) {
    draft.reportFailure(error);
  }
}

Future<T> _waitForWhileMounted<T>(
  Ref ref,
  ValueObservation<T> source,
  bool Function(T value) predicate,
) {
  if (!ref.mounted) {
    return Future<T>.error(const AcpObservationDisposed());
  }
  final current = source.value;
  if (predicate(current)) {
    return Future<T>.value(current);
  }
  final completer = Completer<T>();
  late final Observation observation;
  observation = source.watch((value) {
    if (!predicate(value) || completer.isCompleted) return;
    observation.cancel();
    completer.complete(value);
  });
  ref.onDispose(() {
    observation.cancel();
    if (!completer.isCompleted) {
      completer.completeError(const AcpObservationDisposed());
    }
  });
  return completer.future;
}
