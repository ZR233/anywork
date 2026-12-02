part of 'acp_session_client.dart';

enum AcpConversationHistory {
  newSession,
  loadReplay,
  resumedWithoutHistory,
  residentWithoutObservation,
  incomplete,
}

enum AcpConversationMessageKind { user, assistant, thought }

sealed class AcpConversationContentItem {
  const AcpConversationContentItem();
}

/// Consecutive chunks retain their original blocks, IDs and metadata.
final class AcpConversationMessageItem extends AcpConversationContentItem {
  const AcpConversationMessageItem._(
    this.kind,
    this.chunks, {
    this.submittedContent,
  });
  final AcpConversationMessageKind kind;

  /// Original peer chunks, including any context added outside the Client.
  final List<AcpContentChunkView> chunks;

  /// Original local submission, also retained with its qualified peer echo.
  /// This provenance is never persisted.
  final List<AcpContentBlockView>? submittedContent;
}

// Rust retains the order of all raw message chunks, including hidden blocks,
// and retains each tool at its first occurrence when it folds subsequent patches.
typedef _AcpSubmissionAnchor = ({int messageOrdinal, AcpToolCallId? tool});

/// Local provenance is scoped to one Rust target.
final class _AcpLocalSubmission {
  _AcpLocalSubmission(this.item, this.anchor);

  final AcpConversationMessageItem item;
  final _AcpSubmissionAnchor anchor;
  AcpRunIdView? admittedRun;
  bool awaitingEcho = true;
  int? echoChunk;
}

/// A partial tool update never invents missing title, kind or status values.
final class AcpConversationToolItem extends AcpConversationContentItem {
  const AcpConversationToolItem._(this.toolCallId, this.fields, this.meta);
  final AcpToolCallId toolCallId;
  final AcpToolCallUpdateFieldsView fields;
  final AcpJsonObject? meta;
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
  ({double amount, String currency})? cost,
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
    this.activeRun,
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
    this.workflowState,
    this.activeSkills = const [],
    this.latestUsage,
    this.previousContextUsed,
    this.latestCost,
    this.textPerformance,
    this.measuredTokensPerSecond,
    this.metricsLive = false,
    this.serverInfo,
    this.snapshotConfig = const [],
    this.lastStopReasonRaw,
    this.completedTurns,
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
  final AcpRunIdView? activeRun;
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
  final AcpWorkflowStateView? workflowState;
  final List<String> activeSkills;
  final AcpConversationUsage? latestUsage;
  final BigInt? previousContextUsed;
  final ({double amount, String currency})? latestCost;
  final AcpTextPerformanceView? textPerformance;

  /// The qualified measured rate when no newer text estimate takes precedence.
  final double? measuredTokensPerSecond;

  final bool metricsLive;
  final AcpServerInfoView? serverInfo;
  final List<AcpConfigItemSnapshotView> snapshotConfig;
  final String? lastStopReasonRaw;
  final int? completedTurns;
  final DateTime? snapshotUpdatedAt;
  final DateTime? usageUpdatedAt;
  final DateTime? costUpdatedAt;
  final DateTime? textPerformanceUpdatedAt;
  final List<AcpPermissionEventView> pendingPermissions;
  final bool hostInteractionAnswerPending;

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
    List<_AcpLocalSubmission>? previousSubmissions,
  }) : _retainedContent = retainedContent,
       _retainedContentTarget = retainedContentTarget,
       _previousTarget = previousTarget,
       _previousCompleted = previousCompleted,
       _previousHistory = previousHistory,
       _previousSubmissions = previousSubmissions,
       _history = switch (intent) {
         AcpNewIntentView() ||
         AcpDraftIntentView() => AcpConversationHistory.newSession,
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
  List<_AcpLocalSubmission>? _previousSubmissions;
  final _localSubmissions = <_AcpLocalSubmission>[];
  final _replayEchoes = <int, _AcpLocalSubmission>{};
  final _replayLocalBubbles =
      <_AcpSubmissionAnchor, List<_AcpLocalSubmission>>{};
  int _messageChunkOrdinal = 0;
  AcpToolCallId? _trailingTool;
  _AcpSubmissionAnchor get _submissionAnchor =>
      (messageOrdinal: _messageChunkOrdinal, tool: _trailingTool);
  List<AcpConversationContentItem>? _retainedContent;
  bool _openFailed = false;
  final Completer<void> _accepted = Completer<void>();
  late final LatestValue<AcpConversationState> _source = LatestValue(
    _snapshot(),
  );
  Future<void>? _pump;
  bool _disposing = false;
  bool _released = false;
  ({int index, _AcpLocalSubmission submission})? _pendingUserEcho;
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
  bool _sendPending = false;
  AcpRunIdView? _activeRun;
  AcpCompletedRunView? _lastCompleted;
  Object? _error;
  Object? _configError;
  AcpObservationGapView? _observationGap;
  bool _observationEnded = false;
  bool _disconnected = false;
  bool? _hasObservation;
  AcpConversationHistory _history;
  final _content = _AcpContentBuffer<AcpConversationContentItem>();
  ({
    int index,
    AcpConversationMessageKind kind,
    _AcpContentBuffer<AcpContentChunkView> chunks,
    List<AcpContentBlockView>? submittedContent,
  })?
  _messageInProgress;
  List<AcpSessionConfigOptionView>? _configOptions;
  AcpSessionModeStateView? _modes;
  AcpPlanView? _plan;
  AcpWorkflowStateView? _workflowState;
  List<String> _activeSkills = const [];
  AcpConversationUsage? _latestUsage;
  bool _usageFromAccepted = false;
  BigInt? _previousContextUsed;
  ({double amount, String currency})? _latestCost;
  AcpTextPerformanceView? _textPerformance;
  AcpRunIdView? _textPerformanceRun;
  AcpMeasuredThroughputView? _measuredThroughput;
  AcpRunIdView? _retainedSpeedThroughRun;
  bool _metricsLive = false;
  AcpServerInfoView? _serverInfo;
  List<AcpConfigItemSnapshotView> _snapshotConfig = const [];
  String? _lastStopReasonRaw;
  int? _completedTurns;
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
    activeRun: _activeRun,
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
    content: _retainedContent ?? _content.snapshot(),
    configOptions: _configOptions,
    modes: _modes,
    plan: _plan,
    workflowState: _workflowState,
    activeSkills: _activeSkills,
    latestUsage: _latestUsage,
    previousContextUsed: _previousContextUsed,
    latestCost: _latestCost,
    textPerformance: _textPerformance,
    measuredTokensPerSecond: switch (_measuredThroughput) {
      (:final outputTokens, :final responseMillis, run: _, calls: _) =>
        outputTokens.toDouble() * 1000 / responseMillis.toDouble(),
      null => null,
    },
    metricsLive: _metricsLive,
    serverInfo: _serverInfo,
    snapshotConfig: _snapshotConfig,
    lastStopReasonRaw: _lastStopReasonRaw,
    completedTurns: _completedTurns,
    snapshotUpdatedAt: _snapshotUpdatedAt,
    usageUpdatedAt: _usageUpdatedAt,
    costUpdatedAt: _costUpdatedAt,
    textPerformanceUpdatedAt: _textPerformanceUpdatedAt,
    pendingPermissions: _permissions,
    hostInteractionAnswerPending: _hostInteractionAnswerId != null,
  );

  void _publish() {
    _flushMessage();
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
            :final historyIncomplete,
            :final activeRun,
            :final infoSnapshot,
            :final workflowState,
            :final activeSkills,
          ):
            if (_target != null) throw StateError('Duplicate ACP Accepted');
            _target = target;
            _hasObservation = hasObservation;
            _activeRun = activeRun;
            final sameInstance = target == _previousTarget;
            // One real terminal fact survives observation handoff only within
            // the exact product instance. Live run/responders come from Accepted.
            if (sameInstance) {
              _lastCompleted = _previousCompleted;
              _history = _previousHistory ?? _history;
              _prepareLocalReplay(hasObservation: hasObservation);
            }
            _previousSubmissions = null;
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
    // The resident snapshot is already qualified by the original owner.
    if (snapshot.measuredThroughput case final throughput?
        when _hasValidThroughput(throughput)) {
      _measuredThroughput = throughput;
      if (_hasObservation == true) {
        _retainedSpeedThroughRun = throughput.run;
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

  void _prepareLocalReplay({required bool hasObservation}) {
    final submissions = _previousSubmissions;
    if (submissions == null) return;
    for (final submission in submissions) {
      final echo = submission.echoChunk;
      if (echo == null && submission.admittedRun == null) continue;
      _localSubmissions.add(submission);
      if (!hasObservation) continue;
      if (echo == null) {
        (_replayLocalBubbles[submission.anchor] ??= []).add(submission);
      } else {
        _replayEchoes[echo] = submission;
      }
    }
    _restoreLocalBubbles();
  }

  void _restoreLocalBubbles() {
    final local = _replayLocalBubbles.remove(_submissionAnchor);
    if (local == null) return;
    _finishMessage();
    for (final submission in local) {
      // Only resume an unfinished send/echo handshake when Accepted confirms
      // the very run admitted for this local submission on the same target.
      if (submission.awaitingEcho &&
          submission.admittedRun != null &&
          submission.admittedRun == _activeRun) {
        _pendingUserEcho = (index: _content.length, submission: submission);
      }
      _content.add(submission.item);
    }
  }

  void _retirePendingUserEcho() {
    _pendingUserEcho?.submission.awaitingEcho = false;
    _pendingUserEcho = null;
  }

  void _loseObservation() {
    _observationEnded = true;
    _ready = false;
    _metricsLive = false;
    // Release the index in this display without retiring the original handshake.
    _pendingUserEcho = null;
    // The protocol owner cancels responders whose observation is lost.
    _permissions = const [];
  }

  void _event(AcpSessionEventView event) {
    if (event is! AcpUpdateEventView &&
        event is! AcpContentPageEventView &&
        event is! AcpWorkflowStateUpdatedEventView &&
        event is! AcpActiveSkillsUpdatedEventView &&
        event is! AcpMeasuredThroughputUpdatedEventView &&
        !(event is AcpReadyEventView && _activeRun != null) &&
        event is! AcpCompletedEventView) {
      _finishMessage();
    }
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
        _pendingUserEcho = null;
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
        _permissions = List.unmodifiable([..._permissions, event]);
      case AcpCompletedEventView(:final completed):
        final run = completed.run;
        if (_retainedSpeedThroughRun == run) _retainedSpeedThroughRun = null;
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
        // A duplicate of the replay-cut completion has no live boundary.
        if (run == _lastCompleted?.run) break;
        _finishMessage();
        final previous = _lastCompleted?.run ?? _measuredThroughput?.run;
        // An older completion cannot clear a newer pending send or roll back
        // the completed run that qualifies a measurement.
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
        _retirePendingUserEcho();
        _activeRun = null;
        _sendPending = false;
        _permissions = const [];
      case AcpMeasuredThroughputUpdatedEventView(:final throughput):
        if (_lastCompleted
            case AcpCompletedRunView(
              :final run,
              result: AcpSuccessView<AcpPromptResponseView>(
                value: AcpPromptResponseView(
                  stopReason: AcpStopReasonView.endTurn,
                ),
              ),
            )
            when run == throughput.run &&
                _hasObservation == true &&
                !_disconnected &&
                !_sendPending &&
                _activeRun == null &&
                !_isStaleRun(run, _textPerformanceRun) &&
                _hasValidThroughput(throughput)) {
          _measuredThroughput = throughput;
        }
      case AcpWorkflowStateUpdatedEventView(:final state):
        _acceptWorkflowState(state);
      case AcpActiveSkillsUpdatedEventView(:final activeSkills):
        _activeSkills = activeSkills;
      case AcpGapEventView(:final gap):
        _observationGap = gap;
        _loseObservation();
      case AcpContentPageEventView(:final updates):
        // This includes a real boundary at the replay tail. Replacement Ready
        // can then keep the current run live without joining two messages.
        if (updates.isEmpty) _finishMessage();
        for (final notification in updates) {
          _update(notification.update, replaying: !_ready);
        }
      case AcpUpdateEventView(
        :final update,
        :final textPerformance,
        :final textPerformanceRun,
      ):
        if (textPerformance != null &&
            _useTextPerformance(textPerformance, textPerformanceRun)) {
          _metricsLive =
              !(_history == AcpConversationHistory.loadReplay && !_ready);
        }
        _update(update.update, replaying: !_ready);
    }
  }

  static bool _hasValidThroughput(AcpMeasuredThroughputView throughput) =>
      throughput.outputTokens > BigInt.zero &&
      throughput.responseMillis > BigInt.zero &&
      throughput.calls > BigInt.zero;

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

  bool _useTextPerformance(
    AcpTextPerformanceView performance,
    AcpRunIdView? run,
  ) {
    if (run == null) {
      if (_retainedSpeedThroughRun != null) return false;
    } else {
      if (_isStaleRun(run, _textPerformanceRun) ||
          _isStaleRun(run, _lastCompleted?.run) ||
          _isStaleRun(run, _activeRun) ||
          _isStaleRun(run, _measuredThroughput?.run)) {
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
    if (!_disconnected &&
        performance.estimatedOutputTokens > 0 &&
        performance.responseMillis > 0 &&
        _measuredThroughput?.run != run) {
      _measuredThroughput = null;
    }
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

  void _update(AcpSessionUpdateView update, {required bool replaying}) {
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
    final isMessage =
        update is AcpUserMessageChunkView ||
        update is AcpAgentMessageChunkView ||
        update is AcpAgentThoughtChunkView;
    if (isMessage) {
      _messageChunkOrdinal++;
      _trailingTool = null;
    } else {
      _finishMessage();
    }
    switch (update) {
      case AcpUserMessageChunkView(:final chunk):
        if (_isHiddenHostStateChunk(chunk)) {
          break;
        }
        final knownEcho = replaying
            ? _replayEchoes.remove(_messageChunkOrdinal)
            : null;
        final provisional = knownEcho == null ? _pendingUserEcho : null;
        final submission = knownEcho ?? provisional?.submission;
        if (provisional != null) {
          _finishMessage();
          _retirePendingUserEcho();
          _content.removeAt(provisional.index);
          provisional.submission.echoChunk = _messageChunkOrdinal;
        }
        if (submission != null) _finishMessage();
        _message(
          AcpConversationMessageKind.user,
          chunk,
          submittedContent: submission?.item.submittedContent,
        );
      case AcpAgentMessageChunkView(:final chunk):
        _retirePendingUserEcho();
        _message(AcpConversationMessageKind.assistant, chunk);
      case AcpAgentThoughtChunkView(:final chunk):
        _retirePendingUserEcho();
        _message(AcpConversationMessageKind.thought, chunk);
      case AcpToolCallSessionUpdateView(:final toolCall):
        _retirePendingUserEcho();
        _tool(
          toolCall.toolCallId,
          AcpToolCallUpdateFieldsView(
            title: toolCall.title,
            name: toolCall.name,
            kind: toolCall.kind,
            status: toolCall.status,
            content: toolCall.content,
            locations: toolCall.locations,
            rawInput: toolCall.rawInput,
            rawOutput: toolCall.rawOutput,
          ),
          toolCall.meta,
          replace: true,
        );
      case AcpToolCallChangedView(:final toolCall):
        _retirePendingUserEcho();
        _tool(toolCall.toolCallId, toolCall.fields, toolCall.meta);
      case AcpPlanView():
        _plan = update;
      case AcpConfigOptionsUpdateView(:final configOptions):
        _configOptions = configOptions;
      case AcpCurrentModeUpdateView(:final currentModeId):
        _mode(currentModeId);
      case AcpAvailableCommandsUpdateView() ||
          AcpSessionInfoUpdateView() ||
          AcpUsageUpdateView() ||
          AcpNoticeView() ||
          AcpCompactionUpdateView() ||
          AcpCompactionSummaryChunkView():
        _content.add(AcpConversationUpdateItem._(update));
    }
    if (replaying) _restoreLocalBubbles();
  }

  void _message(
    AcpConversationMessageKind kind,
    AcpContentChunkView chunk, {
    List<AcpContentBlockView>? submittedContent,
  }) {
    if (_messageInProgress case final pending?
        when pending.kind == kind &&
            pending.chunks.last.messageId == chunk.messageId) {
      pending.chunks.add(chunk);
      return;
    }
    _flushMessage();
    _messageInProgress = (
      index: _content.length,
      kind: kind,
      chunks: _AcpContentBuffer<AcpContentChunkView>()..add(chunk),
      submittedContent: submittedContent,
    );
  }

  void _flushMessage() {
    final pending = _messageInProgress;
    if (pending == null) return;
    final chunks = pending.chunks.snapshot();
    final index = pending.index;
    if (index < _content.length &&
        identical(
          (_content[index] as AcpConversationMessageItem).chunks,
          chunks,
        )) {
      return;
    }
    final message = AcpConversationMessageItem._(
      pending.kind,
      chunks,
      submittedContent: pending.submittedContent,
    );
    if (index == _content.length) {
      _content.add(message);
    } else {
      _content[index] = message;
    }
  }

  void _finishMessage() {
    _flushMessage();
    _messageInProgress = null;
  }

  void _tool(
    AcpToolCallId id,
    AcpToolCallUpdateFieldsView fields,
    AcpJsonObject? meta, {
    bool replace = false,
  }) {
    final index = _content.indexWhere(
      (item) => item is AcpConversationToolItem && item.toolCallId == id,
    );
    final previous = index < 0
        ? null
        : _content[index] as AcpConversationToolItem;
    final old = replace ? null : previous?.fields;
    final item = AcpConversationToolItem._(
      id,
      AcpToolCallUpdateFieldsView(
        title: fields.title ?? old?.title,
        name: fields.name ?? old?.name,
        kind: fields.kind ?? old?.kind,
        status: fields.status ?? old?.status,
        content: fields.content ?? old?.content,
        locations: fields.locations ?? old?.locations,
        rawInput: fields.rawInput ?? old?.rawInput,
        rawOutput: fields.rawOutput ?? old?.rawOutput,
      ),
      replace ? meta : meta ?? previous?.meta,
    );
    if (index < 0) {
      _content.add(item);
      _trailingTool = id;
    } else {
      _content[index] = item;
    }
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

  Future<AcpRunIdView> send(List<AcpContentBlockView> content) async {
    final target = _requireTarget();
    if (_configPending ||
        _configError != null ||
        _sendPending ||
        _activeRun != null) {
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
    _sendPending = true;
    _finishMessage();
    _retirePendingUserEcho();
    _AcpLocalSubmission? submission;
    if (content.isNotEmpty) {
      final provisional = AcpConversationMessageItem._(
        AcpConversationMessageKind.user,
        List.unmodifiable(
          content.map((block) => AcpContentChunkView(content: block)),
        ),
        submittedContent: List.unmodifiable(content),
      );
      submission = _AcpLocalSubmission(provisional, _submissionAnchor);
      _localSubmissions.add(submission);
      _pendingUserEcho = (index: _content.length, submission: submission);
      _content.add(provisional);
    }
    _publish();
    try {
      final run = await _client.prompt(
        AcpPromptRequestView(target: target, content: content),
      );
      submission?.admittedRun = run;
      if (!_disposing && generation == _sendGeneration) {
        _sendPending = false;
        if (_lastCompleted?.run != run) _activeRun = run;
        _publish();
      }
      return run;
    } catch (error) {
      if (submission != null && submission.echoChunk == null) {
        _localSubmissions.remove(submission);
      }
      if (!_disposing && generation == _sendGeneration) {
        _retirePendingUserEcho();
        _sendPending = false;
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

  static bool _isHiddenHostStateChunk(AcpContentChunkView chunk) {
    final audience = chunk.content.annotations?.audience;
    final assistantOnly =
        audience != null &&
        audience.contains(AcpContentRoleView.assistant) &&
        !audience.contains(AcpContentRoleView.user);
    if (!assistantOnly) return false;
    if (chunk.content case AcpTextContentView(:final text)) {
      return text.startsWith('[Studio Host State]');
    }
    return false;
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
    AcpPermissionOptionId? optionId,
  ) async {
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

  Future<void> interrupt() async {
    final target = _requireTarget();
    final run = _activeRun;
    final generation = _sendGeneration;
    if (run == null) {
      throw AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.notReady,
        message: 'No qualified ACP run is available to interrupt',
      );
    }
    await _client.interrupt(AcpInterruptRequestView(target: target, run: run));
    if (!_disposing &&
        generation == _sendGeneration &&
        (_activeRun == run || _lastCompleted?.run == run)) {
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
