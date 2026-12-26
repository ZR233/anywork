import 'dart:async';

import 'package:anywork/src/shared/composer_configuration_bar.dart';

import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_workspace_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_session_view_model.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/acp_business_port.dart';
import 'acp_components_support.dart';

// Workspace interaction uses the production Client and widgets; external ACP frames are controlled.
void main() {
  WidgetController.hitTestWarningShouldBeFatal = true;

  testWidgets('ACP 工作区配置、权限和后台会话共享原 owner，中断等待完成事件', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 900);
    addTearDown(tester.view.resetDevicePixelRatio);
    addTearDown(tester.view.resetPhysicalSize);
    AcpSessionConfigOptionView select({
      required bool grouped,
      bool changed = false,
    }) {
      final values = [
        AcpSelectOptionView(
          value: AcpConfigValueId(grouped ? 'group/raw:1' : 'flat/raw:1'),
          name: grouped ? '标准深度' : '标准质量',
        ),
        AcpSelectOptionView(
          value: AcpConfigValueId(grouped ? 'group/raw:2' : 'flat/raw:2'),
          name: grouped ? '深入分析' : '请求高质量',
        ),
      ];
      return AcpSessionConfigOptionView(
        id: AcpConfigId(grouped ? 'vendor/grouped' : 'vendor/select'),
        name: grouped ? '分析深度' : '回答质量',
        kind: AcpSelectConfigView(
          currentValue: values[changed ? 1 : 0].value,
          options: grouped
              ? AcpGroupedOptionsView([
                  AcpSelectGroupView(
                    group: const AcpConfigGroupId('server/group'),
                    name: '服务端分组',
                    options: values,
                  ),
                ])
              : AcpUngroupedOptionsView(values),
        ),
      );
    }

    List<AcpSessionConfigOptionView> options({
      bool groupedChanged = false,
      bool booleanChanged = false,
    }) => [
      select(grouped: false),
      select(grouped: true, changed: groupedChanged),
      if (!booleanChanged)
        acpBooleanFixture
      else
        AcpSessionConfigOptionView(
          id: acpBooleanFixture.id,
          name: acpBooleanFixture.name,
          description: acpBooleanFixture.description,
          category: acpBooleanFixture.category,
          kind: const AcpBooleanConfigView(currentValue: true),
        ),
    ];

    final harness = await AcpComponentHarness.create(
      options: options(),
      updates: [
        AcpPlanView(
          entries: const [
            AcpPlanEntryView(
              content: '核验服务端动态配置与权限停靠交互',
              priority: AcpPlanPriorityView.high,
              status: AcpPlanStatusView.inProgress,
            ),
            AcpPlanEntryView(
              content: '验证切换线程时后台流式内容持续归约',
              priority: AcpPlanPriorityView.medium,
              status: AcpPlanStatusView.pending,
            ),
          ],
        ),
      ],
    );
    final run = AcpRunIdView(
      instance: BigInt.from(19),
      sequence: BigInt.from(7),
    );
    harness.port.run = run;
    final gates = <Completer<void>>[];
    ControlledAcpObservation? otherSource;
    addTearDown(() async {
      for (final gate in gates) {
        if (!gate.isCompleted) gate.complete();
      }
      final admission = harness.port.promptResult;
      if (admission != null && !admission.isCompleted) {
        admission.complete(run);
      }
      await tester.pumpWidget(const SizedBox.shrink());
      await harness.close(tester);
      expect(harness.source.closeSignals, greaterThanOrEqualTo(1));
      expect(harness.source.closes, 1);
      if (otherSource case final source?) {
        expect(source.closeSignals, greaterThanOrEqualTo(1));
        expect(source.closes, 1);
      }
      expect(tester.takeException(), isNull);
      debugPrint(
        'ACP workspace cleanup: Client complete; observations closed; '
        'Flutter production widgets unmounted',
      );
    });

    Future<void> showPage(String threadId, {bool settle = true}) async {
      await tester.pumpWidget(
        harness.scope(
          AcpWorkspaceConnector(key: ValueKey(threadId), threadId: threadId),
        ),
      );
      if (settle) {
        await tester.pumpAndSettle();
      } else {
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 250));
      }
      expect(tester.takeException(), isNull);
    }

    await showPage('thread');
    expect(find.byType(TextField).hitTestable(), findsOneWidget);
    await tester.enterText(find.byType(TextField), 'ACP 消息');
    await tester.pumpAndSettle();
    final draft = harness.client.drafts.composer('thread');
    expect(draft.state.draft, 'ACP 消息');

    Finder configControl(bool grouped) => find.byKey(
      ValueKey(
        AcpViewKeyValues.configControl(
          grouped ? 'vendor/grouped' : 'vendor/select',
        ),
      ),
    );
    Finder selectAnchorButton(bool grouped) => configControl(grouped);
    Finder booleanPill() => find.byKey(
      ValueKey(AcpViewKeyValues.configControl(acpBooleanFixture.id.value)),
    );
    Finder primaryAction() =>
        find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread')));
    IconButton sendButton() => tester.widget<IconButton>(primaryAction());
    Future<void> flushUi() async {
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 50));
    }

    Future<void> configure({
      bool? grouped,
      required List<AcpSessionConfigOptionView> canonical,
      required String retainedDraft,
    }) async {
      final gate = Completer<void>();
      gates.add(gate);
      harness.port.configureResult = gate;
      await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
      await tester.pumpAndSettle();
      if (grouped == null) {
        await tester.tap(booleanPill());
      } else {
        await tester.tap(selectAnchorButton(grouped));
        await tester.pumpAndSettle();
        if (grouped) {
          await tester.tap(find.text('服务端分组'));
          await tester.pumpAndSettle();
        }
        await tester.tap(
          find.byKey(
            ValueKey(
              AcpViewKeyValues.configChoice(
                grouped ? 'vendor/grouped' : 'vendor/select',
                grouped ? 'group/raw:2' : 'flat/raw:2',
              ),
            ),
          ),
        );
      }
      await flushUi();
      expect(harness.owner.state.configPending, isTrue);
      expect(sendButton().onPressed, isNull);
      // Tapping a disabled production button must not reach the port.
      final promptCountBeforeConfigLock = harness.port.calls
          .where((call) => call.$1 == 'prompt')
          .length;
      await tester.tap(primaryAction());
      await flushUi();
      expect(
        harness.port.calls.where((call) => call.$1 == 'prompt'),
        hasLength(promptCountBeforeConfigLock),
      );
      final request = harness.port.calls.last.$2 as AcpConfigureRequestView;
      expect(request.target, same(harness.owner.state.target));
      expect(
        request.configId,
        grouped == null
            ? acpBooleanFixture.id
            : AcpConfigId(grouped ? 'vendor/grouped' : 'vendor/select'),
      );
      if (grouped == null) {
        expect((request.value as AcpBooleanConfigValueView).value, isTrue);
      } else {
        expect(
          (request.value as AcpSelectConfigValueView).value,
          AcpConfigValueId(grouped ? 'group/raw:2' : 'flat/raw:2'),
        );
      }
      gate.complete();
      await flushUi();
      expect(harness.owner.state.configPending, isTrue);
      expect(sendButton().onPressed, isNull);
      harness.emit(
        AcpConfiguredEventView(
          AcpConfiguredResponseView(configOptions: canonical),
        ),
      );
      await tester.pumpAndSettle();
      expect(harness.owner.state.configPending, isFalse);
      expect(sendButton().onPressed, isNotNull);
      expect(draft.state.draft, retainedDraft);
    }

    await configure(
      grouped: false,
      canonical: options(),
      retainedDraft: 'ACP 消息',
    );
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    expect(find.textContaining('标准质量'), findsOneWidget);
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    await configure(
      grouped: true,
      canonical: options(groupedChanged: true),
      retainedDraft: 'ACP 消息',
    );
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    expect(find.textContaining('深入分析'), findsOneWidget);
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    await configure(
      canonical: options(groupedChanged: true),
      retainedDraft: 'ACP 消息',
    );
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<CheckboxMenuButton>(
            find.descendant(
              of: booleanPill(),
              matching: find.byType(CheckboxMenuButton),
            ),
          )
          .onChanged,
      isNotNull,
    );
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    expect(
      harness.port.calls.where((call) => call.$1 == 'configure'),
      hasLength(3),
    );

    // Keep admission in flight across a second explicit send intent.
    final admission = Completer<AcpRunIdView>();
    harness.port.promptResult = admission;
    await tester.tap(primaryAction());
    await flushUi();
    expect(sendButton().onPressed, isNotNull);
    expect(sendButton().tooltip, '取消发送准备');
    await tester.showKeyboard(find.byType(TextField));
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await flushUi();
    final prompts = harness.port.calls.where(
      (call) => call.$1 == 'submitComposer',
    );
    expect(prompts, hasLength(1));
    expect(
      harness.port.calls.where(
        (call) => call.$1 == 'cancelComposer' || call.$1 == 'interrupt',
      ),
      isEmpty,
    );
    final prompt = prompts.single.$2 as AcpComposerRequest;
    expect(prompt.target, same(harness.owner.state.target));
    expect(prompt.text, 'ACP 消息');
    admission.complete(run);
    harness.emit(
      AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.running,
        promptRun: run,
        parkedRun: null,
        detail: null,
      )),
    );
    await flushUi();
    expect(draft.state.draft, isEmpty);
    expect(draft.state.submissionRevision, greaterThan(0));
    expect(harness.owner.state.activeRun, run);

    // Configuration is locked during generation; no command may be emitted.
    final configureCountBeforeRun = harness.port.calls
        .where((call) => call.$1 == 'configure')
        .length;
    expect(harness.owner.state.activeRun, run);
    expect(harness.owner.state.sendPending, isFalse);
    expect(harness.owner.state.configPending, isFalse);
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await flushUi();
    expect(
      tester
          .widget<CheckboxMenuButton>(
            find.descendant(
              of: booleanPill(),
              matching: find.byType(CheckboxMenuButton),
            ),
          )
          .onChanged,
      isNull,
    );
    await tester.tap(booleanPill());
    await flushUi();
    expect(
      harness.port.calls.where((call) => call.$1 == 'configure'),
      hasLength(configureCountBeforeRun),
    );
    expect(prompts, hasLength(1));
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await flushUi();
    debugPrint('ACP configuration locked while generation is active');

    const permissions = [
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('allow/server-once'),
        name: '仅此次允许',
        kind: AcpPermissionOptionKindView.allowOnce,
      ),
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('allow/server-always'),
        name: '总是允许',
        kind: AcpPermissionOptionKindView.allowAlways,
      ),
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('deny/server-once'),
        name: '仅此次拒绝',
        kind: AcpPermissionOptionKindView.rejectOnce,
      ),
      AcpPermissionOptionView(
        optionId: AcpPermissionOptionId('deny/server-always'),
        name: '总是拒绝',
        kind: AcpPermissionOptionKindView.rejectAlways,
      ),
    ];
    for (var index = 0; index < permissions.length; index++) {
      final id = AcpPermissionIdView(
        instance: run.instance,
        sequence: BigInt.from(index + 30),
      );
      final idKey = '${id.instance}:${id.sequence}';
      harness.emit(
        AcpPermissionEventView(
          id: id,
          request: AcpPermissionRequestView(
            sessionId: acpRemoteFixture,
            toolCall: AcpToolCallUpdateView(
              toolCallId: const AcpToolCallId('native/read'),
              fields: AcpToolCallUpdateFieldsView(
                title: '更新 src/features/conversation/acp/acp_views.dart',
                kind: AcpToolKindView.edit,
                locations: const [
                  AcpToolCallLocationView(
                    path: 'src/features/conversation/acp/acp_views.dart',
                    line: 1,
                  ),
                ],
                content: const [
                  AcpToolDiffView(
                    path: 'src/features/conversation/acp/acp_views.dart',
                    oldText: "export 'views/acp_conversation_content.dart';",
                    newText:
                        "export 'state/acp_view_state.dart';\n"
                        "export 'views/acp_conversation_content_view.dart';",
                  ),
                ],
              ),
            ),
            options: permissions,
          ),
        ),
      );
      await flushUi();
      for (final option in permissions) {
        expect(find.text(option.name), findsOneWidget);
      }
      final option = permissions[index];
      final button = find.byKey(
        ValueKey(
          AcpViewKeyValues.permissionOption(idKey, option.optionId.value),
        ),
      );
      await tester.ensureVisible(button);
      await tester.tap(button);
      await flushUi();
      final answer =
          harness.port.calls.last.$2 as AcpPermissionAnswerRequestView;
      expect(answer.permissionId, same(id));
      expect(answer.optionId, option.optionId);
      expect(answer.target, same(harness.owner.state.target));
      expect(harness.owner.state.pendingPermissions, isEmpty);
    }
    expect(
      harness.port.calls.where((call) => call.$1 == 'answerPermission'),
      hasLength(4),
    );

    harness.entry(acpTextEntry(0, 'ACP 消息', kind: AcpEntryKindView.user));
    harness.entry(
      acpTextEntry(1, '正在梳理会话生命周期与配置回执顺序…', kind: AcpEntryKindView.thought),
    );
    harness.entry(
      AcpToolEntryChangeView(
        index: 2,
        call: AcpToolCallView(
          toolCallId: const AcpToolCallId('tool-read-1'),
          title: '读取设计文档 19-studio-ui.md',
          kind: AcpToolKindView.read,
          status: AcpToolCallStatusView.completed,
          locations: const [
            AcpToolCallLocationView(path: 'design/19-studio-ui.md', line: 271),
          ],
        ),
      ),
    );
    harness.entry(acpTextEntry(3, '流式回复'));
    await flushUi();
    await tester.enterText(find.byType(TextField), '下一条草稿');
    await flushUi();
    expect(find.text('流式回复'), findsOneWidget);

    // A -> B -> A replaces the real component subtree, allowing autoDispose
    // display watches to release; the Client owner must keep consuming A.
    final sourceB = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: AcpSessionTargetView(
          sessionId: 'session',
          agentId: 'agent-b',
          threadId: 'thread-b',
          instance: BigInt.from(20),
        ),
        hasObservation: true,
      ),
      AcpEventFrameView(
        AcpReadyEventView(
          AcpNewSessionResponseView(
            sessionId: const AcpRemoteSessionId('remote-b'),
          ),
        ),
      ),
      const AcpSettledFrameView(AcpSuccessView<void>(null)),
    ]);
    otherSource = sourceB;
    harness.port.sources.add(sourceB);
    final ownerB = await harness.client.acpSessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.one,
        workspaceId: 'workspace',
        threadId: 'thread-b',
        intent: const AcpLoadIntentView(AcpRemoteSessionId('remote-b')),
      ),
    );
    await showPage('thread-b');
    expect(find.text('流式回复'), findsNothing);
    harness.entry(acpTextEntry(3, '，后台继续'));
    await tester.pumpAndSettle();
    expect(harness.source.closeSignals, 0);
    expect(ownerB.state.activeRun, isNull);
    await showPage('thread', settle: false);
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AcpConversationContentView)),
    );
    expect(
      await container.read(acpConversationOwnerProvider('thread').future),
      same(harness.owner),
    );
    expect(find.text('流式回复，后台继续'), findsOneWidget);
    expect(
      tester.widget<TextField>(find.byType(TextField)).controller!.text,
      '下一条草稿',
    );
    expect(harness.client.drafts.composer('thread'), same(draft));
    expect(harness.port.calls.where((call) => call.$1 == 'open'), hasLength(2));
    expect(prompts, hasLength(1));

    expect(find.text('中断'), findsNothing);
    expect(find.byTooltip('发送并继续'), findsOneWidget);
    await tester.enterText(find.byType(TextField), '');
    await flushUi();
    expect(find.byTooltip('中断'), findsOneWidget);
    await tester.tap(primaryAction());
    await flushUi();
    final interrupt = harness.port.calls.last.$2 as AcpInterruptRequestView;
    expect(interrupt.target, same(harness.owner.state.target));
    expect(interrupt.run, run);
    expect(harness.owner.state.activeRun, run);
    harness.emit(
      AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.stopping,
        promptRun: run,
        parkedRun: null,
        detail: null,
      )),
    );
    await tester.enterText(find.byType(TextField), '下一条草稿');
    harness.emit(
      AcpCompletedEventView(
        AcpCompletedRunView(
          run: run,
          completionSequence: BigInt.one,
          result: const AcpSuccessView(
            AcpPromptResponseView(stopReason: AcpStopReasonView.cancelled),
          ),
          summary: 'cancelled',
          truncated: false,
          localStop: AcpLocalStopView.user,
        ),
      ),
    );
    await flushUi();
    expect(harness.owner.state.activeRun, isNull);
    expect(harness.owner.state.stoppingRun, run);
    expect(find.byTooltip('中断'), findsNothing);
    expect(sendButton().onPressed, isNotNull);
    expect(draft.state.draft, '下一条草稿');
    expect(prompts, hasLength(1));
    expect(
      harness.port.calls.where((call) => call.$1 == 'interrupt'),
      hasLength(1),
    );
    harness.emit(
      const AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.cancelled,
        promptRun: null,
        parkedRun: null,
        detail: null,
      )),
    );
    harness.emit(AcpRunStoppingEventView(run, false));
    await flushUi();
    expect(harness.owner.state.stoppingRun, isNull);
    await configure(
      canonical: options(groupedChanged: true, booleanChanged: true),
      retainedDraft: '下一条草稿',
    );
    expect(harness.owner.state.activeRun, isNull);
    expect(
      harness.port.calls.where((call) => call.$1 == 'configure'),
      hasLength(4),
    );
    await tester.tap(find.byKey(ComposerConfigurationBar.moreKey));
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<CheckboxMenuButton>(
            find.descendant(
              of: booleanPill(),
              matching: find.byType(CheckboxMenuButton),
            ),
          )
          .value,
      isTrue,
    );
    expect(tester.takeException(), isNull);
  });
}
