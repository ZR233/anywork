import '../../../../presentation/providers/bots_store.dart';

import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/routing/app_route.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/external_url_launcher.dart';
import '../../../../platform/feishu_app_links.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../shared/model_route_selector.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_agent_routes.dart';
import '../../settings_common.dart';
import '../../settings_scope.dart';
import '../../settings_section.dart';
import '../../settings_views.dart';
import '../feishu_setup_spec.dart';
import '../views/bot_details_view.dart';
import '../views/bot_platform_tools_view.dart';
import '../views/bot_setup_view.dart';
import '../views/bots_overview_view.dart';
import '../widgets/bot_editor_dialog.dart';

/// 飞书机器人设置连接层，将客户端状态和命令绑定到纯展示视图。
class BotsTab extends ConsumerStatefulWidget {
  const BotsTab({super.key, required this.tabIndex, this.botId, this.chatId});

  final int tabIndex;
  final String? botId;
  final String? chatId;

  @override
  ConsumerState<BotsTab> createState() => _BotsTabState();
}

class _BotsTabState extends ConsumerState<BotsTab> {
  String? _selectedBotId;
  String? _selectedChatId;
  bool _setupOpen = false;
  bool _manualSetup = false;
  bool _busy = false;
  String? _error;

  final _filter = TextEditingController();
  late final TextEditingController _name;
  late final TextEditingController _appId;
  late final TextEditingController _secret;
  late final TextEditingController _sendText;

  late final AnyworkClient _client;

  @override
  void initState() {
    super.initState();
    _client = ref.read(anyworkClientProvider);
    final draft = _client.botsCommands.setupDraft;
    _name = TextEditingController(text: draft.name);
    _appId = TextEditingController(text: draft.appId);
    _secret = TextEditingController();
    _selectedBotId = widget.botId;
    _selectedChatId = widget.chatId;
    if (widget.botId case final id?) {
      Future<void>.microtask(
        () => _runQuery(id, () => _client.botsQueries.listConversations(id)),
      );
    }
    _sendText = TextEditingController(
      text: _client.botsCommands.messageDraft(
        _selectedBotId ?? '',
        _selectedChatId ?? '',
      ),
    );
    if (widget.chatId != null && widget.botId != null) {
      Future<void>.microtask(
        () => _readMessages(widget.botId!, widget.chatId!),
      );
    }
  }

  @override
  void dispose() {
    _filter.dispose();
    _name.dispose();
    _appId.dispose();
    _secret.clear();
    _secret.dispose();
    _sendText.dispose();
    _client.botsCommands.clearSecret();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final visible =
        widget.botId != null ||
        ref.watch(settingsVisibleTabProvider) == widget.tabIndex;
    if (visible) ref.watch(settingsBotsDemand);
    final view = ref.watch(settingsBotsViewProvider);
    final canOpenFeishu =
        ref.watch(feishuClientAvailableProvider).asData?.value == true;
    final snapshot = view.snapshot ?? const BotsStateSnapshot.empty();
    final selected = _selectedBot(snapshot);
    final statusBanner = visible
        ? SettingsObservationStatus<BotsStateSnapshot>(
            sync: ref.watch(botsStoreProvider.select((state) => state.sync)),
          )
        : null;

    if (widget.botId != null && view.loaded && selected == null) {
      return SettingsPane(
        maxWidth: 860,
        header: SettingsHeader(
          title: context.l10n.settingsBotsTitle,
          subtitle: '',
          leading: BackButton(
            key: StudioDriverKeys.botsBack,
            onPressed: () => context.pop(),
          ),
        ),
        children: [
          Text(
            context.l10n.settingsBotsOperationFailed,
            key: const ValueKey('bot-destination-unavailable'),
          ),
        ],
      );
    }

    // 平台消息与测试发送子页
    if (selected != null && widget.chatId != null) {
      final chatId = widget.chatId!;
      final conversations =
          view.queries.selectedConversationBotId == selected.id
          ? view.queries.conversationPage?.conversations ??
                const <BotConversation>[]
          : const <BotConversation>[];
      final conversation = conversations
          .where((item) => item.chatId == chatId)
          .firstOrNull;
      final isSelectedMessage =
          view.queries.selectedMessageBotId == selected.id &&
          view.queries.selectedChatId == chatId;
      return BotPlatformToolsView(
        bot: selected,
        chatId: chatId,
        conversation: conversation,
        messagePage: isSelectedMessage ? view.queries.messagePage : null,
        messagesLoading: isSelectedMessage && view.queries.messagesLoading,
        messageError: isSelectedMessage ? view.queries.messageError : null,
        latestSend: view.sends.latestFor(selected.id, chatId),
        sendController: _sendText,
        canOpenFeishu: canOpenFeishu,
        busy: _busy,
        statusBanner: statusBanner,
        errorMessage: _error,
        onBack: () => context.pop(),
        onRefreshMessages: () => _readMessages(selected.id, chatId),
        onLoadMoreMessages: (cursor) =>
            _readMessages(selected.id, chatId, cursor: cursor),
        onDraftChanged: (value) {
          try {
            _client.botsCommands.updateMessageDraft(selected.id, chatId, value);
          } catch (_) {
            setState(() => _error = context.l10n.settingsBotsOperationFailed);
          }
        },
        onSend: () => _run(
          () => _client.botsCommands.sendMessage(
            botId: selected.id,
            chatId: chatId,
            text: _sendText.text,
          ),
        ),
        onOpenConsole: _openDeveloperConsole,
        onOpenChat: () =>
            _openBotLink(feishuChatAppLink(chatId, browser: !canOpenFeishu)),
      );
    }

    // 机器人详情页
    if (selected != null) {
      final isSelectedConv =
          view.queries.selectedConversationBotId == selected.id;
      return BotDetailsView(
        bot: selected,
        projects: view.projects,
        conversationPage: isSelectedConv ? view.queries.conversationPage : null,
        conversationsLoading:
            isSelectedConv && view.queries.conversationsLoading,
        conversationError: isSelectedConv
            ? view.queries.conversationError
            : null,
        canOpenFeishu: canOpenFeishu,
        busy: _busy,
        modelWidget: _buildModelWidget(selected),
        statusBanner: statusBanner,
        errorMessage: _error,
        onBack: () => context.pop(),
        onEdit: () => _editBot(selected, view.projects),
        onDelete: _deleteBot,
        onEnabled: (enabled) => _run(
          () => _client.botsCommands.setEnabled(
            botId: selected.id,
            expectedConfigRevision: selected.configRevision,
            enabled: enabled,
          ),
        ),
        onRetry: () => _run(
          () => _client.botsCommands.retryConnection(botId: selected.id),
        ),
        onTools: (enabled) => _run(
          () => _client.botsCommands.saveBot(
            botId: selected.id,
            expectedConfigRevision: selected.configRevision,
            name: selected.name,
            workspaceId: selected.workspaceId,
            appId: selected.appId,
            secret: const BotSecretPreserve(),
            enabled: selected.enabled,
            toolsEnabled: enabled,
          ),
        ),
        onTrustUser: (openId, trusted) => _run(
          () => _client.botsCommands.setTrustedUser(
            botId: selected.id,
            expectedConfigRevision: selected.configRevision,
            openId: openId,
            trusted: trusted,
          ),
        ),
        // 清理配对请求复用同一信任写入命令，只把当前信任值原样写回。
        // 信任值与配置 revision 取自同一次构建的 canonical 快照。
        onClearPairingRequest: (openId) => _run(
          () => _client.botsCommands.setTrustedUser(
            botId: selected.id,
            expectedConfigRevision: selected.configRevision,
            openId: openId,
            trusted: selected.trustedOpenIds.contains(openId),
          ),
        ),
        onTrustChat: (chatId, trusted) => _run(
          () => _client.botsCommands.setTrustedChat(
            botId: selected.id,
            expectedConfigRevision: selected.configRevision,
            chatId: chatId,
            trusted: trusted,
          ),
        ),
        onLoadConversations: (cursor) => _runQuery(
          selected.id,
          () => _client.botsQueries.listConversations(
            selected.id,
            cursor: cursor,
          ),
        ),
        onOpenConversation: (conversation) => _openBotLink(
          feishuChatAppLink(conversation.chatId, browser: !canOpenFeishu),
        ),
        onOpenPlatformTools: (chatId) => BotPlatformToolsRoute(
          botId: selected.id,
          chatId: chatId,
        ).push(context),
        onOpenConsole: _openDeveloperConsole,
        onOpenBot: () => _openBotLink(feishuBotAppLink(selected.appId)),
        onOpenBotBrowser: () =>
            _openBotLink(feishuBotAppLink(selected.appId, browser: true)),
      );
    }

    final registering = switch (snapshot.registration?.status) {
      BotRegistrationPreparing() ||
      BotRegistrationWaiting() ||
      BotRegistrationSlowDown() ||
      BotRegistrationCommitting() => true,
      _ => false,
    };

    // 添加机器人向导页
    if (_setupOpen && !registering) {
      return BotSetupView(
        manualMode: _manualSetup,
        onModeChanged: (manual) => setState(() => _manualSetup = manual),
        busy: _busy,
        modelConfigured: view.modelConfigured,
        nameController: _name,
        appIdController: _appId,
        secretController: _secret,
        riskAcknowledged: _client.botsCommands.setupDraft.riskAcknowledged,
        onRiskChanged: (value) {
          _client.botsCommands.updateSetupDraft(
            _client.botsCommands.setupDraft.copyWith(riskAcknowledged: value),
          );
          setState(() {});
        },
        onDraftChanged: _syncDraft,
        onStartScan: _startScan,
        onSaveManual: _saveManual,
        onOpenConsole: _openDeveloperConsole,
        onBack: () => setState(() {
          _setupOpen = false;
          _error = null;
        }),
        statusBanner: statusBanner,
        errorMessage: _error,
      );
    }

    // 机器人总览页
    return BotsOverviewView(
      snapshot: snapshot,
      busy: _busy,
      canOpenFeishu: canOpenFeishu,
      filterController: _filter,
      onFilterChanged: (_) => setState(() {}),
      onClearFilter: () {
        _filter.clear();
        setState(() {});
      },
      onAddBot: () => setState(() {
        _setupOpen = true;
        _manualSetup = false;
        _error = null;
      }),
      onStartScanSetup: () => setState(() {
        _setupOpen = true;
        _manualSetup = false;
        _error = null;
      }),
      onStartManualSetup: () => setState(() {
        _setupOpen = true;
        _manualSetup = true;
        _error = null;
      }),
      onSelectBot: (id) => BotDetailsRoute(botId: id).push(context),
      onRetryPending: (botId) =>
          _run(() => _client.botsCommands.retryConnection(botId: botId)),
      onCancelRegistration: (attemptId) => _run(
        () => _client.botsCommands.cancelRegistration(attemptId: attemptId),
      ),
      onOpenRegistrationLink: (url) => _openBotLink(safeExternalWebUrl(url)),
      onOpenRegistrationFeishu: (url) =>
          _openBotLink(feishuRegistrationAppLink(url)),
      onCopyRegistrationLink: (url) =>
          _run(() => Clipboard.setData(ClipboardData(text: url))),
      statusBanner: statusBanner,
      errorMessage: _error,
    );
  }

  BotSnapshot? _selectedBot(BotsStateSnapshot snapshot) {
    if (snapshot.bots.isEmpty) return null;
    final id = _selectedBotId;
    for (final bot in snapshot.bots) {
      if (bot.id == id) return bot;
    }
    return null;
  }

  void _syncDraft() {
    _client.botsCommands.updateSetupDraft(
      _client.botsCommands.setupDraft.copyWith(
        name: _name.text,
        workspaceId: '',
        appId: _appId.text,
      ),
    );
  }

  Future<void> _startScan() {
    _syncDraft();
    final draft = _client.botsCommands.setupDraft;
    return _run(() async {
      await _client.botsCommands.startRegistration(
        name: draft.name,
        workspaceId: draft.workspaceId,
      );
      if (!mounted) return;
      setState(() {
        _setupOpen = false;
        _selectedBotId = null;
      });
    });
  }

  Future<void> _saveManual() {
    _syncDraft();
    final draft = _client.botsCommands.setupDraft;
    final secret = BotSecretReplace(_secret.text);
    return _run(() async {
      final saved = await _client.botsCommands.saveBot(
        expectedConfigRevision: 0,
        name: draft.name,
        workspaceId: draft.workspaceId,
        appId: draft.appId,
        secret: secret,
      );
      _secret.clear();
      if (!mounted) return;
      setState(() => _setupOpen = false);
      final created = saved.bots
          .where((bot) => bot.appId == draft.appId)
          .firstOrNull;
      if (created != null) {
        await BotDetailsRoute(botId: created.id).push(context);
      }
    });
  }

  Widget _buildModelWidget(BotSnapshot bot) {
    final accounts = ref.watch(modelSelectionAccountsProvider);
    final options = buildModelSelectionOptions(accounts, type: ModelType.text);
    final route = bot.modelRoute;
    final selected = options
        .where(
          (option) =>
              option.accountId == route?.accountId &&
              option.modelId == route?.modelId,
        )
        .firstOrNull;
    Future<void> save(BotModelRoute next) => _run(
      () => _client.botsCommands.saveBot(
        botId: bot.id,
        expectedConfigRevision: bot.configRevision,
        name: bot.name,
        workspaceId: bot.workspaceId,
        appId: bot.appId,
        secret: const BotSecretPreserve(),
        enabled: bot.enabled,
        toolsEnabled: bot.toolsEnabled,
        modelRoute: next,
      ),
    );
    return AgentRouteView(
      // DropdownMenu owns transient selection text. Recreate it after a save
      // settles so failed writes also display the canonical bot route.
      key: ValueKey((bot.id, bot.configRevision, _busy)),
      role: 'bot-${bot.id}',
      selectedAccountId: route?.accountId ?? '',
      selectedModel: route?.modelId ?? '',
      selectedEffort: route?.effort,
      options: options,
      efforts: selected?.reasoningEfforts ?? const [],
      unresolvedLabel: selected == null
          ? context.l10n.statusModelRouteUnavailable
          : null,
      pending: _busy,
      onModelChanged: (option) => save(
        BotModelRoute(
          accountId: option.accountId,
          modelId: option.modelId,
          effort: ModelRouteQueries.effortAfterModelSelection(
            option.descriptor,
            route?.effort,
          ),
        ),
      ),
      onEffortChanged: (effort) => save(
        BotModelRoute(
          accountId: route!.accountId,
          modelId: route.modelId,
          effort: effort,
        ),
      ),
    );
  }

  Future<void> _editBot(BotSnapshot bot, List<StudioProject> projects) async {
    await showDialog<void>(
      context: context,
      builder: (_) => BotEditorDialog(
        bot: bot,
        projects: [
          for (final project in projects)
            if (!project.isStandalone) project,
        ],
        onSave: (edits) => _client.botsCommands.saveBot(
          botId: bot.id,
          expectedConfigRevision: bot.configRevision,
          name: edits.name,
          workspaceId: edits.workspaceId,
          appId: edits.appId,
          secret: edits.secret,
          enabled: bot.enabled,
          toolsEnabled: bot.toolsEnabled,
        ),
      ),
    );
  }

  Future<void> _deleteBot(BotSnapshot bot) async {
    if (_busy) return;
    final route = ModalRoute.of(context);
    setState(() {
      _busy = true;
      _error = null;
    });
    bool stillOnTarget() =>
        mounted &&
        route?.isCurrent != false &&
        _selectedBotId == bot.id &&
        widget.chatId == null;
    try {
      await _client.botsCommands.deleteBot(
        botId: bot.id,
        expectedConfigRevision: bot.configRevision,
      );
      if (!mounted || !stillOnTarget()) return;
      const SettingsRoute(section: SettingsSection.bots).go(context);
    } catch (error) {
      if (!mounted || !stillOnTarget()) return;
      setState(() {
        _error = error is StudioFailure
            ? error.message
            : context.l10n.settingsBotsOperationFailed;
      });
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _runQuery(String botId, Future<void> Function() action) async {
    try {
      await action();
    } catch (error) {
      if (!mounted ||
          _selectedBot(
                _client.bots.state.value ?? const BotsStateSnapshot.empty(),
              )?.id !=
              botId) {
        return;
      }
      setState(
        () => _error = error is StudioFailure
            ? error.message
            : context.l10n.settingsBotsOperationFailed,
      );
    }
  }

  void _readMessages(String botId, String chatId, {String? cursor}) {
    unawaited(
      _runQuery(
        botId,
        () => _client.botsQueries.readMessages(botId, chatId, cursor: cursor),
      ),
    );
  }

  /// 打开固定官方后台页面。失败只呈现可重试的本地化提示，不把底层
  /// 异常（可能包含 URL 或系统路径）抛进 UI 状态或日志。
  Future<void> _openDeveloperConsole() async {
    final safe = safeExternalWebUrl(feishuDeveloperConsoleUrl);
    if (safe == null) {
      if (!mounted) return;
      setState(() => _error = context.l10n.settingsBotsOpenConsoleFailed);
      return;
    }
    try {
      await ref.read(externalUrlLauncherProvider)(safe);
    } catch (_) {
      if (!mounted) return;
      setState(() => _error = context.l10n.settingsBotsOpenConsoleFailed);
    }
  }

  /// Dispatching an AppLink does not change registration or connection facts.
  Future<void> _openBotLink(String? url) async {
    if (url == null) {
      setState(() => _error = context.l10n.settingsBotsOpenLinkFailed);
      return;
    }
    try {
      await ref.read(externalUrlLauncherProvider)(url);
    } catch (_) {
      if (!mounted) return;
      setState(() => _error = context.l10n.settingsBotsOpenLinkFailed);
    }
  }

  Future<void> _run(Future<void> Function() action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await action();
    } catch (error) {
      if (!mounted) return;
      setState(() {
        _error = error is StudioFailure
            ? error.message
            : context.l10n.settingsBotsOperationFailed;
      });
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }
}

/// 路由页面，保留总览的滚动与搜索状态，同时给详情与消息子页提供完整窗口空间。
class BotDetailsPage extends StatelessWidget {
  const BotDetailsPage({super.key, required this.botId, this.chatId});

  final String botId;
  final String? chatId;

  @override
  Widget build(BuildContext context) => Scaffold(
    body: SafeArea(
      child: BotsTab(tabIndex: -1, botId: botId, chatId: chatId),
    ),
  );
}
