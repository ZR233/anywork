import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../l10n/app_localizations.dart';
import 'external_url_launcher.dart';

const chatGptManageUsageUrl = 'https://chatgpt.com/settings/usage';

Future<void> openChatGptUsage(BuildContext context, WidgetRef ref) =>
    _openChatGptLink(
      context,
      ref,
      chatGptManageUsageUrl,
      AppLocalizations.of(context).accountsChatGptOpenUsageFailed,
    );

Future<void> openChatGptConnectionSettings(
  BuildContext context,
  WidgetRef ref,
) => _openChatGptLink(
  context,
  ref,
  'https://chatgpt.com/#settings',
  AppLocalizations.of(context).accountsChatGptOpenSettingsFailed,
);

Future<void> _openChatGptLink(
  BuildContext context,
  WidgetRef ref,
  String url,
  String failureMessage,
) async {
  try {
    await ref.read(externalUrlLauncherProvider)(url);
  } catch (_) {
    if (context.mounted) {
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(failureMessage)));
    }
  }
}
