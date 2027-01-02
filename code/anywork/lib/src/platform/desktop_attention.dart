import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:wakelock_plus/wakelock_plus.dart';

bool get supportsDesktopAttention =>
    !kIsWeb &&
    switch (defaultTargetPlatform) {
      TargetPlatform.linux ||
      TargetPlatform.macOS ||
      TargetPlatform.windows => true,
      _ => false,
    };

Future<void> playDesktopAlert() => SystemSound.play(SystemSoundType.alert);

Future<void> setDesktopWakelock(bool enabled) =>
    WakelockPlus.toggle(enable: enabled);
