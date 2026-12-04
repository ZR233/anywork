import 'frb_billing_converters.dart';

import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

import '../../../rust/api/studio/statistics/agent.dart' as frb_statistics;
import '../../../rust/api/studio/statistics/types/agent.dart' as frb_types;
import '../../../rust/api/studio/types/error.dart' as frb_error;
import 'frb_agent_statistics_converters.dart';
import 'frb_statistics_bridge.dart';

/// Native per-agent statistics adapter over the typed query and feed
/// entrances. It only translates: every answer is the committed or live fact
/// of the runtime owner, and an identity the runtime does not know is
/// [AgentStatisticsNotFound] rather than a failure.
final class FrbAgentStatisticsPort implements AgentStatisticsPort {
  const FrbAgentStatisticsPort();

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsFeed>> openFeed(
    AgentKey agent,
  ) => _answer(
    agent,
    () async => FrbAgentStatisticsFeed(
      await frb_statistics.openAgentStatisticsFeed(agent: agentKeyToFrb(agent)),
    ),
  );

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  ) => _answer(
    agent,
    () async => agentSnapshotFromFrb(
      await frb_statistics.queryAgentStatistics(agent: agentKeyToFrb(agent)),
    ),
  );

  @override
  Future<AgentStatisticsQueryResult<CostSummary>> readCost(AgentKey agent) =>
      _answer(
        agent,
        () async => costSummaryFromFrb(
          await frb_statistics.queryAgentCost(agent: agentKeyToFrb(agent)),
        ),
      );

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  ) => _answer(
    agent,
    () async => agentPageFromFrb(
      await frb_statistics.queryAgentStatisticsHistory(
        agent: agentKeyToFrb(agent),
        cursor: historyCursorToFrb(query.cursor),
        limit: query.limit,
      ),
    ),
  );

  Future<AgentStatisticsQueryResult<T>> _answer<T>(
    AgentKey agent,
    Future<T> Function() call,
  ) async {
    try {
      return AgentStatisticsFound(await call());
    } on frb_error.BridgeError catch (error) {
      if (isStatisticsNotFound(error)) return AgentStatisticsNotFound(agent);
      throw statisticsFailureFromBridge(error);
    }
  }
}

/// One opened bridge feed; the SDK repository is its only consumer.
///
/// [requestClose] seals local admission synchronously, so [events] ends on its
/// next wake-up while the bridge producer drains. [close] joins the bridge
/// close of this exact handle; a failed close keeps the handle for a retry and
/// never opens a replacement.
final class FrbAgentStatisticsFeed implements AgentStatisticsFeed {
  FrbAgentStatisticsFeed(this._feed);

  frb_statistics.BridgeAgentStatisticsFeed? _feed;
  bool _closeRequested = false;
  Future<void>? _closeRequest;
  Future<void>? _closing;

  @override
  Stream<AgentStatisticsEvent> events() async* {
    final feed = _requireFeed();
    try {
      await for (final event in feed.events()) {
        // A sealed feed never delivers: the repository has retired this
        // attempt and the next observer reads a fresh baseline.
        if (_closeRequested) return;
        switch (event) {
          case frb_types.BridgeAgentStatisticsFeedEvent_Snapshot(
            :final snapshot,
          ):
            yield AgentStatisticsSnapshotEvent(agentSnapshotFromFrb(snapshot));
          case frb_types.BridgeAgentStatisticsFeedEvent_Deleted(
            :final agent,
            :final revision,
          ):
            yield AgentStatisticsDeletedEvent(
              agent: agentKeyFromFrb(agent),
              revision: revision.toInt(),
            );
          case frb_types.BridgeAgentStatisticsFeedEvent_Failure(:final error):
            throw statisticsFailureFromBridge(error);
          case frb_types.BridgeAgentStatisticsFeedEvent_Closed():
            return;
        }
      }
    } on frb_error.BridgeError catch (error) {
      throw statisticsFailureFromBridge(error);
    }
  }

  @override
  void requestClose() {
    final feed = _feed;
    if (feed == null || _closeRequested) return;
    _closeRequested = true;
    _closeRequest = statisticsBridgeCall(feed.requestClose);
  }

  @override
  Future<void> close() {
    final closing = _closing;
    if (closing != null) return closing;
    final next = _close();
    _closing = next;
    return next;
  }

  Future<void> _close() async {
    final feed = _feed;
    if (feed == null) return;
    requestClose();
    try {
      final closeRequest = _closeRequest;
      if (closeRequest != null) await closeRequest;
    } on Object {
      _closeRequest = null;
      _closing = null;
      rethrow;
    }
    try {
      await statisticsBridgeCall(feed.close);
      _feed = null;
      feed.dispose();
    } on Object {
      // Keep the same opaque owner and make this close attempt explicitly
      // retryable.
      _closing = null;
      rethrow;
    }
  }

  frb_statistics.BridgeAgentStatisticsFeed _requireFeed() {
    final feed = _feed;
    if (feed == null || _closeRequested) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.closed,
        code: StudioFailureCode.runtimeStopped,
        message: 'Agent statistics feed is closing',
        retryable: false,
      );
    }
    return feed;
  }
}
