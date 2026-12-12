import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_connection_pairing.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_feed_projection.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(
  Widget child, {
  Locale locale = const Locale('zh'),
  double width = 720,
}) => MaterialApp(
  theme: pureStudioTheme(locale: locale),
  locale: locale,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: Center(
      child: SizedBox(width: width, child: child),
    ),
  ),
);

ChatItemPresentation _connectionItem({
  required String id,
  required Map<String, Object?> data,
}) => ChatItemPresentation(
  id: id,
  compatibility: ChatItemCompatibility.current,
  type: 'connection',
  data: data,
  bodies: const [],
);

void main() {
  testWidgets(
    'paired recovered WS->HTTP incident hides raw English until expanded and supports clipboard copy',
    (tester) async {
      String? copiedText;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
          .setMockMethodCallHandler(SystemChannels.platform, (call) async {
            if (call.method == 'Clipboard.setData') {
              copiedText = (call.arguments as Map)['text'] as String?;
            }
            return null;
          });
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(SystemChannels.platform, null),
      );

      final item = _connectionItem(
        id: 'conn-1',
        data: {
          'scope': 'model',
          'state': 'reconnected',
          'incidentResolved': true,
          'transport': 'WebSocket',
          'fallbackTransport': 'Http',
          'attempt': 1,
          'maxAttempts': 5,
          'durationMs': 1800,
          'reasonKind': 'connectionLimitReached',
          'reason': 'Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue.',
          'events': [
            {
              'eventId': 'ev-1',
              'state': 'disconnected',
              'transport': 'WebSocket',
              'attempt': 1,
              'maxAttempts': 5,
              'reasonKind': 'connectionLimitReached',
              'timestampMs': 1_700_000_000_000,
            },
            {
              'eventId': 'ev-2',
              'state': 'reconnected',
              'transport': 'Http',
              'fallbackTransport': 'Http',
              'attempt': 1,
              'durationMs': 1800,
              'timestampMs': 1_700_000_001_800,
            },
          ],
        },
      );

      await tester.pumpWidget(_host(ChatItemView(item: item)));

      expect(find.text('模型连接已中断并恢复'), findsOneWidget);
      expect(find.text('· WebSocket 连接已达时长上限'), findsNothing);
      expect(find.text('WS → HTTP'), findsNothing);
      expect(find.text('1 次重试'), findsNothing);
      expect(find.text('1.8 秒'), findsOneWidget);
      expect(
        find.textContaining('Responses websocket connection limit reached'),
        findsNothing,
      );

      await tester.tap(
        find.byKey(const ValueKey('connection-strip-toggle-conn-1')),
      );
      await tester.pump();

      expect(
        find.byKey(const ValueKey('connection-strip-details-conn-1')),
        findsOneWidget,
      );
      expect(find.text('模型推理通道'), findsOneWidget);
      expect(find.text('第 1 次（上限 5 次）'), findsOneWidget);
      expect(find.text('过程记录'), findsOneWidget);
      expect(find.text('模型连接已断开'), findsOneWidget);
      expect(find.text('模型连接已恢复'), findsOneWidget);
      expect(find.text('原始诊断信息'), findsOneWidget);
      expect(
        find.textContaining('Responses websocket connection limit reached'),
        findsOneWidget,
      );

      await tester.tap(find.text('复制诊断信息'));
      await tester.pump();

      expect(
        copiedText,
        'Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue.',
      );
      expect(find.text('已复制'), findsOneWidget);
    },
  );

  testWidgets(
    'unresolved failure shows error container with failure tag and error code in details',
    (tester) async {
      final item = _connectionItem(
        id: 'conn-failed',
        data: {
          'scope': 'model',
          'state': 'disconnected',
          'recoverable': false,
          'transport': 'WebSocket',
          'attempt': 5,
          'maxAttempts': 5,
          'code': '503',
          'reasonKind': 'serviceUnavailable',
          'reason': 'upstream overloaded',
        },
      );

      await tester.pumpWidget(_host(ChatItemView(item: item)));

      expect(find.text('模型连接已断开'), findsOneWidget);
      expect(find.text('· 上游服务暂不可用'), findsNothing);
      expect(find.text('第 5/5 次重连'), findsNothing);
      expect(
        tester.widgetList<DecoratedBox>(find.byType(DecoratedBox)).any((box) {
          final dec = box.decoration;
          return dec is BoxDecoration &&
              dec.border is Border &&
              (dec.border! as Border).left.width == 3;
        }),
        isTrue,
      );

      await tester.tap(
        find.byKey(const ValueKey('connection-strip-toggle-conn-failed')),
      );
      await tester.pump();

      expect(find.text('错误代码'), findsOneWidget);
      expect(find.text('503'), findsOneWidget);
      expect(find.text('第 5 次（上限 5 次）'), findsOneWidget);
    },
  );

  testWidgets(
    'ongoing reconnecting renders progress indicator and progress pill',
    (tester) async {
      final item = _connectionItem(
        id: 'conn-retrying',
        data: {
          'scope': 'model',
          'state': 'disconnected',
          'recoverable': true,
          'transport': 'WebSocket',
          'attempt': 2,
          'maxAttempts': 5,
          'reasonKind': 'timeout',
        },
      );

      await tester.pumpWidget(_host(ChatItemView(item: item)));

      expect(find.text('模型连接中断，正在重连'), findsOneWidget);
      expect(find.text('第 2/5 次重连'), findsNothing);
      expect(find.text('· 连接超时'), findsNothing);
      expect(find.byType(TimelineActivityIndicator), findsOneWidget);
    },
  );

  testWidgets(
    'split SSH events render standalone disconnect and reconnect strips',
    (tester) async {
      final disc = _connectionItem(
        id: 'ssh-disc',
        data: {
          'scope': 'ssh',
          'state': 'disconnected',
          'recoverable': true,
          'target': 'runner@10.3.10.194',
          'reasonKind': 'sshDisconnected',
        },
      );
      final reconn = _connectionItem(
        id: 'ssh-reconn',
        data: {
          'scope': 'ssh',
          'state': 'reconnected',
          'target': 'runner@10.3.10.194',
          'durationMs': 4200,
        },
      );

      await tester.pumpWidget(
        _host(
          Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              ChatItemView(item: disc),
              const SizedBox(height: 8),
              ChatItemView(item: reconn),
            ],
          ),
        ),
      );

      expect(find.text('SSH 连接已断开'), findsOneWidget);
      expect(find.text('· SSH 隧道连接断开'), findsNothing);
      expect(find.text('自动重连中'), findsNothing);
      expect(find.byType(TimelineActivityIndicator), findsNothing);
      expect(find.text('设置 → SSH → 重新连接'), findsOneWidget);
      expect(find.text('SSH 连接已恢复'), findsOneWidget);
      expect(find.text('4.2 秒'), findsOneWidget);
    },
  );

  testWidgets(
    'folds adjacent same-incident connection facts into one recovered strip',
    (tester) async {
      const disconnected = TimelineConnectionNotice(
        id: 'msg:41',
        seq: 41,
        entityId: 'conn:model:run1:att1:1',
        scope: 'model',
        state: 'disconnected',
        transport: 'ws',
        attempt: 1,
        maxAttempts: 5,
        recoverable: true,
        reasonKind: 'connectionLimitReached',
        reason: 'Responses websocket connection limit reached',
        occurredAtMs: 1_700_000_000_000,
      );
      const reconnected = TimelineConnectionNotice(
        id: 'msg:42',
        seq: 42,
        previousBoundarySeq: 41,
        entityId: 'conn:model:run1:att1:1',
        scope: 'model',
        state: 'reconnected',
        transport: 'ws',
        fallbackTransport: 'http',
        attempt: 2,
        maxAttempts: 5,
        recoverable: true,
        durationMs: 2400,
        occurredAtMs: 1_700_000_002_400,
      );
      final incident = pairTimelineConnection(disconnected, reconnected);
      expect(incident, isNotNull);
      final message = timelineFeedMessage(disconnected, incident: incident);
      expect(message.id, 'msg:41');
      expect(timelineConnectionIncidentOf(message), incident);
      final presentation = chatItemPresentationOf(message)!;
      await tester.pumpWidget(_host(ChatItemView(item: presentation)));

      expect(find.text('模型连接已中断并恢复'), findsOneWidget);
      expect(find.text('· WebSocket 连接已达时长上限'), findsNothing);
      expect(find.text('WS → HTTP'), findsNothing);
      expect(find.text('2 次重试'), findsNothing);
      expect(find.text('2.4 秒'), findsOneWidget);

      await tester.tap(
        find.byKey(const ValueKey('connection-strip-toggle-msg:41')),
      );
      await tester.pump();
      expect(find.text('过程记录'), findsOneWidget);
      expect(find.text('模型连接已断开'), findsOneWidget);
      expect(find.text('模型连接已恢复'), findsOneWidget);
    },
  );

  testWidgets(
    'keeps unpaired and mismatched connection facts on their own rows',
    (tester) async {
      const disconnected = TimelineConnectionNotice(
        id: 'msg:41',
        seq: 41,
        entityId: 'conn:ssh:obs:1',
        scope: 'ssh',
        state: 'disconnected',
        transport: 'ssh',
        attempt: 1,
        maxAttempts: 5,
        recoverable: true,
        reasonKind: 'sshDisconnected',
        occurredAtMs: 1_700_000_000_000,
      );
      const otherEntity = TimelineConnectionNotice(
        id: 'msg:42',
        seq: 42,
        entityId: 'conn:ssh:obs:2',
        scope: 'ssh',
        state: 'reconnected',
        transport: 'ssh',
        attempt: 1,
        maxAttempts: 5,
        recoverable: true,
        occurredAtMs: 1_700_000_002_400,
      );
      expect(pairTimelineConnection(disconnected, otherEntity), isNull);
      expect(pairTimelineConnection(otherEntity, disconnected), isNull);
      expect(
        timelineConnectionIncidentOf(timelineFeedMessage(disconnected)),
        isNull,
      );
      await tester.pumpWidget(
        _host(
          Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              for (final notice in [disconnected, otherEntity])
                ChatItemView(
                  item: chatItemPresentationOf(timelineFeedMessage(notice))!,
                ),
            ],
          ),
        ),
      );
      expect(find.text('SSH 连接已断开'), findsOneWidget);
      expect(find.text('SSH 连接已恢复'), findsOneWidget);
      expect(find.text('过程记录'), findsNothing);
    },
  );

  testWidgets(
    'narrow connection row keeps failure status and expands without overflow',
    (tester) async {
      final item = _connectionItem(
        id: 'narrow-failed',
        data: {
          'scope': 'model',
          'state': 'disconnected',
          'recoverable': false,
          'reasonKind': 'serviceUnavailable',
          'reason': 'upstream overloaded',
          'code': '503',
        },
      );
      await tester.pumpWidget(_host(ChatItemView(item: item), width: 245));
      expect(find.text('模型连接已断开'), findsOneWidget);
      expect(tester.takeException(), isNull);

      await tester.tap(
        find.byKey(const ValueKey('connection-strip-toggle-narrow-failed')),
      );
      await tester.pump();
      expect(find.text('原始诊断信息'), findsOneWidget);
      expect(find.text('503'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
}
