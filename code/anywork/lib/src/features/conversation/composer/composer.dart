import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/observations.dart' show ObservationPhase;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import '../../../shared/composer_exceptions.dart';
import '../../../presentation/providers/typed_observation.dart';
import '../../../presentation/providers/settings_store.dart';
import '../acp/connectors/acp_start_composer_connector.dart';
import '../timeline/live_status/live_status_state.dart';
import '../timeline/live_status/live_status_view_model.dart';
import 'state/composer_view_state.dart';
import 'view_models/composer_view_model.dart';
import 'view_models/start_backend_view_model.dart';
import 'views/composer_content_view.dart';
import 'views/composer_submission_status.dart';
import 'views/prompt_composer_exceptions.dart';
import 'views/start_environment_bar.dart';
import 'widgets/session_reference_catalog.dart';

export 'state/composer_view_state.dart' show ComposerTarget;

/// The only page-level input boundary. Business operations remain in Client;
/// observation and user intents belong to its target-bound presentation model.
class Composer extends ConsumerWidget {
  const Composer({
    required this.target,
    this.compact = false,
    this.hasLiveStatusBar = false,
    this.onAddProject,
    super.key,
  });

  final ComposerTarget target;
  final bool compact;
  final bool hasLiveStatusBar;
  final VoidCallback? onAddProject;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final provider = composerViewModelProvider(target);
    final state = ref.watch(provider);
    final workspaceId = switch (target) {
      StartComposerTarget(:final workspaceId) => workspaceId,
      _ => null,
    };
    final backend = target is StartComposerTarget
        ? ref.watch(startBackendViewModelProvider(workspaceId)).accountId
        : null;
    final liveStorage = switch (target) {
      ThreadComposerTarget(:final threadId) when hasLiveStatusBar => ref.watch(
        liveStatusViewModelProvider(threadId).select(
          (view) => switch (view?.state) {
            LiveStatusStorageBlockedState(:final storage) => storage,
            _ => null,
          },
        ),
      ),
      _ => null,
    };
    return state.when(
      loading: () => const SafeArea(child: LinearProgressIndicator()),
      error: (error, _) => ComposerExceptionStrip(
        exceptions: [
          ComposerException(
            summary: context.l10n.statusSelectorsNotReady,
            detail: '$error',
          ),
        ],
      ),
      data: (view) => backend != null && workspaceId != null
          ? AcpStartComposerConnector(
              key: ValueKey((workspaceId, backend)),
              workspaceId: workspaceId,
              environmentBar: StartEnvironmentBar(
                workspaceId: workspaceId,
                onAddProject: onAddProject,
              ),
            )
          : Consumer(
              builder: (context, ref, _) {
                final nativeWorkspaceId =
                    workspaceId ?? view.thread?.row?.workspaceId;
                return ComposerContentView(
                  key: ValueKey(target),
                  target: target,
                  state: view,
                  actions: ref.read(provider.notifier),
                  compact: compact,
                  liveStorage: liveStorage,
                  onAddProject: onAddProject,
                  skillCatalogBuilder: (observing, builder) => Consumer(
                    builder: (context, ref, _) {
                      final settings = ref
                          .watch(settingsStoreProvider)
                          .canonical
                          ?.skills;
                      final visible = ModalRoute.isCurrentOf(context) ?? true;
                      final observation =
                          !observing ||
                              !visible ||
                              settings?.enabled != true ||
                              nativeWorkspaceId == null
                          ? null
                          : ref.watch(
                              observe<SkillsStateSnapshot>(nativeWorkspaceId),
                            );
                      final catalog =
                          observation?.phase == ObservationPhase.ready
                          ? observation?.value
                          : null;
                      final skills =
                          nativeWorkspaceId != null &&
                              catalog != null &&
                              settings != null &&
                              settings.enabled &&
                              catalog.workspaceId == nativeWorkspaceId
                          ? catalog.summaries
                                .where(
                                  (skill) =>
                                      skill.userInvocable &&
                                      !settings.disabled.contains(skill.name),
                                )
                                .toList()
                          : const <SkillSummaryView>[];

                      return builder(skills);
                    },
                  ),
                  skillCompletionScope: nativeWorkspaceId,
                  sessionCatalogBuilder: nativeWorkspaceId == null
                      ? null
                      : (query, builder) => SessionReferenceCatalog(
                          query: query,
                          workspaceId: nativeWorkspaceId,
                          threadId: switch (target) {
                            ThreadComposerTarget(:final threadId) => threadId,
                            _ => null,
                          },
                          builder: builder,
                        ),
                );
              },
            ),
    );
  }
}

/// Actions for one immutable submission use the same target-bound model as the
/// input. Client revalidates current eligibility, including older snapshots.
class ComposerSubmissionControls extends ConsumerWidget {
  const ComposerSubmissionControls({
    required this.target,
    required this.submission,
    this.describedByPreparation,
    super.key,
  });

  final ComposerTarget target;
  final ComposerSubmission submission;
  final Object? describedByPreparation;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    if (submission.phase != ComposerSubmissionPhase.failed) {
      return ComposerSubmissionStatus(
        phase: submission.phase,
        error: submission.error,
      );
    }
    final provider = composerViewModelProvider(target);
    final state = ref.watch(provider).value;
    final actions = ref.read(provider.notifier);
    final pending =
        state == null ||
        state.submissionOperations.contains(submission.inputId);
    final preparation = describedByPreparation;
    final failure = submission.error;
    final alreadyDescribed =
        preparation != null &&
        failure != null &&
        sameComposerFailure(preparation, failure);
    return ComposerSubmissionStatus(
      key: ValueKey((target, submission.inputId)),
      phase: submission.phase,
      actionTarget: submission,
      error: alreadyDescribed ? null : failure,
      operationFailure: state?.submissionFailures[submission.inputId],
      reasonPresented: alreadyDescribed,
      onRetry: pending
          ? null
          : () => actions.retrySubmission(
              submission.inputId,
              expected: submission,
            ),
      onRemove: pending ? null : () => actions.removeSubmission(submission),
    );
  }
}
