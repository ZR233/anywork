import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:anywork/src/app/app_composition.dart';
import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/routing/application_router.dart';
import 'package:anywork/src/app/studio_shutdown.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/composer.dart';
import 'package:anywork/src/features/conversation/composer/view_models/composer_view_model.dart';
import 'package:anywork/src/features/conversation/composer/views/composer_dock_view.dart';
import 'package:anywork/src/features/conversation/composer/views/prompt_composer_view.dart';
import 'package:anywork/src/features/conversation/interactions/views/user_input_view.dart';
import 'package:anywork/src/features/conversation/timeline/connectors/timeline_feed_body_connector.dart';
import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/chat_item_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_content_range_view.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_repository_provider.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/thread_session_store.dart';
import 'package:anywork/src/presentation/view_models/timeline_session_owner.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/foundation.dart' show debugPrintSynchronously;
import 'package:material_ui/material_ui.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';

import 'support/presentation_capture.dart';
import 'support/fixture_gate.dart';
import 'support/history_turns.dart';
import 'support/timeline_observation.dart';

const _prompt =
    'Local GUI question history fixture: confirm the release note wording';
const _styleAnswer = '轻量回执';
const _notesAnswer = '第一行：发布说明保留两句结论与一条风险提示。\n第二行：这一段用来核对自由文本的换行与复制。';
const _labelAnswer = 'question-history-label';
const _finalAnswer = '收到：按轻量回执整理发布说明，风险提示单独成句。';
const _preservedDraft = '（回答完问题后继续沿用这段暂存草稿）\n保留换行与未发送状态。';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();
  WidgetController.hitTestWarningShouldBeFatal = true;
  final project = Platform.environment['ANYWORK_QUESTION_HISTORY_PROJECT'];
  final output = Platform.environment['ANYWORK_QUESTION_HISTORY_OUTPUT'];
  final provider = Platform.environment['ANYWORK_QUESTION_HISTORY_PROVIDER'];
  if (project == null || output == null || provider == null) {
    throw StateError(
      'Supply ANYWORK_QUESTION_HISTORY_PROJECT and '
      'ANYWORK_QUESTION_HISTORY_OUTPUT and ANYWORK_QUESTION_HISTORY_PROVIDER',
    );
  }
  final reportFile = File('$output/question-history.json');
  late AppGraph graph;
  late ProviderContainer container;
  var assertionsPassed = false;
  final report = <String, Object?>{
    'scenario': 'question-history',
    'runner': 'flutter.integration_test',
    'pass': false,
    'captureCoverageGaps': {
      'planPendingDock': 'This strict story only calls request_user_input.',
      'permissionApproval': 'This story does not request permission approval.',
    },
  };

  setUpAll(() async {
    graph = createProductionAppGraph();
    container = ProviderContainer(
      overrides: [
        appGraphProvider.overrideWithValue(graph),
        statisticsRepositoryProvider.overrideWithValue(
          graph.statisticsRepository,
        ),
      ],
    );
    await graph.initialize();
    expect(graph.client.bootstrapState.value.failure, isNull);
  });

  tearDownAll(() async {
    try {
      final shutdown = await runStudioShutdown(
        graph.client.transport,
        (_) {},
        remainingMs: 30000,
        closeClient: (budget) => graph.close(budget: budget),
        closeRoot: graph.closeLifecycleRoot,
      );
      expect(
        shutdown.shutdown.isClean,
        isTrue,
        reason: shutdown.shutdown.issues.toString(),
      );
      expect(shutdown.shutdown.issues, isEmpty);
      expect(
        shutdown.shutdown.persistence,
        isA<DrainedStudioPendingPersistence>(),
      );
      report['shutdown'] = 'completed';
      report['pass'] = assertionsPassed;
    } finally {
      container.dispose();
      await reportFile.parent.create(recursive: true);
      await reportFile.writeAsString(
        '${const JsonEncoder.withIndent('  ').convert(report)}\n',
      );
    }
  });

  testWidgets('real question interaction becomes a complete history receipt', (
    tester,
  ) async {
    final router = createApplicationRouter();
    void syncConversationRoute() {
      if (router.routerDelegate.currentConfiguration.isEmpty) return;
      final state = router.routerDelegate.state;
      graph.client.selection.beginNavigation();
      graph.setConversationPageVisible(state.name == StudioRoute.name);
    }

    router.routerDelegate.addListener(syncConversationRoute);
    tester.testTextInput.register();
    final testErrorHandler = FlutterError.onError!;
    FlutterError.onError = (details) {
      debugPrintSynchronously(details.toString());
      testErrorHandler(details);
    };
    addTearDown(() async {
      try {
        graph.setConversationPageVisible(false);
        await tester.pumpWidget(const SizedBox());
        expect(
          (await graph.client.conversations.retryCleanup(
            budget: ClientCloseBudget(const Duration(seconds: 5)),
          )).complete,
          isTrue,
        );
      } finally {
        tester.testTextInput.unregister();
        router.routerDelegate.removeListener(syncConversationRoute);
        router.dispose();
        FlutterError.onError = testErrorHandler;
      }
    });
    await tester.pumpWidget(
      RepaintBoundary(
        key: presentationCaptureKey,
        child: UncontrolledProviderScope(
          container: container,
          child: MaterialApp.router(
            theme: pureStudioTheme(),
            locale: const Locale('zh'),
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            routerConfig: router,
          ),
        ),
      ),
    );
    await graph.client.directoryCommands.openProject(project);
    graph.setConversationPageVisible(true);

    report['nativeWindow'] = await configurePresentationWindow(tester);
    final captures = <Map<String, Object?>>[];
    report['presentationCaptures'] = captures;
    Future<void> capture(
      String fileName,
      String stage,
      String coverage, {
      String? receiptId,
      String? receiptBlockId,
    }) async {
      final threadId = graph.client.selection.state.selectedThreadId!;
      final state = graph.client.conversations.session(threadId).state;
      final evidence = <String, Object?>{
        'fileName': fileName,
        'fixtureStage': stage,
        'coverage': coverage,
        'threadId': threadId,
        'turnId': state.activeTurn?.turnId ?? state.lastTurn?.turnId,
        'interactionIds': state.interactions.map((value) => value.id).toList(),
        'receiptAtomId': ?receiptId,
        'receiptBlockId': ?receiptBlockId,
        'mainBlockIds': graph.timeline
            .lease(threadId)!
            .controller
            .messages
            .map((message) => message.id)
            .toList(),
        'captureRequested':
            Platform
                .environment['ANYWORK_PRESENTATION_SCREENSHOTS']
                ?.isNotEmpty ??
            false,
        'captureCompleted': false,
      };
      captures.add(evidence);
      await capturePresentation(tester, fileName);
      expect(tester.takeException(), isNull);
      evidence['captureCompleted'] = evidence['captureRequested'];
    }

    final priorThreadId = graph.client.selection.state.selectedThreadId;
    final priorTurnId = priorThreadId == null
        ? null
        : graph.client.conversations
              .session(priorThreadId)
              .state
              .lastTurn
              ?.turnId;
    await _submitPrompt(tester, _prompt);
    await fixtureGate(tester, Uri.parse(provider), 'questions-pending');
    String? questionThreadId;
    String? questionTurnId;
    String? questionInputId;
    await _until(tester, () {
      final threadId = graph.client.selection.state.selectedThreadId;
      if (threadId == null) return false;
      final turn = graph.client.conversations
          .session(threadId)
          .state
          .activeTurn;
      if (turn == null ||
          turn.threadId != threadId ||
          turn.inputId == null ||
          (threadId == priorThreadId && turn.turnId == priorTurnId)) {
        return false;
      }
      questionThreadId = threadId;
      questionTurnId = turn.turnId;
      questionInputId = turn.inputId;
      return true;
    }, 'accepted first input selects its real Thread and Turn');
    final admittedQuestionTurnId = questionTurnId;
    final admittedQuestionInputId = questionInputId;
    if (admittedQuestionTurnId == null || admittedQuestionInputId == null) {
      throw StateError('Accepted question Turn lost its identity');
    }
    await tester.pump();
    final draftInput = find.byKey(const ValueKey('composer-input'));
    await _until(
      tester,
      () => draftInput.evaluate().isNotEmpty,
      'composer before questions',
    );
    await tester.enterText(draftInput, _preservedDraft);
    await tester.pump();
    expect(
      tester.widget<TextField>(draftInput).controller!.text,
      _preservedDraft,
    );
    final draftThread = graph.client.selection.state.selectedThreadId!;
    expect(draftThread, questionThreadId);
    expect(
      graph.client.drafts.composer(draftThread).state.draft,
      _preservedDraft,
    );
    await fixtureGate(
      tester,
      Uri.parse(provider),
      'questions-pending',
      release: true,
    );
    try {
      await _until(
        tester,
        () {
          if (graph.client.selection.state.selectedThreadId != draftThread) {
            return false;
          }
          final active = graph.client.conversations
              .session(draftThread)
              .state
              .activeTurn;
          if (active?.turnId != admittedQuestionTurnId ||
              active?.inputId != admittedQuestionInputId ||
              active?.state.status != StudioTurnStatus.running) {
            return false;
          }
          return find
              .byKey(StudioDriverKeys.userInputSubmit)
              .evaluate()
              .isNotEmpty;
        },
        'real request_user_input controls while the admitted Turn is running',
        timeout: const Duration(minutes: 2),
      );
    } catch (error, stack) {
      await _reportMissingQuestionControls(
        tester: tester,
        graph: graph,
        container: container,
        routeTargetThreadId: graph.client.selection.state.needsOpen
            ? null
            : graph.client.selection.state.selectedThreadId,
        originalError: error,
        originalStack: stack,
      );
      Error.throwWithStackTrace(error, stack);
    }
    Finder questionDockText(String text) => find.descendant(
      of: find.byType(UserInputView),
      matching: find.text(text),
    );
    expect(questionDockText('展示风格'), findsOneWidget);
    expect(
      graph.client.drafts.composer(draftThread).state.draft,
      _preservedDraft,
    );
    expect(
      find.byKey(const ValueKey('composer-input')),
      findsNothing,
      reason:
          'Questions dock temporarily replaces, rather than clears, the draft',
    );
    await capture(
      'question-pending-dock.png',
      'questions-pending released; request_user_input awaiting answers',
      'Real ordinary question dock replaces, but preserves, the unsent draft.',
    );
    expect(questionDockText('这次时间线里的问答回执，你更想要哪种展示？'), findsOneWidget);
    await _tap(tester, find.byKey(StudioDriverKeys.userInputFirstOption));
    await _tap(tester, find.byKey(StudioDriverKeys.userInputSubmit));

    final notes = find.byKey(StudioDriverKeys.userInputText('notes'));
    await _until(tester, () => notes.evaluate().isNotEmpty, 'notes question');
    expect(questionDockText('交付说明'), findsOneWidget);
    await tester.enterText(notes, _notesAnswer);
    await tester.pump();
    await _tap(tester, find.byKey(StudioDriverKeys.userInputSubmit));

    final label = find.byKey(StudioDriverKeys.userInputText('label'));
    await _until(tester, () => label.evaluate().isNotEmpty, 'label question');
    expect(questionDockText('发布标签'), findsOneWidget);
    await tester.enterText(label, _labelAnswer);
    await tester.pump();
    expect(tester.widget<TextField>(label).controller!.text, _labelAnswer);
    await _tap(tester, find.byKey(StudioDriverKeys.userInputSubmit));

    await _until(
      tester,
      () => find.text(_finalAnswer).evaluate().isNotEmpty,
      'fixture continuation answer',
      timeout: const Duration(minutes: 3),
    );
    await _until(
      tester,
      () =>
          draftInput.evaluate().isNotEmpty &&
          tester.widget<TextField>(draftInput).controller!.text ==
              _preservedDraft,
      'original unsent draft restored after answering',
    );
    expect(
      graph.client.drafts.composer(draftThread).state.draft,
      _preservedDraft,
    );
    await capture(
      'question-draft-restored.png',
      'InteractionAnswers continuation completed',
      'Real continuation answer and restored original unsent draft.',
    );
    final receipt = await _questionReceipt(
      tester,
      graph,
      draftThread,
      admittedQuestionTurnId,
      admittedQuestionInputId,
    );
    final receiptRoot = find.byKey(
      StudioDriverKeys.timelineUserInput(receipt.id),
    );
    Finder scoped(Finder matching) =>
        find.descendant(of: receiptRoot, matching: matching);
    expect(receiptRoot, findsOneWidget);
    expect(scoped(find.text('展示风格')), findsNothing);
    expect(scoped(find.text('交付说明')), findsNothing);
    expect(scoped(find.textContaining(_notesAnswer)), findsNothing);
    expect(scoped(find.textContaining(_labelAnswer)), findsNothing);
    await Scrollable.ensureVisible(tester.element(receiptRoot), alignment: 0.5);
    // ExpansionTile's official default is 200ms; only settle this terminal receipt.
    await tester.pump(const Duration(milliseconds: 300));
    expect(tester.takeException(), isNull);
    _expectReceiptTextVisible(tester, receiptRoot, receiptRoot);
    await capture(
      'question-receipt-collapsed.png',
      'completed question receipt; collapsed',
      'The collapsed receipt shows its summary.',
      receiptId: receipt.id,
      receiptBlockId: receipt.id,
    );
    await _tap(tester, receiptRoot);
    await tester.pump(const Duration(milliseconds: 300));
    expect(tester.takeException(), isNull);
    await _until(
      tester,
      () => scoped(find.textContaining(_styleAnswer)).evaluate().isNotEmpty,
      'expanded public question receipt',
    );
    expect(scoped(find.text('展示风格')), findsOneWidget);
    expect(scoped(find.textContaining(_styleAnswer)), findsWidgets);
    Finder answerText(String value) => scoped(
      find.byWidgetPredicate(
        (widget) =>
            widget is Text &&
            widget.key is ValueKey<String> &&
            (widget.key! as ValueKey<String>).value.startsWith(
              'plain-text-${receipt.id}:tool.user-input.answer.',
            ) &&
            (widget.data?.contains(value) ?? false),
      ),
    );
    final captureRequested =
        Platform.environment['ANYWORK_PRESENTATION_SCREENSHOTS']?.isNotEmpty ??
        false;
    final catalog = receipt.contentCatalog!;
    Finder namedBody(String key) => scoped(
      find.byWidgetPredicate(
        (widget) =>
            widget is TimelineFeedBodyConnector &&
            (widget.reference.logicalKey ?? widget.reference.bodyKey) == key,
      ),
    );
    final questions = [
      (_styleAnswer, '展示风格', 'question-receipt-expanded-style.png'),
      (_notesAnswer, '交付说明', 'question-receipt-expanded-notes.png'),
      (_labelAnswer, '发布标签', 'question-receipt-expanded.png'),
    ];
    for (var index = 0; index < questions.length; index++) {
      final (answer, header, screenshot) = questions[index];
      final question = scoped(find.byKey(ValueKey((catalog, index))));
      await Scrollable.ensureVisible(tester.element(question), alignment: 0.2);
      await _until(
        tester,
        () => scoped(find.text(header)).evaluate().isNotEmpty,
        'expanded question $header',
      );
      if (index == 2) {
        final option = namedBody('tool.user-input.question.2.option.35.label');
        expect(option, findsOneWidget);
        await Scrollable.ensureVisible(tester.element(option), alignment: 0.2);
        await _until(
          tester,
          () => scoped(find.text('扩展选项 36')).evaluate().isNotEmpty,
          'last named option',
        );
      }
      final response = namedBody('tool.user-input.answer.$index.0');
      expect(response, findsOneWidget);
      await Scrollable.ensureVisible(tester.element(response), alignment: 0.5);
      final witness = answerText(answer);
      await _until(
        tester,
        () => witness.evaluate().length == 1,
        'answer for $header',
      );
      if (captureRequested) {
        await _until(tester, () async {
          if (witness.evaluate().length != 1) return false;
          await Scrollable.ensureVisible(
            tester.element(witness),
            alignment: 0.5,
          );
          return _receiptTextIsVisible(tester, receiptRoot, witness);
        }, 'stable screenshot position for $header');
        await capture(
          screenshot,
          'completed question receipt; expanded',
          'Original answer read through the external question directory.',
          receiptId: receipt.id,
          receiptBlockId: receipt.id,
        );
      }
    }
    final receiptLabels = AppLocalizations.of(tester.element(receiptRoot));
    final copy = scoped(
      find.byTooltip(receiptLabels.timelineUserInputCopyReceipt),
    );
    await _tap(tester, copy);
    String? copied;
    await _until(tester, () async {
      copied = (await Clipboard.getData(Clipboard.kTextPlain))?.text;
      return copied?.contains(_labelAnswer) ?? false;
    }, 'complete copy through the external receipt directory');
    expect(copied, contains(_notesAnswer));
    expect(copied, contains('扩展选项 36'));
    expect(copied, contains(_styleAnswer));
    expect(find.byType(ChatItemView), findsWidgets);

    report.addAll({
      'interactionLaidOut': true,
      'draftPreservedAndRestored': true,
      'continuationVisible': true,
      'receiptItemId': receipt.id,
      'receiptExpanded': true,
      'publicAnswersVisible': true,
      'externalDirectoryAndCopy': true,
      'parentProgramInternalReceiptExcluded': true,
    });
    assertionsPassed = true;
  }, timeout: const Timeout(Duration(minutes: 8)));
}

void _expectReceiptTextVisible(
  WidgetTester tester,
  Finder receipt,
  Finder witness,
) {
  expect(_receiptTextIsVisible(tester, receipt, witness), isTrue);
}

bool _receiptTextIsVisible(
  WidgetTester tester,
  Finder receipt,
  Finder witness,
) {
  final render = tester.renderObject<RenderBox>(witness);
  if (!render.attached || !render.hasSize || render.size.isEmpty) return false;
  final rect = tester.getRect(witness);
  final receiptRect = tester.getRect(receipt).inflate(1);
  if (!receiptRect.contains(rect.topLeft) ||
      !receiptRect.contains(rect.bottomRight)) {
    return false;
  }
  RenderObject? ancestor = render.parent;
  while (ancestor != null) {
    if ((ancestor is RenderClipRect || ancestor is RenderAbstractViewport) &&
        ancestor is RenderBox) {
      final viewport = (ancestor.localToGlobal(Offset.zero) & ancestor.size)
          .inflate(1);
      if (!viewport.contains(rect.topLeft) ||
          !viewport.contains(rect.bottomRight)) {
        return false;
      }
    }
    ancestor = ancestor.parent;
  }
  return true;
}

Future<void> _reportMissingQuestionControls({
  required WidgetTester tester,
  required AppGraph graph,
  required ProviderContainer container,
  required String? routeTargetThreadId,
  required Object originalError,
  required StackTrace originalStack,
}) async {
  final selection = graph.client.selection.state;
  final selectedThreadId = selection.selectedThreadId;
  final visibleThreadId = graph.client.conversations.visibleThreadId.value;
  final diagnosticThreadId =
      routeTargetThreadId ?? visibleThreadId ?? selectedThreadId;
  final session = diagnosticThreadId == null
      ? null
      : container.read(threadSessionStoreProvider(diagnosticThreadId));
  final composer = diagnosticThreadId == null
      ? null
      : container.read(
          composerViewModelProvider(
            ComposerTarget.thread(threadId: diagnosticThreadId),
          ),
        );
  final composerValue = switch (composer) {
    AsyncData(:final value) => value.thread,
    _ => null,
  };
  final latestTurn = session?.workspace?.lastTurn;
  int questionsIn(InteractionPayload payload) => switch (payload) {
    UserInputInteractionPayload(:final questions) => questions.length,
    _ => 0,
  };

  final summary = <String, Object?>{
    'event': 'question-controls-missing',
    'selectedThreadId': selectedThreadId,
    'visibleThreadId': visibleThreadId,
    'targetThreadId': routeTargetThreadId,
    'diagnosticThreadId': diagnosticThreadId,
    'session': session == null
        ? null
        : <String, Object?>{
            'threadId': session.threadId,
            'sync': <String, Object?>{
              'phase': session.sync.phase.name,
              'errorMessage': session.sync.errorMessage,
              'retryExhausted': session.sync.retryExhausted,
            },
            'hasSnapshot': session.hasSnapshot,
            'epoch': session.meta?.ownerEpoch,
            'revision': session.revision,
            'latestTurn': latestTurn == null
                ? null
                : <String, Object?>{
                    'turnId': latestTurn.turnId,
                    'threadId': latestTurn.threadId,
                    'revision': latestTurn.revision,
                    'status': latestTurn.state.status.name,
                    'activity': latestTurn.state.activity?.name,
                  },
            'interactions': [
              for (final interaction in session.interactions)
                <String, Object?>{
                  'id': interaction.id,
                  'kind': interaction.kind.name,
                  'revision': interaction.revision,
                  'payloadType': interaction.payload.runtimeType.toString(),
                  'questions': questionsIn(interaction.payload),
                },
            ],
          },
    'composerDockViewModel': composer == null
        ? null
        : <String, Object?>{
            'loading': composer.isLoading,
            'hasError': composer.hasError,
            'error': composer.error?.toString(),
            'threadId': composerValue?.row?.threadId,
            'executionClosed': composerValue?.executionClosed,
            'activeInteraction': composerValue?.activeInteraction == null
                ? null
                : <String, Object?>{
                    'id': composerValue!.activeInteraction!.id,
                    'kind': composerValue.activeInteraction!.kind.name,
                    'revision': composerValue.activeInteraction!.revision,
                    'payloadType': composerValue
                        .activeInteraction!
                        .payload
                        .runtimeType
                        .toString(),
                    'questions': questionsIn(
                      composerValue.activeInteraction!.payload,
                    ),
                  },
          },
    'widgets': <String, Object?>{
      'UserInputView': find.byType(UserInputView).evaluate().length,
      'Composer': find.byType(Composer).evaluate().length,
      'ComposerDockView': find.byType(ComposerDockView).evaluate().length,
    },
  };
  debugPrintSynchronously(
    'Question controls diagnostic:\n'
    '${const JsonEncoder.withIndent('  ').convert(summary)}',
  );
  debugDumpApp();
  debugPrintSynchronously(
    'Original question controls failure: $originalError\n$originalStack',
  );
  try {
    await capturePresentation(tester, 'question-controls-missing.png');
  } catch (captureError, captureStack) {
    debugPrintSynchronously(
      'Question controls diagnostic capture failure: '
      '$captureError\n$captureStack',
    );
    Error.throwWithStackTrace(
      StateError(
        'Question controls failed ($originalError), and diagnostic capture '
        'failed ($captureError)',
      ),
      StackTrace.fromString(
        'Original question controls failure:\n$originalStack\n'
        'Diagnostic capture failure:\n$captureStack',
      ),
    );
  }
}

Future<ChatItemPresentation> _questionReceipt(
  WidgetTester tester,
  AppGraph graph,
  String threadId,
  String questionTurnId,
  String questionInputId,
) async {
  final observed = TimelineObservation(tester, () {
    expect(graph.client.selection.state.selectedThreadId, threadId);
    return graph.timeline.lease(threadId)!;
  });
  // Resolving the nested interaction resumes the Program in the original Turn.
  final completed = await waitForCompletedTurn(
    feeds: graph.client.transport,
    threadId: threadId,
    matches: (head) => head.turnId == questionTurnId,
    description: 'canonical completed question Turn after submitting answers',
    timeout: const Duration(minutes: 3),
  );
  expect(completed.inputId, questionInputId);
  bool completedQuestion(TimelineStandaloneTool item) {
    if (item.turnId != questionTurnId ||
        item.toolName != 'request_user_input') {
      return false;
    }
    final payload = jsonDecode(item.payloadJson) as Map<String, Object?>;
    final meta = payload['meta'] as Map<String, Object?>;
    final state = meta['state'] as Map<String, Object?>;
    return state['kind'] == 'knownTerminal' && state['outcome'] == 'completed';
  }

  TimelineStandaloneTool? target;
  await _until(tester, () {
    final matches = observed.main
        .whereType<TimelineStandaloneTool>()
        .where(completedQuestion)
        .toList();
    expect(matches.length, lessThanOrEqualTo(1));
    target = matches.singleOrNull;
    return target != null;
  }, 'completed question interaction in independent Main status');
  final status = target!;
  expect(completedQuestion(status), isTrue);
  final lease = observed.lease;
  await _expectParentProgram(tester, observed, lease, questionTurnId);
  await _expectPublicBodyRefsReadable(lease, status.bodies, 'question receipt');
  final reason =
      'Canonical question receipt must restore through its original renderer: '
      '${status.id}/${status.callId}';
  // Inspect the real renderer for the Rust-owned standalone interaction receipt.
  await observed.reveal(observed.itemRow(status.id), status.id);
  late ChatItemPresentation receipt;
  await _until(tester, () {
    final row = observed.itemRow(status.id);
    if (row.evaluate().length != 1) return false;
    final value = tester.widget<ChatItemView>(row).item;
    if (value.compatibility != ChatItemCompatibility.current) return false;
    receipt = value;
    return true;
  }, 'canonical question receipt renderer');
  expect(receipt.id, status.id);
  expect(status.deferred, isNotNull);
  final catalog = receipt.contentCatalog;
  expect(catalog, isNotNull, reason: reason);
  expect(
    receipt.bodies.where((body) => body.key.startsWith('tool.user-input.')),
    isEmpty,
  );
  final directory = await lease.readEventContents(catalog!);
  expect(directory.next, isNotNull);
  final continued = await lease.readEventContents(
    catalog,
    cursor: directory.next,
  );
  expect(continued.contents, isNotEmpty);
  expect(observed.unit(receipt.id), same(status));
  expect(status.turnId, questionTurnId);
  expect(receipt.compatibility, ChatItemCompatibility.current, reason: reason);
  expect(receipt.type, 'tool');
  final invocation = receipt.data['invocation'] as Map<String, Object?>;
  expect(status.toolName, 'request_user_input');
  expect(invocation['toolCallId'], status.callId);
  expect(invocation['name'], 'request_user_input');
  final input = receipt.data['userInput'] as Map<String, Object?>;
  final questions = (input['questions'] as List).cast<Map<String, Object?>>();
  expect(questions.map((question) => question['id']), [
    'style',
    'notes',
    'label',
  ]);
  final state = input['state'] as Map<String, Object?>;
  expect(state['kind'], 'resolved');
  final answers = (state['answers'] as List).cast<Map<String, Object?>>();
  expect(answers.map((answer) => answer['questionId']), [
    'style',
    'notes',
    'label',
  ]);
  expect(answers.last['answerCount'], 1);
  expect(questions.last['optionCount'], 36);
  final answerPage = await lease.readEventContents(
    catalog,
    keys: const ['tool.user-input.answer.2.0'],
  );
  final answer = answerPage.contents.single;
  final window = await lease.readBodyWindow(answer, offset: 0, maxBytes: 64);
  expect(window.text, _labelAnswer);
  await _until(tester, () {
    return find
        .byKey(StudioDriverKeys.timelineUserInput(receipt.id))
        .evaluate()
        .isNotEmpty;
  }, 'laid out question history receipt');
  return receipt;
}

Future<void> _expectParentProgram(
  WidgetTester tester,
  TimelineObservation observed,
  TimelineDisplayLease lease,
  String turnId,
) async {
  late List<WorkGroupToolCall> programRows;
  await _until(tester, () async {
    final groups = observed.main.whereType<TimelineWorkGroup>().toList();
    programRows = [];
    for (final group in groups) {
      for (final head in (await lease.loadWorkGroupMembers(group)).members) {
        if (head.kind case ToolMemberHead(toolName: 'run_code')) {
          final detail = await lease.readWorkMember(
            head,
            isCurrent: () => true,
          );
          final member = detail.member;
          if (member is WorkGroupToolCall && member.turnId == turnId) {
            programRows.add(member);
          }
        }
      }
    }
    return programRows.any((row) => row.finishedAtMs != null);
  }, 'parent Program terminal in the original question Turn');

  // The strict fixture dispatches one Program in this Turn. Its call may
  // appear in more than one work group, but it has only one terminal row.
  expect(programRows.map((row) => row.callId).toSet().length, 1);
  final terminals = programRows.where((row) => row.finishedAtMs != null);
  expect(terminals.length, 1, reason: 'parent Program terminal rows');
  expect(terminals.single.status, 'succeeded');
  for (final row in programRows) {
    await _expectPublicBodyRefsReadable(lease, row.bodies, 'parent Program');
  }
}

Future<void> _expectPublicBodyRefsReadable(
  TimelineDisplayLease lease,
  Iterable<BodyRef> refs,
  String owner,
) async {
  for (final ref in refs) {
    final location = '$owner body ${ref.bodyKey}';
    expect(ref.bodyKey, isNot('native.tool-task.v2'), reason: location);
    if (ref.inlineText != null) continue;
    final body = BytesBuilder(copy: false);
    while (body.length < ref.byteLength) {
      final offset = body.length;
      final window = await lease.readBodyWindow(
        ref,
        offset: offset,
        maxBytes: timelineBodyWindowMaxBytes,
      );
      final encoded = window.bytesBase64;
      final bytes = encoded == null
          ? utf8.encode(window.text ?? '')
          : base64Decode(encoded);
      expect(window.offset, offset, reason: location);
      expect(window.totalBytes, ref.byteLength, reason: location);
      expect(
        bytes.length,
        inInclusiveRange(1, timelineBodyWindowMaxBytes),
        reason: location,
      );
      body.add(bytes);
      expect(body.length, lessThanOrEqualTo(ref.byteLength), reason: location);
      expect(window.eof, body.length == ref.byteLength, reason: location);
    }
  }
}

Future<void> _submitPrompt(WidgetTester tester, String prompt) async {
  final input = find.byKey(const ValueKey('composer-input'));
  await _until(tester, () => input.evaluate().isNotEmpty, 'composer');
  try {
    await tester.enterText(input, prompt);
    await tester.pump();
    expect(tester.widget<TextField>(input).controller!.text, prompt);
    await _tap(tester, find.byKey(const ValueKey('composer-submit')));
  } catch (_) {
    final composer = tester.widget<PromptComposerView>(
      find.byType(PromptComposerView),
    );
    debugPrintSynchronously(
      'Question submission failure: draft=${composer.state.composer.draft}, '
      'pending=${composer.state.composer.isSubmissionPending}, '
      'execution=${composer.state.execution?.id}/${composer.state.execution?.phase}, '
      'blocker=${composer.state.blocker}, failure=${composer.state.failure}',
    );
    rethrow;
  }
}

Future<void> _tap(WidgetTester tester, Finder finder) async {
  await _until(tester, () => finder.evaluate().isNotEmpty, finder.toString());
  await Scrollable.ensureVisible(tester.element(finder), alignment: 0.5);
  await tester.pump();
  await _until(
    tester,
    () => finder.hitTestable().evaluate().length == 1,
    'hittable $finder',
  );
  await tester.tap(finder);
  await tester.pump();
}

Future<void> _until(
  WidgetTester tester,
  FutureOr<bool> Function() ready,
  String description, {
  Duration timeout = const Duration(seconds: 60),
}) async {
  final clock = Stopwatch()..start();
  while (!await ready()) {
    if (clock.elapsed >= timeout) {
      fail('Timed out waiting for $description');
    }
    await tester.pump(const Duration(milliseconds: 50));
    expect(tester.takeException(), isNull);
  }
}
