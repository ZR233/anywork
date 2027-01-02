import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_composer_view.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_start_composer_view.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_input_state.dart';
import 'package:anywork/src/features/conversation/composer/view_models/composer_actions.dart';
import 'package:anywork/src/features/conversation/composer/views/prompt_composer_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/settings_store.dart';
import 'package:anywork/src/presentation/providers/speech.dart';
import 'package:anywork/src/shared/speech/conversation_speech_scope.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter/gestures.dart' show PointerDeviceKind;
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'speech_controller_test.dart' show FakeSpeechPort;

void main() {
  testWidgets(
    'ACP inserts at the latest selection without sending or touching attachments',
    (tester) async {
      final port = FakeSpeechPort();
      var draft = 'old draft';
      var attachments = <AttachmentRef>[];
      var sent = 0;
      late StateSetter update;
      await tester.pumpWidget(
        _app(
          port,
          StatefulBuilder(
            builder: (context, setState) {
              update = setState;
              return _acpComposer(
                AcpComposerViewState(
                  threadId: 'thread',
                  draftText: draft,
                  attachments: attachments,
                  canSend: true,
                ),
                onChanged: (text) => setState(() => draft = text),
                onSubmit: () => sent++,
              );
            },
          ),
        ),
      );
      final l10n = _strings(tester);
      await tester.tap(find.byTooltip(l10n.speechInput));
      await tester.pump();
      expect(find.text('00:00'), findsOneWidget);
      expect(_acpPrimary(tester).onPressed, isNull);
      await tester.showKeyboard(find.byType(TextField));
      await tester.testTextInput.receiveAction(TextInputAction.send);
      expect(sent, 0);

      await tester.tap(find.byTooltip(l10n.speechFinish));
      await tester.pump();
      expect(port.transcriptions.single.accountId, 'asr');
      expect(_acpPrimary(tester).onPressed, isNull);

      update(() {
        draft = 'latest replace draft';
        attachments = const [
          AttachmentRef(
            id: 'notes',
            modality: AttachmentModalityView.file,
            mediaType: 'text/plain',
            filename: 'notes.txt',
            source: AttachmentSource.localFile('/fixtures/notes.txt'),
          ),
        ];
      });
      await tester.pump();
      _editor(tester).selection = const TextSelection(
        baseOffset: 14,
        extentOffset: 7,
      );
      port.transcriptions.single.done.complete('spoken');
      await tester.pump();

      expect(draft, 'latest spoken draft');
      expect(
        _editor(tester).selection,
        const TextSelection.collapsed(offset: 13),
      );
      expect(find.text('notes.txt'), findsOneWidget);
      expect(sent, 0);
      expect(_acpPrimary(tester).onPressed, isNotNull);
    },
  );

  testWidgets('recording does not replace the running turn stop action', (
    tester,
  ) async {
    final port = FakeSpeechPort();
    var stopped = 0;
    await tester.pumpWidget(
      _app(
        port,
        _acpComposer(
          const AcpComposerViewState(
            threadId: 'thread',
            isRunning: true,
            canInterrupt: true,
          ),
          onInterrupt: () => stopped++,
        ),
      ),
    );
    final l10n = _strings(tester);
    await tester.tap(find.byTooltip(l10n.speechInput));
    await tester.pump();
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    expect(stopped, 1);
    expect(find.byTooltip(l10n.speechFinish), findsOneWidget);
    await tester.tap(find.byTooltip(l10n.speechCancel));
    await tester.pump();
    expect(port.calls, ['start', 'cancel recording']);
    expect(find.byTooltip(l10n.speechInput), findsOneWidget);
  });

  testWidgets(
    'leaving the Native draft route retires recognition before coming back',
    (tester) async {
      final port = FakeSpeechPort();
      final actions = _NativeActions();
      await tester.pumpWidget(
        _app(
          port,
          PromptComposerView(
            state: const ComposerInputState(
              composer: ComposerThreadState.idle(draft: 'Native draft'),
              enabled: true,
              nowMs: 0,
            ),
            actions: actions,
            targetKey: 'native',
          ),
        ),
      );
      final l10n = _strings(tester);
      final navigator = Navigator.of(
        tester.element(find.byType(PromptComposerView)),
      );
      await tester.tap(find.byTooltip(l10n.speechInput));
      await tester.pump();
      await tester.tap(find.byTooltip(l10n.speechFinish));
      await tester.pump();

      final exit = navigator.push<void>(
        MaterialPageRoute<void>(
          builder: (context) => const Scaffold(body: Text('Elsewhere')),
        ),
      );
      await tester.pumpAndSettle();
      expect(port.calls.last, 'stop');
      port.transcriptions.single.done.complete('stale transcript');
      navigator.pop();
      await tester.pumpAndSettle();
      await exit;
      expect(actions.updated, isEmpty);
      expect(_editor(tester).text, 'Native draft');
      expect(find.byTooltip(l10n.speechInput), findsOneWidget);
    },
  );

  testWidgets(
    'narrow new-session controls time out, cancel recognition and ignore delayed text',
    (tester) async {
      final port = FakeSpeechPort();
      var draft = '';
      var workspace = 'first';
      late StateSetter update;
      await tester.pumpWidget(
        _app(
          port,
          Center(
            child: SizedBox(
              width: 200,
              child: StatefulBuilder(
                builder: (context, setState) {
                  update = setState;
                  return AcpStartComposerView(
                    state: AcpStartComposerViewState(
                      workspaceId: workspace,
                      text: draft,
                    ),
                    configurationBar: const Text('Config'),
                    onDraftChanged: (value) => setState(() => draft = value),
                    onSubmit: () => fail('Voice must not submit a new session'),
                  );
                },
              ),
            ),
          ),
        ),
      );
      final l10n = _strings(tester);
      await tester.tap(find.byTooltip(l10n.speechInput));
      await tester.pump();
      await tester.pump(const Duration(seconds: 119));
      expect(find.text('01:59'), findsOneWidget);
      expect(port.transcriptions, isEmpty);
      expect(find.byTooltip(l10n.speechFinish).hitTestable(), findsOneWidget);
      await tester.pump(const Duration(seconds: 1));
      expect(port.transcriptions, hasLength(1));
      expect(find.byTooltip(l10n.speechFinish), findsNothing);
      await tester.tap(find.byTooltip(l10n.speechCancel));
      await tester.pump();
      expect(port.calls.last, 'stop');

      await tester.tap(find.byTooltip(l10n.speechInput));
      await tester.pump();
      update(() {
        workspace = 'second';
        draft = 'new workspace draft';
      });
      await tester.pump();
      port.transcriptions.single.done.complete('no longer relevant');
      await tester.pump();
      expect(port.calls.last, 'cancel recording');
      expect(_editor(tester).text, 'new workspace draft');
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'Native and ACP expose only completed assistant prose and survive row recycling',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1000, 900);
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      final port = FakeSpeechPort();
      late StateSetter update;
      var showAcp = true;
      await tester.pumpWidget(
        _app(
          port,
          StatefulBuilder(
            builder: (context, setState) {
              update = setState;
              return SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    _nativeReply(),
                    if (showAcp) _acpReply(),
                    const AcpTimelineEntryView(
                      item: AcpTimelineItemPresentation.assistantMessage(
                        id: 'streaming',
                        blocks: [
                          AcpTextBlockPresentation(text: 'Still streaming'),
                        ],
                      ),
                    ),
                    const AcpTimelineEntryView(
                      item: AcpTimelineItemPresentation.userMessage(
                        id: 'user',
                        blocks: [
                          AcpTextBlockPresentation(text: 'Not an answer'),
                        ],
                      ),
                    ),
                  ],
                ),
              );
            },
          ),
        ),
      );
      final l10n = _strings(tester);
      final native = find.descendant(
        of: find.byType(ChatItemView),
        matching: find.byTooltip(l10n.speechReadAloud),
      );
      expect(find.byTooltip(l10n.speechReadAloud), findsNWidgets(2));
      expect(native.hitTestable(), findsNothing);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      await mouse.addPointer(location: Offset.zero);
      addTearDown(mouse.removePointer);
      await mouse.moveTo(tester.getCenter(find.text('Native answer')));
      await tester.pumpAndSettle();
      await tester.tap(native.hitTestable());
      await tester.pump();
      expect(port.calls, ['read:Native answer']);
      expect(port.playbacks.single.accountId, 'tts');
      expect(find.byTooltip(l10n.speechStopReading), findsOneWidget);
      port.playbacks.single.onPlaying();
      await tester.pump();

      final acp = find.byKey(const ValueKey('acp-reply'));
      final acpRead = find.descendant(
        of: acp,
        matching: find.byTooltip(l10n.speechReadAloud),
      );
      await tester.ensureVisible(acp);
      await tester.pump();
      await mouse.moveTo(tester.getCenter(acp));
      await tester.pumpAndSettle();
      expect(acpRead.hitTestable(), findsOneWidget);
      await tester.tap(acpRead.hitTestable());
      await tester.pump();
      expect(port.calls, ['read:Native answer', 'stop', 'read:ACP answer']);
      port.playbacks.last.onPlaying();
      await tester.pump();

      update(() => showAcp = false);
      await tester.pump();
      expect(find.byTooltip(l10n.speechStopReading), findsNothing);
      expect(port.calls.last, 'read:ACP answer');
      update(() => showAcp = true);
      await tester.pump();
      final acpStop = find.descendant(
        of: acp,
        matching: find.byTooltip(l10n.speechStopReading),
      );
      await tester.ensureVisible(acpStop);
      await tester.pumpAndSettle();
      expect(acpStop.hitTestable(), findsOneWidget);
      await tester.tap(acpStop.hitTestable());
      await tester.pump();
      expect(port.calls, [
        'read:Native answer',
        'stop',
        'read:ACP answer',
        'stop',
      ]);
      for (final playback in port.playbacks) {
        playback.done.complete();
      }
      await tester.pump();
    },
  );

  testWidgets(
    'an untouched reply is keyboard reachable; audio errors leave it retryable',
    (tester) async {
      final port = FakeSpeechPort();
      await tester.pumpWidget(_app(port, _nativeReply()));
      final l10n = _strings(tester);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      expect(
        find.byTooltip(l10n.speechReadAloud).hitTestable(),
        findsOneWidget,
      );
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(port.calls, ['read:Native answer']);
      port.playbacks.last.done.completeError(
        StateError('audio output refused'),
      );
      await tester.pump();
      expect(find.text(l10n.speechPlaybackError), findsOneWidget);
      expect(find.byTooltip(l10n.speechReadAloud), findsOneWidget);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      expect(port.playbacks, hasLength(2));
      port.playbacks.last.done.complete();
      await tester.pump();
      await tester.pumpWidget(const SizedBox.shrink());
    },
  );

  for (final failure in [
    SpeechFailure.authentication,
    SpeechFailure.payment,
    SpeechFailure.rateLimited,
  ]) {
    testWidgets('read-aloud recovery matches $failure and never replays', (
      tester,
    ) async {
      final port = FakeSpeechPort();
      await tester.pumpWidget(_app(port, _nativeReply()));
      final l10n = _strings(tester);
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      port.playbacks.single.done.completeError(SpeechException(failure));
      await tester.pumpAndSettle();
      expect(
        find.text(switch (failure) {
          SpeechFailure.authentication => l10n.speechAuthenticationError,
          SpeechFailure.payment => l10n.speechPaymentError,
          SpeechFailure.rateLimited => l10n.speechRateLimitError,
          _ => throw StateError('unexpected failure'),
        }),
        findsOneWidget,
      );
      expect(
        find.text(l10n.setupFixAccount).hitTestable(),
        failure == SpeechFailure.authentication ? findsOneWidget : findsNothing,
      );
      expect(
        find.text(l10n.setupReselectModel).hitTestable(),
        failure == SpeechFailure.payment ? findsOneWidget : findsNothing,
      );
      await tester.pump(const Duration(seconds: 9));
      expect(port.playbacks, hasLength(1));
      await tester.pumpWidget(const SizedBox.shrink());
    });
  }

  for (final readAloud in [false, true]) {
    testWidgets(
      'unusable ${readAloud ? 'output' : 'input'} jumps to its setting before touching the port',
      (tester) async {
        final port = FakeSpeechPort();
        await tester.pumpWidget(
          _providers(
            port,
            MaterialApp(
              theme: pureStudioTheme(),
              localizationsDelegates: AppLocalizations.localizationsDelegates,
              supportedLocales: AppLocalizations.supportedLocales,
              locale: const Locale('en'),
              home: _page(
                readAloud
                    ? _nativeReply()
                    : _acpComposer(
                        const AcpComposerViewState(threadId: 'thread'),
                      ),
              ),
            ),
            general: const GeneralSettingsView(
              readAloudAccountId: 'removed',
              speechInputOptions: [
                SpeechOptionView(accountId: 'input', accountName: 'Microphone'),
              ],
              readAloudOptions: [
                SpeechOptionView(accountId: 'output', accountName: 'Narrator'),
              ],
            ),
          ),
        );
        final l10n = _strings(tester);
        if (readAloud) {
          final mouse = await tester.createGesture(
            kind: PointerDeviceKind.mouse,
          );
          await mouse.addPointer(location: Offset.zero);
          await mouse.moveTo(tester.getCenter(find.text('Native answer')));
          await tester.pumpAndSettle();
          await tester.tap(find.byTooltip(l10n.speechReadAloud).hitTestable());
          await mouse.removePointer();
        } else {
          await tester.tap(find.byTooltip(l10n.speechInput));
        }
        await tester.pumpAndSettle();
        final dialog = find.byType(AlertDialog);
        expect(dialog, findsOneWidget);
        expect(
          find.descendant(
            of: dialog,
            matching: find.text(
              readAloud ? l10n.setupReadAloud : l10n.setupSpeechInput,
            ),
          ),
          findsOneWidget,
        );
        expect(
          find
              .textContaining(readAloud ? 'Narrator' : 'Microphone')
              .hitTestable(),
          findsOneWidget,
        );
        expect(
          find.textContaining(readAloud ? 'Microphone' : 'Narrator'),
          findsNothing,
        );
        expect(
          find.text(l10n.setupModelUnavailable),
          readAloud ? findsOneWidget : findsNothing,
        );
        expect(find.text(l10n.settingsSpeechBillingNotice), findsOneWidget);
        await tester.tap(find.text(l10n.commonCancel));
        await tester.pumpAndSettle();
        expect(dialog, findsNothing);
        expect(port.calls, isEmpty);
      },
    );
  }
}

Widget _app(FakeSpeechPort port, Widget body) => _providers(
  port,
  MaterialApp(
    theme: pureStudioTheme(),
    localizationsDelegates: AppLocalizations.localizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    locale: const Locale('en'),
    home: _page(body),
  ),
);

Widget _providers(
  FakeSpeechPort port,
  Widget child, {
  GeneralSettingsView general = const GeneralSettingsView(
    speechInputAccountId: 'asr',
    readAloudAccountId: 'tts',
    speechInputOptions: [
      SpeechOptionView(accountId: 'asr', accountName: 'ASR'),
    ],
    readAloudOptions: [SpeechOptionView(accountId: 'tts', accountName: 'TTS')],
  ),
}) => UncontrolledProviderScope(
  container: ProviderContainer.test(
    overrides: [
      speechPortProvider.overrideWithValue(port),
      settingsStoreProvider.overrideWithValue(
        SettingsStoreState(canonical: SettingsStateSnapshot(general: general)),
      ),
    ],
  ),
  child: child,
);

Widget _page(Widget body) =>
    Scaffold(body: ConversationSpeechScope(child: body));

AppLocalizations _strings(WidgetTester tester) =>
    AppLocalizations.of(tester.element(find.byType(ConversationSpeechScope)));

TextEditingController _editor(WidgetTester tester) =>
    tester.widget<TextField>(find.byType(TextField)).controller!;

IconButton _acpPrimary(WidgetTester tester) => tester.widget<IconButton>(
  find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
);

Widget _acpComposer(
  AcpComposerViewState state, {
  ValueChanged<String>? onChanged,
  VoidCallback? onSubmit,
  VoidCallback? onInterrupt,
}) => AcpConversationComposerView(
  state: state,
  onDraftChanged: onChanged ?? (_) {},
  onSubmit: onSubmit ?? () {},
  onInterrupt: onInterrupt ?? () {},
  onCancelPreparation: null,
  onPickLocalAttachments: () async {},
  onAddRemoteAttachment: (_) async {},
  onRemoveAttachment: (_) async {},
);

Widget _nativeReply() => ChatItemView(
  item: ChatItemPresentation(
    id: 'native-reply',
    compatibility: ChatItemCompatibility.current,
    type: 'text',
    authorId: 'assistant',
    data: const {},
    finalTurnDelivery: true,
    completedAt: DateTime.utc(2026),
    bodies: const [ChatBodyPresentation('body', text: 'Native answer')],
  ),
);

Widget _acpReply() => AcpTimelineEntryView(
  key: const ValueKey('acp-reply'),
  item: AcpTimelineItemPresentation.assistantMessage(
    id: 'acp-reply',
    completedAt: DateTime.utc(2026),
    blocks: const [
      AcpTextBlockPresentation(text: '**ACP answer**'),
      AcpResourceLinkBlockPresentation(
        label: 'Side reference',
        uri: 'file:///not-prose.txt',
      ),
    ],
  ),
);

class _NativeActions implements ComposerActions {
  final updated = <String>[];

  @override
  void updateText(String text) => updated.add(text);

  @override
  void submit() => fail('Voice must not submit the Native draft');

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}
