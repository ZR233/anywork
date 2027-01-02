import 'dart:typed_data';

/// Desktop-only capability. The app owns the devices, not a virtualized row.
abstract interface class SpeechPort {
  Future<void> startRecording();
  Future<Uint8List> finishRecording();
  Future<void> cancelRecording();
  Future<String> transcribe({
    required String accountId,
    required Uint8List pcm,
  });
  Future<void> readAloud({
    required String accountId,
    required String text,
    required void Function() onPlaying,
  });
  Future<void> stopSpeech();
}

enum SpeechFailure {
  microphone,
  playback,
  empty,
  limit,
  authentication,
  payment,
  rateLimited,
  unavailable,
  network,
}

final class SpeechException implements Exception {
  const SpeechException(this.failure);

  final SpeechFailure failure;
}
