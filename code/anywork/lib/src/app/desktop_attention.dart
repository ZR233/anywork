import 'dart:async';

import 'package:anywork_client/studio_client.dart';

/// App-wide binding. The Client owns the fixed native lease, and no route or
/// window visibility decides what counts as work.
final class DesktopAttentionBinding {
  DesktopAttentionBinding(this._client, this._effects) {
    _settings = _client.settings.source.watch(
      _acceptSettings,
      fireImmediately: true,
    );
    _startup = _client.bootstrapState.watch((state) {
      if (state.phase == StudioBootstrapPhase.ready) _open();
    }, fireImmediately: true);
  }

  final AnyworkClient _client;
  final DesktopAttentionController _effects;
  late final Observation _settings;
  late final Observation _startup;
  DirectoryObservation<ThreadDirectoryFrame>? _activity;
  Observation? _frames;
  Future<void>? _closing;
  bool _settingsConnected = false;

  Future<void> close() => _closing ??= _close();

  void _acceptSettings(SettingsStoreState state) {
    if (state.canonical?.general case final settings?) {
      _effects.updateSettings(settings);
    }
    final reconnected = !_settingsConnected && state.configSync.isReady;
    _settingsConnected = state.configSync.isReady;
    if (reconnected) retryFailedObservation();
  }

  void _open() {
    if (_closing != null || _activity != null) return;
    final activity = _activity = _client.threadDirectory
        .observeDesktopActivity();
    _frames = activity.state.watch((state) {
      if (state.isLoading || state.closed || state.error != null) {
        _effects.disconnect();
        if (state.error case final error?) {
          _effects.onError('observe', error, StackTrace.current);
        }
        return;
      }
      if (state.frame case final frame?) {
        _effects.accept(frame, initial: state.isInitial);
      }
    }, fireImmediately: true);
  }

  /// An event-driven retry of a failed local handle, not an activity poll.
  void retryFailedObservation() {
    final activity = _activity;
    if (_closing != null ||
        activity == null ||
        activity.state.value.error?.retryable != true) {
      return;
    }
    unawaited(_settle(activity.refresh(), 'observe'));
  }

  Future<void> _close() async {
    _startup.cancel();
    _settings.cancel();
    _frames?.cancel();
    await Future.wait<void>([
      _effects.close(),
      if (_activity case final activity?)
        _settle(activity.release(), 'release'),
    ]);
  }

  Future<void> _settle(Future<void> work, String stage) async {
    try {
      await work;
    } on Object catch (error, stack) {
      _effects.onError(stage, error, stack);
    }
  }
}

/// Translates canonical facts into native effects. The two platform operations
/// are independent; calls of each kind are serialized without polling.
final class DesktopAttentionController {
  DesktopAttentionController({
    required this.playAlert,
    required this.setWakelock,
    required this.onError,
  });

  final Future<void> Function() playAlert;
  final Future<void> Function(bool enabled) setWakelock;
  final void Function(String stage, Object error, StackTrace stack) onError;

  GeneralSettingsView _settings = const GeneralSettingsView();
  ResourceStamp? _stamp;
  int _watermark = 0;
  bool _needsBaseline = true;
  bool _hasWork = false;
  bool _closed = false;
  int _pendingSounds = 0;
  bool _playing = false;
  bool _wakeAttempted = false;
  Future<void>? _wakeDrain;

  void accept(ThreadDirectoryFrame frame, {required bool initial}) {
    final activity = frame.desktopActivity;
    if (_closed || activity == null) return;
    final old = _stamp;
    final sameOwner = old != null && old.ownerEpoch == frame.stamp.ownerEpoch;
    final baseline = initial || _needsBaseline || !sameOwner;
    final mark = activity.interactionWatermark;
    if (sameOwner &&
        (old.revision > frame.stamp.revision ||
            mark < _watermark ||
            (!baseline && old.revision == frame.stamp.revision))) {
      return;
    }

    if (baseline) {
      _pendingSounds = 0;
    } else if (_settings.interactionSound) {
      _pendingSounds += mark - _watermark;
    }
    _stamp = frame.stamp;
    _watermark = mark;
    _needsBaseline = false;
    _hasWork = activity.hasWork;
    _scheduleWake();
    if (_pendingSounds > 0 && !_playing) unawaited(_drainSounds());
  }

  void updateSettings(GeneralSettingsView settings) {
    if (_closed) return;
    _settings = settings;
    if (!settings.interactionSound) _pendingSounds = 0;
    _scheduleWake();
  }

  void disconnect() {
    _needsBaseline = true;
    _hasWork = false;
    _pendingSounds = 0;
    _scheduleWake();
  }

  Future<void> close() {
    _closed = true;
    disconnect();
    return _wakeDrain ?? Future<void>.value();
  }

  void _scheduleWake() {
    if (_wakeAttempted != _wantWake && _wakeDrain == null) {
      _wakeDrain = Future<void>.microtask(_drainWake);
    }
  }

  Future<void> _drainSounds() async {
    _playing = true;
    try {
      while (_pendingSounds > 0) {
        _pendingSounds -= 1;
        try {
          await playAlert();
        } on Object catch (error, stack) {
          onError('alert', error, stack);
        }
      }
    } finally {
      _playing = false;
    }
  }

  Future<void> _drainWake() async {
    try {
      while (_wakeAttempted != _wantWake) {
        final enable = _wakeAttempted = _wantWake;
        try {
          await setWakelock(enable);
        } on Object catch (error, stack) {
          onError('wakelock', error, stack);
        }
      }
    } finally {
      _wakeDrain = null;
    }
  }

  bool get _wantWake => !_closed && _hasWork && _settings.keepScreenAwake;
}
