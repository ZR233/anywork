import 'dart:convert';
import 'dart:developer';

import 'package:anywork/main.dart' as application;
import 'package:anywork/src/app/app_composition.dart';
import 'package:anywork/src/features/shell/sidebar/sidebar_connectors.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/foundation.dart' show kProfileMode;
import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_driver/driver_extension.dart';

/// Opt-in Native Profile application. The ordinary product has no probe or timer.
void main() {
  if (!kProfileMode) {
    throw StateError('The sidebar probe requires a native Profile build');
  }
  enableFlutterDriverExtension();
  final clock = Stopwatch()..start();
  final transitions = <Map<String, Object?>>[];
  final graph = createProductionAppGraph(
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
  final frames = <Map<String, int>>[];
  WidgetsBinding.instance.addTimingsCallback((timings) {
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
          final target = mountedRows[parameters['threadId']]?.center;
          if (target == null) {
            throw StateError('The requested sidebar row is not mounted');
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
      final topics = graph.client.channels.activeTopicRefCountViews();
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
          'projectConnectors': projects..sort(),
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
                'hasNext': window.nextCursor != null,
              },
          ],
          'loadedRows': windows
              .expand((window) => window.threadIds)
              .toSet()
              .length,
          'topics': topics,
          'commandObservers': graph.client.threadCommands.source.observerCount,
          'selectedThread': graph.client.selection.state.selectedThreadId,
          'runningRows': [
            for (final id in mountedRows.keys)
              if (graph.client.threadDirectory.observedThread(id)?.backend
                  case NativeAgentBackendView(status: ThreadStatusView.running))
                id,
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

Rect? globalRect(RenderObject? render) {
  if (render is! RenderBox || !render.attached || !render.hasSize) return null;
  final offset = render.localToGlobal(Offset.zero);
  return offset & render.size;
}
