import 'package:anywork_client/studio_client.dart'
    show
        CanonicalClockState,
        DomainSyncPhase,
        DomainSyncStatus,
        ThreadMcpStateSnapshot;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'client_provider.dart';
import 'observe_client.dart';

export 'package:anywork_client/studio_client.dart' show CanonicalClockState;

part 'mcp_store.g.dart';

@riverpod
CanonicalClockState<ThreadMcpStateSnapshot> threadMcp(
  Ref ref,
  String threadId,
) {
  final client = ref.read(anyworkClientProvider);
  final owner = client.existingThreadMcp(threadId);
  final failure = observeClientDemand(
    ref,
    ownsFailure: (owner) => owner == 'thread-mcp-page:$threadId',
  );
  if (owner != null) {
    final state = observeClient(ref, owner.source, (_) => ref.invalidateSelf());
    return failure == null
        ? state
        : state.withSync(
            DomainSyncStatus(
              phase: DomainSyncPhase.failed,
              errorMessage: failure.reason.toString(),
            ),
          );
  }
  observeClient(
    ref,
    // 可见目标现在同时涵盖 Native 与 ACP，缺失 owner 可按同一目标重试准入。
    client.visibleMcpThread,
    (_) => ref.invalidateSelf(),
  );
  return CanonicalClockState<ThreadMcpStateSnapshot>(
    sync: DomainSyncStatus(
      phase: failure == null ? DomainSyncPhase.idle : DomainSyncPhase.failed,
      errorMessage: failure?.reason.toString(),
    ),
  );
}
