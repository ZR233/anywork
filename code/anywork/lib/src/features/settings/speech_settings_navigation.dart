import 'dart:async';

import 'package:flutter/widgets.dart';

import 'settings_speech.dart';

/// Opens only the requested service, keeping the originating draft in place.
void openSpeechSettings(BuildContext context, {required bool readAloud}) {
  unawaited(
    showSpeechModelSetup(
      context,
      readAloud
          ? SpeechSettingsTarget.readAloud
          : SpeechSettingsTarget.speechInput,
    ),
  );
}
