import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/timeline_views.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

Widget _previewHost(Widget child) => MaterialApp(
  debugShowCheckedModeBanner: false,
  locale: const Locale('zh'),
  theme: pureStudioTheme(locale: const Locale('zh')),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(
    body: Padding(
      padding: const EdgeInsets.all(24),
      child: Center(child: SizedBox(width: 760, child: child)),
    ),
  ),
);

ChatItemPresentation _item(String id, Map<String, Object?> data) =>
    ChatItemPresentation(
      id: id,
      compatibility: ChatItemCompatibility.current,
      type: 'connection',
      data: data,
      bodies: const [],
    );

@Preview(
  name: 'Conn-History-All · 主时间线重连状态合集',
  group: 'Timeline · 连接与重连',
  size: Size(840, 660),
)
Widget timelineConnectionStatesPreview() => _previewHost(
  Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      ChatItemView(
        item: _item('preview-ws-limit', {
          'scope': 'model',
          'state': 'reconnected',
          'incidentResolved': true,
          'transport': 'WebSocket',
          'attempt': 1,
          'maxAttempts': 5,
          'durationMs': 1800,
          'reasonKind': 'connectionLimitReached',
          'reason': 'Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue.',
          'events': [
            {
              'eventId': 'e1',
              'state': 'disconnected',
              'transport': 'WebSocket',
              'attempt': 1,
              'maxAttempts': 5,
              'reasonKind': 'connectionLimitReached',
              'timestampMs': 1_700_000_000_000,
            },
            {
              'eventId': 'e2',
              'state': 'reconnected',
              'transport': 'WebSocket',
              'attempt': 1,
              'durationMs': 1800,
              'timestampMs': 1_700_000_001_800,
            },
          ],
        }),
      ),
      const SizedBox(height: 12),
      ChatItemView(
        item: _item('preview-ws-http', {
          'scope': 'model',
          'state': 'reconnected',
          'incidentResolved': true,
          'transport': 'WebSocket',
          'fallbackTransport': 'Http',
          'attempt': 2,
          'maxAttempts': 5,
          'durationMs': 16400,
          'reasonKind': 'connectionReset',
          'reason': 'LLM provider error: WebSocket handshake failed twice; switched transport to HTTP.',
          'events': [
            {
              'eventId': 'e3',
              'state': 'disconnected',
              'transport': 'WebSocket',
              'attempt': 1,
              'maxAttempts': 5,
              'reasonKind': 'connectionReset',
              'timestampMs': 1_700_000_100_000,
            },
            {
              'eventId': 'e4',
              'state': 'reconnected',
              'transport': 'Http',
              'fallbackTransport': 'Http',
              'attempt': 2,
              'durationMs': 16400,
              'timestampMs': 1_700_000_116_400,
            },
          ],
        }),
      ),
      const SizedBox(height: 12),
      ChatItemView(
        item: _item('preview-ssh-split-1', {
          'scope': 'ssh',
          'state': 'disconnected',
          'recoverable': true,
          'target': 'runner@10.3.10.194',
          'reasonKind': 'sshDisconnected',
          'reason': 'SSH channel closed unexpectedly',
        }),
      ),
      const SizedBox(height: 12),
      ChatItemView(
        item: _item('preview-model-failed', {
          'scope': 'model',
          'state': 'disconnected',
          'recoverable': false,
          'transport': 'WebSocket',
          'attempt': 5,
          'maxAttempts': 5,
          'code': '503',
          'reasonKind': 'serviceUnavailable',
          'reason': 'HTTP 503 Service Unavailable after 5 retry attempts (upstream overloaded).',
        }),
      ),
    ],
  ),
);

@Preview(
  name: 'Conn-Live-Reconnecting · 实时状态栏模型重连',
  group: 'Timeline · 连接与重连',
  size: Size(840, 320),
)
Widget liveStatusModelReconnectingPreview() {
  final now = DateTime.now();
  final projected = LiveStatusMachine.project(
    'preview-thread',
    LiveStatusSnapshot(
      revision: 4,
      phase: LiveStatusReconnecting(
        attemptId: 'turn-preview',
        message: 'Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue.',
        attempt: 1,
        maxAttempts: 5,
        transport: 'ws',
        fallbackTransport: 'http',
        reasonKind: 'connectionLimitReached',
        startedAtMs:
            now.millisecondsSinceEpoch -
            const Duration(seconds: 4).inMilliseconds,
      ),
    ),
    receivedAt: now,
  );
  return _previewHost(LiveStatusSurfaceView(state: projected.state));
}
