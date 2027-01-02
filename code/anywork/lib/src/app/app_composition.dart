import 'package:anywork_client/lifecycle.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart' show BaseHandler;

import '../infrastructure/frb/statistics/frb_agent_statistics_port.dart';
import '../infrastructure/frb/statistics/frb_statistics_feed.dart';
import '../infrastructure/frb/studio_api.dart';
import '../infrastructure/frb/studio_file_download.dart';
import '../infrastructure/frb/studio_speech.dart';
import '../infrastructure/frb/studio_update_api.dart';
import 'app_graph.dart';
import 'frb_startup_host.dart';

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
  final app = root.child('app');
  return AppGraph(
    scope: app,
    speech: app.acquireLease<FrbSpeechPort>(
      'speech',
      () => FrbSpeechPort(runtime.ensureReady),
    ),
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
    statisticsFeed: FrbStatisticsFeedPort(ensureReady: runtime.ensureReady),
    agentStatistics: FrbAgentStatisticsPort(ensureReady: runtime.ensureReady),
    updateApi: FrbStudioUpdateApi(ensureReady: runtime.ensureReady),
    updatesEnabled: const bool.fromEnvironment('dart.vm.product'),
    startupHost: FrbStudioStartupHost(runtime),
  );
}
