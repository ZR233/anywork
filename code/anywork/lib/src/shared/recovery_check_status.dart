import 'package:anywork_client/observations.dart' show ObservationPhase;
import 'package:anywork/src/presentation/providers/client_provider.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../app/theme/studio_tokens.dart';
import '../presentation/providers/typed_observation.dart';
import '../domain/models/studio_models.dart';
import '../l10n/studio_l10n.dart';

class RecoveryCheckStatus extends ConsumerWidget {
  const RecoveryCheckStatus({this.showChecking = true, super.key});

  final bool showChecking;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final observation = ref.watch(observe<RecoveryStateSnapshot>());
    final resource = observation.value?.state;
    final transportError = observation.phase == ObservationPhase.failed
        ? observation.error
        : null;
    final checking =
        observation.phase == ObservationPhase.connecting ||
        observation.phase == ObservationPhase.reconnecting ||
        resource is LoadingObservedResource ||
        resource is RefreshingObservedResource;
    final error = switch (resource) {
      FailedObservedResource(:final error) ||
      DegradedObservedResource(:final error) => error,
      _ => null,
    };
    if ((!checking || !showChecking) &&
        error == null &&
        transportError == null) {
      return const SizedBox.shrink();
    }
    return Material(
      key: const ValueKey('recovery-check-status'),
      color: context.colors.surfaceContainerLow,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 10),
        child: Row(
          children: [
            if (checking)
              SizedBox.square(
                dimension: 18,
                child: CircularProgressIndicator(
                  strokeWidth: 2,
                  color: context.statusColors.activeIndicator,
                ),
              )
            else
              Icon(Icons.error_outline, size: 18, color: context.colors.error),
            const SizedBox(width: 12),
            Expanded(
              child: Semantics(
                liveRegion: true,
                child: Text(
                  checking
                      ? context.l10n.recoveryChecking
                      : '${context.l10n.recoveryCheckFailed}\n${error?.message ?? transportError}',
                ),
              ),
            ),
            if (!checking && error?.retryable == true)
              TextButton(
                key: const ValueKey('recovery-check-retry'),
                onPressed: () async {
                  try {
                    await ref
                        .read(anyworkClientProvider)
                        .directoryCommands
                        .retryRecovery();
                  } catch (error) {
                    if (context.mounted) {
                      ScaffoldMessenger.of(
                        context,
                      ).showSnackBar(SnackBar(content: Text(error.toString())));
                    }
                  }
                },
                child: Text(context.l10n.runtimeFatalRetry),
              ),
          ],
        ),
      ),
    );
  }
}
