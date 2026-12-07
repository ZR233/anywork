import '../lifecycle/client_scope.dart';
import '../lifecycle/reconnect_backoff.dart';
import 'observation_binding.dart';
import 'observation_client.dart';
import 'observation_transport.dart';

/// The generated `Type` → binding table of one SDK build.
///
/// The table is produced by the generator and stays immutable; the SDK
/// performs no duplicate detection of its own.
typedef ObservationBindingTable = Map<Type, ObservationBinding<Object>>;

/// Builds the observation client of one composition root.
///
/// This is the only integration boundary: a generated adapter implements
/// [ObservationTransport] and injects the generated [ObservationBindingTable]
/// here. Consumers of `observe`, `subscribe` and `frames` never see a binding,
/// a request or a native handle.
ObservationClient composeObservationClient({
  required ObservationBindingTable bindings,
  required ObservationTransport transport,
  required ClientScope scope,
  String owner = 'observation',
  int frameCapacity = 32,
  ReconnectBackoff backoff = const ReconnectBackoff(),
}) => ObservationClient(
  bindings: bindings,
  transport: transport,
  scope: scope,
  owner: owner,
  frameCapacity: frameCapacity,
  backoff: backoff,
);
