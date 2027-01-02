import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/app_graph.dart';
import '../../domain/speech.dart';

export '../../domain/speech.dart';

final speechPortProvider = Provider<SpeechPort>((ref) {
  final port = ref.watch(appGraphProvider).speech;
  if (port == null) throw const SpeechException(SpeechFailure.unavailable);
  return port;
});
