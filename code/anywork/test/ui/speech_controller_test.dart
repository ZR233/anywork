import 'dart:async';
import 'dart:typed_data';

import 'package:anywork/src/presentation/providers/speech.dart';
import 'package:anywork/src/shared/speech/speech_controller.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('a new reply waits for stop and ignores the old player', () async {
    final port = FakeSpeechPort();
    final container = _container(port);
    addTearDown(container.dispose);
    final controller = container.read(speechControllerProvider.notifier);

    final first = _read(controller, 'first');
    await _flush();
    final stop = port.stopGate = Completer<void>();
    final second = _read(controller, 'second');
    await _flush();
    expect(port.calls, ['read:first', 'stop']);

    port.playbacks.first.onPlaying();
    port.playbacks.first.done.complete();
    await first;
    expect(
      container.read(speechControllerProvider)?.phase,
      SpeechPhase.loading,
    );

    stop.complete();
    await _flush();
    expect(port.calls, ['read:first', 'stop', 'read:second']);
    port.playbacks.last.onPlaying();
    expect(
      container.read(speechControllerProvider)?.phase,
      SpeechPhase.playing,
    );
    port.playbacks.last.done.complete();
    await second;
    expect(container.read(speechControllerProvider), isNull);
  });

  test('recording preempts playback; playback cannot preempt input', () async {
    final port = FakeSpeechPort();
    final container = _container(port);
    addTearDown(container.dispose);
    final controller = container.read(speechControllerProvider.notifier);
    final read = _read(controller, 'first');
    await _flush();
    port.playbacks.single.onPlaying();
    final stop = port.stopGate = Completer<void>();
    final recording = _start(controller);
    await _flush();
    expect(port.calls, ['read:first', 'stop']);

    stop.complete();
    await recording;
    await _read(controller, 'blocked');
    expect(port.calls, ['read:first', 'stop', 'start']);
    expect(
      container.read(speechControllerProvider)?.phase,
      SpeechPhase.recording,
    );

    final transcripts = <String>[];
    // Cancel this recording and start a distinct one that owns its callback.
    controller.cancelInput('workspace', 'draft');
    await _start(controller, onText: transcripts.add);
    final recognize = controller.finishInput('workspace', 'draft');
    await _flush();
    expect(port.transcriptions.single.accountId, 'asr');
    expect(port.transcriptions.single.pcm, [1, 2]);
    await _read(controller, 'still blocked');
    expect(port.playbacks, hasLength(1));
    controller.cancelInput('workspace', 'draft');
    await _flush();
    expect(port.calls.last, 'stop');
    port.transcriptions.single.done.complete('discard me');
    await recognize;
    expect(transcripts, isEmpty);

    port.playbacks.single.done.complete();
    await read;
    expect(container.read(speechControllerProvider), isNull);
  });

  test(
    'losing a draft during device open cannot start a second device early',
    () async {
      final port = FakeSpeechPort();
      final opening = port.startGate = Completer<void>();
      final container = _container(port);
      addTearDown(container.dispose);
      final controller = container.read(speechControllerProvider.notifier);
      final first = _start(controller);
      await _flush();
      controller.retireScope('workspace');
      final second = _start(controller, owner: 'new draft');
      await _flush();
      expect(port.calls, ['start', 'cancel recording']);

      opening.complete();
      await Future.wait([first, second]);
      expect(port.calls, ['start', 'cancel recording', 'start']);
      expect(container.read(speechControllerProvider)?.owner, 'new draft');
      controller.retireScope('workspace');
      await _flush();
      expect(port.calls.last, 'cancel recording');
    },
  );

  test(
    'invalidated account never sends PCM when device finish returns',
    () async {
      final port = FakeSpeechPort();
      final container = _container(port);
      addTearDown(container.dispose);
      final controller = container.read(speechControllerProvider.notifier);
      final finish = port.finishGate = Completer<Uint8List>();
      var eligible = true;
      await _start(controller, isEligible: () => eligible);
      final recording = controller.finishInput('workspace', 'draft');
      eligible = false;
      finish.complete(Uint8List.fromList([1, 2]));
      await recording;
      await _flush();
      expect(port.calls, ['start', 'finish', 'cancel recording']);
      expect(port.transcriptions, isEmpty);
      expect(container.read(speechControllerProvider), isNull);
    },
  );
}

ProviderContainer _container(FakeSpeechPort port) =>
    ProviderContainer(overrides: [speechPortProvider.overrideWithValue(port)]);

Future<void> _read(SpeechController controller, String reply) =>
    controller.toggleReadAloud(
      scope: 'workspace',
      owner: reply,
      accountId: 'tts',
      text: reply,
      onFailure: (failure) => fail('Unexpected speech failure: $failure'),
    );

Future<void> _start(
  SpeechController controller, {
  String owner = 'draft',
  void Function(String)? onText,
  bool Function()? isEligible,
}) => controller.startInput(
  scope: 'workspace',
  owner: owner,
  accountId: 'asr',
  onText: onText ?? (_) => fail('Unexpected transcription'),
  onFailure: (failure) => fail('Unexpected speech failure: $failure'),
  isEligible: isEligible,
);

Future<void> _flush() => Future<void>.delayed(Duration.zero);

class FakeSpeechPort implements SpeechPort {
  final calls = <String>[];
  final playbacks = <FakePlayback>[];
  final transcriptions = <FakeTranscription>[];
  Completer<void>? startGate;
  Completer<void>? stopGate;
  Completer<Uint8List>? finishGate;

  @override
  Future<void> startRecording() async {
    calls.add('start');
    await startGate?.future;
  }

  @override
  Future<Uint8List> finishRecording() async {
    calls.add('finish');
    return await finishGate?.future ?? Uint8List.fromList([1, 2]);
  }

  @override
  Future<void> cancelRecording() async {
    calls.add('cancel recording');
    await startGate?.future;
  }

  @override
  Future<String> transcribe({
    required String accountId,
    required Uint8List pcm,
  }) {
    calls.add('transcribe');
    final transcription = FakeTranscription(accountId: accountId, pcm: pcm);
    transcriptions.add(transcription);
    return transcription.done.future;
  }

  @override
  Future<void> readAloud({
    required String accountId,
    required String text,
    required void Function() onPlaying,
  }) {
    calls.add('read:$text');
    final playback = FakePlayback(accountId: accountId, onPlaying: onPlaying);
    playbacks.add(playback);
    return playback.done.future;
  }

  @override
  Future<void> stopSpeech() async {
    calls.add('stop');
    await stopGate?.future;
  }
}

class FakePlayback {
  FakePlayback({required this.accountId, required this.onPlaying});

  final String accountId;
  final void Function() onPlaying;
  final done = Completer<void>();
}

class FakeTranscription {
  FakeTranscription({required this.accountId, required this.pcm});

  final String accountId;
  final Uint8List pcm;
  final done = Completer<String>();
}
