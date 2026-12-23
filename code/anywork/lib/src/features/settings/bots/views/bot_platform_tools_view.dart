import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_semantic_colors.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_feedback.dart';
import '../../settings_layout.dart';
import '../widgets/bot_status_widgets.dart';

/// 飞书会话历史消息查看与测试发送子页（纯展示视图）。
class BotPlatformToolsView extends StatelessWidget {
  const BotPlatformToolsView({
    super.key,
    required this.bot,
    required this.chatId,
    this.conversation,
    required this.messagePage,
    required this.messagesLoading,
    required this.messageError,
    required this.latestSend,
    required this.sendController,
    required this.canOpenFeishu,
    required this.busy,
    required this.onBack,
    required this.onRefreshMessages,
    required this.onLoadMoreMessages,
    required this.onDraftChanged,
    required this.onSend,
    required this.onOpenConsole,
    required this.onOpenChat,
    this.onCopy,
    this.statusBanner,
    this.errorMessage,
  });

  final BotSnapshot bot;
  final String chatId;
  final BotConversation? conversation;
  final BotMessagePage? messagePage;
  final bool messagesLoading;
  final StudioFailure? messageError;
  final BotSendResult? latestSend;
  final TextEditingController sendController;
  final bool canOpenFeishu;
  final bool busy;
  final VoidCallback onBack;
  final VoidCallback onRefreshMessages;
  final ValueChanged<String> onLoadMoreMessages;
  final ValueChanged<String> onDraftChanged;
  final VoidCallback onSend;
  final VoidCallback onOpenConsole;
  final VoidCallback onOpenChat;
  final Future<void> Function(String text)? onCopy;
  final Widget? statusBanner;
  final String? errorMessage;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final isGroup = conversation?.kind == BotConversationKind.group;
    final messages = messagePage?.messages ?? const <BotMessage>[];
    final showGroupPermissionTip =
        isGroup && (messageError != null || messages.isEmpty);

    return SettingsPane(
      maxWidth: 920,
      header: SettingsHeader(
        title: context.l10n.botsPlatformTools,
        subtitle: '',
        leading: IconButton(
          key: StudioDriverKeys.botsBack,
          tooltip: MaterialLocalizations.of(context).backButtonTooltip,
          onPressed: onBack,
          icon: const Icon(Icons.arrow_back),
        ),
        trailing: TextButton.icon(
          key: StudioDriverKeys.botsOpenConsole,
          onPressed: onOpenConsole,
          icon: const Icon(Icons.open_in_new, size: 16),
          label: Text(context.l10n.settingsBotsOpenConsole),
        ),
      ),
      children: [
        if (statusBanner != null) ...[
          statusBanner!,
          const SizedBox(height: 12),
        ],
        if (errorMessage case final error?) ...[
          SettingsInlineError(message: error),
          const SizedBox(height: 14),
        ],
        // 会话上下文栏
        _buildConversationContext(context),
        const SizedBox(height: 16),

        // 历史消息卡片
        BotSectionCard(
          title: context.l10n.settingsBotsMessages,
          icon: Icons.history_outlined,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (messageError case final error?) ...[
                SettingsInlineError(message: error.message),
                const SizedBox(height: 10),
              ],
              if (showGroupPermissionTip) ...[
                DecoratedBox(
                  decoration: BoxDecoration(
                    color: StudioTone.warning
                        .background(context)
                        .withValues(alpha: 0.45),
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 9,
                    ),
                    child: Row(
                      children: [
                        Icon(
                          Icons.info_outline,
                          size: 16,
                          color: StudioTone.warning.foreground(context),
                        ),
                        const SizedBox(width: 8),
                        Expanded(
                          child: Text(
                            context.l10n.botsGroupHistoryPermissionTip,
                            style: Theme.of(context).textTheme.bodySmall
                                ?.copyWith(
                                  color: StudioTone.warning.foreground(context),
                                ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
                const SizedBox(height: 10),
              ],
              if (messagesLoading) ...[
                const LinearProgressIndicator(),
                const SizedBox(height: 10),
              ],
              if (messages.isEmpty && !messagesLoading)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 10),
                  child: Text(
                    context.l10n.botsEmptyMessages,
                    style: Theme.of(context).textTheme.bodySmall
                        ?.copyWith(color: scheme.onSurfaceVariant),
                  ),
                )
              else
                Column(
                  children: [
                    for (var i = 0; i < messages.length; i++) ...[
                      if (i > 0) const SizedBox(height: 8),
                      _MessageCard(message: messages[i]),
                    ],
                  ],
                ),
              if (messagePage?.nextCursor case final cursor?) ...[
                const SizedBox(height: 10),
                Align(
                  alignment: Alignment.centerLeft,
                  child: TextButton(
                    key: StudioDriverKeys.botsNextMessages,
                    onPressed: busy || messagesLoading
                        ? null
                        : () => onLoadMoreMessages(cursor),
                    child: Text(context.l10n.settingsBotsNextPage),
                  ),
                ),
              ],
            ],
          ),
        ),
        const SizedBox(height: 16),

        // 测试发送卡片
        BotSectionCard(
          title: context.l10n.botsTestSendTitle,
          icon: Icons.send_outlined,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              TextField(
                key: StudioDriverKeys.botsSendInput,
                controller: sendController,
                onChanged: onDraftChanged,
                enabled: !busy,
                minLines: 2,
                maxLines: 5,
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsSendHint,
                  alignLabelWithHint: true,
                ),
              ),
              const SizedBox(height: 12),
              Align(
                alignment: Alignment.centerLeft,
                child: FilledButton.icon(
                  key: StudioDriverKeys.botsSend,
                  onPressed: busy ? null : onSend,
                  icon: const Icon(Icons.send_rounded, size: 16),
                  label: Text(context.l10n.settingsBotsSend),
                ),
              ),
              if (latestSend case final send?) ...[
                const SizedBox(height: 16),
                _SendReceiptCard(send: send, onCopy: onCopy),
              ],
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildConversationContext(BuildContext context) {
    final identity = _buildConversationIdentity(context);
    final actions = _buildConversationActions(context);
    return BotSurfaceCard(
      padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 14),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final stacked =
              constraints.maxWidth <
              640 * MediaQuery.textScalerOf(context).scale(14) / 14;
          if (stacked) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [identity, const SizedBox(height: 12), actions],
            );
          }
          return Row(
            children: [
              Expanded(child: identity),
              const SizedBox(width: 12),
              Flexible(child: actions),
            ],
          );
        },
      ),
    );
  }

  Widget _buildConversationIdentity(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final isGroup = conversation?.kind == BotConversationKind.group;
    return Row(
      children: [
        Container(
          width: 38,
          height: 38,
          decoration: BoxDecoration(
            color: scheme.surfaceContainerHigh,
            borderRadius: BorderRadius.circular(10),
          ),
          child: Icon(
            isGroup ? Icons.groups_outlined : Icons.person_outline,
            size: 19,
            color: scheme.onSurfaceVariant,
          ),
        ),
        const SizedBox(width: 12),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(
                    conversation?.name ?? chatId,
                    style: Theme.of(context).textTheme.titleSmall
                        ?.copyWith(fontWeight: FontWeight.w600),
                  ),
                  if (conversation != null)
                    BotStatusPill(
                      label: isGroup
                          ? context.l10n.settingsBotsSourceGroup
                          : context.l10n.settingsBotsSourceDirect,
                      tone: StudioTone.neutral,
                    ),
                ],
              ),
              const SizedBox(height: 2),
              Text(
                '${bot.name} · $chatId',
                overflow: TextOverflow.ellipsis,
                style: Theme.of(context).textTheme.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                  fontFamily: 'monospace',
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildConversationActions(BuildContext context) => Wrap(
    spacing: 8,
    runSpacing: 8,
    children: [
      OutlinedButton.icon(
        onPressed: busy ? null : onOpenChat,
        icon: const Icon(Icons.open_in_new, size: 15),
        label: Text(
          canOpenFeishu
              ? context.l10n.settingsBotsOpenChat
              : context.l10n.settingsBotsOpenChatBrowser,
        ),
      ),
      FilledButton.tonalIcon(
        key: StudioDriverKeys.botsRefreshMessages,
        onPressed: busy ? null : onRefreshMessages,
        icon: const Icon(Icons.refresh, size: 16),
        label: Text(context.l10n.settingsBotsRefreshMessages),
      ),
    ],
  );
}

class _MessageCard extends StatelessWidget {
  const _MessageCard({required this.message});

  final BotMessage message;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final text = switch (message.body) {
      BotTextMessageBody(:final text) => text,
      BotPostMessageBody(:final text) => text,
      BotUnsupportedMessageBody(:final notice) => notice,
    };

    return Material(
      color: scheme.surfaceContainerLowest,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(color: scheme.outlineVariant.withValues(alpha: 0.42)),
      ),
      clipBehavior: Clip.antiAlias,
      child: Theme(
        data: Theme.of(context).copyWith(dividerColor: Colors.transparent),
        child: ExpansionTile(
          tilePadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 4),
          childrenPadding: const EdgeInsets.fromLTRB(14, 0, 14, 14),
          title: Text(
            text,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: Theme.of(context).textTheme.bodyMedium,
          ),
          subtitle: Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Wrap(
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  message.senderOpenId ?? message.messageId,
                  style: Theme.of(context).textTheme.labelSmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                    fontFamily: 'monospace',
                  ),
                ),
                Text(
                  botFormatTimestamp(context, message.createdAt),
                  style: Theme.of(context).textTheme.labelSmall
                      ?.copyWith(color: scheme.onSurfaceVariant),
                ),
              ],
            ),
          ),
          children: [
            Align(
              alignment: Alignment.centerLeft,
              child: SelectableText(
                text,
                style: Theme.of(context).textTheme.bodyMedium,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _SendReceiptCard extends StatelessWidget {
  const _SendReceiptCard({required this.send, this.onCopy});

  final BotSendResult send;
  final Future<void> Function(String text)? onCopy;

  @override
  Widget build(BuildContext context) {
    final tone = botSendStatusTone(send.status);
    final uncertain =
        send.status == BotSendStatus.partial ||
        send.status == BotSendStatus.unknown;

    return BotSurfaceCard(
      tone: tone,
      padding: const EdgeInsets.all(14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 12,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              BotStatusPill(
                label: context.l10n.settingsBotsSendStatus(
                  botSendStatusLabel(context, send.status),
                ),
                tone: tone,
                showDot: true,
              ),
              BotCopyButton(
                textToCopy: send.operationId,
                label: send.operationId,
                onCopy: onCopy,
                compact: true,
              ),
            ],
          ),
          if (uncertain) ...[
            const SizedBox(height: 10),
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Icon(
                  Icons.warning_amber_rounded,
                  size: 16,
                  color: StudioTone.warning.foreground(context),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    context.l10n.settingsBotsNoReplay,
                    style: Theme.of(context).textTheme.bodySmall?.copyWith(
                      color: StudioTone.warning.foreground(context),
                      fontWeight: FontWeight.w500,
                    ),
                  ),
                ),
              ],
            ),
          ],
          if (send.segments.isNotEmpty) ...[
            const SizedBox(height: 10),
            Column(
              children: [
                for (final segment in send.segments)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 3),
                    child: Row(
                      children: [
                        Text(
                          '#${segment.index + 1}',
                          style: Theme.of(context).textTheme.labelSmall
                              ?.copyWith(fontFamily: 'monospace'),
                        ),
                        const SizedBox(width: 8),
                        BotStatusPill(
                          label: botSendStatusLabel(context, segment.status),
                          tone: botSendStatusTone(segment.status),
                        ),
                        if (segment.diagnostic case final diag?) ...[
                          const SizedBox(width: 8),
                          Expanded(
                            child: Text(
                              diag.message,
                              style: Theme.of(context).textTheme.bodySmall,
                            ),
                          ),
                        ],
                      ],
                    ),
                  ),
              ],
            ),
          ],
        ],
      ),
    );
  }
}
