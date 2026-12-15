import 'package:anywork_client/models.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:freezed_annotation/freezed_annotation.dart';

part 'studio_projection_models.freezed.dart';

@freezed
abstract class ShellChromeView with _$ShellChromeView {
  const factory ShellChromeView({
    required List<StudioRecoveryIssue> applicationRecoveryIssues,
    required PersistenceStateSnapshot persistenceState,
  }) = _ShellChromeView;
}

@freezed
abstract class SidebarView with _$SidebarView {
  const SidebarView._();

  const factory SidebarView({
    required List<String> projectIds,
    required String? standaloneProjectId,
    required String? selectedProjectId,
  }) = _SidebarView;

  factory SidebarView.fromProjects({
    required List<StudioProject> projects,
    required String? selectedProjectId,
  }) {
    return SidebarView(
      projectIds: [for (final project in projects) project.id],
      standaloneProjectId: projects
          .where((project) => project.isStandalone)
          .firstOrNull
          ?.id,
      selectedProjectId: selectedProjectId,
    );
  }
}

@freezed
abstract class HeaderView with _$HeaderView {
  const factory HeaderView({
    required SessionDirectoryRow? selectedRootRow,
    required StudioProject? selectedProject,
    required String? selectedProjectId,
    required List<SessionDirectoryRow> workspaceRows,
    required List<StudioAgentView> agents,
    required String? selectedThreadId,
    required ThreadRuntimeView runtime,
    required List<PendingInteraction> pendingInteractions,
  }) = _HeaderView;
}

@freezed
abstract class StatusBarView with _$StatusBarView {
  const StatusBarView._();

  const factory StatusBarView({
    required SessionDirectoryRow row,
    required List<ModelSelectionAccount> accounts,
    required List<RoleSettingsView> roles,
    required bool isBusy,
    ThreadModelRouteView? modelRoute,
  }) = _StatusBarView;
}
