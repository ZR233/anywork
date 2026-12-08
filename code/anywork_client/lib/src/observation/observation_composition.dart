import '../lifecycle/client_scope.dart';
import '../lifecycle/reconnect_backoff.dart';
import 'observation_binding.dart';
import 'observation_client.dart';
import 'observation_transport.dart';

/// Builds the observation client of one composition root.
///
/// An adapter implements
/// [ObservationTransport] and supplies the explicit binding list
/// here. Consumers of `observe`, `subscribe` and `frames` never see a binding,
/// a request or a native handle.
ObservationClient composeObservationClient({
  required Iterable<ObservationBinding<Object>> bindings,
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
