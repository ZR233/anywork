import 'agent_statistics_models.dart' show StatisticsEvidence;

/// Where the statistics owner obtained the observed output speed.
enum TokenSpeedSource { live, lastCompleted, unavailable }

/// The statistics owner's narrow output-speed projection for one agent.
///
/// An unavailable speed is `null`, not zero. An absent [evidence] is distinct
/// from [StatisticsEvidence.unknown]. The observation frame carries the stamp
/// separately.
final class TokenSpeedSnapshot {
  const TokenSpeedSnapshot({
    required this.tokensPerSecond,
    required this.source,
    required this.evidence,
  });

  final double? tokensPerSecond;
  final TokenSpeedSource source;
  final StatisticsEvidence? evidence;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is TokenSpeedSnapshot &&
          tokensPerSecond == other.tokensPerSecond &&
          source == other.source &&
          evidence == other.evidence;

  @override
  int get hashCode => Object.hash(tokensPerSecond, source, evidence);
}
