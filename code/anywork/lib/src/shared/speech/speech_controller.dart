import 'dart:async';

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/speech.dart';

enum SpeechPhase { preparing, recording, transcribing, loading, playing }

typedef SpeechActivity = ({
  Object scope,
  Object owner,
  bool input,
  SpeechPhase phase,
  int seconds,
});

final speechControllerProvider =
    NotifierProvider<SpeechController, SpeechActivity?>(SpeechController.new);

/// Owns one operation for the app. Cancellation first retires its identity,
/// then drains its port cleanup before a replacement can touch the port.
class SpeechController extends Notifier<SpeechActivity?> {
  static const recordingLimit = Duration(seconds: 120);

  _SpeechOperation? _current;
  Future<SpeechFailure?>? _releasing;
  Future<void> Function()? _failedRelease;
  bool _disposed = false;

  @override
  SpeechActivity? build() {
    ref.onDispose(() {
      _disposed = true;
      if (_current case final operation?) _retire(operation);
    });
    return null;
  }

  bool blocksInput(Object scope, Object owner) {
    final operation = _current;
    return operation != null &&
        operation.input &&
        operation.scope == scope &&
        operation.owner == owner;
  }

  Future<void> startInput({
    required Object scope,
    required Object owner,
    required String accountId,
    required void Function(String) onText,
    required void Function(SpeechFailure) onFailure,
    bool Function()? isEligible,
  }) async {
    if (_current?.input == true) return;
    final operation = _SpeechOperation(
      scope: scope,
      owner: owner,
      accountId: accountId,
      input: true,
      phase: SpeechPhase.preparing,
      onText: onText,
      onFailure: onFailure,
      isEligible: isEligible,
    );
    var fallback = SpeechFailure.unavailable;
    try {
      if (!await _replace(operation) || !_isEligible(operation)) return;
      final port = ref.read(speechPortProvider);
      fallback = SpeechFailure.microphone;
      // The port owns the recorder as soon as it starts opening and can
      // cancel a pending open. Do not wait for permission before cancelling.
      operation.release = port.cancelRecording;
      await port.startRecording();
      if (!_isEligible(operation)) return;
      operation.phase = SpeechPhase.recording;
      operation.clock = Timer.periodic(const Duration(seconds: 1), (timer) {
        if (!_isCurrent(operation)) return;
        if (timer.tick >= recordingLimit.inSeconds) {
          unawaited(finishInput(scope, owner));
        } else {
          operation.seconds = timer.tick;
          _publish(operation);
        }
      });
      _publish(operation);
    } catch (error) {
      _fail(operation, error, fallback);
    }
  }

  Future<void> finishInput(Object scope, Object owner) async {
    final operation = _current;
    if (operation == null ||
        !blocksInput(scope, owner) ||
        operation.phase != SpeechPhase.recording ||
        !_isEligible(operation)) {
      return;
    }
    operation.clock?.cancel();
    operation.phase = SpeechPhase.transcribing;
    _publish(operation);
    var fallback = SpeechFailure.unavailable;
    try {
      final port = ref.read(speechPortProvider);
      fallback = SpeechFailure.microphone;
      final pcm = await port.finishRecording();
      if (!_isEligible(operation)) return;
      operation.release = null;
      if (pcm.isEmpty) {
        _complete(operation);
        operation.onFailure(SpeechFailure.empty);
        return;
      }
      fallback = SpeechFailure.network;
      operation.release = port.stopSpeech;
      final text = (await port.transcribe(
        accountId: operation.accountId,
        pcm: pcm,
      )).trim();
      if (!_isEligible(operation)) return;
      _complete(operation);
      if (text.isEmpty) {
        operation.onFailure(SpeechFailure.empty);
      } else {
        operation.onText?.call(text);
      }
    } catch (error) {
      _fail(operation, error, fallback);
    }
  }

  Future<void> toggleReadAloud({
    required Object scope,
    required Object owner,
    required String accountId,
    required String text,
    required void Function(SpeechFailure) onFailure,
    bool Function()? isEligible,
  }) async {
    final current = _current;
    if (current?.input == true || text.trim().isEmpty) return;
    if (current != null && current.scope == scope && current.owner == owner) {
      await _cancel(current, reportFailure: true);
      return;
    }
    final operation = _SpeechOperation(
      scope: scope,
      owner: owner,
      accountId: accountId,
      input: false,
      phase: SpeechPhase.loading,
      onFailure: onFailure,
      isEligible: isEligible,
    );
    var fallback = SpeechFailure.unavailable;
    try {
      if (!await _replace(operation) || !_isEligible(operation)) return;
      final port = ref.read(speechPortProvider);
      fallback = SpeechFailure.playback;
      operation.release = port.stopSpeech;
      await port.readAloud(
        accountId: accountId,
        text: text,
        onPlaying: () {
          if (!_isEligible(operation)) return;
          operation.phase = SpeechPhase.playing;
          _publish(operation);
        },
      );
      if (_isEligible(operation)) _complete(operation);
    } catch (error) {
      _fail(operation, error, fallback);
    }
  }

  void cancelInput(Object scope, Object owner, {bool reportFailure = false}) {
    if (blocksInput(scope, owner)) {
      unawaited(_cancel(_current!, reportFailure: reportFailure));
    }
  }

  void retireScope(Object scope) {
    if (_current case final operation? when operation.scope == scope) {
      unawaited(_cancel(operation));
    }
  }

  void reconcileAccounts(Object scope, {String? input, String? output}) {
    if (_current case final operation? when operation.scope == scope) {
      if (operation.accountId != (operation.input ? input : output)) {
        unawaited(_cancel(operation));
      }
    }
  }

  Future<bool> _replace(_SpeechOperation operation) async {
    if (_disposed) return false;
    if (_current case final previous?) _retire(previous);
    _current = operation;
    _publish(operation);
    final failedRelease = _failedRelease;
    final pending =
        _releasing ?? (failedRelease == null ? null : _release(failedRelease));
    final failure = pending == null ? null : await pending;
    if (!_isCurrent(operation)) return false;
    if (failure != null) {
      _complete(operation);
      operation.onFailure(failure);
      return false;
    }
    return true;
  }

  bool _isEligible(_SpeechOperation operation) {
    if (!_isCurrent(operation)) return false;
    if (operation.isEligible?.call() != false) return true;
    _retire(operation);
    return false;
  }

  void _publish(_SpeechOperation operation) {
    state = (
      scope: operation.scope,
      owner: operation.owner,
      input: operation.input,
      phase: operation.phase,
      seconds: operation.seconds,
    );
  }

  void _fail(_SpeechOperation operation, Object error, SpeechFailure fallback) {
    if (!_isEligible(operation)) return;
    _retire(operation);
    operation.onFailure(_failure(error, fallback));
  }

  void _complete(_SpeechOperation operation) {
    _current = null;
    operation.clock?.cancel();
    state = null;
  }

  Future<void> _cancel(
    _SpeechOperation operation, {
    bool reportFailure = false,
  }) async {
    _retire(operation);
    final pending = _releasing;
    final failure = pending == null ? null : await pending;
    if (failure != null && reportFailure && !_disposed && _current == null) {
      operation.onFailure(failure);
    }
  }

  void _retire(_SpeechOperation operation) {
    _current = null;
    operation.clock?.cancel();
    if (operation.release case final release?) {
      _release(release);
    }
    // Scope/owner teardown can happen during widget build or unmount.
    // Invalidate immediately, but never notify Riverpod from those phases.
    scheduleMicrotask(() {
      if (!_disposed && _current == null) state = null;
    });
  }

  Future<SpeechFailure?> _release(Future<void> Function() release) {
    late final Future<SpeechFailure?> completion;
    completion = Future<SpeechFailure?>.microtask(() async {
      try {
        await release();
        _failedRelease = null;
        return null;
      } catch (error) {
        // A failed stop must not let a replacement start over live audio.
        // Retrying is tied to the next user action, never a background loop.
        _failedRelease = release;
        return _failure(error, SpeechFailure.unavailable);
      } finally {
        if (identical(_releasing, completion)) _releasing = null;
      }
    });
    return _releasing = completion;
  }

  bool _isCurrent(_SpeechOperation operation) =>
      !_disposed && identical(_current, operation);

  SpeechFailure _failure(Object error, SpeechFailure fallback) =>
      error is SpeechException ? error.failure : fallback;
}

class _SpeechOperation {
  _SpeechOperation({
    required this.scope,
    required this.owner,
    required this.accountId,
    required this.input,
    required this.phase,
    required this.onFailure,
    this.onText,
    this.isEligible,
  });

  final Object scope;
  final Object owner;
  final String accountId;
  final bool input;
  final void Function(SpeechFailure) onFailure;
  final void Function(String)? onText;
  final bool Function()? isEligible;
  SpeechPhase phase;
  int seconds = 0;
  Timer? clock;
  Future<void> Function()? release;
}
