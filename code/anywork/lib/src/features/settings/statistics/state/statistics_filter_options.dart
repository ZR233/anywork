import 'package:anywork_client/statistics.dart';

/// Locale-independent options derived once from one pair of immutable materials.
final class StatisticsFilterOptions {
  factory StatisticsFilterOptions.fromMaterials(
    List<StatisticsSample> history,
    List<StatisticsSummary> summaries,
  ) {
    final models = <String, StatisticsModelFilterOption>{};
    final efforts = <String, StatisticsEffortFilterOption>{};
    final serviceTiers = <String, StatisticsServiceTierFilterOption>{};
    final accounts = <String, String>{};
    final agents = <AgentKey>{};
    final sources = <StatisticsSource>{};
    final evidence = <StatisticsEvidence>{};
    for (final sample in history) {
      if (sample.accountId.isNotEmpty) {
        accounts.putIfAbsent(sample.accountId, () => sample.accountDisplayName);
      }
      if (sample.agent case final agent?) agents.add(agent);
      sources.add(sample.source);
      evidence.add(sample.evidence);
      models.putIfAbsent(
        sample.filterKey,
        () => StatisticsModelFilterOption(
          key: sample.filterKey,
          accountId: sample.accountId,
          accountDisplayName: sample.accountDisplayName,
          modelId: sample.displayModel,
        ),
      );
      efforts.putIfAbsent(
        sample.effortKey,
        () => StatisticsEffortFilterOption(
          key: sample.effortKey,
          effort: sample.effort,
        ),
      );
      serviceTiers.putIfAbsent(
        sample.serviceTierKey,
        () => StatisticsServiceTierFilterOption(
          key: sample.serviceTierKey,
          requestedServiceTier: sample.requestedServiceTier,
        ),
      );
    }
    for (final summary in summaries) {
      models.putIfAbsent(
        summary.filterKey,
        () => StatisticsModelFilterOption(
          key: summary.filterKey,
          accountId: summary.accountId,
          accountDisplayName: summary.accountDisplayName,
          modelId: summary.modelId,
        ),
      );
    }
    return StatisticsFilterOptions._(
      List.unmodifiable(models.values),
      List.unmodifiable(efforts.values),
      List.unmodifiable(serviceTiers.values),
      Map.unmodifiable(accounts),
      Set.unmodifiable(agents),
      Set.unmodifiable(sources),
      Set.unmodifiable(evidence),
    );
  }

  const StatisticsFilterOptions._(
    this.models,
    this.efforts,
    this.serviceTiers,
    this.accounts,
    this.agents,
    this.sources,
    this.evidence,
  );

  final Map<String, String> accounts;
  final Set<AgentKey> agents;
  final Set<StatisticsSource> sources;
  final Set<StatisticsEvidence> evidence;

  final List<StatisticsModelFilterOption> models;
  final List<StatisticsEffortFilterOption> efforts;
  final List<StatisticsServiceTierFilterOption> serviceTiers;
}

final class StatisticsModelFilterOption {
  const StatisticsModelFilterOption({
    required this.key,
    required this.accountId,
    required this.accountDisplayName,
    required this.modelId,
  });

  final String key;
  final String accountId;
  final String accountDisplayName;
  final String modelId;
}

final class StatisticsEffortFilterOption {
  const StatisticsEffortFilterOption({required this.key, required this.effort});

  final String key;
  final String? effort;
}

final class StatisticsServiceTierFilterOption {
  const StatisticsServiceTierFilterOption({
    required this.key,
    required this.requestedServiceTier,
  });

  final String key;
  final String? requestedServiceTier;
}
