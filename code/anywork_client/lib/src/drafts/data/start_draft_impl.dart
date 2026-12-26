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

/// Workspace-scoped draft manager: owns one independent [_WorkspaceDraftController]
/// per immutable `workspaceId` and projects the currently observed workspace onto
/// [StartSessionDraftOwner].
///
/// Switching workspaces only changes which controller is projected; pending starts,
/// saves, attachments, ACP configuration loads, and submissions in one workspace
/// never block, overwrite, or leak into another workspace.
final class StartSessionDraftImpl extends ReadModel<StartSessionDraft>
    implements StartSessionDraftOwner {
  StartSessionDraftImpl(this._dependencies) : super(const StartSessionDraft()) {
    final accounts = _dependencies.accountSummaries;
    _accountObservation = accounts?.watch((_) {
      for (final controller in _controllers.values) {
        controller.onAccountSummariesChanged();
      }
    });
  }

  static const _unassignedWorkspaceKey = '';

  final DraftsDependencies _dependencies;
  final Zone _ownerZone = Zone.current;
  final Map<String, _WorkspaceDraftController> _controllers = {};
  final Map<String, Future<void>> _closingByWorkspace = {};
  final _config = LatestValue<DraftAcpCacheState?>(null);
  final _submissions = LatestValue<Map<String, List<ComposerSubmission>>>(
    const {},
  );
  String? _activeWorkspaceId;
  Observation? _accountObservation;
  Observation? _authObservation;
  AccountDemand? _authDemand;
  Future<void>? _closing;
  bool _exitRequested = false;
  bool _closed = false;

  bool get _hasDraftTransport =>
      _dependencies.transport is SessionDraftTransport;

  SessionDraftTransport get _transport {
    final transport = _dependencies.transport;
    if (transport is SessionDraftTransport) {
      return transport as SessionDraftTransport;
    }
    throw StateError('The Studio draft transport is unavailable');
  }

  _WorkspaceDraftController _controllerFor(String workspaceId) =>
      _controllers.putIfAbsent(
        workspaceId,
        () => _WorkspaceDraftController(this, workspaceId),
      );

  _WorkspaceDraftController? get _activeController =>
      _controllers[_activeWorkspaceId ?? _unassignedWorkspaceKey];

  _WorkspaceDraftController get _activeOrUnassignedController =>
      _controllerFor(_activeWorkspaceId ?? _unassignedWorkspaceKey);

  bool _isActive(String workspaceId) =>
      (_activeWorkspaceId ?? _unassignedWorkspaceKey) == workspaceId;

  bool _isCurrentController(_WorkspaceDraftController controller) =>
      !_closed &&
      !controller.disposed &&
      identical(_controllers[controller.workspaceId], controller);

  bool _isActiveController(_WorkspaceDraftController controller) =>
      _isCurrentController(controller) && _isActive(controller.workspaceId);

  @override
  ValueObservation<DraftAcpCacheState?> get acpConfiguration => _config;

  @override
  Map<AcpConfigId, AcpSessionConfigValueView> get acpSelections =>
      Map.unmodifiable(_activeController?.acpSelections ?? const {});

  @override
  AcpModeId? get acpMode => _activeController?.acpMode;

  @override
  ValueObservation<Map<String, List<ComposerSubmission>>> get submissions =>
      _submissions;

  void _syncActiveView({bool syncAttachments = false}) {
    if (_closed) return;
    final active = _activeController;
    state = state.copyWith(
      project: active?.project ?? const StartSessionProjectDraft(),
      frozen: active?.pendingStart != null,
      submitting: active?.submission != null,
      modelIntents: active?.modelIntents ?? const {},
      effortIntents: active?.effortIntents ?? const {},
      serviceTierIntents: active?.serviceTierIntents ?? const {},
      revision: state.revision + 1,
    );
    _config.publish(active?.acpConfig);
    if (syncAttachments) {
      _dependencies.attachments.showSessionDraft(
        active?.attachmentState ?? const ComposerThreadState.idle(),
      );
    }
    _observeAuth();
  }

  void _notifyControllerChanged(
    _WorkspaceDraftController controller, {
    bool syncAttachments = false,
  }) {
    if (!_isActiveController(controller)) {
      _observeAuth();
      return;
    }
    _syncActiveView(syncAttachments: syncAttachments);
  }

  void _publishConfigIfActive(_WorkspaceDraftController controller) {
    if (!_isActiveController(controller)) return;
    _config.publish(controller.acpConfig);
  }

  void _publishAttachmentsIfActive(_WorkspaceDraftController controller) {
    if (!_isActiveController(controller)) return;
    _dependencies.attachments.showSessionDraft(controller.attachmentState);
  }

  void _reportFailure(_WorkspaceDraftController controller, Object error) {
    if (!_isCurrentController(controller)) return;
    _dependencies.attachments.reportNewThreadFailure(
      controller.workspaceId,
      error,
    );
  }

  void _observeAuth() {
    final anyAcp = _controllers.values.any(
      (controller) => controller.project.acpAccountId != null,
    );
    if (!anyAcp) {
      _authObservation?.cancel();
      _authObservation = null;
      final demand = _authDemand;
      _authDemand = null;
      if (demand != null) {
        unawaited(
          demand.release().catchError((Object error) {
            if (_activeWorkspaceId case final workspace?) {
              _dependencies.attachments.reportNewThreadFailure(
                workspace,
                error,
              );
            }
          }),
        );
      }
      return;
    }
    final service = _dependencies.acp;
    if (service == null || _authObservation != null) return;
    _authDemand = service.observeAuth();
    _authObservation = service.auth.watch((_) {
      for (final controller in _controllers.values) {
        if (controller.project.acpAccountId != null) {
          unawaited(controller.readAcpConfiguration());
        }
      }
    });
  }

  int? _connectionRevision(String accountId) => _dependencies
      .accountSummaries
      ?.value
      .account(AcpAccountIdentity(accountId))
      ?.acpConnectionRevision;

  void _removePreparationForWorkspace(String workspace) {
    if (_closed || !state.preparations.containsKey(workspace)) return;
    final preparations = {...state.preparations}..remove(workspace);
    state = state.copyWith(preparations: preparations);
  }

  void _removeSubmissionsForWorkspace(String workspace) {
    if (_closed || !_submissions.value.containsKey(workspace)) return;
    final remaining = {..._submissions.value}..remove(workspace);
    _submissions.publish(remaining);
  }

  void _preparation(
    _WorkspaceDraftController controller,
    NewThreadPreparation? value, {
    String? expectedInputId,
  }) {
    if (!_isCurrentController(controller)) return;
    final workspace = controller.workspaceId;
    if (expectedInputId != null &&
        state.preparations[workspace]?.inputId != expectedInputId) {
      return;
    }
    final preparations = {...state.preparations};
    if (value == null) {
      preparations.remove(workspace);
    } else {
      preparations[workspace] = value;
    }
    state = state.copyWith(preparations: preparations);
  }

  void _publishSubmission(
    _WorkspaceDraftController controller,
    ComposerSubmission submission,
  ) {
    if (!_isCurrentController(controller)) return;
    final workspace = controller.workspaceId;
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

  void _clearWorkspaceSubmissions(_WorkspaceDraftController controller) {
    if (!_isCurrentController(controller)) return;
    _removeSubmissionsForWorkspace(controller.workspaceId);
  }

  void _updateSubmission(
    _WorkspaceDraftController controller,
    String inputId,
    ComposerSubmissionPhase phase,
    Object error,
  ) {
    if (!_isCurrentController(controller)) return;
    final workspace = controller.workspaceId;
    final items = _submissions.value[workspace] ?? const <ComposerSubmission>[];
    final submission = items
        .where((item) => item.inputId == inputId)
        .firstOrNull;
    if (submission != null) {
      _publishSubmission(controller, submission.withPhase(phase, error: error));
    }
  }

  @override
  Future<void> open(String workspaceId) async {
    if (_closed || _exitRequested || _dependencies.isClosed) return;
    final switched = _activeWorkspaceId != workspaceId;
    _activeWorkspaceId = workspaceId;
    final controller = _controllerFor(workspaceId);
    if (switched) {
      _syncActiveView(syncAttachments: true);
    }
    await controller.open();
  }

  @override
  void updateDraft(String workspaceId, String text) {
    _activeWorkspaceId ??= workspaceId;
    final controller = _controllerFor(workspaceId);
    controller.edit(controller.project.copyWith(text: text));
  }

  @override
  void updateSessionReferences(
    String workspaceId,
    List<SessionReference> references,
  ) {
    _activeWorkspaceId ??= workspaceId;
    final controller = _controllerFor(workspaceId);
    if (references.isNotEmpty && controller.project.acpAccountId != null) {
      throw StateError('Only Native drafts accept session references');
    }
    controller.edit(controller.project.copyWith(sessionReferences: references));
  }

  @override
  void setMode(String workspaceId, ThreadModeId mode) {
    _activeWorkspaceId ??= workspaceId;
    final controller = _controllerFor(workspaceId);
    controller.edit(controller.project.copyWith(mode: mode));
  }

  @override
  void setAcpService(String workspaceId, String? accountId) {
    _activeWorkspaceId ??= workspaceId;
    _controllerFor(workspaceId).setAcpService(accountId);
  }

  @override
  Future<void> refreshAcpConfiguration() =>
      _activeController?.readAcpConfiguration(refresh: true) ?? Future.value();

  @override
  void setAcpConfig(AcpConfigId id, AcpSessionConfigValueView value) =>
      _activeController?.setAcpConfig(id, value);

  @override
  void setAcpMode(AcpModeId id) => _activeController?.setAcpMode(id);

  @override
  void setWorkspaceMode(String workspaceId, ThreadWorkspaceMode mode) {
    _activeWorkspaceId ??= workspaceId;
    _controllerFor(workspaceId).setWorkspaceMode(mode);
  }

  @override
  void setWorktreeBaseRef(String workspaceId, String? baseRef) {
    _activeWorkspaceId ??= workspaceId;
    _controllerFor(workspaceId).setWorktreeBaseRef(baseRef);
  }

  @override
  void setDelegationModeOverride(String workspaceId, DelegationMode? mode) {
    _activeWorkspaceId ??= workspaceId;
    final controller = _controllerFor(workspaceId);
    controller.edit(controller.project.copyWith(delegationModeOverride: mode));
  }

  @override
  void setDelegationPreferenceOverride(
    String workspaceId,
    DelegationPreference? preference,
  ) {
    _activeWorkspaceId ??= workspaceId;
    final controller = _controllerFor(workspaceId);
    controller.edit(
      controller.project.copyWith(delegationPreferenceOverride: preference),
    );
  }

  @override
  void setModelIntent(ThreadModeId mode, String accountId, String modelId) =>
      _activeOrUnassignedController.setModelIntent(mode, accountId, modelId);

  @override
  void setEffortIntent(ThreadModeId mode, String effort) =>
      _activeOrUnassignedController.setEffortIntent(mode, effort);

  @override
  void setServiceTierIntent(ThreadModeId mode, String? serviceTier) =>
      _activeOrUnassignedController.setServiceTierIntent(mode, serviceTier);

  @override
  ModeModelRouteView resolveRoute(ThreadModeId mode) {
    final active = _activeController;
    return _resolveRouteFor(
      mode,
      modelIntent: active?.modelIntents[mode.id],
      effortIntent: active?.effortIntents[mode.id],
    );
  }

  ModeModelRouteView _resolveRouteFor(
    ThreadModeId mode, {
    required StartSessionModelIntent? modelIntent,
    required String? effortIntent,
  }) {
    final route = overlayStartSessionRoute(
      mode: mode,
      laneRoute: ModelRouteQueries.modeRoute(
        _dependencies.settings.value.canonical?.modeModelRoutes ?? const [],
        mode,
      ),
      modelIntent: modelIntent,
      effortIntent: effortIntent,
    );
    if (route == null || route.accountId.isEmpty || route.modelId.isEmpty) {
      throw StateError('A complete model route is required');
    }
    final model = ModelRouteQueries.model(
      _dependencies.modelAccounts(),
      route.accountId,
      route.modelId,
    );
    if (model == null || !model.enabled) {
      throw StateError('The selected model is unavailable');
    }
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
    _activeWorkspaceId ??= workspaceId;
    return _controllerFor(workspaceId).addAttachments(sources);
  }

  @override
  Future<void> removeAttachment(String workspaceId, String attachmentId) {
    _activeWorkspaceId ??= workspaceId;
    return _controllerFor(workspaceId).removeAttachment(attachmentId);
  }

  @override
  Future<bool> submit(String workspaceId) {
    _activeWorkspaceId ??= workspaceId;
    return _controllerFor(workspaceId).submit();
  }

  @override
  Future<void> cancelSubmission(String workspaceId) =>
      _controllers[workspaceId]?.cancelSubmission() ?? Future.value();

  @override
  Future<bool> retrySubmission(String workspaceId, String inputId) {
    final controller = _controllers[workspaceId];
    if (controller == null) {
      return Future.error(StateError('The first input is not retryable'));
    }
    return controller.retrySubmission(inputId);
  }

  @override
  Future<void> removeSubmission(String workspaceId, String inputId) =>
      _controllers[workspaceId]?.removeSubmission(inputId) ?? Future.value();

  @override
  void markInputsPresented(Iterable<String> inputIds) {
    final ids = inputIds.toSet();
    for (final controller in _controllers.values) {
      if (ids.contains(controller.rejectedStart?.inputId)) {
        controller.rejectedStart = null;
      }
    }
    final remaining = <String, List<ComposerSubmission>>{};
    for (final entry in _submissions.value.entries) {
      final entries = entry.value
          .where((submission) => !ids.contains(submission.inputId))
          .toList();
      if (entries.isNotEmpty) remaining[entry.key] = entries;
    }
    _submissions.publish(remaining);
  }

  @override
  Future<void> flushProject(String workspaceId) =>
      _controllers[workspaceId]?.flushPendingEdits() ?? Future.value();

  /// Closes the live controller for an archived/closed workspace:
  /// - flushes any unsaved edits to workspace persistence (archival is reversible),
  /// - settles/joins in-flight writes and submissions so recovery obligations survive,
  /// - detaches the controller without affecting other workspaces.
  @override
  Future<void> discardProject(String workspaceId) async {
    final removed = _controllers.remove(workspaceId);
    if (removed == null) {
      await _closingByWorkspace[workspaceId];
      return;
    }
    _removePreparationForWorkspace(workspaceId);
    _removeSubmissionsForWorkspace(workspaceId);
    if (_activeWorkspaceId == workspaceId) {
      _activeWorkspaceId = null;
      _syncActiveView(syncAttachments: true);
    } else {
      _observeAuth();
    }
    final previous = _closingByWorkspace[workspaceId];
    late final Future<void> closing;
    closing =
        () async {
          if (previous != null) {
            await previous;
          }
          await removed.closeForArchive();
        }().whenComplete(() {
          if (identical(_closingByWorkspace[workspaceId], closing)) {
            unawaited(_closingByWorkspace.remove(workspaceId));
          }
        });
    _closingByWorkspace[workspaceId] = closing;
    await closing;
  }

  @override
  Future<void> abandonFirstInput(String workspaceId, String inputId) =>
      _controllers[workspaceId]?.discard(expectedInputId: inputId) ??
      Future.value();

  @override
  Future<void> reopenRejectedStart(String workspaceId, String inputId) =>
      _controllers[workspaceId]?.reopenRejectedStart(inputId) ?? Future.value();

  @override
  Future<bool> recoverFirstInput(String workspaceId, String inputId) =>
      _controllers[workspaceId]?.recoverFirstInput(inputId) ??
      Future.value(false);

  @override
  Future<void> discard() => _activeController?.discard() ?? Future.value();

  @override
  Future<void>? flushForExit() {
    _exitRequested = true;
    final futures = <Future<void>>[];
    for (final controller in _controllers.values) {
      final future = controller.flushForExit();
      if (future != null) futures.add(future);
    }
    if (futures.isEmpty) return null;
    return Future.wait(futures).then<void>((_) {});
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
      for (final controller in _controllers.values) {
        controller.seal();
      }
      await Future.wait([
        for (final controller in _controllers.values) controller.join(),
        ..._closingByWorkspace.values,
      ]);
      await _authDemand?.release();
    }
  }
}

/// Independent draft state owner bound to one immutable [workspaceId].
final class _WorkspaceDraftController {
  _WorkspaceDraftController(this._manager, this.workspaceId)
    : _writes = _manager._ownerZone.run(CommandLane.new);

  final StartSessionDraftImpl _manager;
  final String workspaceId;
  final CommandLane _writes;

  SavedSessionDraft? saved;
  SessionDraftStartRequest? pendingStart;
  ({String inputId, int editVersion})? rejectedStart;
  Future<bool>? submission;
  Timer? saveTimer;
  StartSessionProjectDraft project = const StartSessionProjectDraft();
  Map<String, StartSessionModelIntent> modelIntents = const {};
  Map<String, String> effortIntents = const {};
  Map<String, String> serviceTierIntents = const {};
  Map<AcpConfigId, AcpSessionConfigValueView> acpSelections = const {};
  AcpModeId? acpMode;
  DraftAcpCacheState? acpConfig;
  ComposerThreadState attachmentState = const ComposerThreadState.idle();
  int editVersion = 0;
  int savedVersion = 0;
  int configGeneration = 0;
  bool closing = false;
  bool disposed = false;

  bool get _closed =>
      closing ||
      disposed ||
      _manager._closed ||
      _manager._exitRequested ||
      _manager._dependencies.isClosed;

  bool get editable => !_closed && submission == null && pendingStart == null;

  void onAccountSummariesChanged() {
    if (disposed) return;
    if (project.acpAccountId case final account?) {
      final stored = saved?.edit.backend;
      if (editable &&
          stored is AcpSessionDraftBackend &&
          stored.accountId == account &&
          _manager._connectionRevision(account) != stored.connectionRevision) {
        _changed();
      }
      unawaited(readAcpConfiguration());
    }
  }

  Future<void> open() async {
    if (_closed) return;
    if (saved != null) {
      if (project.acpAccountId != null) {
        _manager._observeAuth();
        await readAcpConfiguration();
      }
      return;
    }
    try {
      await _writes.enqueue(() async {
        if (_closed || saved != null) return;
        if (_manager._closingByWorkspace[workspaceId] case final priorClose?) {
          await priorClose;
          if (_closed || saved != null) return;
        }
        final draft = await _load();
        if (draft.activeStart case final request?
            when pendingStart == request) {
          final navigation = _manager
              ._dependencies
              .selectionNavigationGeneration
              ?.call();
          final result = await _manager._transport.readSessionDraftStart(
            request,
          );
          if (result == null) {
            pendingStart = null;
            _manager._preparation(
              this,
              null,
              expectedInputId: request.operationId,
            );
            _publish();
          } else if (result is! SessionDraftStartPending) {
            await _settle(draft, request, result, navigation);
            return;
          }
        }
        if (editable) {
          final selected = _manager._dependencies.project.value.projects?.values
              .where((item) => item.id == workspaceId)
              .firstOrNull;
          var adjusted = false;
          if (selected?.isStandalone == true &&
              project.workspaceMode.isWorktree) {
            project = project.copyWith(
              workspaceMode: ThreadWorkspaceMode.local,
              worktreeBaseRef: null,
            );
            adjusted = true;
          }
          if (adjusted) {
            _publish();
            editVersion++;
            _scheduleSave();
          }
        }
      });
      if (!_closed && project.acpAccountId != null) {
        _manager._observeAuth();
        await readAcpConfiguration();
      }
    } catch (error) {
      _manager._reportFailure(this, error);
    }
  }

  Future<SavedSessionDraft> _load() async {
    if (saved case final existing?) return existing;
    final fresh = await _manager._transport.openSessionDraft(
      workspaceId: workspaceId,
    );
    saved = fresh;
    if (fresh.activeStart case final request?) {
      pendingStart = request;
      _manager._preparation(
        this,
        NewThreadPreparation(
          workspaceId: request.workspaceId,
          inputId: request.operationId,
          workspaceMode: fresh.edit.project.workspaceMode,
          phase: NewThreadPreparationPhase.unknownOutcome,
        ),
      );
    }
    if (editVersion == savedVersion) {
      project = fresh.edit.project;
      switch (fresh.edit.backend) {
        case AcpSessionDraftBackend(:final selections, :final legacyMode):
          acpSelections = selections;
          acpMode = legacyMode;
          modelIntents = const {};
          effortIntents = const {};
          serviceTierIntents = const {};
        case NativeSessionDraftBackend(:final route, :final serviceTier):
          if (route != null) {
            modelIntents = {
              route.modeId.id: StartSessionModelIntent(
                accountId: route.accountId,
                modelId: route.modelId,
              ),
            };
            effortIntents = {route.modeId.id: route.effort};
            serviceTierIntents = {
              if (serviceTier != null) route.modeId.id: serviceTier,
            };
          } else {
            modelIntents = const {};
            effortIntents = const {};
            serviceTierIntents = const {};
          }
      }
    }
    attachmentState = ComposerThreadState.idle(
      attachments: fresh.attachmentReferences(_manager._transport),
    );
    _publish(syncAttachments: true);
    return fresh;
  }

  void _publish({bool syncAttachments = false}) {
    _manager._notifyControllerChanged(this, syncAttachments: syncAttachments);
  }

  void _showAttachments(SavedSessionDraft draft) {
    attachmentState = ComposerThreadState.idle(
      attachments: draft.attachmentReferences(_manager._transport),
    );
    _manager._publishAttachmentsIfActive(this);
  }

  void edit(StartSessionProjectDraft next) {
    if (!editable || project == next) return;
    project = next;
    _changed();
  }

  void setAcpService(String? accountId) {
    if (!editable || project.acpAccountId == accountId) return;
    if (accountId != null && project.sessionReferences.isNotEmpty) {
      throw StateError('Remove session references before switching to ACP');
    }
    acpSelections = const {};
    acpMode = null;
    acpConfig = null;
    configGeneration++;
    project = project.copyWith(acpAccountId: accountId);
    _changed();
    _manager._observeAuth();
    unawaited(readAcpConfiguration());
  }

  void setAcpConfig(AcpConfigId id, AcpSessionConfigValueView value) {
    if (!editable || project.acpAccountId == null) return;
    acpSelections = {...acpSelections, id: value};
    _changed();
  }

  void setAcpMode(AcpModeId id) {
    if (!editable || project.acpAccountId == null || acpMode == id) return;
    acpMode = id;
    _changed();
  }

  void setWorkspaceMode(ThreadWorkspaceMode mode) {
    final workspace = _manager._dependencies.project.value.projects?.values
        .where((item) => item.id == workspaceId)
        .firstOrNull;
    if (workspace?.isStandalone == true && mode.isWorktree) return;
    edit(
      project.copyWith(
        workspaceMode: mode,
        // 起始引用只属于 `worktree` 会话；`local` 模式没有该事实。
        worktreeBaseRef: mode.isWorktree ? project.worktreeBaseRef : null,
      ),
    );
  }

  void setWorktreeBaseRef(String? baseRef) {
    final normalized = switch (baseRef?.trim()) {
      null => null,
      '' => null,
      final value => value,
    };
    if (!editable || !project.workspaceMode.isWorktree) return;
    if (project.worktreeBaseRef == normalized) return;
    edit(project.copyWith(worktreeBaseRef: normalized));
  }

  void setModelIntent(ThreadModeId mode, String accountId, String modelId) {
    if (!editable || accountId.isEmpty || modelId.isEmpty) return;
    final intents = {
      ...modelIntents,
      mode.id: StartSessionModelIntent(accountId: accountId, modelId: modelId),
    };
    final effort = ModelRouteQueries.effortAfterModelSelection(
      ModelRouteQueries.model(
        _manager._dependencies.modelAccounts(),
        accountId,
        modelId,
      ),
      null,
    );
    modelIntents = intents;
    effortIntents = {...effortIntents, mode.id: effort ?? ''};
    serviceTierIntents = {...serviceTierIntents}..remove(mode.id);
    _changed();
  }

  void setEffortIntent(ThreadModeId mode, String effort) {
    if (!editable || effortIntents[mode.id] == effort) return;
    effortIntents = {...effortIntents, mode.id: effort};
    _changed();
  }

  void setServiceTierIntent(ThreadModeId mode, String? serviceTier) {
    if (!editable) return;
    final tiers = {...serviceTierIntents};
    if (serviceTier == null) {
      tiers.remove(mode.id);
    } else {
      tiers[mode.id] = serviceTier;
    }
    serviceTierIntents = tiers;
    _changed();
  }

  void _changed() {
    editVersion++;
    _publish();
    _scheduleSave();
  }

  void _scheduleSave() {
    if (workspaceId.isEmpty) return;
    saveTimer?.cancel();
    saveTimer = Timer(const Duration(milliseconds: 300), () {
      saveTimer = null;
      if (_closed) return;
      unawaited(
        _writes
            .enqueue(_save)
            .then<void>(
              (_) {},
              onError: (Object error, StackTrace stack) {
                _manager._reportFailure(this, error);
              },
            ),
      );
    });
  }

  Future<void> readAcpConfiguration({bool refresh = false}) async {
    final generation = ++configGeneration;
    final accountId = project.acpAccountId;
    final revision = accountId == null
        ? null
        : _manager._connectionRevision(accountId);
    if (acpConfig?.snapshot?.accountId != accountId ||
        acpConfig?.snapshot?.connectionRevision != revision) {
      acpConfig = null;
      _manager._publishConfigIfActive(this);
    }
    if (accountId == null || revision == null || _closed) return;
    try {
      final value = await _manager._transport.readDraftAcpConfiguration(
        accountId,
        revision,
        refresh: refresh,
      );
      if (!_closed &&
          _manager._isCurrentController(this) &&
          generation == configGeneration) {
        acpConfig = value;
        _manager._publishConfigIfActive(this);
      }
    } catch (error) {
      if (!_closed && generation == configGeneration) {
        _manager._reportFailure(this, error);
      }
    }
  }

  SessionDraftEdit _currentEdit({ModeModelRouteView? resolvedRoute}) {
    final currentProject = project;
    final accountId = currentProject.acpAccountId;
    ModeModelRouteView? nativeRoute;
    if (accountId == null) {
      nativeRoute =
          resolvedRoute ??
          overlayStartSessionRoute(
            mode: currentProject.mode,
            laneRoute: ModelRouteQueries.modeRoute(
              _manager
                      ._dependencies
                      .settings
                      .value
                      .canonical
                      ?.modeModelRoutes ??
                  const [],
              currentProject.mode,
            ),
            modelIntent: modelIntents[currentProject.mode.id],
            effortIntent: effortIntents[currentProject.mode.id],
          );
    }
    return SessionDraftEdit(
      workspaceId: workspaceId,
      project: currentProject,
      backend: accountId == null
          ? NativeSessionDraftBackend(
              route: nativeRoute,
              serviceTier: serviceTierIntents[currentProject.mode.id],
            )
          : AcpSessionDraftBackend(
              accountId: accountId,
              connectionRevision:
                  _manager._connectionRevision(accountId) ??
                  switch (saved?.edit.backend) {
                    AcpSessionDraftBackend(
                      accountId: final savedAccount,
                      :final connectionRevision,
                    )
                        when savedAccount == accountId =>
                      connectionRevision,
                    _ => throw StateError('The ACP account is unavailable'),
                  },
              selections: acpSelections,
              legacyMode: acpMode,
            ),
    );
  }

  Future<SavedSessionDraft> _save({ModeModelRouteView? resolvedRoute}) async {
    saveTimer?.cancel();
    saveTimer = null;
    var current = await _load();
    final savedRoute = switch (current.edit.backend) {
      NativeSessionDraftBackend(:final route) => route,
      AcpSessionDraftBackend() => null,
    };
    if (resolvedRoute != null &&
        savedVersion == editVersion &&
        (savedRoute?.modeId != resolvedRoute.modeId ||
            savedRoute?.accountId != resolvedRoute.accountId ||
            savedRoute?.modelId != resolvedRoute.modelId ||
            savedRoute?.effort != resolvedRoute.effort)) {
      editVersion++;
    }
    while (savedVersion != editVersion) {
      final version = editVersion;
      final edit = _currentEdit(resolvedRoute: resolvedRoute);
      current = await _manager._transport.saveSessionDraft(
        current.threadId,
        current.revision,
        edit,
      );
      saved = current;
      savedVersion = version;
      if (version == editVersion) {
        final normalized = current.edit.project != project;
        project = current.edit.project;
        if (current.edit.backend case AcpSessionDraftBackend(
          :final selections,
          :final legacyMode,
        )) {
          acpSelections = selections;
          acpMode = legacyMode;
        }
        if (normalized) _publish();
      }
    }
    return current;
  }

  Future<void> addAttachments(List<AttachmentSource> sources) {
    if (!editable || sources.isEmpty) return Future.value();
    return _writes.enqueue(() async {
      if (!editable) return;
      final draft = await _save();
      final next = await _manager._transport.addSessionDraftAttachments(
        draft.threadId,
        draft.revision,
        newPromptInputId(),
        sources,
      );
      saved = next;
      _showAttachments(next);
    });
  }

  Future<void> removeAttachment(String attachmentId) {
    if (!editable) return Future.value();
    return _writes.enqueue(() async {
      if (!editable) return;
      final draft = await _save();
      final next = await _manager._transport.removeSessionDraftAttachment(
        draft.threadId,
        draft.revision,
        attachmentId,
      );
      saved = next;
      _showAttachments(next);
    });
  }

  Future<bool> submit() {
    if (!editable) return Future.value(false);
    final navigation = _manager._dependencies.selectionNavigationGeneration
        ?.call();
    final future = _writes.enqueue(() => _submit(navigation));
    submission = future;
    _publish();
    return future.whenComplete(() {
      submission = null;
      if (!_manager._closed && !disposed) _publish();
    });
  }

  Future<bool> _submit(
    int? navigation, {
    SessionDraftStartRequest? retry,
  }) async {
    SessionDraftStartRequest? sent;
    try {
      final loaded = await _load();
      final route = retry == null && project.acpAccountId == null
          ? _manager._resolveRouteFor(
              project.mode,
              modelIntent: modelIntents[project.mode.id],
              effortIntent: effortIntents[project.mode.id],
            )
          : null;
      final draft = retry == null ? await _save(resolvedRoute: route) : loaded;
      if (_closed || _manager._closing != null) {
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
      rejectedStart = null;
      pendingStart = request;
      _publish();
      final preparation = NewThreadPreparation(
        workspaceId: workspaceId,
        inputId: request.operationId,
        workspaceMode: draft.edit.project.workspaceMode,
      );
      _manager._preparation(this, preparation);
      _manager._publishSubmission(
        this,
        ComposerSubmission(
          inputId: request.operationId,
          text: draft.edit.project.text,
          sessionReferences: draft.edit.project.sessionReferences,
          attachments: draft.attachmentReferences(_manager._transport),
          phase: ComposerSubmissionPhase.sending,
        ),
      );
      final blocker = recoveryIssueBlockingExecution(
        _manager._dependencies.recovery()?.values ?? const [],
        workspaceId: workspaceId,
      );
      if (blocker != null) throw blocker.blockedFailure();
      final result = await _manager._transport.submitSessionDraft(
        request,
        onProgress: (progress) => _manager._preparation(
          this,
          preparation.withProgress(progress),
          expectedInputId: request.operationId,
        ),
      );
      return await _settle(draft, request, result, navigation);
    } catch (error) {
      var known = sent == null;
      if (sent != null) {
        try {
          final currentState = await _manager._transport.readSessionDraftStart(
            sent,
          );
          if (currentState != null &&
              currentState is! SessionDraftStartPending) {
            return await _settle(saved!, sent, currentState, navigation);
          }
          known = currentState == null;
        } catch (_) {
          // Loss of the status reply cannot prove that the original input was rejected.
        }
      }
      if (known) {
        pendingStart = null;
        if (sent != null) {
          rejectedStart = (inputId: sent.operationId, editVersion: editVersion);
        }
      }
      _publish();
      if (sent != null) {
        _manager._updateSubmission(
          this,
          sent.operationId,
          known
              ? ComposerSubmissionPhase.failed
              : ComposerSubmissionPhase.unknownOutcome,
          error,
        );
      }
      _manager._reportFailure(this, error);
      final current = _manager.state.preparations[workspaceId];
      if (current != null &&
          (sent == null || current.inputId == sent.operationId)) {
        _manager._preparation(
          this,
          current.withFailure(error, known: known),
          expectedInputId: sent?.operationId,
        );
      }
      return false;
    }
  }

  Future<bool> _settle(
    SavedSessionDraft settledDraft,
    SessionDraftStartRequest request,
    SessionDraftStartResult result,
    int? navigation,
  ) async {
    if (result case SessionDraftBackendRejected(:final error)) {
      _manager._updateSubmission(
        this,
        request.operationId,
        ComposerSubmissionPhase.failed,
        error,
      );
      final current = _manager.state.preparations[request.workspaceId];
      if (current != null && current.inputId == request.operationId) {
        _manager._preparation(
          this,
          current.withFailure(error, known: true, canReopen: true),
          expectedInputId: request.operationId,
        );
      }
      return false;
    }
    if (result is SessionDraftStartPending) {
      final failure = StateError('The first input is still unresolved');
      _manager._updateSubmission(
        this,
        request.operationId,
        ComposerSubmissionPhase.unknownOutcome,
        failure,
      );
      final current = _manager.state.preparations[request.workspaceId];
      if (current != null && current.inputId == request.operationId) {
        _manager._preparation(
          this,
          current.withFailure(failure, known: false),
          expectedInputId: request.operationId,
        );
      }
      return false;
    }
    final threadId = switch (result) {
      SessionDraftNativeSubmitted(:final result) => result.thread.id,
      SessionDraftAcpSubmitted(:final target) => target.threadId,
      SessionDraftNeedsInput(:final threadId) => threadId,
      SessionDraftStartPending() || SessionDraftBackendRejected() =>
        throw StateError('The first input has no terminal result'),
    };
    if (threadId != settledDraft.threadId) {
      throw StateError(
        'The first input receipt has a different thread identity',
      );
    }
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
            target.sessionId != settledDraft.sessionId ||
            target.agentId != settledDraft.agentId) {
          throw StateError('The ACP first input receipt does not match');
        }
      default:
        break;
    }
    if (_manager._closed || _manager._dependencies.isClosed) return true;
    if (result case SessionDraftNeedsInput(:final error)) {
      final owner = _manager._dependencies.composer(threadId);
      if (owner is ComposerDraftImpl &&
          owner.state.draft.isEmpty &&
          owner.state.attachments.isEmpty &&
          owner.state.sessionReferences.isEmpty) {
        owner.apply(
          ComposerThreadState.failure(
            error: error,
            draft: settledDraft.edit.project.text,
            sessionReferences: settledDraft.edit.project.sessionReferences,
            attachments: settledDraft.attachmentReferences(_manager._transport),
          ),
        );
      }
    }
    _resetWorkspaceState();
    _manager._preparation(this, null, expectedInputId: request.operationId);
    _manager._clearWorkspaceSubmissions(this);
    _publish(syncAttachments: true);
    final current = _manager._dependencies.selection.value;
    if (_manager._isCurrentController(this) &&
        !_manager._dependencies.isClosed &&
        current.selectedProjectId == request.workspaceId &&
        current.selectedThreadId == null &&
        _manager._dependencies.selectionNavigationGeneration?.call() ==
            navigation) {
      _manager._dependencies.selectCreatedThread?.call(
        request.workspaceId,
        threadId,
      );
    }
    return true;
  }

  void _resetWorkspaceState() {
    saveTimer?.cancel();
    saveTimer = null;
    pendingStart = null;
    rejectedStart = null;
    saved = null;
    editVersion = 0;
    savedVersion = 0;
    configGeneration++;
    project = const StartSessionProjectDraft();
    modelIntents = const {};
    effortIntents = const {};
    serviceTierIntents = const {};
    acpSelections = const {};
    acpMode = null;
    acpConfig = null;
    attachmentState = const ComposerThreadState.idle();
  }

  Future<void> cancelSubmission() async {
    final request = pendingStart;
    if (request == null) return;
    await _manager._transport.cancelSessionDraftStart(request);
  }

  SessionDraftStartRequest? _activeFrozenInput(String inputId) {
    if (_closed || submission != null || !_manager._isActiveController(this)) {
      return null;
    }
    final pending = pendingStart;
    return pending?.workspaceId == workspaceId &&
            pending?.operationId == inputId
        ? pending
        : null;
  }

  Future<bool> recoverFirstInput(String inputId) {
    final request = _activeFrozenInput(inputId);
    return request == null
        ? Future.value(false)
        : _retryPendingInput(request, requireActive: true);
  }

  Future<bool> retrySubmission(String inputId) async {
    if (_closed) return false;
    final request = pendingStart;
    if (request == null) {
      final rejection = rejectedStart;
      if (rejection?.inputId != inputId ||
          rejection?.editVersion != editVersion ||
          !editable) {
        throw StateError('The first input is not retryable');
      }
      _manager.markInputsPresented([inputId]);
      return submit();
    }
    if (request.operationId != inputId || submission != null) {
      return false;
    }
    return _retryPendingInput(request);
  }

  Future<bool> _retryPendingInput(
    SessionDraftStartRequest request, {
    bool requireActive = false,
  }) {
    final navigation = _manager._dependencies.selectionNavigationGeneration
        ?.call();
    final future = _writes.enqueue(() {
      if (_closed ||
          !identical(pendingStart, request) ||
          (requireActive && !_manager._isActiveController(this))) {
        return Future.value(false);
      }
      return _submit(navigation, retry: request);
    });
    submission = future;
    _publish();
    return future.whenComplete(() {
      submission = null;
      if (!_manager._closed && !disposed) _publish();
    });
  }

  Future<void> removeSubmission(String inputId) async {
    if (pendingStart == null) {
      _manager._preparation(this, null, expectedInputId: inputId);
      _manager.markInputsPresented([inputId]);
    }
  }

  Future<void> reopenRejectedStart(String inputId) {
    if (_activeFrozenInput(inputId) == null) return Future.value();
    return _writes.enqueue(() async {
      final pending = _activeFrozenInput(inputId);
      final preparation = _manager.state.preparations[workspaceId];
      if (pending == null ||
          preparation?.inputId != inputId ||
          preparation?.canReopen != true) {
        return;
      }
      final draft = await _manager._transport.reopenSessionDraft(pending);
      saved = draft;
      pendingStart = null;
      _manager._preparation(this, null, expectedInputId: pending.operationId);
      _manager.markInputsPresented([pending.operationId]);
      _showAttachments(draft);
      _publish();
    });
  }

  Future<void> discard({String? expectedInputId}) {
    if (_closed || submission != null) return Future.value();
    return _writes.enqueue(() async {
      if (_closed || submission != null) return;
      final pending = expectedInputId == null
          ? pendingStart
          : _activeFrozenInput(expectedInputId);
      if (expectedInputId != null && pending == null) return;
      final draft = pending == null ? await _save() : await _load();
      await _manager._transport.discardSessionDraft(
        draft.threadId,
        draft.revision,
      );
      if (pending != null) {
        _manager._preparation(this, null, expectedInputId: pending.operationId);
        _manager.markInputsPresented([pending.operationId]);
      }
      _resetWorkspaceState();
      _manager._preparation(this, null);
      _manager._clearWorkspaceSubmissions(this);
      _publish(syncAttachments: true);
    });
  }

  Future<void>? flushForExit() {
    saveTimer?.cancel();
    saveTimer = null;
    if (workspaceId.isEmpty ||
        closing ||
        disposed ||
        _manager._closed ||
        !_manager._hasDraftTransport ||
        pendingStart != null ||
        editVersion == savedVersion) {
      return null;
    }
    return _writes.enqueue(_save).then<void>((_) {});
  }

  Future<void> flushPendingEdits() async {
    saveTimer?.cancel();
    saveTimer = null;
    if (workspaceId.isEmpty ||
        _closed ||
        !_manager._hasDraftTransport ||
        pendingStart != null ||
        editVersion == savedVersion) {
      return;
    }
    await _writes.enqueue(_save);
  }

  Future<void> closeForArchive() async {
    closing = true;
    configGeneration++;
    saveTimer?.cancel();
    saveTimer = null;
    if (workspaceId.isNotEmpty &&
        !disposed &&
        !_manager._closed &&
        _manager._hasDraftTransport &&
        pendingStart == null &&
        editVersion != savedVersion) {
      try {
        await _writes.enqueue(_save);
      } catch (error) {
        // Archiving must still release local resources if persistence rejects a late flush,
        // while surfacing the failure instead of silently swallowing it.
        if (!_manager._closed && !_manager._dependencies.isClosed) {
          _manager._dependencies.attachments.reportNewThreadFailure(
            workspaceId,
            error,
          );
        }
      }
    }
    _writes.seal();
    try {
      await _writes.join();
    } finally {
      disposed = true;
    }
  }

  void seal() => _writes.seal();
  Future<void> join() => _writes.join();
}
