import '../../presentation/providers/typed_observation.dart';

import 'package:anywork_client/observations.dart'
    show ObservationPhase, ObservationState;
import 'package:anywork_client/statistics.dart'
    show TokenSpeedSnapshot, StatisticsEvidence;

import 'dart:async';

import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../presentation/providers/agent_statistics_providers.dart';
import '../../presentation/providers/client_provider.dart';
import '../../presentation/providers/account_domains.dart';
import '../../presentation/providers/mcp_store.dart';
import '../../presentation/providers/observe_client.dart';
import '../../presentation/providers/thread_directory_store.dart';
import '../../presentation/providers/thread_session_store.dart';
import '../../presentation/providers/settings_store.dart';

import 'package:anywork_client/studio_client.dart';

import '../../domain/models/studio_models.dart';
import 'started_items_state.dart';
import 'started_mcp_section.dart';

part 'status_view.g.dart';

const statusEmptyRuntime = ThreadRuntimeView(
  modelId: '',
  contextTokens: 0,
  contextWindow: 0,
  totalTokens: 0,
  activeSkills: [],
  activeMcpServers: [],
  activeLspServers: [],
);

/// A display observation only: Client remains the sole owner of topic streams.
@riverpod
class StartedItemsViewModel extends _$StartedItemsViewModel {
  final _pending = <String>{};
  final _errors = <String, String>{};
  void Function()? _closeRetention;
  bool _refreshScheduled = false;

  @override
  FutureOr<StartedItemsState> build(String threadId) {
    // Listen without invalidating this command owner. A canonical provider may
    // rebuild while an operation is pending and the menu has no listeners.
    ref.listen(threadSessionStoreProvider(threadId), (previous, next) {
      final before = previous?.runtime;
      final after = next.runtime;
      if (!_sameList(
            before?.activeSkills ?? const [],
            after?.activeSkills ?? const [],
          ) ||
          !_sameList(
            before?.activeMcpServers ?? const [],
            after?.activeMcpServers ?? const [],
          ) ||
          !_sameList(
            before?.activeLspServers ?? const [],
            after?.activeLspServers ?? const [],
          )) {
        _scheduleRefresh();
      }
    });
    ref.listen(threadMcpProvider(threadId), (_, _) => _scheduleRefresh());
    return _project();
  }

  void _scheduleRefresh() {
    if (_refreshScheduled) return;
    _refreshScheduled = true;
    // A paused canonical provider may flush while the menu is mounting.
    // Publish after that build, coalescing only notifications from this turn.
    scheduleMicrotask(() {
      _refreshScheduled = false;
      _refresh();
    });
  }

  void _refresh() {
    if (!ref.mounted) return;
    try {
      state = AsyncData(_project());
    } catch (error, stack) {
      state = AsyncError(error, stack);
    }
  }

  StartedItemsState _project() {
    final runtime = ref.read(threadSessionStoreProvider(threadId)).runtime;
    final skills = runtime?.activeSkills;
    final lspNames = runtime?.activeLspServers ?? const <String>[];
    final mcp = ref.read(threadMcpProvider(threadId));
    final mcpServices = <StartedService>[
      for (final server in mcp.value?.servers ?? const <ThreadMcpServerState>[])
        // 与 ACP 菜单共用同一行映射，来源、执行位置与工具数不再被丢弃。
        startedMcpService(server),
    ];
    final mcpNames = mcp.loaded
        ? const <String>[]
        : runtime?.activeMcpServers ?? const <String>[];
    final knownMcp = {for (final service in mcpServices) service.id};
    for (final name in mcpNames) {
      if (knownMcp.add(name)) {
        mcpServices.add(
          StartedService(
            id: name,
            name: name,
            status: StartedServiceStatus.ready,
          ),
        );
      }
    }
    return StartedItemsState(
      skills: skills ?? const [],
      skillsTotal: skills?.length ?? 0,
      mcpStateTotal: mcpNames.length,
      mcp: mcpServices,
      mcpSync: mcp.sync,
      lspSync: const DomainSyncStatus(),
      lspStateTotal: lspNames.length,
      lsp: [
        for (final name in lspNames.toSet())
          StartedService(
            id: name,
            name: name,
            status: StartedServiceStatus.ready,
          ),
      ],
      // The connector selects the current binding from this command state.
      pending: Set.unmodifiable(_pending),
      errors: Map.unmodifiable(_errors),
    );
  }

  /// Pure presentation of the current popover snapshot and admitted commands.
  StartedItemsState withLsp(
    StartedItemsState state,
    ObservationState<ThreadLspStateSnapshot>? observation,
  ) {
    final snapshot = observation?.value;
    final prefix = 'lsp:${snapshot?.bindingId}:';
    return state.copyWith(
      lspStateTotal: snapshot == null ? state.lspStateTotal : 0,
      lsp: snapshot == null
          ? state.lsp
          : snapshot.servers.map(_lspService).toList(),
      lspSync: observation == null
          ? const DomainSyncStatus()
          : DomainSyncStatus.fromObservation(observation),
      pending: {
        for (final key in state.pending)
          if (!key.startsWith('lsp:'))
            key
          else if (key.startsWith(prefix))
            'lsp:${key.substring(prefix.length)}',
      },
      errors: {
        for (final entry in state.errors.entries)
          if (!entry.key.startsWith('lsp:'))
            entry.key: entry.value
          else if (entry.key.startsWith(prefix))
            'lsp:${entry.key.substring(prefix.length)}': entry.value,
      },
    );
  }

  Future<void> reconnectMcp([String? serverId]) =>
      _run(serverId == null ? 'mcp' : 'mcp:$serverId', () async {
        await ref
            .read(anyworkClientProvider)
            .directoryCommands
            .reconnectThreadMcp(threadId: threadId, serverId: serverId);
      });

  Future<void> reconnectLsp(String bindingId, String serverId) {
    final client = ref.read(anyworkClientProvider);
    return _run('lsp:$bindingId:$serverId', () async {
      await client.directoryCommands.resetThreadLspServer(
        threadId: threadId,
        bindingId: bindingId,
        serverId: serverId,
      );
    });
  }

  Future<void> compact() => _run(
    'compact',
    () =>
        ref.read(anyworkClientProvider).threadCommands.compactThread(threadId),
  );

  Future<void> _run(String key, Future<void> Function() command) async {
    if (!_pending.add(key)) return;
    // Keep presentation of an admitted command alive until its real completion.
    // Closing the popover never cancels Client's command or shared resources.
    _closeRetention ??= ref.keepAlive().close;
    _errors.remove(key);
    _refresh();
    try {
      await command();
    } catch (error) {
      _errors[key] = error.toString();
    } finally {
      _pending.remove(key);
      if (ref.mounted) _refresh();
      if (_pending.isEmpty) {
        _closeRetention?.call();
        _closeRetention = null;
      }
    }
  }
}

StartedService _lspService(LspServerStateView server) {
  final state = server.state;
  final activity = state is LspAvailableState ? state.activity : null;
  return StartedService(
    id: server.id,
    name: server.displayName,
    status: switch (state) {
      LspCheckingState() => switch (server.phase) {
        'initializing' => StartedServiceStatus.initializing,
        'starting' => StartedServiceStatus.starting,
        'loading' => StartedServiceStatus.loading,
        'probing' => StartedServiceStatus.probing,
        _ => StartedServiceStatus.checking,
      },
      LspDisabledState() => StartedServiceStatus.disabled,
      LspUnavailableState() => StartedServiceStatus.failed,
      LspAvailableState(activity: LspIdleActivity()) =>
        StartedServiceStatus.ready,
      LspAvailableState(activity: LspIndexingActivity()) =>
        StartedServiceStatus.indexing,
      LspAvailableState(activity: LspBusyActivity()) =>
        StartedServiceStatus.busy,
    },
    percentage: switch (activity) {
      LspIndexingActivity(:final percentage) ||
      LspBusyActivity(:final percentage) => percentage,
      _ => null,
    },
    diagnostic: switch (state) {
      LspCheckingState(:final message) ||
      LspDisabledState(:final message) ||
      LspUnavailableState(:final message) => message,
      LspAvailableState() => switch (activity) {
        LspIndexingActivity(:final title, :final message) ||
        LspBusyActivity(
          :final title,
          :final message,
        ) => [?title, ?message].join('\n'),
        _ => null,
      },
    },
    canReconnect: state is! LspDisabledState,
  );
}

/// Stable status-bar fields for one Thread. Throughput and context are not
/// part of this value, so response-timing updates cannot rebuild the chrome.
@riverpod
StatusBarView? statusBarView(Ref ref, String threadId) {
  final row = _threadIdentity(ref, threadId);
  if (row == null) return null;
  final accounts = ref.watch(modelSelectionAccountsProvider);
  final roles = ref.watch(settingsStoreProvider).canonical?.roles;
  final chrome =
      _observeSession(
        ref,
        threadId,
        _chromeFromSession,
        equals: _chromeEquals,
      ) ??
      (isBusy: false, modelRoute: null);
  return StatusBarView(
    row: row,
    accounts: accounts,
    roles: roles ?? const [],
    isBusy: chrome.isBusy,
    modelRoute: chrome.modelRoute,
  );
}

@riverpod
StudioContextProjection? statusContextProjection(Ref ref, String threadId) {
  final accounts = ref.watch(modelSelectionAccountsProvider);
  return _observeSession(
    ref,
    threadId,
    (session) => StudioContextProjection.fromRuntime(
      session.runtime ?? statusEmptyRuntime,
      modelRoute: session.modelRoute,
      accounts: accounts,
      isBusy: session.activeTurn?.state.isBusy ?? false,
    ),
  );
}

/// The runtime's rate of the current member, without an Agent statistics feed.
@riverpod
StudioThroughputProjection? statusThroughputProjection(
  Ref ref,
  String threadId,
) {
  final key = ref.watch(agentKeyForThreadProvider(threadId));
  if (key == null) return null;
  final speed = ref.watch(observe<TokenSpeedSnapshot>(key));
  final value = speed.value;
  if (speed.phase == ObservationPhase.deleted ||
      value?.tokensPerSecond == null) {
    return null;
  }
  return StudioThroughputProjection(
    threadId: threadId,
    tokensPerSecond: value!.tokensPerSecond,
    evidence: value.evidence ?? StatisticsEvidence.unknown,
  );
}

typedef _StatusChrome = ({bool isBusy, ThreadModelRouteView? modelRoute});

_StatusChrome _chromeFromSession(ThreadSessionState session) => (
  isBusy: session.activeTurn?.state.isBusy ?? false,
  modelRoute: session.modelRoute,
);

bool _chromeEquals(_StatusChrome left, _StatusChrome right) {
  return left.isBusy == right.isBusy && left.modelRoute == right.modelRoute;
}

bool _sameList<T>(List<T> left, List<T> right) {
  if (identical(left, right)) return true;
  if (left.length != right.length) return false;
  for (var index = 0; index < left.length; index++) {
    if (left[index] != right[index]) return false;
  }
  return true;
}

T? _observeSession<T>(
  Ref ref,
  String threadId,
  T Function(ThreadSessionState session) project, {
  bool Function(T left, T right)? equals,
}) {
  final client = ref.read(anyworkClientProvider);
  if (client.isClosed) return null;
  final owner = client.conversations.existingSession(threadId);
  if (owner == null) {
    observeClientDemand(
      ref,
      ownsFailure: (owner) => owner == 'session:$threadId',
    );
    return null;
  }
  // Shutdown can retain a session after its display observation has closed.
  if (owner.isClosed) return null;
  late final T current;
  current = project(
    observeClient(ref, owner.source, (next) {
      final projected = project(next);
      final unchanged = equals == null
          ? projected == current
          : equals(projected, current);
      if (!unchanged) ref.invalidateSelf();
    }),
  );
  return current;
}

SessionDirectoryRow? _threadIdentity(Ref ref, String threadId) {
  return ref.watch(threadMetadataStoreProvider(threadId)).frame?.row;
}
