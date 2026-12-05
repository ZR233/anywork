import 'package:anywork_client/statistics.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../presentation/providers/agent_statistics_providers.dart';
import '../../../presentation/providers/thread_session_store.dart';
import '../../../shared/context_technical_summary.dart';

/// Mounted by the visible tooltip. Borrows the same committed statistics
/// already used by the status bar and the existing Native session snapshot.
class ContextTechnicalSummaryConnector extends ConsumerWidget {
  const ContextTechnicalSummaryConnector({
    super.key,
    required this.threadId,
    this.native = false,
  });

  final String threadId;
  final bool native;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final stats = ref.watch(
      agentStatisticsStateProvider(threadId).select((state) {
        final snapshot = state?.snapshot;
        if (snapshot == null) return null;
        final totals = snapshot.totals;
        return (
          input: totals.measured.inputTokens,
          output: totals.measured.outputTokens,
          reasoning: totals.measured.reasoningTokens,
          internalCalls: totals.knownInternalApiCalls,
          costs: snapshot.costs,
          pending: snapshot.health.statisticsPending,
          gap: snapshot.health.statisticsGap,
          readFailed: snapshot.health.readFailed,
        );
      }),
    );
    final runtime = native
        ? ref.watch(
            threadSessionStoreProvider(threadId).select((state) {
              final runtime = state.runtime;
              return (
                calls: runtime != null && runtime.hasUsage
                    ? runtime.inferenceCount
                    : null,
                hitRate: runtime?.cacheUsage.hitRate,
                cachePartial: runtime?.cacheUsage.hasIncompleteUsage ?? false,
              );
            }),
          )
        : null;

    return ContextTechnicalSummary(
      input: stats?.input ?? const KnownCounter(),
      output: stats?.output ?? const KnownCounter(),
      reasoning: stats?.reasoning ?? const KnownCounter(),
      calls: native
          ? switch (runtime?.calls) {
              final value? => KnownCounter(
                known: value,
                completeness: StatisticsCompleteness.complete,
              ),
              null => const KnownCounter(),
            }
          : stats?.internalCalls ?? const KnownCounter(),
      native: native,
      cacheHitRate: runtime?.hitRate,
      cachePartial: runtime?.cachePartial ?? false,
      costs: stats?.costs ?? CostSummary.empty,
      costPending: stats?.pending ?? false,
      costPartial: stats?.gap ?? false,
      costReadFailed: stats?.readFailed ?? false,
    );
  }
}
