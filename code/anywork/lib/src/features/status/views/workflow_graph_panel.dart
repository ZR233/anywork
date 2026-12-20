import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';
import 'package:vyuh_node_flow/vyuh_node_flow.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../status_bar_item.dart';
import 'workflow_graph_widgets.dart';

/// Clickable status bar pill displaying the active workflow mode/state and
/// toggling the vertical workflow graph side panel.
class WorkflowStatusPill extends StatelessWidget {
  const WorkflowStatusPill({
    required this.stateTitle,
    required this.modeName,
    this.deleted = false,
    this.terminal = false,
    this.expanded = false,
    this.onTap,
    super.key,
  });

  final String stateTitle;
  final String modeName;
  final bool deleted;
  final bool terminal;
  final bool expanded;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final tooltip =
        '$modeName · $stateTitle${deleted ? ' · ${context.l10n.modeDeletedUsingSnapshot}' : ''}';
    return StatusBarButton(
      key: const ValueKey('workflow-status-pill'),
      icon: terminal ? Icons.check_circle_outline : Icons.account_tree_outlined,
      label: stateTitle,
      tooltip: tooltip,
      selected: expanded,
      onPressed: onTap,
    );
  }
}

/// Right-side panel rendering the active runtime workflow graph vertically with
/// live traversed-path highlights, animated next-route previews, and click-to-
/// inspect stage/transition details.
class WorkflowGraphPanel extends StatefulWidget {
  const WorkflowGraphPanel({
    this.graph,
    this.run,
    this.loading = false,
    this.error,
    this.onRetry,
    this.initialSelectedStateId,
    this.initialShowAllEdges = false,
    super.key,
  });

  final WorkflowRuntimeGraphSnapshotView? graph;
  final WorkflowRunView? run;
  final bool loading;
  final Object? error;
  final VoidCallback? onRetry;
  final String? initialSelectedStateId;
  final bool initialShowAllEdges;

  @override
  State<WorkflowGraphPanel> createState() => _WorkflowGraphPanelState();
}

class _WorkflowGraphPanelState extends State<WorkflowGraphPanel>
    with SingleTickerProviderStateMixin {
  static const double _nodeWidth = 176;
  static const double _nodeHeight = 64;
  static const double _horizontalGap = 44;
  static const double _verticalGap = 56;
  static const double _paddingX = 36;
  static const double _paddingY = 24;

  static final ConnectionEffect _forwardNextEffect = FlowingDashEffect(
    speed: 1,
    dashLength: 10,
    gapLength: 5,
  );
  static final ConnectionEffect _reworkNextEffect = FlowingDashEffect(
    speed: 1,
    dashLength: 6,
    gapLength: 6,
  );

  late final NodeFlowController<
    WorkflowRuntimeNodeData,
    WorkflowRuntimeEdgeData
  >
  _controller;
  late final AnimationController _pulseController;
  late final Animation<double> _pulseAnimation;

  bool _initialFitPending = true;
  bool _hasSyncedOnce = false;
  bool _animationsEnabled = true;
  bool _showAllEdges = false;
  bool _hasHiddenBackgroundEdges = false;
  String? _selectedStateId;
  String? _selectedEdgeId;
  String? _hoveredStateId;
  Map<String, WorkflowEdgeRoute> _routes = const {};
  WorkflowRuntimePathAnalysis? _analysis;
  Color? _lastPrimaryColor;
  Color? _lastActiveColor;

  @override
  void initState() {
    super.initState();
    _selectedStateId = widget.initialSelectedStateId;
    _showAllEdges = widget.initialShowAllEdges;
    _controller =
        NodeFlowController<WorkflowRuntimeNodeData, WorkflowRuntimeEdgeData>(
          config: NodeFlowConfig(
            minZoom: 0.35,
            maxZoom: 1.8,
            showAttribution: false,
          ),
        );
    _pulseController = AnimationController(
      vsync: this,
      duration: const Duration(milliseconds: 1600),
      value: 0.5,
    );
    _pulseAnimation = CurvedAnimation(
      parent: _pulseController,
      curve: Curves.easeInOut,
    );
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final animationsEnabled = !MediaQuery.disableAnimationsOf(context);
    final primaryColor = context.colors.primary;
    final activeColor = context.statusColors.activeIndicator;
    final needsSync =
        !_hasSyncedOnce ||
        _animationsEnabled != animationsEnabled ||
        _lastPrimaryColor != primaryColor ||
        _lastActiveColor != activeColor;
    _animationsEnabled = animationsEnabled;
    _lastPrimaryColor = primaryColor;
    _lastActiveColor = activeColor;
    if (needsSync) {
      _hasSyncedOnce = true;
      _syncGraph(refit: _initialFitPending);
    } else {
      _syncPulseAnimation();
    }
  }

  @override
  void didUpdateWidget(covariant WorkflowGraphPanel oldWidget) {
    super.didUpdateWidget(oldWidget);
    final modeChanged = oldWidget.graph?.modeId != widget.graph?.modeId;
    final runIdentityChanged = oldWidget.run?.runId != widget.run?.runId;
    final graphChanged = oldWidget.graph != widget.graph;
    final runChanged = oldWidget.run != widget.run;
    if (modeChanged || runIdentityChanged) {
      _selectedStateId = widget.initialSelectedStateId;
      _selectedEdgeId = null;
      _hoveredStateId = null;
    }
    if (graphChanged || runChanged) {
      _syncGraph(refit: modeChanged || runIdentityChanged);
    }
  }

  @override
  void dispose() {
    _pulseController.dispose();
    _controller.dispose();
    super.dispose();
  }

  void _syncPulseAnimation() {
    final hasActivePulse =
        _animationsEnabled &&
        widget.graph != null &&
        widget.run != null &&
        !widget.run!.terminal &&
        (_analysis?.currentStateId != null ||
            (_analysis?.nextStateKinds.isNotEmpty ?? false));
    if (hasActivePulse) {
      if (!_pulseController.isAnimating) {
        _pulseController.repeat(reverse: true);
      }
    } else {
      if (_pulseController.isAnimating) {
        _pulseController.stop();
      }
      if (_pulseController.value != 0.5) {
        _pulseController.value = 0.5;
      }
    }
  }

  void _syncGraph({bool refit = false}) {
    final graph = widget.graph;
    final run = widget.run;
    if (graph == null || graph.states.isEmpty) {
      _routes = const {};
      _analysis = null;
      _hasHiddenBackgroundEdges = false;
      _controller.loadGraph(
        const NodeGraph<WorkflowRuntimeNodeData, WorkflowRuntimeEdgeData>(),
      );
      _syncPulseAnimation();
      return;
    }

    final colors = context.colors;
    final status = context.statusColors;

    final offsets = verticalAutoLayoutOffsets(
      graph,
      nodeWidth: _nodeWidth,
      nodeHeight: _nodeHeight,
      horizontalGap: _horizontalGap,
      verticalGap: _verticalGap,
      paddingX: _paddingX,
      paddingY: _paddingY,
    );
    final routes = resolveWorkflowEdgeRoutes(
      graph,
      offsets,
      nodeWidth: _nodeWidth,
      nodeHeight: _nodeHeight,
    );
    final analysis = analyzeWorkflowRuntimePath(graph, run, routes: routes);
    _routes = routes;
    _analysis = analysis;

    final stateMap = <String, WorkflowRuntimeGraphStateView>{
      for (final s in graph.states) s.id: s,
    };
    final finalIds = {
      for (final s in graph.states)
        if (s.kind == WorkflowStateKind.finalState) s.id,
    };

    if (_selectedStateId != null && !stateMap.containsKey(_selectedStateId)) {
      _selectedStateId = null;
    }
    if (_selectedEdgeId != null &&
        !graph.edges.any((e) => e.id == _selectedEdgeId)) {
      _selectedEdgeId = null;
    }
    if (_hoveredStateId != null && !stateMap.containsKey(_hoveredStateId)) {
      _hoveredStateId = null;
    }

    final focusStateId = _hoveredStateId ?? _selectedStateId;
    final focusConnectedStates = <String>{};
    if (focusStateId != null) {
      focusConnectedStates.add(focusStateId);
      for (final edge in graph.edges) {
        if (edge.sourceStateId == focusStateId) {
          focusConnectedStates.add(edge.targetStateId);
        } else if (edge.targetStateId == focusStateId) {
          focusConnectedStates.add(edge.sourceStateId);
        }
      }
    }

    // Collect only ports actually used by valid edges so unused ports are never
    // mounted on cards.
    final usedPortsByNode = <String, Set<String>>{};
    final validEdges = <WorkflowRuntimeGraphEdgeView>[];
    final seenEdgeIds = <String>{};
    for (final edge in graph.edges) {
      if (!stateMap.containsKey(edge.sourceStateId) ||
          !stateMap.containsKey(edge.targetStateId) ||
          !seenEdgeIds.add(edge.id)) {
        continue;
      }
      final route = routes[edge.id];
      if (route == null) continue;
      validEdges.add(edge);
      usedPortsByNode
          .putIfAbsent(edge.sourceStateId, () => <String>{})
          .add(route.sourcePortId);
      usedPortsByNode
          .putIfAbsent(edge.targetStateId, () => <String>{})
          .add(route.targetPortId);
    }

    // Map next candidate states to their guard text from currentStateId for tooltips.
    final nextGuardByTarget = <String, String>{};
    if (analysis.currentStateId != null && !analysis.isTerminal) {
      for (final edge in validEdges) {
        if (edge.sourceStateId == analysis.currentStateId &&
            edge.guard.trim().isNotEmpty) {
          nextGuardByTarget.putIfAbsent(
            edge.targetStateId,
            () => edge.guard.trim(),
          );
        }
      }
    }

    final forced = run?.lastTransitionForced ?? false;
    final nodes = <Node<WorkflowRuntimeNodeData>>[];
    for (final state in graph.states) {
      final point = offsets[state.id] ?? (x: _paddingX, y: _paddingY);
      final isCurrent = analysis.currentStateId == state.id;
      final isVisited = analysis.visitedStateIds.contains(state.id);
      final nextKind = analysis.nextStateKinds[state.id];
      final isAbortFinal = isWorkflowAbortFinalState(state.id, finalIds);
      final isDimmed =
          focusStateId != null &&
          !focusConnectedStates.contains(state.id) &&
          !isCurrent;
      final usedPorts = usedPortsByNode[state.id] ?? const <String>{};

      nodes.add(
        Node<WorkflowRuntimeNodeData>(
          id: state.id,
          type: 'runtime-workflow-stage',
          position: Offset(point.x, point.y),
          size: const Size(_nodeWidth, _nodeHeight),
          locked: true,
          data: WorkflowRuntimeNodeData(
            state: state,
            isCurrent: isCurrent,
            isVisited: isVisited,
            isForcedCurrent: isCurrent && forced,
            isTerminalRun: analysis.isTerminal,
            isAbortFinal: isAbortFinal,
            nextKind: nextKind,
            isSelected: _selectedStateId == state.id,
            isHovered: _hoveredStateId == state.id,
            isDimmed: isDimmed,
            nextGuardHint: nextGuardByTarget[state.id],
          ),
          ports: [for (final portId in usedPorts) _buildPort(portId)],
        ),
      );
    }

    // Build and Z-order connections so active next routes & traversed paths
    // always render crisply above background edges.
    var hiddenCount = 0;
    final layeredConnections =
        <({int layer, Connection<WorkflowRuntimeEdgeData> conn})>[];

    for (final edge in validEdges) {
      final route = routes[edge.id]!;
      final nextKind = analysis.nextEdgeKinds[edge.id];
      final isTraversed = analysis.traversedEdgeIds.contains(edge.id);
      final isSelected = _selectedEdgeId == edge.id;
      final isConnectedToFocus =
          focusStateId != null &&
          (edge.sourceStateId == focusStateId ||
              edge.targetStateId == focusStateId);
      final isFocused = isSelected || isConnectedToFocus;

      final isBackgroundNoise =
          nextKind == null &&
          !isTraversed &&
          !isFocused &&
          (route.isAbortTarget || route.kind == WorkflowEdgeRouteKind.backward);

      if (isBackgroundNoise) {
        hiddenCount += 1;
      }
      final visible = _showAllEdges || !isBackgroundNoise;

      final Color edgeColor;
      final double strokeWidth;
      final ConnectionEndPoint endPoint;
      final ConnectionEffect? effect;
      final int zLayer;

      if (isSelected) {
        edgeColor = _edgeSemanticColor(
          route: route,
          nextKind: nextKind,
          isTraversed: isTraversed,
          colors: colors,
          status: status,
          fallback: status.activeIndicator,
        );
        strokeWidth = 2.8;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(9, 9),
          color: edgeColor,
        );
        effect = _animationsEnabled && nextKind != null
            ? (nextKind == WorkflowNextRouteKind.forward
                  ? _forwardNextEffect
                  : _reworkNextEffect)
            : null;
        zLayer = 50;
      } else if (nextKind == WorkflowNextRouteKind.forward) {
        edgeColor = status.activeIndicator;
        strokeWidth = 2.7;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(9.5, 9.5),
          color: edgeColor,
        );
        effect = _animationsEnabled ? _forwardNextEffect : null;
        zLayer = 40;
      } else if (nextKind == WorkflowNextRouteKind.rework) {
        edgeColor = status.warning;
        strokeWidth = 2.3;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(8.5, 8.5),
          color: edgeColor,
        );
        effect = _animationsEnabled ? _reworkNextEffect : null;
        zLayer = 35;
      } else if (nextKind == WorkflowNextRouteKind.abort) {
        edgeColor = colors.error.withValues(alpha: isFocused ? 0.85 : 0.42);
        strokeWidth = isFocused ? 2.0 : 1.35;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(7, 7),
          color: edgeColor,
        );
        effect = _animationsEnabled && isFocused ? _reworkNextEffect : null;
        zLayer = 30;
      } else if (isTraversed) {
        edgeColor = status.success;
        strokeWidth = 2.2;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(8, 8),
          color: edgeColor,
        );
        effect = null;
        zLayer = 25;
      } else if (isFocused) {
        edgeColor = route.isAbortTarget
            ? colors.error.withValues(alpha: 0.65)
            : route.kind == WorkflowEdgeRouteKind.backward
            ? status.warning.withValues(alpha: 0.78)
            : colors.outline.withValues(alpha: 0.88);
        strokeWidth = 1.8;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(7, 7),
          color: edgeColor,
        );
        effect = null;
        zLayer = 20;
      } else if (isBackgroundNoise) {
        edgeColor = route.isAbortTarget
            ? colors.error.withValues(alpha: 0.22)
            : status.warning.withValues(alpha: 0.26);
        strokeWidth = 1.05;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(5.5, 5.5),
          color: edgeColor,
        );
        effect = null;
        zLayer = 5;
      } else {
        final dimmed = focusStateId != null;
        edgeColor = colors.outline.withValues(alpha: dimmed ? 0.18 : 0.42);
        strokeWidth = 1.3;
        endPoint = ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(6.5, 6.5),
          color: colors.outline.withValues(alpha: dimmed ? 0.20 : 0.48),
        );
        effect = null;
        zLayer = 10;
      }

      final usesBezier =
          route.kind == WorkflowEdgeRouteKind.forward ||
          (route.sourceSide == WorkflowEdgePortSide.top &&
              route.targetSide == WorkflowEdgePortSide.bottom);
      final style = usesBezier
          ? ConnectionStyles.bezier
          : ConnectionStyles.smoothstep;

      final showLabel = isSelected && edge.guard.trim().isNotEmpty;

      layeredConnections.add((
        layer: zLayer,
        conn: Connection<WorkflowRuntimeEdgeData>(
          id: edge.id,
          sourceNodeId: edge.sourceStateId,
          sourcePortId: route.sourcePortId,
          targetNodeId: edge.targetStateId,
          targetPortId: route.targetPortId,
          visible: visible,
          locked: true,
          color: edgeColor,
          selectedColor: edgeColor,
          strokeWidth: strokeWidth,
          selectedStrokeWidth: strokeWidth + 0.5,
          style: style,
          startPoint: ConnectionEndPoint.none,
          endPoint: endPoint,
          animationEffect: effect,
          label: showLabel
              ? ConnectionLabel.center(
                  id: 'label:${edge.id}',
                  text: _compactGuardLabel(edge.guard),
                )
              : null,
          data: WorkflowRuntimeEdgeData(
            edge: edge,
            route: route,
            isTraversed: isTraversed,
            nextKind: nextKind,
            isFocused: isFocused,
          ),
        ),
      ));
    }

    layeredConnections.sort((a, b) => a.layer.compareTo(b.layer));
    _hasHiddenBackgroundEdges = hiddenCount > 0;

    final preserveViewport = !refit && !_initialFitPending;
    final previousViewport = _controller.viewport;

    _controller.loadGraph(
      NodeGraph<WorkflowRuntimeNodeData, WorkflowRuntimeEdgeData>(
        nodes: nodes,
        connections: [for (final item in layeredConnections) item.conn],
        viewport: preserveViewport ? previousViewport : const GraphViewport(),
      ),
    );
    _syncPulseAnimation();

    if (refit || _initialFitPending) {
      _initialFitPending = false;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted && _controller.nodeCount > 0) {
          _controller.fitToView();
        }
      });
    }
  }

  Color _edgeSemanticColor({
    required WorkflowEdgeRoute route,
    required WorkflowNextRouteKind? nextKind,
    required bool isTraversed,
    required ColorScheme colors,
    required StudioSemanticColors status,
    required Color fallback,
  }) {
    if (nextKind == WorkflowNextRouteKind.forward) {
      return status.activeIndicator;
    }
    if (nextKind == WorkflowNextRouteKind.rework ||
        route.kind == WorkflowEdgeRouteKind.backward) {
      return status.warning;
    }
    if (nextKind == WorkflowNextRouteKind.abort || route.isAbortTarget) {
      return colors.error;
    }
    if (isTraversed) {
      return status.success;
    }
    return fallback;
  }

  String _compactGuardLabel(String guard) {
    final trimmed = guard.trim();
    if (trimmed.characters.length <= 12) return trimmed;
    return '${trimmed.characters.take(12)}…';
  }

  Port _buildPort(String portId) {
    return switch (portId) {
      'top' => Port(
        id: 'top',
        name: 'top',
        position: PortPosition.top,
        offset: const Offset(_nodeWidth / 2, 0),
        type: PortType.both,
        multiConnections: true,
      ),
      'bottom' => Port(
        id: 'bottom',
        name: 'bottom',
        position: PortPosition.bottom,
        offset: const Offset(_nodeWidth / 2, 0),
        type: PortType.both,
        multiConnections: true,
      ),
      'left_upper' => Port(
        id: 'left_upper',
        name: 'left_upper',
        position: PortPosition.left,
        offset: const Offset(0, _nodeHeight * 0.34),
        type: PortType.both,
        multiConnections: true,
      ),
      'left_lower' => Port(
        id: 'left_lower',
        name: 'left_lower',
        position: PortPosition.left,
        offset: const Offset(0, _nodeHeight * 0.68),
        type: PortType.both,
        multiConnections: true,
      ),
      'right_upper' => Port(
        id: 'right_upper',
        name: 'right_upper',
        position: PortPosition.right,
        offset: const Offset(0, _nodeHeight * 0.34),
        type: PortType.both,
        multiConnections: true,
      ),
      'right_lower' => Port(
        id: 'right_lower',
        name: 'right_lower',
        position: PortPosition.right,
        offset: const Offset(0, _nodeHeight * 0.68),
        type: PortType.both,
        multiConnections: true,
      ),
      'left' => Port(
        id: 'left',
        name: 'left',
        position: PortPosition.left,
        offset: const Offset(0, _nodeHeight / 2),
        type: PortType.both,
        multiConnections: true,
      ),
      _ => Port(
        id: 'right',
        name: 'right',
        position: PortPosition.right,
        offset: const Offset(0, _nodeHeight / 2),
        type: PortType.both,
        multiConnections: true,
      ),
    };
  }

  NodeFlowTheme _theme(BuildContext context) {
    final base = NodeFlowTheme.light;
    final colors = context.colors;
    final status = context.statusColors;
    return base.copyWith(
      backgroundColor: Colors.transparent,
      connectionAnimationDuration: const Duration(milliseconds: 1400),
      nodeTheme: base.nodeTheme.copyWith(
        backgroundColor: Colors.transparent,
        selectedBackgroundColor: Colors.transparent,
        highlightBackgroundColor: Colors.transparent,
        borderColor: Colors.transparent,
        selectedBorderColor: Colors.transparent,
        highlightBorderColor: Colors.transparent,
        borderWidth: 0,
        selectedBorderWidth: 0,
      ),
      connectionTheme: base.connectionTheme.copyWith(
        style: ConnectionStyles.bezier,
        color: colors.outline.withValues(alpha: 0.42),
        selectedColor: status.activeIndicator,
        highlightColor: status.activeIndicator,
        highlightBorderColor: status.activeIndicator,
        strokeWidth: 1.4,
        selectedStrokeWidth: 2.6,
        startPoint: ConnectionEndPoint.none,
        endPoint: ConnectionEndPoint(
          shape: MarkerShapes.triangle,
          size: const Size(7, 7),
          color: colors.outline.withValues(alpha: 0.55),
        ),
        endpointColor: colors.outline.withValues(alpha: 0.55),
        endpointBorderColor: Colors.transparent,
        endpointBorderWidth: 0,
        bezierCurvature: 0.42,
        cornerRadius: 12,
        portExtension: 14,
        backEdgeGap: 26,
        endGap: 2.0,
      ),
      portTheme: base.portTheme.copyWith(
        size: Size.zero,
        color: Colors.transparent,
        connectedColor: Colors.transparent,
        borderColor: Colors.transparent,
        borderWidth: 0,
      ),
      gridTheme: base.gridTheme.copyWith(
        color: colors.outlineVariant.withValues(alpha: 0.36),
        size: 24,
        thickness: 1,
        style: GridStyles.dots,
      ),
    );
  }

  void _handleNodeTap(Node<WorkflowRuntimeNodeData>? node) {
    final id = node?.id;
    setState(() {
      if (id == null || _selectedStateId == id) {
        _selectedStateId = null;
      } else {
        _selectedStateId = id;
        _selectedEdgeId = null;
      }
      _syncGraph();
    });
  }

  void _handleNodeHover(String? stateId) {
    if (_hoveredStateId == stateId) return;
    setState(() {
      _hoveredStateId = stateId;
      _syncGraph();
    });
  }

  void _handleConnectionTap(Connection<WorkflowRuntimeEdgeData>? connection) {
    final id = connection?.id;
    setState(() {
      if (id == null || _selectedEdgeId == id) {
        _selectedEdgeId = null;
      } else {
        _selectedEdgeId = id;
        _selectedStateId = null;
      }
      _syncGraph();
    });
  }

  void _clearSelection() {
    if (_selectedStateId == null && _selectedEdgeId == null) return;
    setState(() {
      _selectedStateId = null;
      _selectedEdgeId = null;
      _syncGraph();
    });
  }

  void _toggleShowAllEdges() {
    setState(() {
      _showAllEdges = !_showAllEdges;
      _syncGraph();
    });
  }

  void _focusCurrentStage() {
    final currentId = widget.run?.currentStateId;
    if (currentId == null || _controller.getNode(currentId) == null) {
      _controller.fitToView();
      return;
    }
    if (_controller.currentZoom < 0.85) {
      _controller.zoomTo(0.95);
    }
    _controller.centerOnNode(currentId);
  }

  Widget _buildNodeContent(
    BuildContext context,
    Node<WorkflowRuntimeNodeData> node,
  ) {
    return WorkflowGraphNodeCard(
      data: node.data,
      width: _nodeWidth,
      height: _nodeHeight,
      pulseAnimation: _pulseAnimation,
      animationsEnabled: _animationsEnabled,
    );
  }

  Widget _buildEdgeLabel(
    BuildContext context,
    Connection<WorkflowRuntimeEdgeData> connection,
    ConnectionLabel label,
    Rect _,
    VoidCallback? onTap,
  ) {
    final colors = context.colors;
    final status = context.statusColors;
    final edgeData = connection.data;
    final accent = edgeData == null
        ? status.activeIndicator
        : _edgeSemanticColor(
            route: edgeData.route,
            nextKind: edgeData.nextKind,
            isTraversed: edgeData.isTraversed,
            colors: colors,
            status: status,
            fallback: status.activeIndicator,
          );
    return Tooltip(
      message: edgeData?.edge.guard ?? label.text,
      child: MouseRegion(
        cursor: onTap != null ? SystemMouseCursors.click : MouseCursor.defer,
        child: GestureDetector(
          onTap: onTap,
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2.5),
            decoration: BoxDecoration(
              color: colors.surfaceContainerLowest.withValues(alpha: 0.96),
              borderRadius: BorderRadius.circular(StudioRadii.xs),
              border: Border.all(color: accent, width: 1.2),
              boxShadow: [
                BoxShadow(
                  color: colors.shadow.withValues(alpha: 0.08),
                  blurRadius: 6,
                  offset: const Offset(0, 2),
                ),
              ],
            ),
            child: Text(
              label.text,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.text.labelSmall?.copyWith(
                color: accent,
                fontSize: 10.5,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget? _buildDetailSheet(
    BuildContext context,
    WorkflowRuntimeGraphSnapshotView graph, {
    required double maxHeight,
  }) {
    final stateMap = <String, WorkflowRuntimeGraphStateView>{
      for (final s in graph.states) s.id: s,
    };
    String stateTitle(String id) {
      final state = stateMap[id];
      if (state == null || state.title.trim().isEmpty) {
        return context.workflowStateLabel(id);
      }
      return state.title;
    }

    WorkflowNextRouteKind classifyRoute(WorkflowRuntimeGraphEdgeView edge) {
      final route = _routes[edge.id];
      if (route != null) {
        if (route.isAbortTarget) return WorkflowNextRouteKind.abort;
        if (route.kind == WorkflowEdgeRouteKind.backward) {
          return WorkflowNextRouteKind.rework;
        }
      }
      return WorkflowNextRouteKind.forward;
    }

    if (_selectedStateId case final stateId?) {
      final state = stateMap[stateId];
      if (state == null) return null;
      final outgoing = [
        for (final edge in graph.edges)
          if (edge.sourceStateId == stateId &&
              stateMap.containsKey(edge.targetStateId))
            WorkflowDetailRouteItem(
              edge: edge,
              targetTitle: stateTitle(edge.targetStateId),
              kind: _analysis?.nextEdgeKinds[edge.id] ?? classifyRoute(edge),
              selected: _selectedEdgeId == edge.id,
            ),
      ]..sort((a, b) => a.kind.index.compareTo(b.kind.index));

      return WorkflowGraphDetailSheet.stage(
        state: state,
        title: stateTitle(stateId),
        routes: outgoing,
        maxHeight: maxHeight,
        onClose: _clearSelection,
        onSelectEdge: (edgeId) {
          setState(() {
            _selectedEdgeId = edgeId;
            _selectedStateId = null;
            _syncGraph();
          });
        },
      );
    }

    if (_selectedEdgeId case final edgeId?) {
      final edge = graph.edges.where((e) => e.id == edgeId).firstOrNull;
      if (edge == null) return null;
      return WorkflowGraphDetailSheet.edge(
        edge: edge,
        edgeSourceTitle: stateTitle(edge.sourceStateId),
        edgeTargetTitle: stateTitle(edge.targetStateId),
        edgeKind: _analysis?.nextEdgeKinds[edge.id] ?? classifyRoute(edge),
        maxHeight: maxHeight,
        onClose: _clearSelection,
      );
    }

    return null;
  }

  @override
  Widget build(BuildContext context) {
    return Material(
      key: const ValueKey('workflow-graph-panel'),
      color: context.colors.surfaceContainerLowest,
      child: _buildBody(context),
    );
  }

  Widget _buildBody(BuildContext context) {
    if (widget.loading && widget.graph == null) {
      return const Center(child: CircularProgressIndicator());
    }
    if (widget.error != null && widget.graph == null) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                context.l10n.workflowGraphPanelLoadFailed,
                textAlign: TextAlign.center,
              ),
              if (widget.onRetry != null) ...[
                const SizedBox(height: 12),
                OutlinedButton(
                  onPressed: widget.onRetry,
                  child: Text(context.l10n.workflowGraphPanelRetry),
                ),
              ],
            ],
          ),
        ),
      );
    }
    final graph = widget.graph;
    if (graph == null || graph.states.isEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(20),
          child: Text(
            context.l10n.workflowGraphPanelEmpty,
            textAlign: TextAlign.center,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
        ),
      );
    }

    final theme = _theme(context);
    final hasCurrentState =
        widget.run?.currentStateId != null &&
        _controller.getNode(widget.run!.currentStateId) != null;

    return LayoutBuilder(
      builder: (context, constraints) {
        final wideDetailRail = constraints.maxWidth >= 720;
        final detailSheet = _buildDetailSheet(
          context,
          graph,
          maxHeight: wideDetailRail
              ? (constraints.maxHeight - 80).clamp(220.0, 460.0)
              : 210,
        );
        return Stack(
          children: [
            Positioned.fill(
              child: ClipRect(
                // vyuh_node_flow still reads the SDK Material theme.
                // ignore: deprecated_member_use
                child: MaterialUiCompatibilityBridge(
                  child: RepaintBoundary(
                    child:
                        NodeFlowEditor<
                          WorkflowRuntimeNodeData,
                          WorkflowRuntimeEdgeData
                        >(
                          controller: _controller,
                          theme: theme,
                          behavior: NodeFlowBehavior.inspect,
                          nodeBuilder: _buildNodeContent,
                          labelBuilder: _buildEdgeLabel,
                          portBuilder: (_, _, _) => const SizedBox.shrink(),
                          events:
                              NodeFlowEvents<
                                WorkflowRuntimeNodeData,
                                WorkflowRuntimeEdgeData
                              >(
                                node: NodeEvents<WorkflowRuntimeNodeData>(
                                  onTap: _handleNodeTap,
                                  onMouseEnter: (node) =>
                                      _handleNodeHover(node.id),
                                  onMouseLeave: (node) {
                                    if (_hoveredStateId == node.id) {
                                      _handleNodeHover(null);
                                    }
                                  },
                                ),
                                connection:
                                    ConnectionEvents<
                                      WorkflowRuntimeNodeData,
                                      WorkflowRuntimeEdgeData
                                    >(onTap: _handleConnectionTap),
                                viewport: ViewportEvents(
                                  onCanvasTap: (_) => _clearSelection(),
                                ),
                              ),
                        ),
                  ),
                ),
              ),
            ),
            if (detailSheet != null)
              if (wideDetailRail)
                Positioned(top: 12, right: 12, width: 300, child: detailSheet)
              else
                Positioned(left: 12, right: 12, bottom: 52, child: detailSheet),
            Positioned(
              right: 12,
              bottom: 12,
              child: WorkflowGraphCanvasControls(
                hasCurrentState: hasCurrentState,
                showAllEdges: _showAllEdges,
                hasHiddenBackgroundEdges: _hasHiddenBackgroundEdges,
                onFocusCurrent: _focusCurrentStage,
                onZoomOut: () => _controller.zoomBy(-0.18),
                onZoomIn: () => _controller.zoomBy(0.18),
                onFitView: () => _controller.fitToView(),
                onToggleShowAllEdges: _toggleShowAllEdges,
              ),
            ),
          ],
        );
      },
    );
  }
}
