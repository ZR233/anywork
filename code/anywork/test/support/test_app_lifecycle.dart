import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observation_requests.dart';

import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/domain/timeline_file_download.dart';
import 'package:anywork_client/desktop_files.dart';
import 'package:anywork/src/app/studio_startup_host.dart';

import 'fake_studio/studio_demo_api.dart';

import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/acp_ports.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:anywork_client/studio_client.dart';

import 'package:flutter_test/flutter_test.dart';

import '../../../anywork_client/test/support/agent_statistics_fake_port.dart'
    show FakeAgentStatisticsPort;
import '../../../anywork_client/test/support/timeline_transport.dart'
    show TestConversationTransport;
import 'test_resource_owners.dart';

export 'package:anywork_client/lifecycle.dart';

abstract interface class TestLifecycleOwner {
  ClientScope get lifecycleRoot;
}

class TestDemoStudioTransport extends DemoStudioTransport
    implements TestLifecycleOwner {
  TestDemoStudioTransport({
    bool lspActivityLoop = false,
    ClientScope? lifecycleRoot,
    AccountCatalogView accountCatalog = demoAccountCatalogFixture,
  }) : this._(
         lifecycleRoot ?? ClientScope(owner: 'test-application'),
         lspActivityLoop,
         accountCatalog,
       );

  TestDemoStudioTransport._(
    this.lifecycleRoot,
    bool lspActivityLoop,
    AccountCatalogView accountCatalog,
  ) : super(
        contentScope: lifecycleRoot.child('transport'),
        lspActivityLoop: lspActivityLoop,
        accountCatalog: accountCatalog,
      ) {
    addTearDown(() async {
      final report = await lifecycleRoot.close(budget: testCloseBudget());
      expect(report.complete, isTrue, reason: '${report.unresolved}');
    });
  }

  @override
  final ClientScope lifecycleRoot;

  void emitRecovery(RecoveryStateSnapshot snapshot) =>
      publishRecovery(snapshot);

  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) => upstream;

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> topic, {
    required ClientResourceId resourceId,
  }) async {
    final source = await super.open(topic, resourceId: resourceId);
    final upstream = TestObservationFrames.stream(_readObservation(source));
    final mapped = testObservationFrames(topic, upstream);
    if (identical(mapped, upstream)) return source;
    return ownTestObservation(
      contentScope,
      resourceId,
      mapped.frames,
      requestSource: () {
        source.requestClose();
        mapped.requestClose();
      },
      closeSource: () async {
        await Future.wait([mapped.close(), source.close()]);
      },
      retrySource: () async {
        await Future.wait([mapped.close(), source.retryClose()]);
      },
    );
  }
}

Stream<ObservationRawFrame> _readObservation(ObservationSource source) async* {
  while (true) {
    final frame = await source.next();
    if (frame is ObservationRawClosed) return;
    yield frame;
  }
}

final class TestObservationFrames {
  TestObservationFrames.stream(this.frames) : _controller = null;
  TestObservationFrames.controller(
    StreamController<ObservationRawFrame> controller,
  ) : frames = controller.stream,
      _controller = controller;

  final Stream<ObservationRawFrame> frames;
  final StreamController<ObservationRawFrame>? _controller;
  Future<void>? _closing;

  void requestClose() {
    if (_closing != null) return;
    final controller = _controller;
    if (controller == null) return;
    final hadListener = controller.hasListener;
    final closed = controller.close();
    // Mark an unconsumed scripted source closed without waiting for a listener
    // that was never transferred to the SDK. A real listener must acknowledge.
    _closing = hadListener ? closed : Future.value();
  }

  Future<void> close() {
    requestClose();
    return _closing ?? Future.value();
  }
}

ClientScope _transportRoot(StudioTransport transport) => switch (transport) {
  TestLifecycleOwner(:final lifecycleRoot) => lifecycleRoot,
  TestConversationTransport(:final lifecycleScope) => lifecycleScope,
  _ => throw StateError('Test transport must expose its lifecycle root'),
};

AppGraph testAppGraph({
  required StudioTransport transport,
  required StatisticsFeedPort statisticsFeed,
  String? clientId,
  StudioUpdateApi? updateApi,
  bool updatesEnabled = false,
  AccountFeedPort? accountFeed,
  AccountConfigurationPort? accountConfiguration,
  AccountModelsPort? accountModels,
  AccountUsagePort? accountUsage,
  AcpPort? acpPort,
  AcpBusinessPort? acpBusinessPort,
  AgentStatisticsPort? agentStatistics,
  StudioStartupHost? startupHost,
  DesktopFiles? desktopFiles,
  TimelineFileDownloadStart Function(String)? fileDownloads,
  ObservationTransport? observationTransport,
}) {
  final root = _transportRoot(transport);
  return AppGraph(
    scope: root.child('app'),
    closeLifecycleRoot: (budget) => root.close(budget: budget),
    transport: transport,
    observationTransport:
        observationTransport != null && transport is ObservationTransport
        ? _TokenSpeedOverride(
            observationTransport,
            transport as ObservationTransport,
          )
        : (transport is ObservationTransport
              ? null
              : DemoStudioTransport(
                  contentScope: root.child('test-observations'),
                )),
    statisticsFeed: statisticsFeed,
    // A graph without scripted agent facts still answers every identity.
    agentStatistics: agentStatistics ?? FakeAgentStatisticsPort(),
    clientId: clientId,
    updateApi: updateApi,
    updatesEnabled: updatesEnabled,
    accountFeed: accountFeed,
    accountConfiguration: accountConfiguration,
    accountModels: accountModels,
    accountUsage: accountUsage,
    acpPort: acpPort,
    acpBusinessPort: acpBusinessPort,
    startupHost: startupHost,
    desktopFiles: desktopFiles,
    fileDownloads: fileDownloads,
  );
}

AnyworkClient testAnyworkClient({
  required StudioTransport transport,
  required String clientId,
  SettingsWriteCoordinator? settingsWrites,
  MutationBoard? mutationBoard,
  AccountDomainResources? accountDomains,
  AcpBusinessPort? acpBusinessPort,
  StudioUpdateApi? updateApi,
  bool updatesEnabled = false,
  int Function()? threadCommandsClock,
}) {
  final root = _transportRoot(transport);
  addTearDown(() async {
    final report = await root.close(budget: testCloseBudget());
    expect(report.complete, isTrue, reason: describeTestCloseReport(report));
  });
  return AnyworkClient(
    scope: root.child('client'),
    observations: composeObservationClient(
      bindings: createStudioObservationBindings(),
      transport: transport is ObservationTransport
          ? transport as ObservationTransport
          : DemoStudioTransport(contentScope: root.child('test-observations')),
      scope: root.child('observations'),
    ),
    transport: transport,
    clientId: clientId,
    settingsWrites: settingsWrites,
    mutationBoard: mutationBoard,
    accountDomains: accountDomains,
    acpBusinessPort: acpBusinessPort,
    updateApi: updateApi,
    updatesEnabled: updatesEnabled,
    threadCommandsClock: threadCommandsClock,
  );
}

ClientCloseBudget testCloseBudget() =>
    ClientCloseBudget(const Duration(seconds: 5));

String describeTestCloseReport(CloseReport report) => report.unresolved
    .map(
      (resource) => [
        'id=${resource.resourceId} owner=${resource.owner} '
            'ownership=${resource.ownership} attempt=${resource.attemptId.value} '
            'reason=${resource.reason}',
        for (final stage in resource.stages)
          '  phase=${stage.phase} owner=${stage.owner} '
              'ownership=${stage.ownership} path=${stage.scopePath.join('/')} '
              'pending=${stage.pending} error=${stage.error}\n'
              '${stage.stackTrace ?? ''}',
      ].join('\n'),
    )
    .join('\n');

Matcher get isDartResourceCloseClean => isA<DartResourceCloseResult>()
    .having((result) => result.resources.complete, 'resources complete', isTrue)
    .having((result) => result.issues, 'transport issues', isEmpty);

ClientCloseBudget testBudgetUntil(DateTime deadline) {
  final remaining = deadline.difference(DateTime.now());
  return ClientCloseBudget(remaining.isNegative ? Duration.zero : remaining);
}

final class _TokenSpeedOverride implements ObservationTransport {
  const _TokenSpeedOverride(this.statistics, this.studio);
  final ObservationTransport statistics;
  final ObservationTransport studio;

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) {
    final topic = StudioObservation.of(request);
    return (topic == StudioObservation.tokenSpeed ||
                topic == StudioObservation.agentStatistics
            ? statistics
            : studio)
        .open(request, resourceId: resourceId);
  }
}
