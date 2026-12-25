import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/composer_action_button.dart';
import 'package:anywork/src/shared/conversation_composer.dart';
import 'package:anywork/src/shared/skill_completion.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  testWidgets('名称包含点号、下划线与大小写时仍按完整技能词补全', (tester) async {
    final host = await _mount(tester, skills: [_skill('Office.v2_docs')]);
    await tester.enterText(find.byType(TextField), '请使用 \$office.v2_');
    await tester.pumpAndSettle();
    expect(find.text('\$Office.v2_docs'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.text, '请使用 \$Office.v2_docs ');
    expect(host.submissions, 0);
  });

  testWidgets('窄窗大字长列表上弹，键盘移动到首尾均滚动可见', (tester) async {
    tester.view.physicalSize = const Size(320, 640);
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
    final host = await _mount(
      tester,
      textScale: 1.6,
      skills: [
        for (var i = 0; i < 40; i++)
          _skill('office-${i.toString().padLeft(2, '0')}'),
      ],
    );
    await tester.enterText(find.byType(TextField), '中文上下文 \$office-');
    await tester.pumpAndSettle();
    final options = find.byKey(SkillCompletion.optionsKey);
    expect(
      tester.getRect(options).bottom,
      lessThanOrEqualTo(tester.getTopLeft(find.byType(TextField)).dy),
    );
    expect(tester.getRect(options).width, lessThanOrEqualTo(320));
    for (var i = 0; i < 39; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pumpAndSettle();
    }
    expect(find.text('\$office-39').hitTestable(), findsOneWidget);
    for (var i = 0; i < 39; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
      await tester.pumpAndSettle();
    }
    expect(find.text('\$office-00').hitTestable(), findsOneWidget);
    await tester.tap(find.text('\$office-00').hitTestable());
    await tester.pumpAndSettle();
    expect(host.text, '中文上下文 \$office-00 ');
    expect(
      tester.widget<TextField>(find.byType(TextField)).focusNode!.hasFocus,
      isTrue,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('Tab 只替换光标技能词，保留中文上下文、后缀和焦点', (tester) async {
    final host = await _mount(tester);
    final field = find.byType(TextField);
    await tester.tap(field);
    host.controller.value = const TextEditingValue(
      text: '请使用 \$offic-old  分析资料',
      selection: TextSelection.collapsed(offset: 9),
    );
    await tester.pumpAndSettle();
    expect(find.text('\$office-docx'), findsOneWidget);
    expect(find.text('\$office-private'), findsNothing);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pumpAndSettle();
    expect(host.text, '请使用 \$office-docx  分析资料');
    expect(host.controller.selection.baseOffset, 16);
    expect(tester.widget<TextField>(field).focusNode!.hasFocus, isTrue);
    expect(host.submissions, 0);
    expect(find.text('\$office-docx'), findsNothing);
  });

  testWidgets('前缀优先、名称过滤；点击补空格且保留焦点', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byType(TextField), '整理 \$office');
    await tester.pumpAndSettle();
    final names = tester
        .widgetList<ListTile>(find.byType(ListTile))
        .map((tile) => (tile.title! as Text).data)
        .toList();
    expect(names, ['\$office-docx', '\$office-pptx', '\$my-office']);
    await tester.tap(find.text('\$office-pptx'));
    await tester.pumpAndSettle();
    expect(host.text, '整理 \$office-pptx ');
    expect(host.controller.selection.baseOffset, host.text.length);
    expect(
      tester.widget<TextField>(find.byType(TextField)).focusNode!.hasFocus,
      isTrue,
    );
    expect(host.submissions, 0);
  });

  testWidgets('方向键高亮滚动跟随，Enter 补全而不是发送', (tester) async {
    final host = await _mount(
      tester,
      skills: [
        for (var i = 0; i < 12; i++)
          _skill('office-${i.toString().padLeft(2, '0')}'),
      ],
    );
    await tester.enterText(find.byType(TextField), '中文上下文 \$office-');
    await tester.pumpAndSettle();
    for (var i = 0; i < 10; i++) {
      await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
      await tester.pumpAndSettle();
    }
    final selected = tester
        .widgetList<ListTile>(find.byType(ListTile))
        .singleWhere((tile) => tile.selected);
    expect((selected.title! as Text).data, '\$office-10');
    expect(find.text('\$office-10').hitTestable(), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowUp);
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(host.text, '中文上下文 \$office-09 ');
    expect(host.submissions, 0);
  });

  testWidgets('Esc 收起后平台 Enter 正常发送，无匹配也不拦截发送', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byType(TextField), '\$office');
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(host.submissions, 1);
    expect(host.text, '\$office');
    await tester.enterText(find.byType(TextField), '\$unknown');
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    await tester.testTextInput.receiveAction(TextInputAction.send);
    expect(host.submissions, 2);
    expect(host.text, '\$unknown');
  });

  testWidgets('Shift+Enter 仍换行；IME 组词期间不显示或补全', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byType(TextField), '\$office');
    await tester.pumpAndSettle();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.pumpAndSettle();
    expect(host.controller.text, '\$office\n');
    expect(host.submissions, 0);

    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: '中文 \$office',
        selection: TextSelection.collapsed(offset: 10),
        composing: TextRange(start: 4, end: 10),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    expect(host.controller.value.composing, const TextRange(start: 4, end: 10));
    expect(host.submissions, 0);
    tester.testTextInput.updateEditingValue(
      host.controller.value.copyWith(composing: TextRange.empty),
    );
    await tester.pumpAndSettle();
    expect(find.text('\$office-docx'), findsOneWidget);
  });

  testWidgets('工作区切换清掉旧候选；迟到目录更新与光标移动重新投影', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byType(TextField), '请用 \$office');
    await tester.pumpAndSettle();
    expect(find.text('\$office-docx'), findsOneWidget);
    host.rebuild(() {
      host.workspace = 'second';
      host.skills = [];
    });
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    expect(host.controller.text, '请用 \$office');
    host.rebuild(() => host.skills = [_skill('office-new')]);
    await tester.pumpAndSettle();
    expect(find.text('\$office-new'), findsOneWidget);
    expect(find.text('\$office-docx'), findsNothing);
    host.controller.selection = const TextSelection.collapsed(offset: 1);
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    host.controller.selection = TextSelection.collapsed(
      offset: host.text.length,
    );
    await tester.pumpAndSettle();
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pumpAndSettle();
    expect(host.text, '请用 \$office-new ');
    expect(host.submissions, 0);
  });

  testWidgets('ACP 默认不接补全，非空白边界和非折叠选区不触发', (tester) async {
    final host = await _mount(tester);
    await tester.enterText(find.byType(TextField), '中文\$office');
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    host.controller.value = const TextEditingValue(
      text: '\$office',
      selection: TextSelection(baseOffset: 1, extentOffset: 7),
    );
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    host.rebuild(() => host.workspace = null);
    await tester.pumpAndSettle();
    await tester.enterText(find.byType(TextField), '\$office');
    await tester.pumpAndSettle();
    expect(find.byType(ListTile), findsNothing);
    await tester.testTextInput.receiveAction(TextInputAction.send);
    expect(host.submissions, 1);
    expect(host.text, '\$office');
  });
}

class _Host {
  late StateSetter rebuild;
  late TextEditingController controller;
  String text = '';
  int submissions = 0;
  String? workspace = 'first';
  List<SkillSummaryView> skills = [
    _skill('my-office'),
    _skill('office-pptx'),
    _skill('office-docx'),
    _skill('office-private', userInvocable: false),
  ];
}

Future<_Host> _mount(
  WidgetTester tester, {
  List<SkillSummaryView>? skills,
  double textScale = 1,
}) async {
  final host = _Host();
  if (skills != null) host.skills = skills;
  await tester.pumpWidget(
    MaterialApp(
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context)
            .copyWith(textScaler: TextScaler.linear(textScale)),
        child: child!,
      ),
      locale: const Locale('zh'),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      home: Scaffold(
        body: Align(
          alignment: Alignment.bottomCenter,
          child: StatefulBuilder(
            builder: (context, setState) {
              host.rebuild = setState;
              return ConversationComposer(
                identity: 'draft',
                skillCompletionScope: host.workspace,
                skills: host.skills,
                text: host.text,
                inputKey: const ValueKey('skill-input'),
                onTextChanged: (text) => setState(() => host.text = text),
                onSubmit: () => host.submissions++,
                primaryAction: const ComposerActionPresentation(
                  state: ComposerActionButtonState.send,
                  tooltip: '发送',
                ),
              );
            },
          ),
        ),
      ),
    ),
  );
  host.controller = tester
      .widget<TextField>(find.byType(TextField))
      .controller!;
  return host;
}

SkillSummaryView _skill(String name, {bool userInvocable = true}) =>
    SkillSummaryView(
      name: name,
      description: '简短中文技能描述',
      source: 'project',
      providerId: 'test',
      modelInvocable: true,
      userInvocable: userInvocable,
      resourceBase: const SkillResourceBaseView(
        SkillResourceBaseKind.opaque,
        'test',
      ),
    );
