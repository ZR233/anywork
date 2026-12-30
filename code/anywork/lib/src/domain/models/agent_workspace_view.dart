import 'package:anywork_client/models.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:freezed_annotation/freezed_annotation.dart';

part 'agent_workspace_view.freezed.dart';

@freezed
abstract class AgentWorkspaceView with _$AgentWorkspaceView {
  const AgentWorkspaceView._();

  const factory AgentWorkspaceView({
    required SessionDirectoryRow row,
    required SessionDirectoryRow rootRow,
    required AgentWorkspaceSyncState syncState,
    String? loadError,
    required ThreadRuntimeView runtime,
    ThreadModelRouteView? modelRoute,
    required StudioTurnView? turn,
    StudioTurnView? lastTurn,
    required PendingInteraction? activeInteraction,
    required ComposerThreadState composer,
    required List<ModelSelectionAccount> accounts,
    @Default(<ModeModelRouteView>[]) List<ModeModelRouteView> modeModelRoutes,
    required List<RoleSettingsView> roles,
    required List<StudioAgentView> agents,
  }) = _AgentWorkspaceView;

  String get threadId => row.threadId;

  AgentMemberProjection get member => projectThreadMember(
    threadId,
    directoryRow: row,
    agent: agents.where((agent) => agent.threadId == threadId).firstOrNull,
  );

  bool get isRoot => member.isRoot;
  AgentComposerMode get composerMode => member.composerMode;

  bool get isLoading =>
      syncState == AgentWorkspaceSyncState.loading ||
      syncState == AgentWorkspaceSyncState.reconnecting;

  bool get isBusy => turn?.state.isBusy ?? false;
}
