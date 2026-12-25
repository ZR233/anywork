import '../support/test_app_lifecycle.dart';
import '../support/chat_fixtures.dart';
import '../support/conversation_feed_fixtures.dart';

import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/composer.dart';
import 'package:anywork/src/features/conversation/interactions/connectors/plan_confirmation_connector.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/composer_input_frame.dart';
import 'package:anywork/src/shared/composer_configuration_bar.dart';
import 'package:anywork/src/shared/model_route_selector.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_state.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_surface_view.dart';
import 'package:anywork/src/features/conversation/timeline/live_status/live_status_view_model.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_statistics_feed.dart';

const _threadId = 'thread-main';
const _altThreadId = 'thread-alt';
final _continuation = ContinuationView(
  id: 'continuation-1',
  sourceTurnId: 'turn-1',
  reason: ContinuationReason.userStop,
  createdAt: DateTime.utc(2026, 1, 1),
);

/// 记录停止/继续目标并按脚本受理或拒绝；canonical 执行与继续点由测试注入。
final class _ScriptedTransport extends RecordingDemoTransport {
  ThreadStatusView? directoryStatus;
  PendingInteraction? restoredPlan;
  bool initialRouteUnavailable = false;
  int? _blockedRouteRevision;
  int recoveryChecks = 0;

  @override
  Future<void> retryRecovery() {
    recoveryChecks++;
    return super.retryRecovery();
  }

  @override
  SessionMetaSnapshot testMapSessionMeta(SessionMetaSnapshot snapshot) {
    final plan = restoredPlan;
    if (plan == null) {
      final route = snapshot.modelRoute;
      if (initialRouteUnavailable && route != null) {
        _blockedRouteRevision ??= route.revision;
        if (route.revision == _blockedRouteRevision) {
          return sessionMetaFixture(
            snapshot,
            modelRoute: ThreadModelRouteView(
              accountId: route.accountId,
              modelId: route.modelId,
              effort: route.effort,
              revision: route.revision,
              available: false,
              unavailableReason: 'Initial route unavailable',
            ),
          );
        }
      }
      return snapshot;
    }
    return sessionMetaFixture(
      snapshot,
      status: ThreadStatusView.closed,
      interactions: [plan],
      clearExecution: true,
    );
  }

  @override
  Future<ThreadObservationHandle> openThreadObservation(
    String threadId, {
    required ClientResourceId resourceId,
  }) async {
    final inner = await super.openThreadObservation(
      threadId,
      resourceId: resourceId,
    );
    final status = directoryStatus;
    return status == null ? inner : _StatusObservation(inner, status);
  }

  final List<String> stopTargets = [];
  final List<({String threadId, String continuationId, int revision})>
  continues = [];
  Object? stopError;
  Object? continueError;
  int submitCalls = 0;
  Completer<void>? submitGate;
  Object? submitError;
  Completer<void>? routeGate;
  int routeCommands = 0;

  @override
  Future<ThreadModelRouteCommandReply> setThreadModelRoute({
    required OperationId operationId,
    required String threadId,
    required int expectedModelRouteRevision,
    required String accountId,
    required String modelId,
    String? effort,
    String? serviceTier,
  }) async {
    routeCommands++;
    if (routeGate case final gate?) await gate.future;
    return super.setThreadModelRoute(
      operationId: operationId,
      threadId: threadId,
      expectedModelRouteRevision: expectedModelRouteRevision,
      accountId: accountId,
      modelId: modelId,
      effort: effort,
      serviceTier: serviceTier,
    );
  }

  final submittedInputs = <StudioPromptInput>[];
  final submittedRouteRevisions = <int>[];
  final cancelledOperationIds = <String>[];

  @override
  Future<bool> cancelComposerOperation(String operationId) async {
    cancelledOperationIds.add(operationId);
    return true;
  }

  /// 非空时挂起停止请求，用于在在途期间观察界面与草稿。
  Completer<void>? stopGate;

  @override
  Future<SubmitPromptReceipt> submitPrompt(
    String threadId,
    StudioPromptInput input, {
    required int expectedModelRouteRevision,
  }) async {
    submitCalls++;
    submittedInputs.add(input);
    submittedRouteRevisions.add(expectedModelRouteRevision);
    if (submitError case final error?) throw error;
    final gate = submitGate;
    if (gate != null) {
      await gate.future;
      return SubmitPromptReceipt(
        threadId: threadId,
        inputId: input.inputId,
        cursor: 1,
      );
    }
    throw StateError('The composer must not submit here');
  }

  @override
  Future<StopThreadCommandReply> stopThread(
    String threadId,
    String executionId, {
    required OperationId operationId,
  }) async {
    stopTargets.add('$threadId:$executionId');
    final gate = stopGate;
    if (gate != null) await gate.future;
    final error = stopError;
    if (error != null) throw error;
    return StopThreadCommandReply(
      threadId: threadId,
      executionId: executionId,
      stopped: true,
      receipt: _receipt(operationId),
    );
  }

  @override
  Future<ContinueThreadCommandReply> continueThread(
    String threadId,
    String continuationId, {
    required int expectedModelRouteRevision,
    required OperationId operationId,
  }) async {
    continues.add((
      threadId: threadId,
      continuationId: continuationId,
      revision: expectedModelRouteRevision,
    ));
    final error = continueError;
    if (error != null) throw error;
    return ContinueThreadCommandReply(
      threadId: threadId,
      inputId: operationId.value,
      continuationId: continuationId,
      cursor: 1,
      receipt: _receipt(operationId),
    );
  }
}

/// Only the external directory response changes; Client owns metadata reduction.
final class _StatusObservation implements ThreadObservationHandle {
  _StatusObservation(this.inner, this.status);
  final ThreadObservationHandle inner;
  final ThreadStatusView status;

  @override
  Future<ThreadMetadataFrame?> next() async {
    final frame = await inner.next();
    if (frame == null) return null;
    return ThreadMetadataFrame(
      threadId: frame.threadId,
      stamp: ResourceStamp(
        resourceKey: frame.stamp.resourceKey,
        ownerEpoch: frame.stamp.ownerEpoch,
        revision: frame.stamp.revision + 1,
      ),
      row: frame.row?.copyWith(
        backend: (frame.row!.backend as NativeAgentBackendView).copyWith(
          status: status,
        ),
      ),
    );
  }

  @override
  void requestClose() => inner.requestClose();
  @override
  Future<void> close() => inner.close();
  @override
  ClientResourceId get resourceId => inner.resourceId;
  @override
  Future<void> retryClose() => inner.retryClose();
}

StudioCommandReceipt _receipt(OperationId operationId) => StudioCommandReceipt(
  operationId: operationId,
  disposition: CommitDisposition.applied,
  targets: const [],
  effect: EffectPoint.immediate,
  effective: true,
  durable: false,
  requiresIdentityObservation: true,
);

const _running = AgentExecutionView(
  id: 'exec-1',
  phase: AgentExecutionPhase.running,
  turnId: 'turn-1',
);

/// 一次 composer 现场的测试宿主：真实 Client 会话 + 注入的 canonical 事实。
final class _Composer {
  _Composer(this.graph, this.transport);

  final AppGraph graph;
  final _ScriptedTransport transport;

  ConversationSession get owner =>
      graph.client.conversations.session(_threadId);
  ThreadWorkspace get workspace => owner.state.workspace!;

  /// 只替换 canonical 执行/继续点/路由事实，其余事实保持真实。
  Future<void> publish({
    Object? execution = _unset,
    Object? continuation = _unset,
    Object? modelRoute = _unset,
  }) async {
    await transport.publishWorkspace(
      workspace.copyWith(
        modelRoute: identical(modelRoute, _unset)
            ? workspace.modelRoute
            : modelRoute as ThreadModelRouteView?,
        runtime: workspace.runtime.copyWith(
          execution: identical(execution, _unset)
              ? workspace.runtime.execution
              : execution as AgentExecutionView?,
          continuation: identical(continuation, _unset)
              ? workspace.runtime.continuation
              : continuation as ContinuationView?,
        ),
      ),
    );
  }
}

const _unset = Object();

Future<_Composer> _composer(
  WidgetTester tester, {
  ThreadStatusView? directoryStatus,
  PendingInteraction? restoredPlan,
  bool initialRouteUnavailable = false,
}) async {
  final transport = _ScriptedTransport()
    ..directoryStatus = directoryStatus
    ..restoredPlan = restoredPlan
    ..initialRouteUnavailable = initialRouteUnavailable;
  final graph = testAppGraph(
    transport: transport,
    clientId: 'composer-matrix',
    statisticsFeed: const TestStatisticsFeedPort(),
  );
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'composer matrix teardown',
    );
  });
  await pumpClientFuture(
    tester,
    graph.client.bootstrap(),
    'composer bootstrap',
  );
  await pumpClientFuture(
    tester,
    (graph
          ..timeline.updateReadDemand(chatDemand)
          ..setConversationPageVisible(true))
        .client
        .directoryCommands
        .selectThread(_threadId),
    'select composer thread',
  );
  await pumpClientUntil(
    tester,
    () => graph.client.conversations.session(_threadId).state.hasSnapshot,
    'composer thread snapshot',
  );
  // 后续停止与继续都以该会话已保存的路由版本作为 CAS 基线。
  await pumpClientUntil(
    tester,
    () =>
        graph.client.conversations.session(_threadId).state.modelRoute != null,
    'composer model route',
  );
  return _Composer(graph, transport);
}

Future<void> _pump(WidgetTester tester, _Composer composer) async {
  await _pumpThread(tester, composer, _threadId);
}

/// 在同一个位置渲染指定会话的输入区：切换会话即换 threadId，用来观察跨会话残留。
Future<void> _pumpThread(
  WidgetTester tester,
  _Composer composer,
  String threadId,
) async {
  await _pumpSized(
    tester,
    composer,
    threadId: threadId,
    width: 900,
    height: 400,
  );
}

/// 受限尺寸下的同一现场：用来验证原因区在窄矮窗口里不撑破底栏。
Future<void> _pumpSized(
  WidgetTester tester,
  _Composer composer, {
  required String threadId,
  required double width,
  required double height,
  LiveStatusState? live,
  ComposerSubmission? failedSubmission,
  double textScale = 1,
}) async {
  await tester.pumpWidget(
    ProviderScope(
      overrides: [
        appGraphProvider.overrideWithValue(composer.graph),
        if (live != null)
          liveStatusViewModelProvider(
            threadId,
          ).overrideWithValue(LiveStatusView(threadId: threadId, state: live)),
      ],
      child: MaterialApp(
        builder: (context, child) => MediaQuery(
          data: MediaQuery.of(context)
              .copyWith(textScaler: TextScaler.linear(textScale)),
          child: child!,
        ),
        theme: pureStudioTheme(),
        locale: const Locale('en'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: SizedBox(
            width: width,
            height: height,
            child: live == null && failedSubmission == null
                ? Composer(target: ComposerTarget.thread(threadId: threadId))
                : Column(
                    children: [
                      if (live != null)
                        Flexible(child: LiveStatusSurfaceView(state: live)),
                      if (failedSubmission != null)
                        ComposerSubmissionControls(
                          target: ComposerTarget.thread(threadId: threadId),
                          submission: failedSubmission,
                        ),
                      Composer(
                        target: ComposerTarget.thread(threadId: threadId),
                        hasLiveStatusBar: live != null,
                      ),
                    ],
                  ),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

final _detailsButton = find.byKey(const ValueKey('composer-exception-details'));

Finder _detailsText(String text) => find.descendant(
  of: find.byType(AlertDialog),
  matching: find.textContaining(text),
);

Future<void> _openDetails(WidgetTester tester) async {
  await tester.ensureVisible(_detailsButton);
  await tester.tap(_detailsButton);
  await tester.pumpAndSettle();
}

Future<void> _closeDetails(WidgetTester tester) async {
  final dialog = find.byType(AlertDialog);
  final route = ModalRoute.of(tester.element(dialog))!;
  final close = find.descendant(
    of: dialog,
    matching: find.widgetWithText(TextButton, 'Close'),
  );
  await tester.ensureVisible(close);
  expect(close.hitTestable(), findsOneWidget);
  var overlayRemoved = false;
  unawaited(route.completed.then<void>((_) => overlayRemoved = true));
  await tester.tap(close);
  await tester.pumpAndSettle();
  expect(overlayRemoved, isTrue, reason: '等待详情路由及其遮罩离场');
  expect(dialog, findsNothing);
}

/// 关闭顺序与生产一致：先卸载 Widget，再收束 Client 的观察与定时器。
///
/// testWidgets 在测试体结束前检查未完成定时器，因此成功路径必须在体内关闭 owner。
Future<void> _close(WidgetTester tester, _Composer composer) async {
  await tester.pumpWidget(const SizedBox.shrink());
  await pumpClientFuture(
    tester,
    composer.graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
    'composer matrix close',
  );
}

void _expectStopping(WidgetTester tester) {
  final button = find.byKey(StudioDriverKeys.composerStopping);
  expect(tester.widget<IconButton>(button).onPressed, isNull);
  expect(find.text('Stopping'), findsNothing);
  expect(find.byTooltip('Stopping'), findsOneWidget);
  expect(
    find.descendant(
      of: button,
      matching: find.byType(CircularProgressIndicator),
    ),
    findsOneWidget,
  );
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  for (final status in [
    ThreadStatusView.idle,
    ThreadStatusView.closing,
    ThreadStatusView.closed,
  ]) {
    testWidgets('目录 ${status.name} 决定旧 closed 快照中待确认计划的执行资格', (tester) async {
      final pending = PendingInteraction(
        id: 'restored-plan',
        threadId: _threadId,
        turnId: 'plan-turn',
        kind: InteractionKind.userInput,
        title: 'Plan',
        body: '# Restored plan',
        payload: const UserInputInteractionPayload(
          questions: [
            UserQuestionView(
              id: agentSessionPlanConfirmationQuestionId,
              header: 'Implementation plan',
              question: '# Restored plan\n\n1. Preserve pending decisions.',

              options: [],
            ),
          ],
        ),
      );
      // The stale identity must arrive in the first State frame: later frames
      // deliberately do not replace the session's original identity.
      final composer = await _composer(
        tester,
        directoryStatus: status,
        restoredPlan: pending,
      );
      await _pump(tester, composer);
      expect(
        (composer.owner.state.directoryRow!.backend as NativeAgentBackendView)
            .status,
        status,
      );
      expect(
        composer.owner.state.workspace?.thread.status,
        ThreadStatusView.closed,
        reason: 'session snapshot remains a separate version domain',
      );
      expect(composer.owner.state.interactions, [pending]);
      final visible = status == ThreadStatusView.idle;
      expect(
        find.byType(PlanConfirmationConnector),
        visible ? findsOneWidget : findsNothing,
      );
      expect(
        find.byKey(StudioDriverKeys.planApprove),
        visible ? findsOneWidget : findsNothing,
      );
      expect(find.byKey(StudioDriverKeys.composerInput), findsNothing);
      expect(find.byKey(StudioDriverKeys.composerSubmit), findsNothing);
      expect(find.byKey(StudioDriverKeys.composerContinue), findsNothing);
      expect(composer.transport.submitCalls, 0);
      expect(composer.transport.continues, isEmpty);
      await _close(tester, composer);
    });
  }

  testWidgets('点击停止使用执行身份；空输入继续只能点击且携带已观察路由版本', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await tester.pump();
    expect(composer.transport.stopTargets, ['$_threadId:exec-1']);

    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.composerInput));
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(composer.transport.continues, isEmpty, reason: '空输入继续只能由显式点击发起');
    expect(
      composer.graph.client.threadCommands.state.commands.containsKey(
        'continue:$_threadId',
      ),
      isFalse,
    );

    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    expect(
      composer.transport.continues.single.continuationId,
      'continuation-1',
    );
    expect(
      composer.transport.continues.single.revision,
      composer.workspace.modelRoute!.revision,
      reason: '继续必须携带已观察的模型路由版本',
    );
    await _close(tester, composer);
  });

  testWidgets('保存与模型阻塞显示 typed 原因并禁用继续，草稿保留', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'keep this draft',
    );
    await tester.pump();

    final route = composer.workspace.modelRoute!;
    await composer.publish(
      modelRoute: ThreadModelRouteView(
        accountId: route.accountId,
        modelId: route.modelId,
        effort: route.effort,
        revision: route.revision,
        available: false,
        unavailableReason: 'route unavailable',
      ),
    );
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerBlocker), findsOneWidget);
    expect(
      find.text(
        'The current model is unavailable, so continuing is unavailable.',
      ),
      findsOneWidget,
    );
    expect(find.byKey(const ValueKey('model-route-warning')), findsNothing);
    final modelTrigger = find.byKey(StudioDriverKeys.model);
    expect(modelTrigger, findsOneWidget);
    expect(
      find.byTooltip('Current model unavailable: route unavailable'),
      findsOneWidget,
      reason: '没有重复图标，选择器仍提供不可用原因',
    );
    final modelButton = find.descendant(
      of: modelTrigger,
      matching: find.byType(TextButton),
    );
    expect(tester.widget<TextButton>(modelButton).onPressed, isNotNull);
    expect(
      find.byKey(const ValueKey('composer-submit-disabled')),
      findsOneWidget,
      reason: '阻塞时主按钮不可提交',
    );
    expect(
      tester
          .widget<TextField>(find.byKey(StudioDriverKeys.composerInput))
          .controller!
          .text,
      'keep this draft',
      reason: '阻塞不清草稿',
    );

    // 硬保存故障同样阻塞继续，并保留运行中的停止入口。
    await tester.enterText(find.byKey(StudioDriverKeys.composerInput), '');
    await tester.pump();
    await composer.publish(
      execution: _running,
      modelRoute: route,
      continuation: null,
    );
    await composer.transport.publishWorkspace(
      composer.workspace.copyWith(
        storage: const ThreadStorageStateView(
          fault: ThreadHistoryFault.writeFailed,
          resumeRequired: true,
          lastError: 'writer unavailable',
        ),
      ),
    );
    await tester.pump();
    expect(
      find.text('Saving has not finished yet, so continuing is unavailable.'),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsOneWidget,
      reason: '阻塞不得隐藏停止入口',
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNotNull,
      reason: '阻塞只禁用继续与提交，停止仍然可点',
    );
    await composer.transport.publishWorkspace(
      composer.workspace.copyWith(
        storage: const ThreadStorageStateView(
          resumeRequired: true,
          canResume: true,
        ),
      ),
    );
    await tester.pump();
    expect(find.text('Saved, waiting to resume'), findsOneWidget);
    expect(
      find.text('Saving has not finished yet, so continuing is unavailable.'),
      findsNothing,
    );
    await _close(tester, composer);
  });

  testWidgets('停止与继续被拒绝显示 typed 文案', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    await tester.enterText(find.byKey(StudioDriverKeys.composerInput), 'draft');
    await tester.pump();
    await tester.enterText(find.byKey(StudioDriverKeys.composerInput), '');
    await tester.pump();

    composer.transport.stopError = const StudioFailure(
      code: StudioFailureCode.conflict,
      message: 'raw stop failure',
      retryable: false,
      correlationId: 'stop-conflict',
      reason: StudioFailureReason.staleExecution,
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await tester.pump();
    await tester.pump();
    expect(
      find.text('The observed execution already ended or was replaced.'),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsOneWidget,
      reason: '未被受理的停止回到可停止状态',
    );

    composer.transport.stopError = null;
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'keep my draft',
    );
    await tester.pump();
    await tester.enterText(find.byKey(StudioDriverKeys.composerInput), '');
    await tester.pump();

    composer.transport.continueError = const StudioFailure(
      code: StudioFailureCode.busy,
      message: 'raw continue failure',
      retryable: true,
      correlationId: 'continue-busy',
      reason: StudioFailureReason.executionInProgress,
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    await tester.pump();
    expect(
      find.text('The session is still executing or settling.'),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.composerContinue),
      findsOneWidget,
      reason: '未被受理的继续仍可重新发起',
    );
    expect(
      find.byKey(const ValueKey('composer-failure')),
      findsOneWidget,
      reason: 'typed 原因必须可见',
    );
    await _close(tester, composer);
  });

  testWidgets('输入法组词在重建时保留，平台确认后 send 提交', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'zhongwen',
    );
    await tester.pump();
    // 普通重建不能打断平台尚未确认的组词。
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'zhongwen',
        selection: TextSelection.collapsed(offset: 8),
        composing: TextRange(start: 0, end: 8),
      ),
    );
    await tester.pump();
    await _pump(tester, composer);
    expect(composer.transport.submitCalls, 0, reason: '组词期间不得提交或发起模型请求');
    expect(
      tester
          .widget<TextField>(find.byKey(StudioDriverKeys.composerInput))
          .controller!
          .value,
      const TextEditingValue(
        text: 'zhongwen',
        selection: TextSelection.collapsed(offset: 8),
        composing: TextRange(start: 0, end: 8),
      ),
      reason: '重建保留草稿、选区和组词',
    );

    // 平台确认组词后报告 send，由 TextField 的默认编辑完成行为处理。
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'zhongwen',
        selection: TextSelection.collapsed(offset: 8),
      ),
    );
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    await tester.pump();
    expect(composer.transport.submitCalls, 1, reason: '组词确认后 Enter 仍与主按钮一致');
    await _close(tester, composer);
  });

  testWidgets('从详情明确重试旧提交，只发送冻结内容且不改当前草稿', (tester) async {
    final composer = await _composer(tester);
    final owner = composer.graph.client.drafts.composer(_threadId);
    composer.transport.submitError = const StudioFailure(
      code: StudioFailureCode.invalidArgument,
      message: 'Rejected first attempt',
      retryable: true,
      correlationId: 'frozen-input-rejected',
    );
    await _pump(tester, composer);
    final input = find.byKey(StudioDriverKeys.composerInput);
    await tester.enterText(input, 'frozen payload');
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.composerSubmit));
    await pumpClientUntil(
      tester,
      () =>
          owner.submissions.value.singleOrNull?.phase ==
          ComposerSubmissionPhase.failed,
      'first submission definitely rejected',
    );
    final failed = owner.submissions.value.single;
    await _pumpSized(
      tester,
      composer,
      width: 720,
      height: 400,
      threadId: _threadId,
      failedSubmission: failed,
    );
    await tester.enterText(input, 'new independent draft');
    await tester.pump();
    composer.transport
      ..submitError = null
      ..submitGate = (Completer<void>()..complete());
    final retry = find.widgetWithText(TextButton, 'Retry');
    expect(retry, findsNothing);
    await _openDetails(tester);
    expect(_detailsText('Rejected first attempt'), findsOneWidget);
    await tester.tap(retry);
    await pumpClientUntil(
      tester,
      () => owner.submissions.value.any(
        (item) => item.phase == ComposerSubmissionPhase.accepted,
      ),
      'explicit retry accepted',
    );
    final sent = composer.transport.submittedInputs;
    expect(sent.map((input) => input.text), [
      'frozen payload',
      'frozen payload',
    ]);
    expect(sent.last.inputId, isNot(sent.first.inputId));
    expect(
      tester.widget<TextField>(input).controller!.text,
      'new independent draft',
    );
    await _close(tester, composer);
  });

  testWidgets('窄窗仅从折叠工具栏换模型；生效后发送最新草稿', (tester) async {
    final composer = await _composer(tester, initialRouteUnavailable: true);
    final oldRoute = composer.workspace.modelRoute!;
    expect(oldRoute.available, isFalse);
    const viewport = Size(216, 800);
    tester.view.physicalSize = viewport;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    await _pumpSized(
      tester,
      composer,
      threadId: _threadId,
      width: 216,
      height: 400,
      textScale: 2,
    );

    final input = find.byKey(StudioDriverKeys.composerInput);
    await tester.enterText(input, 'draft while the model is blocked');
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(composer.transport.submittedInputs, isEmpty);
    expect(find.byKey(StudioDriverKeys.composerSubmit), findsNothing);

    // The diagnostic is only a reason, not a second model switcher.
    await _openDetails(tester);
    expect(_detailsText('Initial route unavailable'), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byType(ModelRouteSelector),
      ),
      findsNothing,
    );
    await _closeDetails(tester);
    final model = find.byKey(StudioDriverKeys.model);
    expect(model, findsNothing);
    final more = find.byKey(ComposerConfigurationBar.moreKey);
    await tester.ensureVisible(more);
    expect(more.hitTestable(), findsOneWidget);
    await tester.tap(more);
    await tester.pumpAndSettle();
    final picker = tester.widget<ModelRouteSelector>(
      find.byType(ModelRouteSelector),
    );
    expect(picker.inMenu, isTrue);
    final next = picker.options.firstWhere(
      (option) =>
          (option.accountId, option.modelId) !=
          (oldRoute.accountId, oldRoute.modelId),
    );
    await tester.ensureVisible(model);
    final modelRect = tester.getRect(model);
    expect(modelRect.left, greaterThanOrEqualTo(0));
    expect(modelRect.right, lessThanOrEqualTo(viewport.width));
    expect(model.hitTestable(), findsOneWidget);
    await tester.tap(model);
    await tester.pumpAndSettle();
    final choice = find.byKey(
      StudioDriverKeys.modelOption(next.accountId, next.modelId),
    );
    await tester.ensureVisible(choice);
    final choiceRect = tester.getRect(choice);
    expect(choiceRect.left, greaterThanOrEqualTo(0));
    expect(choiceRect.right, lessThanOrEqualTo(viewport.width));
    expect(choice.hitTestable(), findsOneWidget);
    final gate = composer.transport.routeGate = Completer<void>();
    addTearDown(() {
      if (!gate.isCompleted) gate.complete();
    });
    await tester.tap(choice);
    await pumpClientUntil(
      tester,
      () => composer.transport.routeCommands == 1,
      'dispatch the model change from the submenu',
    );
    await tester.pump();
    await tester.showKeyboard(input);
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerSubmit), findsNothing);
    expect(composer.transport.submittedInputs, isEmpty);
    gate.complete();
    await pumpClientUntil(
      tester,
      () =>
          composer.owner.state.modelRoute?.available == true &&
          composer.owner.state.modelRoute?.modelId == next.modelId &&
          composer.owner.state.modelRoute?.accountId == next.accountId &&
          find.byKey(StudioDriverKeys.composerSubmit).evaluate().isNotEmpty,
      'approved route comes back through the real command and session observation',
    );
    expect(
      tester.widget<TextField>(input).controller!.text,
      'draft while the model is blocked',
    );
    final newRoute = composer.owner.state.modelRoute!;
    expect(
      (newRoute.accountId, newRoute.modelId),
      (next.accountId, next.modelId),
    );
    expect(newRoute.revision, greaterThan(oldRoute.revision));
    composer.transport.submitGate = Completer<void>()..complete();
    await tester.enterText(input, 'latest text on the chosen model');
    await tester.pump();
    final send = find.byKey(StudioDriverKeys.composerSubmit);
    expect(send.hitTestable(), findsOneWidget);
    await tester.tap(send);
    await pumpClientUntil(
      tester,
      () => composer.graph.client.drafts
          .composer(_threadId)
          .submissions
          .value
          .any(
            (submission) =>
                submission.phase == ComposerSubmissionPhase.accepted,
          ),
      'current draft was accepted by the submit transport',
    );
    expect(
      composer.transport.submittedInputs.single.text,
      'latest text on the chosen model',
    );
    expect(composer.transport.submittedRouteRevisions, [newRoute.revision]);
    expect(tester.takeException(), isNull);
    await _close(tester, composer);
  });

  testWidgets('没有 execution 的 Native 准备期按钮取消真实冻结 inputId', (tester) async {
    final composer = await _composer(tester);
    await composer.publish(execution: null, continuation: null);
    final gate = Completer<void>();
    composer.transport.submitGate = gate;
    addTearDown(() {
      if (!gate.isCompleted) gate.complete();
    });
    await _pump(tester, composer);
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'cancel before execution',
    );
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.composerSubmit));
    await pumpClientUntil(
      tester,
      () => composer.transport.submitCalls == 1,
      'frozen native dispatch',
    );
    final id = composer.transport.submittedInputs.single.inputId;
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerStop), findsOneWidget);
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.cancelledOperationIds.isNotEmpty,
      'native cancellation',
    );
    expect(composer.transport.cancelledOperationIds, [id]);
    gate.completeError(StateError('cancelled before execution'));
    final owner = composer.graph.client.drafts.composer(_threadId);
    await pumpClientUntil(
      tester,
      () => owner.submissions.value.isEmpty,
      'cancelled native settled',
    );
    await _close(tester, composer);
  });

  testWidgets('有效提交立即清空，继续编辑时旧回执不改新文本、光标或组词', (tester) async {
    final composer = await _composer(tester);
    final gate = Completer<void>();
    composer.transport.submitGate = gate;
    addTearDown(() {
      if (!gate.isCompleted) gate.complete();
    });
    await _pump(tester, composer);
    final input = find.byKey(StudioDriverKeys.composerInput);
    await tester.enterText(input, 'first input');
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    final field = tester.widget<TextField>(input);
    expect(field.controller!.text, isEmpty, reason: '不等待 transport 回执清稿');
    expect(field.enabled, isTrue);
    final editable = tester.state<EditableTextState>(find.byType(EditableText));
    expect(
      editable.widget.focusNode.hasFocus,
      isFalse,
      reason: '沿用 TextField 完成编辑后的焦点行为',
    );
    await tester.showKeyboard(input);
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: 'second zhong',
        selection: TextSelection.collapsed(offset: 12),
        composing: TextRange(start: 7, end: 12),
      ),
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerSubmit),
      findsOneWidget,
      reason: '旧提交在途不锁定新的独立草稿',
    );
    await pumpClientUntil(
      tester,
      () => composer.transport.submitCalls == 1,
      'first frozen input dispatched',
    );
    expect(composer.transport.submittedInputs.single.text, 'first input');
    final owner = composer.graph.client.drafts.composer(_threadId);
    gate.complete();
    await pumpClientUntil(
      tester,
      () => owner.submissions.value.any(
        (item) => item.phase == ComposerSubmissionPhase.accepted,
      ),
      'old submission accepted',
    );
    expect(
      field.controller!.value,
      const TextEditingValue(
        text: 'second zhong',
        selection: TextSelection.collapsed(offset: 12),
        composing: TextRange(start: 7, end: 12),
      ),
    );
    final inputId = composer.transport.submittedInputs.single.inputId;
    final feed = composer.transport.feedFor(_threadId);
    await pumpClientFuture(
      tester,
      timelineReady(composer.graph.timeline, _threadId),
      'timeline ready',
    );
    feed.emit(
      ConversationTimeline(
        patch: TimelineAppend(
          items: [
            feedUser(
              'unrelated-input-row',
              100,
              'Another prompt',
              inputId: 'other-input',
            ),
            feedUser('first-input-row', 101, 'first input', inputId: inputId),
          ],
        ),
      ),
    );
    await pumpClientUntil(
      tester,
      () => composer.graph.timeline
          .lease(_threadId)!
          .controller
          .messages
          .any((row) => row.id == 'first-input-row'),
      'durable user row',
    );
    feed.emit(
      const ConversationInputPresented(
        inputId: 'other-input',
        itemId: 'unrelated-input-row',
      ),
    );
    await tester.pump();
    expect(owner.submissions.value.single.inputId, inputId);
    feed.emit(
      ConversationInputPresented(inputId: inputId, itemId: 'first-input-row'),
    );
    await pumpClientUntil(
      tester,
      () => owner.submissions.value.isEmpty,
      'matching input presented',
    );
    expect(field.controller!.text, 'second zhong');
    await _close(tester, composer);
  });

  testWidgets('点击停止固定的执行编号不会在排队期间被重选', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerStop), findsOneWidget);

    // 界面渲染 exec-1；canonical 之后已推进到 exec-2。点击必须仍以 exec-1 为目标，
    // 由服务端判过时（而不是本地改选或静默停止新执行）。
    await composer.publish(
      execution: const AgentExecutionView(
        id: 'exec-2',
        phase: AgentExecutionPhase.running,
        turnId: 'turn-2',
      ),
    );
    composer.transport.stopError = const StudioFailure(
      code: StudioFailureCode.conflict,
      message: 'raw stale stop',
      retryable: false,
      correlationId: 'stop-stale-queued',
      reason: StudioFailureReason.staleExecution,
    );
    await tester.tap(
      find.byKey(StudioDriverKeys.composerStop),
      warnIfMissed: false,
    );
    await tester.pump();
    await tester.pump();
    expect(composer.transport.stopTargets, ['$_threadId:exec-1']);
    expect(find.byKey(StudioDriverKeys.composerStopping), findsNothing);
    expect(
      find.text('The observed execution already ended or was replaced.'),
      findsOneWidget,
    );
    // 按 canonical 重新呈现：新执行仍在运行，主按钮回到停止。
    expect(find.byKey(StudioDriverKeys.composerStop), findsOneWidget);
    await _close(tester, composer);
  });

  testWidgets('停止发送渲染时的执行编号，staleExecution 不重试且保留草稿', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerStop), findsOneWidget);

    // canonical 已推进到新执行，界面仍是上一帧的 exec-1。
    await composer.publish(
      execution: const AgentExecutionView(
        id: 'exec-2',
        phase: AgentExecutionPhase.running,
        turnId: 'turn-2',
      ),
    );
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    composer.transport.stopError = const StudioFailure(
      code: StudioFailureCode.conflict,
      message: 'raw stale stop',
      retryable: false,
      correlationId: 'stop-stale-execution',
      reason: StudioFailureReason.staleExecution,
    );
    await tester.tap(
      find.byKey(StudioDriverKeys.composerStop),
      warnIfMissed: false,
    );
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop request captured',
    );
    expect(composer.transport.stopTargets, [
      '$_threadId:exec-1',
    ], reason: '使用渲染时的执行编号作为 expectedExecutionId');
    expect(
      composer.transport.stopTargets,
      isNot(contains('$_threadId:exec-2')),
      reason: '不得改用 canonical 的新执行',
    );

    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'draft kept during stop',
    );
    await tester.pump();
    gate.complete();
    await tester.pump();
    await tester.pump();
    expect(
      find.text('The observed execution already ended or was replaced.'),
      findsOneWidget,
      reason: 'staleExecution 显示 typed 原因',
    );
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsNothing,
      reason: '过时目标不能停留在正在停止',
    );
    expect(
      tester
          .widget<TextField>(find.byKey(StudioDriverKeys.composerInput))
          .controller!
          .text,
      'draft kept during stop',
      reason: '失败不清草稿',
    );
    expect(composer.transport.stopTargets, [
      '$_threadId:exec-1',
    ], reason: '过时目标不自动重试成新编号');
    await _close(tester, composer);
  });

  testWidgets('请求在途只禁用停止按钮，不显示正在停止', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop request in flight',
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsNothing,
      reason: '还没拿到受理回执，不能声称正在停止',
    );
    expect(
      find.byKey(const ValueKey('composer-stopping-disabled')),
      findsNothing,
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNull,
      reason: '请求在途时停止按钮禁用，避免重复提交',
    );

    // 受理回执到达后才进入清理态。
    await tester.runAsync(() async {
      gate.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.composerStopping).evaluate().isNotEmpty,
      'stopping after acceptance',
    );
    _expectStopping(tester);
    await _close(tester, composer);
  });

  testWidgets('canonical 阻塞优先于历史失败原因，两者同时可见', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();

    // 先制造一次 typed 失败。
    composer.transport.continueError = const StudioFailure(
      code: StudioFailureCode.busy,
      message: 'raw continue busy',
      retryable: true,
      correlationId: 'continue-busy-then-blocked',
      reason: StudioFailureReason.executionInProgress,
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    await tester.pump();
    expect(find.byKey(const ValueKey('composer-failure')), findsOneWidget);

    // 随后出现保存阻塞：入口必须仍被禁用，且两条原因都在。
    await composer.transport.publishWorkspace(
      composer.workspace.copyWith(
        storage: const ThreadStorageStateView(
          fault: ThreadHistoryFault.writeFailed,
          resumeRequired: true,
          lastError: 'writer unavailable',
        ),
      ),
    );
    await tester.pump();
    expect(
      find.text('Saving has not finished yet, so continuing is unavailable.'),
      findsOneWidget,
    );
    expect(
      find.text('The session is still executing or settling.'),
      findsNothing,
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerContinue))
          .onPressed,
      isNull,
      reason: 'canonical 阻塞仍决定准入',
    );
    await _openDetails(tester);
    expect(
      _detailsText('The session is still executing or settling.'),
      findsOneWidget,
    );
    await _closeDetails(tester);
    await _close(tester, composer);
  });

  testWidgets('Escape 不触发业务，运行中有草稿仍保留唯一发送主按钮', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'draft while running',
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerSubmit),
      findsOneWidget,
      reason: '主动作是发送并继续',
    );

    await tester.tap(find.byKey(StudioDriverKeys.composerInput));
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(composer.transport.stopTargets, isEmpty, reason: '不再覆盖官方 Escape 行为');
    expect(composer.transport.submitCalls, 0);
    expect(find.byKey(StudioDriverKeys.composerSubmit), findsOneWidget);
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsNothing,
      reason: '有草稿时主按钮为发送，不新增次要停止按钮',
    );
    expect(
      tester
          .widget<TextField>(find.byKey(StudioDriverKeys.composerInput))
          .controller!
          .text,
      'draft while running',
      reason: 'Escape 不改写草稿',
    );

    // 执行清理是只读事实，Escape 也不能制造任何停止命令。
    await composer.publish(
      execution: const AgentExecutionView(
        id: 'exec-1',
        phase: AgentExecutionPhase.stopping,
        turnId: 'turn-1',
      ),
      continuation: null,
    );
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(composer.transport.stopTargets, isEmpty);
    await _close(tester, composer);
  });

  testWidgets('运行中有草稿时停止请求在途禁用发送并显示进度', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    await tester.enterText(
      find.byKey(StudioDriverKeys.composerInput),
      'draft during pending stop',
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerSubmit),
      findsOneWidget,
      reason: '运行中有草稿时主动作是发送并继续',
    );

    // 从外部已有命令入口发出停止，回执被挂起；输入组件只观察该事实。
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    await tester.tap(find.byKey(StudioDriverKeys.composerInput));
    await tester.pump();
    final stop = composer.graph.client.threadCommands.stop(
      _threadId,
      expectedExecutionId: 'exec-1',
    );
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'external stop in flight with draft',
    );
    await tester.pump();
    expect(composer.transport.stopTargets, ['$_threadId:exec-1']);
    expect(
      find.byKey(StudioDriverKeys.composerSubmit),
      findsNothing,
      reason: '请求在途时发送并继续必须禁用，不能与停止请求竞态',
    );
    expect(
      tester
          .widget<IconButton>(
            find.byKey(const ValueKey('composer-submit-disabled')),
          )
          .onPressed,
      isNull,
    );
    expect(
      find.byKey(StudioDriverKeys.composerPending),
      findsOneWidget,
      reason: '请求在途显示请求进度',
    );
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsNothing,
      reason: '还没有受理回执，不能声称正在停止',
    );

    // Enter 同样不得提交：提交准入与主按钮同源。
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(composer.transport.submitCalls, 0, reason: '请求在途期间回车也不得提交');

    // 受理回执到达后按既有清理态处理：正在停止且不可提交。
    await tester.runAsync(() async {
      gate.complete();
      await stop;
      await Future<void>.delayed(Duration.zero);
    });
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.composerStopping).evaluate().isNotEmpty,
      'stopping after acceptance with draft',
    );
    _expectStopping(tester);
    expect(find.byKey(StudioDriverKeys.composerSubmit), findsNothing);
    await _close(tester, composer);
  });

  testWidgets('canonical 阻塞、历史失败与中断原因按优先级展示与展开', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    expect(
      find.byKey(const ValueKey('composer-continuation-reason')),
      findsOneWidget,
      reason: '中断原因先独立可见',
    );

    // 制造一次 typed 失败：它说明上一次尝试被拒绝，不改变准入。
    composer.transport.continueError = const StudioFailure(
      code: StudioFailureCode.busy,
      message: 'raw continue busy',
      retryable: true,
      correlationId: 'continue-busy-three-reasons',
      reason: StudioFailureReason.executionInProgress,
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    await tester.pump();
    expect(find.byKey(const ValueKey('composer-failure')), findsOneWidget);

    // 随后出现 canonical 阻塞：准入由它决定，但另两条原因不得被吞掉。
    final route = composer.workspace.modelRoute!;
    await composer.publish(
      modelRoute: ThreadModelRouteView(
        accountId: route.accountId,
        modelId: route.modelId,
        effort: route.effort,
        revision: route.revision,
        available: false,
        unavailableReason: 'route unavailable',
      ),
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerBlocker),
      findsOneWidget,
      reason: 'canonical 阻塞可见',
    );
    expect(find.byKey(const ValueKey('composer-failure')), findsNothing);
    expect(
      find.byKey(const ValueKey('composer-continuation-reason')),
      findsNothing,
    );
    expect(
      find.text(
        'The current model is unavailable, so continuing is unavailable.',
      ),
      findsOneWidget,
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerContinue))
          .onPressed,
      isNull,
      reason: '准入仍只由 canonical 阻塞决定',
    );
    await _openDetails(tester);
    expect(_detailsText('Stopped by the user'), findsOneWidget);
    expect(
      _detailsText('The session is still executing or settling.'),
      findsOneWidget,
    );
    await _closeDetails(tester);
    await _close(tester, composer);
  });

  testWidgets('切换会话后迟到的停止回执不写进新会话', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();

    // A 的停止请求挂起。
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    composer.transport.stopError = const StudioFailure(
      code: StudioFailureCode.conflict,
      message: 'raw stale stop for A',
      retryable: false,
      correlationId: 'stop-stale-cross-thread',
      reason: StudioFailureReason.staleExecution,
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop in flight on A',
    );

    // 切到另一个会话：输入区换成 B 的线程级状态。
    await pumpClientFuture(
      tester,
      composer.graph.client.directoryCommands.selectThread(_altThreadId),
      'select alternate composer thread',
    );
    await pumpClientUntil(
      tester,
      () => composer.graph.client.conversations
          .session(_altThreadId)
          .state
          .hasSnapshot,
      'alternate thread snapshot',
    );
    await _pumpThread(tester, composer, _altThreadId);
    expect(
      find.byKey(StudioDriverKeys.composerInput),
      findsOneWidget,
      reason: 'B 有自己的输入区',
    );

    // 放行 A 的停止：回执属于 A，不得写进 B。
    await tester.runAsync(() async {
      gate.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await tester.pump();
    await tester.pump();
    expect(
      find.byKey(const ValueKey('composer-failure')),
      findsNothing,
      reason: 'A 的失败不残留到 B',
    );
    expect(
      find.text('The observed execution already ended or was replaced.'),
      findsNothing,
    );
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsNothing,
      reason: 'A 的停止受理态不残留到 B',
    );
    expect(
      find.byKey(StudioDriverKeys.composerPending),
      findsNothing,
      reason: 'A 的在途进度不残留到 B',
    );
    await _close(tester, composer);
  });

  testWidgets('切回原会话仍恢复停止请求在途', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop in flight before switching away',
    );
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerPending), findsOneWidget);

    // 切到另一会话再切回来：在途事实在 Client 命令板里，不随输入区 State 卸载丢失。
    await pumpClientFuture(
      tester,
      composer.graph.client.directoryCommands.selectThread(_altThreadId),
      'select alternate thread',
    );
    await pumpClientUntil(
      tester,
      () => composer.graph.client.conversations
          .session(_altThreadId)
          .state
          .hasSnapshot,
      'alternate snapshot before returning',
    );
    await _pumpThread(tester, composer, _altThreadId);
    await pumpClientFuture(
      tester,
      composer.graph.client.directoryCommands.selectThread(_threadId),
      'select original thread',
    );
    await _pumpThread(tester, composer, _threadId);
    // 重新打开会话后 canonical 执行由快照恢复；这里显式保持同一执行身份，
    // 让断言的焦点落在「命令板能否恢复在途」而不是重新订阅的时序上。
    await composer.publish(execution: _running);
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsOneWidget,
      reason: '回到原会话仍是同一执行',
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNull,
      reason: '命令板仍 pending，重建后不得重新开放停止',
    );
    expect(
      find.byKey(StudioDriverKeys.composerPending),
      findsOneWidget,
      reason: '在途进度随命令板恢复',
    );
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsNothing,
      reason: '未结算前仍不声称正在停止',
    );

    // 放行回执：旧 State 的回调被丢弃，不写进新会话状态；在途事实仍由命令板维持，
    // 不因放行而误显示成失败或重新开放提交。
    await tester.runAsync(() async {
      gate.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await tester.pump();
    expect(
      find.byKey(const ValueKey('composer-failure')),
      findsNothing,
      reason: '迟到回执不写进重建后的输入区',
    );
    expect(
      find.byKey(const ValueKey('composer-stop-failure')),
      findsNothing,
      reason: '迟到的停止失败也不得落到新会话',
    );
    // canonical 进入清理期后由投影给出「正在停止」，不依赖本地受理记忆。
    await composer.publish(
      execution: const AgentExecutionView(
        id: 'exec-1',
        phase: AgentExecutionPhase.stopping,
        turnId: 'turn-1',
      ),
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsOneWidget,
      reason: '清理态来自 canonical 执行阶段',
    );
    await _close(tester, composer);
  });

  testWidgets('停止请求长时间未结算显示结果未确认并允许同一执行再试', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop pending before unconfirmed threshold',
    );
    await tester.pump();
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '阈值内仍按请求在途处理',
    );

    // 超过有界阈值：说明结果未确认，不再无限锁死停止入口。
    await tester.pump(const Duration(seconds: 16));
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsOneWidget,
    );
    expect(
      find.text(
        'The last action could not be confirmed. '
        'Check the session state before retrying.',
      ),
      findsOneWidget,
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNotNull,
      reason: '结果未确认后允许用户显式再试',
    );

    // 再试仍用同一执行编号：不换目标、不自动重发。Client 的 stop lane 串行，
    // 因此这次点击排在第一个请求之后，不会产生并发的第二个请求。
    final second = Completer<void>();
    composer.transport.stopGate = second;
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await tester.pump();
    expect(composer.transport.stopTargets, [
      '$_threadId:exec-1',
    ], reason: '未结算前不并发重发');
    // 重试后立即回到「请求在途」：按钮重新禁用并显示进度，未确认提示消失。
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '重试进入新的在途，不再显示上一条的未确认',
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNull,
      reason: '新的在途期间不得继续点击',
    );
    expect(find.byKey(StudioDriverKeys.composerPending), findsOneWidget);
    // 这次重试已被 Client 排队（`StopQueued`，仍属同一次登记）：界面保持「请求在途」
    // 与禁用，不重复提示、也不新建计时。
    await tester.pump(const Duration(seconds: 16));
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '排队中的重试尚未发出，不重复提示未确认',
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNull,
      reason: '排队期间保持禁用',
    );
    expect(composer.transport.stopTargets, [
      '$_threadId:exec-1',
    ], reason: '重试仍排在第一个请求之后，不并发');

    await tester.runAsync(() async {
      gate.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.length == 2,
      'queued retry dispatched after the first settles',
    );
    expect(composer.transport.stopTargets, [
      '$_threadId:exec-1',
      '$_threadId:exec-1',
    ], reason: '再试仍是同一执行编号');
    await tester.runAsync(() async {
      second.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await tester.pump();
    await _close(tester, composer);
  });

  testWidgets('受理状态跨重建保持：切走再回仍显示正在停止', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    // 回执立即返回（applied）：命令板进入 accepted、仍 pending 等 canonical 收敛。
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.composerStopping).evaluate().isNotEmpty,
      'accepted before rebuild',
    );

    // 卸载再重新挂载输入区：State 被重建，受理事实只能来自命令板。
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
    await _pumpThread(tester, composer, _threadId);
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsOneWidget,
      reason: '重建后的输入区从命令板 accepted 恢复正在停止',
    );

    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsNothing,
      reason: '已受理不得重新开放停止',
    );
    // 距受理已经很久也不会变成「结果未确认」。
    await tester.pump(const Duration(seconds: 16));
    expect(find.byKey(StudioDriverKeys.composerStopping), findsOneWidget);
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '已受理不是结果未确认',
    );
    await _close(tester, composer);
  });

  testWidgets('canonical 进入清理后超过阈值也不显示结果未确认', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop pending without receipt',
    );
    await tester.pump();

    // canonical 先进入清理期：执行已经在停，谈不上「结果未确认」。
    await composer.publish(
      execution: const AgentExecutionView(
        id: 'exec-1',
        phase: AgentExecutionPhase.stopping,
        turnId: 'turn-1',
      ),
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsOneWidget,
      reason: '清理期显示正在停止',
    );
    await tester.pump(const Duration(seconds: 16));
    expect(find.byKey(StudioDriverKeys.composerStopping), findsOneWidget);
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '等待回执排除 canonical 清理：超时也不说未确认',
    );
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsNothing,
      reason: '清理期没有重试入口',
    );
    await tester.runAsync(() async {
      gate.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await tester.pump();
    await _close(tester, composer);
  });

  testWidgets('重建后按命令板登记时间立即判定结果未确认', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();

    // 直接写入一条 20 秒前登记、尚未受理的停止命令：模拟重建后读到的历史在途。
    final key = 'stop:$_threadId';
    composer.graph.client.threadCommands.state = ThreadCommandBoard(
      commands: {
        key: CommandStatus(
          key: key,
          phase: CommandPhase.pending,
          target: const CommandTarget(label: 'exec-1'),
          startedAtMs: DateTime.now().millisecondsSinceEpoch - 20000,
        ),
      },
    );
    await tester.pump();
    await tester.pump();
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsOneWidget,
      reason: 'elapsed 由 startedAtMs 算出，重建后无需再等 15 秒',
    );
    expect(
      find.text(
        'The last action could not be confirmed. '
        'Check the session state before retrying.',
      ),
      findsOneWidget,
    );
    expect(
      tester
          .widget<IconButton>(find.byKey(StudioDriverKeys.composerStop))
          .onPressed,
      isNotNull,
      reason: '未确认后允许同一执行编号再试',
    );
    await _close(tester, composer);
  });

  testWidgets('命令板无停止条目时按 canonical 渲染', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.composerStopping).evaluate().isNotEmpty,
      'accepted before convergence',
    );

    // 执行结束、没有继续点：命令板条目随之清除，界面回到普通发送态。
    await composer.publish(execution: null, continuation: null);
    await tester.pump();
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsNothing,
      reason: '没有当前执行就没有停止入口',
    );
    expect(find.byKey(StudioDriverKeys.composerStopping), findsNothing);
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
    );
    expect(find.byKey(const ValueKey('composer-stop-failure')), findsNothing);
    expect(
      find.byKey(const ValueKey('composer-submit-disabled')),
      findsOneWidget,
      reason: '空草稿的普通发送态',
    );
    await _close(tester, composer);
  });

  testWidgets('受理回执已返回且清理未结束时不出现结果未确认', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    // 回执立即返回（applied），canonical 执行仍在：命令板会继续 pending 等身份观察。
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.composerStopping).evaluate().isNotEmpty,
      'accepted stop shows stopping',
    );
    _expectStopping(tester);

    // 超过阈值：已受理不是「结果未确认」，继续显示正在停止。
    await tester.pump(const Duration(seconds: 16));
    expect(
      find.byKey(StudioDriverKeys.composerStopping),
      findsOneWidget,
      reason: '受理后仍显示正在停止',
    );
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '受理后不得再说结果未确认',
    );
    expect(
      find.byKey(StudioDriverKeys.composerStop),
      findsNothing,
      reason: '清理期不提供重复停止',
    );
    await _close(tester, composer);
  });

  testWidgets('受理回执在阈值之后到达会清除未确认标记', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    await composer.publish(execution: _running);
    await tester.pump();
    final gate = Completer<void>();
    composer.transport.stopGate = gate;
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await pumpClientUntil(
      tester,
      () => composer.transport.stopTargets.isNotEmpty,
      'stop pending before late receipt',
    );
    // 让面板先按 pending 重建一次（计时器在重建时建立），再推进阈值。
    await tester.pump();
    await tester.pump(const Duration(seconds: 16));
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsOneWidget,
      reason: '迟迟没有受理回执时才说未确认',
    );

    // 回执迟到但确实到达：未确认让位给「正在停止」，不再要求用户核对重试。
    await tester.runAsync(() async {
      gate.complete();
      await Future<void>.delayed(Duration.zero);
    });
    await pumpClientUntil(
      tester,
      () => find.byKey(StudioDriverKeys.composerStopping).evaluate().isNotEmpty,
      'late acceptance clears unconfirmed',
    );
    expect(
      find.byKey(const ValueKey('composer-stop-unconfirmed')),
      findsNothing,
      reason: '受理后未确认标记被清除',
    );
    _expectStopping(tester);
    await _close(tester, composer);
  });

  testWidgets('Recovery 诊断在卡外，独立失败保留于详情', (tester) async {
    final composer = await _composer(tester);
    final workspaceId = composer.workspace.thread.workspaceId;
    final current = composer.graph.client.recoverySnapshot;
    final issue = StudioRecoveryIssue(
      id: 'root-recovery-diagnostic',
      scope: RecoveryIssueScope.thread,
      category: RecoveryIssueCategory.repository,
      impact: RecoveryIssueImpact.executionBlocked,
      availableActions: const [RecoveryIssueAction.retry],
      workspaceId: workspaceId,
      threadId: _threadId,
      detail: List.filled(12, 'The root worktree needs attention').join(' '),
    );
    composer.transport.emitRecovery(
      RecoveryStateSnapshot(
        revision: (current?.revision ?? 0) + 1,
        values: [issue],
      ),
    );
    final owner = composer.graph.client.drafts.composer(_threadId);
    owner.reportFailure(issue.blockedFailure());
    await _pump(tester, composer);

    final blocker = find.byKey(StudioDriverKeys.composerBlocker);
    expect(blocker, findsOneWidget);
    expect(find.textContaining(issue.detail), findsNothing);
    expect(
      tester.getRect(blocker).bottom,
      lessThan(tester.getRect(find.byType(ComposerInputFrame)).top),
    );

    owner.reportFailure(StateError('Attachment preview failed after recovery'));
    await tester.pump();
    expect(find.textContaining('Attachment preview failed'), findsNothing);
    await _openDetails(tester);
    expect(_detailsText(issue.id), findsOneWidget);
    expect(_detailsText(issue.detail), findsOneWidget);
    expect(_detailsText('Available recovery actions: Retry'), findsOneWidget);
    expect(
      _detailsText('Attachment preview failed after recovery'),
      findsOneWidget,
    );
    await _closeDetails(tester);

    for (final (message, metadata) in [
      ('Unstructured permission diagnostic', null),
      (
        'original diagnostic must remain',
        '{"kind":"recovery","issueId":"incomplete","scope":"thread",'
            '"category":"repository","impact":"executionBlocked",'
            '"detail":"partial diagnostic","availableActions":[]}',
      ),
    ]) {
      owner.reportFailure(
        StudioFailure(
          code: StudioFailureCode.permissionDenied,
          message: message,
          retryable: false,
          correlationId: 'raw-permission',
          detailsJson: metadata,
        ),
      );
      await tester.pump();
      await _openDetails(tester);
      expect(_detailsText(message), findsOneWidget);
      await _closeDetails(tester);
    }
    await _close(tester, composer);
  });

  testWidgets('工作区详情只检查当前目标，不会顺带发送草稿', (tester) async {
    final composer = await _composer(tester);
    // The recovery issue is the only send blocker in this scenario.
    await composer.publish(execution: null, continuation: null);
    expect(composer.owner.state.modelRoute?.available, isTrue);
    expect(composer.workspace.storage?.blocksContinuation ?? false, isFalse);
    await _pump(tester, composer);
    final input = find.byKey(StudioDriverKeys.composerInput);
    final submit = find.byKey(StudioDriverKeys.composerSubmit);
    final blocker = find.byKey(StudioDriverKeys.composerBlocker);
    await tester.enterText(input, 'Keep this draft');
    await pumpClientUntil(
      tester,
      () => submit.evaluate().isNotEmpty,
      'draft can send before the only blocker is installed',
    );
    final issue = StudioRecoveryIssue(
      id: 'workspace-check',
      scope: RecoveryIssueScope.thread,
      category: RecoveryIssueCategory.repository,
      impact: RecoveryIssueImpact.executionBlocked,
      availableActions: const [RecoveryIssueAction.retry],
      workspaceId: composer.workspace.thread.workspaceId,
      threadId: _threadId,
      detail: 'The worktree needs checking',
    );
    Future<void> publishIssue(StudioRecoveryIssue next) async {
      final revision =
          (composer.graph.client.recoverySnapshot?.revision ?? 0) + 1;
      composer.transport.emitRecovery(
        RecoveryStateSnapshot(revision: revision, values: [next]),
      );
      await pumpClientUntil(
        tester,
        () => composer.graph.client.recoverySnapshot?.revision == revision,
        'workspace recovery fact observed',
      );
      await tester.pump();
    }

    await publishIssue(issue);
    await pumpClientUntil(
      tester,
      () => blocker.evaluate().isNotEmpty && submit.evaluate().isEmpty,
      'composer observes the workspace blocker',
    );
    final recover = find.widgetWithText(TextButton, 'Check workspace again');
    expect(recover, findsNothing);
    await _openDetails(tester);
    expect(recover, findsOneWidget);
    await publishIssue(
      StudioRecoveryIssue(
        id: issue.id,
        scope: issue.scope,
        category: issue.category,
        impact: issue.impact,
        availableActions: issue.availableActions,
        workspaceId: issue.workspaceId,
        threadId: issue.threadId,
        detail: 'The recovery issue changed while details were open',
      ),
    );
    await tester.tap(recover);
    await tester.pumpAndSettle();
    expect(composer.transport.recoveryChecks, 0);
    expect(composer.transport.submittedInputs, isEmpty);

    await _openDetails(tester);
    await tester.tap(recover);
    await pumpClientUntil(
      tester,
      () =>
          composer.graph.client.recoverySnapshot?.values.isEmpty == true &&
          blocker.evaluate().isEmpty &&
          submit.evaluate().isNotEmpty,
      'composer projects the cleared recovery state and enables send',
    );
    expect(composer.transport.recoveryChecks, 1);
    expect(composer.transport.submittedInputs, isEmpty);
    expect(tester.widget<TextField>(input).controller!.text, 'Keep this draft');
    expect(submit, findsOneWidget);
    await _close(tester, composer);
  });

  testWidgets('同一 Recovery 事实跨来源只渲一次，独特诊断与普通文案不去重', (tester) async {
    final composer = await _composer(tester);
    await _pump(tester, composer);
    final workspaceId = composer.workspace.thread.workspaceId;
    final issue = StudioRecoveryIssue(
      id: 'shared-recovery-diagnostic',
      scope: RecoveryIssueScope.thread,
      category: RecoveryIssueCategory.repository,
      impact: RecoveryIssueImpact.executionBlocked,
      availableActions: const [RecoveryIssueAction.retry],
      workspaceId: workspaceId,
      threadId: _threadId,
      detail: 'The shared worktree diagnostic',
    );
    final distinctIssue = StudioRecoveryIssue(
      id: 'shared-recovery-diagnostic',
      scope: RecoveryIssueScope.thread,
      category: RecoveryIssueCategory.storage,
      impact: RecoveryIssueImpact.executionBlocked,
      availableActions: const [],
      workspaceId: workspaceId,
      threadId: _threadId,
      detail: 'A distinct storage diagnostic sharing the id',
    );
    const neutralLabel =
        'The last action could not be confirmed. '
        'Check the session state before retrying.';

    // 普通失败先各来一条：即使文案完全相同也不做字符串去重。
    // 顺序注意：先 stop（不依赖 continuation），再 continue；把 continuation
    // 置空的 publish 会让 continue 失败行失去归属。
    await composer.publish(execution: _running);
    await tester.pump();
    composer.transport.stopError = const StudioFailure(
      code: StudioFailureCode.busy,
      message: 'plain duplicate',
      retryable: true,
      correlationId: 'plain-stop',
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await tester.pump();
    await tester.pump();
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    composer.transport.continueError = const StudioFailure(
      code: StudioFailureCode.busy,
      message: 'plain duplicate',
      retryable: true,
      correlationId: 'plain-continue',
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    await tester.pump();
    expect(find.text(neutralLabel), findsOneWidget);
    await _openDetails(tester);
    expect(_detailsText('plain-stop'), findsOneWidget);
    expect(_detailsText('plain-continue'), findsOneWidget);
    await _closeDetails(tester);

    // continue 失败、canonical 阻塞与草稿失败随后携带同一完整 issue。
    composer.transport.continueError = issue.blockedFailure();
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    await tester.pump();
    final owner = composer.graph.client.drafts.composer(_threadId);
    owner.reportFailure(issue.blockedFailure());
    final current = composer.graph.client.recoverySnapshot;
    composer.transport.emitRecovery(
      RecoveryStateSnapshot(
        revision: (current?.revision ?? 0) + 1,
        values: [issue],
      ),
    );
    await tester.pump();
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerError), findsNothing);
    await _openDetails(tester);
    expect(
      _detailsText('shared-recovery-diagnostic'),
      findsOneWidget,
      reason: 'canonical、continue、draft 的同一 Recovery 事实只渲一次',
    );
    await _closeDetails(tester);

    // stop 失败也换成同一 issue：仍只有一行。
    await composer.publish(execution: _running, continuation: null);
    await tester.pump();
    composer.transport.stopError = issue.blockedFailure();
    await tester.tap(find.byKey(StudioDriverKeys.composerStop));
    await tester.pump();
    await tester.pump();
    await _openDetails(tester);
    expect(_detailsText('shared-recovery-diagnostic'), findsOneWidget);
    await _closeDetails(tester);

    // 同 ID 不同 category/detail/actions：独特诊断不被 id 去重。
    composer.transport.emitRecovery(
      RecoveryStateSnapshot(
        revision: (current?.revision ?? 0) + 2,
        values: [distinctIssue],
      ),
    );
    await tester.pump();
    await tester.pump();
    await _openDetails(tester);
    expect(
      _detailsText('shared-recovery-diagnostic'),
      findsNWidgets(2),
      reason: '同 ID 但完整语义不同的诊断都保留',
    );
    expect(_detailsText(issue.detail), findsOneWidget);
    expect(_detailsText(distinctIssue.detail), findsOneWidget);
    await _closeDetails(tester);
    await _close(tester, composer);
  });

  const blockedStorage = ThreadStorageStateView(
    fault: ThreadHistoryFault.writeFailed,
    resumeRequired: true,
    lastError: 'Writer could not save these events',
  );
  for (final (name, live, covered) in [
    (
      'storage',
      const LiveStatusStorageBlockedState(
        severity: LiveStorageSeverity.fault,
        detail: 'Writer could not save these events',
        storage: blockedStorage,
      ),
      true,
    ),
    ('hidden', const LiveStatusHidden(), false),
    (
      'streaming',
      const LiveStatusStreamingState(
        attemptId: 'attempt',
        itemId: 'streamed-reply',
        text: 'Answer still streaming',
      ),
      false,
    ),
  ]) {
    testWidgets('Live status $name only owns the exact blocker it renders', (
      tester,
    ) async {
      final composer = await _composer(tester);
      await composer.transport.publishWorkspace(
        composer.workspace.copyWith(storage: blockedStorage),
      );
      await _pumpSized(
        tester,
        composer,
        threadId: _threadId,
        width: 760,
        height: 500,
        live: live,
      );
      await tester.pump();
      expect(
        find.byKey(StudioDriverKeys.composerBlocker),
        covered ? findsNothing : findsOneWidget,
      );
      if (covered) {
        expect(find.text(blockedStorage.lastError!), findsOneWidget);
      }
      if (live is LiveStatusStreamingState) {
        expect(
          find.byKey(const ValueKey(('live-streaming', 'streamed-reply'))),
          findsOneWidget,
        );
      }
      await tester.enterText(
        find.byKey(StudioDriverKeys.composerInput),
        'Draft stays blocked',
      );
      await tester.pump();
      expect(
        find.byKey(const ValueKey('composer-submit-disabled')),
        findsOneWidget,
      );
      expect(composer.transport.submitCalls, 0);
      await _close(tester, composer);
    });
  }

  testWidgets('受限尺寸下三类原因同时存在不溢出且可读', (tester) async {
    tester.view.physicalSize = const Size(320, 480);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.reset);
    final composer = await _composer(tester);
    await _pumpSized(
      tester,
      composer,
      threadId: _threadId,
      width: 320,
      height: 480,
      textScale: 1.6,
    );
    // 先制造中断原因与 typed 失败。
    await composer.publish(execution: null, continuation: _continuation);
    await tester.pump();
    composer.transport.continueError = const StudioFailure(
      code: StudioFailureCode.busy,
      message: 'raw continue busy',
      retryable: true,
      correlationId: 'continue-busy-narrow',
      reason: StudioFailureReason.executionInProgress,
    );
    await tester.tap(find.byKey(StudioDriverKeys.composerContinue));
    await tester.pump();
    await tester.pump();
    final input = find.byKey(StudioDriverKeys.composerInput);
    await tester.enterText(input, 'Draft for narrow layout');
    await tester.pump();
    final field = tester.widget<TextField>(input);
    final controller = field.controller!;
    final focus = field.focusNode!;
    const selection = TextSelection.collapsed(offset: 5);
    controller.selection = selection;

    // 再叠加 canonical 阻塞。
    final route = composer.workspace.modelRoute!;
    await composer.publish(
      modelRoute: ThreadModelRouteView(
        accountId: route.accountId,
        modelId: route.modelId,
        effort: route.effort,
        revision: route.revision,
        available: false,
        unavailableReason: 'route unavailable',
      ),
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.composerBlocker),
      findsOneWidget,
      reason: '受限尺寸下 canonical 阻塞仍可读',
    );
    expect(tester.widget<TextField>(input).focusNode, same(focus));
    expect(tester.widget<TextField>(input).controller, same(controller));
    expect(focus.hasFocus, isTrue);
    expect(controller.selection, selection);
    expect(controller.text, 'Draft for narrow layout');
    expect(
      tester.getRect(find.byKey(StudioDriverKeys.composerBlocker)).bottom,
      lessThan(tester.getRect(find.byType(ComposerInputFrame)).top),
    );
    expect(find.byKey(const ValueKey('composer-failure')), findsNothing);
    expect(
      find.byKey(const ValueKey('composer-submit-disabled')),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);

    await _openDetails(tester);
    expect(_detailsText('route unavailable'), findsOneWidget);
    expect(_detailsText('raw continue busy'), findsOneWidget);
    expect(_detailsText('Stopped by the user'), findsOneWidget);
    expect(tester.takeException(), isNull);
    await _closeDetails(tester);
    await composer.publish(modelRoute: route);
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.composerBlocker), findsNothing);
    expect(tester.widget<TextField>(input).controller, same(controller));
    expect(controller.text, 'Draft for narrow layout');
    await _close(tester, composer);
  });
}
