import 'dart:async';
import 'dart:typed_data';

import 'package:anywork/src/platform/speech_audio.dart';
import 'package:flutter_recorder/flutter_recorder.dart';
import 'package:flutter_soloud/flutter_soloud.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'records mono 16 kHz PCM in memory and retains the final event',
    () async {
      final h = _Harness();
      await h.audio.startRecording();
      h.recorder.emit([1, 2]);
      h.recorder.tail = [3, 4];

      expect(await h.audio.finishRecording(), [1, 2, 3, 4]);
      expect(h.recorder.releases, 1);
      await h.audio.cancelRecording();
      expect(h.recorder.releases, 1);
    },
  );

  test('caps an oversized capture at exactly 120 seconds', () async {
    final h = _Harness();
    await h.audio.startRecording();
    const limit = 16000 * 2 * 120;
    final chunk = Uint8List(limit + 2)
      ..setRange(limit - 2, limit + 2, [1, 2, 3, 4]);
    h.recorder.emit(chunk);
    await h.recorder.released.future;

    final bytes = await h.audio.finishRecording();
    expect(bytes.length, limit);
    expect(bytes.sublist(limit - 2), [1, 2]);
    expect(h.recorder.releases, 1);
  });

  test(
    'cancelling during capture init cannot activate the microphone',
    () async {
      final h = _Harness();
      final init = h.recorder.holdInit = Completer<void>();
      final starting = h.audio.startRecording();
      final cancelling = h.audio.cancelRecording();
      init.complete();

      await Future.wait([starting, cancelling]);
      expect(h.recorder.starts, 0);
      expect(h.recorder.releases, 1);
      expect(await h.audio.finishRecording(), isEmpty);
    },
  );

  test('releases a capture device when starting it is denied', () async {
    final h = _Harness();
    final denied = h.recorder.startError = StateError('capture denied');

    await expectLater(h.audio.startRecording(), throwsA(same(denied)));
    expect(h.recorder.releases, 1);
    expect(await h.audio.finishRecording(), isEmpty);
  });

  test(
    'short playback joins split samples and waits for native voice end',
    () async {
      final h = _Harness();
      final starting = Completer<void>();
      var completed = false;
      final playing = h.audio
          .play(
            Stream.fromIterable([
              Uint8List.fromList([1]),
              Uint8List(0),
              Uint8List.fromList([2, 3, 4, 5]),
            ]),
            onPlaying: starting.complete,
          )
          .then((_) => completed = true);

      await starting.future;
      expect(h.player.bytes, [1, 2, 3, 4]);
      expect(h.player.eof, isTrue);
      expect(completed, isFalse);
      h.player.endVoice();
      await playing;
      expect(h.player.releases, 1);
    },
  );

  test(
    'playback starts before upstream EOF and stop detaches immediately',
    () async {
      final h = _Harness();
      final starting = Completer<void>();
      final input = StreamController<Uint8List>();
      addTearDown(input.close);
      final playing = h.audio.play(input.stream, onPlaying: starting.complete);
      input.add(Uint8List(4800));

      await starting.future;
      expect(h.player.eof, isFalse);
      await h.audio.stopPlayback();
      await playing;
      input.add(Uint8List(4800));
      expect(input.hasListener, isFalse);
      expect(h.player.plays, 1);
      expect(h.player.releases, 1);
    },
  );

  test(
    'stop unblocks a silent stream without waiting for producer cleanup',
    () async {
      final h = _Harness();
      final listening = Completer<void>();
      final detach = Completer<void>();
      final input = StreamController<Uint8List>(
        onListen: listening.complete,
        onCancel: () => detach.future,
      );
      final playing = h.audio.play(
        input.stream,
        onPlaying: () => fail('played'),
      );
      try {
        await listening.future;
        await h.audio.stopPlayback().timeout(const Duration(seconds: 1));
        await playing;
        expect(h.player.plays, 0);
      } finally {
        detach.complete();
        await input.close();
      }
    },
  );

  test('stop during output init releases the device without playing', () async {
    final h = _Harness();
    final init = h.player.holdInit = Completer<void>();
    final playing = h.audio.play(
      Stream.value(Uint8List(4800)),
      onPlaying: () => fail('played'),
    );
    await h.player.initializing.future;
    final stopping = h.audio.stopPlayback();
    init.complete();
    await Future.wait([playing, stopping]);
    expect(h.player.plays, 0);
    expect(h.player.releases, 1);
  });

  test(
    'one large input is bounded even when the output cannot drain',
    () async {
      final h = _Harness();
      final reachedHighWater = h.player.reachedHighWater = Completer<void>();
      final playing = h.audio.play(
        Stream.value(Uint8List(24000 * 2 * 10)),
        onPlaying: () {},
      );
      await reachedHighWater.future;
      await h.audio.stopPlayback();
      await playing;

      expect(h.player.bytes.length, 24000 * 2 * 2);
      expect(h.player.releases, 1);
    },
  );

  test(
    'play reports the original upstream error and tears down audio',
    () async {
      final h = _Harness();
      final starting = Completer<void>();
      final input = StreamController<Uint8List>();
      addTearDown(input.close);
      final error = StateError('upstream');
      final playing = h.audio.play(input.stream, onPlaying: starting.complete);
      final failed = expectLater(playing, throwsA(same(error)));
      input.add(Uint8List(4800));
      await starting.future;
      input.addError(error);
      await failed;

      expect(h.player.releases, 1);
    },
  );
}

class _Harness {
  _Harness() {
    addTearDown(recorder.events.close);
    addTearDown(player.source.events.close);
    addTearDown(audio.dispose);
  }

  final recorder = _Recorder();
  final player = _Player();
  late final audio = SpeechAudio.withDevices(
    recorder: recorder,
    player: player,
  );
}

class _Recorder extends Fake implements Recorder {
  final events = StreamController<AudioDataContainer>.broadcast();
  final released = Completer<void>();
  Completer<void>? holdInit;
  Object? startError;
  List<int> tail = [];
  int starts = 0;
  int releases = 0;

  @override
  bool isInitialized = false;

  @override
  Future<void> init({
    int deviceID = -1,
    PCMFormat format = PCMFormat.s16le,
    int sampleRate = 22050,
    RecorderChannels channels = RecorderChannels.mono,
    AndroidInputPreset? androidInputPreset,
    IosInputPreset? iosInputPreset,
    WebInputPreset? webInputPreset,
  }) async {
    expect(format, PCMFormat.s16le);
    expect(sampleRate, 16000);
    expect(channels, RecorderChannels.mono);
    await holdInit?.future;
    isInitialized = true;
  }

  @override
  Stream<AudioDataContainer> get uint8ListStream => events.stream;

  @override
  void startStreamingData({StreamingFormat format = StreamingFormat.pcm}) {
    expect(format, StreamingFormat.pcm);
  }

  @override
  void start() {
    if (startError case final error?) throw error;
    starts++;
  }

  @override
  void stopStreamingData() {
    if (tail.isNotEmpty) scheduleMicrotask(() => emit(tail));
  }

  @override
  void deinit() {
    isInitialized = false;
    releases++;
    if (!released.isCompleted) released.complete();
  }

  void emit(List<int> bytes) {
    events.add(AudioDataContainer(Uint8List.fromList(bytes)));
  }
}

class _Player extends Fake implements SoLoud {
  final source = _Source();
  final initializing = Completer<void>();
  final bytes = <int>[];
  static const _handle = SoundHandle(1);
  Completer<void>? holdInit;
  Completer<void>? reachedHighWater;
  bool eof = false;
  int plays = 0;
  int releases = 0;

  @override
  bool isInitialized = false;

  @override
  void setInaudibleBehavior(SoundHandle handle, bool mustTick, bool kill) =>
      throw UnsupportedError('Speech playback does not spatialize voices.');

  @override
  Future<void> init({
    PlaybackDevice? device,
    bool automaticCleanup = false,
    int sampleRate = 44100,
    int bufferSize = 2048,
    Channels channels = Channels.stereo,
    bool lowLatency = true,
    AndroidAAudioAttributes androidAAudioAttributes =
        AndroidAAudioAttributes.mediaMusic,
    LinuxAudioBackend linuxAudioBackend = LinuxAudioBackend.auto,
    int? devicePeriodFrames,
    int? renderAheadFrames,
  }) async {
    initializing.complete();
    await holdInit?.future;
    isInitialized = true;
  }

  @override
  AudioSource setBufferStream({
    int? maxBufferSizeBytes,
    Duration? maxBufferSizeDuration,
    BufferingType bufferingType = BufferingType.preserved,
    double bufferingTimeNeeds = 2,
    int sampleRate = 24000,
    Channels channels = Channels.mono,
    BufferType format = BufferType.s16le,
    bool autoDispose = false,
    void Function(bool, int, double)? onBuffering,
    void Function(AudioMetadata)? onMetadata,
  }) {
    expect(bufferingType, BufferingType.released);
    expect(format, BufferType.s16le);
    expect(sampleRate, 24000);
    expect(channels, Channels.mono);
    return source;
  }

  @override
  int getBufferSize(AudioSource sound) => bytes.length * 2;

  @override
  void addAudioDataStream(AudioSource source, Uint8List audioChunk) {
    expect(audioChunk.length.isEven, isTrue);
    bytes.addAll(audioChunk);
    if (bytes.length == 24000 * 2 * 2) reachedHighWater?.complete();
  }

  @override
  SoundHandle play(
    AudioSource sound, {
    int busId = 0,
    double volume = 1,
    double pan = 0,
    bool paused = false,
    bool looping = false,
    Duration loopingStartAt = Duration.zero,
    Duration? loopingEndAt,
    int? loopingStartOffsetAt,
    int? loopingEndOffsetAt,
    double scale = 1,
    bool reverse = false,
    Duration fadeIn = Duration.zero,
    PreservePitchMode? preservePitch,
  }) {
    plays++;
    return _handle;
  }

  @override
  void setDataIsEnded(AudioSource sound) => eof = true;

  @override
  Duration getOutputLatency() => Duration.zero;

  @override
  Duration getHardwareOutputLatency() => Duration.zero;

  @override
  Future<void> disposeSource(
    AudioSource source, {
    Duration fadeOut = Duration.zero,
  }) async {}

  @override
  Future<void> deinitAsync() async {
    isInitialized = false;
    releases++;
  }

  void endVoice() {
    source.events.add((
      event: SoundEventType.handleIsNoMoreValid,
      sound: source,
      handle: _handle,
      position: Duration.zero,
    ));
  }
}

class _Source extends Fake implements AudioSource {
  final events = StreamController<StreamSoundEvent>.broadcast();

  @override
  Stream<StreamSoundEvent> get soundEvents => events.stream;
}
