import '../../../../shared/skill_completion.dart';
import '../../../../shared/session_reference_widgets.dart';

import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../domain/models/chat_model_setup.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../platform/clipboard_image_preprocessor.dart';
import '../../../../presentation/providers/account_domains.dart';
import '../../../../shared/composer_exceptions.dart';
import '../../../../shared/composer_notice.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../status/session_selectors.dart';
import '../../../shell/thread_preparation_card.dart';
import '../../interactions/connectors/child_interaction_connector.dart';
import '../../interactions/connectors/plan_confirmation_connector.dart';
import '../../interactions/connectors/tool_approval_connector.dart';
import '../../interactions/connectors/user_input_connector.dart';
import '../../interactions/state/interaction_payload.dart';
import '../composer.dart' show ComposerSubmissionControls;
import '../state/composer_input_state.dart';
import '../state/composer_model_setup.dart';
import '../state/composer_view_state.dart';
import '../view_models/composer_view_model.dart';
import '../widgets/chat_model_setup_flow.dart';
import '../widgets/start_composer_selectors.dart';
import 'composer_dock_view.dart';
import 'composer_route_selectors.dart';
import 'composer_support_views.dart';
import 'composer_submission_body.dart';
import 'prompt_composer_view.dart';
import 'prompt_composer_exceptions.dart';
import 'start_environment_bar.dart';

/// Presents the composer and guides the user to fix the current model route.
class ComposerContentView extends ConsumerStatefulWidget {
  const ComposerContentView({
    required this.target,
    required this.state,
    required this.actions,
    this.compact = false,
    this.liveStorage,
    this.onAddProject,
    this.skills = const [],
    this.skillCatalogBuilder,
    this.sessionCatalogBuilder,
    this.skillCompletionScope,
    super.key,
  });

  final ComposerTarget target;
  final ComposerViewState state;
  final ComposerViewModel actions;
  final bool compact;
  final ThreadStorageStateView? liveStorage;
  final VoidCallback? onAddProject;
  final List<SkillSummaryView> skills;
  final SkillCatalogBuilder? skillCatalogBuilder;
  final SessionReferenceCatalogBuilder? sessionCatalogBuilder;
  final Object? skillCompletionScope;

  @override
  ConsumerState<ComposerContentView> createState() =>
      _ComposerContentViewState();
}

class _ComposerContentViewState extends ConsumerState<ComposerContentView>
    with ComposerNotice<ComposerContentView> {
  bool _openingModelSetup = false;

  @override
  Widget build(BuildContext context) {
    final state = widget.state;
    final actions = widget.actions;
    final thread = state.thread;
    final storage = thread?.storage;
    final start = state.start;
    final preparation = start?.preparation;
    final setup = start == null && thread?.modelUnavailable != true
        ? null
        : composerModelSetup(
            state,
            ref.watch(accountsStateProvider),
            ref.watch(modelDirectoryStateProvider),
          );
    final diagnostics = PromptComposerDiagnostics(
      storagePresented:
          widget.liveStorage != null && thread?.storage == widget.liveStorage,
      storageDetail: storage?.blockingReason,
      recoveryIssue: thread?.recoveryIssue,
      modelBlocker: thread?.modelBlocker,
      modelDetail:
          thread?.modelRoute?.unavailableReason ??
          thread?.displayRoute?.unavailableReason ??
          (state.actionFailure == null ? thread?.routeFailure : null),
      onRetryRecovery: actions.retryRecovery,
      onRecoverEditor:
          start == null &&
              !state.input.enabled &&
              thread?.activeInteraction == null
          ? actions.refresh
          : null,
      operationFailure: thread?.continueCommand?.error,
      actionFailure: state.actionFailure,
      preparationActionFailure:
          start?.sessionDraft.frozen == true && preparation != null
          ? state.submissionFailures[preparation.inputId]
          : null,
      presentedFailures: [
        if (storage != null &&
            storage == widget.liveStorage &&
            (storage.hasFault || storage.resumeRequired))
          threadStorageContinuationFailure(storage),
        if (preparation?.failure case final failure?
            when start?.project != null)
          failure,
        for (final submission in state.submissions) ?submission.error,
      ],
    );

    Widget input({Widget? environmentBar}) => PromptComposerView(
      skills: widget.skills,
      skillCatalogBuilder: widget.skillCatalogBuilder,
      sessionCatalogBuilder: widget.sessionCatalogBuilder,
      referenceProjectNames: {
        for (final project in state.projects)
          project.id: project.isStandalone
              ? context.l10n.sidebarStandaloneSessions
              : project.name,
      },
      receiverThreadId: switch (widget.target) {
        ThreadComposerTarget(:final threadId) => threadId,
        _ => null,
      },
      skillCompletionScope: widget.skillCompletionScope,
      key: ValueKey(widget.target),
      state: state.input,
      actions: actions,
      targetKey: widget.target,
      creationCard: start != null,
      compact: widget.compact,
      selectorBar: _selectors(context, setup),
      modelSetup: setup,
      onModelSetupSubmit: _mayGuideSubmit(setup) ? _openModelSetup : null,
      environmentBar: environmentBar,
      diagnostics: diagnostics,
      onPasteFailure: _pasteFailed,
    );

    if (start != null) {
      final project = start.project;
      return Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (project != null && preparation != null)
            ThreadPreparationCard(
              key: ValueKey(preparation.inputId),
              project: project,
              preparation: preparation,
              onCancel: start.sessionDraft.submitting
                  ? actions.cancelPreparation
                  : null,
              onRecover:
                  !start.sessionDraft.submitting &&
                      start.sessionDraft.frozen &&
                      !state.submissionOperations.contains(preparation.inputId)
                  ? () => actions.recoverFirstInput(preparation.inputId)
                  : null,
              onReopen: !start.sessionDraft.submitting && preparation.canReopen
                  ? () => actions.reopenFirstInput(preparation.inputId)
                  : null,
              onAbandon:
                  !start.sessionDraft.submitting && start.sessionDraft.frozen
                  ? () async {
                      if (await confirmAbandonFirstInput(context) && mounted) {
                        actions.abandonFirstInput(preparation.inputId);
                      }
                    }
                  : null,
            ),
          for (final submission in state.submissions)
            if (submission.inputId != preparation?.inputId ||
                project == null ||
                (submission.phase == ComposerSubmissionPhase.failed &&
                    !start.sessionDraft.frozen))
              Padding(
                padding: const EdgeInsets.all(8),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    ComposerSubmissionBody(
                      submission: submission,
                      referenceProjectNames: {
                        for (final project in state.projects)
                          project.id: project.isStandalone
                              ? context.l10n.sidebarStandaloneSessions
                              : project.name,
                      },
                      isSafeLink: actions.isSafeExternalLink,
                      onLink: actions.openExternalLink,
                      onOpenSessionReference: actions.openSessionReference,
                      onSessionReference:
                          state.input.enabled &&
                              state.input.sessionReferences.length < 16
                          ? actions.addSessionReference
                          : null,
                    ),
                    for (final attachment in submission.attachments)
                      Text(attachment.filename),
                    ComposerSubmissionControls(
                      target: widget.target,
                      submission: submission,
                      describedByPreparation:
                          project != null &&
                              preparation?.inputId == submission.inputId
                          ? preparation?.failure
                          : null,
                    ),
                  ],
                ),
              ),
          input(
            environmentBar: StartEnvironmentBar(
              workspaceId: (widget.target as StartComposerTarget).workspaceId,
              onAddProject: widget.onAddProject,
            ),
          ),
        ],
      );
    }
    final row = thread?.row;
    if (thread == null || row == null || thread.executionClosed) {
      return const SizedBox.shrink();
    }
    final member = thread.member;
    final interaction = thread.activeInteraction;
    final items = member.isRoot && (interaction != null || !state.input.enabled)
        ? diagnostics.describe(
            context,
            state.input,
            includeDraftDiagnostics: interaction == null,
          )
        : const <ComposerException>[];
    return ComposerDockView(
      compact: widget.compact,
      additionalDiagnostics: [
        if (thread.interactionReadError case final error?)
          ComposerExceptionStrip(
            exceptions: [
              ComposerException(summary: '$error', detail: '$error'),
            ],
          ),
        if (member.isRoot && interaction != null)
          ComposerExceptionStrip(exceptions: items),
      ],
      childInteractions: member.isChild
          ? null
          : ChildInteractionConnector(
              key: ValueKey(row.threadId),
              hostThreadId: row.threadId,
              items: thread.childInteractions,
              sync: thread.childInteractionSync,
              sources: thread.childInteractionSources,
            ),
      content: member.retired
          ? Text(
              context.l10n.agentRoleRetired,
              key: const ValueKey('retired-agent-notice'),
            )
          : member.isChild
          ? AgentReadOnlyDockView(view: thread)
          : interaction != null
          ? _interaction(
              row.threadId,
              interaction,
              thread.interactionStop,
              diagnostics,
            )
          : !state.input.enabled
          ? ComposerExceptionStrip(exceptions: items)
          : input(),
    );
  }

  Widget _selectors(BuildContext context, ChatModelSetup? setup) {
    final actions = widget.actions;
    final start = widget.state.start;
    if (start != null) {
      return StartComposerSelectors(
        workspaceId: (widget.target as StartComposerTarget).workspaceId,
        modelSetup: setup,
        onModelSetup: start.canEdit ? _openModelSetup : null,
      );
    }
    final view = widget.state.thread!;
    final row = view.row;
    if (row == null || !view.member.isRoot) return const SizedBox.shrink();
    final backend = row.backend;
    if (backend is! NativeAgentBackendView) {
      throw StateError('Native prompt composer cannot consume an ACP session');
    }
    final route = view.displayRoute;
    final blockedReason = _modelSelectionBlocked(context, view);
    final guidedSetup = blockedReason == null ? setup : null;
    final accounts = guidedSetup == null
        ? view.accounts
        : usableChatModelAccounts(
            ref.read(accountsStateProvider),
            ref.read(modelDirectoryStateProvider),
          );
    final hasOptions = modelOptions(accounts).isNotEmpty;
    SessionModeSelector modeSelector(bool inMenu) => SessionModeSelector(
      inMenu: inMenu,
      catalog: widget.state.modeCatalog,
      mode: row.mode!,
      usesSnapshot: true,
      snapshotDisplayName: view.workflow?.currentRun?.modeDisplayName,
      enabled:
          !view.hasActiveWorkflow &&
          view.member.canChangeMode &&
          view.activeInteraction == null,
      onExplain: showComposerNotice,
      onSelected: actions.setMode,
    );
    final inlineMode = row.mode == null ? null : modeSelector(false);
    return ComposerConfigurationBar(
      moreTooltip: context.l10n.acpConfigMoreLabel,
      entries: [
        if (inlineMode != null)
          ComposerConfigurationEntry(
            id: 'native-mode',
            inline: inlineMode,
            measureInlineWidth: inlineMode.measureInlineWidth,
            menuItem: modeSelector(true),
          ),
        ...modelRouteConfigurationEntries(
          accounts: accounts,
          accountId: route?.accountId,
          modelId: route?.modelId,
          effort: route?.effort,
          serviceTier: route?.serviceTier,
          enabled: view.settingsLoaded,
          pending: view.routePending,
          available: !view.modelUnavailable && (route?.available ?? false),
          routeBlockerPresented: view.modelUnavailable,
          routeUnavailableReason:
              view.modelRoute?.unavailableReason ?? route?.unavailableReason,
          unavailableReason:
              view.routeFailure ??
              context.l10n.statusModelRouteUnavailableFallback,
          blockedReason: blockedReason,
          onExplain: showComposerNotice,
          onModelSelected: actions.setModel,
          onEffortSelected: actions.setEffort,
          onServiceTierSelected: actions.setServiceTier,
          guidedModelEntry: guidedSetup == null || hasOptions
              ? null
              : guidedChatModelEntry(
                  setup: guidedSetup,
                  enabled: view.settingsLoaded,
                  onActivate: _openModelSetup,
                ),
          modelSetupLabel: guidedSetup == null
              ? null
              : chatModelSetupLabel(context, guidedSetup.step),
          modelSetupProblem: guidedSetup == null
              ? null
              : chatModelSetupProblem(context, guidedSetup),
          onModelSetup:
              guidedSetup == null ||
                  !hasOptions ||
                  !chatModelSetupHasAccountAction(guidedSetup.step)
              ? null
              : _openModelSetup,
        ),
      ],
    );
  }

  bool _mayGuideSubmit(ChatModelSetup? setup) {
    if (setup == null || setup.step == ChatModelSetupStep.loading) return false;
    // Existing threads have a route blocker and a single repair entry in
    // their toolbar. Only a new draft can turn Send into the setup action.
    return widget.state.start?.canSubmit == true &&
        widget.state.input.enterSubmits;
  }

  Future<void> _openModelSetup() async {
    if (_openingModelSetup) return;
    _openingModelSetup = true;
    final target = widget.target;
    final provider = composerViewModelProvider(target);
    try {
      await openChatModelSetup(
        context: context,
        ref: ref,
        readMissingSetup: () {
          if (!mounted || widget.target != target) return null;
          final current = ref.read(provider).value;
          if (current == null) return null;
          final start = current.start;
          final thread = current.thread;
          if (start != null && (!start.canEdit || start.submitting) ||
              thread != null &&
                  (_modelSelectionBlocked(context, thread) != null ||
                      thread.activeInteraction != null)) {
            return null;
          }
          return composerModelSetup(
            current,
            ref.read(accountsStateProvider),
            ref.read(modelDirectoryStateProvider),
          );
        },
        onModelSelected: widget.actions.setModel,
      );
    } finally {
      _openingModelSetup = false;
    }
  }

  void _pasteFailed(Object error) {
    if (!mounted) return;
    final l10n = context.l10n;
    showComposerNotice(switch (error) {
      ComposerClipboardFailure.readFailed => l10n.composerClipboardReadFailed,
      ClipboardImageProcessingException() =>
        l10n.composerClipboardImageProcessingFailed,
      _ => '$error',
    });
  }

  String? _modelSelectionBlocked(
    BuildContext context,
    ComposerDockViewState thread,
  ) => switch (thread.row?.backend) {
    NativeAgentBackendView(
      status: ThreadStatusView.closing ||
          ThreadStatusView.closed ||
          ThreadStatusView.closeFailed ||
          ThreadStatusView.faulted,
    ) =>
      context.l10n.statusModelSwitchWhileInactive,
    _ => null,
  };

  Widget _interaction(
    String threadId,
    PendingInteraction interaction,
    InteractionStopViewState stop,
    PromptComposerDiagnostics diagnostics,
  ) {
    final plan = interaction.planConfirmation;
    final payload = InteractionPayloadSnapshot.from(interaction);
    final content = plan != null
        ? PlanConfirmationConnector(
            threadId: threadId,
            plan: plan,
            enabled: true,
          )
        : switch (interaction.kind) {
            InteractionKind.toolApproval => ToolApprovalConnector(
              threadId: threadId,
              interactionId: interaction.id,
              expectedRevision: interaction.revision,
              payload: payload,
              enabled: true,
            ),
            InteractionKind.userInput => UserInputConnector(
              threadId: threadId,
              interactionId: interaction.id,
              expectedRevision: interaction.revision,
              payload: payload,
              enabled: true,
            ),
          };
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        content,
        InteractionStopView(
          state: stop,
          failureAlreadyPresented: diagnostics.recoveryIssue?.blockedFailure(),
          onStop: stop.executionId == null
              ? null
              : () => widget.actions.stop(stop.executionId!),
        ),
      ],
    );
  }
}
