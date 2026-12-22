import 'dart:async';
import 'dart:convert';

import 'package:anywork_client/models.dart' show ChatGptPlanAcknowledgedCommand;
import 'package:crypto/crypto.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../../../../platform/chatgpt_usage_launcher.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../view_models/account_editor_view_model.dart';

Future<void> confirmSavedChatGptPlan(
  BuildContext context,
  WidgetRef ref,
  AccountEditorViewModel owner, {
  required bool Function() isCurrent,
}) async {
  final user = owner.readCommittedChatGptPlanUser();
  if (user == null || !isCurrent()) return;
  bool sourceCurrent() =>
      isCurrent() && owner.readCommittedChatGptPlanUser() == user;
  // Key by verified issuer and subject, not email or a local account ID.
  final userKey = sha256
      .convert(utf8.encode(jsonEncode([user.issuer, user.subject])))
      .toString();
  final client = ref.read(anyworkClientProvider);
  final commands = client.settingsCommands;
  try {
    final settings =
        client.settings.source.value.canonical ??
        await commands.refreshCanonical();
    if (!context.mounted ||
        !sourceCurrent() ||
        settings == null ||
        settings.general.chatGptPlanAcknowledgedUsers.contains(userKey)) {
      return;
    }
    final l10n = AppLocalizations.of(context);
    final manage = await showDialog<bool>(
      context: context,
      barrierDismissible: false,
      builder: (dialogContext) => AlertDialog(
        title: Text(l10n.accountsChatGptPlanConfirmed),
        content: Text(l10n.accountsChatGptPlanConfirmedDetails),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(dialogContext, true),
            child: Text(l10n.accountsChatGptUsage),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(dialogContext, false),
            child: Text(l10n.accountsChatGptPlanGotIt),
          ),
        ],
      ),
    );
    if (!context.mounted || manage == null || !sourceCurrent()) return;
    if (manage) unawaited(openChatGptUsage(context, ref));
    await commands.applySettingsField(ChatGptPlanAcknowledgedCommand(userKey));
  } catch (_) {
    if (context.mounted && sourceCurrent()) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
            AppLocalizations.of(context)
                .accountsChatGptPlanConfirmationSaveFailed,
          ),
        ),
      );
    }
  }
}
