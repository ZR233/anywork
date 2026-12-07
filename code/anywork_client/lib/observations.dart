/// Typed observation of owner-backed product data.
///
/// This library is the consumer surface: data-type generics, typed frames,
/// state and errors. Building a transport and injecting the generated binding
/// table belongs to `observation_composition.dart`.
library;

export 'src/contracts/stamps.dart' show ResourceStamp;
export 'src/lifecycle/client_close_budget.dart';
export 'src/lifecycle/client_resource.dart' show ClientLease, ClientResourceId;
export 'src/lifecycle/client_scope.dart' show ClientScope;
export 'src/lifecycle/close_report.dart';
export 'src/observation/latest_value.dart'
    show LatestWatch, Observation, ValueObservation;
export 'src/observation/observation_client.dart'
    show ObservationClient, ObservationLease;
export 'src/observation/observation_errors.dart';
export 'src/observation/observation_frame.dart'
    show
        ObservationClosedFrame,
        ObservationCloseOrigin,
        ObservationDeletedFrame,
        ObservationDelivery,
        ObservationEventFrame,
        ObservationFrame,
        ObservationLagOrigin,
        ObservationLaggedFrame,
        ObservationPatchFrame,
        ObservationResyncRequiredFrame,
        ObservationSnapshotFrame;
export 'src/observation/observation_state.dart';
