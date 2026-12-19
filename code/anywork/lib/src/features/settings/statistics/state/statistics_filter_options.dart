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

  /// Options for a partition that must not read performance material.
  factory StatisticsFilterOptions.empty() => const StatisticsFilterOptions._(
    <StatisticsModelFilterOption>[],
    <StatisticsEffortFilterOption>[],
    <StatisticsServiceTierFilterOption>[],
    <String, String>{},
    <AgentKey>{},
    <StatisticsSource>{},
    <StatisticsEvidence>{},
  );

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

  /// Two option sets derived from different publications stay one instance
  /// while they describe the same choices, so the filter bar does not rebuild
  /// for a change that adds no option.
  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsFilterOptions &&
          _listEquals(models, other.models) &&
          _listEquals(efforts, other.efforts) &&
          _listEquals(serviceTiers, other.serviceTiers) &&
          _mapEquals(accounts, other.accounts) &&
          _setEquals(agents, other.agents) &&
          _setEquals(sources, other.sources) &&
          _setEquals(evidence, other.evidence);

  @override
  int get hashCode => Object.hash(
    Object.hashAll(models),
    Object.hashAll(efforts),
    Object.hashAll(serviceTiers),
    Object.hashAll(accounts.entries.map((entry) => (entry.key, entry.value))),
    Object.hashAll(agents),
    Object.hashAll(sources),
    Object.hashAll(evidence),
  );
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

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsModelFilterOption &&
          key == other.key &&
          accountId == other.accountId &&
          accountDisplayName == other.accountDisplayName &&
          modelId == other.modelId;

  @override
  int get hashCode => Object.hash(key, accountId, accountDisplayName, modelId);
}

final class StatisticsEffortFilterOption {
  const StatisticsEffortFilterOption({required this.key, required this.effort});

  final String key;
  final String? effort;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsEffortFilterOption &&
          key == other.key &&
          effort == other.effort;

  @override
  int get hashCode => Object.hash(key, effort);
}

final class StatisticsServiceTierFilterOption {
  const StatisticsServiceTierFilterOption({
    required this.key,
    required this.requestedServiceTier,
  });

  final String key;
  final String? requestedServiceTier;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is StatisticsServiceTierFilterOption &&
          key == other.key &&
          requestedServiceTier == other.requestedServiceTier;

  @override
  int get hashCode => Object.hash(key, requestedServiceTier);
}

bool _listEquals<T>(List<T> left, List<T> right) {
  if (identical(left, right)) return true;
  if (left.length != right.length) return false;
  for (var index = 0; index < left.length; index++) {
    if (left[index] != right[index]) return false;
  }
  return true;
}

bool _setEquals<T>(Set<T> left, Set<T> right) {
  if (identical(left, right)) return true;
  if (left.length != right.length) return false;
  return left.containsAll(right);
}

bool _mapEquals<K, V>(Map<K, V> left, Map<K, V> right) {
  if (identical(left, right)) return true;
  if (left.length != right.length) return false;
  for (final entry in left.entries) {
    if (!right.containsKey(entry.key) || right[entry.key] != entry.value) {
      return false;
    }
  }
  return true;
}
