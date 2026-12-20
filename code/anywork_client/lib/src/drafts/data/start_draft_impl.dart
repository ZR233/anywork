import 'dart:async';

import '../../../acp_sessions.dart';
import '../../../accounts.dart';
import '../../../models.dart';
import '../../observation/latest_value.dart';
import '../../observation/read_model.dart';
import '../../studio/commands/command_lane.dart';
import '../../studio/model_route_queries.dart';
import '../domain/draft_owners.dart';
import '../domain/session_draft_transport.dart';
import 'composer_draft_impl.dart';
import 'drafts_dependencies.dart';

/// Mirrors the one Rust-owned new-session draft across project and route changes.
final class StartSessionDraftImpl extends ReadModel<StartSessionDraft>
    implements StartSessionDraftOwner {
  StartSessionDraftImpl(this._dependencies) : super(const StartSessionDraft()) {
    final accounts = _dependencies.accountSummaries;
    _accountObservation = accounts?.watch((_) {
      if (_project.acpAccountId case final account?) {
        final stored = _saved?.edit.backend;
        if (_editable &&
            stored is AcpSessionDraftBackend &&
            stored.accountId == account &&
            _connectionRevision(account) != stored.connectionRevision) {
          _changed();
        }
        unawaited(_readAcpConfiguration());
      }
    });
  }

  final DraftsDependencies _dependencies;
  final _writes = CommandLane();
  final _config = LatestValue<DraftAcpCacheState?>(null);
  final _submissions = LatestValue<Map<String, List<ComposerSubmission>>>(
    const {},
  );
  Observation? _accountObservation;
  Observation? _authObservation;
  AccountDemand? _authDemand;
  SavedSessionDraft? _saved;
  SessionDraftStartRequest? _pendingStart;
  ({String inputId, int editVersion})? _rejectedStart;
  Future<bool>? _submission;
  Future<void>? _closing;
  Timer? _saveTimer;
  bool _exitRequested = false;
  String? _workspaceId;
  StartSessionProjectDraft _project = const StartSessionProjectDraft();
  Map<AcpConfigId, AcpSessionConfigValueView> _acpSelections = const {};
  AcpModeId? _acpMode;
  int _editVersion = 0;
  int _savedVersion = 0;
  int _configGeneration = 0;
  bool _closed = false;

  SessionDraftTransport get _transport {
    final transport = _dependencies.transport;
    if (transport is SessionDraftTransport)
      return transport as SessionDraftTransport;
    throw StateError('The Studio draft transport is unavailable');
  }

  bool get _editable =>
      !_closed &&
      !_exitRequested &&
      !_dependencies.isClosed &&
      _submission == null &&
      _pendingStart == null;

  @override
  ValueObservation<DraftAcpCacheState?> get acpConfiguration => _config;
  @override
  Map<AcpConfigId, AcpSessionConfigValueView> get acpSelections =>
      Map.unmodifiable(_acpSelections);
  @override
  AcpModeId? get acpMode => _acpMode;

  @override
  ValueObservation<Map<String, List<ComposerSubmission>>> get submissions =>
      _submissions;

  Future<bool> _switchWorkspaceLocked(String workspaceId) async {
    final previousWorkspaceId = _workspaceId;
    final changed = previousWorkspaceId != workspaceId;
    if (!changed && _saved != null) return false;
    if (changed && _pendingStart == null) {
      // Flush any debounced edit belonging to the previous workspace before
      // switching to the target workspace's independent draft scope.
      if (previousWorkspaceId != null &&
          _saved != null &&
          _editVersion != _savedVersion) {
        _saveTimer?.cancel();
        _saveTimer = null;
        try {
          await _save();
        } catch (_) {
          // Best-effort flush of previous workspace draft before switching.
        }
      }
      if (_closed || _exitRequested || _dependencies.isClosed) return false;
      _saveTimer?.cancel();
      _saveTimer = null;
      _saved = null;
      _project = const StartSessionProjectDraft();
      _acpSelections = const {};
      _acpMode = null;
      _config.publish(null);
      _editVersion = 0;
      _savedVersion = 0;
      state = state.copyWith(
        modelIntents: const {},
        effortIntents: const {},
        serviceTierIntents: const {},
      );
      _dependencies.attachments.showSessionDraft(
        const ComposerThreadState.idle(),
      );
    }
    _workspaceId = workspaceId;
    if (changed) _publish();
    return changed;
  }

  @override
  Future<void> open(String workspaceId) async {
    if (_closed || _exitRequested || _dependencies.isClosed) return;
    if (_workspaceId == workspaceId && _saved != null) return;
    try {
      await _writes.enqueue(() async {
        if (_closed || _exitRequested || _dependencies.isClosed) return;
        if (_workspaceId == workspaceId && _saved != null) return;
        final changed = await _switchWorkspaceLocked(workspaceId);
        if (_closed || _exitRequested || _dependencies.isClosed) return;
        final draft = await _load(workspaceId: workspaceId);
        if (draft.activeStart case final request?
            when _pendingStart == request) {
          final navigation = _dependencies.selectionNavigationGeneration
              ?.call();
          final result = await _transport.readSessionDraftStart(request);
          if (result == null) {
            _pendingStart = null;
            _preparation(request.workspaceId, null);
            _publish();
          } else if (result is! SessionDraftStartPending) {
            await _settle(draft, request, result, navigation);
            return;
          }
        }
        if (_editable && _workspaceId == workspaceId) {
          final selected = _dependencies.project.value.projects?.values
              .where((project) => project.id == workspaceId)
              .firstOrNull;
          var adjusted = false;
          if (selected?.isStandalone == true &&
              _project.workspaceMode.isWorktree) {
            _project = _project.copyWith(
              workspaceMode: ThreadWorkspaceMode.local,
              worktreeBaseRef: null,
            );
            adjusted = true;
          } else if (changed &&
              _saved?.edit.workspaceId != workspaceId &&
              _project.worktreeBaseRef != null) {
            // 起始引用属于被切换走的项目仓库；新项目从仓库 `HEAD` 开始。
            _project = _project.copyWith(worktreeBaseRef: null);
            adjusted = true;
          }
          if (adjusted) {
            _publish();
            _editVersion++;
            _scheduleSave();
          }
        }
      });
      if (_project.acpAccountId != null) {
        _observeAuth();
        await _readAcpConfiguration();
      }
    } catch (error) {
      _dependencies.attachments.reportNewThreadFailure(workspaceId, error);
    }
  }

  Future<SavedSessionDraft> _load({String? workspaceId}) async {
    if (_saved case final saved?) return saved;
    final fresh = await _transport.openSessionDraft(
      workspaceId: workspaceId ?? _workspaceId,
    );
    _saved = fresh;
    if (fresh.activeStart case final request?) {
      _pendingStart = request;
      _preparation(
        request.workspaceId,
        NewThreadPreparation(
          workspaceId: request.workspaceId,
          inputId: request.operationId,
          workspaceMode: fresh.edit.project.workspaceMode,
          phase: NewThreadPreparationPhase.unknownOutcome,
        ),
      );
    }
    if (_editVersion == _savedVersion) {
      _project = fresh.edit.project;
      switch (fresh.edit.backend) {
        case AcpSessionDraftBackend(:final selections, :final legacyMode):
          _acpSelections = selections;
          _acpMode = legacyMode;
          state = state.copyWith(
            modelIntents: const {},
            effortIntents: const {},
            serviceTierIntents: const {},
          );
        case NativeSessionDraftBackend(:final route, :final serviceTier):
          if (route != null) {
            state = state.copyWith(
              modelIntents: {
                route.modeId.id: StartSessionModelIntent(
                  accountId: route.accountId,
                  modelId: route.modelId,
                ),
              },
              effortIntents: {route.modeId.id: route.effort},
              serviceTierIntents: {
                if (serviceTier != null) route.modeId.id: serviceTier,
              },
            );
          } else {
            state = state.copyWith(
              modelIntents: const {},
              effortIntents: const {},
              serviceTierIntents: const {},
            );
          }
      }
    }
    _publish();
    _showAttachments(fresh);
    return fresh;
  }

  void _publish() {
    state = state.copyWith(
      project: _project,
      frozen: _pendingStart != null,
      revision: state.revision + 1,
    );
  }

  void _showAttachments(SavedSessionDraft draft) =>
      _dependencies.attachments.showSessionDraft(
        ComposerThreadState.idle(
          attachments: draft.attachmentReferences(_transport),
        ),
      );

  void _edit(String workspaceId, StartSessionProjectDraft project) {
    if (!_editable) return;
    if (_workspaceId == workspaceId && _project == project) return;
    _workspaceId = workspaceId;
    _project = project;
    _changed();
  }

  void _changed() {
    _editVersion++;
    _publish();
    _scheduleSave();
  }

  void _scheduleSave() {
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 300), () {
      _saveTimer = null;
      unawaited(
        _writes
            .enqueue(_save)
            .then<void>(
              (_) {},
              onError: (Object error, StackTrace stack) {
                if (_workspaceId case final workspace?) {
                  _dependencies.attachments.reportNewThreadFailure(
                    workspace,
                    error,
                  );
                }
              },
            ),
      );
    });
  }

  int? _connectionRevision(String accountId) => _dependencies
      .accountSummaries
      ?.value
      .account(AcpAccountIdentity(accountId))
      ?.acpConnectionRevision;

  SessionDraftEdit _currentEdit({ModeModelRouteView? resolvedRoute}) {
    final project = _project;
    final accountId = project.acpAccountId;
    ModeModelRouteView? nativeRoute;
    if (accountId == null) {
      nativeRoute =
          resolvedRoute ??
          overlayStartSessionRoute(
            mode: project.mode,
            laneRoute: ModelRouteQueries.modeRoute(
              _dependencies.settings.value.canonical?.modeModelRoutes ??
                  const [],
              project.mode,
            ),
            modelIntent: state.modelIntentFor(project.mode),
            effortIntent: state.effortIntentFor(project.mode),
          );
    }
    return SessionDraftEdit(
      workspaceId: _workspaceId,
      project: project,
      backend: accountId == null
          ? NativeSessionDraftBackend(
              route: nativeRoute,
              serviceTier: state.serviceTierIntents[project.mode.id],
            )
          : AcpSessionDraftBackend(
              accountId: accountId,
              connectionRevision:
                  _connectionRevision(accountId) ??
                  switch (_saved?.edit.backend) {
                    AcpSessionDraftBackend(
                      accountId: final savedAccount,
                      :final connectionRevision,
                    )
                        when savedAccount == accountId =>
                      connectionRevision,
                    _ => throw StateError('The ACP account is unavailable'),
                  },
              selections: _acpSelections,
              legacyMode: _acpMode,
            ),
    );
  }

  Future<SavedSessionDraft> _save({ModeModelRouteView? resolvedRoute}) async {
    _saveTimer?.cancel();
    _saveTimer = null;
    var saved = await _load();
    final savedRoute = switch (saved.edit.backend) {
      NativeSessionDraftBackend(:final route) => route,
      AcpSessionDraftBackend() => null,
    };
    if (resolvedRoute != null &&
        _savedVersion == _editVersion &&
        (savedRoute?.modeId != resolvedRoute.modeId ||
            savedRoute?.accountId != resolvedRoute.accountId ||
            savedRoute?.modelId != resolvedRoute.modelId ||
            savedRoute?.effort != resolvedRoute.effort)) {
      _editVersion++;
    }
    while (_savedVersion != _editVersion) {
      final version = _editVersion;
      final edit = _currentEdit(resolvedRoute: resolvedRoute);
      saved = await _transport.saveSessionDraft(
        saved.threadId,
        saved.revision,
        edit,
      );
      _saved = saved;
      _savedVersion = version;
      if (version == _editVersion) {
        final normalized = saved.edit.project != _project;
        _project = saved.edit.project;
        if (saved.edit.backend case AcpSessionDraftBackend(
          :final selections,
          :final legacyMode,
        )) {
          _acpSelections = selections;
          _acpMode = legacyMode;
        }
        if (normalized) _publish();
      }
    }
    return saved;
  }

  @override
  void updateDraft(String workspaceId, String text) =>
      _edit(workspaceId, _project.copyWith(text: text));

  @override
  void setMode(String workspaceId, ThreadModeId mode) =>
      _edit(workspaceId, _project.copyWith(mode: mode));

  @override
  void setAcpService(String workspaceId, String? accountId) {
    if (!_editable || _project.acpAccountId == accountId) return;
    _acpSelections = const {};
    _acpMode = null;
    _edit(workspaceId, _project.copyWith(acpAccountId: accountId));
    _observeAuth();
    unawaited(_readAcpConfiguration());
  }

  @override
  Future<void> refreshAcpConfiguration() =>
      _readAcpConfiguration(refresh: true);

  void _observeAuth() {
    if (_project.acpAccountId == null) {
      _authObservation?.cancel();
      _authObservation = null;
      final demand = _authDemand;
      _authDemand = null;
      if (demand != null)
        unawaited(
          demand.release().catchError((Object error) {
            if (_workspaceId case final workspace?) {
              _dependencies.attachments.reportNewThreadFailure(
                workspace,
                error,
              );
            }
          }),
        );
      return;
    }
    final service = _dependencies.acp;
    if (service == null || _authObservation != null) return;
    _authDemand = service.observeAuth();
    _authObservation = service.auth.watch(
      (_) => unawaited(_readAcpConfiguration()),
    );
  }

  Future<void> _readAcpConfiguration({bool refresh = false}) async {
    final generation = ++_configGeneration;
    final accountId = _project.acpAccountId;
    final revision = accountId == null ? null : _connectionRevision(accountId);
    if (_config.value?.snapshot?.accountId != accountId ||
        _config.value?.snapshot?.connectionRevision != revision) {
      _config.publish(null);
    }
    if (accountId == null || revision == null || _closed) return;
    try {
      final value = await _transport.readDraftAcpConfiguration(
        accountId,
        revision,
        refresh: refresh,
      );
      if (!_closed && generation == _configGeneration) _config.publish(value);
    } catch (error) {
      if (!_closed && generation == _configGeneration && _workspaceId != null) {
        _dependencies.attachments.reportNewThreadFailure(_workspaceId!, error);
      }
    }
  }

  @override
  void setAcpConfig(AcpConfigId id, AcpSessionConfigValueView value) {
    if (!_editable || _project.acpAccountId == null) return;
    _acpSelections = {..._acpSelections, id: value};
    _changed();
  }

  @override
  void setAcpMode(AcpModeId id) {
    if (!_editable || _project.acpAccountId == null || _acpMode == id) return;
    _acpMode = id;
    _changed();
  }

  @override
  void setWorkspaceMode(String workspaceId, ThreadWorkspaceMode mode) {
    final workspace = _dependencies.project.value.projects?.values
        .where((project) => project.id == workspaceId)
        .firstOrNull;
    if (workspace?.isStandalone == true && mode.isWorktree) return;
    _edit(
      workspaceId,
      _project.copyWith(
        workspaceMode: mode,
        // 起始引用只属于 `worktree` 会话；`local` 模式没有该事实。
        worktreeBaseRef: mode.isWorktree ? _project.worktreeBaseRef : null,
      ),
    );
  }

  @override
  void setWorktreeBaseRef(String workspaceId, String? baseRef) {
    final normalized = switch (baseRef?.trim()) {
      null => null,
      '' => null,
      final value => value,
    };
    if (!_editable || !_project.workspaceMode.isWorktree) return;
    if (_project.worktreeBaseRef == normalized && _workspaceId == workspaceId) {
      return;
    }
    _edit(workspaceId, _project.copyWith(worktreeBaseRef: normalized));
  }

  @override
  void setDelegationModeOverride(String workspaceId, DelegationMode? mode) =>
      _edit(workspaceId, _project.copyWith(delegationModeOverride: mode));

  @override
  void setDelegationPreferenceOverride(
    String workspaceId,
    DelegationPreference? preference,
  ) => _edit(
    workspaceId,
    _project.copyWith(delegationPreferenceOverride: preference),
  );

  @override
  void setModelIntent(ThreadModeId mode, String accountId, String modelId) {
    if (!_editable || accountId.isEmpty || modelId.isEmpty) return;
    final intents = {
      ...state.modelIntents,
      mode.id: StartSessionModelIntent(accountId: accountId, modelId: modelId),
    };
    final effort = ModelRouteQueries.effortAfterModelSelection(
      ModelRouteQueries.model(
        _dependencies.modelAccounts(),
        accountId,
        modelId,
      ),
      null,
    );
    state = state.copyWith(
      modelIntents: intents,
      effortIntents: {...state.effortIntents, mode.id: effort ?? ''},
      serviceTierIntents: {...state.serviceTierIntents}..remove(mode.id),
    );
    _changed();
  }

  @override
  void setEffortIntent(ThreadModeId mode, String effort) {
    if (!_editable || state.effortIntents[mode.id] == effort) return;
    state = state.copyWith(
      effortIntents: {...state.effortIntents, mode.id: effort},
    );
    _changed();
  }

  @override
  void setServiceTierIntent(ThreadModeId mode, String? serviceTier) {
    if (!_editable) return;
    final tiers = {...state.serviceTierIntents};
    if (serviceTier == null) {
      tiers.remove(mode.id);
    } else {
      tiers[mode.id] = serviceTier;
    }
    state = state.copyWith(serviceTierIntents: tiers);
    _changed();
  }

  @override
  ModeModelRouteView resolveRoute(ThreadModeId mode) {
    final route = overlayStartSessionRoute(
      mode: mode,
      laneRoute: ModelRouteQueries.modeRoute(
        _dependencies.settings.value.canonical?.modeModelRoutes ?? const [],
        mode,
      ),
      modelIntent: state.modelIntentFor(mode),
      effortIntent: state.effortIntentFor(mode),
    );
    if (route == null || route.accountId.isEmpty || route.modelId.isEmpty) {
      throw StateError('A complete model route is required');
    }
    final model = ModelRouteQueries.model(
      _dependencies.modelAccounts(),
      route.accountId,
      route.modelId,
    );
    if (model == null || !model.enabled)
      throw StateError('The selected model is unavailable');
    return ModeModelRouteView(
      modeId: mode,
      accountId: route.accountId,
      modelId: route.modelId,
      effort: route.effort.isEmpty
          ? model.defaultReasoningEffort
          : route.effort,
    );
  }

  @override
  Future<void> addAttachments(
    String workspaceId,
    List<AttachmentSource> sources,
  ) {
    if (!_editable || sources.isEmpty) return Future.value();
    return _writes.enqueue(() async {
      if (_workspaceId != workspaceId) {
        await _switchWorkspaceLocked(workspaceId);
      }
      final draft = await _save();
      final next = await _transport.addSessionDraftAttachments(
        draft.threadId,
        draft.revision,
        newPromptInputId(),
        sources,
      );
      _saved = next;
      _showAttachments(next);
    });
  }

  @override
  Future<void> removeAttachment(String workspaceId, String attachmentId) {
    if (!_editable) return Future.value();
    return _writes.enqueue(() async {
      if (_workspaceId != workspaceId) {
        await _switchWorkspaceLocked(workspaceId);
      }
      final draft = await _save();
      final next = await _transport.removeSessionDraftAttachment(
        draft.threadId,
        draft.revision,
        attachmentId,
      );
      _saved = next;
      _showAttachments(next);
    });
  }

  @override
  Future<bool> submit(String workspaceId) {
    if (!_editable) return Future.value(false);
    final navigation = _dependencies.selectionNavigationGeneration?.call();
    final future = _writes.enqueue(() => _submit(workspaceId, navigation));
    _submission = future;
    state = state.copyWith(submitting: true);
    return future.whenComplete(() {
      _submission = null;
      if (!_closed) state = state.copyWith(submitting: false);
    });
  }

  Future<bool> _submit(
    String workspaceId,
    int? navigation, {
    SessionDraftStartRequest? retry,
  }) async {
    SessionDraftStartRequest? sent;
    try {
      if (_workspaceId != workspaceId) {
        _workspaceId = workspaceId;
        _editVersion++;
      }
      final saved = await _load();
      final route = retry == null && _project.acpAccountId == null
          ? resolveRoute(_project.mode)
          : null;
      final draft = retry == null ? await _save(resolvedRoute: route) : saved;
      if (_exitRequested ||
          _closing != null ||
          _closed ||
          _dependencies.isClosed) {
        return false;
      }
      final request =
          retry ??
          SessionDraftStartRequest(
            threadId: draft.threadId,
            workspaceId: workspaceId,
            expectedRevision: draft.revision,
            operationId: newPromptInputId(),
          );
      sent = request;
      _rejectedStart = null;
      _pendingStart = request;
      _publish();
      final preparation = NewThreadPreparation(
        workspaceId: workspaceId,
        inputId: request.operationId,
        workspaceMode: draft.edit.project.workspaceMode,
      );
      _preparation(workspaceId, preparation);
      _publishSubmission(
        workspaceId,
        ComposerSubmission(
          inputId: request.operationId,
          text: draft.edit.project.text,
          attachments: draft.attachmentReferences(_transport),
          phase: ComposerSubmissionPhase.sending,
        ),
      );
      final blocker = recoveryIssueBlockingExecution(
        _dependencies.recovery()?.values ?? const [],
        workspaceId: workspaceId,
      );
      if (blocker != null) throw blocker.blockedFailure();
      final result = await _transport.submitSessionDraft(
        request,
        onProgress: (progress) =>
            _preparation(workspaceId, preparation.withProgress(progress)),
      );
      return await _settle(draft, request, result, navigation);
    } catch (error) {
      var known = sent == null;
      if (sent != null) {
        try {
          final state = await _transport.readSessionDraftStart(sent);
          if (state != null && state is! SessionDraftStartPending) {
            return await _settle(_saved!, sent, state, navigation);
          }
          known = state == null;
        } catch (_) {
          // Loss of the status reply cannot prove that the original input was rejected.
        }
      }
      if (known) {
        _pendingStart = null;
        if (sent != null) {
          _rejectedStart = (
            inputId: sent.operationId,
            editVersion: _editVersion,
          );
        }
      }
      _publish();
      if (sent != null) {
        _updateSubmission(
          workspaceId,
          sent.operationId,
          known
              ? ComposerSubmissionPhase.failed
              : ComposerSubmissionPhase.unknownOutcome,
          error,
        );
      }
      _dependencies.attachments.reportNewThreadFailure(workspaceId, error);
      final current = state.preparations[workspaceId];
      if (current != null)
        _preparation(workspaceId, current.withFailure(error, known: known));
      return false;
    }
  }

  Future<bool> _settle(
    SavedSessionDraft saved,
    SessionDraftStartRequest request,
    SessionDraftStartResult result,
    int? navigation,
  ) async {
    if (result case SessionDraftBackendRejected(:final error)) {
      _updateSubmission(
        request.workspaceId,
        request.operationId,
        ComposerSubmissionPhase.failed,
        error,
      );
      final current = state.preparations[request.workspaceId];
      if (current != null) {
        _preparation(
          request.workspaceId,
          current.withFailure(error, known: true, canReopen: true),
        );
      }
      return false;
    }
    if (result is SessionDraftStartPending) {
      final failure = StateError('The first input is still unresolved');
      _updateSubmission(
        request.workspaceId,
        request.operationId,
        ComposerSubmissionPhase.unknownOutcome,
        failure,
      );
      final current = state.preparations[request.workspaceId];
      if (current != null)
        _preparation(
          request.workspaceId,
          current.withFailure(failure, known: false),
        );
      return false;
    }
    final threadId = switch (result) {
      SessionDraftNativeSubmitted(:final result) => result.thread.id,
      SessionDraftAcpSubmitted(:final target) => target.threadId,
      SessionDraftNeedsInput(:final threadId) => threadId,
      SessionDraftStartPending() || SessionDraftBackendRejected() =>
        throw StateError('The first input has no terminal result'),
    };
    if (threadId != saved.threadId)
      throw StateError(
        'The first input receipt has a different thread identity',
      );
    switch (result) {
      case SessionDraftNativeSubmitted(:final result):
        if (result.receipt.threadId != request.threadId ||
            result.receipt.inputId != request.operationId ||
            result.thread.workspaceId != request.workspaceId) {
          throw StateError('The Native first input receipt does not match');
        }
      case SessionDraftAcpSubmitted(:final target, :final submission):
        if (submission.operationId != request.operationId ||
            submission.targetInstance != target.instance ||
            target.sessionId != saved.sessionId ||
            target.agentId != saved.agentId) {
          throw StateError('The ACP first input receipt does not match');
        }
      default:
        break;
    }
    if (_closed || _dependencies.isClosed) return true;
    if (result case SessionDraftNeedsInput(:final error)) {
      final owner = _dependencies.composer(threadId);
      if (owner is ComposerDraftImpl &&
          owner.state.draft.isEmpty &&
          owner.state.attachments.isEmpty) {
        owner.apply(
          ComposerThreadState.failure(
            error: error,
            draft: saved.edit.project.text,
            attachments: saved.attachmentReferences(_transport),
          ),
        );
      }
    }
    _saveTimer?.cancel();
    _saveTimer = null;
    _pendingStart = null;
    _saved = null;
    _workspaceId = null;
    _editVersion = 0;
    _savedVersion = 0;
    _project = const StartSessionProjectDraft();
    _acpSelections = const {};
    _acpMode = null;
    _config.publish(null);
    _observeAuth();
    _dependencies.attachments.showSessionDraft(
      const ComposerThreadState.idle(),
    );
    _submissions.publish(const {});
    state = state.copyWith(
      preparations: const {},
      modelIntents: const {},
      effortIntents: const {},
      serviceTierIntents: const {},
    );
    _publish();
    final current = _dependencies.selection.value;
    if (!_closed &&
        !_dependencies.isClosed &&
        current.selectedProjectId == request.workspaceId &&
        current.selectedThreadId == null &&
        _dependencies.selectionNavigationGeneration?.call() == navigation) {
      _dependencies.selectCreatedThread?.call(request.workspaceId, threadId);
    }
    return true;
  }

  void _preparation(String workspace, NewThreadPreparation? value) {
    if (_closed) return;
    final preparations = {...state.preparations};
    if (value == null) {
      preparations.remove(workspace);
    } else {
      preparations[workspace] = value;
    }
    state = state.copyWith(preparations: preparations);
  }

  @override
  Future<void> cancelSubmission(String workspaceId) async {
    final request = _pendingStart;
    if (request == null || request.workspaceId != workspaceId) return;
    await _transport.cancelSessionDraftStart(request);
  }

  @override
  Future<bool> retrySubmission(String workspaceId, String inputId) async {
    if (_exitRequested) return false;
    final request = _pendingStart;
    if (request == null) {
      final rejection = _rejectedStart;
      if (rejection?.inputId != inputId ||
          rejection?.editVersion != _editVersion ||
          _workspaceId != workspaceId ||
          !_editable) {
        throw StateError('The first input is not retryable');
      }
      markInputsPresented([inputId]);
      return submit(workspaceId);
    }
    if (request.operationId != inputId ||
        request.workspaceId != workspaceId ||
        _submission != null) {
      return false;
    }
    final navigation = _dependencies.selectionNavigationGeneration?.call();
    final future = _writes.enqueue(
      () => _submit(workspaceId, navigation, retry: request),
    );
    _submission = future;
    state = state.copyWith(submitting: true);
    return future.whenComplete(() {
      _submission = null;
      if (!_closed) state = state.copyWith(submitting: false);
    });
  }

  @override
  Future<void> removeSubmission(String workspaceId, String inputId) async {
    if (_pendingStart == null) {
      _preparation(workspaceId, null);
      markInputsPresented([inputId]);
    }
  }

  @override
  void markInputsPresented(Iterable<String> inputIds) {
    final ids = inputIds.toSet();
    if (ids.contains(_rejectedStart?.inputId)) _rejectedStart = null;
    final remaining = <String, List<ComposerSubmission>>{};
    for (final entry in _submissions.value.entries) {
      final entries = entry.value
          .where((submission) => !ids.contains(submission.inputId))
          .toList();
      if (entries.isNotEmpty) remaining[entry.key] = entries;
    }
    _submissions.publish(remaining);
  }

  void _publishSubmission(String workspace, ComposerSubmission submission) {
    _submissions.publish({
      ..._submissions.value,
      workspace: [
        for (final existing
            in _submissions.value[workspace] ?? const <ComposerSubmission>[])
          if (existing.inputId != submission.inputId) existing,
        submission,
      ],
    });
  }

  void _updateSubmission(
    String workspace,
    String inputId,
    ComposerSubmissionPhase phase,
    Object error,
  ) {
    final items = _submissions.value[workspace] ?? const <ComposerSubmission>[];
    final submission = items
        .where((item) => item.inputId == inputId)
        .firstOrNull;
    if (submission != null)
      _publishSubmission(workspace, submission.withPhase(phase, error: error));
  }

  @override
  Future<void> discardProject(String workspaceId) async {
    if (_workspaceId != workspaceId) return;
    // Project archival must not destroy the single, portable draft.
    _workspaceId = null;
    if (_editable) {
      _changed();
    } else {
      _publish();
    }
  }

  @override
  Future<void> reopenRejectedStart() {
    if (_closed || _exitRequested || _submission != null) return Future.value();
    return _writes.enqueue(() async {
      final pending = _pendingStart;
      if (pending == null) return;
      final draft = await _transport.reopenSessionDraft(pending);
      _saved = draft;
      _pendingStart = null;
      _preparation(pending.workspaceId, null);
      markInputsPresented([pending.operationId]);
      _showAttachments(draft);
      _publish();
    });
  }

  @override
  Future<void> discard() {
    if (_closed ||
        _exitRequested ||
        _dependencies.isClosed ||
        _submission != null) {
      return Future.value();
    }
    return _writes.enqueue(() async {
      final pending = _pendingStart;
      final draft = pending == null ? await _save() : await _load();
      await _transport.discardSessionDraft(draft.threadId, draft.revision);
      if (pending != null) {
        _preparation(pending.workspaceId, null);
        markInputsPresented([pending.operationId]);
      }
      _saveTimer?.cancel();
      _saveTimer = null;
      _pendingStart = null;
      _saved = null;
      _workspaceId = null;
      _editVersion = 0;
      _savedVersion = 0;
      _project = const StartSessionProjectDraft();
      _acpSelections = const {};
      _acpMode = null;
      _config.publish(null);
      _observeAuth();
      _dependencies.attachments.showSessionDraft(
        const ComposerThreadState.idle(),
      );
      _submissions.publish(const {});
      state = state.copyWith(
        preparations: const {},
        modelIntents: const {},
        effortIntents: const {},
        serviceTierIntents: const {},
      );
      _publish();
    });
  }

  @override
  Future<void>? flushForExit() {
    _exitRequested = true;
    _saveTimer?.cancel();
    _saveTimer = null;
    if (_closed || _pendingStart != null || _editVersion == _savedVersion) {
      return null;
    }
    return _writes.enqueue(_save).then<void>((_) {});
  }

  @override
  Future<void> close() => _closing ??= _close();

  Future<void> _close() async {
    _accountObservation?.cancel();
    _authObservation?.cancel();
    try {
      await flushForExit();
    } finally {
      _closed = true;
      _writes.seal();
      await _writes.join();
      await _authDemand?.release();
    }
  }
}
