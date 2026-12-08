part of 'studio_demo_api.dart';

// Public ports delegate lifecycle work to the actual owned scope entry. Never
// register these proxies as the resource in the entry they delegate to.
abstract base class _DemoPortProxy<R extends ClientResource>
    implements ClientResource {
  _DemoPortProxy(this.entry);

  final ClientAcquisition<R> entry;

  @override
  ClientResourceId get resourceId => entry.resourceId;

  @override
  void requestClose() => entry.requestClose();

  @override
  Future<void> close() => entry.close();

  @override
  Future<void> retryClose() => entry.retryClose();

  /// A closed entry ends the observation with `null` instead of an error.
  Future<T?> nextFrame<T>(Future<T?> Function(R resource) next) async {
    try {
      return await next(await entry.ready);
    } on ClientResourceClosed {
      return null;
    }
  }
}

final class _DemoAccountPort extends _DemoPortProxy<DemoAccountObservation>
    implements AccountDomainObservation {
  _DemoAccountPort(super.entry);

  @override
  Future<AccountDomainFrame?> next() =>
      nextFrame((resource) => resource.next());
}

final class _DemoThreadsPort extends _DemoPortProxy<_DemoThreadsObservation>
    implements ThreadsObservationHandle {
  _DemoThreadsPort(super.entry);

  @override
  Future<ThreadDirectoryFrame?> next() =>
      nextFrame((resource) => resource.next());
}

final class _DemoThreadPort extends _DemoPortProxy<_DemoThreadObservation>
    implements ThreadObservationHandle {
  _DemoThreadPort(super.entry);

  @override
  Future<ThreadMetadataFrame?> next() =>
      nextFrame((resource) => resource.next());
}
