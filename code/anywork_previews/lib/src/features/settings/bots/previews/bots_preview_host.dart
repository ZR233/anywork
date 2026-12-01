import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/bots/bots.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import 'bots_preview_fixtures.dart';

Widget botsPreviewHost(
  Widget Function(ValueChanged<String> record) builder, {
  required Object scenarioIdentity,
  Locale locale = const Locale('zh'),
  double textScale = 1.0,
}) => _BotsPreviewHost(
  builder: builder,
  scenarioIdentity: scenarioIdentity,
  locale: locale,
  textScale: textScale,
);

class _BotsPreviewHost extends StatefulWidget {
  const _BotsPreviewHost({
    required this.builder,
    required this.scenarioIdentity,
    required this.locale,
    required this.textScale,
  });

  final Widget Function(ValueChanged<String>) builder;
  final Object scenarioIdentity;
  final Locale locale;
  final double textScale;

  @override
  State<_BotsPreviewHost> createState() => _BotsPreviewHostState();
}

class _BotsPreviewHostState extends State<_BotsPreviewHost> {
  final GlobalKey<ScaffoldMessengerState> _messengerKey =
      GlobalKey<ScaffoldMessengerState>();

  void _record(String action) {
    final messenger = _messengerKey.currentState;
    if (messenger == null) return;
    messenger
      ..hideCurrentSnackBar()
      ..showSnackBar(
        SnackBar(content: Text(action), duration: const Duration(seconds: 2)),
      );
  }

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      debugShowCheckedModeBanner: false,
      scaffoldMessengerKey: _messengerKey,
      locale: widget.locale,
      theme: pureStudioTheme(locale: widget.locale),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context)
            .copyWith(textScaler: TextScaler.linear(widget.textScale)),
        child: ListTileTheme(
          data: Theme.of(context).listTileTheme,
          child: child!,
        ),
      ),
      home: Scaffold(
        body: KeyedSubtree(
          key: ValueKey<Object>(widget.scenarioIdentity),
          child: widget.builder(_record),
        ),
      ),
    );
  }
}

class BotsOverviewPreviewScenario extends StatefulWidget {
  const BotsOverviewPreviewScenario({
    super.key,
    required this.snapshot,
    required this.record,
    this.canOpenFeishu = true,
    this.onSelectBot,
  });

  final BotsStateSnapshot snapshot;
  final ValueChanged<String> record;
  final bool canOpenFeishu;
  final ValueChanged<String>? onSelectBot;

  @override
  State<BotsOverviewPreviewScenario> createState() =>
      _BotsOverviewPreviewScenarioState();
}

class _BotsOverviewPreviewScenarioState
    extends State<BotsOverviewPreviewScenario> {
  final _filter = TextEditingController();

  @override
  void dispose() {
    _filter.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return BotsOverviewView(
      snapshot: widget.snapshot,
      busy: false,
      canOpenFeishu: widget.canOpenFeishu,
      filterController: _filter,
      onFilterChanged: (_) => setState(() {}),
      onClearFilter: () {
        _filter.clear();
        setState(() {});
      },
      onAddBot: () => widget.record('add bot'),
      onStartScanSetup: () => widget.record('start scan setup'),
      onStartManualSetup: () => widget.record('start manual setup'),
      onSelectBot:
          widget.onSelectBot ?? (id) => widget.record('select bot: $id'),
      onRetryPending: (id) => widget.record('verify pending: $id'),
      onCancelRegistration: (id) => widget.record('cancel reg: $id'),
      onOpenRegistrationLink: (url) => widget.record('open browser'),
      onOpenRegistrationFeishu: (url) => widget.record('open feishu client'),
      onCopyRegistrationLink: (url) async => widget.record('copied link'),
    );
  }
}

class BotSetupPreviewScenario extends StatefulWidget {
  const BotSetupPreviewScenario({
    super.key,
    required this.initialManual,
    required this.modelConfigured,
    required this.record,
  });

  final bool initialManual;
  final bool modelConfigured;
  final ValueChanged<String> record;

  @override
  State<BotSetupPreviewScenario> createState() =>
      _BotSetupPreviewScenarioState();
}

class _BotSetupPreviewScenarioState extends State<BotSetupPreviewScenario> {
  late bool _manual = widget.initialManual;
  bool _riskAck = true;
  final _name = TextEditingController(text: '研发助手');
  final _appId = TextEditingController(text: 'cli_a782f9c4e1201');
  final _secret = TextEditingController();

  @override
  void dispose() {
    _name.dispose();
    _appId.dispose();
    _secret.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return BotSetupView(
      manualMode: _manual,
      onModeChanged: (v) => setState(() => _manual = v),
      busy: false,
      modelConfigured: widget.modelConfigured,
      nameController: _name,
      appIdController: _appId,
      secretController: _secret,
      riskAcknowledged: _riskAck,
      onRiskChanged: (v) => setState(() => _riskAck = v),
      onDraftChanged: () {},
      onStartScan: () => widget.record('start QR scan'),
      onSaveManual: () => widget.record('save manual bot'),
      onOpenConsole: () => widget.record('open Feishu console'),
      onBack: () => widget.record('back'),
      onCopy: (text) async => widget.record('copied ${text.length} chars'),
    );
  }
}

class BotDetailsPreviewScenario extends StatelessWidget {
  const BotDetailsPreviewScenario({
    super.key,
    required this.bot,
    required this.conversationPage,
    required this.record,
    this.onDelete,
    this.onBack,
  });

  final BotSnapshot bot;
  final BotConversationPage conversationPage;
  final ValueChanged<String> record;
  final Future<void> Function(BotSnapshot)? onDelete;
  final VoidCallback? onBack;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final modelText = bot.modelRoute == null
        ? '未配置模型'
        : '${bot.modelRoute!.modelId}${bot.modelRoute!.effort == null ? '' : ' · ${bot.modelRoute!.effort}'}';

    return BotDetailsView(
      bot: bot,
      projects: BotsPreviewFixtures.projects,
      conversationPage: conversationPage,
      conversationsLoading: false,
      conversationError: null,
      canOpenFeishu: true,
      busy: false,
      modelWidget: Row(
        children: [
          Expanded(
            child: InputDecorator(
              decoration: const InputDecoration(labelText: '模型'),
              child: Text(
                modelText,
                style: Theme.of(context).textTheme.bodyMedium,
              ),
            ),
          ),
          const SizedBox(width: 12),
          Icon(Icons.unfold_more, color: scheme.onSurfaceVariant),
        ],
      ),
      onBack: onBack ?? () => record('back'),
      onEdit: () => record('edit'),
      onDelete: onDelete ?? (bot) async => record('delete ${bot.id}'),
      onEnabled: (v) => record('enabled: $v'),
      onRetry: () => record('retry'),
      onTools: (v) => record('tools: $v'),
      onTrustUser: (id, trusted) => record('user $id: $trusted'),
      onClearPairingRequest: (id) => record('clear pairing: $id'),
      onTrustChat: (id, trusted) => record('chat $id: $trusted'),
      onLoadConversations: (cursor) => record('load conversations'),
      onOpenConversation: (c) => record('open chat ${c.chatId}'),
      onOpenPlatformTools: (id) => record('platform tools $id'),
      onOpenConsole: () => record('open console'),
      onOpenBot: () => record('open bot'),
      onOpenBotBrowser: () => record('open bot browser'),
      onCopy: (text) async => record('copied'),
    );
  }
}

/// 合成数据只提供环境；菜单、确认框、详情和列表全部来自生产 View。
class BotDeletePreviewScenario extends StatefulWidget {
  const BotDeletePreviewScenario({
    super.key,
    required this.record,
    this.lastBot = false,
  });

  final ValueChanged<String> record;
  final bool lastBot;

  @override
  State<BotDeletePreviewScenario> createState() =>
      _BotDeletePreviewScenarioState();
}

class _BotDeletePreviewScenarioState extends State<BotDeletePreviewScenario> {
  late List<BotSnapshot> _bots = widget.lastBot
      ? [BotsPreviewFixtures.healthyBot]
      : [...BotsPreviewFixtures.overviewSnapshot.bots];
  String? _selectedId = BotsPreviewFixtures.healthyBot.id;
  int _revision = 10;

  @override
  Widget build(BuildContext context) {
    final selected = _bots.where((bot) => bot.id == _selectedId).firstOrNull;
    if (selected != null) {
      return BotDetailsPreviewScenario(
        bot: selected,
        conversationPage: BotConversationPage(
          botId: selected.id,
          conversations: const [],
        ),
        record: widget.record,
        onBack: () => setState(() => _selectedId = null),
        onDelete: (confirmed) async {
          setState(() {
            _bots = _bots.where((bot) => bot.id != confirmed.id).toList();
            _revision++;
            _selectedId = null;
          });
        },
      );
    }
    return BotsOverviewPreviewScenario(
      snapshot: BotsStateSnapshot(
        revision: _revision,
        updatedAt: 1776000000,
        bots: _bots,
      ),
      record: widget.record,
      onSelectBot: (id) => setState(() => _selectedId = id),
    );
  }
}

class BotPlatformToolsPreviewScenario extends StatefulWidget {
  const BotPlatformToolsPreviewScenario({super.key, required this.record});

  final ValueChanged<String> record;

  @override
  State<BotPlatformToolsPreviewScenario> createState() =>
      _BotPlatformToolsPreviewScenarioState();
}

class _BotPlatformToolsPreviewScenarioState
    extends State<BotPlatformToolsPreviewScenario> {
  final _send = TextEditingController(
    text: '## 构建日报\n- 所有核心单测均已通过\n- 飞书长连接延迟 `42ms`',
  );

  @override
  void dispose() {
    _send.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return BotPlatformToolsView(
      bot: BotsPreviewFixtures.healthyBot,
      chatId: BotsPreviewFixtures.conversations.first.chatId,
      conversation: BotsPreviewFixtures.conversations.first,
      messagePage: BotsPreviewFixtures.messagePage,
      messagesLoading: false,
      messageError: null,
      latestSend: BotsPreviewFixtures.partialSendResult,
      sendController: _send,
      canOpenFeishu: true,
      busy: false,
      onBack: () => widget.record('back'),
      onRefreshMessages: () => widget.record('refresh messages'),
      onLoadMoreMessages: (cursor) => widget.record('load more $cursor'),
      onDraftChanged: (_) {},
      onSend: () => widget.record('send message'),
      onOpenConsole: () => widget.record('open console'),
      onOpenChat: () => widget.record('open chat'),
      onCopy: (text) async => widget.record('copied'),
    );
  }
}
