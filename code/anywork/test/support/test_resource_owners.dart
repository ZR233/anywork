import 'package:anywork_client/observation_composition.dart';

import 'dart:async';

import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';

Future<ThreadObservationHandle> ownTestThreadObservation(
  ClientScope scope,
  ClientResourceId resourceId,
  Future<ThreadObservationHandle> Function(ClientOperation) create,
) async {
  final owner = scope.open<ThreadObservationHandle>(
    'scripted-metadata-owner',
    create,
    identity: resourceId,
  );
  return _ThreadProxy(owner, await owner.ready);
}

final class _ThreadProxy implements ThreadObservationHandle {
  _ThreadProxy(this.owner, this.source);
  final ClientAcquisition<ThreadObservationHandle> owner;
  final ThreadObservationHandle source;
  @override
  ClientResourceId get resourceId => owner.resourceId;
  @override
  Future<ThreadMetadataFrame?> next() => source.next();
  @override
  void requestClose() => owner.requestClose();
  @override
  Future<void> close() => owner.close();
  @override
  Future<void> retryClose() => owner.retryClose();
}

Future<ThreadsObservationHandle> ownTestThreadsObservation(
  ClientScope scope,
  ClientResourceId resourceId,
  Future<ThreadsObservationHandle> Function(ClientOperation) create,
) async {
  final owner = scope.open<ThreadsObservationHandle>(
    'scripted-directory-owner',
    create,
    identity: resourceId,
  );
  return _ThreadsProxy(owner, await owner.ready);
}

final class _ThreadsProxy implements ThreadsObservationHandle {
  _ThreadsProxy(this.owner, this.source);
  final ClientAcquisition<ThreadsObservationHandle> owner;
  final ThreadsObservationHandle source;
  @override
  ClientResourceId get resourceId => owner.resourceId;
  @override
  Future<ThreadDirectoryFrame?> next() => source.next();
  @override
  void requestClose() => owner.requestClose();
  @override
  Future<void> close() => owner.close();
  @override
  Future<void> retryClose() => owner.retryClose();
}

Future<AccountDomainObservation> ownTestAccountObservation(
  ClientScope scope,
  ClientResourceId resourceId,
  Future<AccountDomainObservation> Function(ClientOperation) create,
) async {
  final owner = scope.open<AccountDomainObservation>(
    'scripted-account-owner',
    create,
    identity: resourceId,
  );
  return _AccountProxy(owner, await owner.ready);
}

final class _AccountProxy implements AccountDomainObservation {
  _AccountProxy(this.owner, this.source);
  final ClientAcquisition<AccountDomainObservation> owner;
  final AccountDomainObservation source;
  @override
  ClientResourceId get resourceId => owner.resourceId;
  @override
  Future<AccountDomainFrame?> next() => source.next();
  @override
  void requestClose() => owner.requestClose();
  @override
  Future<void> close() => owner.close();
  @override
  Future<void> retryClose() => owner.retryClose();
}

Future<ObservationSource> ownTestObservation(
  ClientScope scope,
  ClientResourceId resourceId,
  Stream<ObservationRawFrame> frames, {
  void Function()? requestSource,
  Future<void> Function()? closeSource,
  Future<void> Function()? retrySource,
}) async => _StreamObservationSource(
  resourceId,
  frames,
  requestSource,
  closeSource,
  retrySource,
);

final class _StreamObservationSource implements ObservationSource {
  _StreamObservationSource(
    this.resourceId,
    this.source,
    this.requestSource,
    this.closeSource,
    this.retrySource,
  );
  @override
  final ClientResourceId resourceId;
  final Stream<ObservationRawFrame> source;
  final void Function()? requestSource;
  final Future<void> Function()? closeSource;
  final Future<void> Function()? retrySource;
  StreamSubscription<ObservationRawFrame>? _subscription;
  Future<void>? _cancellation;
  Future<void>? _streamClosed;
  bool _closed = false;
  bool _listened = false;
  late final StreamController<ObservationRawFrame> _controller =
      StreamController<ObservationRawFrame>(
        onListen: () {
          _listened = true;
          if (_closed) {
            _streamClosed = _controller.close();
            return;
          }
          _subscription = source.listen(
            _controller.add,
            onError: _controller.addError,
            onDone: _controller.close,
          );
        },
        onCancel: () => _cancellation ??= _subscription?.cancel(),
      );
  late final _reader = StreamIterator(_controller.stream);
  @override
  Future<ObservationRawFrame> next() async => await _reader.moveNext()
      ? _reader.current
      : const ObservationRawFrame.closed();
  @override
  void requestClose() {
    if (_closed) return;
    _closed = true;
    _cancellation ??= _subscription?.cancel();
    if (_listened) _streamClosed = _reader.cancel();
    unawaited(_controller.close());
    requestSource?.call();
  }

  @override
  Future<void> close() async {
    requestClose();
    await Future.wait<void>([
      ?_cancellation,
      ?_streamClosed,
      Future<void>.sync(() async {
        await closeSource?.call();
      }),
    ]);
  }

  @override
  Future<void> retryClose() async {
    requestClose();
    await Future.wait<void>([
      ?_cancellation,
      ?_streamClosed,
      Future<void>.sync(() async {
        await (retrySource ?? closeSource)?.call();
      }),
    ]);
  }
}
