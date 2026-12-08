import 'dart:collection';

import 'observation_frame.dart';

/// One subscription's bounded data queue and a non-droppable terminal.
final class ObservationFrameSlot<T extends Object> {
  ObservationFrameSlot({required this.capacity, required this.delivery});

  final int capacity;
  final ObservationDelivery delivery;
  final _pending = Queue<Object>();

  void Function(ObservationFrame<T>)? _onFrame;
  late void Function(Object, StackTrace) _onError;
  late void Function() _onDone;
  bool _paused = false;
  bool _cancelled = false;
  bool _draining = false;
  bool _stale = false;
  bool _resync = false;
  int _missed = 0;
  int _nativeMissed = 0;
  Object? _terminal;

  bool get _patch => delivery == ObservationDelivery.patch;
  bool get _live => !_cancelled && _terminal == null;

  void attach({
    required void Function(ObservationFrame<T>) onFrame,
    required void Function(Object, StackTrace) onError,
    required void Function() onDone,
  }) {
    if (_cancelled) return;
    _onFrame = onFrame;
    _onError = onError;
    _onDone = onDone;
    _drain();
  }

  void offer(
    ObservationFrame<T> frame, {
    ObservationSnapshotFrame<T>? Function()? recover,
  }) {
    if (!_live) return;
    if (frame is ObservationSnapshotFrame<T>) {
      // A complete baseline supersedes any obsolete prefix. Stale is
      // cleared only in this same admission, never for a dropped frame.
      if (_stale || _pending.length == capacity) _pending.clear();
      _stale = false;
    } else if (_stale && frame is ObservationPatchFrame<T>) {
      return;
    }
    _offerData(frame, recover: recover);
  }

  void offerError(Object error, StackTrace stack) => _offerData((error, stack));

  void _offerData(
    Object data, {
    ObservationSnapshotFrame<T>? Function()? recover,
  }) {
    if (!_live) return;
    if (delivery == ObservationDelivery.latest) _pending.clear();
    if (_pending.length == capacity || (!_patch && _missed > 0)) {
      _missed++;
      if (_patch) {
        _stale = true;
        if (recover?.call() case final snapshot?) {
          _missed += _pending.length;
          offer(snapshot);
        } else {
          _resync = true;
        }
      }
    } else {
      _pending.add(data);
    }
    _drain();
  }

  /// Invalidates queued deltas of a sealed source, not other subscriptions.
  void requireBaseline({int nativeMissed = 0}) {
    if (!_live) return;
    _pending.clear();
    _nativeMissed += nativeMissed;
    _stale = true;
    _resync = true;
    _drain();
  }

  void end(ObservationFrame<T> terminal) => _end(terminal);
  void fail(Object error, StackTrace stack) => _end((error, stack));

  void _end(Object terminal) {
    if (!_live) return;
    _terminal = terminal;
    _drain();
  }

  void pause() => _paused = true;

  void resume() {
    _paused = false;
    _drain();
  }

  void cancel() {
    _cancelled = true;
    _pending.clear();
    _terminal = null;
    _onFrame = null;
  }

  void _drain() {
    if (_draining || _onFrame == null) return;
    _draining = true;
    try {
      while (!_paused && !_cancelled) {
        // For patch recovery, gap notifications precede the new baseline.
        // Without a replacement baseline, retained prefix frames come first.
        final recovering =
            _patch &&
            _pending.firstOrNull is ObservationSnapshotFrame<T> &&
            !_stale;
        if (!recovering && _pending.isNotEmpty) {
          _deliver(_pending.removeFirst());
        } else if (_missed > 0) {
          final missed = _missed;
          _missed = 0;
          _deliver(
            ObservationLaggedFrame<T>(
              missed: missed,
              origin: ObservationLagOrigin.observer,
            ),
          );
        } else if (_nativeMissed > 0) {
          final missed = _nativeMissed;
          _nativeMissed = 0;
          _deliver(
            ObservationLaggedFrame<T>(
              missed: missed,
              origin: ObservationLagOrigin.native,
            ),
          );
        } else if (_resync) {
          _resync = false;
          _deliver(ObservationResyncRequiredFrame<T>());
        } else if (_pending.isNotEmpty) {
          _deliver(_pending.removeFirst());
        } else if (_terminal case final terminal?) {
          _deliver(terminal);
          if (!_cancelled) {
            cancel();
            _onDone();
          }
          return;
        } else {
          return;
        }
      }
    } finally {
      _draining = false;
    }
  }

  void _deliver(Object item) {
    switch (item) {
      case final ObservationFrame<T> frame:
        _onFrame!(frame);
      case (final Object error, final StackTrace stack):
        _onError(error, stack);
    }
  }
}
