import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:pretty_qr_code/pretty_qr_code.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/feishu_app_links.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_feedback.dart';
import 'bot_status_widgets.dart';

/// 飞书扫码创建应用时的置顶进度与二维码卡片。
class BotRegistrationCard extends StatelessWidget {
  const BotRegistrationCard({
    super.key,
    required this.attempt,
    required this.busy,
    required this.canOpenFeishu,
    required this.onCancel,
    required this.onOpenLink,
    required this.onOpenFeishu,
    required this.onCopyLink,
  });

  final BotRegistrationAttempt attempt;
  final bool busy;
  final bool canOpenFeishu;
  final VoidCallback onCancel;
  final ValueChanged<String> onOpenLink;
  final ValueChanged<String> onOpenFeishu;
  final Future<void> Function(String url) onCopyLink;

  @override
  Widget build(BuildContext context) {
    final status = attempt.status;
    final url = status.verificationUrl;
    final offerClient =
        canOpenFeishu && url != null && feishuRegistrationAppLink(url) != null;
    final canCancel = status is BotRegistrationPreparing || url != null;
    final tone = botRegistrationStatusTone(status);

    Widget buildHeader({required bool showCancelInline}) {
      return Row(
        children: [
          const BotAvatar(size: 40, icon: Icons.qr_code_2_rounded),
          const SizedBox(width: 12),
          Expanded(
            child: Wrap(
              spacing: 8,
              runSpacing: 6,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  attempt.name.trim().isEmpty
                      ? context.l10n.settingsBotsTitle
                      : attempt.name,
                  style: Theme.of(context).textTheme.titleMedium
                      ?.copyWith(fontWeight: FontWeight.w600),
                ),
                KeyedSubtree(
                  key: StudioDriverKeys.botsRegistrationStatus,
                  child: BotStatusPill(
                    label: context.l10n.settingsBotsRegistrationStatus(
                      botRegistrationStatusLabel(context, status),
                    ),
                    tone: tone,
                    showDot: true,
                  ),
                ),
              ],
            ),
          ),
          if (showCancelInline && canCancel)
            TextButton(
              key: StudioDriverKeys.botsCancelRegistration,
              onPressed: busy ? null : onCancel,
              child: Text(context.l10n.settingsBotsCancelRegistration),
            ),
        ],
      );
    }

    Widget buildActions(String verificationUrl, {required bool includeCancel}) {
      return Wrap(
        spacing: 10,
        runSpacing: 10,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          if (offerClient)
            FilledButton.icon(
              key: StudioDriverKeys.botsOpenFeishu,
              onPressed: busy ? null : () => onOpenFeishu(verificationUrl),
              icon: const Icon(Icons.open_in_new, size: 18),
              label: Text(context.l10n.settingsBotsOpenFeishu),
            ),
          if (offerClient)
            OutlinedButton.icon(
              key: StudioDriverKeys.botsOpenVerificationBrowser,
              onPressed: busy ? null : () => onOpenLink(verificationUrl),
              icon: const Icon(Icons.language, size: 17),
              label: Text(context.l10n.settingsBotsOpenLink),
            )
          else
            FilledButton.icon(
              key: StudioDriverKeys.botsOpenVerificationBrowser,
              onPressed: busy ? null : () => onOpenLink(verificationUrl),
              icon: const Icon(Icons.language, size: 17),
              label: Text(context.l10n.settingsBotsOpenLink),
            ),
          BotCopyButton(
            textToCopy: verificationUrl,
            label: context.l10n.settingsBotsCopyLink,
            onCopy: onCopyLink,
            outlined: true,
          ),
          if (includeCancel && canCancel)
            TextButton(
              key: StudioDriverKeys.botsCancelRegistration,
              onPressed: busy ? null : onCancel,
              child: Text(context.l10n.settingsBotsCancelRegistration),
            ),
        ],
      );
    }

    Widget buildStatusExtras() {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (status is BotRegistrationPreparing) ...[
            const SizedBox(height: 14),
            const LinearProgressIndicator(),
          ],
          if (status
              case BotRegistrationFailed(:final message) ||
                  BotRegistrationDenied(:final message)) ...[
            const SizedBox(height: 12),
            SettingsInlineError(message: message),
          ],
          if (status is BotRegistrationCommitting) ...[
            const SizedBox(height: 14),
            const LinearProgressIndicator(),
            const SizedBox(height: 8),
            Text(
              context.l10n.settingsBotsRegistrationBusy,
              style: Theme.of(context).textTheme.bodySmall
                  ?.copyWith(color: context.colors.onSurfaceVariant),
            ),
          ],
        ],
      );
    }

    return BotSurfaceCard(
      tone: status is BotRegistrationFailed || status is BotRegistrationDenied
          ? StudioTone.error
          : StudioTone.brand,
      child: LayoutBuilder(
        builder: (context, constraints) {
          final splitWide = url != null && constraints.maxWidth >= 560;
          if (splitWide) {
            return Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      buildHeader(showCancelInline: false),
                      const SizedBox(height: 18),
                      buildActions(url, includeCancel: true),
                      buildStatusExtras(),
                    ],
                  ),
                ),
                const SizedBox(width: 24),
                _SafeQrCard(url: url),
              ],
            );
          }

          return Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              buildHeader(showCancelInline: true),
              if (url != null) ...[
                const SizedBox(height: 16),
                buildActions(url, includeCancel: false),
                const SizedBox(height: 16),
                _SafeQrCard(url: url),
              ],
              buildStatusExtras(),
            ],
          );
        },
      ),
    );
  }
}

class _SafeQrCard extends StatelessWidget {
  const _SafeQrCard({required this.url});

  final String url;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: Colors.white,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: scheme.outlineVariant.withValues(alpha: 0.5)),
      ),
      child: Padding(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 10),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            SizedBox(
              width: 152,
              height: 152,
              // pretty_qr_code still reads its theme from SDK Material.
              // ignore: deprecated_member_use
              child: MaterialUiCompatibilityBridge(
                child: PrettyQrView.data(
                  data: url,
                  errorBuilder: (context, error, stackTrace) {
                    return ColoredBox(
                      color: context.colors.surfaceContainerHigh,
                      child: Center(
                        child: Padding(
                          padding: const EdgeInsets.all(10),
                          child: Text(
                            context.l10n.settingsBotsQrFailed,
                            textAlign: TextAlign.center,
                            style: context.text.bodySmall,
                          ),
                        ),
                      ),
                    );
                  },
                ),
              ),
            ),
            const SizedBox(height: 8),
            Text(
              context.l10n.botsScanPhoneCaption,
              style: Theme.of(context).textTheme.labelSmall?.copyWith(
                color: const Color(0xFF475569),
                fontWeight: FontWeight.w500,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
