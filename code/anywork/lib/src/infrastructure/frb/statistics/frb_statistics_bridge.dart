import 'package:anywork_client/statistics.dart';

import '../../../rust/api/studio/types/error.dart' as frb_error;
import '../studio_bridge_error.dart';

/// Maps a bridge failure of the statistics entrances to the SDK failure.
///
/// `NotFound` is a business answer of the per-agent entrances and is classified
/// by the caller before this mapping; every other code is a failure.
StatisticsFailure statisticsFailureFromBridge(frb_error.BridgeError error) {
  final category = switch (error.code) {
    frb_error.BridgeErrorCode.protocol => StatisticsFailureCategory.protocol,
    frb_error.BridgeErrorCode.overloaded => StatisticsFailureCategory.capacity,
    frb_error.BridgeErrorCode.busy => StatisticsFailureCategory.busy,
    frb_error.BridgeErrorCode.cancelled => StatisticsFailureCategory.cancelled,
    frb_error.BridgeErrorCode.runtimeStopped =>
      StatisticsFailureCategory.closed,
    _ => StatisticsFailureCategory.stream,
  };
  return StatisticsFailure.fromStudioFailure(
    StudioFailure(
      code: studioFailureCodeFromBridge(error.code),
      message: error.message,
      retryable: error.retryable,
      correlationId: error.correlationId,
      detailsJson: error.detailsJson,
    ),
    category: category,
    cause: error,
  );
}

/// Runs one statistics bridge call, mapping [frb_error.BridgeError] to
/// [StatisticsFailure]; other failures propagate unchanged for the repository.
Future<T> statisticsBridgeCall<T>(Future<T> Function() call) async {
  try {
    return await call();
  } on frb_error.BridgeError catch (error) {
    throw statisticsFailureFromBridge(error);
  }
}

/// Whether the bridge answered that it does not know the queried agent.
bool isStatisticsNotFound(frb_error.BridgeError error) =>
    error.code == frb_error.BridgeErrorCode.notFound;
