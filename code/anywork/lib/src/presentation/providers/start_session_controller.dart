import 'dart:async';

import 'package:anywork_client/models.dart' show StartSessionDraft;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import 'client_provider.dart';
import 'observe_client.dart';
import 'selection_store.dart';

export 'package:anywork_client/models.dart'
    show
        StartSessionDraft,
        StartSessionProjectDraft,
        StartSessionModelIntent,
        NewThreadPreparation,
        NewThreadPreparationPhase,
        ThreadPreparationProgress,
        ThreadPreparationStage,
        overlayStartSessionRoute;

part 'start_session_controller.g.dart';

/// This observer borrows the Client's logical draft across routes.
@riverpod
StartSessionDraft startSessionController(Ref ref) {
  final owner = ref.read(anyworkClientProvider).drafts.startDraft;
  final selection = ref.watch(selectionStoreProvider);
  if (selection.selectedProjectId case final workspace?
      when selection.selectedThreadId == null) {
    scheduleMicrotask(() {
      if (ref.mounted) unawaited(owner.open(workspace));
    });
  }
  return observeClient(ref, owner.source, (_) => ref.invalidateSelf());
}
