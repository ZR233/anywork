/// The composition-root surface of the observation SDK.
///
/// An adapter implements [ObservationTransport] and injects the
/// explicit binding list through [composeObservationClient]. This library
/// exists so that no application code has to import a `src/` path, while
/// consumers of `observe`, `subscribe` and `frames` keep using
/// `observations.dart` and never see a binding, a request or a native handle.
library;

export 'src/contracts/stamps.dart' show ResourceStamp;
export 'src/lifecycle/client_close_budget.dart';
export 'src/lifecycle/client_resource.dart'
    show ClientOperation, ClientResource, ClientResourceId;
export 'src/lifecycle/client_scope.dart' show ClientScope;
export 'src/lifecycle/close_report.dart';
export 'src/lifecycle/reconnect_backoff.dart';
export 'src/models/failure_models.dart' show StudioFailure, StudioFailureCode;
export 'src/observation/observation_binding.dart';
export 'src/observation/observation_client.dart' show ObservationClient;
export 'src/observation/observation_composition.dart';
export 'src/observation/observation_frame.dart';
export 'src/observation/observation_stamp_codec.dart'
    show encodeObservationResourceKey, exactObservationRevision;
export 'src/observation/observation_state.dart';
export 'src/observation/observation_transport.dart';
