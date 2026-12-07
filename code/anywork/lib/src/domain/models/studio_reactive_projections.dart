import 'package:anywork_client/models.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/statistics.dart' show StatisticsEvidence;
import 'package:anywork_client/studio_client.dart' show ModelRouteQueries;

/// Context values are split from the Thread runtime so the context
/// ring/detail does not rebuild for a throughput-only runtime update.
class StudioContextProjection {
  const StudioContextProjection({
    required this.contextTokens,
    required this.maxContextWindow,
    required this.autoCompactLimit,
    required this.hasUsage,
  });

  factory StudioContextProjection.fromRuntime(
    ThreadRuntimeView runtime, {
    required ThreadModelRouteView? modelRoute,
    required List<ModelSelectionAccount> accounts,
    required bool isBusy,
  }) {
    final currentModel = isBusy || modelRoute == null
        ? null
        : ModelRouteQueries.model(
            accounts,
            modelRoute.accountId,
            modelRoute.modelId,
          );
    final hasUsage =
        runtime.inferenceCount > 0 ||
        runtime.promptTokens > 0 ||
        runtime.completionTokens > 0;
    return StudioContextProjection(
      contextTokens:
          runtime.liveUsage?.latestContextTokens ??
          (hasUsage || runtime.contextTokens > 0
              ? runtime.contextTokens
              : null),
      maxContextWindow: currentModel == null
          ? runtime.maxContextWindow
          : currentModel.maxContextWindow,
      autoCompactLimit: currentModel == null
          ? runtime.autoCompactLimit
          : currentModel.context.autoCompactLimit,
      hasUsage: hasUsage,
    );
  }

  final int? contextTokens;
  final int? maxContextWindow;
  final int? autoCompactLimit;
  final bool hasUsage;

  @override
  bool operator ==(Object other) =>
      other is StudioContextProjection &&
      contextTokens == other.contextTokens &&
      maxContextWindow == other.maxContextWindow &&
      autoCompactLimit == other.autoCompactLimit &&
      hasUsage == other.hasUsage;

  @override
  int get hashCode =>
      Object.hash(contextTokens, maxContextWindow, autoCompactLimit, hasUsage);
}

/// Backend-authoritative output speed of one session member.
///
/// The runtime owns the rate: the live rate of the running attempt or the
/// last completed observation of the member's Agent statistics snapshot. The
/// interface formats it and marks estimates; it never derives a rate from
/// token or timing wire fields.
class StudioThroughputProjection {
  const StudioThroughputProjection({
    required this.threadId,
    required this.tokensPerSecond,
    required this.evidence,
  });

  final String? threadId;

  /// Tokens per second answered by the runtime; `null` until this member has
  /// a rate.
  final double? tokensPerSecond;

  /// Whether the runtime measured the rate, estimated it from text, or does
  /// not know how it was obtained.
  final StatisticsEvidence evidence;

  @override
  bool operator ==(Object other) {
    return identical(this, other) ||
        other is StudioThroughputProjection &&
            threadId == other.threadId &&
            tokensPerSecond == other.tokensPerSecond &&
            evidence == other.evidence;
  }

  @override
  int get hashCode => Object.hash(threadId, tokensPerSecond, evidence);
}
