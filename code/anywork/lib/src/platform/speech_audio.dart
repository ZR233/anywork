import 'dart:async';
import 'dart:isolate';
import 'dart:math' as math;
import 'dart:typed_data';

import 'package:flutter/foundation.dart'
    show FlutterError, FlutterErrorDetails, visibleForTesting;
import 'package:flutter_recorder/flutter_recorder.dart';
import 'package:flutter_soloud/flutter_soloud.dart';

/// Owner of the desktop speech devices. Use one instance per app.
class SpeechAudio {
  SpeechAudio() : _recorder = _defaultRecorder, _player = _defaultPlayer;

  @visibleForTesting
  SpeechAudio.withDevices({required Recorder recorder, required SoLoud player})
    : _recorder = (() => recorder),
      _player = (() => player);

  final Recorder Function() _recorder;
  final SoLoud Function() _player;
  _Recording? _recording;
  _Playback? _playback;
  Future<void>? _disposal;

  Future<void> startRecording() async {
    _checkNotDisposed();
    if (_recording != null) throw StateError('Recording is already active.');

    final recording = _Recording(_recorder());
    _recording = recording;
    try {
      await recording.ready;
    } catch (_) {
      if (identical(_recording, recording)) _recording = null;
      rethrow;
    }
  }

  Future<Uint8List> finishRecording() async {
    final recording = _recording;
    if (recording == null) return Uint8List(0);
    try {
      return await recording.finish();
    } finally {
      if (identical(_recording, recording)) _recording = null;
    }
  }

  Future<void> cancelRecording() async {
    final recording = _recording;
    if (recording == null) return;
    try {
      await recording.cancel();
    } finally {
      if (identical(_recording, recording)) _recording = null;
    }
  }

  Future<void> play(
    Stream<Uint8List> chunks, {
    required void Function() onPlaying,
  }) async {
    _checkNotDisposed();
    if (_playback != null) throw StateError('Playback is already active.');

    final playback = _Playback(_player, onPlaying);
    _playback = playback;
    try {
      await playback.start(chunks);
    } finally {
      _playback = null;
    }
  }

  Future<void> stopPlayback() async {
    await _playback?.stop();
  }

  Future<void> dispose() =>
      _disposal ??= Future<void>.microtask(_disposeDevices);

  Future<void> _disposeDevices() async {
    await Future.wait<void>([cancelRecording(), stopPlayback()]);
  }

  void _checkNotDisposed() {
    if (_disposal != null) throw StateError('SpeechAudio is disposed.');
  }

  static Recorder _defaultRecorder() => Recorder.instance;

  static SoLoud _defaultPlayer() => SoLoud.instance;
}

class _Recording {
  _Recording(this._recorder) {
    ready = _open();
  }

  static const _sampleRate = 16000;
  static const _seconds = 120;
  static const _duration = Duration(seconds: _seconds);
  static const _byteLimit = _sampleRate * 2 * _seconds;

  final Recorder _recorder;
  final _bytes = BytesBuilder(copy: false);
  late final Future<void> ready;
  StreamSubscription<AudioDataContainer>? _input;
  Timer? _timer;
  Future<void>? _closing;
  (Object, StackTrace)? _captureError;
  bool _streaming = false;
  bool _stopRequested = false;
  bool _discard = false;

  Future<Uint8List> finish() async {
    final closing = _close();
    await ready;
    await closing;
    if (_discard) return Uint8List(0);
    if (_captureError case (final error, final stack)) {
      Error.throwWithStackTrace(error, stack);
    }
    return _bytes.takeBytes();
  }

  Future<void> cancel() {
    _discard = true;
    _bytes.clear();
    return _close();
  }

  Future<void> _open() async {
    try {
      await _recorder.init(
        format: PCMFormat.s16le,
        sampleRate: _sampleRate,
        channels: RecorderChannels.mono,
      );
      if (_stopRequested) return;
      _input = _recorder.uint8ListStream.listen(
        _accept,
        onError: (Object error, StackTrace stack) {
          _captureError ??= (error, stack);
          unawaited(_stopAutomatically());
        },
      );
      _recorder.startStreamingData();
      _streaming = true;
      _recorder.start();
      _timer = Timer(_duration, () => unawaited(_stopAutomatically()));
    } catch (_) {
      _discard = true;
      await _release();
      rethrow;
    }
  }

  void _accept(AudioDataContainer data) {
    if (_discard) return;
    final bytes = data.rawData;
    // Native PCM events consist of complete frames. Copy only those that fit.
    final take = math.min(bytes.length & ~1, _byteLimit - _bytes.length);
    if (take > 0) {
      _bytes.add(Uint8List.fromList(Uint8List.sublistView(bytes, 0, take)));
    }
    if (_bytes.length == _byteLimit) unawaited(_stopAutomatically());
  }

  Future<void> _stopAutomatically() async {
    try {
      await _close();
    } catch (error, stack) {
      _captureError ??= (error, stack);
    }
  }

  Future<void> _close() {
    _stopRequested = true;
    return _closing ??= _closeAfterInit();
  }

  Future<void> _closeAfterInit() async {
    try {
      await ready;
    } catch (_) {
      // _open already released the device; its error belongs to the caller
      // that started the recording, not to cancellation.
      return;
    }
    await _release();
  }

  Future<void> _release() async {
    _timer?.cancel();
    final streaming = _streaming;
    _streaming = false;
    try {
      try {
        if (streaming && !_discard) _recorder.stopStreamingData();
      } finally {
        if (_recorder.isInitialized) _recorder.deinit();
      }
      if (streaming && !_discard) await _drainCaptureCallbacks();
    } finally {
      await _input?.cancel();
      _input = null;
    }
  }

  Future<void> _drainCaptureCallbacks() {
    // Recorder 2.2.0 queues its final (partial) PCM event via NativeCallable
    // before stopStreamingData returns. Use the same isolate-message barrier
    // as the plugin's native callback retirement, not a timed sleep.
    final drained = Completer<void>();
    final port = RawReceivePort();
    port.handler = (_) {
      port.close();
      drained.complete();
    };
    port.sendPort.send(null);
    return drained.future;
  }
}

class _Playback {
  _Playback(this._openPlayer, this._onPlaying);

  static const _sampleRate = 24000;
  static const _prerollBytes = _sampleRate * 2 ~/ 10; // 100 ms of s16le.
  static const _bufferSeconds = 2;
  static const _maxFloatBytes = _sampleRate * 4 * _bufferSeconds;
  static const _mixRate = 44100;
  static const _mixFrames = 2048;
  static const _mixPeriod = Duration(
    microseconds: (_mixFrames * 1000000 + _mixRate - 1) ~/ _mixRate,
  );

  final SoLoud Function() _openPlayer;
  final void Function() _onPlaying;
  final _ended = Completer<void>();
  late final Future<void> _finished;
  StreamSubscription<Uint8List>? _input;
  StreamSubscription<StreamSoundEvent>? _voiceEvents;
  Future<void>? _writeInFlight;
  SoLoud? _player;
  AudioSource? _source;
  SoundHandle? _voice;
  (Object, StackTrace)? _failure;
  int? _pendingByte;
  Timer? _outputDrain;
  bool _inputEnded = false;

  Future<void> start(Stream<Uint8List> chunks) =>
      _finished = Future<void>.microtask(() => _run(chunks));

  Future<void> stop() {
    _end();
    return _finished;
  }

  Future<void> _run(Stream<Uint8List> chunks) async {
    try {
      if (!_ended.isCompleted) {
        _input = chunks.listen(_queue, onError: _fail, onDone: _finishInput);
        await _ended.future;
      }
    } catch (error, stack) {
      _fail(error, stack);
    }
    try {
      await _release();
    } catch (error, stack) {
      _failure ??= (error, stack);
    }
    if (_failure case (final error, final stack)) {
      Error.throwWithStackTrace(error, stack);
    }
  }

  void _queue(Uint8List chunk) {
    if (_ended.isCompleted || chunk.isEmpty) return;
    _input!.pause();
    _writeInFlight = _writeChunk(chunk);
  }

  Future<void> _writeChunk(Uint8List chunk) async {
    try {
      var offset = 0;
      if (_pendingByte case final byte?) {
        _pendingByte = null;
        await _write(Uint8List.fromList([byte, chunk.first]));
        offset = 1;
      }
      final end = offset + ((chunk.length - offset) & ~1);
      while (offset < end && !_ended.isCompleted) {
        final next = math.min(end, offset + _prerollBytes);
        await _write(Uint8List.sublistView(chunk, offset, next));
        offset = next;
      }
      if (end < chunk.length) _pendingByte = chunk.last;
    } catch (error, stack) {
      if (!_ended.isCompleted) _fail(error, stack);
    } finally {
      if (!_ended.isCompleted) _input!.resume();
    }
  }

  Future<void> _write(Uint8List samples) async {
    final source = _source ?? await _createSource();
    if (source == null || _ended.isCompleted) return;
    final player = _player!;
    // SoLoud retains decoded f32 samples, not the incoming s16 bytes.
    // Pause upstream rather than filling the released buffer or dropping PCM.
    while (player.getBufferSize(source) + samples.length * 2 > _maxFloatBytes) {
      await Future<void>.delayed(const Duration(milliseconds: 20));
      if (_ended.isCompleted) return;
    }
    player.addAudioDataStream(source, samples);
    if (_voice == null && player.getBufferSize(source) >= _prerollBytes * 2) {
      _startVoice();
    }
  }

  Future<AudioSource?> _createSource() async {
    final player = _player = _openPlayer();
    await player.init(sampleRate: _mixRate, bufferSize: _mixFrames);
    if (_ended.isCompleted) return null;
    return _source = player.setBufferStream(
      // Leave headroom above the real high-water mark.
      maxBufferSizeDuration: const Duration(seconds: _bufferSeconds * 2),
      bufferingType: BufferingType.released,
      bufferingTimeNeeds: 0.1,
      sampleRate: _sampleRate,
      channels: Channels.mono,
      format: BufferType.s16le,
    );
  }

  void _startVoice() {
    final source = _source!;
    _voiceEvents = source.soundEvents.listen(_onVoiceEvent);
    _voice = _player!.play(source);
    _onPlaying();
  }

  void _finishInput() {
    if (_ended.isCompleted) return;
    _inputEnded = true;
    final source = _source;
    if (source == null) {
      _end(); // No complete s16 sample received.
      return;
    }
    try {
      // EOF drops only an incomplete last sample, not the shorter PCM tail.
      // Setting EOF also wakes a voice waiting for its rebuffer threshold.
      _player!.setDataIsEnded(source);
      if (_voice == null) _startVoice();
    } catch (error, stack) {
      _fail(error, stack);
    }
  }

  void _onVoiceEvent(StreamSoundEvent event) {
    if (_ended.isCompleted ||
        event.event != SoundEventType.handleIsNoMoreValid ||
        event.handle != _voice) {
      return;
    }
    if (!_inputEnded) {
      _fail(StateError('Speech output stopped early.'), StackTrace.current);
      return;
    }
    try {
      // Voice end comes from the mixer, before its last output reaches the
      // device. Use SoLoud's route estimates before shutting the device down.
      final player = _player!;
      final latency =
          player.getOutputLatency() + player.getHardwareOutputLatency();
      // Some backends return zero when the real latency is unknown. Give the
      // last mix quantum time to leave the device callback even then.
      _outputDrain = Timer(latency < _mixPeriod ? _mixPeriod : latency, _end);
    } catch (error, stack) {
      _fail(error, stack);
    }
  }

  void _fail(Object error, StackTrace stack) {
    if (_ended.isCompleted) return;
    _failure = (error, stack);
    _end();
  }

  void _end() {
    if (!_ended.isCompleted) _ended.complete();
  }

  Future<void> _release() async {
    _outputDrain?.cancel();
    _cancelInput();
    // A pending init must finish before tearing down the engine. It checks
    // _ended before creating or playing a source, so stop cannot be undone.
    await _writeInFlight;
    final player = _player;
    if (player == null) return;
    try {
      await _voiceEvents?.cancel();
      final source = _source;
      if (source != null) await player.disposeSource(source);
    } finally {
      if (player.isInitialized) await player.deinitAsync();
    }
  }

  void _cancelInput() {
    final input = _input;
    if (input == null) return;
    _input = null;
    // Stop must not wait for a remote producer's asynchronous cleanup.
    unawaited(
      Future<void>.sync(input.cancel)
          .catchError((Object error, StackTrace stack) {
            FlutterError.reportError(
              FlutterErrorDetails(exception: error, stack: stack),
            );
          }),
    );
  }
}
