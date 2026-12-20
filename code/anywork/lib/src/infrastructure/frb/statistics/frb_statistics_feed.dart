import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';

import '../../../rust/api/studio/statistics/feed.dart' as frb_statistics;
import '../../../rust/api/studio/statistics/types.dart' as frb_types;
import '../usage_diagnostics.dart';
import 'frb_agent_statistics_converters.dart'
    show
        agentKeyFromFrb,
        evidenceFromFrb,
        sourceFromFrb,
        unitFromFrb,
        usageCountersFromFrb;
import 'frb_statistics_bridge.dart';

/// Native statistics adapter. It speaks only to the dedicated typed feed/scope API.
final class FrbStatisticsFeedPort implements StatisticsFeedPort {
  const FrbStatisticsFeedPort({this.ensureReady});

  final Future<void> Function()? ensureReady;

  @override
  Future<StatisticsFeedConnection> open() async {
    await ensureReady?.call();
    final feed = await statisticsBridgeCall(frb_statistics.openStatisticsFeed);
    return _FrbStatisticsFeedConnection(feed);
  }
}

final class _FrbStatisticsFeedConnection implements StatisticsFeedConnection {
  _FrbStatisticsFeedConnection(this._feed);

  frb_statistics.BridgeStatisticsFeed? _feed;
  bool _closeRequested = false;
  bool _eventsStarted = false;
  Future<void>? _closing;

  @override
  Stream<StatisticsFeedEvent> events() async* {
    final feed = _requireFeed();
    if (_eventsStarted) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.protocol,
        code: StudioFailureCode.invalidArgument,
        message: 'Statistics feed event stream can only be listened to once',
        retryable: false,
      );
    }
    _eventsStarted = true;
    var baseline = true;
    while (true) {
      try {
        final publication = await statisticsBridgeCall(feed.next);
        if (_closeRequested) return;
        if (publication == null) {
          yield const StatisticsFeedClosed();
          return;
        }
        final identity = _identityFromFrb(publication);
        yield baseline
            ? StatisticsFeedBaseline(identity)
            : StatisticsFeedData(identity);
        baseline = false;
      } on StatisticsFailure catch (error) {
        yield StatisticsFeedFailure(error);
        return;
      } on Object catch (error) {
        yield StatisticsFeedFailure(
          StatisticsFailure.fromObject(
            error,
            category: StatisticsFailureCategory.stream,
          ),
        );
        return;
      }
    }
  }

  @override
  Future<StatisticsReadScope> openScope(
    StatisticsFeedIdentity publication,
  ) async {
    final feed = _requireFeed();
    final header = frb_types.BridgeStatisticsFeedHeader(
      ownerEpoch: publication.ownerEpoch,
      feedId: publication.feedId,
      deliverySequence: BigInt.from(publication.deliverySequence),
      publicationRevision: BigInt.from(publication.publicationRevision),
      summariesRevision: BigInt.from(publication.summariesRevision),
      historyRevision: BigInt.from(publication.historyRevision),
      summaryCount: BigInt.from(publication.summaryCount),
      historyCount: BigInt.from(publication.historyCount),
      statisticsPending: publication.statisticsPending,
      statisticsGap: publication.statisticsGap,
      readFailed: publication.readFailed,
      delivery: switch (publication.delivery) {
        StatisticsDelivery.baseline =>
          frb_types.BridgeStatisticsDelivery.baseline,
        StatisticsDelivery.changes =>
          frb_types.BridgeStatisticsDelivery.changes,
      },
      baseSummariesRevision: BigInt.from(publication.baseSummariesRevision),
      baseHistoryRevision: BigInt.from(publication.baseHistoryRevision),
      summaryChangeCount: BigInt.from(publication.summaryChangeCount),
      historyChangeCount: BigInt.from(publication.historyChangeCount),
    );
    final scope = await statisticsBridgeCall(
      () => feed.openScope(header: header),
    );
    final identity = await statisticsBridgeCall(scope.identity);
    return _FrbStatisticsReadScope(
      scope,
      ownerEpoch: identity.ownerEpoch,
      feedId: identity.feedId,
      scopeId: identity.scopeId,
      publicationRevision: identity.publicationRevision.toInt(),
    );
  }

  @override
  Future<void> acknowledge(int deliverySequence) async {
    await statisticsBridgeCall(
      () => _requireFeed().acknowledge(
        deliverySequence: BigInt.from(deliverySequence),
      ),
    );
  }

  @override
  void requestClose() {
    final feed = _feed;
    if (feed == null || _closeRequested) return;
    _closeRequested = true;
    feed.requestClose();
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
      await statisticsBridgeCall(feed.close);
      _feed = null;
      feed.dispose();
    } on Object {
      // Keep the same opaque owner and make this close attempt explicitly retryable.
      _closing = null;
      rethrow;
    }
  }

  frb_statistics.BridgeStatisticsFeed _requireFeed() {
    final feed = _feed;
    if (feed == null || _closeRequested) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.closed,
        code: StudioFailureCode.runtimeStopped,
        message: 'Statistics feed is closing',
        retryable: false,
      );
    }
    return feed;
  }
}

final class _FrbStatisticsReadScope implements StatisticsReadScope {
  _FrbStatisticsReadScope(
    this._scope, {
    required this.ownerEpoch,
    required this.feedId,
    required this.scopeId,
    required this.publicationRevision,
  });

  frb_statistics.BridgeStatisticsReadScope? _scope;
  Future<void>? _closing;

  @override
  final String ownerEpoch;
  @override
  final String feedId;
  @override
  final String scopeId;
  @override
  final int publicationRevision;

  @override
  Future<StatisticsPage<StatisticsSummaryPageItem>> readSummaries(
    int offset,
    int limit,
  ) async {
    final page = await statisticsBridgeCall(
      () => _requireScope().readSummaries(
        offset: BigInt.from(offset),
        limit: limit,
      ),
    );
    return StatisticsPage(
      ownerEpoch: page.ownerEpoch,
      feedId: page.feedId,
      scopeId: page.scopeId,
      publicationRevision: page.publicationRevision.toInt(),
      materialRevision: page.materialRevision.toInt(),
      offset: page.offset.toInt(),
      totalCount: page.totalCount.toInt(),
      nextOffset: page.nextOffset?.toInt(),
      sourceBytes: page.sourceBytes.toInt(),
      items: [
        for (final item in page.items)
          StatisticsSummaryPageItem(
            accountId: item.accountId,
            accountDisplayName: item.accountDisplayName,
            modelId: item.modelId,
            sampleCount: item.sampleCount.toInt(),
            completionTokens: item.completionTokens.toInt(),
            totalTtftMillis: item.totalTtftMillis.toInt(),
            ttftSampleCount: item.ttftSampleCount.toInt(),
            totalResponseMillis: item.totalResponseMillis.toInt(),
            tokensPerSecond: item.tokensPerSecond,
            averageTtftMillis: item.averageTtftMillis,
            averageResponseMillis: item.averageResponseMillis,
            effortCount: item.effortCount.toInt(),
          ),
      ],
    );
  }

  @override
  Future<StatisticsPage<StatisticsSample>> readHistory(
    int offset,
    int limit,
  ) async {
    final page = await statisticsBridgeCall(
      () => _requireScope().readHistory(
        offset: BigInt.from(offset),
        limit: limit,
      ),
    );
    return StatisticsPage(
      ownerEpoch: page.ownerEpoch,
      feedId: page.feedId,
      scopeId: page.scopeId,
      publicationRevision: page.publicationRevision.toInt(),
      materialRevision: page.materialRevision.toInt(),
      offset: page.offset.toInt(),
      totalCount: page.totalCount.toInt(),
      nextOffset: page.nextOffset?.toInt(),
      sourceBytes: page.sourceBytes.toInt(),
      items: [for (final item in page.items) _sampleFromFrb(item)],
    );
  }

  @override
  Future<StatisticsPage<StatisticsEffortSummary>> readEfforts(
    int summaryIndex,
    int offset,
    int limit,
  ) async {
    final page = await statisticsBridgeCall(
      () => _requireScope().readEfforts(
        summaryIndex: BigInt.from(summaryIndex),
        offset: BigInt.from(offset),
        limit: limit,
      ),
    );
    return StatisticsPage(
      ownerEpoch: page.ownerEpoch,
      feedId: page.feedId,
      scopeId: page.scopeId,
      publicationRevision: page.publicationRevision.toInt(),
      materialRevision: page.materialRevision.toInt(),
      offset: page.offset.toInt(),
      totalCount: page.totalCount.toInt(),
      nextOffset: page.nextOffset?.toInt(),
      sourceBytes: page.sourceBytes.toInt(),
      summaryIndex: page.summaryIndex.toInt(),
      items: [
        for (final item in page.items)
          StatisticsEffortSummary(
            effort: item.effort,
            requestedServiceTier: item.requestedServiceTier,
            sampleCount: item.sampleCount.toInt(),
            completionTokens: item.completionTokens.toInt(),
            totalTtftMillis: item.totalTtftMillis.toInt(),
            ttftSampleCount: item.ttftSampleCount.toInt(),
            totalResponseMillis: item.totalResponseMillis.toInt(),
            tokensPerSecond: item.tokensPerSecond,
            averageTtftMillis: item.averageTtftMillis,
            averageResponseMillis: item.averageResponseMillis,
          ),
      ],
    );
  }

  @override
  Future<StatisticsPage<StatisticsSummaryChange>> readSummaryChanges(
    int offset,
    int limit,
  ) async {
    final page = await statisticsBridgeCall(
      () => _requireScope().readSummaryChanges(
        offset: BigInt.from(offset),
        limit: limit,
      ),
    );
    return StatisticsPage(
      ownerEpoch: page.ownerEpoch,
      feedId: page.feedId,
      scopeId: page.scopeId,
      publicationRevision: page.publicationRevision.toInt(),
      materialRevision: page.materialRevision.toInt(),
      baseMaterialRevision: page.baseMaterialRevision.toInt(),
      offset: page.offset.toInt(),
      totalCount: page.totalCount.toInt(),
      nextOffset: page.nextOffset?.toInt(),
      sourceBytes: page.sourceBytes.toInt(),
      items: [
        for (final change in page.items)
          StatisticsSummaryChange(
            accountId: change.accountId,
            modelId: change.modelId,
            position: change.position?.toInt(),
            summary: change.summary == null
                ? null
                : _summaryFromFrb(change.summary!),
          ),
      ],
    );
  }

  @override
  Future<StatisticsPage<StatisticsHistoryChange>> readHistoryChanges(
    int offset,
    int limit,
  ) async {
    final page = await statisticsBridgeCall(
      () => _requireScope().readHistoryChanges(
        offset: BigInt.from(offset),
        limit: limit,
      ),
    );
    return StatisticsPage(
      ownerEpoch: page.ownerEpoch,
      feedId: page.feedId,
      scopeId: page.scopeId,
      publicationRevision: page.publicationRevision.toInt(),
      materialRevision: page.materialRevision.toInt(),
      baseMaterialRevision: page.baseMaterialRevision.toInt(),
      offset: page.offset.toInt(),
      totalCount: page.totalCount.toInt(),
      nextOffset: page.nextOffset?.toInt(),
      sourceBytes: page.sourceBytes.toInt(),
      items: [
        for (final change in page.items)
          StatisticsHistoryChange(
            threadId: change.threadId,
            callId: change.callId,
            position: change.position?.toInt(),
            sample: change.sample == null
                ? null
                : _sampleFromFrb(change.sample!),
          ),
      ],
    );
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
    final scope = _scope;
    if (scope == null) return;
    try {
      await statisticsBridgeCall(scope.close);
      _scope = null;
      scope.dispose();
    } on Object {
      // Do not discard the handle when close is unconfirmed; callers can retry it.
      _closing = null;
      rethrow;
    }
  }

  frb_statistics.BridgeStatisticsReadScope _requireScope() {
    final scope = _scope;
    if (scope == null) {
      throw StatisticsFailure.local(
        category: StatisticsFailureCategory.closed,
        code: StudioFailureCode.runtimeStopped,
        message: 'Statistics read scope is closed',
        retryable: false,
      );
    }
    return scope;
  }
}

StatisticsSample _sampleFromFrb(frb_types.BridgeStatisticsSample value) =>
    StatisticsSample(
      threadId: value.threadId,
      callId: value.callId,
      agent: value.agent == null ? null : agentKeyFromFrb(value.agent!),
      purpose: value.purpose,
      source: sourceFromFrb(value.source),
      evidence: evidenceFromFrb(value.evidence),
      unit: value.unit == null ? null : unitFromFrb(value.unit!),
      callCount: value.callCount?.toInt(),
      usage: value.usage == null ? null : usageCountersFromFrb(value.usage!),
      firstOutputSource: firstOutputSourceFromFrb(value.firstOutputSource),
      usageStatus: usageReportStatusFromFrb(value.usageStatus),
      ttftAvailability: metricAvailabilityFromFrb(value.ttftAvailability),
      throughputAvailability: metricAvailabilityFromFrb(
        value.throughputAvailability,
      ),
      completedAt: DateTime.fromMillisecondsSinceEpoch(
        value.completedAt.toInt() * 1000,
      ),
      accountId: value.accountId,
      accountDisplayName: value.accountDisplayName,
      modelId: value.modelId,
      sentModel: value.sentModel,
      reportedModel: value.reportedModel,
      modelMatchState: switch (value.modelMatchState) {
        frb_types.BridgeStatisticsModelMatchState.matched =>
          StatisticsModelMatchState.matched,
        frb_types.BridgeStatisticsModelMatchState.mismatched =>
          StatisticsModelMatchState.mismatched,
        frb_types.BridgeStatisticsModelMatchState.unreported =>
          StatisticsModelMatchState.unreported,
        frb_types.BridgeStatisticsModelMatchState.legacyUnknown =>
          StatisticsModelMatchState.legacyUnknown,
      },
      effort: value.effort,
      requestedServiceTier: value.requestedServiceTier,
      completionTokens: value.completionTokens?.toInt(),
      ttftMillis: value.ttftMillis?.toInt(),
      decodeMillis: value.decodeMillis?.toInt(),
      totalResponseMillis: value.totalResponseMillis?.toInt(),
      tokensPerSecond: value.tokensPerSecond,
    );

StatisticsFeedIdentity _identityFromFrb(
  frb_types.BridgeStatisticsFeedHeader value,
) => StatisticsFeedIdentity(
  ownerEpoch: value.ownerEpoch,
  feedId: value.feedId,
  deliverySequence: value.deliverySequence.toInt(),
  publicationRevision: value.publicationRevision.toInt(),
  summariesRevision: value.summariesRevision.toInt(),
  historyRevision: value.historyRevision.toInt(),
  summaryCount: value.summaryCount.toInt(),
  historyCount: value.historyCount.toInt(),
  statisticsPending: value.statisticsPending,
  statisticsGap: value.statisticsGap,
  readFailed: value.readFailed,
  delivery: switch (value.delivery) {
    frb_types.BridgeStatisticsDelivery.baseline => StatisticsDelivery.baseline,
    frb_types.BridgeStatisticsDelivery.changes => StatisticsDelivery.changes,
  },
  baseSummariesRevision: value.baseSummariesRevision.toInt(),
  baseHistoryRevision: value.baseHistoryRevision.toInt(),
  summaryChangeCount: value.summaryChangeCount.toInt(),
  historyChangeCount: value.historyChangeCount.toInt(),
);

StatisticsSummary _summaryFromFrb(
  frb_types.BridgeStatisticsSummaryMaterial value,
) => StatisticsSummary(
  accountId: value.accountId,
  accountDisplayName: value.accountDisplayName,
  modelId: value.modelId,
  sampleCount: value.sampleCount.toInt(),
  completionTokens: value.completionTokens.toInt(),
  totalTtftMillis: value.totalTtftMillis.toInt(),
  ttftSampleCount: value.ttftSampleCount.toInt(),
  totalResponseMillis: value.totalResponseMillis.toInt(),
  tokensPerSecond: value.tokensPerSecond,
  averageTtftMillis: value.averageTtftMillis,
  averageResponseMillis: value.averageResponseMillis,
  effortBreakdowns: [
    for (final effort in value.effortBreakdowns)
      StatisticsEffortSummary(
        effort: effort.effort,
        requestedServiceTier: effort.requestedServiceTier,
        sampleCount: effort.sampleCount.toInt(),
        completionTokens: effort.completionTokens.toInt(),
        totalTtftMillis: effort.totalTtftMillis.toInt(),
        ttftSampleCount: effort.ttftSampleCount.toInt(),
        totalResponseMillis: effort.totalResponseMillis.toInt(),
        tokensPerSecond: effort.tokensPerSecond,
        averageTtftMillis: effort.averageTtftMillis,
        averageResponseMillis: effort.averageResponseMillis,
      ),
  ],
);
