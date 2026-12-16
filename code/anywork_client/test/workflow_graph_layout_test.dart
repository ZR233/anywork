import 'package:anywork_client/models.dart';
import 'package:test/test.dart';

WorkflowRuntimeGraphSnapshotView _autoWorkflowGraph() {
  const states = [
    WorkflowRuntimeGraphStateView(
      id: 'triage',
      title: '任务分流',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'simple',
      title: '简洁处理',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'planning',
      title: '规划',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'editing_documents',
      title: '编辑文档',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'working',
      title: '实现',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'integrating',
      title: '集成',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'reviewing',
      title: '验收',
      kind: WorkflowStateKind.atomic,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'completed',
      title: '已完成',
      kind: WorkflowStateKind.finalState,
    ),
    WorkflowRuntimeGraphStateView(
      id: 'stopped',
      title: '已中止',
      kind: WorkflowStateKind.finalState,
    ),
  ];
  const edges = [
    WorkflowRuntimeGraphEdgeView(
      id: 'e1',
      sourceStateId: 'triage',
      targetStateId: 'simple',
      guard: '简单明确任务',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e2',
      sourceStateId: 'triage',
      targetStateId: 'planning',
      guard: '复杂工程任务',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e3',
      sourceStateId: 'simple',
      targetStateId: 'planning',
      guard: '复杂度超出预期，转入规划',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e4',
      sourceStateId: 'simple',
      targetStateId: 'completed',
      guard: '简单处理完成',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e5',
      sourceStateId: 'planning',
      targetStateId: 'editing_documents',
      guard: '需要修改设计文档',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e6',
      sourceStateId: 'planning',
      targetStateId: 'working',
      guard: '无需修改文档，直接施工',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e7',
      sourceStateId: 'editing_documents',
      targetStateId: 'working',
      guard: '文档更新完毕',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e8',
      sourceStateId: 'working',
      targetStateId: 'integrating',
      guard: '施工完成，进入集成',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e9',
      sourceStateId: 'integrating',
      targetStateId: 'reviewing',
      guard: '集成完毕，进入验收',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e10',
      sourceStateId: 'reviewing',
      targetStateId: 'completed',
      guard: '验收通过',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e11',
      sourceStateId: 'reviewing',
      targetStateId: 'working',
      guard: '验收返工',
    ),
    WorkflowRuntimeGraphEdgeView(
      id: 'e12',
      sourceStateId: 'reviewing',
      targetStateId: 'stopped',
      guard: '终止',
    ),
  ];
  return const WorkflowRuntimeGraphSnapshotView(
    modeId: 'mode.auto',
    modeDisplayName: '自动',
    modeDeleted: false,
    initialStateId: 'triage',
    states: states,
    edges: edges,
  );
}

void main() {
  test(
    'vertical layout computes top-to-bottom depths and centers siblings',
    () {
      final graph = _autoWorkflowGraph();
      final depths = computeVerticalWorkflowDepths(graph);
      expect(depths['triage'], 0);
      expect(depths['simple'], 1);
      expect(depths['planning'], 1);
      expect(depths['editing_documents'], 2);
      expect(depths['working'], 2);
      expect(depths['integrating'], 3);
      expect(depths['reviewing'], 4);
      expect(depths['completed'], 5);
      expect(depths['stopped'], 5);

      final offsets = verticalAutoLayoutOffsets(graph);
      expect(offsets.length, 9);
      expect(offsets['triage']!.y, lessThan(offsets['simple']!.y));
      expect(offsets['simple']!.y, offsets['planning']!.y);
      expect(offsets['simple']!.x, lessThan(offsets['planning']!.x));
      expect(offsets['completed']!.y, offsets['stopped']!.y);
      expect(offsets['completed']!.y, greaterThan(offsets['reviewing']!.y));

      final finalIds = {'completed', 'stopped'};
      final reworkEdge = graph.edges.firstWhere((e) => e.id == 'e11');
      final escalationEdge = graph.edges.firstWhere((e) => e.id == 'e3');
      final terminalEdge = graph.edges.firstWhere((e) => e.id == 'e10');
      expect(isBackwardWorkflowEdge(reworkEdge, depths, finalIds), isTrue);
      expect(isBackwardWorkflowEdge(escalationEdge, depths, finalIds), isTrue);
      expect(isBackwardWorkflowEdge(terminalEdge, depths, finalIds), isFalse);
    },
  );

  test(
    'barycenter ordering uncrosses sibling branches declared in reversed order',
    () {
      const graph = WorkflowRuntimeGraphSnapshotView(
        modeId: 'mode.custom',
        modeDisplayName: '自定义',
        modeDeleted: false,
        initialStateId: 'start',
        states: [
          WorkflowRuntimeGraphStateView(
            id: 'start',
            title: '开始',
            kind: WorkflowStateKind.atomic,
          ),
          WorkflowRuntimeGraphStateView(
            id: 'left_branch',
            title: '左分支',
            kind: WorkflowStateKind.atomic,
          ),
          WorkflowRuntimeGraphStateView(
            id: 'right_branch',
            title: '右分支',
            kind: WorkflowStateKind.atomic,
          ),
          WorkflowRuntimeGraphStateView(
            id: 'right_leaf',
            title: '右子叶',
            kind: WorkflowStateKind.atomic,
          ),
          WorkflowRuntimeGraphStateView(
            id: 'left_leaf',
            title: '左子叶',
            kind: WorkflowStateKind.atomic,
          ),
          WorkflowRuntimeGraphStateView(
            id: 'done',
            title: '完成',
            kind: WorkflowStateKind.finalState,
          ),
        ],
        edges: [
          WorkflowRuntimeGraphEdgeView(
            id: 'e1',
            sourceStateId: 'start',
            targetStateId: 'left_branch',
            guard: '左',
          ),
          WorkflowRuntimeGraphEdgeView(
            id: 'e2',
            sourceStateId: 'start',
            targetStateId: 'right_branch',
            guard: '右',
          ),
          WorkflowRuntimeGraphEdgeView(
            id: 'e3',
            sourceStateId: 'left_branch',
            targetStateId: 'left_leaf',
            guard: '左子',
          ),
          WorkflowRuntimeGraphEdgeView(
            id: 'e4',
            sourceStateId: 'right_branch',
            targetStateId: 'right_leaf',
            guard: '右子',
          ),
          WorkflowRuntimeGraphEdgeView(
            id: 'e5',
            sourceStateId: 'left_leaf',
            targetStateId: 'done',
            guard: '完成',
          ),
          WorkflowRuntimeGraphEdgeView(
            id: 'e6',
            sourceStateId: 'right_leaf',
            targetStateId: 'done',
            guard: '完成',
          ),
        ],
      );

      final offsets = verticalAutoLayoutOffsets(graph);
      expect(offsets['left_branch']!.x, lessThan(offsets['right_branch']!.x));
      expect(offsets['left_leaf']!.x, lessThan(offsets['right_leaf']!.x));
    },
  );

  test('resolveWorkflowEdgeRoutes separates bidirectional same-row edges and routes obstructed skips along outer rails', () {
    final base = _autoWorkflowGraph();
    final graph = WorkflowRuntimeGraphSnapshotView(
      modeId: base.modeId,
      modeDisplayName: base.modeDisplayName,
      modeDeleted: base.modeDeleted,
      initialStateId: base.initialStateId,
      states: base.states,
      edges: [
        ...base.edges,
        const WorkflowRuntimeGraphEdgeView(
          id: 'e_back_doc',
          sourceStateId: 'working',
          targetStateId: 'editing_documents',
          guard: '补充设计文档',
        ),
        const WorkflowRuntimeGraphEdgeView(
          id: 'e_triage_stop',
          sourceStateId: 'triage',
          targetStateId: 'stopped',
          guard: '取消任务',
        ),
      ],
    );

    final offsets = verticalAutoLayoutOffsets(
      graph,
      nodeWidth: 200,
      nodeHeight: 68,
      horizontalGap: 52,
      verticalGap: 64,
    );
    final routes = resolveWorkflowEdgeRoutes(
      graph,
      offsets,
      nodeWidth: 200,
      nodeHeight: 68,
    );

    // Bidirectional same-row pair (editing_documents <-> working) uses distinct
    // vertical ports so arrows do not overlap.
    expect(routes['e7']!.kind, WorkflowEdgeRouteKind.sameRow);
    expect(routes['e7']!.sourcePortId, 'right_upper');
    expect(routes['e7']!.targetPortId, 'left_upper');

    expect(routes['e_back_doc']!.kind, WorkflowEdgeRouteKind.backward);
    expect(routes['e_back_doc']!.sourcePortId, 'left_lower');
    expect(routes['e_back_doc']!.targetPortId, 'right_lower');

    // simple -> completed skips layers obstructed by editing_documents -> left rail.
    expect(routes['e4']!.kind, WorkflowEdgeRouteKind.skipLayer);
    expect(routes['e4']!.sourceSide, WorkflowEdgePortSide.left);
    expect(routes['e4']!.targetSide, WorkflowEdgePortSide.left);

    // triage -> stopped skips multiple layers and targets secondary abort state -> right rail.
    expect(routes['e_triage_stop']!.kind, WorkflowEdgeRouteKind.skipLayer);
    expect(routes['e_triage_stop']!.sourceSide, WorkflowEdgePortSide.right);
    expect(routes['e_triage_stop']!.targetSide, WorkflowEdgePortSide.right);
    expect(routes['e_triage_stop']!.isAbortTarget, isTrue);

    // reviewing -> working is backward rework along outer rail.
    expect(routes['e11']!.kind, WorkflowEdgeRouteKind.backward);
  });

  test('terminal row keeps primary completion left of abort stop and adjacent cross-column rework uses inter-row top->bottom', () {
    final base = _autoWorkflowGraph();
    final graph = WorkflowRuntimeGraphSnapshotView(
      modeId: base.modeId,
      modeDisplayName: base.modeDisplayName,
      modeDeleted: base.modeDeleted,
      initialStateId: base.initialStateId,
      states: base.states,
      edges: [
        ...base.edges,
        const WorkflowRuntimeGraphEdgeView(
          id: 'e_work_rev',
          sourceStateId: 'working',
          targetStateId: 'reviewing',
          guard: '直接复核',
        ),
        const WorkflowRuntimeGraphEdgeView(
          id: 'e_rev_doc',
          sourceStateId: 'reviewing',
          targetStateId: 'editing_documents',
          guard: '退回同步文档',
        ),
        const WorkflowRuntimeGraphEdgeView(
          id: 'e_triage_stop',
          sourceStateId: 'triage',
          targetStateId: 'stopped',
          guard: '中止',
        ),
        const WorkflowRuntimeGraphEdgeView(
          id: 'e_simple_stop',
          sourceStateId: 'simple',
          targetStateId: 'stopped',
          guard: '中止',
        ),
      ],
    );

    final offsets = verticalAutoLayoutOffsets(
      graph,
      nodeWidth: 176,
      nodeHeight: 64,
      horizontalGap: 44,
      verticalGap: 56,
    );
    expect(offsets['completed']!.x, lessThan(offsets['stopped']!.x));

    final routes = resolveWorkflowEdgeRoutes(
      graph,
      offsets,
      nodeWidth: 176,
      nodeHeight: 64,
    );
    expect(routes['e_rev_doc']!.kind, WorkflowEdgeRouteKind.backward);
    expect(routes['e_rev_doc']!.sourcePortId, 'top');
    expect(routes['e_rev_doc']!.targetPortId, 'bottom');
  });

  test('analyzeWorkflowRuntimePath identifies traversed edges and classifies forward/rework/abort next routes', () {
    final graph = _autoWorkflowGraph();
    final offsets = verticalAutoLayoutOffsets(graph);
    final routes = resolveWorkflowEdgeRoutes(graph, offsets);

    // Active reviewing stage with visited states including currentStateId.
    final activeRun = WorkflowRunView(
      lineageId: 'lin-1',
      runId: 'run-1',
      modeId: 'mode.auto',
      graphRevision: 5,
      graphHash: 'hash',
      currentStateId: 'reviewing',
      currentStateTitle: '验收',
      modeDisplayName: '自动',
      visitedStateIds: const [
        'triage',
        'planning',
        'working',
        'integrating',
        'reviewing',
      ],
      terminal: false,
      startedAt: DateTime.utc(2026),
      updatedAt: DateTime.utc(2026),
    );
    final analysis = analyzeWorkflowRuntimePath(
      graph,
      activeRun,
      routes: routes,
    );

    expect(analysis.visitedStateIds, {
      'triage',
      'planning',
      'working',
      'integrating',
    });
    expect(analysis.traversedEdgeIds, {'e2', 'e6', 'e8', 'e9'});
    expect(analysis.nextEdgeKinds, {
      'e10': WorkflowNextRouteKind.forward,
      'e11': WorkflowNextRouteKind.rework,
      'e12': WorkflowNextRouteKind.abort,
    });
    expect(analysis.nextStateKinds, {
      'completed': WorkflowNextRouteKind.forward,
      'working': WorkflowNextRouteKind.rework,
      'stopped': WorkflowNextRouteKind.abort,
    });

    // Terminal run produces no next routes and still preserves traversed path
    // even when visitedStateIds omits currentStateId.
    final terminalRun = WorkflowRunView(
      lineageId: 'lin-1',
      runId: 'run-1',
      modeId: 'mode.auto',
      graphRevision: 6,
      graphHash: 'hash',
      currentStateId: 'completed',
      currentStateTitle: '已完成',
      modeDisplayName: '自动',
      visitedStateIds: const ['triage', 'simple'],
      terminal: true,
      startedAt: DateTime.utc(2026),
      updatedAt: DateTime.utc(2026),
    );
    final terminalAnalysis = analyzeWorkflowRuntimePath(
      graph,
      terminalRun,
      routes: routes,
    );
    expect(terminalAnalysis.isTerminal, isTrue);
    expect(terminalAnalysis.nextEdgeKinds, isEmpty);
    expect(terminalAnalysis.nextStateKinds, isEmpty);
    expect(terminalAnalysis.traversedEdgeIds, {'e1', 'e4'});
  });
}
