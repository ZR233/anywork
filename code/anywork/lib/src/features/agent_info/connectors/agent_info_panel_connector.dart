import 'dart:async';

import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart' show StudioAgentView;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import '../../../platform/external_url_launcher.dart';
import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/project_store.dart';
import '../../../presentation/providers/thread_directory_store.dart';
import '../../../presentation/providers/thread_session_store.dart';
import '../../conversation/acp/view_models/acp_session_view_model.dart'
    show formatAcpError;
import '../../conversation/timeline/connectors/timeline_media_connector.dart';
import '../agent_info_views.dart';
import '../view_models/agent_info_view_model.dart';

class NativeAgentInfoPanelConnector extends ConsumerWidget {
  const NativeAgentInfoPanelConnector({required this.threadId, super.key});

  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final client = ref.watch(anyworkClientProvider);
    final metadata = ref.watch(
      threadSessionStoreProvider(threadId).select(nativeAgentInfoMetadata),
    );
    final activity = ref.watch(
      threadSessionStoreProvider(threadId).select((state) => state.activity),
    );
    final agents = ref.watch(
      projectStoreProvider.select((state) => state.agents),
    );
    return _AgentInfoQuery(
      request: (client, threadId, metadata),
      read: () => client.readThreadAgentInfo(threadId),
      present: (snapshot) => nativeAgentInfoViewData(snapshot, context.l10n),
      backgroundTasks: nativeAgentBackgroundTasks(activity),
      runningChildThreads: nativeAgentRunningChildThreads(
        threadId: threadId,
        agents: agents?.values ?? const <StudioAgentView>[],
      ),
      onSelectChildThread: (targetThreadId) =>
          unawaited(client.directoryCommands.selectThread(targetThreadId)),
    );
  }
}

class AcpAgentInfoPanelConnector extends ConsumerWidget {
  const AcpAgentInfoPanelConnector({
    required this.threadId,
    required this.metadata,
    super.key,
  });

  final String threadId;
  final AcpAgentInfoMetadata metadata;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final target =
        metadata.target ??
        ref.watch(
          threadMetadataStoreProvider(threadId).select((state) {
            final row = state.frame?.row;
            if (row == null) return null;
            // The read API accepts directory identity when there is no resident
            // materialization. A live read must carry the original instance.
            return AcpSessionTargetView(
              sessionId: row.sessionId,
              agentId: row.agentId,
              threadId: row.threadId,
              instance: BigInt.zero,
            );
          }),
        );
    if (target == null) return const AgentInfoPanelView();
    final client = ref.watch(anyworkClientProvider);
    return _AgentInfoQuery(
      request: (client, target, metadata),
      read: () => client.acpSessions.readAgentInfo(target),
      present: (snapshot) => acpAgentInfoViewData(snapshot, context.l10n),
    );
  }
}

class _AgentInfoQuery<T extends Object> extends ConsumerStatefulWidget {
  const _AgentInfoQuery({
    required this.request,
    required this.read,
    required this.present,
    this.backgroundTasks = const [],
    this.runningChildThreads = const [],
    this.onSelectChildThread,
  });

  final Object request;
  final Future<T> Function() read;
  final AgentInfoViewData Function(T) present;
  final List<AgentBackgroundTaskViewData> backgroundTasks;
  final List<AgentRunningChildThreadViewData> runningChildThreads;
  final ValueChanged<String>? onSelectChildThread;

  @override
  ConsumerState<_AgentInfoQuery<T>> createState() => _AgentInfoQueryState<T>();
}

class _AgentInfoQueryState<T extends Object>
    extends ConsumerState<_AgentInfoQuery<T>> {
  Future<T>? _result;

  @override
  void didUpdateWidget(covariant _AgentInfoQuery<T> oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.request != oldWidget.request) _result = null;
  }

  void _reload() {
    setState(() {
      _result = null;
    });
  }

  @override
  Widget build(BuildContext context) {
    final read = _result ??= Future.sync(widget.read);
    // FutureBuilder ignores completions from retired futures and from a
    // disposed panel. Waiting never displays the previous request's snapshot.
    return FutureBuilder<T>(
      future: read,
      builder: (context, result) {
        if (result.connectionState != ConnectionState.done) {
          return AgentInfoPanelView(
            backgroundTasks: widget.backgroundTasks,
            runningChildThreads: widget.runningChildThreads,
            onSelectChildThread: widget.onSelectChildThread,
          );
        }
        if (result.error case final error?) {
          return AgentInfoPanelView(
            errorMessage: formatAcpError(error),
            onRetry: _reload,
            backgroundTasks: widget.backgroundTasks,
            runningChildThreads: widget.runningChildThreads,
            onSelectChildThread: widget.onSelectChildThread,
          );
        }
        return AgentInfoPanelView(
          data: widget.present(result.requireData),
          onRefresh: _reload,
          backgroundTasks: widget.backgroundTasks,
          runningChildThreads: widget.runningChildThreads,
          onSelectChildThread: widget.onSelectChildThread,
          isSafeLink: (url) => safeExternalWebUrl(url) != null,
          onOpenLink: (raw) {
            final url = safeExternalWebUrl(raw);
            if (url == null || !context.mounted || _result != read) return;
            unawaited(
              ref.read(externalUrlLauncherProvider)(url).catchError((
                Object error,
              ) {
                if (context.mounted && _result == read) {
                  ScaffoldMessenger.of(context)
                      .showSnackBar(SnackBar(content: Text(error.toString())));
                }
              }),
            );
          },
          imageBuilder: (_, url) => TimelineRemoteImageConnector(url: url),
        );
      },
    );
  }
}
