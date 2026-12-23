import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_feedback.dart';
import '../../settings_layout.dart';
import '../widgets/bot_registration_card.dart';
import '../widgets/bot_status_widgets.dart';

/// 飞书机器人总览页（纯展示视图）。
class BotsOverviewView extends StatelessWidget {
  const BotsOverviewView({
    super.key,
    required this.snapshot,
    required this.busy,
    required this.canOpenFeishu,
    required this.filterController,
    required this.onFilterChanged,
    required this.onClearFilter,
    required this.onAddBot,
    required this.onStartScanSetup,
    required this.onStartManualSetup,
    required this.onSelectBot,
    required this.onRetryPending,
    required this.onCancelRegistration,
    required this.onOpenRegistrationLink,
    required this.onOpenRegistrationFeishu,
    required this.onCopyRegistrationLink,
    this.statusBanner,
    this.errorMessage,
  });

  final BotsStateSnapshot snapshot;
  final bool busy;
  final bool canOpenFeishu;
  final TextEditingController filterController;
  final ValueChanged<String> onFilterChanged;
  final VoidCallback onClearFilter;
  final VoidCallback onAddBot;
  final VoidCallback onStartScanSetup;
  final VoidCallback onStartManualSetup;
  final ValueChanged<String> onSelectBot;
  final ValueChanged<String> onRetryPending;
  final ValueChanged<String> onCancelRegistration;
  final ValueChanged<String> onOpenRegistrationLink;
  final ValueChanged<String> onOpenRegistrationFeishu;
  final Future<void> Function(String url) onCopyRegistrationLink;
  final Widget? statusBanner;
  final String? errorMessage;

  @override
  Widget build(BuildContext context) {
    final registration = snapshot.registration;
    final registering = switch (registration?.status) {
      BotRegistrationPreparing() ||
      BotRegistrationWaiting() ||
      BotRegistrationSlowDown() ||
      BotRegistrationCommitting() => true,
      _ => false,
    };
    final query = filterController.text.trim().toLowerCase();
    final filtered = query.isEmpty
        ? snapshot.bots
        : snapshot.bots
              .where(
                (bot) =>
                    bot.name.toLowerCase().contains(query) ||
                    bot.appId.toLowerCase().contains(query),
              )
              .toList(growable: false);

    return SettingsPane(
      maxWidth: 1040,
      header: SettingsHeader(
        title: context.l10n.settingsBotsTitle,
        subtitle: '',
        trailing: FilledButton.icon(
          key: StudioDriverKeys.botsAdd,
          onPressed: busy || registering ? null : onAddBot,
          icon: const Icon(Icons.add, size: 18),
          label: Text(context.l10n.settingsBotsAdd),
        ),
      ),
      children: [
        if (statusBanner != null) ...[
          statusBanner!,
          const SizedBox(height: 12),
        ],
        if (errorMessage case final error?) ...[
          SettingsInlineError(message: error),
          const SizedBox(height: 16),
        ],
        if (registration != null) ...[
          BotRegistrationCard(
            attempt: registration,
            busy: busy,
            canOpenFeishu: canOpenFeishu,
            onCancel: () => onCancelRegistration(registration.attemptId),
            onOpenLink: onOpenRegistrationLink,
            onOpenFeishu: onOpenRegistrationFeishu,
            onCopyLink: onCopyRegistrationLink,
          ),
          const SizedBox(height: 16),
        ],
        if (snapshot.pendingCredentialOperations.isNotEmpty) ...[
          BotSectionCard(
            title: context.l10n.settingsBotsPendingTitle,
            icon: Icons.pending_actions_outlined,
            tone: StudioTone.warning,
            child: Column(
              children: [
                for (
                  var i = 0;
                  i < snapshot.pendingCredentialOperations.length;
                  i++
                ) ...[
                  if (i > 0)
                    Divider(
                      height: 16,
                      color: context.colors.outlineVariant.withValues(
                        alpha: 0.4,
                      ),
                    ),
                  _PendingCredentialRow(
                    pending: snapshot.pendingCredentialOperations[i],
                    onRetry: busy
                        ? null
                        : () => onRetryPending(
                            snapshot.pendingCredentialOperations[i].botId,
                          ),
                  ),
                ],
              ],
            ),
          ),
          const SizedBox(height: 16),
        ],
        if (snapshot.bots.isEmpty && registration == null)
          _EmptyOnboarding(
            busy: busy,
            onStartScan: onStartScanSetup,
            onStartManual: onStartManualSetup,
          )
        else if (snapshot.bots.isNotEmpty) ...[
          LayoutBuilder(
            builder: (context, constraints) {
              final search = TextField(
                key: StudioDriverKeys.botsFilter,
                controller: filterController,
                onChanged: onFilterChanged,
                decoration: InputDecoration(
                  prefixIcon: const Icon(Icons.search, size: 19),
                  hintText: context.l10n.botsSearchHint,
                  isDense: true,
                  suffixIcon: query.isEmpty
                      ? null
                      : IconButton(
                          onPressed: onClearFilter,
                          icon: const Icon(Icons.close, size: 18),
                        ),
                ),
              );
              final count = BotStatusPill(
                label: context.l10n.botsCountLabel(filtered.length),
                tone: StudioTone.neutral,
              );
              if (constraints.maxWidth <
                  480 * MediaQuery.textScalerOf(context).scale(14) / 14) {
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    search,
                    const SizedBox(height: 8),
                    Align(alignment: Alignment.centerLeft, child: count),
                  ],
                );
              }
              return Row(
                children: [
                  Expanded(child: search),
                  const SizedBox(width: 12),
                  count,
                ],
              );
            },
          ),
          const SizedBox(height: 16),
          if (filtered.isEmpty)
            BotSurfaceCard(
              padding: const EdgeInsets.symmetric(horizontal: 24, vertical: 32),
              child: Column(
                children: [
                  Icon(
                    Icons.search_off_outlined,
                    size: 32,
                    color: context.colors.onSurfaceVariant,
                  ),
                  const SizedBox(height: 10),
                  Text(
                    context.l10n.botsEmptySearchTitle,
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                  const SizedBox(height: 10),
                  TextButton(
                    onPressed: onClearFilter,
                    child: Text(context.l10n.botsClearSearch),
                  ),
                ],
              ),
            )
          else
            Column(
              children: [
                for (var i = 0; i < filtered.length; i++) ...[
                  if (i > 0) const SizedBox(height: 10),
                  _BotOverviewCard(
                    bot: filtered[i],
                    onTap: () => onSelectBot(filtered[i].id),
                  ),
                ],
              ],
            ),
        ],
      ],
    );
  }
}

class _EmptyOnboarding extends StatelessWidget {
  const _EmptyOnboarding({
    required this.busy,
    required this.onStartScan,
    required this.onStartManual,
  });

  final bool busy;
  final VoidCallback onStartScan;
  final VoidCallback onStartManual;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const SizedBox(height: 12),
        Center(
          child: Column(
            children: [
              const BotAvatar(size: 56),
              const SizedBox(height: 14),
              Text(
                context.l10n.settingsBotsEmptyTitle,
                style: Theme.of(context).textTheme.titleLarge
                    ?.copyWith(fontWeight: FontWeight.w600),
              ),
              const SizedBox(height: 6),
              BotStatusPill(
                label: context.l10n.botsPlatformFeishuChina,
                tone: StudioTone.neutral,
              ),
            ],
          ),
        ),
        const SizedBox(height: 24),
        LayoutBuilder(
          builder: (context, constraints) {
            final equalHeight = constraints.maxWidth >= 620;
            final scanCard = _OnboardingMethodCard(
              icon: Icons.qr_code_scanner_rounded,
              title: context.l10n.settingsBotsScan,
              tag: context.l10n.botsSetupScanTag,
              recommended: true,
              actionLabel: context.l10n.botsScanStartAction,
              primary: true,
              equalHeight: equalHeight,
              onPressed: busy ? null : onStartScan,
            );
            final manualCard = _OnboardingMethodCard(
              icon: Icons.key_outlined,
              title: context.l10n.settingsBotsManual,
              tag: context.l10n.botsSetupManualTag,
              recommended: false,
              actionLabel: context.l10n.settingsBotsManual,
              primary: false,
              equalHeight: equalHeight,
              onPressed: busy ? null : onStartManual,
            );
            if (!equalHeight) {
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [scanCard, const SizedBox(height: 12), manualCard],
              );
            }
            return IntrinsicHeight(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Expanded(child: scanCard),
                  const SizedBox(width: 14),
                  Expanded(child: manualCard),
                ],
              ),
            );
          },
        ),
      ],
    );
  }
}

class _OnboardingMethodCard extends StatelessWidget {
  const _OnboardingMethodCard({
    required this.icon,
    required this.title,
    required this.tag,
    required this.recommended,
    required this.actionLabel,
    required this.primary,
    required this.equalHeight,
    required this.onPressed,
  });

  final IconData icon;
  final String title;
  final String tag;
  final bool recommended;
  final String actionLabel;
  final bool primary;
  final bool equalHeight;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return BotSurfaceCard(
      highlighted: recommended,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 40,
                height: 40,
                decoration: BoxDecoration(
                  color: recommended
                      ? scheme.primaryContainer
                      : scheme.surfaceContainerHigh,
                  borderRadius: BorderRadius.circular(11),
                ),
                child: Icon(
                  icon,
                  size: 21,
                  color: recommended
                      ? scheme.onPrimaryContainer
                      : scheme.onSurfaceVariant,
                ),
              ),
              const Spacer(),
              if (recommended)
                BotStatusPill(
                  label: context.l10n.botsSetupRecommended,
                  tone: StudioTone.brand,
                ),
            ],
          ),
          const SizedBox(height: 16),
          Text(
            title,
            style: Theme.of(context).textTheme.titleMedium
                ?.copyWith(fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 6),
          Text(
            tag,
            style: Theme.of(context).textTheme.bodySmall
                ?.copyWith(color: scheme.onSurfaceVariant),
          ),
          const SizedBox(height: 20),
          if (equalHeight) const Spacer(),
          if (primary)
            FilledButton(onPressed: onPressed, child: Text(actionLabel))
          else
            OutlinedButton(onPressed: onPressed, child: Text(actionLabel)),
        ],
      ),
    );
  }
}

class _BotOverviewCard extends StatelessWidget {
  const _BotOverviewCard({required this.bot, required this.onTap});

  final BotSnapshot bot;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final hasAbnormalCredential =
        bot.credential != BotCredentialAvailability.stored;
    final modelLabel = bot.modelRoute?.modelId.trim();

    return Material(
      color: scheme.surfaceContainerLow,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(color: scheme.outlineVariant.withValues(alpha: 0.52)),
      ),
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        key: StudioDriverKeys.botsRow(bot.id),
        onTap: onTap,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 16),
          child: Row(
            children: [
              BotAvatar(connection: bot.connection, size: 46),
              const SizedBox(width: 16),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          bot.name,
                          style: Theme.of(context).textTheme.titleMedium
                              ?.copyWith(fontWeight: FontWeight.w600),
                        ),
                        BotStatusPill(
                          label: botConnectionLabel(context, bot.connection),
                          tone: botConnectionTone(bot.connection),
                          showDot: true,
                        ),
                        if (hasAbnormalCredential)
                          BotStatusPill(
                            label: botCredentialLabel(context, bot.credential),
                            tone: botCredentialTone(bot.credential),
                            icon: Icons.key_off_outlined,
                          ),
                        if (bot.pairing.isNotEmpty)
                          BotStatusPill(
                            label: context.l10n.botsPendingPairingCount(
                              bot.pairing.length,
                            ),
                            tone: StudioTone.warning,
                            icon: Icons.person_add_alt_1_outlined,
                          ),
                      ],
                    ),
                    const SizedBox(height: 8),
                    Wrap(
                      spacing: 10,
                      runSpacing: 6,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          bot.appId,
                          style: Theme.of(context).textTheme.bodySmall
                              ?.copyWith(
                                color: scheme.onSurfaceVariant,
                                fontFamily: 'monospace',
                              ),
                        ),
                        Text(
                          '·',
                          style: Theme.of(context).textTheme.bodySmall
                              ?.copyWith(color: scheme.outline),
                        ),
                        if (modelLabel != null && modelLabel.isNotEmpty)
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                Icons.auto_awesome_outlined,
                                size: 14,
                                color: scheme.onSurfaceVariant,
                              ),
                              const SizedBox(width: 4),
                              Flexible(
                                child: Text(
                                  modelLabel,
                                  style: Theme.of(context).textTheme.bodySmall
                                      ?.copyWith(
                                        color: scheme.onSurfaceVariant,
                                      ),
                                ),
                              ),
                            ],
                          )
                        else
                          BotStatusPill(
                            label: context.l10n.botsUnconfiguredModel,
                            tone: StudioTone.warning,
                          ),
                        if (bot.lastActivityAt case final ts?) ...[
                          Text(
                            '·',
                            style: Theme.of(context).textTheme.bodySmall
                                ?.copyWith(color: scheme.outline),
                          ),
                          Text(
                            botActivityLabel(context, ts),
                            style: Theme.of(context).textTheme.bodySmall
                                ?.copyWith(color: scheme.onSurfaceVariant),
                          ),
                        ],
                      ],
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 12),
              Icon(
                Icons.chevron_right,
                color: scheme.onSurfaceVariant,
                size: 20,
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _PendingCredentialRow extends StatelessWidget {
  const _PendingCredentialRow({required this.pending, required this.onRetry});

  final BotPendingCredentialOperation pending;
  final VoidCallback? onRetry;

  @override
  Widget build(BuildContext context) {
    final kind = switch (pending.credentialOperation) {
      BotCredentialOperationPreparing() =>
        context.l10n.settingsBotsPendingPreparing,
      BotCredentialOperationCommitUncertain() =>
        context.l10n.settingsBotsPendingUncertain,
      BotCredentialOperationCleanupPending(:final configCommitted) =>
        configCommitted
            ? context.l10n.settingsBotsPendingCleanupCommitted
            : context.l10n.settingsBotsPendingCleanup,
      BotCredentialOperationIdle() => context.l10n.settingsBotsPendingIdle,
    };
    return Row(
      key: StudioDriverKeys.botsPending(pending.botId),
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                kind,
                style: Theme.of(context).textTheme.bodyMedium
                    ?.copyWith(fontWeight: FontWeight.w600),
              ),
              const SizedBox(height: 2),
              Text(
                pending.diagnostic?.message ?? pending.botId,
                style: Theme.of(context).textTheme.bodySmall
                    ?.copyWith(color: context.colors.onSurfaceVariant),
              ),
            ],
          ),
        ),
        const SizedBox(width: 12),
        FilledButton.tonal(
          onPressed: onRetry,
          child: Text(context.l10n.settingsBotsVerify),
        ),
      ],
    );
  }
}
