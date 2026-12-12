import 'package:anywork_client/lifecycle.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart' show BaseHandler;

import '../infrastructure/demo/statistics/demo_agent_statistics_port.dart';
import '../infrastructure/demo/statistics/demo_statistics_feed.dart';
import '../infrastructure/demo/studio_demo_api.dart';
import '../infrastructure/frb/statistics/frb_agent_statistics_port.dart';
import '../infrastructure/frb/statistics/frb_statistics_feed.dart';
import '../infrastructure/frb/studio_api.dart';
import '../infrastructure/frb/studio_file_download.dart';
import '../infrastructure/frb/studio_update_api.dart';
import 'app_graph.dart';
import 'frb_startup_host.dart';
import 'studio_startup_host.dart';

/// Production composition root. The only module that names FRB adapters.
AppGraph createProductionAppGraph({
  ClientResourceTrace? resourceTrace,
  BaseHandler? bridgeHandler,
}) {
  final root = ClientScope(owner: 'application', resourceTrace: resourceTrace);
  final runtime = FrbRuntimeOwner(
    startupScope: root.child('startup'),
    bridgeHandler: bridgeHandler,
  );
  final content = root.child('transport-content');
  final progress = root.child('shutdown-progress');
  return AppGraph(
    scope: root.child('app'),
    closeLifecycleRoot: (budget) async {
      final report = await root.close(budget: budget);
      runtime.recordLifecycleCloseReport(report);
      return report;
    },
    transport: FrbStudioTransport(
      runtime: runtime,
      contentScope: content,
      progressScope: progress,
    ),
    acpBusinessPort: FrbAcpBusinessPort(ensureReady: runtime.ensureReady),
    desktopFiles: FrbDesktopFiles(runtime.ensureReady),
    fileDownloads: (threadId) =>
        ({required itemId, required index, required destination}) =>
            FrbTimelineFileDownload.start(
              ensureReady: runtime.ensureReady,
              threadId: threadId,
              itemId: itemId,
              index: index,
              destination: destination,
            ),
    statisticsFeed: const FrbStatisticsFeedPort(),
    agentStatistics: const FrbAgentStatisticsPort(),
    updateApi: FrbStudioUpdateApi(ensureReady: runtime.ensureReady),
    updatesEnabled:
        const bool.fromEnvironment('dart.vm.product') &&
        !const bool.fromEnvironment('ANYWORK_DEMO'),
    startupHost: FrbStudioStartupHost(runtime),
  );
}

/// In-process demo composition. Used by the demo entry and adapter tests.
AppGraph createDemoAppGraph() {
  final root = ClientScope(owner: 'demo-application');
  final transport = DemoStudioTransport(
    contentScope: root.child('transport-content'),
    lspActivityLoop: true,
  );
  return AppGraph(
    scope: root.child('app'),
    closeLifecycleRoot: (budget) => root.close(budget: budget),
    transport: transport,
    statisticsFeed: DemoStatisticsFeedPort(),
    agentStatistics: DemoAgentStatisticsPort(
      readRuntime: transport.statisticsRuntime,
    ),
    startupHost: ImmediateStudioStartupHost(),
  );
}
