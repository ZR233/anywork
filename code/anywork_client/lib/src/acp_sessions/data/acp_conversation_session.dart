part of 'acp_session_client.dart';

enum AcpConversationHistory {
  newSession,
  loadReplay,
  resumedWithoutHistory,
  residentWithoutObservation,
  incomplete,
}

enum AcpConversationMessageKind { user, assistant }

sealed class AcpConversationContentItem {
  const AcpConversationContentItem();
}

final class AcpConversationMessagePart {
  const AcpConversationMessagePart._(
    this.kind,
    this.chunks, [
    this.completedAt,
  ]);
  final DateTime? completedAt;
  final AcpEntryKindView kind;
  final List<AcpContentChunkView> chunks;
}

/// One message with the ordered parts assigned by the session.
final class AcpConversationMessageItem extends AcpConversationContentItem {
  const AcpConversationMessageItem._(
    this.parts, {
    this.operationId,
    this.targetInstance,
    this.submittedContent,
    this.submittedAttachments = const [],
    this.sessionReferences = const [],
    this.run,
  });

  final List<AcpConversationMessagePart> parts;
  final String? operationId;
  final BigInt? targetInstance;
  final List<AcpContentBlockView>? submittedContent;
  final List<AcpSubmittedAttachment> submittedAttachments;
  final List<SessionReference> sessionReferences;
  final AcpRunIdView? run;

  AcpConversationMessageKind get kind =>
      parts.first.kind == AcpEntryKindView.user
      ? AcpConversationMessageKind.user
      : AcpConversationMessageKind.assistant;

  /// Original session entry blocks and annotations, independent of presentation.
  Iterable<AcpContentChunkView> get chunks =>
      parts.expand((part) => part.chunks);
}

final class _AcpMessageEntryBuffer {
  final _chunks = <_AcpContentBuffer<AcpContentChunkView>>[];
  final _kinds = <AcpEntryKindView>[];
  final _parts = _AcpContentBuffer<AcpConversationMessagePart>();
  final _changedParts = <int>{};
  String? operationId;

  ({int part, DateTime at})? _completion;

  void complete(int part, DateTime at) {
    if (_kinds[part] != AcpEntryKindView.text) {
      throw StateError('ACP completion must identify an assistant text part');
    }
    _completion = (part: part, at: at);
    _changedParts.add(part);
  }

  void append(AcpMessageEntryChangeView change) {
    final part = change.part;
    if (part == _chunks.length) {
      _chunks.add(_AcpContentBuffer());
      _kinds.add(change.kind);
    } else if (_kinds[part] != change.kind) {
      throw StateError('ACP changed the kind of an existing message part');
    }
    for (final chunk in change.chunks) {
      _chunks[part].add(chunk);
    }
    operationId ??= change.operationId;
    _changedParts.add(part);
  }

  List<AcpConversationMessagePart> snapshot() {
    // New parts are first encountered in position order within each page.
    for (final part in _changedParts) {
      final item = AcpConversationMessagePart._(
        _kinds[part],
        _chunks[part].snapshot(),
        _completion?.part == part ? _completion?.at : null,
      );
      if (part == _parts.length) {
        _parts.add(item);
      } else {
        _parts[part] = item;
      }
    }
    _changedParts.clear();
    return _parts.snapshot();
  }
}

/// The complete tool projection assigned to an entry by the session.
final class AcpConversationToolItem extends AcpConversationContentItem {
  const AcpConversationToolItem._(this.toolCallId, this.fields, this.meta);
  final AcpToolCallId toolCallId;
  final AcpToolCallUpdateFieldsView fields;
  final AcpJsonObject? meta;
}

/// Distinct from a peer tool, even when the peer picks the same ID.
final class AcpConversationHostToolItem extends AcpConversationContentItem {
  const AcpConversationHostToolItem._(this.call, {this.unplaced = false});

  /// No replay boundary was verified. Never attach this to an adjacent turn.
  final bool unplaced;
  final AcpHostToolCallView call;
}

/// Other formal updates remain visible without coercion into message text.
final class AcpConversationUpdateItem extends AcpConversationContentItem {
  const AcpConversationUpdateItem._(this.update);
  final AcpSessionUpdateView update;
}

/// Latest complete usage report accepted by this owner, without protocol metadata.
typedef AcpConversationUsage = ({
  BigInt used,
  BigInt size,
  ({String amount, String currency})? cost,
});

final class AcpConversationState {
  const AcpConversationState._({
    this.target,
    this.contentTarget,
    this.capabilities,
    this.remoteSessionId,
    this.ready = false,
    this.openPending = true,
    this.configPending = false,
    this.sendPending = false,
    this.activity = acpIdleActivity,
    this.activeRun,
    this.stoppingRun,
    this.lastCompleted,
    this.error,
    this.configError,
    this.observationGap,
    this.observationEnded = false,
    this.disconnected = false,
    this.hasObservation,
    required this.history,
    this.content = const [],
    this.configOptions,
    this.modes,
    this.plan,
    this.availableCommands = const [],
    this.workflowState,
    this.activeSkills = const [],
    this.latestUsage,
    this.previousContextUsed,
    this.latestCost,
    this.textPerformance,
    this.metricsLive = false,
    this.serverInfo,
    this.snapshotConfig = const [],
    this.lastStopReasonRaw,
    this.completedTurns,
    this.completedCompactions = 0,
    this.snapshotUpdatedAt,
    this.usageUpdatedAt,
    this.costUpdatedAt,
    this.textPerformanceUpdatedAt,
    this.pendingPermissions = const [],
    this.hostInteractionAnswerPending = false,
  });

  final AcpSessionTargetView? target;

  /// The instance that produced [content], even while recovery retains the
  /// last available display.
  final AcpSessionTargetView? contentTarget;
  final AcpAgentCapabilitiesView? capabilities;
  final AcpRemoteSessionId? remoteSessionId;
  final bool ready;
  final bool openPending;
  final bool configPending;
  final bool sendPending;
  final AcpSessionActivityView activity;
  final AcpRunIdView? activeRun;
  final AcpRunIdView? stoppingRun;
  final AcpCompletedRunView? lastCompleted;
  final Object? error;
  final Object? configError;
  final AcpObservationGapView? observationGap;
  final bool observationEnded;
  final bool disconnected;
  final bool? hasObservation;
  final AcpConversationHistory history;
  final List<AcpConversationContentItem> content;
  final List<AcpSessionConfigOptionView>? configOptions;
  final AcpSessionModeStateView? modes;
  final AcpPlanView? plan;
  final List<AcpAvailableCommandView> availableCommands;
  final AcpWorkflowStateView? workflowState;
  final List<ActiveSkill> activeSkills;
  final AcpConversationUsage? latestUsage;
  final BigInt? previousContextUsed;
  final ({String amount, String currency})? latestCost;
  final AcpTextPerformanceView? textPerformance;

  final bool metricsLive;
  final AcpServerInfoView? serverInfo;
  final List<AcpConfigItemSnapshotView> snapshotConfig;
  final String? lastStopReasonRaw;
  final int? completedTurns;

  /// Distinct standard completed compactions observed on this instance.
  /// Invalidates host-context detail reads, not a second delivery-state owner.
  final int completedCompactions;
  final DateTime? snapshotUpdatedAt;
  final DateTime? usageUpdatedAt;
  final DateTime? costUpdatedAt;
  final DateTime? textPerformanceUpdatedAt;
  final List<AcpPermissionEventView> pendingPermissions;
  final bool hostInteractionAnswerPending;

  AcpInterruptRequestView? get interruptTarget =>
      AgentMemberProjection.interruptTarget(
        target: target,
        activity: activity,
        stoppingRun: stoppingRun,
        current: ready && !openPending && !disconnected && !observationEnded,
      );

  AcpPendingInteractionView? get pendingHostInteraction =>
      ready && !openPending && !disconnected && !observationEnded
      ? workflowState?.pendingInteraction
      : null;

  bool get usesLegacyModes => configOptions == null && modes != null;
}

/// Client-owned, temporary ACP display state for one original product target.
///
/// Page observers borrow [source]; cancelling a watch cannot release the source,
/// cancel a prompt, close membership or stop replay. No history is persisted.
final class AcpConversationSession {
  AcpConversationSession._(
    this._client,
    this._observation,
    AcpOpenIntentView intent, {
    List<AcpConversationContentItem>? retainedContent,
    AcpSessionTargetView? retainedContentTarget,
    AcpSessionTargetView? previousTarget,
    AcpCompletedRunView? previousCompleted,
    AcpConversationHistory? previousHistory,
  }) : _retainedContent = retainedContent,
       _retainedContentTarget = retainedContentTarget,
       _previousTarget = previousTarget,
       _previousCompleted = previousCompleted,
       _previousHistory = previousHistory,
       _history = switch (intent) {
         AcpNewIntentView() => AcpConversationHistory.newSession,
         AcpLoadIntentView() => AcpConversationHistory.loadReplay,
         AcpResumeIntentView() => AcpConversationHistory.resumedWithoutHistory,
         AcpRecoverIntentView() => AcpConversationHistory.incomplete,
       } {
    _publish();
  }

  final AcpSessionClient _client;
  final AcpSessionObservation _observation;
  final AcpSessionTargetView? _retainedContentTarget;
  final AcpSessionTargetView? _previousTarget;
  final AcpCompletedRunView? _previousCompleted;
  final AcpConversationHistory? _previousHistory;
  List<AcpConversationContentItem>? _retainedContent;
  bool _openFailed = false;
  final Completer<void> _accepted = Completer<void>();
  late final LatestValue<AcpConversationState> _source = LatestValue(
    _snapshot(),
  );
  Future<void>? _pump;
  bool _disposing = false;
  bool _released = false;
  final _composerOperations = <String, _ComposerPresentation>{};
  final _provisionalComposer = <String, AcpConversationMessageItem>{};
  _AcpContentWithProvisional? _provisionalSnapshot;
  int _sendGeneration = 0;
  Object? _configOperation;
  bool _configFutureDone = false;
  bool _configEventSeen = false;
  final Set<AcpPermissionIdView> _answering = {};
  String? _hostInteractionAnswerId;
  final Map<AcpConfigId, AcpSessionConfigValueView> _configIntents = {};
  AcpModeId? _modeIntent;

  /// Explicit successful user selections, independent of server-owned current state.
  Map<AcpConfigId, AcpSessionConfigValueView> get configIntents =>
      Map.unmodifiable(_configIntents);
  AcpModeId? get modeIntent => _modeIntent;

  AcpSessionTargetView? _target;
  AcpAgentCapabilitiesView? _capabilities;
  AcpRemoteSessionId? _remoteSessionId;
  bool _ready = false;
  bool _openPending = true;
  bool _configPending = false;
  _AcpPendingSend? _pendingSend;
  bool get _sendPending => _pendingSend != null;
  AcpSessionActivityView _activity = acpIdleActivity;
  AcpRunIdView? _activeRun;
  AcpRunIdView? _stoppingRun;
  // The ordered stream may still be delivering a host prompt's updates after
  // the receipt for a later user prompt has arrived.
  AcpRunIdView? _observedHostRun;
  AcpCompletedRunView? _lastCompleted;
  Object? _error;
  Object? _configError;
  AcpObservationGapView? _observationGap;
  bool _observationEnded = false;
  bool _disconnected = false;
  bool? _hasObservation;
  AcpConversationHistory _history;
  final _content = _AcpContentBuffer<AcpConversationContentItem>();
  final _hostTools =
      <String, ({int? after, AcpConversationHostToolItem item})>{};
  List<AcpConversationContentItem>? _mergedContent;
  List<AcpConversationContentItem>? _mergedProviderEntries;
  final _messageEntries = <int, _AcpMessageEntryBuffer>{};
  List<AcpSessionConfigOptionView>? _configOptions;
  AcpSessionModeStateView? _modes;
  AcpPlanView? _plan;
  List<AcpAvailableCommandView> _availableCommands = const [];
  AcpWorkflowStateView? _workflowState;
  List<ActiveSkill> _activeSkills = const [];
  AcpConversationUsage? _latestUsage;
  bool _usageFromAccepted = false;
  BigInt? _previousContextUsed;
  ({String amount, String currency})? _latestCost;
  AcpTextPerformanceView? _textPerformance;
  AcpRunIdView? _textPerformanceRun;
  bool _metricsLive = false;
  AcpServerInfoView? _serverInfo;
  List<AcpConfigItemSnapshotView> _snapshotConfig = const [];
  String? _lastStopReasonRaw;
  int? _completedTurns;
  final _completedCompactions = <AcpCompactionId>{};
  DateTime? _snapshotUpdatedAt;
  DateTime? _usageUpdatedAt;
  DateTime? _costUpdatedAt;
  DateTime? _textPerformanceUpdatedAt;
  List<AcpPermissionEventView> _permissions = const [];

  AcpConversationState get state => _source.value;
  ValueObservation<AcpConversationState> get source => _source;

  /// Only a confirmed failed open or invalidated observation can be replaced.
  /// An ended pull without an observation cannot supply Ready or live state;
  /// a later explicit action may try to acquire the observation again.
  bool get canRecover => _openFailed || _disconnected || _observationEnded;

  AcpConversationState _snapshot() => AcpConversationState._(
    target: _target,
    contentTarget: _retainedContent == null ? _target : _retainedContentTarget,
    capabilities: _capabilities,
    remoteSessionId: _remoteSessionId,
    ready: _ready,
    openPending: _openPending,
    configPending: _configPending,
    sendPending: _sendPending,
    activity: _activity,
    activeRun: _activeRun,
    stoppingRun: _stoppingRun,
    lastCompleted: _lastCompleted,
    error: _error,
    configError: _configError,
    observationGap: _observationGap,
    observationEnded: _observationEnded,
    disconnected: _disconnected,
    hasObservation: _hasObservation,
    history: _hasObservation == false
        ? AcpConversationHistory.residentWithoutObservation
        : _history,
    content: _retainedContent ?? _snapshotContent(),
    configOptions: _configOptions,
    modes: _modes,
    plan: _plan,
    availableCommands: _availableCommands,
    workflowState: _workflowState,
    activeSkills: _activeSkills,
    latestUsage: _latestUsage,
    previousContextUsed: _previousContextUsed,
    latestCost: _latestCost,
    textPerformance: _textPerformance,
    metricsLive: _metricsLive,
    serverInfo: _serverInfo,
    snapshotConfig: _snapshotConfig,
    lastStopReasonRaw: _lastStopReasonRaw,
    completedTurns: _completedTurns,
    completedCompactions: _completedCompactions.length,
    snapshotUpdatedAt: _snapshotUpdatedAt,
    usageUpdatedAt: _usageUpdatedAt,
    costUpdatedAt: _costUpdatedAt,
    textPerformanceUpdatedAt: _textPerformanceUpdatedAt,
    pendingPermissions: _permissions,
    hostInteractionAnswerPending: _hostInteractionAnswerId != null,
  );

  void _publish() {
    if (!_released) _source.publish(_snapshot());
  }

  Future<void> _start() {
    _pump = _consume();
    return _accepted.future;
  }

  Future<void> _consume() async {
    try {
      while (!_disposing) {
        final frame = await _observation.next();
        if (_disposing) break;
        if (frame == null) {
          if (!_accepted.isCompleted) {
            throw StateError('ACP open ended before Accepted');
          }
          if (_hasObservation == false) {
            // Another consumer can own a healthy SDK observation. Settled
            // confirms membership, not readiness of this display owner.
            await _observation.close();
            if (_disposing) break;
          } else if (!_observationEnded && !_openFailed && !_openPending) {
            // A clean end of an admitted source without Gap or Failed is
            // the session driver ending. A failed pull only retires observation.
            _disconnected = true;
          }
          _endObservation();
          _publish();
          break;
        }
        switch (frame) {
          case AcpAcceptedFrameView(
            :final target,
            :final hasObservation,
            :final activity,
            :final historyIncomplete,
            :final activeRun,
            :final stoppingRun,
            :final infoSnapshot,
            :final workflowState,
            :final activeSkills,
          ):
            if (_target != null) throw StateError('Duplicate ACP Accepted');
            _target = target;
            _hasObservation = hasObservation;
            _activity = activity;
            _activeRun = activeRun;
            _stoppingRun = stoppingRun;
            final sameInstance = target == _previousTarget;
            // One real terminal fact survives observation handoff only within
            // the exact product instance. Live run/responders come from Accepted.
            if (sameInstance) {
              _lastCompleted = _previousCompleted;
              _history = _previousHistory ?? _history;
            }
            // The resident wire snapshot flags an instance opened by Resume.
            if (historyIncomplete) {
              _history = AcpConversationHistory.resumedWithoutHistory;
            }
            _acceptRecoveryHistory();
            if (infoSnapshot != null) {
              _applyInfoSnapshot(infoSnapshot);
            }
            if (workflowState != null) {
              _acceptWorkflowState(workflowState);
            }
            _activeSkills = List.unmodifiable(activeSkills);
            _accepted.complete();
          case AcpSettledFrameView(:final result):
            _openPending = false;
            if (result case AcpFailureView(:final error)) {
              _error = error;
              _openFailed = true;
              _ready = false;
            }
          case AcpEventFrameView(:final event):
            if (_observationEnded) continue;
            _event(event);
        }
        if (_ready && !_openPending && !_openFailed && !_observationEnded) {
          _retainedContent = null;
        }
        _publish();
      }
    } catch (error, stack) {
      if (!_disposing) {
        _endObservation(error);
        _publish();
      }
      if (!_accepted.isCompleted) _accepted.completeError(error, stack);
    } finally {
      if (!_accepted.isCompleted) {
        _accepted.completeError(const AcpObservationDisposed());
      }
      // Ensure ended or errored ACP observations are always closed and removed from `_observations`.
      if (!_disposing) {
        unawaited(
          _observation.close().then<void>(
            (_) {},
            onError: (Object _, StackTrace _) {},
          ),
        );
      }
    }
  }

  void _applyInfoSnapshot(AcpSessionInfoSnapshotView snapshot) {
    if (snapshot.cost case final cost?) {
      _latestCost = (amount: cost.amount, currency: cost.currency);
      if (cost.updatedAt > 0) {
        _costUpdatedAt = DateTime.fromMillisecondsSinceEpoch(
          cost.updatedAt * 1000,
          isUtc: true,
        );
      }
    }
    if (snapshot.usage case final usage?) {
      _usageFromAccepted = true;
      _latestUsage = (used: usage.used, size: usage.size, cost: _latestCost);
      if (usage.updatedAt > 0) {
        _usageUpdatedAt = DateTime.fromMillisecondsSinceEpoch(
          usage.updatedAt * 1000,
          isUtc: true,
        );
      }
    }
    if (snapshot.textPerformance case final perf?) {
      _textPerformance = (
        estimatedOutputTokens: perf.estimatedOutputTokens,
        responseMillis: perf.responseMillis,
      );
      _textPerformanceRun = snapshot.textPerformanceRun;
      if (perf.updatedAt > 0) {
        _textPerformanceUpdatedAt = DateTime.fromMillisecondsSinceEpoch(
          perf.updatedAt * 1000,
          isUtc: true,
        );
      }
    }
    if (snapshot.serverInfo case final info?) {
      _serverInfo = info;
    }
    if (snapshot.activeConfig.isNotEmpty) {
      _snapshotConfig = List.unmodifiable(snapshot.activeConfig);
    }
    if (snapshot.lastStopReason case final reason?) {
      _lastStopReasonRaw = reason;
    }
    if (snapshot.completedTurns case final turns?) {
      _completedTurns = turns;
    }
    if (snapshot.updatedAt > 0) {
      _snapshotUpdatedAt = DateTime.fromMillisecondsSinceEpoch(
        snapshot.updatedAt * 1000,
        isUtc: true,
      );
    }
    _metricsLive = false;
  }

  void _endObservation([Object? error]) {
    _error ??= error;
    if (_openPending) {
      _openPending = false;
      _openFailed = true;
      _error ??= AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.closed,
        message: 'ACP observation ended before open settled',
      );
    }
    _loseObservation();
  }

  void _loseObservation() {
    _observationEnded = true;
    _ready = false;
    _metricsLive = false;
    // The protocol owner cancels responders whose observation is lost.
    _permissions = const [];
  }

  void _event(AcpSessionEventView event) {
    switch (event) {
      case AcpInitializedEventView(:final capabilities, :final serverInfo):
        _capabilities = capabilities;
        _acceptRecoveryHistory();
        if (serverInfo != null) {
          _serverInfo = serverInfo;
        }
      case AcpReadyEventView(:final response):
        _ready = true;
        _remoteSessionId = response.sessionId;
        _configOptions = response.configOptions;
        _modes = response.modes;
      case AcpFailedEventView(:final error):
        _openFailed = true;
        _metricsLive = false;
        _ready = false;
        _error = error;
      case AcpConfiguredEventView(:final response):
        _configOptions = response.configOptions;
        _configEventSeen = true;
        _settleConfig();
      case AcpModeSetEventView(:final modeId):
        _mode(modeId);
        _configEventSeen = true;
        _settleConfig();
      case AcpPermissionEventView():
        if (_stoppingRun == null ||
            (_activeRun != null && _activeRun != _stoppingRun)) {
          _permissions = List.unmodifiable([..._permissions, event]);
        }
      case AcpActivityUpdatedEventView(:final activity):
        _activity = activity;
      case AcpHostPromptStartedEventView(:final run):
        _observedHostRun = run;
        if (_canActivateRun(run)) _activeRun = run;
      case AcpRunStoppingEventView(:final run, :final stopping):
        // Accepted frames qualify the product member; run IDs independently name
        // the SDK instance within this observation.
        if (stopping &&
            !_isStaleRun(run, _stoppingRun) &&
            !_isStaleRun(run, _activeRun) &&
            !_isStaleRun(run, _lastCompleted?.run)) {
          _stoppingRun = run;
          _permissions = const [];
        } else if (!stopping && _stoppingRun == run) {
          _stoppingRun = null;
        }
      case AcpCompletedEventView(:final completed):
        final run = completed.run;
        final isHostPrompt = _observedHostRun == run;
        if (isHostPrompt) _observedHostRun = null;
        if (!_ready) {
          // Reobserve supplies the real completion at the replay cut. The
          // Accepted snapshot already accounts for it and may have a newer run.
          final previous = _lastCompleted;
          if (previous == null ||
              (completed.completionSequence > previous.completionSequence &&
                  !_isStaleRun(run, previous.run) &&
                  run != previous.run)) {
            _lastCompleted = completed;
          }
          break;
        }
        // A completion already observed at the cut must not count twice.
        if (run == _lastCompleted?.run) break;
        final previous = _lastCompleted?.run;
        // An older completion cannot clear a newer pending send or roll back
        // the completed run that qualifies the text estimate.
        if ((_activeRun != null && _activeRun != run) ||
            run == previous ||
            _isStaleRun(run, previous) ||
            _isStaleRun(run, _textPerformanceRun)) {
          break;
        }
        _lastCompleted = completed;
        if (completed.textPerformance case final perf?) {
          _useTextPerformance(perf, run);
        }
        if (completed.result case AcpSuccessView<AcpPromptResponseView>(
          :final value,
        )) {
          _completedTurns = (_completedTurns ?? 0) + 1;
          _lastStopReasonRaw = value.stopReason.name;
          _snapshotUpdatedAt = DateTime.now().toUtc();
        }
        // A completion may be for the old run being replaced. Only the
        // composer's own receipt or failure settles that submission.
        if (!isHostPrompt && _pendingSend == _AcpPendingSend.prompt) {
          _pendingSend = null;
        }
        _activeRun = null;
        _permissions = const [];
      case AcpWorkflowStateUpdatedEventView(:final state):
        _acceptWorkflowState(state);
      case AcpHostToolsUpdatedEventView(:final calls):
        _acceptHostTools(calls);
      case AcpActiveSkillsUpdatedEventView(:final activeSkills):
        _activeSkills = activeSkills;
      case AcpGapEventView(:final gap):
        _observationGap = gap;
        _loseObservation();
      case AcpEntryPageEventView(:final changes):
        _applyEntryPage(changes);
      case AcpTextPerformanceEventView(:final performance, :final run):
        _applyTextPerformance(performance, run);
      case AcpUpdateEventView(
        :final update,
        :final textPerformance,
        :final textPerformanceRun,
      ):
        if (textPerformance != null) {
          _applyTextPerformance(textPerformance, textPerformanceRun);
        }
        _applyControlUpdate(update.update);
    }
  }

  void _applyTextPerformance(
    AcpTextPerformanceView performance,
    AcpRunIdView? run,
  ) {
    if (_useTextPerformance(performance, run)) {
      _metricsLive =
          !(_history == AcpConversationHistory.loadReplay && !_ready);
    }
  }

  void _acceptRecoveryHistory() {
    final capabilities = _capabilities;
    if (_hasObservation != true ||
        _history != AcpConversationHistory.incomplete ||
        capabilities == null) {
      return;
    }
    _history = capabilities.loadSession
        ? AcpConversationHistory.loadReplay
        : AcpConversationHistory.resumedWithoutHistory;
  }

  static bool _isStaleRun(AcpRunIdView run, AcpRunIdView? reference) =>
      reference != null &&
      (run.instance != reference.instance || run.sequence < reference.sequence);

  bool _canActivateRun(AcpRunIdView run) =>
      run != _lastCompleted?.run &&
      !_isStaleRun(run, _lastCompleted?.run) &&
      !_isStaleRun(run, _activeRun);

  bool _useTextPerformance(
    AcpTextPerformanceView performance,
    AcpRunIdView? run,
  ) {
    if (run != null) {
      if (_isStaleRun(run, _textPerformanceRun) ||
          _isStaleRun(run, _lastCompleted?.run) ||
          _isStaleRun(run, _activeRun)) {
        return false;
      }
      // A snapshot can already contain a later sample from this same run.
      final previous = _textPerformance;
      if (run == _textPerformanceRun &&
          previous != null &&
          (performance == previous ||
              performance.responseMillis < previous.responseMillis ||
              performance.estimatedOutputTokens <
                  previous.estimatedOutputTokens)) {
        return false;
      }
      _textPerformanceRun = run;
    }

    final now = DateTime.now().toUtc();
    _textPerformance = performance;
    _textPerformanceUpdatedAt = now;
    _snapshotUpdatedAt = now;
    return true;
  }

  void _mode(AcpModeId id) {
    final modes = _modes;
    if (modes == null || modes.currentModeId == id) return;
    _modes = AcpSessionModeStateView(
      currentModeId: id,
      availableModes: modes.availableModes,
      meta: modes.meta,
    );
  }

  void _applyControlUpdate(AcpSessionUpdateView update) {
    final replaying = !_ready;
    if (update case AcpUsageUpdateView(:final used, :final size, :final cost)) {
      // The resident snapshot is newer than the historical usage reports.
      if (_hasObservation == true && (!replaying || !_usageFromAccepted)) {
        final now = DateTime.now().toUtc();
        if (_latestUsage case final previous? when previous.used != used) {
          _previousContextUsed = previous.used;
        }
        if (cost != null) {
          _latestCost = (amount: cost.amount, currency: cost.currency);
          _costUpdatedAt = now;
        }
        _latestUsage = (used: used, size: size, cost: _latestCost);
        _usageUpdatedAt = now;
        _metricsLive = !replaying;
        _snapshotUpdatedAt = now;
      }
    }
    switch (update) {
      case AcpCompactionUpdateView(:final compactionId, :final status)
          when status.kind == AcpCompactionStatusKindView.completed:
        _completedCompactions.add(compactionId);
      case AcpPlanView():
        _plan = update;
      case AcpAvailableCommandsUpdateView(:final commands):
        _availableCommands = commands;
      case AcpConfigOptionsUpdateView(:final configOptions):
        _configOptions = configOptions;
      case AcpCurrentModeUpdateView(:final currentModeId):
        _mode(currentModeId);
      default:
        break;
    }
  }

  void _applyEntryPage(List<AcpEntryChangeView> changes) {
    final writes = <int, Object>{};
    var nextIndex = _content.length;
    for (final change in changes) {
      final index = change.index;
      RangeError.checkValueInInterval(index, 0, nextIndex);
      final appending = index == nextIndex;
      if (appending) nextIndex++;
      switch (change) {
        case AcpFinalTextEntryChangeView(:final part, :final completedAt):
          final message = _messageEntries[index]!;
          message.complete(part, completedAt);
          writes[index] = message;
        case AcpMessageEntryChangeView():
          final message = appending
              ? (_messageEntries[index] = _AcpMessageEntryBuffer())
              : _messageEntries[index]!;
          message.append(change);
          writes[index] = message;
        case AcpToolEntryChangeView(:final call):
          writes[index] = _toolItem(call);
        case AcpOtherEntryChangeView(:final update):
          if (update is AcpCompactionUpdateView) _applyControlUpdate(update);
          writes[index] = AcpConversationUpdateItem._(update);
      }
    }
    // New indices occur in first-appearance order. Resolve each entry once at
    // the page boundary, keeping incomplete work out of the display snapshot.
    for (final MapEntry(key: index, value: value) in writes.entries) {
      final item = value is _AcpMessageEntryBuffer
          ? _snapshotMessage(index, value)
          : value as AcpConversationContentItem;
      if (index == _content.length) {
        _content.add(item);
      } else {
        _content[index] = item;
      }
    }
  }

  AcpConversationMessageItem _snapshotMessage(
    int index,
    _AcpMessageEntryBuffer message,
  ) {
    final parts = message.snapshot();
    final operationId = message.operationId;
    final operation = _composerOperations[operationId];
    if (operation == null) {
      // A first submission predates the conversation owner. Only locally
      // admitted user entries carry a client operation ID. Metadata is for
      // display only; it never establishes a read grant.
      if (operationId != null &&
          parts.length == 1 &&
          parts.single.kind == AcpEntryKindView.user &&
          parts.single.chunks.isNotEmpty) {
        final chunks = parts.single.chunks;
        final marker =
            chunks.last.content.meta?.values['anywork.dev/sessionReferences'];
        if (marker is AcpJsonArray) {
          final references = [
            for (final value in marker.values)
              if (value case AcpJsonObject(
                values: {
                  'threadId': AcpJsonString(value: final id),
                  'workspaceId': AcpJsonString(value: final workspace),
                  'title': AcpJsonString(value: final title),
                },
              ))
                SessionReference(
                  threadId: id,
                  workspaceId: workspace,
                  title: title,
                ),
          ];
          if (references.isNotEmpty &&
              references.length == marker.values.length) {
            return AcpConversationMessageItem._(
              parts,
              operationId: operationId,
              sessionReferences: List.unmodifiable(references),
              submittedContent: List.unmodifiable(
                chunks.take(chunks.length - 1).map((chunk) => chunk.content),
              ),
            );
          }
        }
      }
      return AcpConversationMessageItem._(parts);
    }
    operation.entryIndex = index;
    if (_provisionalComposer.remove(operationId) != null) {
      _provisionalSnapshot = null;
    }
    return operation.snapshot(parts);
  }

  static AcpConversationToolItem _toolItem(AcpToolCallView call) =>
      AcpConversationToolItem._(
        call.toolCallId,
        AcpToolCallUpdateFieldsView(
          title: call.title,
          name: call.name,
          kind: call.kind,
          status: call.status,
          content: call.content,
          locations: call.locations,
          rawInput: call.rawInput,
          rawOutput: call.rawOutput,
        ),
        call.meta,
      );

  void _acceptHostTools(List<AcpHostToolCallView> calls) {
    const terminal = {
      'completed',
      'succeeded',
      'failed',
      'cancelled',
      'denied',
      'interrupted',
    };
    for (final call in calls) {
      final member = call.member;
      final previous = _hostTools[member.callId];
      final known = previous?.item.call;
      if (known != null &&
          (known.member.seq > member.seq ||
              known.member.toolName != member.toolName ||
              known.taskId != call.taskId ||
              terminal.contains(known.member.status) &&
                  known.member.status != member.status ||
              known.member == member &&
                  known.displayId == call.displayId &&
                  known.parentCallId == call.parentCallId)) {
        continue;
      }
      _hostTools[member.callId] = (
        after: call.historical ? null : previous?.after ?? _content.length,
        item: AcpConversationHostToolItem._(call),
      );
      _mergedContent = null;
    }
    while (_hostTools.length > 256) {
      _hostTools.remove(_hostTools.keys.first);
    }
  }

  List<AcpConversationContentItem> _withHostTools(
    List<AcpConversationContentItem> providerEntries,
  ) {
    if (_hostTools.isEmpty) return providerEntries;
    if (identical(_mergedProviderEntries, providerEntries) &&
        _mergedContent != null) {
      return _mergedContent!;
    }
    final anchors = _historicalAnchors(providerEntries);
    final anchored = <int, List<AcpConversationHostToolItem>>{};
    final unplaced = <AcpConversationHostToolItem>[];
    for (final tool in _hostTools.values) {
      final after = tool.after ?? anchors[tool.item.call.member.callId];
      if (after == null) {
        unplaced.add(
          AcpConversationHostToolItem._(tool.item.call, unplaced: true),
        );
        continue;
      }
      final index = after > providerEntries.length
          ? providerEntries.length
          : after;
      (anchored[index] ??= []).add(tool.item);
    }
    final result = <AcpConversationContentItem>[];
    for (var index = 0; index <= providerEntries.length; index++) {
      if (anchored[index] case final tools?) result.addAll(tools);
      if (index < providerEntries.length) result.add(providerEntries[index]);
    }
    result.addAll(unplaced);
    _mergedProviderEntries = providerEntries;
    return _mergedContent = List.unmodifiable(result);
  }

  /// Recompute on either side of replay: the owner and the peer may arrive
  /// in either order, and a later page can invalidate a formerly unique match.
  Map<String, int> _historicalAnchors(
    List<AcpConversationContentItem> entries,
  ) {
    final history = {
      for (final entry in _hostTools.entries)
        if (entry.value.after == null) entry.key: entry.value.item.call,
    };
    if (history.isEmpty) return const {};
    final receipts = matchedAcpHostEchoes(
      _hostTools.values
          .map((tool) => tool.item.call)
          .where((call) => call.member.toolName == 'run_code'),
      entries.whereType<AcpConversationToolItem>(),
    );
    final anchors = <String, int>{};
    for (final (index, entry) in entries.indexed) {
      if (entry is! AcpConversationToolItem) continue;
      if (receipts[entry] case final match?) {
        anchors[match.callId] = index + 1;
      }
    }
    // A nested operation inherits only a verified ancestor's boundary. Do
    // not infer ancestry from Lua source, arrival order or peer tool names.
    for (final id in history.keys) {
      var cursor = id;
      final seen = <String>{};
      while (!anchors.containsKey(cursor) && seen.add(cursor)) {
        final parent = history[cursor]?.parentCallId;
        if (parent == null) break;
        cursor = parent;
      }
      if (anchors[cursor] case final index?) {
        for (final child in seen) {
          anchors[child] = index;
        }
      }
    }
    return anchors;
  }

  List<AcpConversationContentItem> _snapshotContent() {
    final entries = _withHostTools(_content.snapshot());
    if (_provisionalComposer.isEmpty) return entries;
    final previous = _provisionalSnapshot;
    if (previous != null && identical(previous._entries, entries)) {
      return previous;
    }
    return _provisionalSnapshot = _AcpContentWithProvisional(
      entries,
      List.of(_provisionalComposer.values),
    );
  }

  AcpSessionTargetView _requireTarget({bool ready = true}) {
    _client._requireOpen();
    if (_disposing || _released) throw const AcpObservationDisposed();
    final target = _target;
    if (target == null ||
        (ready && (!_ready || _openPending || _observationEnded))) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.notReady,
        message: 'ACP conversation is not ready for this action',
      );
    }
    return target;
  }

  void _refreshComposer(_ComposerPresentation operation) {
    if (operation.entryIndex case final index?) {
      _content[index] = _snapshotMessage(index, _messageEntries[index]!);
    } else {
      _provisionalComposer[operation.operationId] = operation.snapshot();
      _provisionalSnapshot = null;
    }
  }

  void _acceptReconciledComposer(
    AcpSessionTargetView target,
    AcpComposerReceipt receipt,
  ) {
    if (_disposing || _target != target) return;
    final operation = _composerOperations[receipt.operationId];
    if (operation == null || operation._receipt != null) return;
    operation.acceptReceipt(receipt);
    operation.preparation = null;
    _refreshComposer(operation);
    // Readback settles this presentation, not execution or cleanup identity.
    _publish();
  }

  void _removeComposer(String operationId, _ComposerPresentation operation) {
    _composerOperations.remove(operationId);
    if (_provisionalComposer.remove(operationId) != null) {
      _provisionalSnapshot = null;
    }
    if (operation.entryIndex case final index?) {
      _content[index] = AcpConversationMessageItem._(
        _messageEntries[index]!.snapshot(),
      );
    }
  }

  /// Cancels the exact operation in this owner, including one awaiting prepare.
  Future<bool> cancelComposer(String operationId) async {
    final operation = _composerOperations[operationId];
    if (operation == null) return false;
    final confirmed = operation._receipt == null && await operation.cancel();
    if (!confirmed || operation._receipt != null) {
      // Publication can win the stop race. Only this operation's receipt may
      // authorize a stop of the successor, never an arbitrary newer active run.
      final receipt =
          operation._receipt ??
          await operation.result.future.then<AcpComposerReceipt?>(
            (receipt) => receipt,
            onError: (Object _) => null,
          );
      final run = receipt?.run;
      if (run != null && (_activeRun == run || _stoppingRun == run)) {
        await _interruptRun(run);
      }
      return false;
    }
    if (operation.result.isCompleted &&
        identical(_composerOperations[operationId], operation)) {
      _removeComposer(operationId, operation);
      if (!_disposing) _publish();
    }
    return true;
  }

  static AcpBusinessFailureView _composerCancelled() => AcpBusinessFailureView(
    kind: AcpBusinessFailureKindView.cancelled,
    message: 'Composer preparation cancelled',
  );

  Future<AcpComposerReceipt> submitComposer(
    String operationId,
    String text,
    List<AttachmentRef> attachments, {
    List<SessionReference> sessionReferences = const [],
  }) => Future.sync(() {
    final target = _requireTarget();
    final existing = _composerOperations[operationId];
    if (existing != null) return existing.result.future;
    if (_configPending || _configError != null || _sendPending) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'ACP session is busy',
      );
    }
    final request = AcpComposerRequest(
      target: target,
      operationId: operationId,
      text: text,
      attachments: attachments,
      sessionReferences: sessionReferences,
      expectedActiveRun: _activity.parkedRun != null
          ? _activity.promptRun
          : _activity.promptRun ?? _activeRun ?? _stoppingRun,
    );
    final operation = _ComposerPresentation(request);
    // Both ownership and the shared completion exist before publication can reenter.
    _composerOperations[operationId] = operation;
    _pendingSend = _AcpPendingSend.composer;
    final generation = ++_sendGeneration;
    _refreshComposer(operation);
    unawaited(_dispatchComposer(request, operation, generation));
    _publish();
    return operation.result.future;
  });

  Future<void> _dispatchComposer(
    AcpComposerRequest request,
    _ComposerPresentation operation,
    int generation,
  ) async {
    final target = request.target;
    final preparation = operation.preparation!;
    var dispatched = false;
    try {
      final prepared = await Future<AcpPreparedComposer>.sync(
        () => _client._port.prepareComposer(request),
      );
      preparation.complete(prepared);
      if (operation.cancellation case final cancellation?) {
        await cancellation;
        throw _composerCancelled();
      }
      try {
        _requireTarget();
      } catch (_) {
        await operation.cancel();
        rethrow;
      }
      dispatched = true;
      final receipt = await prepared.submit();
      if (receipt.operationId != request.operationId ||
          receipt.targetInstance != target.instance) {
        throw StateError(
          'ACP composer receipt does not match the submitted operation',
        );
      }
      operation.acceptReceipt(receipt);
      operation.preparation = null;
      if (!_disposing && _target == target) {
        _refreshComposer(operation);
        if (generation == _sendGeneration) {
          _pendingSend = null;
          if (_canActivateRun(receipt.run)) {
            if (_activeRun != null && _activeRun != receipt.run) {
              _permissions = const [];
            }
            _activeRun = receipt.run;
          }
        }
        _publish();
      }
      operation.result.complete(receipt);
    } catch (error, stack) {
      if (!preparation.isCompleted) preparation.complete(null);
      Object failure = error;
      if (error is! AcpBusinessFailureView) {
        if (!dispatched) {
          failure = AcpBusinessFailureView(
            kind: AcpBusinessFailureKindView.preparation,
            message: 'Composer preparation failed before sending: $error',
          );
        } else if (operation.cancellation case final cancellation?) {
          if (await cancellation.then(
            (value) => value,
            onError: (_) => false,
          )) {
            failure = _composerCancelled();
          }
        }
      }
      if (failure is AcpBusinessFailureView) {
        operation.preparation = null;
        _removeComposer(request.operationId, operation);
      }
      if (!_disposing && _target == target) {
        if (generation == _sendGeneration) {
          _pendingSend = null;
          _error = failure;
        }
        _publish();
      }
      operation.result.completeError(failure, stack);
    }
  }

  Future<AcpRunIdView> send(List<AcpContentBlockView> content) async {
    final target = _requireTarget();
    if (_configPending ||
        _configError != null ||
        _sendPending ||
        _activity.promptRun != null ||
        (_activeRun != null && _activity.parkedRun == null)) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'Resolve pending configuration or the current prompt first',
      );
    }
    final capabilities = _capabilities;
    for (final block in content) {
      final supported = switch (block) {
        AcpTextContentView() || AcpResourceLinkView() => true,
        AcpImageContentView() => capabilities?.image == true,
        AcpAudioContentView() => capabilities?.audio == true,
        AcpEmbeddedResourceView() => capabilities?.embeddedContext == true,
      };
      if (!supported) {
        throw AcpBusinessFailureView(
          kind: AcpBusinessFailureKindView.unsupported,
          message: 'The agent has not declared support for this content',
        );
      }
    }
    final generation = ++_sendGeneration;
    _pendingSend = _AcpPendingSend.prompt;
    _publish();
    try {
      final run = await _client.prompt(
        AcpPromptRequestView(target: target, content: content),
      );
      if (!_disposing && generation == _sendGeneration) {
        _pendingSend = null;
        if (_canActivateRun(run)) {
          if (_activeRun != null && _activeRun != run) _permissions = const [];
          _activeRun = run;
        }
        _publish();
      }
      return run;
    } catch (error) {
      if (!_disposing && generation == _sendGeneration) {
        _pendingSend = null;
        _error = error;
        _publish();
      }
      rethrow;
    }
  }

  Future<void> configure(
    AcpConfigId id,
    AcpSessionConfigValueView value,
  ) async {
    final target = _requireTarget();
    await _configure(
      () => _client.configure(
        AcpConfigureRequestView(target: target, configId: id, value: value),
      ),
    );
    _configIntents[id] = value;
  }

  Future<void> setMode(AcpModeId id) async {
    final target = _requireTarget();
    if (_configOptions != null) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.unsupported,
        message: 'Legacy modes are only available when configOptions is absent',
      );
    }
    await _configure(
      () => _client.setMode(AcpSetModeRequestView(target: target, modeId: id)),
    );
    _modeIntent = id;
  }

  Future<AcpWorkflowStateView> setThreadMode(String modeId) async {
    final target = _requireTarget();
    final before = _workflowState;
    final updated = await _client.setThreadMode(
      AcpSetThreadModeRequestView(target: target, modeId: modeId),
    );
    if (!_disposing && identical(_workflowState, before)) {
      _acceptWorkflowState(updated);
      _publish();
    }
    return updated;
  }

  void _acceptWorkflowState(AcpWorkflowStateView next) {
    if (next.pendingInteraction?.id != _workflowState?.pendingInteraction?.id) {
      _hostInteractionAnswerId = null;
    }
    _workflowState = next;
  }

  Future<void> _configure(Future<void> Function() command) async {
    if (_configPending) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'An ACP configuration change is already pending',
      );
    }
    final operation = Object();
    _configOperation = operation;
    _configFutureDone = false;
    _configEventSeen = false;
    _configPending = true;
    _publish();
    try {
      await command();
      if (_disposing || !identical(operation, _configOperation)) return;
      _configFutureDone = true;
      _settleConfig();
      _publish();
    } catch (error) {
      if (!_disposing && identical(operation, _configOperation)) {
        _configPending = false;
        _configOperation = null;
        _configError = error;
        _error = error;
        _publish();
      }
      rethrow;
    }
  }

  void _settleConfig() {
    if (_configOperation == null || !_configFutureDone || !_configEventSeen)
      return;
    _configPending = false;
    _configOperation = null;
    if (identical(_error, _configError)) _error = null;
    _configError = null;
  }

  /// Explicitly acknowledges a displayed error; this never retries a command.
  void dismissError() {
    _requireTarget(ready: false);
    _error = null;
    _configError = null;
    _publish();
  }

  /// A null option is the existing formal boundary's Cancelled response.
  Future<void> answerPermission(
    AcpPermissionIdView id,
    AcpPermissionOptionId? optionId, {
    bool rememberForSession = false,
  }) async {
    final target = _requireTarget();
    final permission = _permissions.where((p) => p.id == id).firstOrNull;
    if (permission == null) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.stale,
        message: 'The ACP permission is no longer pending',
      );
    }
    if (optionId != null &&
        !permission.request.options.any((o) => o.optionId == optionId)) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.invalidOption,
        message: 'The ACP permission option was not offered',
      );
    }
    if (rememberForSession) {
      final hasAllowAlways = permission.request.options.any(
        (o) => o.kind == AcpPermissionOptionKindView.allowAlways,
      );
      final allowOnceOptions = permission.request.options
          .where((o) => o.kind == AcpPermissionOptionKindView.allowOnce)
          .toList(growable: false);
      final uniqueAllowOnce = allowOnceOptions.length == 1
          ? allowOnceOptions.single.optionId
          : null;
      final ambiguousAllowOnce =
          uniqueAllowOnce != null &&
          permission.request.options
                  .where((o) => o.optionId == uniqueAllowOnce)
                  .length >
              1;
      if (!permission.canRememberForSession ||
          hasAllowAlways ||
          uniqueAllowOnce == null ||
          ambiguousAllowOnce ||
          optionId != uniqueAllowOnce) {
        throw AcpBusinessFailureView(
          kind: AcpBusinessFailureKindView.invalidOption,
          message: 'This ACP permission cannot be remembered for the session',
        );
      }
    }
    if (!_answering.add(id)) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'The ACP permission answer is already pending',
      );
    }
    try {
      await _client.answerPermission(
        AcpPermissionAnswerRequestView(
          target: target,
          permissionId: id,
          optionId: optionId,
          rememberForSession: rememberForSession,
        ),
      );
      if (!_disposing && _permissions.any((p) => identical(p, permission))) {
        _permissions = List.unmodifiable(
          _permissions.where((p) => !identical(p, permission)),
        );
        _publish();
      }
    } catch (error) {
      if (!_disposing) {
        _error = error;
        _publish();
      }
      rethrow;
    } finally {
      _answering.remove(id);
    }
  }

  Future<void> answerHostInteraction(
    AcpHostInteractionAnswerRequestView request,
  ) async {
    final target = _requireTarget();
    if (request.target != target ||
        request.interactionId != state.pendingHostInteraction?.id) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.stale,
        message: 'The ACP host interaction is no longer pending',
      );
    }
    if (_hostInteractionAnswerId == request.interactionId) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.busy,
        message: 'The ACP host interaction answer is already pending',
      );
    }

    _hostInteractionAnswerId = request.interactionId;
    try {
      final response = _client.answerHostInteraction(request);
      _publish();
      // Successful submission stays disabled until workflow observation retires it.
      await response;
    } catch (_) {
      if (!_disposing && _hostInteractionAnswerId == request.interactionId) {
        _hostInteractionAnswerId = null;
        _publish();
      }
      rethrow;
    }
  }

  Future<void> interrupt({AcpInterruptRequestView? expected}) async {
    // An explicit SDK cleanup retry may address the original stopping run.
    // It must never replace a target frozen by the UI.
    if (expected == null &&
        _activity.kind == AcpSessionActivityKind.stopping &&
        _activity.promptRun != null &&
        _activity.promptRun == _stoppingRun) {
      await _interruptRun(_activity.promptRun!);
      return;
    }
    final current = state.interruptTarget;
    if (current == null ||
        (expected != null &&
            (expected.target != current.target ||
                expected.run != current.run))) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.notReady,
        message: 'No qualified ACP run is available to interrupt',
      );
    }
    await _interruptRun(current.run);
  }

  Future<void> _interruptRun(AcpRunIdView run) async {
    final target = _requireTarget();
    await _client.interrupt(AcpInterruptRequestView(target: target, run: run));
    if (!_disposing && _target == target && _activeRun == run) {
      // The SDK has already cancelled this run's permissions; the ordered
      // observation may deliver RunStopping after the command receipt.
      _stoppingRun = run;
      _permissions = const [];
      _publish();
    }
  }

  Future<AcpBusinessCloseView> closeMember() async {
    final target = _requireTarget(ready: false);
    final result = await _client.closeMember(target);
    if (!_disposing && result.localComplete) {
      _ready = false;
      _metricsLive = false;
      _permissions = const [];
      _publish();
    }
    return result;
  }

  Future<void> _retireObservation() async {
    _disposing = true;
    await _observation.close();
    await _pump;
  }

  Future<void> _dispose() async {
    await _retireObservation();
    if (!_released) {
      _released = true;
      _source.close();
    }
  }
}

enum _AcpPendingSend { prompt, composer }

final class _ComposerPresentation {
  _ComposerPresentation(AcpComposerRequest request)
    : operationId = request.operationId,
      targetInstance = request.target.instance,
      sessionReferences = request.sessionReferences,
      submittedContent = List.unmodifiable([
        if (request.text.isNotEmpty) AcpTextContentView(text: request.text),
      ]),
      _pendingAttachments = List.unmodifiable([
        for (final (slot, attachment) in request.attachments.indexed)
          AcpSubmittedAttachment(
            slot: slot,
            filename: attachment.filename,
            mediaType: attachment.mediaType,
            delivery: AcpAttachmentDelivery.direct,
            localPath: attachment.modality == AttachmentModalityView.image
                ? attachment.localPath
                : null,
            previewBytes: attachment.modality == AttachmentModalityView.image
                ? attachment.previewBytes
                : null,
          ),
      ]) {
    unawaited(
      result.future.then<void>((_) {}, onError: (Object _, StackTrace _) {}),
    );
  }
  final String operationId;
  final BigInt targetInstance;
  final List<AcpContentBlockView> submittedContent;
  final List<SessionReference> sessionReferences;
  List<AcpSubmittedAttachment> _pendingAttachments;
  int? entryIndex;
  AcpComposerReceipt? _receipt;
  Completer<AcpPreparedComposer?>? preparation = Completer();
  Future<bool>? cancellation;
  final result = Completer<AcpComposerReceipt>();

  void acceptReceipt(AcpComposerReceipt receipt) {
    _receipt = receipt;
    _pendingAttachments = const [];
  }

  Future<bool> cancel() => cancellation ??= _cancel();

  Future<bool> _cancel() async {
    final preparation = this.preparation;
    if (preparation == null) return false;
    final handle = await preparation.future;
    return handle == null || await handle.cancel();
  }

  AcpConversationMessageItem snapshot([
    List<AcpConversationMessagePart> parts = const [
      AcpConversationMessagePart._(AcpEntryKindView.user, []),
    ],
  ]) => AcpConversationMessageItem._(
    parts,
    operationId: operationId,
    targetInstance: targetInstance,
    submittedContent: submittedContent,
    sessionReferences: sessionReferences,
    submittedAttachments:
        _receipt?.submittedPresentation ?? _pendingAttachments,
    run: _receipt?.run,
  );
}

/// The pending tail has no session entry position until the backend admits it.
final class _AcpContentWithProvisional
    extends ListBase<AcpConversationContentItem> {
  _AcpContentWithProvisional(this._entries, this._provisional);

  final List<AcpConversationContentItem> _entries;
  final List<AcpConversationContentItem> _provisional;

  @override
  int get length => _entries.length + _provisional.length;

  @override
  set length(int value) => throw UnsupportedError('Immutable ACP content');

  @override
  AcpConversationContentItem operator [](int index) => index < _entries.length
      ? _entries[index]
      : _provisional[index - _entries.length];

  @override
  void operator []=(int index, AcpConversationContentItem value) =>
      throw UnsupportedError('Immutable ACP content');
}
