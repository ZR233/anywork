import '../../models.dart';

enum StudioBootstrapPhase { idle, loading, ready, failed }

/// Application-owned startup status, including failures before any domain has
/// received a baseline. It does not stand in for those domains' revisions.
final class StudioBootstrapState {
  const StudioBootstrapState({
    this.phase = StudioBootstrapPhase.idle,
    this.failure,
  });

  final StudioBootstrapPhase phase;
  final StudioFailure? failure;
}

/// One-time startup facts; never used as mutation-success compensation.
class StudioBootstrap {
  const StudioBootstrap({
    required this.ownerEpoch,
    required this.projectDirectory,
    required this.threadDirectory,
    this.agentDirectory,
    required this.settingsState,
    this.threadModeCatalog,
    this.updaterState,
    required this.persistenceState,
    this.selectedProjectId,
    this.selectedThreadId,
  });
  final String ownerEpoch;
  final ProjectDirectoryState projectDirectory;
  final ThreadDirectoryPage threadDirectory;
  final AgentDirectoryState? agentDirectory;
  final SettingsStateSnapshot settingsState;
  final ThreadModeCatalogView? threadModeCatalog;
  final UpdaterStateSnapshot? updaterState;
  final PersistenceStateSnapshot persistenceState;
  final String? selectedProjectId;
  final String? selectedThreadId;
}
