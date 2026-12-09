import '../../../models.dart';
import '../../../anywork_client.dart' show ReadModel;
import 'domain_sync.dart';

class PersistenceStore extends ReadModel<PersistenceStoreState> {
  PersistenceStore() : super(const PersistenceStoreState());

  void applyState(PersistenceStateSnapshot next) {
    if (state.stateLoaded && next.revision <= state.stateRevision) return;
    state = state.copyWith(
      persistence: next,
      stateLoaded: true,
      stateSync: state.stateSync.connected(),
    );
  }

  void applyStateTransport(DomainSyncStatus sync) {
    if (sync == state.stateSync) return;
    state = state.copyWith(stateSync: sync);
  }
}

class PersistenceStoreState {
  const PersistenceStoreState({
    this.persistence,
    this.stateLoaded = false,
    this.stateSync = const DomainSyncStatus(),
  });

  final PersistenceStateSnapshot? persistence;
  final bool stateLoaded;
  final DomainSyncStatus stateSync;

  int get stateRevision => persistence?.revision ?? 0;

  PersistenceStoreState copyWith({
    PersistenceStateSnapshot? persistence,
    bool? stateLoaded,
    DomainSyncStatus? stateSync,
  }) {
    return PersistenceStoreState(
      persistence: persistence ?? this.persistence,
      stateLoaded: stateLoaded ?? this.stateLoaded,
      stateSync: stateSync ?? this.stateSync,
    );
  }

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is PersistenceStoreState &&
          stateLoaded == other.stateLoaded &&
          stateRevision == other.stateRevision &&
          stateSync == other.stateSync &&
          identical(persistence, other.persistence);

  @override
  int get hashCode => Object.hash(
    stateLoaded,
    stateRevision,
    stateSync,
    identityHashCode(persistence),
  );
}
