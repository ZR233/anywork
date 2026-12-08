import '../../../models.dart';
import '../../../anywork_client.dart' show ReadModel;
import 'domain_sync.dart';
import 'canonical_clock.dart';

class SessionCostsStore
    extends ReadModel<CanonicalClockState<SessionCostsStateView>> {
  SessionCostsStore(this.sessionId)
    : super(CanonicalClockState<SessionCostsStateView>());
  final String sessionId;
  bool _retired = false;

  bool get isRetired => _retired;

  void apply(SessionCostsStateView next, {required int revision}) {
    if (_retired || next.sessionId != sessionId) return;
    state = state.applyRevision(next, revision);
  }

  void retire() {
    _retired = true;
    resetForOwner();
    source.close();
  }

  void resetForOwner() {
    state = const CanonicalClockState<SessionCostsStateView>();
  }

  void applyTransport(DomainSyncStatus sync) {
    state = state.withSync(sync);
  }
}
