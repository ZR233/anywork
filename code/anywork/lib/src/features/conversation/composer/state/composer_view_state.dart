import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:freezed_annotation/freezed_annotation.dart';

import '../../../../domain/models/composer_primary_action.dart';
import 'composer_input_state.dart';

part 'composer_view_state.freezed.dart';

@freezed
sealed class ComposerTarget with _$ComposerTarget {
  const factory ComposerTarget.thread({required String threadId}) =
      ThreadComposerTarget;
  const factory ComposerTarget.start({required String workspaceId}) =
      StartComposerTarget;
}

@freezed
abstract class ComposerViewState with _$ComposerViewState {
  const factory ComposerViewState({
    required ComposerInputState input,
    ComposerDockViewState? thread,
    StartPageComposerViewState? start,
    @Default([]) List<ComposerSubmission> submissions,
    @Default({}) Set<String> submissionOperations,
    @Default({}) Map<String, Object> submissionFailures,
    Object? actionFailure,
    @Default([]) List<StudioProject> projects,
    DelegationSettingsView? delegation,
    @Default(ThreadModeCatalogView()) ThreadModeCatalogView modeCatalog,
    @Default(false) bool standalonePreparing,
  }) = _ComposerViewState;
}

@freezed
abstract class StartPageComposerViewState with _$StartPageComposerViewState {
  const StartPageComposerViewState._();

  const factory StartPageComposerViewState({
    required StudioProject? project,
    required List<ModelSelectionAccount> accounts,
    required List<ModeModelRouteView> modeModelRoutes,
    required bool settingsLoaded,

    /// Recovery 已判为访问受阻时不允许编辑；执行阻塞只禁提交。
    required bool canEdit,
    required bool canSubmit,

    /// 同目标规则选出的最高优先级执行阻塞 issue；`null` 表示没有。
    required StudioRecoveryIssue? recoveryIssue,
    required Map<String, CommandStatus> commands,
    required ThreadModeCatalogView? modeCatalog,
    required StartSessionDraft sessionDraft,
    required ComposerThreadState composer,
  }) = _StartPageComposerViewState;

  ThreadModeId get mode => sessionDraft.forProject(project?.id).mode;
  ThreadWorkspaceMode get workspaceMode =>
      sessionDraft.forProject(project?.id).workspaceMode;
  String get draftText => sessionDraft.forProject(project?.id).text;
  bool get submitting => sessionDraft.locked;
  NewThreadPreparation? get preparation =>
      sessionDraft.preparations[project?.id];

  ModeModelRouteView? canonicalRoute(ThreadModeId mode) =>
      _route(mode).canonical;
  bool routePending(ThreadModeId mode) => _route(mode).pending;
  ModeModelRouteView? displayRoute(ThreadModeId mode) => _route(mode).display;
  ModeModelRouteView? laneRoute(ThreadModeId mode) => _route(mode).lane;
  String? routeFailure(ThreadModeId mode) => _route(mode).failure;

  StartRouteQuery _route(ThreadModeId mode) => ModelRouteQueries.startRoute(
    routes: modeModelRoutes,
    commands: commands,
    draft: sessionDraft,
    mode: mode,
  );
}

@freezed
abstract class ComposerDockViewState with _$ComposerDockViewState {
  const ComposerDockViewState._();

  AgentMemberProjection get member =>
      projectThreadMember(row?.threadId ?? '', directoryRow: row);

  const factory ComposerDockViewState({
    required SessionDirectoryRow? row,
    required bool hasSnapshot,
    required int revision,
    required ComposerThreadState composer,
    required PendingInteraction? activeInteraction,
    Object? interactionReadError,
    required StudioTurnView? turn,
    required AgentExecutionView? execution,
    required ContinuationView? continuation,
    required CommandStatus? stopCommand,
    required CommandStatus? continueCommand,
    required ThreadStorageStateView? storage,

    /// 同一 Client 目标规则选出的最高优先级执行恢复阻塞。
    required StudioRecoveryIssue? recoveryIssue,

    /// 当前 Native 目录身份是否已永久封闭执行。
    ///
    /// Closing/closed 时不显示执行入口，历史仍展示、草稿不清；
    /// 独立会话快照中的 Core 资源关闭状态不参与此判定。
    required bool executionClosed,
    required List<ChildInteractionSummary> childInteractions,
    required DomainSyncStatus? childInteractionSync,
    required Map<String, String> childInteractionSources,
    required ThreadModelRouteView? modelRoute,
    ModelRouteDisplay? routeDisplay,
    required bool routePending,
    required String? routeFailure,
    required WorkflowRuntimeView? workflow,
    required List<ModelSelectionAccount> accounts,
    required bool settingsLoaded,
  }) = _ComposerDockViewState;

  bool get isBusy => turn?.state.isBusy ?? false;
  InteractionStopViewState get interactionStop {
    final executionId = execution?.id;
    final command = stopCommand;
    final matches = executionId != null && command?.target.label == executionId;
    return InteractionStopViewState(
      executionId: executionId,
      pending:
          matches &&
          (command?.isPending ?? false) &&
          !(command?.accepted ?? false),
      stopping:
          (execution?.phase.isStopping ?? false) ||
          (matches && (command?.accepted ?? false)),
      failure: command?.phase == CommandPhase.failed ? command?.error : null,
    );
  }

  bool get hasActiveWorkflow => workflow?.isActive ?? false;
  ComposerModelBlocker? get modelBlocker {
    // The toolbar may optimistically show the choice in flight, but it cannot
    // clear a send blocker before the session observes an effective route.
    final canonical = modelRoute;
    final display = displayRoute;
    final canonicalUnavailable =
        canonical?.available == false || (hasSnapshot && canonical == null);
    if (!canonicalUnavailable && display?.available != false) return null;
    final unavailableAccountId = canonicalUnavailable
        ? canonical?.accountId
        : display?.accountId;
    return ComposerModelBlocker(
      accountDisabled: accounts.any(
        (account) => account.id == unavailableAccountId && !account.enabled,
      ),
    );
  }

  bool get modelUnavailable => modelBlocker != null;
  bool get continuationPending =>
      continuation != null &&
      continueCommand?.target.label == continuation!.id &&
      (continueCommand?.isPending ?? false) &&
      !(continueCommand?.accepted ?? false);
  bool get continuationAccepted =>
      (continuation != null &&
      continueCommand?.target.label == continuation!.id &&
      (continueCommand?.accepted ?? false));
  ComposerBlocker? get operationFailure {
    final command =
        continueCommand?.phase == CommandPhase.failed &&
            continuation != null &&
            continueCommand?.target.label == continuation!.id
        ? continueCommand
        : null;
    final error = command?.error;
    return command == null
        ? null
        : ComposerFailureBlocker(
            error?.reason,
            recoveryIssue: recoveryIssueFromFailure(error),
          );
  }

  ComposerBlocker? get canonicalBlocker {
    final current = storage;
    if (current != null && (current.hasFault || current.resumeRequired)) {
      return ComposerStorageBlocker(
        readyToResume: current.resumeRequired && current.canResume,
      );
    }
    if (recoveryIssue case final issue?) return ComposerRecoveryBlocker(issue);
    return modelBlocker;
  }

  ModelRouteDisplay? get displayRoute =>
      routeDisplay ??
      ModelRouteQueries.threadRoute(
        canonical: modelRoute,
        command: null,
        accounts: accounts,
      );
}

/// Pure projection of the current execution and the SDK stop command.
final class InteractionStopViewState {
  const InteractionStopViewState({
    required this.executionId,
    required this.pending,
    required this.stopping,
    required this.failure,
  });

  final String? executionId;
  final bool pending;
  final bool stopping;
  final StudioFailure? failure;

  bool get canStop => executionId != null && !pending && !stopping;
}
