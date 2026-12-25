import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/composer.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_start_composer_connector.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_input_state.dart';
import 'package:anywork/src/features/conversation/composer/state/composer_view_state.dart';
import 'package:anywork/src/features/conversation/composer/view_models/composer_view_model.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/settings_store.dart';
import 'package:anywork/src/presentation/providers/typed_observation.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/skill_completion.dart';
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../support/chat_fixtures.dart';
import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

// Skill names are independent of workspace IDs: the backend accepts ASCII
// alphanumeric characters, "-", "_" and ".", with at most 64 characters.
const _firstName = 'office-docx';
const _secondName = 'office-pptx';

Finder get _candidateRows => find.descendant(
  of: find.byKey(SkillCompletion.optionsKey),
  matching: find.byType(ListTile),
);

Finder _candidate(String name) => find.descendant(
  of: find.byKey(SkillCompletion.optionsKey),
  matching: find.text('\$$name'),
);

void main() {
  testWidgets('Native 新会话只观察目标工作区已发布目录，不依赖设置页', (tester) async {
    final fixture = await _Assembly.open(tester);
    final id = fixture.graph.client.selection.state.selectedProjectId!;
    fixture.transport.catalogs[id] = _catalog(id, [
      _skill(_firstName),
      _skill('office-private', userInvocable: false),
    ]);
    expect(
      fixture.container.read(settingsStoreProvider).canonical?.skills.enabled,
      isTrue,
    );
    await fixture.openStart(tester, id);
    await fixture.enterQuery(tester);
    expect(_candidate(_firstName), findsOneWidget);
    expect(_candidate('office-private'), findsNothing);
    expect(fixture.transport.observationTargets, contains(id));
    fixture.expectObservationOnly();
    await fixture.close(tester);
  });

  testWidgets('目录需求只随有效聚焦技能词创建，退出后释放且迟到帧不复活', (tester) async {
    final fixture = await _Assembly.open(tester);
    final id = fixture.graph.client.selection.state.selectedProjectId!;
    fixture.transport.catalogs[id] = _catalog(id, [_skill(_firstName)]);
    await fixture.openStart(tester, id);
    final field = find.byKey(StudioDriverKeys.composerInput);
    final editor = tester.state(find.byType(EditableText));
    int demand() =>
        fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(id);
    Future<void> expectReleased() async {
      await pumpClientUntil(
        tester,
        () => demand() == 0,
        'release skill demand',
      );
      expect(_candidateRows, findsNothing);
      await fixture.publish(tester, id, [_skill(_firstName)]);
      expect(demand(), 0);
      expect(_candidateRows, findsNothing);
    }

    expect(demand(), 0);
    expect(fixture.transport.observationTargets, isEmpty);
    await tester.enterText(field, '普通文本');
    await tester.pumpAndSettle();
    expect(demand(), 0);
    await fixture.enterQuery(tester);
    expect(demand(), 1);
    expect(tester.state(find.byType(EditableText)), same(editor));
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await expectReleased();

    await fixture.enterQuery(tester, r'$office');
    expect(demand(), 1);
    final focus = tester.widget<TextField>(field).focusNode!;
    focus.unfocus();
    await tester.pumpAndSettle();
    await expectReleased();
    focus.requestFocus();
    await tester.pumpAndSettle();
    await pumpClientUntil(tester, () => demand() == 1, 'refocus skill demand');
    await tester.tap(_candidate(_firstName));
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(field).controller!.text, r'$office-docx ');
    expect(focus.hasFocus, isTrue);
    await expectReleased();

    await fixture.enterQuery(tester, r'$office');
    await tester.enterText(field, '普通文本');
    await tester.pumpAndSettle();
    await expectReleased();

    // A valid-looking word under active IME composition must not observe.
    await tester.tap(field);
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: r'$office',
        selection: TextSelection.collapsed(offset: 7),
        composing: TextRange(start: 1, end: 7),
      ),
    );
    await tester.pumpAndSettle();
    expect(demand(), 0);
    tester.testTextInput.updateEditingValue(
      const TextEditingValue(
        text: r'$office',
        selection: TextSelection.collapsed(offset: 7),
      ),
    );
    await tester.pumpAndSettle();
    await pumpClientUntil(tester, () => demand() == 1, 'composition committed');
    expect(_candidate(_firstName), findsOneWidget);

    // Queue a catalog frame and editor refresh, then retire the word before paint.
    final publication = fixture.transport.publish(id);
    tester.widget<TextField>(field).controller!.text = '不再补全';
    await publication;
    await tester.pumpAndSettle();
    await expectReleased();
    expect(tester.state(find.byType(EditableText)), same(editor));
    await fixture.close(tester);
  });

  testWidgets('页面被覆盖即释放目录，即使不请求覆盖页焦点', (tester) async {
    final fixture = await _Assembly.open(tester);
    final id = fixture.graph.client.selection.state.selectedProjectId!;
    fixture.transport.catalogs[id] = _catalog(id, [_skill(_firstName)]);
    await fixture.openStart(tester, id);
    await fixture.enterQuery(tester);
    final field = find.byKey(StudioDriverKeys.composerInput);
    final input = tester.widget<TextField>(field);
    final navigator = Navigator.of(tester.element(field));
    final covered = navigator.push<void>(
      MaterialPageRoute<void>(
        requestFocus: false,
        builder: (_) => const Scaffold(body: Text('覆盖页')),
      ),
    );
    await tester.pumpAndSettle();
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(
            id,
          ) ==
          0,
      'covered Composer releases its catalog independently of focus',
    );
    expect(find.byKey(SkillCompletion.optionsKey), findsNothing);
    navigator.pop();
    await covered;
    await tester.pumpAndSettle();
    if (!input.focusNode!.hasFocus) await tester.tap(field);
    await tester.pumpAndSettle();
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(
                id,
              ) ==
              1 &&
          _candidate(_firstName).evaluate().isNotEmpty,
      'uncovered skill word restores observation',
    );
    expect(tester.widget<TextField>(field).controller, same(input.controller));
    expect(input.controller!.text, r'$');
    expect(_candidate(_firstName), findsOneWidget);
    await fixture.close(tester);
  });

  testWidgets('ACP 新会话有效技能词也不订阅 Native 目录', (tester) async {
    final fixture = await _Assembly.open(tester, withAcpAccount: true);
    final id = fixture.graph.client.selection.state.selectedProjectId!;
    await fixture.openStart(tester, id);
    await pumpClientUntil(
      tester,
      () => fixture.graph.accounts.state.value.accounts.any(
        (account) =>
            account.identity.accountId == 'acp-demo' &&
            account.acpConnectionRevision != null,
      ),
      'seeded ACP account and connection revision admitted',
    );
    fixture.graph.client.drafts.startDraft.setAcpService(id, 'acp-demo');
    await pumpClientUntil(
      tester,
      () =>
          fixture
              .graph
              .client
              .drafts
              .startDraft
              .acpConfiguration
              .value
              ?.snapshot
              ?.accountId ==
          'acp-demo',
      'ACP draft configuration ready before editing',
    );
    await tester.pumpAndSettle();
    expect(find.byType(AcpStartComposerConnector), findsOneWidget);
    final field = find.byType(TextField);
    await tester.enterText(field, r'$office');
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(field).controller!.text, r'$office');
    expect(
      fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(id),
      0,
    );
    expect(fixture.transport.observationTargets, isEmpty);
    expect(_candidateRows, findsNothing);
    fixture.expectObservationOnly();
    await fixture.close(tester);
  });

  testWidgets('冷恢复不激活工作区；目录未发布时普通输入，迟到发布自动补全', (tester) async {
    final fixture = await _Assembly.open(tester);
    final graph = fixture.graph;
    const id = 'thread-main';
    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.selectThread(id),
      'restore Native selection',
    );
    graph.timeline.updateReadDemand(chatDemand);
    graph.setConversationPageVisible(true);
    await pumpClientUntil(
      tester,
      () => graph.client.conversations.session(id).state.hasSnapshot,
      'Native history without catalog preparation',
    );
    final row = graph.client.conversations.session(id).state.directoryRow!;
    await fixture.mount(tester, ComposerTarget.thread(threadId: id));
    await fixture.enterQuery(tester, '请分析资料，使用 \$office');
    expect(_candidateRows, findsNothing);
    expect(
      tester
          .widget<TextField>(find.byKey(StudioDriverKeys.composerInput))
          .controller!
          .text,
      '请分析资料，使用 \$office',
    );
    fixture.expectObservationOnly();

    await fixture.publish(tester, row.workspaceId, [_skill(_firstName)]);
    expect(_candidate(_firstName), findsOneWidget);
    expect(fixture.transport.observationTargets, contains(row.workspaceId));
    await tester.tap(_candidate(_firstName));
    await tester.pumpAndSettle();
    final field = tester.widget<TextField>(
      find.byKey(StudioDriverKeys.composerInput),
    );
    expect(field.controller!.text, '请分析资料，使用 \$office-docx ');
    expect(field.focusNode!.hasFocus, isTrue);
    expect(graph.client.conversations.session(id).state.hasSnapshot, isTrue);
    fixture.expectObservationOnly();
    await fixture.close(tester);
  });

  testWidgets('未就绪、空目录、禁用不显示候选，也不把其他 ListTile 当候选', (tester) async {
    final fixture = await _Assembly.open(tester);
    final id = fixture.graph.client.selection.state.selectedProjectId!;
    await fixture.openStart(tester, id);
    await fixture.enterQuery(tester);
    expect(_candidateRows, findsNothing);

    await fixture.publish(tester, id, const []);
    expect(_candidateRows, findsNothing);
    await fixture.publish(tester, id, [_skill('allowed'), _skill('blocked')]);
    expect(_candidate('allowed'), findsOneWidget);
    fixture.policy(const SkillsSettingsView(disabled: ['blocked']));
    await tester.pumpAndSettle();
    expect(_candidate('allowed'), findsOneWidget);
    expect(_candidate('blocked'), findsNothing);
    final editor = tester.state(find.byType(EditableText));
    final field = tester.widget<TextField>(
      find.byKey(StudioDriverKeys.composerInput),
    );
    fixture.policy(const SkillsSettingsView(enabled: false));
    await tester.pumpAndSettle();
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(
            id,
          ) ==
          0,
      'disabled skills release their catalog',
    );
    expect(_candidateRows, findsNothing);
    expect(field.focusNode!.hasFocus, isTrue);
    expect(field.controller!.text, r'$');
    await fixture.publish(tester, id, [_skill('allowed'), _skill('blocked')]);
    expect(_candidateRows, findsNothing);
    fixture.policy(const SkillsSettingsView(disabled: ['blocked']));
    await tester.pumpAndSettle();
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(
                id,
              ) ==
              1 &&
          _candidate('allowed').evaluate().isNotEmpty,
      'reenabled skills reacquire the published catalog',
    );
    expect(_candidate('blocked'), findsNothing);
    expect(tester.state(find.byType(EditableText)), same(editor));
    expect(field.focusNode!.hasFocus, isTrue);
    expect(field.controller!.text, r'$');
    fixture.expectObservationOnly();
    await fixture.close(tester);
  });

  testWidgets('切换工作区不借用旧目录；旧工作区迟到发布不覆盖当前输入', (tester) async {
    final fixture = await _Assembly.open(tester);
    try {
      final first = fixture.graph.client.selection.state.selectedProjectId!;
      fixture.transport.catalogs[first] = _catalog(first, [_skill(_firstName)]);
      await fixture.openStart(tester, first);
      await fixture.enterQuery(tester);
      expect(_candidate(_firstName), findsOneWidget);
      fixture.expectObservationOnly();
      await pumpClientFuture(
        tester,
        fixture.graph.client.directoryCommands.beginStandaloneThread(),
        'prepare canonical standalone workspace',
      );
      final second = fixture.graph.client.selection.state.selectedProjectId!;
      expect(second, isNot(first));
      expect(second, 'project-standalone');
      fixture.expectObservationOnly(expectedActivations: [second]);
      await fixture.openStart(tester, second);
      await fixture.enterQuery(tester);
      expect(_candidateRows, findsNothing);
      expect(
        fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(
          first,
        ),
        0,
      );
      expect(
        fixture.graph.client.observations.demandCount<SkillsStateSnapshot>(
          second,
        ),
        1,
      );
      fixture.expectObservationOnly(expectedActivations: [second]);
      await fixture.publish(tester, first, [_skill('old-scope')]);
      expect(_candidate('old-scope'), findsNothing);
      expect(_candidate(_firstName), findsNothing);
      await fixture.publish(tester, second, [_skill(_secondName)]);
      expect(_candidate(_secondName), findsOneWidget);
      expect(
        fixture.transport.observationTargets,
        containsAll([first, second]),
      );

      // A mismatched payload is rejected by the normal SDK observation binding.
      fixture.transport.catalogs[second] = _catalog(first, [
        _skill('wrong-scope'),
      ]);
      await fixture.publishFrame(tester, second);
      expect(_candidate('wrong-scope'), findsNothing);
      expect(_candidateRows, findsNothing);
      fixture.expectObservationOnly(expectedActivations: [second]);
    } finally {
      await fixture.close(tester);
    }
  });

  testWidgets('已有 Native 元数据未到达时工作区和目录双空不崩溃', (tester) async {
    const target = ComposerTarget.thread(threadId: 'pending');
    final fixture = await _Assembly.open(tester, pendingTarget: target);
    expect(fixture.graph.client.settings.state.canonical, isNotNull);
    await fixture.mount(tester, target);
    expect(tester.takeException(), isNull);
    expect(fixture.transport.observationTargets, isEmpty);
    fixture.expectObservationOnly();
    await fixture.close(tester);
  });
}

class _PendingComposer extends ComposerViewModel {
  @override
  ComposerViewState build(ComposerTarget target) => const ComposerViewState(
    input: ComposerInputState(
      composer: ComposerThreadState.idle(),
      enabled: false,
      nowMs: 0,
    ),
    thread: ComposerDockViewState(
      row: null,
      hasSnapshot: false,
      revision: 0,
      composer: ComposerThreadState.idle(),
      activeInteraction: null,
      turn: null,
      execution: null,
      continuation: null,
      stopCommand: null,
      continueCommand: null,
      storage: null,
      recoveryIssue: null,
      executionClosed: false,
      childInteractions: [],
      childInteractionSync: null,
      childInteractionSources: {},
      modelRoute: null,
      routePending: false,
      routeFailure: null,
      workflow: null,
      accounts: [],
      settingsLoaded: true,
    ),
  );
}

class _Assembly {
  _Assembly(this.graph, this.transport, this.container);

  final AppGraph graph;
  final _SkillTransport transport;
  final ProviderContainer container;
  bool _closed = false;
  bool _containerDisposed = false;
  String? _visibleWorkspace;

  void _disposeContainer() {
    if (_containerDisposed) return;
    _containerDisposed = true;
    container.dispose();
  }

  void expectObservationOnly({List<String> expectedActivations = const []}) {
    expect(transport.activations, expectedActivations);
    expect(transport.explicitDiscoveries, 0);
    expect(transport.directReads, 0);
  }

  static Future<_Assembly> open(
    WidgetTester tester, {
    ComposerTarget? pendingTarget,
    bool withAcpAccount = false,
  }) async {
    final transport = _SkillTransport();
    if (withAcpAccount) {
      await pumpClientFuture(
        tester,
        transport.saveAcpAccount(
          const AcpAccountUpdateView(
            accountId: 'acp-demo',
            name: 'Skill completion ACP fixture',
            command: 'fixture-acp',
          ),
          operationId: const OperationId('skill-assembly-acp-account'),
          expectedDocumentRevision: null,
        ),
        'seed a real demo ACP account before bootstrap',
      );
    }
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
      clientId: 'skill-assembly',
    );
    final container = ProviderContainer(
      overrides: [
        appGraphProvider.overrideWithValue(graph),
        if (pendingTarget != null)
          composerViewModelProvider(pendingTarget)
              .overrideWith(_PendingComposer.new),
      ],
    );
    final fixture = _Assembly(graph, transport, container);
    addTearDown(() async {
      if (fixture._closed) return;
      fixture._disposeContainer();
      final report = await pumpClientFuture(
        tester,
        graph.close(budget: testCloseBudget()),
        'close skill assembly after test failure',
      );
      expect(report.complete, isTrue, reason: _describeClose(report));
      expect(transport.activeSkillSources, 0);
    });
    await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
    return fixture;
  }

  Future<void> openStart(WidgetTester tester, String id) async {
    await pumpClientFuture(
      tester,
      graph.client.directoryCommands.beginNewThread(workspaceId: id),
      'navigate to Native new conversation',
    );
    await pumpClientFuture(
      tester,
      graph.client.drafts.startDraft.open(id),
      'start draft',
    );
    await mount(tester, ComposerTarget.start(workspaceId: id));
  }

  Future<void> mount(WidgetTester tester, ComposerTarget target) async {
    _visibleWorkspace = switch (target) {
      StartComposerTarget(:final workspaceId) => workspaceId,
      ThreadComposerTarget(:final threadId) =>
        graph.client.conversations
            .sessionState(threadId)
            ?.directoryRow
            ?.workspaceId,
    };
    await tester.pumpWidget(
      UncontrolledProviderScope(
        container: container,
        child: MaterialApp(
          theme: pureStudioTheme(locale: const Locale('zh')),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: Align(
              alignment: Alignment.bottomCenter,
              child: Composer(target: target),
            ),
          ),
        ),
      ),
    );
    final workspaceId = _visibleWorkspace;
    if (workspaceId != null) {
      await pumpClientUntil(
        tester,
        () => find.byKey(StudioDriverKeys.composerInput).evaluate().isNotEmpty,
        'production Composer editor',
      );
    }
    await tester.pumpAndSettle();
  }

  Future<void> enterQuery(WidgetTester tester, [String text = '\$']) async {
    await tester.enterText(find.byKey(StudioDriverKeys.composerInput), text);
    await tester.pumpAndSettle();
    final id = _visibleWorkspace;
    if (id != null) {
      await pumpClientUntil(
        tester,
        () => container.read(observe<SkillsStateSnapshot>(id)).hasValue,
        'Skills baseline after a focused skill word requests observation',
      );
      await tester.pumpAndSettle();
    }
  }

  void policy(SkillsSettingsView skills) {
    final current = graph.client.settings.state.canonical!;
    graph.client.acceptSettingsSnapshot(
      SettingsStateSnapshot(
        revision: current.revision + 1,
        modeModelRoutes: current.modeModelRoutes,
        skills: skills,
      ),
    );
  }

  Future<void> publish(
    WidgetTester tester,
    String workspaceId,
    List<SkillSummaryView> skills,
  ) async {
    transport.catalogs[workspaceId] = _catalog(workspaceId, skills);
    await publishFrame(tester, workspaceId);
  }

  Future<void> publishFrame(WidgetTester tester, String workspaceId) async {
    await pumpClientFuture(
      tester,
      transport.publish(workspaceId),
      'publish catalog',
    );
    if (workspaceId == _visibleWorkspace &&
        graph.client.observations.demandCount<SkillsStateSnapshot>(
              workspaceId,
            ) >
            0) {
      await pumpClientUntil(tester, () {
        final state = container.read(observe<SkillsStateSnapshot>(workspaceId));
        return state.phase == ObservationPhase.failed ||
            state.stamp?.revision == transport.revision;
      }, 'Skills frame admitted by the production observation');
    }
    await tester.pumpAndSettle();
  }

  Future<void> close(WidgetTester tester) async {
    await tester.pumpWidget(const SizedBox.shrink());
    _disposeContainer();
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: testCloseBudget()),
      'close skill assembly',
    );
    expect(report.complete, isTrue, reason: _describeClose(report));
    expect(transport.activeSkillSources, 0);
    _closed = true;
  }
}

String _describeClose(CloseReport report) => report.unresolved
    .map((resource) {
      final stages = resource.stages
          .map(
            (stage) =>
                'owner=${stage.owner}, phase=${stage.phase.name}, '
                'scope=${stage.scopePath.join('/')}, pending=${stage.pending}, '
                'error=${stage.error}, stack=${stage.stackTrace}',
          )
          .join('\n');
      return 'resource=${resource.resourceId}, owner=${resource.owner}, '
          'reason=${resource.reason}\n$stages';
    })
    .join('\n');

class _SkillTransport extends RecordingDemoTransport {
  final catalogs = <String, SkillsStateSnapshot>{};
  final observationTargets = <String>[];
  final activations = <String>[];
  final _topics = <String, Set<StreamController<ObservationRawFrame>>>{};
  int explicitDiscoveries = 0;
  int directReads = 0;
  int _revision = 1;
  int get revision => _revision;

  int get activeSkillSources =>
      _topics.values.fold(0, (count, sources) => count + sources.length);

  SkillsStateSnapshot _snapshot(String workspaceId) =>
      catalogs[workspaceId] ??
      SkillsStateSnapshot.fromState(
        workspaceId: workspaceId,
        state: const UninitializedObservedResource(updatedAt: 0),
      );

  ObservationRawFrame _frame(String workspaceId) => ObservationRawSnapshot(
    stamp: ResourceStamp(
      resourceKey: StudioObservation.skills.requestFor(workspaceId).resourceKey,
      ownerEpoch: 'skill-assembly',
      revision: _revision,
    ),
    payload: _snapshot(workspaceId),
  );

  // Demo's normal Skills observation bypasses readSkillsState. Replace only
  // this source through the existing owned-frame seam, not the Client/provider.
  @override
  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) {
    if (StudioObservation.of(topic) != StudioObservation.skills) {
      return upstream;
    }
    final id = topic.key as String;
    observationTargets.add(id);
    late StreamController<ObservationRawFrame> controller;
    controller = StreamController<ObservationRawFrame>(
      onListen: () => controller.add(_frame(id)),
      onCancel: () {
        final sources = _topics[id];
        sources?.remove(controller);
        if (sources?.isEmpty ?? false) _topics.remove(id);
      },
    );
    (_topics[id] ??= {}).add(controller);
    return TestObservationFrames.controller(controller);
  }

  @override
  Future<void> activateProject(String workspaceId) async {
    activations.add(workspaceId);
    await super.activateProject(workspaceId);
  }

  @override
  Future<SkillsStateSnapshot> readSkillsState(String workspaceId) async {
    directReads++;
    return _snapshot(workspaceId);
  }

  @override
  Future<SkillsStateSnapshot> discoverSkills(String workspaceId) {
    explicitDiscoveries++;
    return super.discoverSkills(workspaceId);
  }

  // Simulates an already-published backend catalog; no discovery command.
  Future<void> publish(String workspaceId) {
    final previous = catalogs[workspaceId]!;
    catalogs[workspaceId] = _catalog(
      previous.workspaceId,
      previous.summaries,
      revision: ++_revision,
    );
    for (final source in List.of(
      _topics[workspaceId] ?? const <StreamController<ObservationRawFrame>>{},
    )) {
      source.add(_frame(workspaceId));
    }
    return Future.value();
  }
}

SkillsStateSnapshot _catalog(
  String workspaceId,
  List<SkillSummaryView> skills, {
  int revision = 1,
}) => SkillsStateSnapshot.fromState(
  workspaceId: workspaceId,
  state: ReadyObservedResource(
    revision: revision,
    updatedAt: 0,
    lastCheckedAt: null,
    value: SkillsStateData(
      configFingerprint: 'assembly',
      catalogRevision: revision,
      skills: skills.map((skill) => skill.name).toList(),
      warnings: const [],
      summaries: skills,
    ),
  ),
);

SkillSummaryView _skill(String name, {bool userInvocable = true}) =>
    SkillSummaryView(
      name: name,
      description: '生产装配回归用合成技能',
      source: 'project',
      providerId: 'assembly',
      modelInvocable: true,
      userInvocable: userInvocable,
      resourceBase: const SkillResourceBaseView(
        SkillResourceBaseKind.opaque,
        'assembly',
      ),
    );
