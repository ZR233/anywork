import 'dart:collection';
import 'dart:math' as math;

import 'package:anywork_client/src/modes/domain/mode_editor_models.dart'
    show WorkflowStateKind;
import 'package:anywork_client/src/models/runtime_models.dart';

/// Cardinal side of a workflow state card used as a connection anchor.
enum WorkflowEdgePortSide { top, bottom, left, right }

/// Structural routing category for a directed workflow transition edge.
enum WorkflowEdgeRouteKind {
  /// Standard downward transition between adjacent or unobstructed layers.
  forward,

  /// Left-to-right transition between sibling nodes in the same layer.
  sameRow,

  /// Downward transition skipping one or more populated intermediate layers via
  /// an outer side channel to avoid slicing across intermediate cards.
  skipLayer,

  /// Backward rework loop, self-loop, or right-to-left same-row rollback.
  backward,
}

/// Semantic category for an outgoing transition from the active runtime stage.
enum WorkflowNextRouteKind {
  /// Primary forward progression (including normal completion).
  forward,

  /// Rework or rollback to an earlier or sibling preparation stage.
  rework,

  /// Secondary abort/stop exit when other progression routes exist.
  abort,
}

/// Resolved port endpoints and routing class for a single workflow edge.
final class WorkflowEdgeRoute {
  const WorkflowEdgeRoute({
    required this.kind,
    required this.sourcePortId,
    required this.targetPortId,
    required this.sourceSide,
    required this.targetSide,
    required this.targetsFinal,
    required this.isAbortTarget,
  });

  final WorkflowEdgeRouteKind kind;
  final String sourcePortId;
  final String targetPortId;
  final WorkflowEdgePortSide sourceSide;
  final WorkflowEdgePortSide targetSide;
  final bool targetsFinal;
  final bool isAbortTarget;
}

/// Runtime path projection derived from the immutable graph snapshot and run.
final class WorkflowRuntimePathAnalysis {
  const WorkflowRuntimePathAnalysis({
    required this.currentStateId,
    required this.visitedStateIds,
    required this.traversedEdgeIds,
    required this.nextEdgeKinds,
    required this.nextStateKinds,
    required this.isTerminal,
  });

  final String? currentStateId;
  final Set<String> visitedStateIds;
  final Set<String> traversedEdgeIds;
  final Map<String, WorkflowNextRouteKind> nextEdgeKinds;
  final Map<String, WorkflowNextRouteKind> nextStateKinds;
  final bool isTerminal;
}

const _abortFinalStateIds = <String>{
  'stopped',
  'stop',
  'cancelled',
  'canceled',
  'aborted',
  'failed',
  'terminated',
};

/// Returns `true` when [stateId] is a secondary abort/stop terminal state in a
/// graph that defines more than one terminal state.
bool isWorkflowAbortFinalState(String stateId, Set<String> finalStateIds) {
  if (finalStateIds.length <= 1 || !finalStateIds.contains(stateId)) {
    return false;
  }
  return _abortFinalStateIds.contains(stateId.toLowerCase());
}

/// Computes 0-based vertical topological depths for atomic states and places
/// terminal (`finalState`) nodes on the bottom layer (`maxAtomicDepth + 1`).
Map<String, int> computeVerticalWorkflowDepths(
  WorkflowRuntimeGraphSnapshotView graph,
) {
  final stateMap = <String, WorkflowRuntimeGraphStateView>{
    for (final s in graph.states) s.id: s,
  };
  final atomicAdj = <String, List<String>>{};
  for (final s in graph.states) {
    if (s.kind == WorkflowStateKind.atomic) {
      atomicAdj[s.id] = <String>[];
    }
  }
  for (final e in graph.edges) {
    final src = stateMap[e.sourceStateId];
    final dst = stateMap[e.targetStateId];
    if (src != null &&
        dst != null &&
        src.kind == WorkflowStateKind.atomic &&
        dst.kind == WorkflowStateKind.atomic) {
      atomicAdj[src.id]!.add(dst.id);
    }
  }

  final depths = <String, int>{};
  final queue = Queue<String>();
  if (stateMap[graph.initialStateId]?.kind == WorkflowStateKind.atomic) {
    depths[graph.initialStateId] = 0;
    queue.add(graph.initialStateId);
  }
  while (queue.isNotEmpty) {
    final current = queue.removeFirst();
    final nextDepth = depths[current]! + 1;
    for (final next in atomicAdj[current] ?? const <String>[]) {
      if (!depths.containsKey(next)) {
        depths[next] = nextDepth;
        queue.add(next);
      }
    }
  }

  var maxAtomicDepth = depths.values.fold<int>(-1, math.max);
  for (final s in graph.states) {
    if (s.kind == WorkflowStateKind.atomic && !depths.containsKey(s.id)) {
      maxAtomicDepth += 1;
      depths[s.id] = maxAtomicDepth;
    }
  }
  final terminalDepth = maxAtomicDepth < 0 ? 0 : maxAtomicDepth + 1;
  for (final s in graph.states) {
    if (s.kind == WorkflowStateKind.finalState) {
      depths[s.id] = terminalDepth;
    }
  }
  return depths;
}

/// Returns `true` when [edge] targets an atomic node at the same or earlier
/// topological depth (cross-branch or rework jump rather than downward flow).
bool isBackwardWorkflowEdge(
  WorkflowRuntimeGraphEdgeView edge,
  Map<String, int> depths,
  Set<String> finalStateIds,
) {
  if (finalStateIds.contains(edge.targetStateId)) {
    return false;
  }
  final sourceDepth = depths[edge.sourceStateId];
  final targetDepth = depths[edge.targetStateId];
  if (sourceDepth == null || targetDepth == null) {
    return false;
  }
  return targetDepth <= sourceDepth;
}

/// Computes pure top-to-bottom canvas coordinates for a runtime workflow graph,
/// applying deterministic top-down barycenter ordering to minimize edge
/// crossings and centering sibling branches horizontally within each row.
Map<String, ({double x, double y})> verticalAutoLayoutOffsets(
  WorkflowRuntimeGraphSnapshotView graph, {
  double nodeWidth = 220,
  double horizontalGap = 24,
  double verticalGap = 56,
  double nodeHeight = 76,
  double paddingX = 24,
  double paddingY = 24,
}) {
  if (graph.states.isEmpty) {
    return const {};
  }
  final depths = computeVerticalWorkflowDepths(graph);
  final declarationIndex = <String, int>{
    for (var i = 0; i < graph.states.length; i += 1) graph.states[i].id: i,
  };
  final layers = <int, List<String>>{};
  for (final state in graph.states) {
    final depth = depths[state.id] ?? 0;
    layers.putIfAbsent(depth, () => <String>[]).add(state.id);
  }
  final sortedLayers = layers.keys.toList()..sort();

  // Build incoming predecessor map from strictly earlier layers for crossing
  // minimization.
  final earlierParents = <String, List<String>>{};
  for (final edge in graph.edges) {
    final srcDepth = depths[edge.sourceStateId];
    final dstDepth = depths[edge.targetStateId];
    if (srcDepth != null && dstDepth != null && srcDepth < dstDepth) {
      earlierParents
          .putIfAbsent(edge.targetStateId, () => <String>[])
          .add(edge.sourceStateId);
    }
  }

  final finalIds = {
    for (final state in graph.states)
      if (state.kind == WorkflowStateKind.finalState) state.id,
  };
  final normalizedColumn = <String, double>{};
  for (final depth in sortedLayers) {
    final ids = layers[depth]!;
    if (ids.length > 1 && depth > sortedLayers.first) {
      final scores = <String, double>{};
      for (final id in ids) {
        final parents = earlierParents[id];
        if (parents != null && parents.isNotEmpty) {
          var sum = 0.0;
          var count = 0;
          for (final parent in parents) {
            final col = normalizedColumn[parent];
            if (col != null) {
              sum += col;
              count += 1;
            }
          }
          if (count > 0) {
            scores[id] = sum / count;
          }
        }
      }
      ids.sort((a, b) {
        // Keep primary completion terminals ahead of secondary abort/stop
        // terminals so abort routes consistently occupy the rightmost rail.
        final abortA = isWorkflowAbortFinalState(a, finalIds);
        final abortB = isWorkflowAbortFinalState(b, finalIds);
        if (abortA != abortB) {
          return abortA ? 1 : -1;
        }
        final scoreA = scores[a];
        final scoreB = scores[b];
        if (scoreA != null && scoreB != null) {
          final diff = (scoreA - scoreB).abs();
          if (diff > 1e-6) {
            return scoreA.compareTo(scoreB);
          }
        }
        return (declarationIndex[a] ?? 0).compareTo(declarationIndex[b] ?? 0);
      });
    }
    for (var col = 0; col < ids.length; col += 1) {
      normalizedColumn[ids[col]] = (col + 0.5) / ids.length;
    }
  }

  var maxColumns = 1;
  for (final ids in layers.values) {
    if (ids.length > maxColumns) maxColumns = ids.length;
  }
  final totalWidth =
      maxColumns * nodeWidth + math.max(0, maxColumns - 1) * horizontalGap;

  final positions = <String, ({double x, double y})>{};
  for (final depth in sortedLayers) {
    final ids = layers[depth]!;
    final rowWidth =
        ids.length * nodeWidth + math.max(0, ids.length - 1) * horizontalGap;
    final startX = paddingX + (totalWidth - rowWidth) / 2;
    final y = paddingY + depth * (nodeHeight + verticalGap);
    for (var col = 0; col < ids.length; col += 1) {
      positions[ids[col]] = (
        x: startX + col * (nodeWidth + horizontalGap),
        y: y,
      );
    }
  }
  return positions;
}

/// Resolves port bindings and routing channels for every edge in [graph] based
/// on the computed [offsets].
Map<String, WorkflowEdgeRoute> resolveWorkflowEdgeRoutes(
  WorkflowRuntimeGraphSnapshotView graph,
  Map<String, ({double x, double y})> offsets, {
  double nodeWidth = 220,
  double nodeHeight = 76,
}) {
  if (graph.edges.isEmpty || offsets.isEmpty) {
    return const {};
  }
  final depths = computeVerticalWorkflowDepths(graph);
  final finalIds = {
    for (final state in graph.states)
      if (state.kind == WorkflowStateKind.finalState) state.id,
  };
  final edgePairs = <(String, String)>{
    for (final edge in graph.edges) (edge.sourceStateId, edge.targetStateId),
  };

  var minX = double.infinity;
  var maxX = double.negativeInfinity;
  for (final point in offsets.values) {
    if (point.x < minX) minX = point.x;
    if (point.x + nodeWidth > maxX) maxX = point.x + nodeWidth;
  }
  final graphCenterX = (minX + maxX) / 2;

  bool hasLeftSibling(String stateId) {
    final pos = offsets[stateId];
    if (pos == null) return false;
    for (final entry in offsets.entries) {
      if (entry.key == stateId) continue;
      if ((entry.value.y - pos.y).abs() < 1.0 && entry.value.x < pos.x - 1.0) {
        return true;
      }
    }
    return false;
  }

  bool hasRightSibling(String stateId) {
    final pos = offsets[stateId];
    if (pos == null) return false;
    for (final entry in offsets.entries) {
      if (entry.key == stateId) continue;
      if ((entry.value.y - pos.y).abs() < 1.0 && entry.value.x > pos.x + 1.0) {
        return true;
      }
    }
    return false;
  }

  final routes = <String, WorkflowEdgeRoute>{};
  for (final edge in graph.edges) {
    final srcPos = offsets[edge.sourceStateId];
    final dstPos = offsets[edge.targetStateId];
    if (srcPos == null || dstPos == null) continue;

    final targetsFinal = finalIds.contains(edge.targetStateId);
    final abortTarget = isWorkflowAbortFinalState(edge.targetStateId, finalIds);
    final srcCenterX = srcPos.x + nodeWidth / 2;
    final dstCenterX = dstPos.x + nodeWidth / 2;
    final srcLeftExposed = !hasLeftSibling(edge.sourceStateId);
    final srcRightExposed = !hasRightSibling(edge.sourceStateId);
    final dstLeftExposed = !hasLeftSibling(edge.targetStateId);
    final dstRightExposed = !hasRightSibling(edge.targetStateId);

    if (edge.sourceStateId == edge.targetStateId) {
      routes[edge.id] = WorkflowEdgeRoute(
        kind: WorkflowEdgeRouteKind.backward,
        sourcePortId: 'right',
        targetPortId: 'right',
        sourceSide: WorkflowEdgePortSide.right,
        targetSide: WorkflowEdgePortSide.right,
        targetsFinal: targetsFinal,
        isAbortTarget: abortTarget,
      );
      continue;
    }

    final sameRow = (srcPos.y - dstPos.y).abs() < 1.0;
    if (sameRow) {
      final bidirectional = edgePairs.contains((
        edge.targetStateId,
        edge.sourceStateId,
      ));
      if (dstPos.x > srcPos.x) {
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.sameRow,
          sourcePortId: bidirectional ? 'right_upper' : 'right',
          targetPortId: bidirectional ? 'left_upper' : 'left',
          sourceSide: WorkflowEdgePortSide.right,
          targetSide: WorkflowEdgePortSide.left,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      } else {
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.backward,
          sourcePortId: bidirectional ? 'left_lower' : 'left',
          targetPortId: bidirectional ? 'right_lower' : 'right',
          sourceSide: WorkflowEdgePortSide.left,
          targetSide: WorkflowEdgePortSide.right,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      }
      continue;
    }

    final srcDepth = depths[edge.sourceStateId] ?? 0;
    final dstDepth = depths[edge.targetStateId] ?? 0;
    final backward = isBackwardWorkflowEdge(edge, depths, finalIds);
    if (backward) {
      final differentColumn = (srcCenterX - dstCenterX).abs() > 1.0;
      if (srcDepth == dstDepth + 1 && differentColumn) {
        // Adjacent-layer cross-column rollback flows cleanly through the open
        // horizontal corridor between rows without crossing sibling cards.
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.backward,
          sourcePortId: 'top',
          targetPortId: 'bottom',
          sourceSide: WorkflowEdgePortSide.top,
          targetSide: WorkflowEdgePortSide.bottom,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      } else if (srcLeftExposed &&
          dstLeftExposed &&
          srcCenterX <= graphCenterX + 1.0 &&
          dstCenterX <= graphCenterX + 1.0) {
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.backward,
          sourcePortId: 'left',
          targetPortId: 'left',
          sourceSide: WorkflowEdgePortSide.left,
          targetSide: WorkflowEdgePortSide.left,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      } else if (srcRightExposed && dstRightExposed) {
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.backward,
          sourcePortId: 'right',
          targetPortId: 'right',
          sourceSide: WorkflowEdgePortSide.right,
          targetSide: WorkflowEdgePortSide.right,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      } else if (srcLeftExposed && dstLeftExposed) {
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.backward,
          sourcePortId: 'left',
          targetPortId: 'left',
          sourceSide: WorkflowEdgePortSide.left,
          targetSide: WorkflowEdgePortSide.left,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      } else {
        routes[edge.id] = WorkflowEdgeRoute(
          kind: WorkflowEdgeRouteKind.backward,
          sourcePortId: 'top',
          targetPortId: 'bottom',
          sourceSide: WorkflowEdgePortSide.top,
          targetSide: WorkflowEdgePortSide.bottom,
          targetsFinal: targetsFinal,
          isAbortTarget: abortTarget,
        );
      }
      continue;
    }

    final skipsLayers = dstDepth - srcDepth > 1;
    if (skipsLayers) {
      final obstructed = _hasIntermediateObstruction(
        graph: graph,
        offsets: offsets,
        depths: depths,
        sourceStateId: edge.sourceStateId,
        targetStateId: edge.targetStateId,
        sourceDepth: srcDepth,
        targetDepth: dstDepth,
        nodeWidth: nodeWidth,
        nodeHeight: nodeHeight,
      );
      if (obstructed) {
        if (!abortTarget &&
            srcLeftExposed &&
            dstLeftExposed &&
            srcCenterX <= graphCenterX + 1.0 &&
            dstCenterX <= graphCenterX + 1.0) {
          routes[edge.id] = WorkflowEdgeRoute(
            kind: WorkflowEdgeRouteKind.skipLayer,
            sourcePortId: 'left',
            targetPortId: 'left',
            sourceSide: WorkflowEdgePortSide.left,
            targetSide: WorkflowEdgePortSide.left,
            targetsFinal: targetsFinal,
            isAbortTarget: abortTarget,
          );
          continue;
        }
        if (srcRightExposed && dstRightExposed) {
          routes[edge.id] = WorkflowEdgeRoute(
            kind: WorkflowEdgeRouteKind.skipLayer,
            sourcePortId: 'right',
            targetPortId: 'right',
            sourceSide: WorkflowEdgePortSide.right,
            targetSide: WorkflowEdgePortSide.right,
            targetsFinal: targetsFinal,
            isAbortTarget: abortTarget,
          );
          continue;
        }
      }
    }

    routes[edge.id] = WorkflowEdgeRoute(
      kind: WorkflowEdgeRouteKind.forward,
      sourcePortId: 'bottom',
      targetPortId: 'top',
      sourceSide: WorkflowEdgePortSide.bottom,
      targetSide: WorkflowEdgePortSide.top,
      targetsFinal: targetsFinal,
      isAbortTarget: abortTarget,
    );
  }
  return routes;
}

bool _hasIntermediateObstruction({
  required WorkflowRuntimeGraphSnapshotView graph,
  required Map<String, ({double x, double y})> offsets,
  required Map<String, int> depths,
  required String sourceStateId,
  required String targetStateId,
  required int sourceDepth,
  required int targetDepth,
  required double nodeWidth,
  required double nodeHeight,
}) {
  final src = offsets[sourceStateId]!;
  final dst = offsets[targetStateId]!;
  final srcCenterX = src.x + nodeWidth / 2;
  final srcBottomY = src.y + nodeHeight;
  final dstCenterX = dst.x + nodeWidth / 2;
  final dstTopY = dst.y;
  final dy = dstTopY - srcBottomY;
  if (dy <= 1.0) return false;

  const horizontalMargin = 14.0;
  for (final state in graph.states) {
    final d = depths[state.id];
    if (d == null || d <= sourceDepth || d >= targetDepth) continue;
    final mid = offsets[state.id];
    if (mid == null) continue;
    final midCenterY = mid.y + nodeHeight / 2;
    final t = ((midCenterY - srcBottomY) / dy).clamp(0.0, 1.0);
    final lineX = srcCenterX + (dstCenterX - srcCenterX) * t;
    if (lineX >= mid.x - horizontalMargin &&
        lineX <= mid.x + nodeWidth + horizontalMargin) {
      return true;
    }
  }
  return false;
}

/// Analyzes the runtime workflow state against [graph] to derive visited
/// states, traversed edges, and categorized candidate next routes/nodes.
WorkflowRuntimePathAnalysis analyzeWorkflowRuntimePath(
  WorkflowRuntimeGraphSnapshotView graph,
  WorkflowRunView? run, {
  Map<String, WorkflowEdgeRoute>? routes,
}) {
  final currentId = run?.currentStateId;
  final isTerminal = run?.terminal ?? false;
  final visitedStateIds = <String>{
    for (final id in run?.visitedStateIds ?? const <String>[])
      if (id != currentId) id,
  };

  final chain = <String>[...?run?.visitedStateIds];
  if (currentId != null &&
      currentId.isNotEmpty &&
      (chain.isEmpty || chain.last != currentId)) {
    chain.add(currentId);
  }

  final edgeByPair = <(String, String), String>{
    for (final edge in graph.edges)
      (edge.sourceStateId, edge.targetStateId): edge.id,
  };
  final traversedEdgeIds = <String>{};
  for (var i = 0; i + 1 < chain.length; i += 1) {
    final edgeId = edgeByPair[(chain[i], chain[i + 1])];
    if (edgeId != null) {
      traversedEdgeIds.add(edgeId);
    }
  }

  final nextEdgeKinds = <String, WorkflowNextRouteKind>{};
  final nextStateKinds = <String, WorkflowNextRouteKind>{};

  if (currentId != null && currentId.isNotEmpty && !isTerminal) {
    final depths = computeVerticalWorkflowDepths(graph);
    final finalIds = {
      for (final state in graph.states)
        if (state.kind == WorkflowStateKind.finalState) state.id,
    };
    final outgoing = [
      for (final edge in graph.edges)
        if (edge.sourceStateId == currentId) edge,
    ];
    final hasNonAbortExit = outgoing.any(
      (edge) => !isWorkflowAbortFinalState(edge.targetStateId, finalIds),
    );
    for (final edge in outgoing) {
      final route = routes?[edge.id];
      final isBackward = route != null
          ? route.kind == WorkflowEdgeRouteKind.backward
          : isBackwardWorkflowEdge(edge, depths, finalIds);
      final isAbort =
          hasNonAbortExit &&
          isWorkflowAbortFinalState(edge.targetStateId, finalIds);
      final kind = isAbort
          ? WorkflowNextRouteKind.abort
          : isBackward
          ? WorkflowNextRouteKind.rework
          : WorkflowNextRouteKind.forward;
      nextEdgeKinds[edge.id] = kind;
      final existing = nextStateKinds[edge.targetStateId];
      if (existing == null || kind.index < existing.index) {
        nextStateKinds[edge.targetStateId] = kind;
      }
    }
  }

  return WorkflowRuntimePathAnalysis(
    currentStateId: currentId,
    visitedStateIds: visitedStateIds,
    traversedEdgeIds: traversedEdgeIds,
    nextEdgeKinds: nextEdgeKinds,
    nextStateKinds: nextStateKinds,
    isTerminal: isTerminal,
  );
}
