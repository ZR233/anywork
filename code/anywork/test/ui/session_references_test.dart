import 'dart:async';

import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_start_composer_view.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_composer_view.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_input_state.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/composer_input_frame.dart';
import 'package:anywork/src/features/conversation/composer/views/prompt_composer_view.dart';
import 'package:anywork/src/features/conversation/composer/view_models/composer_actions.dart';
import 'package:anywork/src/platform/dropped_file.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/session_reference_widgets.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _source = SessionReference(
  threadId: 'source-root',
  title: '发布计划',
  workspaceId: 'other-project',
);
const _field = StudioDriverKeys.composerInput;

void main() {
  for (final first in [true, false]) {
    testWidgets('ACP ${first ? "首发" : "已有会话"}支持拖放和 @，仅引用可提交', (tester) async {
      var references = <SessionReference>[];
      var text = '';
      var sends = 0;
      await tester.pumpWidget(
        MaterialApp(
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: Column(
              children: [
                const SessionReferenceDragSource(
                  reference: _source,
                  child: Text('source'),
                ),
                StatefulBuilder(
                  builder: (context, setState) {
                    void change(List<SessionReference> next) =>
                        setState(() => references = next);
                    void edit(String value) => setState(() => text = value);
                    Widget catalog(
                      String? query,
                      Widget Function(SessionReferenceOptions) builder,
                    ) => builder(
                      SessionReferenceOptions(
                        candidates: [
                          if (query != null)
                            SessionReferenceCandidate(
                              reference: _source,
                              projectName: 'Other',
                              updatedAt: DateTime.utc(2026),
                            ),
                        ],
                      ),
                    );
                    if (first) {
                      return AcpStartComposerView(
                        state: AcpStartComposerViewState(
                          workspaceId: 'workspace',
                          text: text,
                          accountId: 'acp',
                          ready: true,
                          serviceEnabled: true,
                          sessionReferences: references,
                        ),
                        onDraftChanged: edit,
                        onSubmit: () => sends++,
                        sessionCatalogBuilder: catalog,
                        onSessionReferencesChanged: change,
                      );
                    }
                    return AcpConversationComposerView(
                      state: AcpComposerViewState(
                        threadId: 'thread',
                        draftText: text,
                        canSend: true,
                        sessionReferences: references,
                      ),
                      onDraftChanged: edit,
                      onSubmit: () => sends++,
                      sessionCatalogBuilder: catalog,
                      onSessionReferencesChanged: change,
                      onInterrupt: () {},
                      onPickLocalAttachments: () async {},
                      onAddRemoteAttachment: (_) async {},
                      onRemoveAttachment: (_) async {},
                    );
                  },
                ),
              ],
            ),
          ),
        ),
      );
      final field = find.byType(TextField);
      final drag = await tester.startGesture(
        tester.getCenter(find.text('source')),
        kind: PointerDeviceKind.mouse,
      );
      await drag.moveBy(const Offset(20, 4));
      await tester.pump();
      await drag.moveTo(tester.getCenter(field));
      await tester.pump();
      await drag.up();
      await tester.pumpAndSettle();
      expect(references, [_source]);
      await tester.enterText(field, '@发布');
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      expect(text, isEmpty);
      expect(references, [_source]);
      await tester.testTextInput.receiveAction(TextInputAction.send);
      expect(sends, 1);
    });
  }

  testWidgets('真实鼠标拖入与 @ 选择产生同一结构化引用，去重且放下回焦', (tester) async {
    final host = await _mount(tester);
    await tester.showKeyboard(find.byKey(_field));
    final editable = tester.state(find.byType(EditableText));
    final sourceRect = tester.getRect(find.byKey(const ValueKey('source-row')));
    final start = Offset(sourceRect.right - 12, sourceRect.center.dy);
    final destination = tester.getCenter(find.byKey(_field));
    final drag = await tester.startGesture(
      start,
      kind: PointerDeviceKind.mouse,
    );
    await drag.moveBy(const Offset(20, 4));
    await tester.pump();
    await drag.moveTo(destination);
    await tester.pump();
    final preview = tester.getTopLeft(
      find.byKey(const ValueKey('session-reference-drag-preview')),
    );
    expect((preview - destination).distance, lessThan(30));
    final feedback = tester.widget<AnimatedContainer>(
      find.byKey(const ValueKey('session-reference-target-feedback')),
    );
    expect(
      ((feedback.foregroundDecoration as BoxDecoration).border! as Border)
          .top
          .color,
      Theme.of(tester.element(find.byKey(_field))).colorScheme.primary,
    );
    expect(
      tester
          .widget<ComposerInputFrame>(find.byType(ComposerInputFrame))
          .referenceDragging,
      isTrue,
    );
    expect(host.references, isEmpty); // Hover never grants permission.
    await drag.up();
    await tester.pumpAndSettle();
    expect(host.references, [_source]);
    expect(tester.state(find.byType(EditableText)), same(editable));
    expect(
      tester
          .widget<ComposerInputFrame>(find.byType(ComposerInputFrame))
          .referenceDropRevision,
      1,
    );
    expect(
      tester.widget<TextField>(find.byKey(_field)).focusNode!.hasFocus,
      isTrue,
    );
    expect(host.opened, 0); // Drag never opens or moves the source.

    await tester.enterText(find.byKey(_field), '@');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.references, [_source]);
    expect(host.text, '');
    expect(host.referenceUpdates, 1);
    expect(host.sent, 0);

    await tester.tap(find.byTooltip('Remove session reference'));
    await tester.pumpAndSettle();
    expect(host.references, isEmpty);
    expect(tester.state(find.byType(EditableText)), same(editable));
    expect(host.text, '');
    await tester.enterText(find.byKey(_field), '@发布');
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byKey(const ValueKey('session-reference-options')),
        matching: find.text('发布计划'),
      ),
    );
    await tester.pumpAndSettle();
    expect(host.references, [_source]);
    expect(host.text, '');
  });

  testWidgets('拖离、取消与禁用落点不修改引用，触控必须长按', (tester) async {
    final host = await _mount(tester);
    final source = find.byKey(const ValueKey('source-row'));
    await tester.drag(
      source,
      tester.getCenter(find.byKey(_field)) - tester.getCenter(source),
    );
    await tester.pumpAndSettle();
    expect(host.references, isEmpty);
    final drag = await tester.startGesture(tester.getCenter(source));
    await tester.pump(kLongPressTimeout + const Duration(milliseconds: 20));
    await drag.moveTo(tester.getCenter(find.byKey(_field)));
    await tester.pump();
    expect(
      tester
          .widget<ComposerInputFrame>(find.byType(ComposerInputFrame))
          .referenceDragging,
      isTrue,
    );
    await drag.moveTo(const Offset(790, 10));
    await tester.pump();
    expect(
      tester
          .widget<ComposerInputFrame>(find.byType(ComposerInputFrame))
          .referenceDragging,
      isFalse,
    );
    await drag.cancel();
    await tester.pumpAndSettle();
    expect(host.references, isEmpty);
    expect(host.referenceUpdates, 0);
    expect(
      tester
          .widget<ComposerInputFrame>(find.byType(ComposerInputFrame))
          .referenceDropRevision,
      0,
    );
    expect(
      find.byKey(const ValueKey('session-reference-drag-preview')),
      findsNothing,
    );

    host.changeEnabled(false);
    await tester.pump();
    final rejected = await tester.startGesture(tester.getCenter(source));
    await tester.pump(kLongPressTimeout + const Duration(milliseconds: 20));
    await rejected.moveTo(tester.getCenter(find.byKey(_field)));
    await tester.pump();
    expect(
      tester
          .widget<ComposerInputFrame>(find.byType(ComposerInputFrame))
          .referenceDragging,
      isFalse,
    );
    await rejected.up();
    await tester.pumpAndSettle();
    expect(host.references, isEmpty);
  });

  testWidgets('补全只消费光标触发词，保留周围正文、邮箱与 IME', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byKey(_field), '请参考 @发布 后面的正文');
    final controller = tester.widget<TextField>(find.byKey(_field)).controller!;
    controller.selection = const TextSelection.collapsed(offset: 7);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.text, '请参考  后面的正文');
    expect(controller.selection.baseOffset, 4);
    expect(host.references, [_source]);

    await tester.enterText(find.byKey(_field), 'person@example.com');
    await tester.pumpAndSettle();
    expect(
      find.byKey(const ValueKey('session-reference-options')),
      findsNothing,
    );
    controller.value = const TextEditingValue(
      text: '@发布',
      selection: TextSelection.collapsed(offset: 3),
      composing: TextRange(start: 1, end: 3),
    );
    await tester.pumpAndSettle();
    expect(
      find.byKey(const ValueKey('session-reference-options')),
      findsNothing,
    );
    expect(host.references, [_source]);
  });

  testWidgets('Escape、失焦和切换目标撤销补全，保留原 Enter 发送', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byKey(_field), '@');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(
      find.byKey(const ValueKey('session-reference-options')),
      findsNothing,
    );
    expect(host.references, isEmpty);

    await tester.enterText(find.byKey(_field), '@发布');
    await tester.pumpAndSettle();
    host.changeScope('another-workspace');
    await tester.pumpAndSettle();
    expect(
      find.byKey(const ValueKey('session-reference-options')),
      findsNothing,
    );
    expect(host.references, isEmpty);

    await tester.enterText(find.byKey(_field), '@计划');
    await tester.pumpAndSettle();
    tester.widget<TextField>(find.byKey(_field)).focusNode!.unfocus();
    await tester.pumpAndSettle();
    expect(
      find.byKey(const ValueKey('session-reference-options')),
      findsNothing,
    );
    await tester.showKeyboard(find.byKey(_field));
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pumpAndSettle();
    expect(host.sent, 1);
    expect(host.references, isEmpty);
  });

  testWidgets('只有引用也可发送，满额不吞触发词且窄窗大字不挤掉编辑器', (tester) async {
    tester.view.physicalSize = const Size(320, 640);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final host = await _mount(tester, scale: 1.8);
    host.replaceReferences([
      for (var i = 0; i < 16; i++)
        SessionReference(
          threadId: 'root-$i',
          title: '长标题的会话引用仍然需要保留输入空间 $i',
          workspaceId: 'project',
        ),
    ]);
    await tester.pumpAndSettle();
    final input = ComposerInputState(
      composer: ComposerThreadState.idle(sessionReferences: host.references),
      enabled: true,
      nowMs: 0,
    );
    expect(input.enterSubmits, isTrue);
    expect(tester.getSize(find.byKey(_field)).height, greaterThan(40));
    await tester.enterText(find.byKey(_field), '@');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.references.length, 16);
    expect(host.text, '@');
    expect(tester.takeException(), isNull);
  });

  testWidgets('落入只播放新标签，正文更新和项目标签刷新不重播旧标签', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byKey(_field), '@');
    await tester.pumpAndSettle();
    final editable = tester.state(find.byType(EditableText));
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    final chip = find.byKey(const ValueKey('session-reference-source-root'));
    final entrance = find
        .ancestor(
          of: chip,
          matching: find.byType(TweenAnimationBuilder<double>),
        )
        .first;
    final entranceState = tester.state(entrance);
    final enteringOpacity = find
        .ancestor(of: chip, matching: find.byType(Opacity))
        .first;
    expect(tester.widget<Opacity>(enteringOpacity).opacity, 0);
    await tester.pump(const Duration(milliseconds: 60));
    expect(tester.widget<Opacity>(enteringOpacity).opacity, greaterThan(0));
    expect(tester.widget<Opacity>(enteringOpacity).opacity, lessThan(1));
    await tester.pumpAndSettle();
    final firstOpacity = find
        .ancestor(of: chip, matching: find.byType(Opacity))
        .first;
    expect(tester.widget<Opacity>(firstOpacity).opacity, 1);
    await tester.enterText(find.byKey(_field), '继续编辑');
    await tester.pump();
    expect(tester.state(entrance), same(entranceState));
    expect(tester.widget<Opacity>(firstOpacity).opacity, 1);
    expect(tester.state(find.byType(EditableText)), same(editable));
    host.renameProject();
    await tester.pump();
    expect(tester.state(entrance), same(entranceState));
    expect(tester.widget<Opacity>(firstOpacity).opacity, 1);
    expect(find.byTooltip('发布计划 · Design renamed'), findsOneWidget);
    expect(host.references, [_source]);
  });

  testWidgets('减少动效直接显示落点与新标签，不延迟编辑或移除', (tester) async {
    final host = await _mount(tester, reduced: true);
    final source = tester.getCenter(find.byKey(const ValueKey('source-row')));
    final drag = await tester.startGesture(
      source,
      kind: PointerDeviceKind.mouse,
    );
    await drag.moveTo(tester.getCenter(find.byKey(_field)));
    await tester.pump();
    expect(
      tester
          .widget<TweenAnimationBuilder<double>>(
            find.byKey(const ValueKey('session-reference-lift')),
          )
          .duration,
      Duration.zero,
    );
    expect(
      tester
          .widget<AnimatedContainer>(
            find.byKey(const ValueKey('session-reference-target-feedback')),
          )
          .duration,
      Duration.zero,
    );
    await drag.up();
    await tester.pump();
    final chip = find.byKey(const ValueKey('session-reference-source-root'));
    final entrance = find
        .ancestor(
          of: chip,
          matching: find.byType(TweenAnimationBuilder<double>),
        )
        .first;
    expect(
      tester.widget<TweenAnimationBuilder<double>>(entrance).duration,
      Duration.zero,
    );
    expect(
      tester
          .widget<Opacity>(
            find.ancestor(of: chip, matching: find.byType(Opacity)).first,
          )
          .opacity,
      1,
    );
    await tester.tap(find.byTooltip('Remove session reference'));
    await tester.pump();
    expect(host.references, isEmpty);
    expect(chip, findsNothing);
  });

  testWidgets('同名标签显示项目，打开和移除始终使用各自来源身份', (tester) async {
    const twin = SessionReference(
      threadId: 'same-title-other-root',
      title: '发布计划',
      workspaceId: 'project',
    );
    final opened = <SessionReference>[];
    final removed = <SessionReference>[];
    await tester.pumpWidget(
      _app(
        SessionReferenceRail(
          references: const [_source, twin],
          projectNames: const {'other-project': 'Design', 'project': 'anywork'},
          onOpen: opened.add,
          onRemove: removed.add,
        ),
      ),
    );
    expect(find.text('发布计划 · Design'), findsOneWidget);
    expect(find.text('发布计划 · anywork'), findsOneWidget);
    await tester.tap(find.text('发布计划 · anywork'));
    await tester.pump();
    expect(opened, [twin]);
    final firstChip = find.byKey(
      const ValueKey('session-reference-source-root'),
    );
    await tester.tap(
      find.descendant(
        of: firstChip,
        matching: find.byTooltip('Remove session reference'),
      ),
    );
    await tester.pump();
    expect(removed, [_source]);
    expect(opened, [twin]);
  });

  testWidgets('历史标签和减少动效在增删与换行时不创建布局动画', (tester) async {
    for (final reduced in [false, true]) {
      var references = const <SessionReference>[_source];
      var width = 300.0;
      late StateSetter rebuild;
      await tester.pumpWidget(
        _app(
          StatefulBuilder(
            builder: (context, setState) {
              rebuild = setState;
              return Align(
                alignment: Alignment.topLeft,
                child: SizedBox(
                  width: width,
                  child: SessionReferenceRail(
                    references: references,
                    projectNames: const {'other-project': 'Design'},
                  ),
                ),
              );
            },
          ),
          reduced: reduced,
        ),
      );
      expect(find.byType(AnimatedSize), findsNothing);
      rebuild(() {
        width = 180;
        references = [
          _source,
          const SessionReference(
            threadId: 'second-history',
            title: '历史中的第二个引用',
            workspaceId: 'other-project',
          ),
        ];
      });
      await tester.pump();
      expect(find.byType(AnimatedSize), findsNothing);
      expect(
        find.byKey(const ValueKey('session-reference-second-history')),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
      rebuild(() => references = []);
      await tester.pump();
      expect(find.byType(InputChip), findsNothing);
      expect(tester.takeException(), isNull);
    }
  });

  testWidgets('同项目同标题以稳定且无冲突的短标识区分，重排不换来源', (tester) async {
    const first = SessionReference(
      threadId: 'alpha-123456',
      title: '发布计划',
      workspaceId: 'project',
    );
    const second = SessionReference(
      threadId: 'bravo-123456',
      title: '发布计划',
      workspaceId: 'project',
    );
    var references = const [first, second];
    final opened = <SessionReference>[];
    final removed = <SessionReference>[];
    late StateSetter rebuild;
    await tester.pumpWidget(
      _app(
        StatefulBuilder(
          builder: (context, setState) {
            rebuild = setState;
            return SessionReferenceRail(
              references: references,
              projectNames: const {'project': 'anywork'},
              onOpen: opened.add,
              onRemove: removed.add,
            );
          },
        ),
      ),
    );
    const firstLabel = '发布计划 · anywork · #a-123456';
    const secondLabel = '发布计划 · anywork · #o-123456';
    expect(find.text(firstLabel), findsOneWidget);
    expect(find.text(secondLabel), findsOneWidget);
    expect(find.byTooltip(firstLabel), findsOneWidget);
    expect(find.byTooltip(secondLabel), findsOneWidget);
    rebuild(() => references = const [second, first]);
    await tester.pump();
    expect(find.text(firstLabel), findsOneWidget);
    expect(find.text(secondLabel), findsOneWidget);
    await tester.tap(find.text(secondLabel));
    expect(opened, [second]);
    await tester.tap(
      find.descendant(
        of: find.byKey(const ValueKey('session-reference-alpha-123456')),
        matching: find.byTooltip('Remove session reference'),
      ),
    );
    expect(removed, [first]);
    expect(tester.takeException(), isNull);
  });

  testWidgets(r'$ 与 @ 共用选择键位但从不互相授权', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byKey(_field), r'$off');
    await tester.pumpAndSettle();
    expect(find.text(r'$office-docx'), findsOneWidget);
    expect(
      find.byKey(const ValueKey('session-reference-options')),
      findsNothing,
    );
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.text, r'$office-docx ');
    expect(host.references, isEmpty);
    await tester.enterText(find.byKey(_field), r'$office-docx @');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.text, r'$office-docx ');
    expect(host.references, [_source]);
    expect(host.sent, 0);
  });

  testWidgets('消息标签只在明确点击时打开来源或再次引用', (tester) async {
    final opened = <SessionReference>[];
    final referenced = <SessionReference>[];
    await tester.pumpWidget(
      _app(
        SessionReferenceRail(
          references: const [_source],
          onOpen: opened.add,
          onReference: referenced.add,
        ),
      ),
    );
    expect(opened, isEmpty);
    expect(referenced, isEmpty);
    await tester.tap(find.text('发布计划'));
    await tester.pump();
    expect(opened, [_source]);
    expect(referenced, isEmpty);
    await tester.tap(find.byTooltip('Reference again'));
    await tester.pump();
    expect(referenced, [_source]);
  });
}

Future<_HostState> _mount(
  WidgetTester tester, {
  double scale = 1,
  bool reduced = false,
}) async {
  final key = GlobalKey<_HostState>();
  await tester.pumpWidget(
    _app(
      _Host(key: key),
      scale: scale,
      reduced: reduced,
    ),
  );
  await tester.pumpAndSettle();
  return key.currentState!;
}

Widget _app(Widget child, {double scale = 1, bool reduced = false}) =>
    MaterialApp(
      locale: const Locale('en'),
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context).copyWith(
          textScaler: TextScaler.linear(scale),
          disableAnimations: reduced,
        ),
        child: child!,
      ),
      home: Scaffold(body: child),
    );

class _Host extends StatefulWidget {
  const _Host({super.key});
  @override
  State<_Host> createState() => _HostState();
}

class _HostState extends State<_Host> implements ComposerActions {
  List<SessionReference> references = [];
  String text = '';
  String scope = 'workspace';
  bool enabled = true;
  int sent = 0;
  int opened = 0;
  int referenceUpdates = 0;
  Map<String, String> projectNames = {
    'other-project': 'Design',
    'project': 'anywork',
  };
  void renameProject() => setState(
    () => projectNames = {...projectNames, 'other-project': 'Design renamed'},
  );

  void changeEnabled(bool value) => setState(() => enabled = value);
  void changeScope(String value) => setState(() => scope = value);
  void replaceReferences(List<SessionReference> value) =>
      setState(() => references = value);
  @override
  void updateSessionReferences(List<SessionReference> value) => setState(() {
    referenceUpdates++;
    references = value;
  });
  @override
  void updateText(String value) => setState(() => text = value);
  @override
  void submit() => sent++;
  @override
  void cancelPreparation() {}
  @override
  void stop(String expectedExecutionId) {}
  @override
  void continueConversation() {}
  @override
  Future<void> removeAttachment(String draftId) async {}
  @override
  void addUrl(String url) {}
  @override
  void pickAttachments(bool Function() isCurrent) {}
  @override
  Future<void> dropAttachments(
    List<DroppedFileTransfer> files,
    bool Function() isCurrent,
  ) async {}
  @override
  void paste(ComposerTextPaste textPaste) {
    unawaited(textPaste.invoke());
  }

  @override
  Widget build(BuildContext context) => Column(
    children: [
      SessionReferenceDragSource(
        reference: _source,
        child: ListTile(
          key: const ValueKey('source-row'),
          title: const Text('发布计划'),
          onTap: () => opened++,
        ),
      ),
      const Spacer(),
      PromptComposerView(
        targetKey: 'target-root',
        receiverThreadId: 'target-root',
        referenceProjectNames: projectNames,
        state: ComposerInputState(
          composer: ComposerThreadState.idle(
            draft: text,
            sessionReferences: references,
          ),
          enabled: enabled,
          nowMs: 0,
        ),
        actions: this,
        skillCompletionScope: scope,
        skills: const [
          SkillSummaryView(
            name: 'office-docx',
            description: 'Document skill',
            source: 'project',
            providerId: 'test',
            modelInvocable: true,
            userInvocable: true,
            resourceBase: SkillResourceBaseView(
              SkillResourceBaseKind.opaque,
              'test',
            ),
          ),
        ],
        sessionCatalogBuilder: (query, builder) => builder(
          SessionReferenceOptions(
            candidates: query == null
                ? []
                : [
                    SessionReferenceCandidate(
                      reference: _source,
                      projectName: 'Other project',
                      updatedAt: DateTime.utc(2026, 5, 10),
                    ),
                  ],
          ),
        ),
      ),
    ],
  );
}
