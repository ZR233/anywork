import 'dart:convert';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/plan_history_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_feed_body_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_feed_projection.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_markdown.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/chat_fixtures.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  Future<void> pumpReceipt(
    WidgetTester tester,
    ChatItemPresentation item, {
    double width = 600,
    Widget Function(Widget)? wrap,
  }) {
    PlanHistoryRequest? selected;
    return tester.pumpWidget(
      ProviderScope(
        key: ObjectKey(item),
        child: MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: StatefulBuilder(
              builder: (context, setState) => Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Expanded(
                    child: SingleChildScrollView(
                      child: SizedBox(
                        width: width,
                        child: PlanHistoryScope(
                          openItemId: selected?.itemId,
                          onOpen: (request) =>
                              setState(() => selected = request),
                          child: (wrap ?? (child) => child)(
                            ChatItemView(
                              item: item,
                              bodyBuilder: (id, text) => SelectionArea(
                                child: Text(text, key: ValueKey(id)),
                              ),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                  if (selected case final request?)
                    Expanded(
                      child: PlanHistoryConnector(
                        identity: request.itemId,
                        request: request,
                      ),
                    ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  ChatItemPresentation receipt({
    bool cancelled = false,
    bool reverseAnswers = false,
    int optionCount = 2,
    int answerCount = 2,
  }) => chatPresentation(
    'qa',
    type: 'tool',
    data: {
      'invocation': {
        'toolCallId': 'call',
        'name': 'request_user_input',
        'presentationContract': 'generic@1',
      },
      'state': {
        'kind': 'succeeded',
        'completedAt': 0,
        'output': {'attachments': []},
      },
      'userInput': {
        'interactionId': 'interaction',
        'questions': [
          {'id': 'public-q', 'isSecret': false, 'optionCount': optionCount},
          {'id': 'secret-q', 'isSecret': true, 'optionCount': 0},
        ],
        'state': {
          'kind': cancelled ? 'cancelled' : 'resolved',
          'answers': [
            if (reverseAnswers)
              {'questionId': 'secret-q', 'answerCount': 1, 'redacted': true},
            {
              'questionId': 'public-q',
              'answerCount': answerCount,
              'redacted': false,
            },
            if (!reverseAnswers)
              {'questionId': 'secret-q', 'answerCount': 1, 'redacted': true},
          ],
        },
      },
    },
    bodies: [
      inlineBody('tool.arguments', '{}'),
      inlineBody('tool.user-input.question.0.header', '公开问题'),
      inlineBody('tool.user-input.question.0.body', 'Which option?'),
      inlineBody('tool.user-input.question.0.option.0.label', 'Option A'),
      inlineBody('tool.user-input.question.0.option.1.label', 'Option B'),
      inlineBody('tool.user-input.answer.0.0', 'Option A'),
      inlineBody('tool.user-input.answer.0.1', 'free second'),
      inlineBody('tool.user-input.question.1.header', 'PRIVATE HEADER'),
      inlineBody('tool.user-input.question.1.body', 'PRIVATE QUESTION'),
      inlineBody('tool.user-input.answer.1.0', 'secret-token-must-not-render'),
    ],
  );

  testWidgets(
    'expanding a historical receipt reads public fields and never secret bodies',
    (tester) async {
      final inline = receipt();
      final bodies = {for (final body in inline.bodies) body.key: body.inline!};
      final refs = [
        for (final entry in bodies.entries)
          BodyRef(
            databaseId: 'db',
            ownerEventId: 'event',
            bodyKey: entry.key,
            bodyId: 'body-${entry.key}',
            role: 'body',
            byteLength: entry.value.length,
          ),
      ];
      final item = chatItemPresentationOf(
        timelineFeedMessage(
          TimelineStandaloneTool(
            id: 'qa',
            seq: 1,
            callId: 'call',
            toolName: 'request_user_input',
            state: 'succeeded',
            summary: 'Question receipt',
            presentationContract: 'generic@1',
            bodies: refs,
            payloadJson: jsonEncode({
              'contract': 'anywork.event/1',
              'type': inline.type,
              'data': inline.data,
            }),
          ),
        ),
      )!;
      final reads = <String>[];
      final identity = Object();
      await pumpReceipt(
        tester,
        item,
        wrap: (child) => TimelineFeedContent(
          identity: identity,
          isActive: () => true,
          readBodyWindow:
              (reference, {required offset, required maxBytes}) async {
                expect(reference.ownerEventId, 'event');
                expect(offset, 0);
                reads.add(reference.bodyKey);
                final bytes = bodies[reference.bodyKey]!;
                return BodyWindow(
                  offset: 0,
                  text: utf8.decode(bytes),
                  totalBytes: bytes.length,
                  eof: true,
                );
              },
          child: child,
        ),
      );
      await tester.pumpAndSettle();
      expect(reads, isEmpty);
      await tester.tap(find.byKey(StudioDriverKeys.timelineUserInput('qa')));
      await tester.pumpAndSettle();
      expect(find.text('公开问题'), findsOneWidget);
      expect(find.text('Which option?'), findsOneWidget);
      expect(find.text('Option A'), findsNWidgets(2));
      expect(find.text('Option B'), findsOneWidget);
      expect(find.text('free second'), findsOneWidget);
      expect(find.text('敏感回答已隐藏'), findsOneWidget);
      expect(find.text('公开原始记录'), findsNothing);
      expect(
        reads,
        unorderedEquals([
          'tool.user-input.question.0.header',
          'tool.user-input.question.0.body',
          'tool.user-input.question.0.option.0.label',
          'tool.user-input.question.0.option.1.label',
          'tool.user-input.answer.0.0',
          'tool.user-input.answer.0.1',
        ]),
      );
      expect(find.textContaining('PRIVATE'), findsNothing);
      expect(find.textContaining('secret-token'), findsNothing);
      await tester.pumpWidget(const SizedBox.shrink());
      expect(tester.takeException(), isNull);
    },
  );

  for (final reversed in [false, true]) {
    testWidgets(
      'questionId links answers with redaction even when answer order reversed=$reversed',
      (tester) async {
        await pumpReceipt(tester, receipt(reverseAnswers: reversed));
        final receiptHeader = find.byKey(
          StudioDriverKeys.timelineUserInput('qa'),
        );
        expect(receiptHeader, findsOneWidget);
        expect(find.text('用户问答'), findsOneWidget);
        expect(find.text('已回答'), findsOneWidget);
        expect(find.text('2 个问题'), findsOneWidget);
        expect(find.text('公开问题'), findsNothing);
        expect(find.text('敏感回答已隐藏'), findsNothing);
        await tester.tap(receiptHeader);
        await tester.pumpAndSettle();
        expect(find.text('公开问题'), findsOneWidget);
        expect(find.text('free second'), findsOneWidget);
        expect(find.text('敏感回答已隐藏'), findsOneWidget);
        expect(find.text('PRIVATE HEADER'), findsNothing);
        expect(find.text('PRIVATE QUESTION'), findsNothing);
        expect(find.text('secret-token-must-not-render'), findsNothing);
        expect(find.text('公开原始记录'), findsNothing);
        expect(find.byType(TextField), findsNothing);
        expect(find.byType(Checkbox), findsNothing);
        expect(tester.takeException(), isNull);
      },
    );
  }

  testWidgets(
    'cancelled receipt stays read-only without overflow in a narrow viewport',
    (tester) async {
      tester.view.physicalSize = const Size(320, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      await pumpReceipt(tester, receipt(cancelled: true), width: 280);
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.timelineUserInput('qa')),
          matching: find.text('已取消'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(StudioDriverKeys.timelineUserInput('qa')),
          matching: find.text('2 个问题'),
        ),
        findsOneWidget,
      );
      expect(find.byType(TextField), findsNothing);
      expect(find.byType(Checkbox), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  for (final (options, answers) in [
    (-1, 2),
    (1 << 30, 2),
    (2, -1),
    (2, 1 << 30),
  ]) {
    testWidgets(
      'invalid counts ($options options, $answers answers) report malformed content before building',
      (tester) async {
        await pumpReceipt(
          tester,
          receipt(optionCount: options, answerCount: answers),
        );
        expect(find.text('内容格式错误'), findsOneWidget);
        expect(
          find.byKey(StudioDriverKeys.timelineUserInput('qa')),
          findsNothing,
        );
        expect(tester.takeException(), isNull);
      },
    );
  }

  for (final optionCount in <int?>[null, 0]) {
    testWidgets(
      'ordinary question titled Plan with optionCount=$optionCount is not a plan decision',
      (tester) async {
        final ordinary = chatPresentation(
          'ordinary',
          type: 'tool',
          data: {
            'invocation': {
              'toolCallId': 'call',
              'name': 'plan',
              'presentationContract': 'generic@1',
            },
            'state': {
              'kind': 'succeeded',
              'output': {'attachments': []},
            },
            'userInput': {
              'questions': [
                {
                  'id': 'ordinary-q',
                  'isSecret': false,
                  'optionCount': optionCount,
                },
              ],
              'state': {'kind': 'resolved', 'answers': []},
            },
          },
          bodies: [
            inlineBody('tool.arguments', '{}'),
            inlineBody(
              'tool.user-input.question.0.header',
              'Plan approval question',
            ),
            inlineBody('tool.user-input.question.0.body', 'An ordinary prompt'),
          ],
        );
        await pumpReceipt(tester, ordinary);
        expect(find.text('Plan approval question'), findsNothing);
        await tester.tap(
          find.byKey(StudioDriverKeys.timelineUserInput('ordinary')),
        );
        await tester.pumpAndSettle();
        expect(find.text('Plan approval question'), findsOneWidget);
        expect(find.text('An ordinary prompt'), findsOneWidget);
        expect(find.text('可选项'), findsNothing);
        expect(find.text('已批准'), findsNothing);
        expect(find.text('已请求修改'), findsNothing);
      },
    );
  }

  for (final (decision, label) in [
    ('revisionRequested', '已请求修改'),
    ('resolved', '已回答'),
  ]) {
    testWidgets(
      'frozen $decision displays extracted H1 title, status pill, and feedback above plan doc without version',
      (tester) async {
        final item = chatPresentation(
          'plan',
          type: 'plan',
          data: {
            'interactionId': 'old-plan',
            'decision': decision,
            'documentVersion': 7,
          },
          bodies: [
            inlineBody(
              'plan.document',
              '# Delivery Blueprint\n\nKeep the current draft readable.',
            ),
            inlineBody('plan.feedback', '请补充回滚步骤'),
            inlineBody('plan.privateDebug', 'PRIVATE PLAN DEBUG'),
          ],
        );
        await pumpReceipt(tester, item);
        expect(find.text('Delivery Blueprint'), findsOneWidget);
        expect(find.text(label), findsOneWidget);
        expect(find.text('v7'), findsNothing);
        expect(find.byType(PlanHistoryConnector), findsNothing);
        await tester.tap(find.text(label));
        await tester.pumpAndSettle();
        expect(find.text('已批准'), findsNothing);
        expect(find.text('公开原始记录'), findsNothing);
        final panel = find.byType(PlanHistoryConnector);
        final body = find.descendant(
          of: panel,
          matching: find.byType(TimelineMarkdown),
        );
        expect(
          tester.widget<TimelineMarkdown>(body).text,
          contains('Keep the current draft readable.'),
        );
        expect(find.text('请补充回滚步骤'), findsOneWidget);
        expect(find.text('PRIVATE PLAN DEBUG'), findsNothing);
        expect(
          tester.getRect(find.text('请补充回滚步骤')).bottom,
          lessThanOrEqualTo(tester.getRect(body).top),
        );
        expect(find.text(agentSessionPlanReviseAnswer), findsNothing);
        expect(find.text(agentSessionPlanApproveAnswer), findsNothing);
      },
    );
  }

  testWidgets(
    'plan feedback preserves whitespace and clipboard contents verbatim',
    (tester) async {
      const feedback = '    keep the first indentation\n\nlast line  \n';
      String? copied;
      final messenger =
          TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(SystemChannels.platform, (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      });
      addTearDown(
        () => messenger.setMockMethodCallHandler(SystemChannels.platform, null),
      );
      await pumpReceipt(
        tester,
        chatPresentation(
          'plan-feedback',
          type: 'plan',
          data: const {'decision': 'revisionRequested'},
          bodies: [inlineBody('plan.feedback', feedback)],
        ),
      );
      expect(find.text('实施计划'), findsOneWidget);
      await tester.tap(find.text('已请求修改'));
      await tester.pumpAndSettle();
      final rich = find.descendant(
        of: find.text(feedback),
        matching: find.byType(RichText),
      );
      final selection = tester.state<SelectableRegionState>(
        find.byType(SelectableRegion),
      );
      selection.selectAll(SelectionChangedCause.keyboard);
      await tester.pump();
      selection.contextMenuButtonItems
          .firstWhere((item) => item.type == ContextMenuButtonType.copy)
          .onPressed!();
      await tester.pump();
      expect(rich, findsOneWidget);
      expect(copied, feedback);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'deferred plan receipt reads only on sidebar open and leaves an empty cancelled receipt inert',
    (tester) async {
      const doc = '# 异步计划标题\n\n延迟正文内容。';
      final bytes = utf8.encode(doc);
      final reads = <String>[];
      final identity = Object();
      final deferredItem = chatItemPresentationOf(
        timelineFeedMessage(
          TimelinePlanResolution(
            id: 'plan-deferred',
            seq: 2,
            decision: 'approved',
            documentRef: BodyRef(
              databaseId: 'db',
              ownerEventId: 'plan-event',
              bodyKey: 'plan.document',
              bodyId: 'body-plan-doc',
              role: 'body',
              byteLength: bytes.length,
            ),
          ),
        ),
      )!;
      await pumpReceipt(
        tester,
        deferredItem,
        wrap: (child) => TimelineFeedContent(
          identity: identity,
          isActive: () => true,
          readBodyWindow:
              (reference, {required offset, required maxBytes}) async {
                reads.add(reference.bodyKey);
                return BodyWindow(
                  offset: 0,
                  text: doc,
                  totalBytes: bytes.length,
                  eof: true,
                );
              },
          child: child,
        ),
      );
      await tester.pumpAndSettle();
      expect(reads, isEmpty);
      expect(find.text('实施计划'), findsOneWidget);
      expect(find.text('已批准'), findsOneWidget);
      expect(find.text('批准实施该计划'), findsNothing);
      await tester.tap(
        find.byKey(StudioDriverKeys.timelinePlanReceipt('plan-deferred')),
      );
      await tester.pumpAndSettle();
      expect(reads, ['plan.document']);
      expect(
        tester.widget<TimelineMarkdown>(find.byType(TimelineMarkdown)).text,
        doc,
      );
      expect(find.text('公开原始记录'), findsNothing);

      await pumpReceipt(
        tester,
        chatPresentation(
          'plan-cancelled',
          type: 'plan',
          data: const {'decision': 'cancelled'},
        ),
      );
      expect(find.text('实施计划'), findsOneWidget);
      expect(find.text('已取消'), findsOneWidget);
      expect(find.byIcon(Icons.expand_more), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );
}
