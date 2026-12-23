import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../presentation/providers/typed_observation.dart';
import '../../presentation/providers/selection_store.dart';
import '../../presentation/providers/settings_store.dart';
import '../../presentation/providers/bots_store.dart';
import '../../presentation/providers/project_store.dart';
import '../../presentation/providers/thread_session_store.dart';
import '../../presentation/providers/account_domains.dart';

import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart';

/// 设置页是否已经有可渲染的配置 canonical。
///
/// 传输失败只在尚无 last-known 快照时占位；已有快照后由各 tab 自己的 topic 状态提示。
class SettingsPageReadiness {
  const SettingsPageReadiness({
    required this.ready,
    required this.error,
    required this.settingsRevision,
    required this.configSync,
  });

  final bool ready;
  final String? error;
  final int settingsRevision;
  final DomainSyncStatus configSync;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsPageReadiness &&
          ready == other.ready &&
          error == other.error &&
          settingsRevision == other.settingsRevision &&
          configSync == other.configSync;

  @override
  int get hashCode => Object.hash(ready, error, settingsRevision, configSync);
}

final settingsPageReadinessProvider =
    Provider.autoDispose<SettingsPageReadiness>((ref) {
      final selected = ref.watch(
        settingsStoreProvider.select(
          (state) => (
            ready: state.canonical != null,
            revision: state.settingsRevision,
            sync: state.configSync,
          ),
        ),
      );
      return SettingsPageReadiness(
        ready: selected.ready,
        error: selected.ready ? null : _syncError(selected.sync),
        settingsRevision: selected.revision,
        configSync: selected.sync,
      );
    }, name: 'settingsPageReadinessProvider');

class SettingsInstructionsView {
  const SettingsInstructionsView({
    required this.settings,
    required this.settingsRevision,
  });

  final InstructionsSettingsView settings;
  final int settingsRevision;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsInstructionsView &&
          settingsRevision == other.settingsRevision &&
          identical(settings, other.settings);

  @override
  int get hashCode => Object.hash(settingsRevision, identityHashCode(settings));
}

final settingsInstructionsViewProvider =
    Provider.autoDispose<SettingsInstructionsView>((ref) {
      final selected = ref.watch(
        settingsStoreProvider.select(
          (state) => (
            settings: state.canonical?.instructions,
            revision: state.settingsRevision,
          ),
        ),
      );
      return SettingsInstructionsView(
        settings: selected.settings ?? const InstructionsSettingsView(),
        settingsRevision: selected.revision,
      );
    }, name: 'settingsInstructionsViewProvider');

class SettingsGeneralView {
  const SettingsGeneralView({
    required this.settings,
    required this.webSearch,
    required this.deepSeekWebSearch,
    required this.settingsRevision,
    required this.threadRevision,
  });

  final GeneralSettingsView settings;
  final WebSearchSettingsView webSearch;
  final DeepSeekWebSearchSettingsView deepSeekWebSearch;
  final int settingsRevision;
  final int threadRevision;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsGeneralView &&
          settingsRevision == other.settingsRevision &&
          threadRevision == other.threadRevision &&
          identical(settings, other.settings) &&
          identical(webSearch, other.webSearch) &&
          identical(deepSeekWebSearch, other.deepSeekWebSearch);

  @override
  int get hashCode => Object.hash(
    settingsRevision,
    threadRevision,
    identityHashCode(settings),
    identityHashCode(webSearch),
    identityHashCode(deepSeekWebSearch),
  );
}

final settingsGeneralViewProvider = Provider.autoDispose<SettingsGeneralView>((
  ref,
) {
  final canonical = ref.watch(
    settingsStoreProvider.select((state) => state.canonical),
  );
  final revision = ref.watch(
    settingsStoreProvider.select((state) => state.settingsRevision),
  );
  final session = _watchSelectedSession(ref);
  return SettingsGeneralView(
    settings: canonical?.general ?? const GeneralSettingsView(),
    webSearch: canonical?.webSearch ?? const WebSearchSettingsView(),
    deepSeekWebSearch:
        canonical?.deepSeekWebSearch ?? const DeepSeekWebSearchSettingsView(),
    settingsRevision: revision,
    threadRevision: session?.revision ?? 0,
  );
}, name: 'settingsGeneralViewProvider');

class SettingsMcpView {
  const SettingsMcpView({
    required this.scope,
    required this.catalog,
    required this.revision,
    required this.sync,
  });

  final McpScope scope;
  final McpCatalogSnapshot? catalog;
  final int revision;
  final DomainSyncStatus sync;

  List<McpCatalogEntry> get entries =>
      catalog?.entries ?? const <McpCatalogEntry>[];

  List<McpDocumentDiagnostic> get diagnostics =>
      catalog?.diagnostics ?? const <McpDocumentDiagnostic>[];

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsMcpView &&
          scope == other.scope &&
          revision == other.revision &&
          sync == other.sync &&
          identical(catalog, other.catalog);

  @override
  int get hashCode =>
      Object.hash(scope, revision, sync, identityHashCode(catalog));
}

final settingsScopedMcpViewProvider = Provider.autoDispose
    .family<SettingsMcpView, ({McpScope scope, bool visible})>((ref, target) {
      final observation = target.visible
          ? ref.watch(observe<McpCatalogSnapshot>(target.scope))
          : null;
      return SettingsMcpView(
        scope: target.scope,
        catalog: observation?.value,
        revision: observation?.value?.revision ?? 0,
        sync: observation == null
            ? const DomainSyncStatus()
            : DomainSyncStatus.fromObservation(observation),
      );
    }, name: 'settingsScopedMcpViewProvider');

class SettingsLspView {
  const SettingsLspView({
    required this.workspaceId,
    required this.runtime,
    required this.runtimeRevision,
    required this.sync,
  });

  final String? workspaceId;
  final LspStateSnapshot? runtime;
  final int runtimeRevision;
  final DomainSyncStatus sync;

  List<LspServerStateView> get servers =>
      runtime?.servers ?? const <LspServerStateView>[];

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsLspView &&
          workspaceId == other.workspaceId &&
          runtimeRevision == other.runtimeRevision &&
          sync == other.sync &&
          identical(runtime, other.runtime);

  @override
  int get hashCode => Object.hash(
    workspaceId,
    runtimeRevision,
    sync,
    identityHashCode(runtime),
  );
}

final settingsLspViewProvider = Provider.autoDispose
    .family<SettingsLspView, bool>((ref, visible) {
      final workspaceId = ref.watch(
        selectionStoreProvider.select(
          (state) => _nonBlank(state.selectedProjectId),
        ),
      );
      final runtime = visible ? ref.watch(observe<LspStateSnapshot>()) : null;
      return SettingsLspView(
        workspaceId: workspaceId,
        runtime: runtime?.value,
        runtimeRevision: runtime?.value?.revision ?? 0,
        sync: runtime == null
            ? const DomainSyncStatus()
            : DomainSyncStatus.fromObservation(runtime),
      );
    }, name: 'settingsLspViewProvider');

class SettingsSkillsView {
  const SettingsSkillsView({
    required this.workspaceId,
    required this.settings,
    required this.activeSkills,
    required this.settingsRevision,
    required this.threadRevision,
  });

  final String? workspaceId;
  final SkillsSettingsView? settings;
  final List<ActiveSkill> activeSkills;
  final int settingsRevision;
  final int threadRevision;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsSkillsView &&
          workspaceId == other.workspaceId &&
          settingsRevision == other.settingsRevision &&
          threadRevision == other.threadRevision &&
          identical(settings, other.settings) &&
          listEquals(activeSkills, other.activeSkills);

  @override
  int get hashCode => Object.hash(
    workspaceId,
    settingsRevision,
    threadRevision,
    identityHashCode(settings),
    Object.hashAll(activeSkills),
  );
}

final settingsSkillsViewProvider = Provider.autoDispose<SettingsSkillsView>((
  ref,
) {
  final workspaceId = ref.watch(
    selectionStoreProvider.select(
      (state) => _nonBlank(state.selectedProjectId),
    ),
  );
  final settings = ref.watch(
    settingsStoreProvider.select(
      (state) =>
          (skills: state.canonical?.skills, revision: state.settingsRevision),
    ),
  );
  final session = _watchSelectedSession(ref);
  return SettingsSkillsView(
    workspaceId: workspaceId,
    settings: settings.skills,
    activeSkills: session?.activeSkills ?? const <ActiveSkill>[],
    settingsRevision: settings.revision,
    threadRevision: session?.revision ?? 0,
  );
}, name: 'settingsSkillsViewProvider');

class SettingsBotsView {
  const SettingsBotsView({
    required this.snapshot,
    required this.revision,
    required this.loaded,
    required this.sync,
    required this.queries,
    required this.sends,
    required this.projects,
    required this.modelConfigured,
  });

  final BotsStateSnapshot? snapshot;
  final int revision;
  final bool loaded;
  final DomainSyncStatus sync;
  final BotsQueryState queries;
  final BotsSendState sends;
  final List<StudioProject> projects;
  final bool modelConfigured;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsBotsView &&
          revision == other.revision &&
          loaded == other.loaded &&
          sync == other.sync &&
          queries == other.queries &&
          sends == other.sends &&
          modelConfigured == other.modelConfigured &&
          identical(snapshot, other.snapshot) &&
          identical(projects, other.projects);

  @override
  int get hashCode => Object.hash(
    revision,
    loaded,
    sync,
    queries,
    sends,
    modelConfigured,
    identityHashCode(snapshot),
    identityHashCode(projects),
  );
}

final settingsBotsViewProvider = Provider.autoDispose<SettingsBotsView>((ref) {
  final store = ref.watch(botsStoreProvider);
  final queries = ref.watch(botsQueryStoreProvider);
  final sends = ref.watch(botsSendStoreProvider);
  final settings = ref.watch(
    settingsStoreProvider.select((state) => state.canonical),
  );
  final route = ModelRouteQueries.modeRoute(
    settings?.modeModelRoutes ?? const [],
    ThreadModeId.auto,
  );
  final accounts = ref.watch(modelSelectionAccountsProvider);
  final accountSummaries = ref.watch(accountsStateProvider);
  final model = route == null
      ? null
      : ModelRouteQueries.model(accounts, route.accountId, route.modelId);
  final account = route == null
      ? null
      : accountSummaries.accounts
            .where(
              (summary) =>
                  summary.identity is NativeAccountIdentity &&
                  summary.identity.accountId == route.accountId,
            )
            .firstOrNull;
  final projects = ref.watch(
    projectStoreProvider.select(
      (state) =>
          state.projects?.values.toList(growable: false) ??
          const <StudioProject>[],
    ),
  );
  return SettingsBotsView(
    snapshot: store.value,
    revision: store.revision,
    loaded: store.loaded,
    sync: store.sync,
    queries: queries,
    sends: sends,
    projects: projects,
    modelConfigured: model != null && account?.credentialReady == true,
  );
}, name: 'settingsBotsViewProvider');

/// 单个设置命令的 in-flight 标志。UI 只显示 pending，不改用目标值。
class SettingsCommandPendingView {
  const SettingsCommandPendingView({
    required this.pending,
    required this.settingsRevision,
  });

  final bool pending;
  final int settingsRevision;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is SettingsCommandPendingView &&
          pending == other.pending &&
          settingsRevision == other.settingsRevision;

  @override
  int get hashCode => Object.hash(pending, settingsRevision);
}

final settingsCommandPendingProvider = Provider.autoDispose
    .family<SettingsCommandPendingView, String>((ref, key) {
      final selected = ref.watch(
        settingsStoreProvider.select(
          (state) => (
            pending: state.commands[key]?.isPending ?? false,
            revision: state.settingsRevision,
          ),
        ),
      );
      return SettingsCommandPendingView(
        pending: selected.pending,
        settingsRevision: selected.revision,
      );
    }, name: 'settingsCommandPendingProvider');

final settingsRoleCommandPendingProvider = Provider.autoDispose
    .family<SettingsCommandPendingView, String>((ref, role) {
      final selected = ref.watch(
        settingsStoreProvider.select(
          (state) => (
            pending:
                state.commands['agent-role:modelId:$role']?.isPending == true ||
                state.commands['agent-role:effort:$role']?.isPending == true,
            revision: state.settingsRevision,
          ),
        ),
      );
      return SettingsCommandPendingView(
        pending: selected.pending,
        settingsRevision: selected.revision,
      );
    }, name: 'settingsRoleCommandPendingProvider');

class _SelectedSessionFacts {
  const _SelectedSessionFacts({
    required this.busy,
    required this.revision,
    required this.activeSkills,
  });

  final bool busy;
  final int revision;
  final List<ActiveSkill> activeSkills;
}

_SelectedSessionFacts? _watchSelectedSession(Ref ref) {
  final threadId = ref.watch(
    selectionStoreProvider.select((state) => _nonBlank(state.selectedThreadId)),
  );
  if (threadId == null) return null;
  final session = ref.watch(threadSessionStoreProvider(threadId));
  return _SelectedSessionFacts(
    busy:
        (session.activeTurn?.state.isBusy ?? false) ||
        (session.runtime?.hasActiveWorkflow ?? false),
    revision: session.revision,
    activeSkills: session.runtime?.activeSkills ?? const <ActiveSkill>[],
  );
}

String? _nonBlank(String? value) {
  final trimmed = value?.trim();
  if (trimmed == null || trimmed.isEmpty) return null;
  return trimmed;
}

String? _syncError(DomainSyncStatus sync) {
  if (sync.phase != DomainSyncPhase.failed) return null;
  final message = sync.errorMessage?.trim();
  if (message == null || message.isEmpty) return 'settings unavailable';
  return message;
}
