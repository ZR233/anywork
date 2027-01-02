import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';

import '../domain/models/cost_ledger.dart';

import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/account_usage.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/acp_ports.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter/foundation.dart';

import 'package:anywork_client/desktop_files.dart';

import '../domain/speech.dart';
import '../domain/timeline_file_download.dart';
import '../platform/error_log.dart';
import '../presentation/view_models/timeline_session_owner.dart';
import 'studio_startup_host.dart';

/// The application composition root is the only place that knows both the
/// transport implementation and the SDK-only Client.
class AppGraph {
  AppGraph({
    required this.scope,
    required this.closeLifecycleRoot,
    required StudioTransport transport,
    ObservationTransport? observationTransport,
    required StatisticsFeedPort statisticsFeed,
    required AgentStatisticsPort agentStatistics,
    CostLedgerPort? costLedger,
    String? clientId,
    StudioUpdateApi? updateApi,
    bool updatesEnabled = false,
    AccountFeedPort? accountFeed,
    AccountConfigurationPort? accountConfiguration,
    AccountModelsPort? accountModels,
    AccountUsagePort? accountUsage,
    AcpPort? acpPort,
    AcpBusinessPort? acpBusinessPort,
    this.fileDownloads,
    this.speech,
    this.desktopFiles,
    StudioStartupHost? startupHost,
  }) : startupHost = startupHost ?? ImmediateStudioStartupHost() {
    this.costLedger =
        costLedger ??
        (transport is CostLedgerPort ? transport as CostLedgerPort : null);
    uiResources = scope.child('ui');
    final instanceId = clientId ?? 'app-${identityHashCode(this)}';
    final mutations = MutationBoard(clientId: instanceId);
    final settingsWrites = SettingsWriteCoordinator();
    accountDomains = AccountDomainResources(
      scope: scope.child('accounts'),
      feed: accountFeed ?? transport as AccountFeedPort,
      configuration:
          accountConfiguration ?? transport as AccountConfigurationPort,
      modelPort: accountModels ?? transport as AccountModelsPort,
      usagePort: accountUsage ?? transport as AccountUsagePort,
      acpPort: acpPort ?? transport as AcpPort,
      coordinator: settingsWrites,
      mutations: mutations,
      owner: instanceId,
    );
    final clientScope = scope.child('client');
    final observationPort =
        observationTransport ??
        (transport is ObservationTransport
            ? transport as ObservationTransport
            : null);
    final observationClient = observationPort != null
        ? composeObservationClient(
            bindings: createStudioObservationBindings(),
            transport: observationPort,
            scope: clientScope.child('observations'),
            owner: instanceId,
          )
        : null;
    client = AnyworkClient(
      scope: clientScope,
      observations: observationClient,
      transport: transport,
      clientId: instanceId,
      mutationBoard: mutations,
      settingsWrites: settingsWrites,
      accountDomains: accountDomains,
      acpBusinessPort: acpBusinessPort,
      updateApi: updateApi,
      updatesEnabled: updatesEnabled,
    );
    accountDomains.onSettings = client.acceptSettingsSnapshot;
    accountDomains.attachDirectoryDemand(
      () => _ModelDirectoryDemand(client.channels.observeModelCatalog()),
    );
    statisticsRepository = createStatisticsRepository(
      feed: statisticsFeed,
      owner: client.clientId,
    );
    agentStatisticsRepository = createAgentStatisticsRepository(
      port: agentStatistics,
      owner: client.clientId,
      observations: observationClient,
    );
    client.updates.attach();
    timeline = TimelineSessionOwner(client: client);
    _conversationObservation = client.conversations.visibleThreadId.watch(
      _observeVisibleConversation,
    );
    _observeVisibleConversation(client.conversations.visibleThreadId.value);
    final selection = client.selection.source.watchLatest((_) {
      _syncVisibleConversation();
    });
    _selectionObservation = selection.observation;
  }

  final ClientScope scope;
  final Future<CloseReport> Function(ClientCloseBudget budget)
  closeLifecycleRoot;
  late final ClientScope uiResources;
  late final CostLedgerPort? costLedger;
  final StudioStartupHost startupHost;
  final DesktopFiles? desktopFiles;
  final SpeechPort? speech;
  final TimelineFileDownloadStart Function(String threadId)? fileDownloads;
  ValueListenable<StudioStartupPhase> get startupProgress =>
      startupHost.progress;
  ValueListenable<StartupRecoveryReport?> get startupRecovery =>
      startupHost.recovery;
  void dismissStartupRecovery() => startupHost.dismissRecovery();

  /// Client publishes success/failure before this application-level handler
  /// records diagnostics. A route never owns a separate startup Future or flag.
  Future<void> initialize() => client
      .bootstrap()
      .then((_) {
        unawaited(client.directoryCommands.detectComputerUse(automatic: true));
      })
      .catchError((Object error, StackTrace stack) {
        recordDartError(
          error,
          stack,
          stage: 'bootstrap',
          correlationId: client.bootstrapState.value.failure?.correlationId,
        );
      });

  Future<void> retryStartup() {
    startupHost.prepareRetry();
    return initialize();
  }

  late final AnyworkClient client;
  late final StatisticsRepository statisticsRepository;
  late final AgentStatisticsRepository agentStatisticsRepository;
  late final TimelineSessionOwner timeline;
  late final AccountDomainResources accountDomains;
  AccountsRepository get accounts => accountDomains.accounts;
  ModelsRepository get models => accountDomains.models;
  AccountUsageRepository get accountUsage => accountDomains.usage;
  AcpService get acp => accountDomains.acp;
  Observation? _selectionObservation;
  Observation? _conversationObservation;
  Observation? _workspaceObservation;
  DirectoryObservation<ThreadMetadataFrame>? _backendDemand;
  ClientScope? _conversationMembers;
  String? _conversationMembersSessionId;
  Observation? _backendObservation;
  String? _backendThreadId;
  bool _conversationPageVisible = false;
  String? _routeThreadId;
  bool _hostVisible = true;
  bool _closed = false;
  Future<CloseReport>? _closing;

  /// Navigation, not a selected ID or a mounted offstage route, owns demand.
  /// Bot routes supply their own target; the studio follows canonical selection.
  void setConversationPageVisible(bool visible, {String? threadId}) {
    if (_closed) return;
    _conversationPageVisible = visible;
    _routeThreadId = threadId;
    _syncVisibleConversation();
  }

  /// Losing focus alone does not hide the conversation; minimizing does.
  void setHostVisible(bool visible) {
    if (_closed || _hostVisible == visible) return;
    _hostVisible = visible;
    _syncVisibleConversation();
  }

  String? get _conversationTarget {
    if (_closed || !_conversationPageVisible || !_hostVisible) return null;
    final selection = client.selection.state;
    return _routeThreadId ??
        (selection.needsOpen ? null : selection.selectedThreadId);
  }

  void _observeVisibleConversation(String? id) {
    _workspaceObservation?.cancel();
    _workspaceObservation = null;
    timeline.select(id);
    if (_closed ||
        id == null ||
        client.conversations.visibleThreadId.value != id) {
      return;
    }
    final session = client.conversations.existingSession(id)!;
    void admitDraft() {
      if (_conversationTarget == id &&
          session.state.workspace != null &&
          client.drafts.existingComposer(id) == null) {
        _syncVisibleConversation();
      }
    }

    _workspaceObservation = session.source.watch((_) => admitDraft());
    admitDraft();
  }

  void _syncVisibleConversation() {
    if (_closed) return;
    final target = _conversationTarget;
    final conversations = client.conversations;
    if (_backendThreadId != target) {
      // Backend discovery is part of visible-selection latency. Capture the
      // intent before its asynchronous directory demand, including a cache miss.
      timeline.noteVisibleSelection(target);
      _releaseBackendDemand();
      if (target != null) {
        _backendThreadId = target;
        final demand = client.threadDirectory.observeThread(target);
        _backendDemand = demand;
        _backendObservation = demand.state.watch((_) {
          if (_conversationTarget == target) _syncVisibleConversation();
        });
      }
    }
    final metadata = _backendDemand?.state.value;
    final destination = metadata?.frame?.row;
    final sessionId = target == null ? null : destination?.sessionId;
    if ((target == null || metadata?.isLoading == false) &&
        sessionId != _conversationMembersSessionId) {
      _releaseConversationMembers();
      if (sessionId != null) {
        final members = uiResources.child('visible-conversation-members');
        _conversationMembers = members;
        _conversationMembersSessionId = sessionId;
        members.acquireLease(
          'session-agents',
          () => client.channels.observeSessionAgents(sessionId),
        );
      }
    }
    final backend = destination?.backend;
    // 统一 MCP 订阅目标：只有确认后端的可见业务线程才占用该主题。Native 由
    // 会话可见镜像提交，ACP 在这里显式提交，不让 ACP 伪装成 Native 会话。
    client.setVisibleMcpThread(
      target != null && backend is AcpAgentBackendView ? target : null,
    );
    if (target != null && backend is! NativeAgentBackendView) {
      conversations.setVisibleThread(null);
      if (backend != null) timeline.noteVisibleSelection(null);
      timeline.select(null);
      // ACP display demand belongs to its component ViewModel; the Client's
      // resident protocol owner continues independently when this page hides.
      if (backend is AcpAgentBackendView) client.drafts.composer(target);
      return;
    }
    if (target != conversations.visibleThreadId.value) {
      conversations.setVisibleThread(null);
    }
    if (target == null) {
      timeline.select(null);
      return;
    }
    if (target != _conversationTarget) return;
    // A valid destination borrows its logical draft across route changes.
    if (conversations.existingSession(target)?.state.workspace != null) {
      client.drafts.composer(target);
    }
    if (target == _conversationTarget) conversations.setVisibleThread(target);
  }

  void _releaseConversationMembers() {
    final members = _conversationMembers;
    _conversationMembers = null;
    _conversationMembersSessionId = null;
    members?.requestClose();
  }

  void _releaseBackendDemand() {
    _backendObservation?.cancel();
    _backendObservation = null;
    final demand = _backendDemand;
    _backendDemand = null;
    _backendThreadId = null;
    if (demand != null) {
      unawaited(
        demand.release().catchError((Object error, StackTrace stack) {
          // The Client directory retains failed retirement for shutdown retry.
          recordDartError(error, stack, stage: 'conversation-backend-release');
        }),
      );
    }
  }

  Future<CloseReport> close({required ClientCloseBudget budget}) {
    final existing = _closing;
    if (existing != null) return existing;
    final completion = Completer<CloseReport>();
    _closing = completion.future;
    completion.complete(Future<CloseReport>.sync(() => _close(budget)));
    return completion.future;
  }

  /// 在首次 await 前撤销展示租约和 Client 准入。视图卸载后释放借用的 controller，
  /// 会话 feed 与应用其他资源在各自 owner 汇合关闭。
  Future<CloseReport> _close(ClientCloseBudget budget) async {
    _closed = true;
    _selectionObservation?.cancel();
    _selectionObservation = null;
    _conversationObservation?.cancel();
    _conversationObservation = null;
    _workspaceObservation?.cancel();
    _workspaceObservation = null;
    _releaseBackendDemand();
    _releaseConversationMembers();
    final timelineClose = timeline.close(budget: budget);
    final clientClose = client.close(budget: budget);
    final statisticsClose = statisticsRepository.close(budget: budget);
    final agentStatisticsClose = agentStatisticsRepository.close(
      budget: budget,
    );
    final accountClose = accountDomains.close(budget: budget);
    final scopeClose = scope.close(budget: budget);
    final reports = await Future.wait([
      timelineClose,
      clientClose,
      statisticsClose,
      agentStatisticsClose,
      accountClose,
      scopeClose,
    ]);
    return CloseReport(
      unresolved: [for (final report in reports) ...report.unresolved],
    );
  }
}

final class _ModelDirectoryDemand implements AccountDemand {
  _ModelDirectoryDemand(this.lease);
  final ClientLease lease;
  @override
  List<ClientResourceId> get retirementResourceIds =>
      lease.retirementResourceIds;
  @override
  Future<void> release() => lease.release();
}

/// Borrowed instance. ProviderScope owns observations, never the application.
final appGraphProvider = Provider<AppGraph>((ref) {
  throw StateError('The application must inject its AppGraph');
});
