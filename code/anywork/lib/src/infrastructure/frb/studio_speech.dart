import 'dart:typed_data';

import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/models.dart' show StudioFailureReason;

import '../../domain/speech.dart';
import '../../platform/speech_audio.dart';
import '../../rust/api/studio/handlers/speech.dart' as native;
import '../../rust/api/studio/types/error.dart';
import 'studio_bridge_error.dart';

/// The controller retires one action before admitting the next. Each action
/// owns its specific native request, even when cancellation races with opening.
final class FrbSpeechPort implements SpeechPort, ClientLease {
  FrbSpeechPort(this._ready);

  final Future<void> Function() _ready;
  final SpeechAudio _audio = SpeechAudio();
  _Request? _active;
  bool _retired = false;

  @override
  Future<void> startRecording() => _microphone(_audio.startRecording);

  @override
  Future<Uint8List> finishRecording() => _microphone(_audio.finishRecording);

  @override
  Future<void> cancelRecording() => _microphone(_audio.cancelRecording);

  @override
  Future<String> transcribe({
    required String accountId,
    required Uint8List pcm,
  }) {
    if (pcm.isEmpty) throw const SpeechException(SpeechFailure.empty);
    return _run((handle) async {
      final text = await handle.transcribe(accountId: accountId, pcm: pcm);
      if (text.trim().isEmpty) throw const SpeechException(SpeechFailure.empty);
      return text;
    });
  }

  @override
  Future<void> readAloud({
    required String accountId,
    required String text,
    required void Function() onPlaying,
  }) => _run((handle) async {
    final chunks = handle.synthesize(accountId: accountId, text: text);
    try {
      await _audio.play(
        chunks.map((chunk) {
          if (chunk.error case final error?) throw _failure(error);
          return chunk.pcm;
        }),
        onPlaying: onPlaying,
      );
    } on SpeechException {
      rethrow;
    } catch (_) {
      throw const SpeechException(SpeechFailure.playback);
    }
  });

  @override
  Future<void> stopSpeech() async {
    await Future.wait([
      if (_active case final request?) request.close(),
      _audio.stopPlayback(),
    ]);
  }

  @override
  List<ClientResourceId> get retirementResourceIds => const [];

  @override
  Future<void> release() async {
    _retired = true;
    await Future.wait([
      if (_active case final request?) request.close(),
      _audio.dispose(),
    ]);
  }

  Future<T> _microphone<T>(Future<T> Function() action) async {
    try {
      return await action();
    } catch (_) {
      throw const SpeechException(SpeechFailure.microphone);
    }
  }

  Future<T> _run<T>(
    Future<T> Function(native.BridgeSpeechRequest) action,
  ) async {
    if (_retired) throw const SpeechException(SpeechFailure.unavailable);
    final request = _Request(_ready);
    _active = request;
    try {
      final handle = await request.opened;
      if (request.closing) {
        throw const SpeechException(SpeechFailure.unavailable);
      }
      return await action(handle);
    } on BridgeError catch (error) {
      throw _failure(error);
    } finally {
      try {
        await request.close();
      } finally {
        if (identical(request, _active)) _active = null;
      }
    }
  }
}

SpeechException _failure(BridgeError error) =>
    SpeechException(switch (error.code) {
      BridgeErrorCode.permissionDenied =>
        studioFailureFromBridge(error).reason ==
                StudioFailureReason.speechPaymentRequired
            ? SpeechFailure.payment
            : SpeechFailure.authentication,
      BridgeErrorCode.overloaded => SpeechFailure.rateLimited,
      BridgeErrorCode.invalidArgument => SpeechFailure.limit,
      BridgeErrorCode.notFound ||
      BridgeErrorCode.conflict ||
      BridgeErrorCode.unavailable ||
      BridgeErrorCode.runtimeStopped => SpeechFailure.unavailable,
      _ => SpeechFailure.network,
    });

final class _Request {
  _Request(Future<void> Function() ready)
    : opened = ready().then((_) => native.openSpeechRequest());

  final Future<native.BridgeSpeechRequest> opened;
  Future<void>? _closing;

  bool get closing => _closing != null;

  Future<void> close() => _closing ??= _close();

  Future<void> _close() async {
    final native.BridgeSpeechRequest handle;
    try {
      handle = await opened;
    } catch (_) {
      // Opening failure belongs to the caller. There is no handle to retire.
      return;
    }
    try {
      await handle.close();
    } finally {
      handle.dispose();
    }
  }
}
