import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/widgets/studio_menu_button.dart';
import '../../settings_feedback.dart';
import '../../settings_layout.dart';
import '../feishu_setup_spec.dart';
import '../widgets/bot_delete_dialog.dart';
import '../widgets/bot_status_widgets.dart';

/// 飞书机器人详情页（纯展示视图）。
class BotDetailsView extends StatefulWidget {
  const BotDetailsView({
    super.key,
    required this.bot,
    required this.projects,
    required this.conversationPage,
    required this.conversationsLoading,
    required this.conversationError,
    required this.canOpenFeishu,
    required this.busy,
    required this.modelWidget,
    required this.onBack,
    required this.onEdit,
    required this.onDelete,
    required this.onEnabled,
    required this.onRetry,
    required this.onTools,
    required this.onTrustUser,
    required this.onClearPairingRequest,
    required this.onTrustChat,
    required this.onLoadConversations,
    required this.onOpenConversation,
    required this.onOpenPlatformTools,
    required this.onOpenConsole,
    required this.onOpenBot,
    required this.onOpenBotBrowser,
    this.onCopy,
    this.statusBanner,
    this.errorMessage,
    this.initiallyExpandAccess,
  });

  final BotSnapshot bot;
  final List<StudioProject> projects;
  final BotConversationPage? conversationPage;
  final bool conversationsLoading;
  final StudioFailure? conversationError;
  final bool canOpenFeishu;
  final bool busy;
  final Widget modelWidget;
  final VoidCallback onBack;
  final VoidCallback onEdit;
  final Future<void> Function(BotSnapshot bot) onDelete;
  final ValueChanged<bool> onEnabled;
  final VoidCallback onRetry;
  final ValueChanged<bool> onTools;
  final void Function(String openId, bool trusted) onTrustUser;
  final ValueChanged<String> onClearPairingRequest;
  final void Function(String chatId, bool trusted) onTrustChat;
  final ValueChanged<String?> onLoadConversations;
  final ValueChanged<BotConversation> onOpenConversation;
  final ValueChanged<String> onOpenPlatformTools;
  final VoidCallback onOpenConsole;
  final VoidCallback onOpenBot;
  final VoidCallback onOpenBotBrowser;
  final Future<void> Function(String text)? onCopy;
  final Widget? statusBanner;
  final String? errorMessage;
  final bool? initiallyExpandAccess;

  @override
  State<BotDetailsView> createState() => _BotDetailsViewState();
}

class _BotDetailsViewState extends State<BotDetailsView> {
  late bool _accessExpanded =
      widget.initiallyExpandAccess ?? widget.bot.pairing.isNotEmpty;
  bool _advancedExpanded = false;
  bool _confirmingDelete = false;

  Future<void> _delete() async {
    if (widget.busy || _confirmingDelete) return;
    // 后续重建不能把确认目标悄悄换成新的 revision 或另一个机器人。
    final bot = widget.bot;
    final route = ModalRoute.of(context);
    setState(() => _confirmingDelete = true);
    try {
      final confirmed = await showDialog<bool>(
        context: context,
        useRootNavigator: false,
        builder: (_) => BotDeleteDialog(name: bot.name),
      );
      if (confirmed != true ||
          !mounted ||
          widget.bot.id != bot.id ||
          route?.isCurrent == false) {
        return;
      }
      await widget.onDelete(bot);
    } finally {
      if (mounted) setState(() => _confirmingDelete = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final bot = widget.bot;
    final conversations =
        widget.conversationPage?.conversations ?? const <BotConversation>[];
    final showChecklist =
        (widget.conversationPage != null &&
            conversations.isEmpty &&
            widget.conversationPage!.nextCursor == null) ||
        (!bot.enabled && bot.trustedOpenIds.isEmpty && conversations.isEmpty);

    return SettingsPane(
      maxWidth: 920,
      header: SettingsHeader(
        title: bot.name,
        subtitle: '',
        leading: IconButton(
          key: StudioDriverKeys.botsBack,
          tooltip: MaterialLocalizations.of(context).backButtonTooltip,
          onPressed: widget.onBack,
          icon: const Icon(Icons.arrow_back),
        ),
        trailing: Wrap(
          spacing: 12,
          runSpacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            InkWell(
              borderRadius: BorderRadius.circular(StudioRadii.md),
              onTap: widget.busy ? null : () => widget.onEnabled(!bot.enabled),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    context.l10n.settingsBotsEnabled,
                    style: Theme.of(context).textTheme.labelLarge
                        ?.copyWith(color: context.colors.onSurfaceVariant),
                  ),
                  const SizedBox(width: 6),
                  Switch(
                    key: StudioDriverKeys.botsEnabled,
                    value: bot.enabled,
                    onChanged: widget.busy ? null : widget.onEnabled,
                  ),
                ],
              ),
            ),
            OutlinedButton.icon(
              key: StudioDriverKeys.botsEdit,
              onPressed: widget.busy ? null : widget.onEdit,
              icon: const Icon(Icons.tune_outlined, size: 17),
              label: Text(context.l10n.settingsBotsEdit),
            ),
            StudioMenuButton.icon(
              buttonKey: StudioDriverKeys.botsMore,
              tooltip: context.l10n.sessionMoreActionsTooltip,
              enabled: !widget.busy && !_confirmingDelete,
              icon: const Icon(Icons.more_horiz),
              menuChildren: [
                MenuItemButton(
                  key: StudioDriverKeys.botsDelete,
                  onPressed: widget.busy || _confirmingDelete ? null : _delete,
                  style: MenuItemButton.styleFrom(
                    foregroundColor: Theme.of(context).colorScheme.error,
                  ),
                  leadingIcon: const Icon(Icons.delete_outline),
                  child: Text(context.l10n.botsDeleteConfig),
                ),
              ],
            ),
          ],
        ),
      ),
      children: [
        if (widget.statusBanner != null) ...[
          widget.statusBanner!,
          const SizedBox(height: 12),
        ],
        if (widget.errorMessage case final error?) ...[
          SettingsInlineError(message: error),
          const SizedBox(height: 14),
        ],
        _buildHeroCard(context, bot),
        if (bot.connection case BotConnectionFailed(
          :final message,
          :final platformCode,
        )) ...[
          const SizedBox(height: 14),
          _buildConnectionErrorCard(context, message, platformCode),
        ],
        // 已发布的机器人安全诊断（如配对清理未完成）单独呈现，不被连接状态覆盖。
        if (bot.diagnostic case final diagnostic?) ...[
          const SizedBox(height: 14),
          SettingsInlineError(
            key: StudioDriverKeys.botsDiagnostic(bot.id),
            message: diagnostic.message,
          ),
        ],
        if (bot.pairing.isNotEmpty) ...[
          const SizedBox(height: 16),
          _buildPairingCard(context, bot),
        ],
        if (showChecklist) ...[
          const SizedBox(height: 16),
          _buildSetupChecklist(context, bot),
        ],
        const SizedBox(height: 16),
        BotSectionCard(
          title: context.l10n.botsModelTitle,
          icon: Icons.auto_awesome_outlined,
          child: widget.modelWidget,
        ),
        const SizedBox(height: 16),
        _buildConversationsCard(context, bot, conversations),
        const SizedBox(height: 16),
        _buildAccessControlCard(context, bot),
        const SizedBox(height: 16),
        _buildAdvancedCard(context, bot),
      ],
    );
  }

  Widget _buildHeroCard(BuildContext context, BotSnapshot bot) {
    final scheme = Theme.of(context).colorScheme;
    return BotSurfaceCard(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.center,
            children: [
              BotAvatar(connection: bot.connection, size: 50),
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
                        BotStatusPill(
                          label: botConnectionLabel(context, bot.connection),
                          tone: botConnectionTone(bot.connection),
                          showDot: true,
                        ),
                        BotStatusPill(
                          label: botCredentialLabel(context, bot.credential),
                          tone: botCredentialTone(bot.credential),
                          icon:
                              bot.credential == BotCredentialAvailability.stored
                              ? Icons.verified_outlined
                              : Icons.key_outlined,
                        ),
                        BotStatusPill(
                          label: context.l10n.botsPlatformFeishuChina,
                          tone: StudioTone.neutral,
                        ),
                      ],
                    ),
                    const SizedBox(height: 8),
                    Wrap(
                      spacing: 10,
                      runSpacing: 4,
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
            ],
          ),
          const SizedBox(height: 16),
          Divider(
            height: 1,
            color: scheme.outlineVariant.withValues(alpha: 0.45),
          ),
          const SizedBox(height: 14),
          Wrap(
            spacing: 10,
            runSpacing: 10,
            children: [
              if (widget.canOpenFeishu)
                FilledButton.tonalIcon(
                  key: StudioDriverKeys.botsOpenChat,
                  onPressed: widget.busy ? null : widget.onOpenBot,
                  icon: const Icon(Icons.chat_bubble_outline, size: 17),
                  label: Text(context.l10n.settingsBotsOpenChat),
                ),
              OutlinedButton.icon(
                key: StudioDriverKeys.botsOpenChatBrowser,
                onPressed: widget.busy ? null : widget.onOpenBotBrowser,
                icon: const Icon(Icons.language, size: 17),
                label: Text(context.l10n.settingsBotsOpenChatBrowser),
              ),
              TextButton.icon(
                key: StudioDriverKeys.botsRetry,
                onPressed: widget.busy ? null : widget.onRetry,
                icon: const Icon(Icons.refresh, size: 17),
                label: Text(context.l10n.settingsBotsRetryConnection),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _buildConnectionErrorCard(
    BuildContext context,
    String message,
    String? platformCode,
  ) {
    final isPolicyDenied = platformCode == '21001';
    final fg = StudioTone.error.foreground(context);
    return BotSurfaceCard(
      tone: StudioTone.error,
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Icon(Icons.error_outline, size: 18, color: fg),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      isPolicyDenied
                          ? context.l10n.settingsBotsPolicyDenied
                          : message,
                      style: Theme.of(context).textTheme.bodyMedium
                          ?.copyWith(color: fg, fontWeight: FontWeight.w600),
                    ),
                    if (isPolicyDenied) ...[
                      const SizedBox(height: 4),
                      Text(
                        context.l10n.settingsBotsPolicyDeniedHint,
                        style: Theme.of(context).textTheme.bodySmall
                            ?.copyWith(color: fg.withValues(alpha: 0.9)),
                      ),
                    ],
                  ],
                ),
              ),
              if (platformCode != null) ...[
                const SizedBox(width: 10),
                BotStatusPill(
                  label: context.l10n.settingsBotsPlatformCode(platformCode),
                  tone: StudioTone.error,
                  monospace: true,
                ),
              ],
            ],
          ),
          if (isPolicyDenied) ...[
            const SizedBox(height: 12),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: [
                OutlinedButton.icon(
                  onPressed: widget.onOpenConsole,
                  icon: const Icon(Icons.open_in_new, size: 16),
                  label: Text(context.l10n.settingsBotsOpenConsole),
                ),
              ],
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildPairingCard(BuildContext context, BotSnapshot bot) {
    final scheme = Theme.of(context).colorScheme;
    return BotSectionCard(
      title: context.l10n.botsPairingTitle,
      icon: Icons.person_add_alt_1_outlined,
      tone: StudioTone.warning,
      badge: BotStatusPill(
        label: '${bot.pairing.length}',
        tone: StudioTone.warning,
      ),
      trailing: Text(
        context.l10n.botsPairingResendNote,
        style: Theme.of(context).textTheme.labelSmall
            ?.copyWith(color: StudioTone.warning.foreground(context)),
      ),
      child: Column(
        children: [
          for (var i = 0; i < bot.pairing.length; i++) ...[
            if (i > 0)
              Divider(
                height: 18,
                color: scheme.outlineVariant.withValues(alpha: 0.45),
              ),
            _PairingRequestRow(
              pairing: bot.pairing[i],
              busy: widget.busy,
              onApprove: () => widget.onTrustUser(bot.pairing[i].openId, true),
              onDismiss: () =>
                  widget.onClearPairingRequest(bot.pairing[i].openId),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildSetupChecklist(BuildContext context, BotSnapshot bot) {
    final connected = bot.connection is BotConnectionConnected;
    return BotSectionCard(
      title: context.l10n.botsChecklistTitle,
      icon: Icons.checklist_rounded,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _ChecklistStepRow(
            number: 1,
            completed: connected,
            label: context.l10n.botsChecklistStep1,
          ),
          const SizedBox(height: 10),
          _ChecklistStepRow(
            number: 2,
            completed: false,
            label: context.l10n.botsChecklistStep2,
            trailing: Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                BotCopyButton(
                  textToCopy: feishuRequiredEvent,
                  label: context.l10n.botsCopyEventName,
                  onCopy: widget.onCopy,
                  compact: true,
                  outlined: true,
                ),
                BotCopyButton(
                  textToCopy: feishuBatchPermissionsJson,
                  label: context.l10n.botsCopyPermissionsJson,
                  onCopy: widget.onCopy,
                  compact: true,
                ),
                TextButton.icon(
                  style: const ButtonStyle(
                    visualDensity: VisualDensity.compact,
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                  ),
                  onPressed: widget.onOpenConsole,
                  icon: const Icon(Icons.open_in_new, size: 15),
                  label: Text(context.l10n.settingsBotsOpenConsole),
                ),
              ],
            ),
          ),
          const SizedBox(height: 10),
          _ChecklistStepRow(
            number: 3,
            completed: false,
            label: context.l10n.botsChecklistStep3,
          ),
        ],
      ),
    );
  }

  Widget _buildConversationsCard(
    BuildContext context,
    BotSnapshot bot,
    List<BotConversation> conversations,
  ) {
    final scheme = Theme.of(context).colorScheme;
    return BotSectionCard(
      title: context.l10n.settingsBotsConversations,
      icon: Icons.forum_outlined,
      trailing: TextButton.icon(
        key: StudioDriverKeys.botsRefreshConversations,
        onPressed: widget.busy ? null : () => widget.onLoadConversations(null),
        icon: const Icon(Icons.refresh, size: 16),
        label: Text(context.l10n.settingsBotsRefreshConversations),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (widget.conversationError case final error?) ...[
            SettingsInlineError(message: error.message),
            const SizedBox(height: 10),
          ],
          if (widget.conversationsLoading) ...[
            const LinearProgressIndicator(),
            const SizedBox(height: 10),
          ],
          if (conversations.isEmpty && !widget.conversationsLoading)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Text(
                context.l10n.botsEmptyConversations,
                style: Theme.of(context).textTheme.bodySmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              ),
            )
          else
            Column(
              children: [
                for (var i = 0; i < conversations.length; i++) ...[
                  if (i > 0)
                    Divider(
                      height: 1,
                      color: scheme.outlineVariant.withValues(alpha: 0.4),
                    ),
                  _ConversationRow(
                    conversation: conversations[i],
                    authorizedGroup: bot.trustedChatIds.contains(
                      conversations[i].chatId,
                    ),
                    busy: widget.busy,
                    onTap: () => widget.onOpenConversation(conversations[i]),
                    onPlatformTools: () =>
                        widget.onOpenPlatformTools(conversations[i].chatId),
                    onToggleTrustGroup: (trusted) =>
                        widget.onTrustChat(conversations[i].chatId, trusted),
                  ),
                ],
              ],
            ),
          if (widget.conversationPage?.nextCursor case final cursor?) ...[
            const SizedBox(height: 10),
            Align(
              alignment: Alignment.centerLeft,
              child: TextButton(
                key: StudioDriverKeys.botsNextConversations,
                onPressed: widget.busy || widget.conversationsLoading
                    ? null
                    : () => widget.onLoadConversations(cursor),
                child: Text(context.l10n.settingsBotsNextPage),
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildAccessControlCard(BuildContext context, BotSnapshot bot) {
    final scheme = Theme.of(context).colorScheme;
    final usersColumn = _AccessColumn(
      title: context.l10n.settingsBotsTrustedUsers,
      count: bot.trustedOpenIds.length,
      icon: Icons.person_outline,
      emptyText: context.l10n.settingsBotsNoTrustedUsers,
      items: bot.trustedOpenIds,
      busy: widget.busy,
      onRevoke: (openId) => widget.onTrustUser(openId, false),
    );
    final groupsColumn = _AccessColumn(
      title: context.l10n.settingsBotsTrustedChats,
      count: bot.trustedChatIds.length,
      icon: Icons.groups_outlined,
      emptyText: context.l10n.settingsBotsNoTrustedChats,
      items: bot.trustedChatIds,
      busy: widget.busy,
      onRevoke: (chatId) => widget.onTrustChat(chatId, false),
    );

    return BotSurfaceCard(
      padding: EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(16),
            onTap: () => setState(() => _accessExpanded = !_accessExpanded),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 16),
              child: Row(
                children: [
                  Icon(
                    Icons.admin_panel_settings_outlined,
                    size: 18,
                    color: scheme.onSurface,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Wrap(
                      spacing: 8,
                      runSpacing: 6,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        Text(
                          context.l10n.botsAccessTitle,
                          style: Theme.of(context).textTheme.titleSmall
                              ?.copyWith(fontWeight: FontWeight.w600),
                        ),
                        BotStatusPill(
                          label:
                              '${context.l10n.settingsBotsTrustedUsers} ${bot.trustedOpenIds.length}',
                          tone: StudioTone.neutral,
                        ),
                        BotStatusPill(
                          label:
                              '${context.l10n.settingsBotsTrustedChats} ${bot.trustedChatIds.length}',
                          tone: StudioTone.neutral,
                        ),
                      ],
                    ),
                  ),
                  Icon(
                    _accessExpanded ? Icons.expand_less : Icons.expand_more,
                    size: 20,
                    color: scheme.onSurfaceVariant,
                  ),
                ],
              ),
            ),
          ),
          if (_accessExpanded) ...[
            Divider(
              height: 1,
              color: scheme.outlineVariant.withValues(alpha: 0.45),
            ),
            Padding(
              padding: const EdgeInsets.all(20),
              child: LayoutBuilder(
                builder: (context, constraints) {
                  if (constraints.maxWidth < 600) {
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        usersColumn,
                        const SizedBox(height: 16),
                        groupsColumn,
                      ],
                    );
                  }
                  return Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Expanded(child: usersColumn),
                      const SizedBox(width: 20),
                      Expanded(child: groupsColumn),
                    ],
                  );
                },
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildAdvancedCard(BuildContext context, BotSnapshot bot) {
    final scheme = Theme.of(context).colorScheme;
    final projectName = _resolveProjectName(context, bot.workspaceId);

    return BotSurfaceCard(
      padding: EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          InkWell(
            borderRadius: BorderRadius.circular(16),
            onTap: () => setState(() => _advancedExpanded = !_advancedExpanded),
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 16),
              child: Row(
                children: [
                  Icon(
                    Icons.settings_outlined,
                    size: 18,
                    color: scheme.onSurface,
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      context.l10n.botsConnectionSettings,
                      style: Theme.of(context).textTheme.titleSmall
                          ?.copyWith(fontWeight: FontWeight.w600),
                    ),
                  ),
                  Icon(
                    _advancedExpanded ? Icons.expand_less : Icons.expand_more,
                    size: 20,
                    color: scheme.onSurfaceVariant,
                  ),
                ],
              ),
            ),
          ),
          if (_advancedExpanded) ...[
            Divider(
              height: 1,
              color: scheme.outlineVariant.withValues(alpha: 0.45),
            ),
            Padding(
              padding: const EdgeInsets.all(20),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  BotCopyableFactRow(
                    label: context.l10n.settingsBotsAppId,
                    value: bot.appId,
                    onCopy: widget.onCopy,
                  ),
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 6),
                    child: Wrap(
                      spacing: 12,
                      runSpacing: 6,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: [
                        SizedBox(
                          width: 112,
                          child: Text(
                            context.l10n.botsCredentialLabel,
                            style: Theme.of(context).textTheme.bodySmall
                                ?.copyWith(
                                  color: scheme.onSurfaceVariant,
                                  fontWeight: FontWeight.w500,
                                ),
                          ),
                        ),
                        BotStatusPill(
                          label: botCredentialLabel(context, bot.credential),
                          tone: botCredentialTone(bot.credential),
                        ),
                      ],
                    ),
                  ),
                  BotCopyableFactRow(
                    label: context.l10n.settingsBotsProject,
                    value: projectName,
                    monospace: false,
                    onCopy: widget.onCopy,
                  ),
                  BotCopyableFactRow(
                    label: context.l10n.botsWorkspace,
                    value: bot.workspacePath,
                    onCopy: widget.onCopy,
                  ),
                  const SizedBox(height: 8),
                  SwitchListTile(
                    contentPadding: EdgeInsets.zero,
                    secondary: const Icon(Icons.build_outlined, size: 19),
                    title: Text(context.l10n.settingsBotsTools),
                    value: bot.toolsEnabled,
                    onChanged: widget.busy ? null : widget.onTools,
                  ),
                  const SizedBox(height: 12),
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      OutlinedButton.icon(
                        onPressed: widget.onOpenConsole,
                        icon: const Icon(Icons.open_in_new, size: 16),
                        label: Text(context.l10n.settingsBotsOpenConsole),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }

  String _resolveProjectName(BuildContext context, String workspaceId) {
    if (workspaceId.isEmpty) return context.l10n.settingsBotsNoProject;
    for (final project in widget.projects) {
      if (project.id == workspaceId) return project.name;
    }
    return workspaceId;
  }
}

class _PairingRequestRow extends StatelessWidget {
  const _PairingRequestRow({
    required this.pairing,
    required this.busy,
    required this.onApprove,
    required this.onDismiss,
  });

  final BotPairingRequest pairing;
  final bool busy;
  final VoidCallback onApprove;
  final VoidCallback onDismiss;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                pairing.displayName ?? pairing.openId,
                overflow: TextOverflow.ellipsis,
                style: Theme.of(context).textTheme.bodyMedium
                    ?.copyWith(fontWeight: FontWeight.w600),
              ),
              if (pairing.displayName != null) ...[
                const SizedBox(height: 2),
                Text(
                  pairing.openId,
                  overflow: TextOverflow.ellipsis,
                  style: Theme.of(context).textTheme.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                    fontFamily: 'monospace',
                  ),
                ),
              ],
            ],
          ),
        ),
        const SizedBox(width: 12),
        Wrap(
          spacing: 8,
          runSpacing: 6,
          children: [
            FilledButton.tonal(
              key: StudioDriverKeys.botsApproveUser(pairing.openId),
              onPressed: busy ? null : onApprove,
              child: Text(context.l10n.settingsBotsApprove),
            ),
            Tooltip(
              message: context.l10n.settingsBotsClearPairingHint,
              child: TextButton(
                key: StudioDriverKeys.botsClearPairing(pairing.openId),
                onPressed: busy ? null : onDismiss,
                child: Text(context.l10n.settingsBotsClearPairing),
              ),
            ),
          ],
        ),
      ],
    );
  }
}

class _ChecklistStepRow extends StatelessWidget {
  const _ChecklistStepRow({
    required this.number,
    required this.completed,
    required this.label,
    this.trailing,
  });

  final int number;
  final bool completed;
  final String label;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Row(
          children: [
            BotStepBadge(number: number, completed: completed),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                label,
                style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                  color: completed ? scheme.onSurfaceVariant : scheme.onSurface,
                  decoration: completed ? TextDecoration.lineThrough : null,
                ),
              ),
            ),
          ],
        ),
        if (trailing != null) ...[
          const SizedBox(height: 8),
          Padding(padding: const EdgeInsets.only(left: 34), child: trailing!),
        ],
      ],
    );
  }
}

class _ConversationRow extends StatelessWidget {
  const _ConversationRow({
    required this.conversation,
    required this.authorizedGroup,
    required this.busy,
    required this.onTap,
    required this.onPlatformTools,
    required this.onToggleTrustGroup,
  });

  final BotConversation conversation;
  final bool authorizedGroup;
  final bool busy;
  final VoidCallback onTap;
  final VoidCallback onPlatformTools;
  final ValueChanged<bool> onToggleTrustGroup;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final isGroup = conversation.kind == BotConversationKind.group;
    final sourceLabel = switch (conversation.source) {
      BotConversationSource.remoteGroup => context.l10n.settingsBotsSourceGroup,
      BotConversationSource.observedDirect =>
        context.l10n.settingsBotsSourceDirect,
    };

    return InkWell(
      key: StudioDriverKeys.botsConversation(conversation.chatId),
      borderRadius: BorderRadius.circular(10),
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 10),
        child: Row(
          children: [
            Container(
              width: 36,
              height: 36,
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
                        conversation.name ?? sourceLabel,
                        overflow: TextOverflow.ellipsis,
                        style: Theme.of(context).textTheme.bodyMedium
                            ?.copyWith(fontWeight: FontWeight.w500),
                      ),
                      if (isGroup && authorizedGroup)
                        BotStatusPill(
                          label: context.l10n.botsGroupAuthorizedBadge,
                          tone: StudioTone.success,
                        ),
                    ],
                  ),
                  const SizedBox(height: 2),
                  Text(
                    conversation.lastObservedAt == null
                        ? sourceLabel
                        : '$sourceLabel · ${botActivityLabel(context, conversation.lastObservedAt!)}',
                    style: Theme.of(context).textTheme.bodySmall
                        ?.copyWith(color: scheme.onSurfaceVariant),
                  ),
                ],
              ),
            ),
            StudioMenuButton.icon(
              buttonKey: StudioDriverKeys.botsConversationActions(
                conversation.chatId,
              ),
              tooltip: MaterialLocalizations.of(context).showMenuTooltip,
              enabled: !busy,
              icon: const Icon(Icons.more_vert, size: 19),
              menuChildren: [
                MenuItemButton(
                  onPressed: onPlatformTools,
                  child: Text(context.l10n.botsPlatformTools),
                ),
                if (isGroup)
                  MenuItemButton(
                    onPressed: () => onToggleTrustGroup(!authorizedGroup),
                    child: Text(
                      authorizedGroup
                          ? context.l10n.settingsBotsRevoke
                          : context.l10n.settingsBotsApproveGroup,
                    ),
                  ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _AccessColumn extends StatelessWidget {
  const _AccessColumn({
    required this.title,
    required this.count,
    required this.icon,
    required this.emptyText,
    required this.items,
    required this.busy,
    required this.onRevoke,
  });

  final String title;
  final int count;
  final IconData icon;
  final String emptyText;
  final List<String> items;
  final bool busy;
  final ValueChanged<String> onRevoke;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLowest,
        borderRadius: BorderRadius.circular(12),
        border: Border.all(
          color: scheme.outlineVariant.withValues(alpha: 0.42),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                Icon(icon, size: 16, color: scheme.onSurfaceVariant),
                const SizedBox(width: 6),
                Expanded(
                  child: Text(
                    title,
                    style: Theme.of(context).textTheme.labelLarge
                        ?.copyWith(fontWeight: FontWeight.w600),
                  ),
                ),
                BotStatusPill(label: '$count', tone: StudioTone.neutral),
              ],
            ),
            const SizedBox(height: 10),
            if (items.isEmpty)
              Text(
                emptyText,
                style: Theme.of(context).textTheme.bodySmall
                    ?.copyWith(color: scheme.onSurfaceVariant),
              )
            else
              Column(
                children: [
                  for (var i = 0; i < items.length; i++) ...[
                    if (i > 0)
                      Divider(
                        height: 12,
                        color: scheme.outlineVariant.withValues(alpha: 0.35),
                      ),
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            items[i],
                            overflow: TextOverflow.ellipsis,
                            style: Theme.of(context).textTheme.bodySmall
                                ?.copyWith(fontFamily: 'monospace'),
                          ),
                        ),
                        const SizedBox(width: 8),
                        TextButton(
                          style: const ButtonStyle(
                            visualDensity: VisualDensity.compact,
                            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                          ),
                          onPressed: busy ? null : () => onRevoke(items[i]),
                          child: Text(context.l10n.settingsBotsRevoke),
                        ),
                      ],
                    ),
                  ],
                ],
              ),
          ],
        ),
      ),
    );
  }
}
