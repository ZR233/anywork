import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/studio_startup_host.dart';
import 'package:anywork_client/lifecycle.dart';

import 'statistics/demo_agent_statistics_port.dart';
import 'statistics/demo_statistics_feed.dart';
import 'studio_demo_api.dart';

/// In-process fake AppGraph for widget and adapter tests.
AppGraph createFakeAppGraph() {
  final root = ClientScope(owner: 'test-application');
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
