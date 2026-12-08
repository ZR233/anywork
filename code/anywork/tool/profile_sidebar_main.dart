import 'dart:convert';
import 'dart:developer';
import 'dart:io' show Platform;
import 'dart:typed_data' show Uint8List;

import 'package:anywork/main.dart' as application;
import 'package:anywork/src/app/app_composition.dart';
import 'package:anywork/src/features/conversation/timeline/views/timeline_view.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_connectors.dart';
import 'package:anywork/src/rust/api/studio/types/response.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/foundation.dart' show kProfileMode;
import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_driver/driver_extension.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart'
    show BaseHandler, NormalTask, SseCodec;

/// Opt-in Native Profile application. The ordinary product has no probe or timer.
void main() {
  if (!kProfileMode) {
    throw StateError('The sidebar probe requires a native Profile build');
  }
  enableFlutterDriverExtension();
  final clock = Stopwatch()..start();
  final transitions = <Map<String, Object?>>[];
  int? bootstrapResponseUs;
  final startupWireBytes = <int>[];
  final startupDirectoryRows = <Map<String, int>>[];
  final graph = createProductionAppGraph(
    bridgeHandler: _StartupHandler((bytes, state) {
      bootstrapResponseUs ??= clock.elapsedMicroseconds;
      startupWireBytes.add(bytes);
      if (state is BridgeStudioStateSnapshot) {
        startupDirectoryRows.add({
          if (state.projectDirectory case BridgeProjectDirectoryState_Ready(
            :final value,
          ))
            'projects': value.projects.length,
          if (state.threadDirectory case BridgeThreadDirectoryPage_Ready(
            :final value,
          ))
            'threads': value.rows.length,
        });
      }
    }),
    resourceTrace: (id, scope, owner, ownership, phase) {
      transitions.add({
        'elapsedUs': clock.elapsedMicroseconds,
        'id': id.toString(),
        'scope': scope,
        'owner': owner,
        'ownership': ownership?.name,
        'phase': phase.name,
      });
    },
  );
  final workspaceId = Platform.environment['ANYWORK_PROFILE_STARTUP_WORKSPACE'];
  final threadId = Platform.environment['ANYWORK_PROFILE_STARTUP_THREAD'];
  if (workspaceId != null || threadId != null) {
    if (workspaceId == null ||
        workspaceId.isEmpty ||
        threadId == null ||
        threadId.isEmpty) {
      throw ArgumentError('Startup restore requires both workspace and thread');
    }
    graph.client.selection.restoreStartup(
      workspaceId: workspaceId,
      threadId: threadId,
      needsOpen: true,
    );
  }
  final binding = WidgetsBinding.instance;
  int? exactMetadataFrameUs;
  int? selectedWorkspaceFrameUs;
  int? navigationFrameUs;
  int? restoredThreadFrameUs;
  String? readyThread() {
    final conversations = graph.client.conversations;
    final visible = conversations.visibleThreadId.value;
    return visible != null &&
            conversations.sessionState(visible)?.workspace != null
        ? visible
        : null;
  }

  void captureStartupFrame(Duration _) {
    final frameUs = clock.elapsedMicroseconds;
    final canRecordRestoredThread =
        threadId != null && readyThread() == threadId;
    if (threadId != null &&
        exactMetadataFrameUs == null &&
        graph.client.threadDirectory.observedThread(threadId) != null) {
      exactMetadataFrameUs = frameUs;
    }
    if (canRecordRestoredThread) selectedWorkspaceFrameUs ??= frameUs;
    void visit(Element element) {
      final widget = element.widget;
      if (navigationFrameUs == null &&
          widget.key == const ValueKey('sidebar-search') &&
          globalRect(element.renderObject)?.isEmpty == false) {
        navigationFrameUs = frameUs;
      }
      if (canRecordRestoredThread &&
          restoredThreadFrameUs == null &&
          widget is TimelineView &&
          widget.threadId == threadId &&
          globalRect(element.renderObject)?.isEmpty == false) {
        restoredThreadFrameUs = frameUs;
      }
      if (navigationFrameUs == null ||
          (canRecordRestoredThread && restoredThreadFrameUs == null)) {
        element.visitChildren(visit);
      }
    }

    if (navigationFrameUs == null || canRecordRestoredThread) {
      binding.rootElement?.visitChildren(visit);
    }
    if (navigationFrameUs == null ||
        (threadId != null &&
            (restoredThreadFrameUs == null || exactMetadataFrameUs == null))) {
      binding.addPostFrameCallback(captureStartupFrame);
    }
  }

  binding.addPostFrameCallback(captureStartupFrame);
  final frames = <Map<String, int>>[];
  binding.addTimingsCallback((timings) {
    for (final frame in timings) {
      frames.add({
        'buildUs': frame.buildDuration.inMicroseconds,
        'rasterUs': frame.rasterDuration.inMicroseconds,
        'totalUs': frame.totalSpan.inMicroseconds,
      });
    }
  });

  registerExtension('ext.anywork.sidebarProfile', (method, parameters) async {
    try {
      final action = parameters['action'];
      if (action == 'drainLifecycle') {
        final response = ServiceExtensionResponse.result(
          jsonEncode({'events': transitions}),
        );
        transitions.clear();
        return response;
      }
      Rect? viewport;
      ScrollController? controller;
      final mountedRows = <String, Rect?>{};
      final projects = <String>[];
      Rect? contextReadout;
      var contextOpen = false;
      String? timelineThread;
      void visit(Element element) {
        final widget = element.widget;
        if (widget.key == const ValueKey('sidebar-project-tree')) {
          viewport = globalRect(element.renderObject);
          controller = switch (widget) {
            CustomScrollView() => widget.controller,
            SingleChildScrollView() => widget.controller,
            _ => null,
          };
        } else if (widget is SidebarThreadConnector) {
          mountedRows[widget.threadId] = globalRect(element.renderObject);
        } else if (widget is SidebarProjectConnector) {
          projects.add(widget.projectId);
        } else if (widget.key == const ValueKey('context-usage')) {
          contextReadout = globalRect(element.renderObject);
        } else if (widget.key == const ValueKey('context-usage-detail')) {
          contextOpen = true;
        } else if (widget is TimelineView &&
            globalRect(element.renderObject)?.isEmpty == false) {
          timelineThread = widget.threadId;
        }
        element.visitChildren(visit);
      }

      WidgetsBinding.instance.rootElement?.visitChildren(visit);
      switch (action) {
        case 'idle':
          FocusManager.instance.primaryFocus?.unfocus();
          return ServiceExtensionResponse.result('{}');
        case 'resetFrames':
          frames.clear();
        case 'animate':
          final scroll = controller;
          if (scroll == null || !scroll.hasClients) {
            return ServiceExtensionResponse.error(
              ServiceExtensionResponse.extensionError,
              'Sidebar viewport is not attached',
            );
          }
          final fraction = double.parse(parameters['fraction']!);
          await scroll.animateTo(
            scroll.position.maxScrollExtent * fraction,
            duration: const Duration(milliseconds: 420),
            curve: Curves.linear,
          );
          return ServiceExtensionResponse.result('{}');
        case 'hover':
          final target = parameters['target'] == 'context'
              ? contextReadout?.center
              : mountedRows[parameters['threadId']]?.center;
          if (target == null) {
            throw StateError('The requested hover target is not mounted');
          }
          WidgetsBinding.instance.handlePointerEvent(
            PointerHoverEvent(
              position: target,
              kind: PointerDeviceKind.mouse,
              device: 987,
            ),
          );
          return ServiceExtensionResponse.result('{}');
        case 'leave':
          WidgetsBinding.instance.handlePointerEvent(
            const PointerRemovedEvent(
              kind: PointerDeviceKind.mouse,
              device: 987,
            ),
          );
          return ServiceExtensionResponse.result('{}');
      }
      final bounds = viewport;
      final windows = graph.client.threadDirectory.observedWindows.toList();
      final geometry = controller?.hasClients == true
          ? controller!.position
          : null;
      final metadata = {
        for (final id in mountedRows.keys)
          id: ?graph.client.threadDirectory.observedThread(id),
      };
      final observations = graph.client.observations;
      final sessionIds = metadata.values.map((row) => row.sessionId).toSet();
      final demands = <String, int>{
        'projectDirectory': observations.demandCount<ProjectDirectoryState>(),
        'agentDirectory': observations.demandCount<AgentDirectoryState>(),
        for (final sessionId in sessionIds) ...{
          'sessionAgents:$sessionId': observations
              .demandCount<SessionAgentsState>(sessionId),
          'sessionCosts:$sessionId': observations
              .demandCount<SessionCostsStateView>(sessionId),
        },
      }..removeWhere((_, count) => count == 0);
      final visible = <String>[
        if (bounds != null)
          for (final MapEntry(key: id, value: rect) in mountedRows.entries)
            if (rect != null && rect.overlaps(bounds)) id,
      ];
      return ServiceExtensionResponse.result(
        jsonEncode({
          'viewportWidth': bounds?.width,
          'viewportHeight': bounds?.height,
          'offset': geometry?.pixels,
          'maxExtent': geometry?.maxScrollExtent,
          'mountedRows': mountedRows.keys.toList()..sort(),
          'visibleRows': visible..sort(),
          'projectConnectors': projects,
          'contextOpen': contextOpen,
          'threadPins':
              graph.client.settings.state.canonical?.general.pinnedThreadIds,
          'projectOrder': [
            for (final project
                in graph.client.project.state.projects?.values ??
                    const <StudioProject>[])
              if (!project.isStandalone) project.id,
          ],
          'rowSessions': {
            for (final row in metadata.values) row.threadId: row.sessionId,
          },
          'windows': [
            for (final window in windows)
              {
                'project': window.query.workspaceId,
                'archived': window.query.archived,
                'search': window.query.search,
                'pinnedOnly': window.query.threadIds != null,
                'grouped': window.query.groupByWorkspace,
                'before': window.window.before,
                'limit': window.window.limit,
                'rows': window.threadIds.length,
                'workspaces': window.workspaceIds.length,
                'workspaceIds': window.workspaceIds,
                'threadIds': window.threadIds,
                'workspacePins': window.query.pinnedWorkspaceIds,
                'hasNext': window.nextCursor != null,
              },
          ],
          'loadedRows': windows
              .expand((window) => window.threadIds)
              .toSet()
              .length,
          'observationDemands': demands,
          'startupWireBytes': startupWireBytes,
          'startupDirectoryRows': startupDirectoryRows,
          'startupPhaseMarks': {
            'bootstrapResponseUs': bootstrapResponseUs,
            'exactMetadataFrameUs': exactMetadataFrameUs,
            'selectedWorkspaceFrameUs': selectedWorkspaceFrameUs,
          },
          'commandObservers': graph.client.threadCommands.source.observerCount,
          'selectedThread': graph.client.selection.state.selectedThreadId,
          'readyThread': readyThread(),
          'timelineThread': timelineThread,
          'navigationFrameUs': navigationFrameUs,
          'restoredThreadFrameUs': restoredThreadFrameUs,
          'runningRows': [
            for (final row in metadata.values)
              if (row.backend case NativeAgentBackendView(
                status: ThreadStatusView.running,
              ))
                row.threadId,
          ],
          'transientFrameCallbacks':
              WidgetsBinding.instance.transientCallbackCount,
          'frames': action == 'frames' ? frames : null,
        }),
      );
    } catch (error, stack) {
      return ServiceExtensionResponse.error(
        ServiceExtensionResponse.extensionError,
        '$error\n$stack',
      );
    }
  });

  application.bootstrapStudio(graph: graph);
}

final class _StartupHandler extends BaseHandler {
  _StartupHandler(this.record);

  final void Function(int, Object?) record;

  @override
  Future<S> executeNormal<S, E extends Object>(NormalTask<S, E> task) {
    final codec = task.codec;
    if (task.constMeta.debugName != 'read_studio_state' ||
        codec is! SseCodec<S, E>) {
      return super.executeNormal(task);
    }
    return super.executeNormal(
      NormalTask<S, E>(
        callFfi: task.callFfi,
        codec: _StartupCodec(codec, record),
        constMeta: task.constMeta,
        argValues: task.argValues,
        apiImpl: task.apiImpl,
      ),
    );
  }
}

final class _StartupCodec<S, E extends Object> extends SseCodec<S, E> {
  _StartupCodec(SseCodec<S, E> codec, this.record)
    : super(
        decodeSuccessData: codec.decodeSuccessData,
        decodeErrorData: codec.decodeErrorData,
      );

  final void Function(int, Object?) record;

  @override
  S decodeObject(dynamic raw) {
    final value = super.decodeObject(raw);
    if (raw is Uint8List) record(raw.lengthInBytes, value);
    return value;
  }
}

Rect? globalRect(RenderObject? render) {
  if (render is! RenderBox || !render.attached || !render.hasSize) return null;
  final offset = render.localToGlobal(Offset.zero);
  return offset & render.size;
}
