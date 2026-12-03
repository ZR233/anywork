import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../platform/external_url_launcher.dart';

/// Validates [raw] with [safeExternalWebUrl] and launches it via [launcher],
/// reporting launch errors on [ScaffoldMessenger] while the caller remains active.
void openSafeExternalWebUrl(
  BuildContext context,
  ExternalUrlLauncher launcher,
  String raw, {
  bool Function()? isActive,
}) {
  final url = safeExternalWebUrl(raw);
  if (url == null || !context.mounted || isActive?.call() == false) {
    return;
  }
  unawaited(
    launcher(url).catchError((Object error) {
      if (context.mounted && isActive?.call() != false) {
        ScaffoldMessenger.maybeOf(context)
            ?.showSnackBar(SnackBar(content: Text(error.toString())));
      }
    }),
  );
}
