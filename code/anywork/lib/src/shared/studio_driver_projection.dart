import 'dart:convert';

import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/account_usage.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:flutter_chat_core/flutter_chat_core.dart';

import '../domain/models/agent_workspace_view.dart';
import '../features/conversation/timeline/state/chat_item_presentation.dart';
import '../features/conversation/timeline/state/timeline_display_diagnostics.dart';
import '../features/conversation/timeline/state/timeline_feed_projection.dart';
import '../features/conversation/timeline/state/chat_payload_reading.dart';
import '../features/conversation/interactions/state/interaction_payload.dart';
import '../features/shell/shell_view.dart' show projectById;
import '../presentation/view_models/timeline_session_owner.dart';
import 'studio_driver_state.dart';

/// 只读诊断借用本应用的 Client。绑定不创建账号、观察、草稿、Session、ChatView
/// 或原生订阅。
///
/// [timeline] 只被读取当前展示；绑定它不建立内容订阅、业务 demand 或展示 lease。
void bindStudioDriver(
  AnyworkClient client, {
  required TimelineSessionOwner timeline,
  required AccountsRepository accountsRepository,
  required ModelsRepository modelsRepository,
  required AccountUsageRepository usageRepository,
  required AcpService acpService,
  Map<AccountIdentity, AccountResource<AccountDetails>> Function()?
  observedAccountDetails,
}) {
  StudioDriverState.bindSnapshotQuery(
    () => queryStudioDriverFacts(
      client,
      timeline: timeline,
      accountsRepository: accountsRepository,
      modelsRepository: modelsRepository,
      usageRepository: usageRepository,
      acpService: acpService,
      observedAccountDetails: observedAccountDetails?.call() ?? const {},
    ),
  );
}

/// Read immutable current mirrors synchronously. No business projection is
/// retained by diagnostics, and owner existence never depends on a account family.
StudioDriverFacts queryStudioDriverFacts(
  AnyworkClient client, {
  required TimelineSessionOwner timeline,
  required AccountsRepository accountsRepository,
  required ModelsRepository modelsRepository,
  required AccountUsageRepository usageRepository,
  required AcpService acpService,
  Map<AccountIdentity, AccountResource<AccountDetails>> observedAccountDetails =
      const {},
}) {
  final selection = client.selection.state;
  final rowsById = <String, SessionDirectoryRow>{};
  var directoryHasMore = false;
  for (final frame in client.threadDirectory.observedWindows) {
    directoryHasMore = directoryHasMore || frame.nextCursor != null;
    for (final threadId in frame.threadIds) {
      final row = client.threadDirectory.observedThread(threadId);
      if (row != null) rowsById.putIfAbsent(threadId, () => row);
    }
  }
  final rootRows = [
    for (final row in rowsById.values)
      if (row.isRootRow) row,
  ].toList(growable: false);
  final settings = client.settings.state;
  final canonical = settings.canonical;
  final summaries = accountsRepository.state.value;
  final models = modelsRepository.state.value;
  final accounts = modelSelectionAccounts(summaries, models);
  final projects = client.project.state;
  final project = projectById(
    projects.projects?.values.toList(growable: false) ??
        const <StudioProject>[],
    selection.selectedProjectId,
  );
  final selectedThreadId = selection.selectedThreadId;
  final visibleThreadId = client.conversations.visibleThreadId.value;
  // Hidden pages can still observe the selected background execution; visible
  // bot pages always use their own destination rather than sidebar selection.
  final presentationThreadId = timeline.source.value?.threadId;
  final observedThreadId =
      presentationThreadId ?? visibleThreadId ?? selectedThreadId;
  final session =
      observedThreadId == null ||
          (presentationThreadId == null &&
              visibleThreadId == null &&
              selection.needsOpen)
      ? null
      : client.conversations.sessionState(observedThreadId);
  final agents = projects.agents?.values ?? const <StudioAgentView>[];
  final row = client.threadDirectory.observedThread(observedThreadId ?? '');
  final sessionId = AgentDirectoryQueries.sessionId(
    threadId: observedThreadId,
    agents: agents,
    rows: [?row],
  );
  SessionDirectoryRow? rootRow;
  if (sessionId != null) {
    if (row != null &&
        projectThreadMember(observedThreadId ?? '', directoryRow: row).isRoot &&
        row.sessionId == sessionId) {
      rootRow = row;
    } else {
      final rootThreadId = agents
          .where(
            (agent) =>
                agent.sessionId == sessionId && agent.parentAgentId == null,
          )
          .firstOrNull
          ?.threadId;
      rootRow = rootThreadId == null
          ? null
          : client.threadDirectory.observedThread(rootThreadId);
    }
  }
  final threadComposer = observedThreadId == null
      ? const ComposerThreadState.idle()
      : client.drafts.existingComposer(observedThreadId)?.state ??
            const ComposerThreadState.idle();
  final newThreadComposer = _newThreadComposer(client, selection);
  final projectDraft = client.drafts.startDraft.state.forProject(
    selection.selectedProjectId,
  );
  AgentWorkspaceView? workspace;
  if (row != null &&
      row.threadId == observedThreadId &&
      rootRow != null &&
      rootRow.isRootRow &&
      rootRow.sessionId == row.sessionId &&
      row.backend is NativeAgentBackendView) {
    workspace = AgentWorkspaceView(
      row: row,
      rootRow: rootRow,
      syncState: session == null
          ? AgentWorkspaceSyncState.idle
          : _sessionSyncState(session),
      loadError: session?.sync.phase == DomainSyncPhase.failed
          ? session?.sync.errorMessage
          : null,
      runtime: session?.runtime ?? _emptyRuntime,
      modelRoute: session?.modelRoute,
      turn: session?.activeTurn,
      lastTurn: session?.workspace?.lastTurn,
      activeInteraction: activePendingInteraction(
        session?.interactions ?? const [],
      ),
      composer: threadComposer,
      accounts: accounts,
      modeModelRoutes: canonical?.modeModelRoutes ?? const [],
      roles: canonical?.roles ?? const [],
      agents: AgentDirectoryQueries.forSession(
        sessionId: sessionId,
        agents: agents,
      ),
    );
  }

  return StudioDriverFacts(
    timeline: _timelineFacts(timeline, presentationThreadId),
    conversationActivity: timeline
        .lease(presentationThreadId ?? '')
        ?.liveStatus
        ?.primaryActivity,
    timelineScroll: _timelineScrollFacts(timeline, presentationThreadId),
    workspacesByThread: {
      for (final state in client.conversations.sessionStates)
        if (state.workspace case final workspace?)
          state.threadId: workspace.copyWith(
            thread: client.findThread(state.threadId) ?? workspace.thread,
          ),
    },
    rootRows: rootRows,
    directoryHasMore: directoryHasMore,
    selectedProjectId: selection.selectedProjectId,
    selectedThreadId: selectedThreadId,
    visibleThreadId: visibleThreadId,
    presentationThreadId: presentationThreadId,
    newThreadMode: projectDraft.mode,
    newThreadWorkspaceMode: projectDraft.workspaceMode,
    newThreadComposer: newThreadComposer,
    threadComposer: threadComposer,
    settingsRevision: settings.settingsRevision,
    sidebarWidth: canonical?.state.value?.general.sidebarWidth,
    modeModelRoutes: canonical?.modeModelRoutes ?? const [],
    roles: canonical?.roles ?? const [],
    accounts: accounts,
    accountSummaries: summaries,
    modelDirectory: models,
    accountUsage: usageRepository.state.value,
    accountUsageQueryFailures: usageRepository.queryFailures.value,
    accountDetails: observedAccountDetails,
    acpAuth: acpService.auth.value.value ?? const AcpAuthSnapshotView.empty(),
    acpAuthResource: acpService.auth.value,
    acpInstallResource: acpService.install.value,
    // 单一来源：canonical 观察的加载事实，不由 revision 或空快照推断。
    acpAuthLoaded: acpService.auth.value.loaded,
    commands: settings.commands.values.toList(growable: false),
    persistence:
        client.persistence.state.persistence ??
        const PersistenceStateSnapshot.ready(),
    recoveryIssues: client.recoverySnapshot?.values ?? const [],
    project: project,
    workspace: workspace,
    bots: _botsFacts(client),
    acpInstall: _acpInstallFacts(acpService),
  );
}

/// 当前展示代次的只读事实。
///
/// 它只在请求时同步读取 owner 的当前 lease 与 stock controller 的消息集合，序列化后不保留
/// 任何投影；切换 Thread／代次后不会继续抓住旧正文（design/26 §26.9）。
TimelineDisplayFacts? _timelineFacts(
  TimelineSessionOwner owner,
  String? threadId,
) {
  if (threadId == null) return null;
  final view = owner.source.value;
  if (view == null || view.threadId != threadId) return null;
  final lease = owner.lease(threadId);
  return TimelineDisplayFacts(
    threadId: view.threadId,
    generation: lease?.generation ?? view.generation,
    ready: lease != null,
    mode: view.mode,
    connection: view.connection,
    loadedCount: lease?.loadedCount,
    olderCursor: lease?.olderCursor,
    hasOlder: lease?.hasOlder ?? false,
    loadingOlder: view.isLoadingOlder,
    olderError: view.olderError?.toString(),
    olderErrorCode: switch (view.olderError) {
      StudioFailure(:final code) => code,
      _ => null,
    },
    olderErrorCorrelationId: switch (view.olderError) {
      StudioFailure(:final correlationId) => correlationId,
      _ => null,
    },
    hasNewOutput: view.hasNewOutput,
    appliedSets: lease?.appliedSets,
    appliedPrepends: lease?.appliedPrepends,
    appliedAppends: lease?.appliedAppends,
    groups: [
      for (final display
          in lease?.groupDisplays ?? const <TimelineGroupDisplay>[])
        {
          'unitId': display.unitId,
          'expanded': display.isCurrent,
          'blockReference': switch (display.group) {
            final group? => {
              'blockId': group.id,
              'afterBoundarySeq': group.afterBoundarySeq,
              'beforeBoundarySeq': group.beforeBoundarySeq,
            },
            null => null,
          },
          'loading': display.loading,
          'error': display.error?.toString(),
          'items': [
            for (final member in display.members)
              {
                'id': member.id,
                'seq': member.firstSeq,
                'kind': switch (member.kind) {
                  ToolMemberHead() => 'tool',
                  ReasoningMemberHead() => 'reasoning',
                  AgentMemberHead() => 'agent',
                  FileChangeMemberHead() => 'file',
                  SkillMemberHead() => 'skill',
                  FallbackMemberHead() => 'fallback',
                },
                'status': switch (member.kind) {
                  ToolMemberHead(:final status) ||
                  AgentMemberHead(:final status) => status,
                  ReasoningMemberHead(:final outcome) => outcome,
                  _ => null,
                },
              },
          ],
        },
    ],
    firstContentLayout: switch (lease?.firstContentLayout) {
      final layout? => TimelineContentLayoutFacts(
        selectionId: layout.selectionId,
        generation: layout.generation,
        itemId: layout.itemId,
        selectionStartedMicros: layout.selectionStartedMicros,
        layoutCompletedMicros: layout.layoutCompletedMicros,
      ),
      null => null,
    },
    items: [
      for (final message in lease?.controller.messages ?? const <Message>[])
        _timelineMessageFacts(message),
    ],
  );
}

TimelineItemFacts _timelineMessageFacts(Message message) {
  final item = chatItemPresentationOf(message);
  if (item != null) {
    return _timelineItemFacts(item, feedItem: timelineFeedItemOf(message));
  }
  return TimelineItemFacts(
    id: message.id,
    sealedAt: null,
    compatibility: 'unknown',
    omittedBytes: null,
    kind: 'unknown',
    status: 'unknown',
    text: '',
    channel: null,
    diagnostic: 'Message has no current chat metadata',
  );
}

/// 只读滚动几何：每次诊断请求**现场**读当前展示 lease 实测挂载的标准 controller。
///
/// 不消费任何通知快照、不缓存上一代几何：`ScrollEndNotification` 与 activity/notifier 的
/// 提交不同步，缓存会在没有新几何事件时永久过期（design/26 §26.9）。
TimelineScrollDiagnostic? _timelineScrollFacts(
  TimelineSessionOwner owner,
  String? threadId,
) {
  if (threadId == null) return null;
  final lease = owner.lease(threadId);
  if (lease == null || lease.isRetired) return null;
  final controller = lease.scrollController;
  final position = controller.hasClients ? controller.position : null;
  final mounted = position != null && position.hasContentDimensions;
  return TimelineScrollDiagnostic(
    threadId: lease.threadId,
    generation: lease.generation,
    pixels: mounted ? position.pixels : null,
    minScrollExtent: mounted ? position.minScrollExtent : null,
    maxScrollExtent: mounted ? position.maxScrollExtent : null,
    viewportDimension: mounted ? position.viewportDimension : null,
    extentBefore: mounted ? position.extentBefore : null,
    extentAfter: mounted ? position.extentAfter : null,
    atLiveEdge: mounted && position.pixels <= 0.5,
    isScrolling: mounted && position.isScrollingNotifier.value,
  );
}

TimelineItemFacts _timelineItemFacts(
  ChatItemPresentation item, {
  TimelineItem? feedItem,
}) {
  try {
    return _loadedItemFacts(item, feedItem: feedItem);
  } on FormatException catch (error) {
    // Only the current in-memory presentation is inspected here; no I/O error
    // can be relabelled by this per-item diagnostic boundary.
    return TimelineItemFacts(
      id: item.id,
      sealedAt: _diagnosticUnixSeconds(item.createdAt),
      compatibility: 'malformed',
      omittedBytes: null,
      kind: item.type,
      status: 'unknown',
      text: '',
      channel: null,
      presentationContract: item.presentationContract,
      diagnostic: error.toString(),
    );
  }
}

TimelineItemFacts _loadedItemFacts(
  ChatItemPresentation item, {
  TimelineItem? feedItem,
}) {
  final data = item.data;
  final outcome = _diagnosticObject(data['outcome']);
  final state = _diagnosticObject(data['state']);
  final userInput = _diagnosticObject(data['userInput']);
  final tool = item.type == 'tool'
      ? switch (item.toolCard) {
          DecodedToolCard(:final value) => value,
          _ => null,
        }
      : null;
  final attachments = [
    for (final attachment in item.attachments)
      TimelineAttachmentFacts(
        id: attachment.id,
        modality: attachment.modality.name,
        filename: attachment.filename ?? '',
        byteSize: attachment.byteSize,
        source: item.type == 'tool' ? 'tool' : null,
      ),
  ];
  final status =
      tool?.statusString ??
      _diagnosticString(outcome?['kind']) ??
      _diagnosticString(state?['kind']) ??
      _diagnosticString(data['decision']) ??
      'unknown';
  return TimelineItemFacts(
    id: item.id,
    timeline: item.displayUnit == null
        ? null
        : {
            'blockId': item.displayUnit!.id,
            'blockOrder': item.displayUnit!.blockOrder,
          },
    atomic: switch (feedItem) {
      TimelineUserMessage(:final inputId, :final turnId) => {
        'source': {'kind': 'input', 'inputId': inputId, 'turnId': turnId},
      },
      TimelineAssistantText(:final turnId) when turnId != null => {
        'source': {'kind': 'foregroundTurn', 'turnId': turnId},
      },
      _ => null,
    },
    sealedAt: _diagnosticUnixSeconds(item.createdAt),
    compatibility: item.compatibility.name,
    omittedBytes: item.compatibility == ChatItemCompatibility.current
        ? item.bodies.fold<int>(
            0,
            (bytes, body) => bytes + (body.resource?.bytes ?? 0),
          )
        : null,
    payloadByteLength: item.raw == null ? null : utf8.encode(item.raw!).length,
    kind: item.type,
    status: status,
    text:
        item.fieldText('body') ??
        item.fieldText('plan.document') ??
        _diagnosticString(data['notice']) ??
        '',
    channel: switch (feedItem) {
      TimelineUserMessage(:final channel) ||
      TimelineAssistantText(:final channel) => channel,
      _ => _diagnosticString(data['channel']),
    },
    presentationContract: item.presentationContract,
    diagnostic:
        item.diagnostic ??
        (item.type == 'tool'
            ? switch (item.toolCard) {
                UnavailableToolCard(:final reason) => reason,
                _ => null,
              }
            : null),
    details: [
      for (final body in item.bodies)
        TimelineDetailFacts(
          field: body.key,
          totalBytes: body.byteLength,
          previewBytes: body.hasText ? body.byteLength : 0,
          hasReference: body.hasReference,
        ),
    ],
    attachments: attachments,
    tool: tool == null
        ? null
        : TimelineToolFacts(
            name: tool.name,
            status: tool.statusString,
            callId: tool.toolCallId,
            arguments: tool.arguments,
            result: tool.output,
            progressBytes: utf8.encode(tool.output).length,
            presentationContract: tool.presentationContract,
            denialReason: tool.error,
            workingDirectory: tool.workingDirectory,
            exitCode: tool.exitCode,
            attachments: attachments,
          ),
    userInput: switch (userInput) {
      {
        'interactionId': final String id,
        'state': final Map<String, Object?> state,
      }
          when state['kind'] is String =>
        TimelineUserInputFacts(
          interactionId: id,
          state: state['kind']! as String,
          isPlanConfirmation: false,
        ),
      _ => null,
    },
    plan: item.type == 'plan'
        ? switch (data) {
            {
              'interactionId': final String id,
              'decision': final String decision,
            } =>
              TimelinePlanFacts(
                interactionId: id,
                decision: decision,
                documentVersion: data['documentVersion'] is int
                    ? data['documentVersion']! as int
                    : null,
                contentHash: _diagnosticString(data['contentHash']),
                document: item.fieldText('plan.document'),
                feedback: item.fieldText('plan.feedback'),
              ),
            _ => null,
          }
        : null,
  );
}

Map<String, Object?>? _diagnosticObject(Object? value) =>
    value is Map<String, Object?> ? value : null;
String? _diagnosticString(Object? value) => value is String ? value : null;
int? _diagnosticUnixSeconds(DateTime? value) =>
    value == null ? null : value.millisecondsSinceEpoch ~/ 1000;

ComposerThreadState _newThreadComposer(
  AnyworkClient client,
  SelectionStoreState selection,
) {
  final workspaceId = selection.selectedProjectId;
  final draft = client.drafts.startDraft.state;
  final text = draft.forProject(workspaceId).text;
  final attachments = workspaceId == null
      ? const ComposerThreadState.idle()
      : client.drafts.attachments.state.newThread(workspaceId);
  final submitting = draft.submitting || attachments.isSubmissionPending;
  if (!submitting && attachments is FailedComposerThreadState) {
    return FailedComposerThreadState(
      error: attachments.failure,
      draft: text,
      attachments: attachments.attachments,
      submissionRevision: attachments.submissionRevision,
      attachmentGeneration: attachments.attachmentGeneration,
      inputId: attachments.inputId,
    );
  }
  if (submitting) {
    return SubmittingComposerThreadState(
      draft: text,
      attachments: attachments.attachments,
      submissionRevision: attachments.submissionRevision,
      attachmentGeneration: attachments.attachmentGeneration,
      inputId: attachments is SubmittingComposerThreadState
          ? attachments.inputId
          : '',
    );
  }
  return IdleComposerThreadState(
    draft: text,
    attachments: attachments.attachments,
    submissionRevision: attachments.submissionRevision,
    attachmentGeneration: attachments.attachmentGeneration,
  );
}

AgentWorkspaceSyncState _sessionSyncState(ThreadSessionState session) =>
    switch (session.sync.phase) {
      DomainSyncPhase.idle =>
        session.hasSnapshot
            ? AgentWorkspaceSyncState.ready
            : AgentWorkspaceSyncState.loading,
      DomainSyncPhase.connecting => AgentWorkspaceSyncState.loading,
      DomainSyncPhase.ready => AgentWorkspaceSyncState.ready,
      DomainSyncPhase.reconnecting =>
        session.hasSnapshot
            ? AgentWorkspaceSyncState.reconnecting
            : AgentWorkspaceSyncState.loading,
      DomainSyncPhase.failed =>
        session.hasSnapshot
            ? AgentWorkspaceSyncState.stale
            : AgentWorkspaceSyncState.failed,
    };

const _emptyRuntime = ThreadRuntimeView(
  modelId: '',
  contextTokens: 0,
  contextWindow: 0,
  totalTokens: 0,
  activeSkills: [],
  activeMcpServers: [],
  activeLspServers: [],
);

StudioDriverBotsFacts? _botsFacts(AnyworkClient client) {
  final clock = client.bots.state;
  final snapshot = clock.value;
  if (!clock.loaded && snapshot == null) return null;
  final bots = snapshot?.bots ?? const <BotSnapshot>[];
  String connectionKind(BotConnectionState state) => switch (state) {
    BotConnectionDisabled() => 'disabled',
    BotConnectionConnecting() => 'connecting',
    BotConnectionConnected() => 'connected',
    BotConnectionReconnecting() => 'reconnecting',
    BotConnectionFailed() => 'failed',
  };
  String credentialKind(BotCredentialAvailability value) => value.name;
  String? pendingKind(BotCredentialOperation value) => switch (value) {
    BotCredentialOperationIdle() => null,
    BotCredentialOperationPreparing() => 'preparing',
    BotCredentialOperationCommitUncertain() => 'commitUncertain',
    BotCredentialOperationCleanupPending() => 'cleanupPending',
  };
  bool? configCommitted(BotCredentialOperation value) => switch (value) {
    BotCredentialOperationCleanupPending(:final configCommitted) =>
      configCommitted,
    _ => null,
  };
  String? registrationKind(BotRegistrationStatus? status) => switch (status) {
    null || BotRegistrationIdle() => null,
    BotRegistrationPreparing() => 'preparing',
    BotRegistrationWaiting() => 'waiting',
    BotRegistrationSlowDown() => 'slowDown',
    BotRegistrationCompleted() => 'completed',
    BotRegistrationCommitting() => 'committing',
    BotRegistrationDenied() => 'denied',
    BotRegistrationExpired() => 'expired',
    BotRegistrationCancelled() => 'cancelled',
    BotRegistrationFailed() => 'failed',
  };
  return StudioDriverBotsFacts(
    revision: snapshot?.revision ?? clock.revision,
    bots: [
      for (final bot in bots)
        StudioDriverBotFacts(
          id: bot.id,
          name: bot.name,
          enabled: bot.enabled,
          credential: credentialKind(bot.credential),
          connectionKind: connectionKind(bot.connection),
          pendingKind: pendingKind(bot.credentialOperation),
          configCommitted: configCommitted(bot.credentialOperation),
          configRevision: bot.configRevision,
          trustedUserCount: bot.trustedOpenIds.length,
          trustedGroupCount: bot.trustedChatIds.length,
          pairingCount: bot.pairing.length,
          canChangeAppId: bot.canChangeAppId,
        ),
    ],
    pending: [
      for (final pending in snapshot?.pendingCredentialOperations ?? const [])
        StudioDriverPendingCredentialFacts(
          botId: pending.botId,
          kind: pendingKind(pending.credentialOperation) ?? 'idle',
          configCommitted: configCommitted(pending.credentialOperation),
        ),
    ],
    registrationAttemptId: snapshot?.registration?.attemptId,
    registrationKind: registrationKind(snapshot?.registration?.status),
    registrationBotId: switch (snapshot?.registration?.status) {
      BotRegistrationCommitting(:final botId) => botId,
      _ => null,
    },
    completedBotId: snapshot?.registration?.completedBotId,
  );
}

/// `acpInstall` 的只读取证：阶段 token 由 typed 状态映射，不做字符串解析。
///
/// 未加载时返回 null（不能把空快照当成“未准备”的事实）；loaded 但 revision 0
/// 仍然如实给出事实，只读诊断需要的正是 rev0 也提交观察的证据。
StudioDriverAcpInstallFacts? _acpInstallFacts(AcpService service) {
  final clock = service.install.value;
  final snapshot = clock.value;
  if (!clock.loaded && snapshot == null) return null;
  String phase(AcpInstallStateView state) => switch (state) {
    AcpInstallIdleState() => 'idle',
    AcpResolvingState() => 'resolving',
    AcpWaitingForAssetState() => 'waiting',
    AcpDownloadingState() => 'downloading',
    AcpInstallVerifyingState() => 'verifying',
    AcpExtractingState() => 'extracting',
    AcpPublishingState() => 'publishing',
    AcpInstallClosingState() => 'closing',
    AcpInstallReadyState() => 'ready',
    AcpInstallCancellingState() => 'cancelling',
    AcpInstallCancelledState() => 'cancelled',
    AcpInstallFailedState() => 'failed',
  };
  String stage(AcpInstallStageView value) => value.name;
  // 显式给出空集合的元素类型：`?? const []` 会把循环变量退化成 dynamic，
  // 随后 `code.name` 这类 extension 成员会在运行期抛 NoSuchMethodError。
  final installations =
      snapshot?.installations ?? const <AcpInstallEntryView>[];
  return StudioDriverAcpInstallFacts(
    loaded: clock.loaded,
    revision: snapshot?.revision ?? clock.stamp?.revision ?? 0,
    installations: [
      for (final entry in installations)
        StudioDriverAcpInstallEntryFacts(
          provider: entry.provider.wire,
          phase: phase(entry.state),
          operationId: entry.state.operationId,
          stage: entry.state.stage == null ? null : stage(entry.state.stage!),
          completedBytes: entry.state.progress?.completedBytes ?? 0,
          totalBytes: entry.state.progress?.totalBytes,
          bytesPerSecond: entry.state.progress?.effectiveBytesPerSecond,
          retryCount: entry.state.retryCount,
          version: entry.state.release?.version,
          target: entry.state.release?.target,
          archiveUrl: entry.state.release?.archiveUrl,
          sha256: entry.state.release?.sha256,
          hasPublisherChecksum:
              entry.state.release?.hasPublisherChecksum ?? false,
          program: entry.state.server?.program,
          reused: entry.state.server?.reused ?? false,
          failureCode: entry.state.failure?.code.name,
          failureRetryable: entry.state.failure?.retryable,
          installedVersion: entry.installed?.release.version,
          updatePhase: switch (entry.update) {
            AcpInstallUpdateIdleState() => 'idle',
            AcpInstallUpdateCheckingState() => 'checking',
            AcpInstallUpdateUpToDateState() => 'up_to_date',
            AcpInstallUpdateAvailableState() => 'update_available',
            AcpInstallUpdateIncompatibleMajorState() => 'incompatible_major',
            AcpInstallUpdateFailedState() => 'failed',
          },
          updateLatestVersion: switch (entry.update) {
            AcpInstallUpdateUpToDateState(:final latestVersion) =>
              latestVersion,
            AcpInstallUpdateAvailableState(:final latest) => latest.version,
            AcpInstallUpdateIncompatibleMajorState(:final latestVersion) =>
              latestVersion,
            _ => null,
          },
        ),
    ],
  );
}
