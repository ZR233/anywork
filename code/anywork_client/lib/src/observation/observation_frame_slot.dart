import 'dart:async';
import 'dart:collection';

import 'observation_frame.dart';

/// One observer's own bounded delivery buffer.
///
/// A paused or not yet attached observer never blocks another observer, and it
/// never relies on the unbounded buffering of a paused Dart stream
/// subscription. A latest delivery keeps only the newest pending frame; a
/// bounded event delivery drops on overflow and reports an explicit
/// [ObservationLaggedFrame] with its own origin.
final class ObservationFrameSlot<T extends Object> {
  ObservationFrameSlot({
    required int capacity,
    required bool coalesce,
    required bool patchDependent,
  }) : _capacity = capacity,
       _coalesce = coalesce,
       _patchDependent = patchDependent {
    if (capacity <= 0) {
      throw ArgumentError.value(capacity, 'capacity', 'must be positive');
    }
  }

  final int _capacity;
  final bool _coalesce;
  final bool _patchDependent;
  final Queue<ObservationFrame<T>> _pending = Queue<ObservationFrame<T>>();

  void Function(ObservationFrame<T>)? _onFrame;
  void Function(Object, StackTrace)? _onError;
  bool _paused = false;
  bool _cancelled = false;
  bool _resyncRequired = false;
  int _missed = 0;
  Object? _pendingError;
  StackTrace? _pendingErrorStack;

  bool get isCancelled => _cancelled;
  bool get isPaused => _paused;
  int get pendingCount => _pending.length;
  int get missedCount => _missed;

  bool get _holding => _paused || _onFrame == null;

  /// Attaches the consumer sink and delivers everything held so far.
  void attach({
    required void Function(ObservationFrame<T>) onFrame,
    required void Function(Object, StackTrace) onError,
  }) {
    if (_cancelled) return;
    _onFrame = onFrame;
    _onError = onError;
    _drain();
  }

  /// Admits one frame; admission is synchronous and bounded.
  void offer(ObservationFrame<T> frame) {
    if (_cancelled) return;
    if (frame is ObservationSnapshotFrame<T>) {
      _resyncRequired = false;
    } else if (_resyncRequired && frame is ObservationPatchFrame<T>) {
      // A baseline-dependent delta is not applied across a reported gap.
      return;
    }
    if (!_holding) {
      _deliver(frame);
      return;
    }
    if (_coalesce) {
      _pending
        ..clear()
        ..add(frame);
      return;
    }
    if (_pending.length >= _capacity) {
      _missed++;
      if (_patchDependent) _resyncRequired = true;
      return;
    }
    _pending.add(frame);
  }

  /// Admits one failure; at most one failure is retained while holding.
  void offerError(Object error, StackTrace stack) {
    if (_cancelled) return;
    if (_holding) {
      _pendingError = error;
      _pendingErrorStack = stack;
      return;
    }
    _deliverError(error, stack);
  }

  void pause() {
    if (!_cancelled) _paused = true;
  }

  void resume() {
    if (_cancelled || !_paused) return;
    _paused = false;
    _drain();
  }

  void cancel() {
    if (_cancelled) return;
    _cancelled = true;
    _pending.clear();
    _pendingError = null;
    _pendingErrorStack = null;
    _missed = 0;
    _onFrame = null;
    _onError = null;
  }

  void _drain() {
    if (_holding) return;
    // The frames this slot admitted before a gap come first, so a gap is
    // always reported after them and never before them.
    while (_pending.isNotEmpty && !_cancelled && !_holding) {
      _deliver(_pending.removeFirst());
    }
    if (_cancelled || _holding) return;
    if (_missed > 0) {
      final missed = _missed;
      _missed = 0;
      _deliver(
        ObservationLaggedFrame<T>(
          missed: missed,
          origin: ObservationLagOrigin.observer,
        ),
      );
    }
    // A failure retained while holding follows the frames and the gap.
    final error = _pendingError;
    final stack = _pendingErrorStack;
    if (error != null && stack != null) {
      _pendingError = null;
      _pendingErrorStack = null;
      _deliverError(error, stack);
    }
  }

  void _deliver(ObservationFrame<T> frame) {
    final onFrame = _onFrame;
    if (_cancelled || onFrame == null) return;
    try {
      onFrame(frame);
    } catch (error, stack) {
      Zone.current.handleUncaughtError(error, stack);
    }
  }

  void _deliverError(Object error, StackTrace stack) {
    final onError = _onError;
    if (_cancelled || onError == null) return;
    try {
      onError(error, stack);
    } catch (nested, nestedStack) {
      Zone.current.handleUncaughtError(nested, nestedStack);
    }
  }
}
