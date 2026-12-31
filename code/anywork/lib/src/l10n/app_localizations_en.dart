// Flutter 3.50 gen-l10n still emits the SDK's deprecated localization delegates.
// ignore_for_file: deprecated_member_use

// ignore: unused_import
import 'package:intl/intl.dart' as intl;

import 'app_localizations.dart';

// ignore_for_file: type=lint

/// The translations for English (`en`).
class AppLocalizationsEn extends AppLocalizations {
  AppLocalizationsEn([String locale = 'en']) : super(locale);

  @override
  String get resourceProject => 'Project';

  @override
  String get resourceUser => 'User';

  @override
  String get resourceExternal => 'External';

  @override
  String get resourceHost => 'Host';

  @override
  String get resourceRemote => 'Remote';

  @override
  String get mcpAdd => 'Add server';

  @override
  String get mcpSearch => 'Search servers';

  @override
  String get mcpNoResults => 'No matching servers';

  @override
  String get mcpHost => 'This computer';

  @override
  String get mcpLocal => 'Local command';

  @override
  String get mcpRemote => 'HTTP address';

  @override
  String get mcpBuiltin => 'Built-in';

  @override
  String get mcpCustom => 'Custom';

  @override
  String get mcpOverride => 'Override for SSH';

  @override
  String get mcpInherited => 'From this computer';

  @override
  String get mcpRestore => 'Restore inheritance';

  @override
  String get mcpDisableHere => 'Disable here';

  @override
  String get mcpDisabledHere => 'Disabled here';

  @override
  String get mcpDelete => 'Delete';

  @override
  String get mcpDeleteTitle => 'Delete this MCP configuration?';

  @override
  String get mcpRestoreTitle =>
      'Remove the override and use this computer’s configuration?';

  @override
  String get mcpEdit => 'Edit server';

  @override
  String get mcpForm => 'Form';

  @override
  String get mcpId => 'Server ID';

  @override
  String get mcpCommand => 'Command or executable path';

  @override
  String get mcpArgs => 'Arguments, one per line';

  @override
  String get mcpAdvanced => 'Advanced';

  @override
  String get mcpEnv => 'Environment variables, one NAME=value per line';

  @override
  String get mcpHeaders => 'Headers, one Name=value per line';

  @override
  String get mcpToken => 'Token environment variable';

  @override
  String get mcpCwd => 'Working directory';

  @override
  String get mcpStartup => 'Startup mode';

  @override
  String get mcpStartupTimeout => 'Startup timeout (s)';

  @override
  String get mcpToolTimeout => 'Tool timeout (s)';

  @override
  String get mcpAllow => 'Allowed tools, one per line';

  @override
  String get mcpLimit => 'Only allow listed tools';

  @override
  String get mcpBlock => 'Blocked tools, one per line';

  @override
  String get mcpRequired => 'Require at session startup';

  @override
  String get mcpEnable => 'Enable server';

  @override
  String get mcpInvalidPair => 'Use a different name for each Name=value pair.';

  @override
  String get mcpInvalidNumber => 'Enter a positive whole number.';

  @override
  String get mcpComputer => 'Computer Use';

  @override
  String get mcpComputerDetail =>
      'DeepSeek Harness can inspect apps and control the keyboard and pointer. You choose what to allow when prompted.';

  @override
  String get mcpComputerHint => 'Install DeepSeek Harness on Windows or macOS.';

  @override
  String get mcpUnsupported => 'Requires Windows or macOS';

  @override
  String get mcpNotFound => 'DeepSeek Harness not found';

  @override
  String get mcpDetect => 'Detect again';

  @override
  String get mcpDetecting => 'Checking DeepSeek Harness…';

  @override
  String get mcpChoose => 'Choose dsh…';

  @override
  String get mcpMissing => 'Setup needed';

  @override
  String get mcpZhipuAccountRequired =>
      'Requires an enabled Zhipu Coding Plan account';

  @override
  String get mcpInvalid => 'Invalid configuration';

  @override
  String get mcpRepair => 'Repair';

  @override
  String get mcpMore => 'More actions';

  @override
  String get mcpFailed => 'Connection failed';

  @override
  String get networkDrive => 'Network drive';

  @override
  String get mountNetworkDrive => 'Map read-only network drive';

  @override
  String get unmountNetworkDrive => 'Disconnect network drive';

  @override
  String get copyNetworkPath => 'Copy local path';

  @override
  String get networkDriveEnabled => 'Allow read-only drives for SSH workspaces';

  @override
  String get openExternalDocument => 'Open with default app';

  @override
  String get openIndependentCopy => 'Open a local copy';

  @override
  String get openedIndependentCopy =>
      'Opened a local copy. Changes won\'t sync to the remote file.';

  @override
  String get driveUnsupported =>
      'Mount failed. Check Rclone and WinFsp or FUSE.';

  @override
  String get openNetworkFolder => 'Open in file manager';

  @override
  String get workspaceLinkFailure => 'Could not open workspace file';

  @override
  String get workspaceUnavailableImage => 'Could not load image';

  @override
  String get composerSpeed => 'Speed';

  @override
  String get composerSpeedStandard => 'Standard';

  @override
  String get acpConnectionReconnecting => 'Reconnecting';

  @override
  String get studioFailureConversationResyncRequired =>
      'Conversation content needs to be synchronized again. Please retry.';

  @override
  String get conversationDirectoryUnavailable =>
      'Session information is unavailable. Please retry.';

  @override
  String get acpHistoryButton => 'External sessions';

  @override
  String get acpHistoryOpenPanel => 'View external sessions';

  @override
  String get acpHistoryNoOwner => 'No active ACP session';

  @override
  String get acpHistoryOwnerLoading => 'Opening ACP session';

  @override
  String get acpHistoryUnknownCapability =>
      'The ACP service capability is not known yet';

  @override
  String get acpHistoryUnsupported => 'This ACP service cannot list sessions';

  @override
  String get acpHistoryNotReady => 'ACP session is not ready';

  @override
  String get acpHistoryTitle => 'External ACP sessions';

  @override
  String get acpHistoryClose => 'Close';

  @override
  String get acpHistoryRefresh => 'Refresh';

  @override
  String get acpHistoryLoadMore => 'Load more';

  @override
  String get acpHistoryLoading => 'Loading sessions…';

  @override
  String get acpHistoryEmpty => 'No external sessions';

  @override
  String get acpHistoryActions => 'Open options';

  @override
  String get acpHistoryLoad => 'Load history';

  @override
  String get acpHistoryResume => 'Resume';

  @override
  String get acpHistoryResumeNote => 'Resume does not replay history';

  @override
  String get acpHistoryLoadNote =>
      'Load replays history when supported by the peer';

  @override
  String get acpHistoryUnavailable =>
      'This session cannot be opened with the available capabilities';

  @override
  String get acpHistoryOpening => 'Opening…';

  @override
  String get acpHistoryOpened => 'Opened';

  @override
  String get acpHistoryUnknown =>
      'The open result is unknown. Do not retry; check the conversation list.';

  @override
  String get acpHistoryListFailed => 'Could not read sessions';

  @override
  String get acpHistoryCwd => 'cwd';

  @override
  String get acpHistoryUpdated => 'Updated';

  @override
  String get acpConversationNoServices => 'No ACP services added';

  @override
  String get acpConversationServiceDisabled => 'Disabled';

  @override
  String get acpConversationManageServices => 'Manage ACP services';

  @override
  String get accountsModelModalityCapabilities =>
      'Input/output modalities and capabilities';

  @override
  String get accountsModelContextThreshold =>
      'Context and compaction threshold';

  @override
  String get accountsModelProtocolOrigin => 'Protocol and model origin';

  @override
  String get accountsSupportedConnections => 'Supported connections';

  @override
  String accountsVisibleCount(int count) {
    return 'Showing $count accounts';
  }

  @override
  String get accountsTemplateProtocol => 'Protocol';

  @override
  String get accountsTemplateDefaultEndpoint => 'Default endpoint';

  @override
  String get accountsTemplateDefaultBilling => 'Template default billing';

  @override
  String get accountsTemplateCapabilities => 'Catalog and usage capabilities';

  @override
  String get accountsTemplateDiscoverySupported =>
      'Online model catalog sync supported';

  @override
  String get accountsTemplateDiscoveryUnsupported =>
      'Online model catalog sync not supported';

  @override
  String get accountsTemplateUsageSupported => 'Usage queries supported';

  @override
  String get accountsTemplateUsageUnsupported => 'Usage queries not supported';

  @override
  String get accountsTemplateUsageUnknown =>
      'Usage query capability not provided';

  @override
  String get accountsSetDefaultOnCreate =>
      'Set as default model for new chats in Auto mode';

  @override
  String get accountsCreatedDefaultIncomplete =>
      'Account created; setting the default did not complete';

  @override
  String get accountsUnconfirmedSaveDiscardWarning =>
      'Save outcome is not confirmed. Discarding only clears local edits; it does not cancel the submitted save, and the saved state may still change.';

  @override
  String get accountsConnectionBillingTitle =>
      'Connection, credentials & billing';

  @override
  String get accountsTemplatesHint =>
      'Search for a template, then review its connection settings. Changing templates is handled before replacing your edits.';

  @override
  String get accountsTemplateNativeGroup => 'Model APIs';

  @override
  String get accountsTemplateAcpGroup => 'Managed integrations';

  @override
  String accountsBackToAccount(String accountName) {
    return 'Back to $accountName';
  }

  @override
  String get accountsStateStale =>
      'The connection changed. Showing previous data until the current account is observed. Your input is kept.';

  @override
  String get accountsSavePending =>
      'The change was accepted. Waiting for this account to be observed and saved.';

  @override
  String get accountsUnknownSaveOutcome =>
      'The save result is unknown. Your input is kept; do not submit a replacement request blindly.';

  @override
  String get accountsRequiredField => 'Enter a non-empty value.';

  @override
  String get accountsDuplicateModel =>
      'Each manual model must have a unique ID.';

  @override
  String get accountsOutputBudget =>
      'The output budget must not exceed the context window.';

  @override
  String get accountsOutputModalities => 'Output modalities';

  @override
  String get accountsSavedConnectionFailed =>
      'The account was saved, but the connection request failed.';

  @override
  String get accountsTargetMissing => 'This account no longer exists.';

  @override
  String get accountsStatusColumn => 'Billing & status';

  @override
  String get accountsBalanceColumn => 'Balance & quota';

  @override
  String get accountsSettingsSection => 'Account settings';

  @override
  String get accountsAdvancedSection => 'Advanced information';

  @override
  String get accountsSyncModels => 'Sync models';

  @override
  String get accountsSyncUnsupported =>
      'This account does not support model discovery.';

  @override
  String get accountsSyncingModels => 'Syncing models…';

  @override
  String get accountsQueryIdle => 'Usage has not been checked yet.';

  @override
  String get accountsQueryUnsupported =>
      'Usage queries are not supported by this account.';

  @override
  String get accountsQueryFailed => 'Could not refresh usage.';

  @override
  String get accountsQueryConfigurationFailed =>
      'Check the account settings and credentials.';

  @override
  String get accountsUsageLastGood => 'Showing the last successful data.';

  @override
  String get accountsLoading => 'Loading accounts…';

  @override
  String get accountsRetry => 'Retry';

  @override
  String get accountsAutomatic => 'Automatic';

  @override
  String get accountsOverride => 'Override';

  @override
  String get accountsSource => 'Source';

  @override
  String get accountsVerifySignIn => 'Verify sign-in';

  @override
  String get accountsLowQuota => 'Low remaining quota';

  @override
  String get accountsRemaining => 'Remaining';

  @override
  String get accountsPriceTiers => 'Tiered prices';

  @override
  String get accountsPerformance => 'Performance samples';

  @override
  String get accountsEvaluations => 'Recent evaluations (up to 10)';

  @override
  String get accountsReadout => 'Load performance & evaluations';

  @override
  String get accountsModelDetails => 'Details & evaluations';

  @override
  String get accountsSpecsTab => 'Specifications & performance';

  @override
  String get accountsPriceMissing =>
      'No verified tiered prices for this model.';

  @override
  String get accountsPerformanceMissing => 'No local performance samples yet.';

  @override
  String get accountsEvaluationWindow =>
      'Summary of the latest 10 evaluations only; unrated outcomes are excluded from score averages.';

  @override
  String get accountsFilterAll => 'All outcomes';

  @override
  String get accountsFilterCategory => 'All categories';

  @override
  String get accountsFilterScore => 'Any quality score';

  @override
  String get accountsFilterEmpty => 'No evaluations match these filters.';

  @override
  String get accountsSortNewest => 'Newest first';

  @override
  String get accountsSortHighest => 'Highest quality first';

  @override
  String get accountsSortLowest => 'Lowest quality first';

  @override
  String get accountsCompactAdjusted =>
      'The model applies a safety limit. Your requested value is preserved; the effective value below is authoritative.';

  @override
  String get accountsConnection => 'Connection';

  @override
  String get accountsHttp => 'HTTP';

  @override
  String get accountsWebSocket => 'WebSocket';

  @override
  String get accountsUnsavedTitle => 'Save account changes?';

  @override
  String get accountsUnsavedBody =>
      'Save before leaving, discard your changes, or keep editing. If saving fails, your input stays here.';

  @override
  String get accountsDiscard => 'Discard changes';

  @override
  String get accountsKeepEditing => 'Keep editing';

  @override
  String get accountsDirty => 'Unsaved changes';

  @override
  String get accountsTemplatePickerHint =>
      'Choose a model API account or an official ACP integration.';

  @override
  String get accountsDeleteTitle => 'Delete this account?';

  @override
  String get accountsDeleteBody =>
      'Only remove the selected account after checking references. History and bills are kept. Removing an ACP integration does not sign out the official program.';

  @override
  String get accountsBack => 'Back to accounts';

  @override
  String get accountsClearSearch => 'Clear search';

  @override
  String get accountsShowCredential => 'Show credential';

  @override
  String get accountsHideCredential => 'Hide credential';

  @override
  String get promptAccepted => 'Accepted';

  @override
  String get composerSendAndContinue => 'Send and continue';

  @override
  String get appTitle => 'anywork';

  @override
  String get trayShowWindow => 'Show main window';

  @override
  String get trayExit => 'Exit';

  @override
  String get sidebarProjects => 'Projects';

  @override
  String get sidebarSessions => 'Sessions';

  @override
  String get sidebarLoadingMore => 'Loading more sessions…';

  @override
  String get sidebarLoadError => 'Failed to load more sessions';

  @override
  String get shutdownTitle => 'Shutting down safely';

  @override
  String shutdownUpdateTitle(String version) {
    return 'Closing to install update $version';
  }

  @override
  String get shutdownUpdateSaving => 'Stopping chats and saving data…';

  @override
  String get shutdownUpdateRestartHint =>
      'The installer can finish the update after the app closes and then reopen it.';

  @override
  String shutdownUpdateHandoffFailed(String version, String reason) {
    return 'Couldn’t start the installer for version $version ($reason). Reopen the app and use Update to try again.';
  }

  @override
  String shutdownUpdateHandoffUnknown(String version) {
    return 'The installation outcome for version $version is unknown. Wait for the installer to finish, then check the installed version.';
  }

  @override
  String get shutdownUpdateVersionUnknown => 'unknown';

  @override
  String get shutdownUpdateNotReady => 'the verified update is no longer ready';

  @override
  String get shutdownUpdateHandoffTimedOut =>
      'starting the installer timed out';

  @override
  String get shutdownUpdateInstallerLaunchFailed =>
      'the system could not start it';

  @override
  String shutdownUpdateInstallerWaiting(String version) {
    return 'The installer for version $version has started and will wait for the app to close.';
  }

  @override
  String get shutdownIncomplete =>
      'The app could not finish shutting down cleanly.';

  @override
  String get shutdownFinalizing => 'Finishing up';

  @override
  String get shutdownFinalizingHint =>
      'Necessary diagnostics were recorded; the app will exit automatically.';

  @override
  String get shutdownPhaseStoppingSubscriptions => 'Stopping subscriptions';

  @override
  String get shutdownPhaseCancellingTurns => 'Stopping active turns';

  @override
  String get shutdownPhaseFlushingPersistence => 'Saving sessions';

  @override
  String get shutdownPhaseStoppingAgents => 'Stopping collaborative agents';

  @override
  String get shutdownPhaseStoppingMcp => 'Stopping MCP servers';

  @override
  String get shutdownPhaseStoppingLsp => 'Stopping language servers';

  @override
  String get shutdownPhaseClosingStores => 'Closing databases';

  @override
  String get shutdownPhaseStopped => 'Runtime stopped';

  @override
  String shutdownPendingCommits(int count) {
    return '$count commits pending';
  }

  @override
  String get sidebarCloseProject => 'Close project';

  @override
  String get sidebarArchiveProjectConfirmTitle => 'Archive project';

  @override
  String sidebarArchiveProjectConfirmBody(String project) {
    return 'Archiving “$project” archives its sessions, discards the project draft, and cleans up managed session worktrees. Uncommitted or unintegrated content in those worktrees will be permanently lost. Continue?';
  }

  @override
  String get sidebarArchiveProjectConfirmAction => 'Archive project';

  @override
  String get sidebarArchiveSession => 'Archive session';

  @override
  String get sidebarArchiveSessionFailed => 'Could not archive this session.';

  @override
  String get sidebarArchiveSessionBusy =>
      'Could not archive this session. It may still be running.';

  @override
  String sidebarArchiveSessionFailedReason(
    String reason,
    String correlationId,
  ) {
    return 'Could not archive this session: $reason (diagnostic ID: $correlationId)';
  }

  @override
  String get sidebarArchiveSessionConfirmTitle => 'Archive session';

  @override
  String get sidebarArchiveSessionConfirmBody =>
      'Archiving stops this session and its child sessions, saves a snapshot of the current workspace, then removes the managed worktree and clears temporary files. Unarchiving rebuilds it and restores the snapshot. Conversation history and attachments are kept.';

  @override
  String get sidebarArchiveSessionConfirmAction => 'Archive';

  @override
  String sidebarArchiveSessionSucceeded(String title) {
    return 'Archived “$title”';
  }

  @override
  String sidebarArchiveSessionResultFailed(String title, String reason) {
    return 'Could not archive “$title”. $reason';
  }

  @override
  String get sidebarDeleteSession => 'Delete session';

  @override
  String sidebarDeleteSessionConfirmTitle(String title) {
    return 'Permanently delete “$title” and all its child sessions?';
  }

  @override
  String get sidebarDeleteSessionConfirmBody =>
      'This permanently deletes the tree’s chat history, attachments and resources, notes and plans, reports and evaluations, call statistics, temporary files, artifacts, the managed worktree, and its archive restore snapshot. This cannot be undone. The ordinary project directory is not affected.';

  @override
  String get sidebarDeleteSessionConfirmAction => 'Delete permanently';

  @override
  String sidebarDeleteSessionSucceeded(String title) {
    return 'Deleted “$title”';
  }

  @override
  String sidebarDeleteSessionResultFailed(String title, String reason) {
    return 'Could not delete “$title”. $reason';
  }

  @override
  String get sidebarRenameSession => 'Rename session';

  @override
  String get sidebarRenameSessionTitle => 'Rename session';

  @override
  String get sidebarRenameSessionInput => 'Session title';

  @override
  String get sidebarRenameSessionEmpty => 'Enter a session title.';

  @override
  String get sidebarRenameSessionTooLong =>
      'Session titles can be at most 80 characters.';

  @override
  String get sidebarRenameSessionFailed => 'Could not rename this session.';

  @override
  String get commonCancel => 'Cancel';

  @override
  String get commonSave => 'Save';

  @override
  String get sidebarNewSession => 'New session';

  @override
  String get sidebarSessionWorktree => 'Session worktree';

  @override
  String get sidebarWorktreeIssue => 'Worktree issue';

  @override
  String get sidebarArchiveWorktreeMissingConfirmBody =>
      'The worktree directory no longer exists, so archiving stops this session and its child sessions and clears temporary files without saving a workspace snapshot. Conversation history and attachments are kept.';

  @override
  String get composerWorktreeBaseTooltip => 'Worktree base branch';

  @override
  String get composerWorktreeBaseDefault => 'Default (current HEAD)';

  @override
  String get composerWorktreeBaseSearch => 'Search branches';

  @override
  String get composerWorktreeBaseRefresh => 'Refresh branch list';

  @override
  String get composerWorktreeBaseUnborn => 'The repository has no commits yet';

  @override
  String get worktreeStatusHeadTag => 'HEAD';

  @override
  String worktreeStatusDetached(String commit) {
    return 'detached @ $commit';
  }

  @override
  String worktreeStatusChangedCount(int count) {
    return '+$count';
  }

  @override
  String worktreeStatusBaseline(String ref, String commit) {
    return 'Base $ref · $commit';
  }

  @override
  String get worktreeStatusMissing => 'Worktree missing';

  @override
  String get worktreeStatusAnomaly => 'Worktree issue';

  @override
  String get worktreeStatusMigrationPending => 'Migration pending';

  @override
  String get worktreeStatusCreateBranch => 'Create branch here…';

  @override
  String get worktreeStatusRefresh => 'Refresh status';

  @override
  String get worktreeStatusCopyPath => 'Copy worktree path';

  @override
  String get worktreeStatusCopyOriginalPath => 'Copy original path';

  @override
  String get worktreeStatusRecreate => 'Recreate worktree';

  @override
  String get worktreeStatusRetryMigration => 'Retry worktree migration';

  @override
  String get worktreeStatusRecreated => 'Worktree recreated';

  @override
  String get worktreeStatusMigrationRetried => 'Worktree migration completed';

  @override
  String get worktreeStatusPathCopied => 'Worktree path copied';

  @override
  String get worktreeCreateBranchTitle => 'Create branch here';

  @override
  String get worktreeCreateBranchHint => 'feat/my-branch';

  @override
  String get worktreeCreateBranchConfirm => 'Create';

  @override
  String get worktreeCreateBranchEmpty => 'Branch name cannot be empty.';

  @override
  String get worktreeCreateBranchInvalid =>
      'Branch name cannot contain spaces.';

  @override
  String worktreeCreateBranchSucceeded(String name) {
    return 'Created branch $name';
  }

  @override
  String get missingWorktreeTitle => 'The worktree directory no longer exists';

  @override
  String get missingWorktreeSnapshotTag => 'Restore snapshot available';

  @override
  String get missingWorktreeArchive => 'Archive session';

  @override
  String get missingWorktreeRecreate => 'Recreate worktree';

  @override
  String get missingWorktreeComposerBlocked =>
      'The worktree is missing; recreate it before sending';

  @override
  String get sidebarOpenProject => 'Open project';

  @override
  String get sidebarSettings => 'Settings';

  @override
  String get sidebarUpdateNow => 'Update';

  @override
  String get runtimeFatalTitle => 'anywork could not start';

  @override
  String get runtimeFatalRetry => 'Retry';

  @override
  String persistenceDegraded(int count) {
    return 'Saving is temporarily unavailable. $count in-memory update(s) are waiting; you can continue the conversation.';
  }

  @override
  String persistenceRecovering(int count) {
    return 'Saving has recovered and is flushing $count pending update(s). You can continue the conversation.';
  }

  @override
  String persistenceBlocked(int count) {
    return 'Saving is blocked with $count pending update(s) and needs attention.';
  }

  @override
  String get persistenceExecutionPaused =>
      'Saving failed; execution is paused.';

  @override
  String get persistenceNewWorkPaused =>
      'Saving failed; new work is paused while in-flight work winds down.';

  @override
  String get persistenceRetry => 'Retry saving';

  @override
  String get threadUnopenedTitle => 'Session not opened yet';

  @override
  String get threadUnopenedBody =>
      'This session is only selected. Open it to load its current state and history; nothing resumes until you send a message.';

  @override
  String get threadOpenAction => 'Open session';

  @override
  String get timelineMemberEarlierStages => 'Earlier recorded stages';

  @override
  String get timelineMemberData => 'Structured data';

  @override
  String get timelineMemberContentDirectory => 'Content directory';

  @override
  String get timelineItemBodyLoad => 'Load full content';

  @override
  String get timelineItemBodyLoading => 'Loading full content…';

  @override
  String get timelineItemBodyPending =>
      'Full content is not durable yet; retry shortly.';

  @override
  String get timelineItemBodyRetry => 'Retry';

  @override
  String get timelineItemBodyUnavailable =>
      'Full content is unavailable from this data source.';

  @override
  String get persistenceQueueTitle => 'Persistence diagnostics';

  @override
  String get persistenceQueueUnavailable =>
      'Queue pressure is unavailable from this data source.';

  @override
  String persistenceQueuePending(int operations, int bytes) {
    return 'Queued: $operations operation(s), $bytes byte(s)';
  }

  @override
  String persistenceQueueInFlight(int bytes) {
    return 'Writing: $bytes byte(s)';
  }

  @override
  String persistenceQueueOldestAge(int millis) {
    return 'Oldest unsaved: $millis ms';
  }

  @override
  String persistenceQueueError(String message) {
    return 'Last error: $message';
  }

  @override
  String get persistenceQueueRefresh => 'Refresh diagnostics';

  @override
  String get persistenceQueueShowDetails => 'Show diagnostics';

  @override
  String get persistenceQueueHideDetails => 'Hide diagnostics';

  @override
  String get persistenceHistoryPaused => 'Session history saving is paused';

  @override
  String get persistenceHistoryWriteFailed => 'History save failed';

  @override
  String get persistenceHistoryRetrySave => 'Retry saving';

  @override
  String get persistenceHistoryResume => 'Resume execution';

  @override
  String get persistenceHistoryResumeHint => 'Retry saving to enable resume';

  @override
  String get persistenceStatisticsGap =>
      'Call statistics are incomplete; missing usage is unknown, not zero.';

  @override
  String recoveryGlobalWarning(int count) {
    return '$count recovery issue(s) need attention';
  }

  @override
  String get recoveryArchiveNotice =>
      'Migration could not continue. Previous data was archived and anywork started with default settings. Archive:';

  @override
  String get recoveryArchiveDismiss => 'Dismiss archive notice';

  @override
  String get sidebarNew => 'New';

  @override
  String get sidebarOpen => 'Open';

  @override
  String get shellNoSession => 'New session';

  @override
  String get startPageWelcome => 'What can I help you build?';

  @override
  String get preparationTitle => 'Preparing your session';

  @override
  String get preparationSubtitle =>
      'Your request will start once the workspace is ready.';

  @override
  String get preparationFailedTitle => 'Environment setup incomplete';

  @override
  String get preparationRetainedBody =>
      'Your prompt and attachments are kept in this submission. Retrying uses its original settings and does not change your current draft.';

  @override
  String get preparationUnknownTitle => 'Creation outcome unconfirmed';

  @override
  String get preparationUnknownBody =>
      'The connection ended before session creation was confirmed. Do not send again.';

  @override
  String get preparationCheckProject => 'Check project';

  @override
  String get preparationWorkspace => 'Prepare workspace';

  @override
  String get preparationInitializeSession => 'Initialize session';

  @override
  String get preparationSubmitPrompt => 'Submit request';

  @override
  String get preparationWaiting => 'Waiting to begin…';

  @override
  String get preparationCheckingProject =>
      'Checking the project and session configuration…';

  @override
  String get preparationPreparingWorkspace =>
      'Preparing the session workspace…';

  @override
  String get preparationResolvingRepository =>
      'Checking the Git repository and base commit…';

  @override
  String get preparationCreatingWorktree =>
      'Creating the worktree and checking out files…';

  @override
  String get preparationInitializingSession =>
      'Initializing the session environment…';

  @override
  String get preparationSubmittingPrompt => 'Submitting your first request…';

  @override
  String get preparationMoreDetails => 'More details';

  @override
  String get preparationProjectLabel => 'Project';

  @override
  String get preparationRemoteLabel => 'Remote host';

  @override
  String get preparationPathLabel => 'Workspace path';

  @override
  String get preparationBranchLabel => 'Worktree branch';

  @override
  String get preparationDiagnosticLabel => 'Diagnostic ID';

  @override
  String get preparationStepComplete => 'Complete';

  @override
  String get preparationStepPending => 'Pending';

  @override
  String get preparationStepRunning => 'In progress';

  @override
  String get preparationStepFailed => 'Incomplete';

  @override
  String startPageProject(String project) {
    return 'Working in $project';
  }

  @override
  String get startPageStandaloneBody =>
      'No project needed. Files are saved in your Documents/anywork folder.';

  @override
  String get startPageOpenProjectTitle => 'Open a project to get started';

  @override
  String get startPageOpenProjectBody =>
      'Choose a project from the sidebar before sending your first message.';

  @override
  String shellSessionUpdated(String mode, String time) {
    return '$mode · updated $time';
  }

  @override
  String get settingsScopeGlobal => 'Global';

  @override
  String get settingsScopeProject => 'Project';

  @override
  String get settingsProjectTitle => 'Project settings';

  @override
  String get settingsSelectProject => 'Select a project';

  @override
  String get settingsNoProjects => 'No open projects';

  @override
  String get settingsProjectUnavailable =>
      'This project is no longer available. Select another project.';

  @override
  String get settingsSkillDiscoveryProject => 'Discovery project';

  @override
  String get settingsChooseSkillDiscoveryProject =>
      'Select a project to discover skills';

  @override
  String get settingsProjectSkillsEmpty => 'No skills discovered';

  @override
  String get settingsSkillUnknownSource => 'Unknown source';

  @override
  String get settingsSkillDisabledGlobally => 'Disabled globally';

  @override
  String get settingsSkillGlobalSwitch => 'Global skill switch';

  @override
  String get settingsManageGlobal => 'Manage in global settings';

  @override
  String get settingsMcpScopeUnavailable =>
      'This SSH environment is unavailable.';

  @override
  String get settingsMcpConfiguredOnSsh => 'Configured on SSH';

  @override
  String get settingsMcpEntryEnabled => 'Enabled';

  @override
  String get settingsBack => 'Back';

  @override
  String get settingsBackToChat => 'Back to chat';

  @override
  String get settingsWorkspaceGroup => 'Workspace';

  @override
  String get settingsSystemGroup => 'System';

  @override
  String get settingsAccountsTab => 'Accounts';

  @override
  String get settingsInstructionsTab => 'Instructions';

  @override
  String get settingsSkillsTab => 'Skills';

  @override
  String get settingsAgentsTab => 'Agents';

  @override
  String get settingsMcpTab => 'MCP';

  @override
  String get settingsLspTab => 'LSP';

  @override
  String get settingsStatisticsTab => 'Statistics';

  @override
  String get settingsSecurityTab => 'Security';

  @override
  String get settingsGeneralTab => 'General';

  @override
  String get settingsSshTab => 'SSH';

  @override
  String get settingsBotsTab => 'Bots';

  @override
  String get settingsBotsTitle => 'Feishu bots';

  @override
  String get settingsBotsAdd => 'Add bot';

  @override
  String get settingsBotsEmptyTitle => 'No bots yet';

  @override
  String get settingsBotsSetupTitle => 'Add Feishu bot';

  @override
  String get settingsBotsName => 'Bot name';

  @override
  String get settingsBotsNoProject => 'No associated project';

  @override
  String get settingsBotsProject => 'Linked project';

  @override
  String get settingsBotsRiskAck =>
      'Remote messages can run local tools with full-access';

  @override
  String get settingsBotsScan => 'Scan to create Feishu app';

  @override
  String get settingsBotsManual => 'Connect existing app';

  @override
  String get settingsBotsAppId => 'App ID';

  @override
  String get settingsBotsSecret => 'App Secret';

  @override
  String get settingsBotsSave => 'Save';

  @override
  String get settingsBotsPendingTitle => 'Pending local save';

  @override
  String get settingsBotsPendingPreparing => 'Preparing credentials';

  @override
  String get settingsBotsPendingUncertain => 'Commit needs verification';

  @override
  String get settingsBotsPendingCleanup => 'Cleanup pending';

  @override
  String get settingsBotsPendingCleanupCommitted => 'Saved; cleanup pending';

  @override
  String get settingsBotsPendingIdle => 'Idle';

  @override
  String get settingsBotsVerify => 'Verify';

  @override
  String get settingsBotsConnectionConnected => 'Connected';

  @override
  String get settingsBotsConnectionConnecting => 'Connecting';

  @override
  String get settingsBotsConnectionFailed => 'Failed';

  @override
  String get settingsBotsConnectionIdle => 'Disabled';

  @override
  String get settingsBotsCredentialStored => 'Secret saved';

  @override
  String get settingsBotsCredentialSession => 'Session-only secret';

  @override
  String get settingsBotsCredentialMissing => 'Secret missing';

  @override
  String get settingsBotsCredentialUnavailable => 'Secret unavailable';

  @override
  String settingsBotsRegistrationStatus(String status) {
    return '$status';
  }

  @override
  String get settingsBotsOpenLink => 'Open in browser';

  @override
  String get settingsBotsOpenFeishu => 'Open in Feishu';

  @override
  String get settingsBotsOpenLinkFailed =>
      'Could not open link; scan QR or copy link';

  @override
  String get settingsBotsOpenChat => 'Open in Feishu';

  @override
  String get settingsBotsOpenChatBrowser => 'Open in web';

  @override
  String get settingsBotsPolicyDenied =>
      'Feishu access policy denied API requests for this app';

  @override
  String get settingsBotsPolicyDeniedHint =>
      'Ask your org admin to allow this app\'s access policy, then retry';

  @override
  String settingsBotsPlatformCode(String code) {
    return 'Code $code';
  }

  @override
  String get settingsBotsCopyLink => 'Copy link';

  @override
  String get settingsBotsRegistrationBusy =>
      'Committing local configuration; cannot cancel now';

  @override
  String get settingsBotsCancelRegistration => 'Cancel';

  @override
  String get settingsBotsRegIdle => 'Idle';

  @override
  String get settingsBotsRegPreparing => 'Preparing';

  @override
  String get settingsBotsRegWaiting => 'Waiting for Feishu';

  @override
  String get settingsBotsRegSlowDown => 'Waiting (rate limited)';

  @override
  String get settingsBotsRegCommitting => 'Saving configuration';

  @override
  String get settingsBotsRegCompleted => 'Completed';

  @override
  String get settingsBotsRegDenied => 'Denied';

  @override
  String get settingsBotsRegExpired => 'Expired';

  @override
  String get settingsBotsRegCancelled => 'Cancelled';

  @override
  String get settingsBotsRegFailed => 'Failed';

  @override
  String get settingsBotsQrFailed =>
      'QR code unavailable; use the links to continue';

  @override
  String get settingsBotsAppIdLocked => 'Locked after activity';

  @override
  String get settingsBotsEnabled => 'Enable connection';

  @override
  String get settingsBotsRetryConnection => 'Retry';

  @override
  String get settingsBotsTools => 'Allow project bot tools';

  @override
  String get settingsBotsTrustedUsers => 'Trusted users';

  @override
  String get settingsBotsTrustedChats => 'Trusted groups';

  @override
  String get settingsBotsRevoke => 'Revoke';

  @override
  String get settingsBotsApprove => 'Approve';

  @override
  String get settingsBotsClearPairing => 'Dismiss';

  @override
  String get settingsBotsClearPairingHint =>
      'Clears request only without changing trust';

  @override
  String get settingsBotsNoTrustedUsers => 'No trusted users';

  @override
  String get settingsBotsNoTrustedChats => 'No trusted groups';

  @override
  String get settingsBotsConversations => 'Conversations';

  @override
  String get settingsBotsRefreshConversations => 'Refresh';

  @override
  String get settingsBotsMessages => 'Message history';

  @override
  String get settingsBotsSendHint => 'Write a Markdown message';

  @override
  String get settingsBotsSend => 'Send';

  @override
  String settingsBotsSendStatus(String status) {
    return 'Send status: $status';
  }

  @override
  String get settingsBotsSourceGroup => 'Group';

  @override
  String get settingsBotsSourceDirect => 'Direct';

  @override
  String get settingsBotsEdit => 'Edit';

  @override
  String get botsDeleteConfig => 'Delete configuration';

  @override
  String botsDeleteConfigTitle(String name) {
    return 'Delete configuration for $name?';
  }

  @override
  String get botsDeleteConfigBody =>
      'This disconnects the bot and removes its local credentials. Saved conversations and the Feishu app are kept.';

  @override
  String get settingsBotsDismiss => 'Cancel';

  @override
  String get settingsBotsPreserveSecret =>
      'Leave blank to keep existing secret';

  @override
  String get settingsBotsClearSecret => 'Remove saved secret';

  @override
  String get settingsBotsOperationFailed =>
      'Operation failed; check current state and retry';

  @override
  String get settingsBotsModelMissing =>
      'No model configured yet; set a model before expecting remote replies';

  @override
  String get settingsBotsApproveGroup => 'Authorize group';

  @override
  String get settingsBotsNextPage => 'Load more';

  @override
  String get settingsBotsRefreshMessages => 'Refresh';

  @override
  String get settingsBotsOpenConsole => 'Open Feishu Console';

  @override
  String get settingsBotsOpenConsoleFailed => 'Could not open Feishu Console';

  @override
  String get settingsBotsConnectionReconnecting => 'Reconnecting';

  @override
  String get settingsBotsSendOperation => 'Operation';

  @override
  String get settingsBotsNoReplay =>
      'Some content may have been delivered; retained without auto-replay';

  @override
  String get settingsBotsSendSucceeded => 'Delivered';

  @override
  String get settingsBotsSendPartial => 'Partially delivered';

  @override
  String get settingsBotsSendRejected => 'Rejected';

  @override
  String get settingsBotsSendUnknown => 'Outcome unknown';

  @override
  String get settingsSshTitle => 'Remote development';

  @override
  String get settingsSshSubtitle =>
      'Servers come from your ~/.ssh/config; anywork manages only its own marked blocks.';

  @override
  String get settingsSshAdd => 'Add server';

  @override
  String get settingsSshEmpty => 'No SSH servers yet.';

  @override
  String get settingsSshManagedByCore =>
      'OpenSSH and the minimal remote helper are managed locally.';

  @override
  String get settingsSshTest => 'Test connection';

  @override
  String get settingsSshReconnect => 'Reconnect';

  @override
  String get settingsSshReconnectHint =>
      'Reconnect to load the latest remote environment. Running remote commands will be interrupted.';

  @override
  String get settingsSshOpenProject => 'Open project';

  @override
  String get settingsSshEdit => 'Edit';

  @override
  String get settingsSshDelete => 'Delete';

  @override
  String get settingsSshReady => 'Ready';

  @override
  String get settingsSshDeleteTitle => 'Delete SSH server?';

  @override
  String settingsSshDeleteBody(String name) {
    return 'Delete $name? Projects using this server must be removed first.';
  }

  @override
  String get settingsSshAlias => 'Alias (Host)';

  @override
  String get settingsSshProjectName => 'Project name';

  @override
  String get settingsSshHost => 'Host';

  @override
  String get settingsSshUsername => 'Username';

  @override
  String get settingsSshPort => 'Port';

  @override
  String get settingsSshIdentityFile => 'Identity file (optional)';

  @override
  String get settingsSshIdentityHelper => 'Uses the ssh agent when left empty.';

  @override
  String get settingsSshEditTitle => 'Edit SSH server';

  @override
  String get settingsSshPassword => 'Password (optional)';

  @override
  String get settingsSshPasswordHelper =>
      'Saved in your system credential store, never written to ~/.ssh/config. Leave empty to use a key or prompt on connect.';

  @override
  String get settingsSshPasswordSavedHint =>
      'Password saved — leave empty to keep';

  @override
  String get settingsSshPasswordClear => 'Clear saved password';

  @override
  String get settingsSshPasswordClearedHint =>
      'Saved password will be cleared on save';

  @override
  String get settingsSshPasswordBadge => 'Password saved';

  @override
  String settingsSshKeyBadge(String path) {
    return 'Key: $path';
  }

  @override
  String get settingsSshAuthPromptTitle => 'Enter SSH password';

  @override
  String settingsSshAuthPromptSubtitle(String target) {
    return 'Password authentication is required to connect to $target.';
  }

  @override
  String get settingsSshAuthPasswordLabel => 'SSH password';

  @override
  String get settingsSshAuthPasswordRequired => 'Enter the SSH password';

  @override
  String get settingsSshAuthRememberPassword =>
      'Save password in system credential store';

  @override
  String get settingsSshAuthConnect => 'Connect';

  @override
  String get settingsSshPasswordAuthUnavailable =>
      'This server does not offer password authentication. Configure an SSH key or start ssh-agent.';

  @override
  String get settingsSshReadOnlyEntry =>
      'Hand-written entry — edit it in ~/.ssh/config.';

  @override
  String get settingsSshSave => 'Save';

  @override
  String get settingsSshAliasRequired => 'Enter an alias';

  @override
  String get settingsSshAliasInvalid =>
      'Alias must be a single token without spaces or wildcards';

  @override
  String get settingsSshAliasHelper =>
      'Stored as a Host entry in ~/.ssh/config; cannot be renamed later.';

  @override
  String get settingsSshHostRequired => 'Enter a host address';

  @override
  String get settingsSshUsernameRequired => 'Enter a username';

  @override
  String get settingsSshPortInvalid => 'Port must be a number from 1 to 65535';

  @override
  String get settingsSshChooseDirectory => 'Choose remote directory';

  @override
  String get settingsSshOpenThisDirectory => 'Open this directory';

  @override
  String get settingsSshGo => 'Go';

  @override
  String get settingsSshDirectoryPathLabel => 'Remote path';

  @override
  String get settingsSshDirectoryPathHint => '/home/user/project';

  @override
  String get settingsSshPathRequired => 'Enter a remote directory path';

  @override
  String get settingsSshPathAbsolute =>
      'Path must be an absolute POSIX path starting with /';

  @override
  String get settingsSshDirectoryEmpty => 'This directory is empty';

  @override
  String get settingsSshDirectoryEmptyHint =>
      'No subdirectories here — you can still open this directory.';

  @override
  String get settingsSshUp => 'Parent directory';

  @override
  String get settingsSshOpenFailed =>
      'Couldn\'t open this directory. Check the server and try again.';

  @override
  String get composerHint => 'Describe what you need...';

  @override
  String get composerModelSearch => 'Search models or agents';

  @override
  String get composerModelSearchEmpty => 'No matching models or agents';

  @override
  String get composerManageModels => 'Manage models and agents';

  @override
  String get composerSend => 'Send';

  @override
  String get composerStop => 'Stop';

  @override
  String get composerSubmissionSending => 'Sending';

  @override
  String get timelineInputPending =>
      'Waiting to be included in a model request';

  @override
  String get composerSubmissionAccepted => 'Received, waiting for sync';

  @override
  String get composerSubmissionFailed => 'Send failed';

  @override
  String get composerSubmissionUnknown => 'Send outcome unconfirmed';

  @override
  String get composerRetrySubmission => 'Retry';

  @override
  String get composerRemoveSubmission => 'Remove';

  @override
  String get compileModeSimple => 'Simple';

  @override
  String get compileModeTask => 'Task';

  @override
  String get statusCost => 'Cost';

  @override
  String get statusCapabilitiesTitle => 'Started items';

  @override
  String get statusServiceConnecting => 'Connecting';

  @override
  String get statusServiceStopping => 'Stopping';

  @override
  String get statusServiceUnsupported => 'Unsupported';

  @override
  String get statusSessionMode => 'Session mode';

  @override
  String get statusSessionModeLocked =>
      'Session mode cannot change while the session is running or a workflow is active';

  @override
  String get statusSelectorsNotReady =>
      'Session settings are not ready yet, or a submission is in flight; the selection is unavailable for now.';

  @override
  String get statusModeNeedsProject =>
      'Choose a project before setting the session mode.';

  @override
  String get composerWorkspaceModeLabel => 'Session workspace';

  @override
  String get composerWorkspaceModeLocal => 'Project directory';

  @override
  String get composerWorkspaceModeWorktree => 'New worktree';

  @override
  String get statusPlannerModel => 'Main agent model';

  @override
  String get composerRefreshEditor => 'Refresh editor';

  @override
  String get composerRecoverWorkspace => 'Check workspace again';

  @override
  String get statusModelRouteUnavailable =>
      'Current model unavailable; show reason';

  @override
  String statusModelRouteUnavailableDetail(String reason) {
    return 'Current model unavailable: $reason';
  }

  @override
  String get statusModelRouteUnavailableFallback =>
      'The current model route is unavailable. Check the account and model settings.';

  @override
  String get statusModelSwitchWhileInactive =>
      'This session is closing, closed, or unavailable due to an error. Restore it before changing the model.';

  @override
  String get statusModelNoticeDismiss => 'Dismiss model notice';

  @override
  String get statusExecutorModel => 'Executor model';

  @override
  String get statusReasoningEffort => 'Reasoning effort';

  @override
  String get contextAgentUsage => 'Agent usage';

  @override
  String get contextAgentCosts => 'Agent costs';

  @override
  String get contextInputTokens => 'Input';

  @override
  String get contextOutputTokens => 'Output';

  @override
  String get contextReasoningTokens => 'Reasoning tokens';

  @override
  String get contextModelCalls => 'Model calls';

  @override
  String get contextAcpInternalCalls => 'Verified internal calls';

  @override
  String get contextCacheHitRate => 'Cache hit rate';

  @override
  String get contextTotalTokens => 'Total';

  @override
  String get contextPartial => 'Partial';

  @override
  String get contextNotApplicable => 'N/A';

  @override
  String get contextNoSamples => 'No samples';

  @override
  String contextCoverageRatio(String covered, String applicable) {
    return '$covered/$applicable';
  }

  @override
  String get contextLiveGap => 'Live rate interrupted';

  @override
  String contextAdmissionGap(String count) {
    return 'Ledger gap ($count)';
  }

  @override
  String contextAdmissionGapIds(String ids) {
    return 'Recent IDs: $ids';
  }

  @override
  String get coverageReasonProviderUnreported => 'Unreported';

  @override
  String get coverageReasonNotApplicable => 'N/A';

  @override
  String get coverageReasonNonTerminal => 'Non-terminal';

  @override
  String get coverageReasonCancelledBeforeUsage => 'Cancelled before usage';

  @override
  String get coverageReasonInvalid => 'Invalid';

  @override
  String get coverageReasonLegacyUnknown => 'Legacy unknown';

  @override
  String get coverageReasonLedgerAdmissionGap => 'Ledger gap';

  @override
  String get coverageReasonOverflow => 'Overflow';

  @override
  String get admissionGapQueueFull => 'Queue full';

  @override
  String get admissionGapQueueBytes => 'Queue bytes limit';

  @override
  String get admissionGapWriterClosed => 'Writer closed';

  @override
  String get admissionGapUnattributed => 'Unattributed';

  @override
  String get admissionGapInvalid => 'Invalid record';

  @override
  String get admissionGapConflict => 'Record conflict';

  @override
  String get admissionGapOverflow => 'Counter overflow';

  @override
  String get admissionGapWriterPanic => 'Writer panic';

  @override
  String get admissionGapPostLeaseRejected => 'Rejected after lease';

  @override
  String get admissionGapScopeSession => 'Session';

  @override
  String get admissionGapScopeGlobal => 'Global';

  @override
  String get contextGapsStale => 'Gap summary refreshing';

  @override
  String get statsHistoryDiagnostics => 'Call diagnostics';

  @override
  String get statsHistoryMissingOnly => 'Issues only';

  @override
  String get statsHistoryAllFields => 'All fields';

  @override
  String get statsHistoryLoadMore => 'Load more';

  @override
  String get statsHistoryEmpty => 'No matching calls';

  @override
  String get statsHistoryRecordId => 'Record';

  @override
  String get statsHistoryOutcome => 'Outcome';

  @override
  String get statsHistoryAccountModel => 'Account / Model';

  @override
  String get statsHistoryPurpose => 'Purpose';

  @override
  String get statsHistoryCompletedAt => 'Completed';

  @override
  String get statsHistoryIssues => 'Issues';

  @override
  String get statsFieldInput => 'Input';

  @override
  String get statsFieldOutput => 'Output';

  @override
  String get statsFieldCacheRead => 'Cache read';

  @override
  String get statsFieldCacheWrite => 'Cache write';

  @override
  String get statsFieldReasoning => 'Reasoning';

  @override
  String get statsFieldTotal => 'Total';

  @override
  String get statsFieldInferenceCount => 'Calls';

  @override
  String get statsFieldCachePair => 'Cache pair';

  @override
  String get statsFieldThroughputPair => 'Throughput';

  @override
  String get statsOutcomeSucceeded => 'Succeeded';

  @override
  String get statsOutcomeFailed => 'Failed';

  @override
  String get statsOutcomeCancelled => 'Cancelled';

  @override
  String get statsOutcomeUnknown => 'Unknown';

  @override
  String get statsHistoryRecentGapIds => 'Recent gap IDs';

  @override
  String get statsHistoryShowAll => 'All calls';

  @override
  String get statusContextLabel => 'Context';

  @override
  String get statusContextRemainingLabel => 'To compact';

  @override
  String statusContextOverLimitValue(String tokens) {
    return '$tokens over';
  }

  @override
  String get statusModelMaxContextLabel => 'Max context';

  @override
  String get statusAutoCompactLimitLabel => 'Compact at';

  @override
  String get sessionAllAgentsCostTooltip =>
      'Cost for all agents in this session';

  @override
  String get sessionCostIncompleteUsage => 'Incomplete usage';

  @override
  String get sessionMoreActionsTooltip => 'More actions';

  @override
  String get sessionOpenWorkspace => 'Open workspace';

  @override
  String get sessionOpenWith => 'Open with';

  @override
  String get sessionOpenInVsCode => 'Open in VS Code';

  @override
  String get sessionOpenInZed => 'Open in Zed';

  @override
  String get sessionOpenInTerminal => 'Open in terminal';

  @override
  String get sessionVsCodeUnavailable =>
      'VS Code was not found on this machine';

  @override
  String get sessionZedUnavailable => 'Zed was not found on this machine';

  @override
  String get sessionTerminalUnavailableWindows =>
      'Windows Terminal (wt.exe) was not found';

  @override
  String get sessionTerminalUnavailableLinux =>
      'xdg-terminal-exec or x-terminal-emulator was not found';

  @override
  String get sessionTerminalUnavailableGeneric =>
      'External terminals are unsupported on this platform';

  @override
  String get sessionVsCodeOpenFailed => 'Failed to open VS Code';

  @override
  String get sessionZedOpenFailed => 'Failed to open Zed';

  @override
  String get sessionTerminalOpenFailed => 'Failed to open terminal';

  @override
  String get sessionOpenServerMissing =>
      'The SSH alias for this project is no longer in ~/.ssh/config';

  @override
  String get statisticsAcpTextEstimate => 'ACP text estimate';

  @override
  String acpTokenSpeedSemantics(String speed) {
    return 'Token speed: $speed';
  }

  @override
  String get statusLastConfirmedAgentTokenSpeed =>
      'Last confirmed output speed (includes the first-token wait)';

  @override
  String get settingsStatisticsTitle => 'Statistics';

  @override
  String get settingsStatisticsSummaryTitle => 'Model summary';

  @override
  String get settingsStatisticsHistoryTitle => 'Call history';

  @override
  String get statisticsRefresh => 'Refresh';

  @override
  String get statisticsRefreshing => 'Refreshing';

  @override
  String get statisticsPreviousPage => 'Previous page';

  @override
  String get statisticsNextPage => 'Next page';

  @override
  String statisticsItemRange(int first, int last, int total) {
    return '$first–$last of $total';
  }

  @override
  String statisticsPageNumber(int page, int pages) {
    return '$page / $pages';
  }

  @override
  String get settingsStatisticsAllModels => 'All models';

  @override
  String get settingsStatisticsEmpty => 'No call history yet.';

  @override
  String get settingsStatisticsSummaryEmpty =>
      'No model performance summaries yet.';

  @override
  String get settingsStatisticsFilteredEmpty => 'No calls match these filters.';

  @override
  String get settingsStatisticsGapTitle => 'Statistics have gaps';

  @override
  String get settingsStatisticsGapBody =>
      'Some calls could not be recorded; summaries and history may be incomplete.';

  @override
  String get settingsStatisticsReadFailedTitle => 'Could not read statistics';

  @override
  String get settingsStatisticsReadFailedBody =>
      'The displayed data may be unavailable or out of date.';

  @override
  String get settingsStatisticsMismatchesOnly => 'Mismatches only';

  @override
  String get settingsStatisticsMismatchEmpty =>
      'No model mismatches match these filters.';

  @override
  String get statisticsModel => 'Account / model';

  @override
  String get statisticsHistoryModelHeader => 'Model';

  @override
  String get statisticsConfiguredModel => 'Configured model';

  @override
  String get statisticsSentModel => 'Sent model';

  @override
  String get statisticsReportedModel => 'Reported model';

  @override
  String get statisticsUpstreamReportedModel => 'Upstream response model';

  @override
  String get statisticsModelMatched => 'Matched';

  @override
  String get statisticsModelMismatched => 'Mismatch';

  @override
  String get statisticsModelMismatchBadge => 'Model mismatch';

  @override
  String get statisticsModelUnreported => 'Not reported';

  @override
  String get statisticsModelLegacyUnknown => 'Not collected';

  @override
  String get statisticsMetricNotCollected => 'Not collected';

  @override
  String get statisticsModelUnavailable => 'Unavailable';

  @override
  String get statisticsReasoningEffort => 'Reasoning effort';

  @override
  String get statisticsReasoningEffortUnspecified =>
      'Unspecified / not recorded';

  @override
  String get statisticsSpeed => 'Output TPS (incl. first content)';

  @override
  String get statisticsSamples => 'Samples';

  @override
  String get statisticsInputTokens => 'Input tokens';

  @override
  String get statisticsCacheReadTokens => 'Cache read tokens';

  @override
  String get statisticsCacheWriteTokens => 'Cache write tokens';

  @override
  String get statisticsTotalTokens => 'Total tokens';

  @override
  String get statisticsOutputTokens => 'Output tokens';

  @override
  String get statisticsAverageTtft => 'Average first content';

  @override
  String get statisticsAverageResponse => 'Average total response';

  @override
  String get statisticsCompletedAt => 'Completed';

  @override
  String get statisticsDecode => 'After first content';

  @override
  String get statisticsTotalResponse => 'Total response';

  @override
  String statisticsTtftSampleCount(int count) {
    return '$count first-content samples';
  }

  @override
  String get settingsStatisticsThroughputNote =>
      'Output TPS = provider-reported output tokens × 1000 ÷ total response time (including the first-content wait). Total response runs from the request that produced the result to its normalized terminal event; failed retries, backoff, tool execution and post-terminal collection or saving are excluded. First content is the client’s first observation of non-empty text, reasoning, tool-input increments or complete tool input; the source is shown per call, not claimed as the provider’s first token. Output may include reasoning tokens without double counting. Time after first content is diagnostic, may be 0, and is not hardware decode time. Missing historical counters, sources and timing remain unknown, not 0.';

  @override
  String get statusTurnQueued => 'Queued';

  @override
  String get statusTurnPreparing => 'Preparing context';

  @override
  String get statusTurnResponding => 'Responding';

  @override
  String get statusTurnPlanning => 'Planning';

  @override
  String get statusTurnRunningTool => 'Running tool';

  @override
  String get statusTurnWaitingForApproval => 'Waiting for tool approval';

  @override
  String get statusTurnWaitingForUserInput => 'Waiting for input';

  @override
  String get statusTurnPersisting => 'Saving turn';

  @override
  String get statusInteractionToolApproval => 'Waiting for tool approval';

  @override
  String get statusInteractionUserInput => 'Waiting for input';

  @override
  String statusSkillsCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count skills',
      one: '1 skill',
    );
    return '$_temp0';
  }

  @override
  String statusMcpCount(int count) {
    return '$count MCP';
  }

  @override
  String statusLspCount(int count) {
    return '$count LSP';
  }

  @override
  String get statusLspIndexing => 'Indexing';

  @override
  String get statusLspBusy => 'Working';

  @override
  String statusLspActivityPercentage(int percentage) {
    return '$percentage%';
  }

  @override
  String statusAgentsCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count agents',
      one: '1 agent',
    );
    return '$_temp0';
  }

  @override
  String get statusSkillsSection => 'Skills';

  @override
  String agentSwitcherRunningCount(int count) {
    return '$count running';
  }

  @override
  String agentSwitcherWaitingCount(int count) {
    return '$count waiting for input';
  }

  @override
  String get statusMcpSection => 'MCP';

  @override
  String statusMcpToolCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count tools',
      one: '1 tool',
    );
    return '$_temp0';
  }

  @override
  String get statusMcpInactive => 'Not active';

  @override
  String get statusLspSection => 'LSP';

  @override
  String get agentDetailStatusQueued => 'Queued';

  @override
  String get agentDetailStatusRunning => 'Running';

  @override
  String get agentDetailStatusCompleted => 'Completed';

  @override
  String get agentDetailStatusErrored => 'Errored';

  @override
  String get agentDetailStatusInterrupted => 'Interrupted';

  @override
  String get agentDetailStatusShutdown => 'Shutdown';

  @override
  String get agentDetailPathLabel => 'Path';

  @override
  String get timelineEmptyTitle => 'No messages yet';

  @override
  String get timelineEmptyMessage =>
      'Open a project or start a session to begin.';

  @override
  String get timelineExternalLinkOpenFailed => 'Unable to open this link.';

  @override
  String get timelineAttachment => 'Attachment';

  @override
  String get timelineImageLoadFailed => 'Unable to load this image.';

  @override
  String get timelineImageRetry => 'Retry';

  @override
  String get timelineImageClose => 'Close image preview';

  @override
  String get timelineImageCardTitle => 'Image card';

  @override
  String get timelineImageCardEmpty => 'This image is unavailable';

  @override
  String timelineRemoteImageSource(String host) {
    return 'External image from $host';
  }

  @override
  String get timelineRemoteImageOpen => 'Click to load and preview';

  @override
  String get timelineRemoteImageLoading => 'Loading image';

  @override
  String get timelineRemoteImageRejected =>
      'This external image cannot be loaded.';

  @override
  String get timelineFileDownload => 'Download';

  @override
  String get timelineFileDownloadPause => 'Pause download';

  @override
  String get timelineFileDownloadResume => 'Resume download';

  @override
  String get timelineFileDownloadStop => 'Stop download';

  @override
  String get timelineFileDownloadComplete => 'Download complete';

  @override
  String get timelineFileDownloadPaused => 'Paused';

  @override
  String get timelineFileDownloadSelecting => 'Choosing destination';

  @override
  String get timelineFileOpenExternal => 'Open with default app';

  @override
  String get timelineFileOpenFolder => 'Open containing folder';

  @override
  String get timelineFileSaveAs => 'Save as';

  @override
  String get timelineFileMoreActions => 'More actions';

  @override
  String get timelineFileReadInPanel => 'Read in panel';

  @override
  String get timelineFileCopyFile => 'Copy file';

  @override
  String get timelineFileCopyLocalPath => 'Copy local path';

  @override
  String get timelineFileCopyRemotePath => 'Copy remote path';

  @override
  String get timelineFileCopyRelativePath => 'Copy relative path';

  @override
  String get timelineFileOpenSavedCopy => 'Open saved copy';

  @override
  String get timelineFileRevealSavedCopy => 'Show saved copy in folder';

  @override
  String get timelineFileCopied => 'File copied to clipboard';

  @override
  String get timelineFileCopyFailed => 'Could not copy file to clipboard';

  @override
  String get timelineFilePathCopied => 'Local path copied';

  @override
  String get timelineFileRemotePathCopied => 'Remote path copied';

  @override
  String get timelineFileRelativePathCopied => 'Relative path copied';

  @override
  String get timelineFileCopyPathFailed => 'Could not copy path';

  @override
  String get timelineJumpToLatest => 'Back to latest';

  @override
  String get timelineJumpToLatestWithNewOutput => 'New output · Back to latest';

  @override
  String get timelineNew => 'New';

  @override
  String get timelineLoadEarlier => 'Load earlier messages';

  @override
  String get timelineActivityNotLoaded => 'More activity to load';

  @override
  String get timelineDetailUnavailable => 'This content is no longer available';

  @override
  String get timelineReconnecting =>
      'Reconnecting messages… Current content is preserved.';

  @override
  String get timelineConnectionFailed =>
      'Unable to synchronize messages. Current content is preserved.';

  @override
  String get timelineReasoningFallback => 'Thinking';

  @override
  String get timelineReasoningActive => 'Thinking';

  @override
  String get timelineReasoningEnded => 'Thought ended';

  @override
  String get timelineReasoningFailed => 'Thinking failed';

  @override
  String get timelineReasoningCancelled => 'Thinking cancelled';

  @override
  String get timelineReasoningElapsedUnderSecond => 'Thought for less than 1s';

  @override
  String timelineReasoningElapsedDuration(String duration) {
    return 'Thought for $duration';
  }

  @override
  String get timelineGroupWorkedUnderSecond => 'Worked for less than 1s';

  @override
  String timelineGroupWorkedDuration(String duration) {
    return 'Worked for $duration';
  }

  @override
  String get timelineGroupExecutingUnderSecond => 'Running for less than 1s';

  @override
  String timelineGroupExecutingDuration(String duration) {
    return 'Running for $duration';
  }

  @override
  String get timelineGroupClosing => 'Finishing work';

  @override
  String get timelineReasoningSummary => 'Summary';

  @override
  String get timelineReasoningContent => 'Content';

  @override
  String get timelineReasoningBudgetLimited => 'Reasoning budget reached';

  @override
  String get timelineToolFallback => 'Tool';

  @override
  String get timelineToolGroupTitle => 'Tool activity';

  @override
  String timelineToolGroupSummary(int count) {
    return '$count tools';
  }

  @override
  String timelineToolGroupSummaryRunning(int count, int runningCount) {
    return '$count tools, $runningCount running';
  }

  @override
  String timelineToolGroupSummaryIssues(int count, int issueCount) {
    return '$count tools, $issueCount need attention';
  }

  @override
  String timelineToolGroupSummaryRunningWithIssues(
    int count,
    int runningCount,
    int issueCount,
  ) {
    return '$count tools, $runningCount running, $issueCount need attention';
  }

  @override
  String timelineSkillActivated(String name) {
    return 'Activated skill · $name';
  }

  @override
  String timelineSkillAgentActivated(String name) {
    return 'Agent activated skill · $name';
  }

  @override
  String get timelineParentAgent => 'Parent agent';

  @override
  String timelineSkillUserActivated(String name) {
    return 'User activated skill · $name';
  }

  @override
  String get timelineAgentFallback => 'Agent';

  @override
  String get timelineViewImageRead => 'Image read';

  @override
  String timelineImagesViewed(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Read $count images',
      one: 'Read 1 image',
    );
    return '$_temp0';
  }

  @override
  String timelineImagesProduced(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count images',
      one: '1 image',
    );
    return '$_temp0';
  }

  @override
  String get timelineViewImageReading => 'Reading image';

  @override
  String get timelineViewImageFailed => 'Failed to read image';

  @override
  String get timelineViewImageStopped => 'Stopped reading image';

  @override
  String get timelineToolReadCompleted => 'Read';

  @override
  String get timelineToolReadReading => 'Reading';

  @override
  String get timelineToolReadFailed => 'Unable to read';

  @override
  String get timelineToolEditSucceeded => 'Edited';

  @override
  String get timelineToolEditRunning => 'Editing';

  @override
  String get timelineToolEditFailed => 'Couldn\'t edit';

  @override
  String timelineToolPatchFilesMore(String first, int more) {
    return '$first, and $more more';
  }

  @override
  String get timelineSessionNoteName => 'session note';

  @override
  String get timelineToolCommandRunning => 'Running';

  @override
  String get timelineToolCommandFailed => 'Command failed';

  @override
  String get timelineToolStdinSucceeded => 'Wrote input';

  @override
  String get timelineToolStdinRunning => 'Writing input';

  @override
  String get timelineToolStdinFailed => 'Input not written';

  @override
  String get timelineToolElapsedUnderSecond => 'Took less than 1s';

  @override
  String timelineToolElapsedDuration(String duration) {
    return 'Took $duration';
  }

  @override
  String get timelineToolSearchSucceeded => 'Searched';

  @override
  String get timelineToolSearchRunning => 'Searching';

  @override
  String get timelineToolSearchFailed => 'Search failed';

  @override
  String get timelineToolAgentSucceeded => 'Spawned subagent';

  @override
  String get timelineToolAgentRunning => 'Subagent running';

  @override
  String get timelineToolAgentFailed => 'Subagent failed';

  @override
  String get timelineToolMessageSucceeded => 'Sent message';

  @override
  String get timelineToolMessageRunning => 'Sending message';

  @override
  String get timelineToolMessageFailed => 'Message not sent';

  @override
  String get timelineToolCreateSucceeded => 'Created directory';

  @override
  String get timelineToolCreateRunning => 'Creating directory';

  @override
  String get timelineToolCreateFailed => 'Directory not created';

  @override
  String get timelineToolDeleteSucceeded => 'Deleted';

  @override
  String get timelineToolDeleteRunning => 'Deleting';

  @override
  String get timelineToolDeleteFailed => 'Not deleted';

  @override
  String get timelineToolCopySucceeded => 'Copied';

  @override
  String get timelineToolCopyRunning => 'Copying';

  @override
  String get timelineToolCopyFailed => 'Not copied';

  @override
  String get timelineToolMoveSucceeded => 'Moved';

  @override
  String get timelineToolMoveRunning => 'Moving';

  @override
  String get timelineToolMoveFailed => 'Not moved';

  @override
  String get timelineToolFetchSucceeded => 'Fetched web page';

  @override
  String get timelineToolFetchRunning => 'Fetching web page';

  @override
  String get timelineToolFetchFailed => 'Web page not fetched';

  @override
  String get timelineToolPlanSucceeded => 'Updated plan';

  @override
  String get timelineToolPlanRunning => 'Updating plan';

  @override
  String get timelineToolPlanFailed => 'Plan update failed';

  @override
  String get timelineToolWorkflowSucceeded => 'Updated workflow';

  @override
  String get timelineToolWorkflowRunning => 'Updating workflow';

  @override
  String get timelineToolWorkflowFailed => 'Workflow update failed';

  @override
  String get timelineToolLspSucceeded => 'Queried code';

  @override
  String get timelineToolLspRunning => 'Querying code';

  @override
  String get timelineToolLspFailed => 'Code query failed';

  @override
  String get timelineToolWaitSucceeded => 'Waited';

  @override
  String get timelineToolWaitRunning => 'Waiting';

  @override
  String get timelineToolWaitFailed => 'Wait failed';

  @override
  String get timelineTurnStopped => 'Turn stopped';

  @override
  String get timelineTurnCancelled => 'Turn cancelled';

  @override
  String get timelineTurnRuntimeShutdown => 'Runtime shut down; turn stopped';

  @override
  String get timelineTurnAgentClosed => 'Agent closed; turn stopped';

  @override
  String get timelineTurnRecoveryStopped => 'Turn stopped during recovery';

  @override
  String get timelineTurnCoalesced => 'Turn merged into a later turn';

  @override
  String timelineToolFailed(String name) {
    return '$name failed';
  }

  @override
  String timelineToolDenied(String name) {
    return '$name denied';
  }

  @override
  String timelineToolCancelled(String name) {
    return '$name cancelled';
  }

  @override
  String timelineToolAwaitingApproval(String name) {
    return '$name awaiting approval';
  }

  @override
  String timelineToolRunning(String name) {
    return '$name running';
  }

  @override
  String timelineToolExitCode(int code) {
    return 'exit code $code';
  }

  @override
  String get timelineToolTimedOut => 'timed out';

  @override
  String get agentDetailStatusClosing => 'Closing';

  @override
  String timelineToolQueued(String name) {
    return '$name queued';
  }

  @override
  String timelineToolCancelling(String name) {
    return '$name cancelling';
  }

  @override
  String timelineToolInterrupted(String name) {
    return '$name stopped';
  }

  @override
  String get timelineAgentSubagent => 'Subagent';

  @override
  String get timelineAgentSubagentMessage => 'Subagent message';

  @override
  String get timelineAgentWaiting => 'Waiting for subagents';

  @override
  String get timelineAgentClose => 'Close subagent';

  @override
  String get timelineTodoListFallback => 'Todo list';

  @override
  String get timelineTodoPending => 'Pending';

  @override
  String get timelineTodoInProgress => 'In progress';

  @override
  String get timelineTodoCompleted => 'Completed';

  @override
  String get interactionQuestionsTitle => 'A few questions';

  @override
  String get interactionLastQuestion => 'Last question';

  @override
  String get interactionContinueAfterAnswer => 'Continue after answering';

  @override
  String get timelineRolledBack => 'Rolled back from active context';

  @override
  String get interactionSubmitEmptyAnswersHint =>
      'Unanswered questions are submitted as empty arrays.';

  @override
  String interactionAnsweredPendingHint(int answeredCount, int pendingCount) {
    return '$answeredCount answered · $pendingCount pending';
  }

  @override
  String get interactionPreviousQuestion => 'Previous';

  @override
  String get interactionNextQuestion => 'Next';

  @override
  String get interactionSubmitAnswers => 'Submit answers';

  @override
  String get interactionNeedInputTitle => 'Input needed';

  @override
  String get interactionAnswerHint =>
      'anywork will use this answer to continue the current question.';

  @override
  String get interactionAnswerButton => 'Answer';

  @override
  String get interactionAnswerLabel => 'Answer';

  @override
  String interactionQuestionProgress(int current, int total) {
    return 'Question $current / $total';
  }

  @override
  String interactionAnsweredCount(int count) {
    return '$count answered';
  }

  @override
  String interactionQuestionTooltip(int index) {
    return 'Question $index';
  }

  @override
  String get interactionCopyQuestion => 'Copy question';

  @override
  String get timelineUserInputCopyReceipt => 'Copy Q&A';

  @override
  String get interactionQuestionFallback => 'Question';

  @override
  String get interactionCustomAnswerLabel => 'Custom answer';

  @override
  String get interactionTextHint => 'Enter your answer...';

  @override
  String get interactionPermissionTitle => 'Permission needed';

  @override
  String get interactionPermissionSubtitle =>
      'anywork wants to run a tool call';

  @override
  String get interactionPermissionFooterHint =>
      'The tool runs in the current working directory.';

  @override
  String get interactionReject => 'Reject';

  @override
  String get interactionApprove => 'Approve';

  @override
  String get interactionReasonLabel => 'Reason';

  @override
  String get interactionPlanAwaitingConfirmation => 'Awaiting confirmation';

  @override
  String get interactionPlanApproved => 'Approved';

  @override
  String get planDetailDrafting => 'Drafting';

  @override
  String get planDetailRevisionRequested => 'Changes requested';

  @override
  String get planDecisionSubmitting => 'Submitting your decision…';

  @override
  String get statusPlanEntry => 'Plan';

  @override
  String get interactionPlanViewDetails => 'View full plan';

  @override
  String get interactionPlanCollapseDetails => 'Collapse plan';

  @override
  String get interactionPlanDetailsTitle => 'Implementation plan';

  @override
  String interactionPlanConfirmFooterHint(String mode) {
    return 'Confirming starts the document-editing checkpoint in $mode mode.';
  }

  @override
  String get interactionPlanAdjust => 'Requested changes';

  @override
  String get interactionPlanConfirmAction => 'Approve plan';

  @override
  String get interactionPlanAdjustHint =>
      'Write what you would like to change…';

  @override
  String get interactionPlanAdjustSubmit => 'Submit changes';

  @override
  String get planExpandReading => 'Read full width';

  @override
  String get planRestoreSplit => 'Restore side-by-side';

  @override
  String get planReceiptApproved => 'Plan approved';

  @override
  String get planReceiptRevisionRequested => 'Plan changes requested';

  @override
  String get planReceiptCancelled => 'Plan confirmation cancelled';

  @override
  String get planReceiptAnswered => 'Plan confirmation answered';

  @override
  String get planReceiptStatusCancelled => 'Cancelled';

  @override
  String get planReceiptStatusAnswered => 'Answered';

  @override
  String get planReceiptYourReply => 'Your reply';

  @override
  String get planReceiptYourFeedback => 'Requested changes';

  @override
  String get planReceiptApproveReply => 'Approved this plan for execution';

  @override
  String get settingsAccountsTitle => 'Accounts';

  @override
  String get settingsAccountsSubtitle =>
      'Accounts, credentials, models, and usage';

  @override
  String get settingsRefreshUsage => 'Refresh usage';

  @override
  String get settingsAddAccount => 'Add account';

  @override
  String get settingsSearchAccounts => 'Search accounts';

  @override
  String get settingsNoAccountsMatchTitle => 'No accounts match this filter';

  @override
  String get settingsNoAccountsMatchMessage =>
      'Clear the search to see all configured accounts.';

  @override
  String get settingsNoAccountsTitle => 'No accounts found';

  @override
  String get settingsNoAccountsMessage =>
      'Add an account to configure credentials and models.';

  @override
  String get settingsDefaultAccount => 'Default account';

  @override
  String get settingsSetAsDefaultAccount => 'Set as default';

  @override
  String get settingsOpenDetails => 'Open details';

  @override
  String get settingsAccountActions => 'Account actions';

  @override
  String get settingsEditAccount => 'Edit account';

  @override
  String get settingsDeleteAccount => 'Delete account';

  @override
  String get settingsNoAccountSelected => 'No account selected';

  @override
  String get settingsAccountTitle => 'Account';

  @override
  String get settingsAccountModelsTitle => 'Models';

  @override
  String get settingsAccountConnectionTitle => 'Connection';

  @override
  String get settingsAccountDefaultModelsTitle =>
      'Default catalog (not yet synced)';

  @override
  String get settingsAccountCustomModelsTitle => 'Manual models';

  @override
  String get settingsAccountOnlineModelsTitle => 'Online models';

  @override
  String get settingsNewAccount => 'New account';

  @override
  String get settingsAccountId => 'Account ID';

  @override
  String get settingsAccountTemplate => 'Account template';

  @override
  String get settingsCustomAccount => 'Custom account';

  @override
  String get settingsDefaultModel => 'Default model';

  @override
  String get settingsApiKey => 'API key';

  @override
  String get settingsApiKeyKeepCurrent =>
      'API key (leave blank to keep current)';

  @override
  String get settingsConfigured => 'configured';

  @override
  String get settingsMissing => 'missing';

  @override
  String get settingsDisplayName => 'Display name';

  @override
  String get settingsProtocolType => 'Protocol type';

  @override
  String get settingsBaseUrl => 'Base URL';

  @override
  String get settingsModelId => 'Model model_id';

  @override
  String get settingsReasoningEfforts => 'Reasoning efforts';

  @override
  String get settingsEdit => 'Edit';

  @override
  String get settingsCancel => 'Cancel';

  @override
  String get settingsSave => 'Save';

  @override
  String get settingsAddModel => 'Add model';

  @override
  String get settingsRemoveModel => 'Remove model';

  @override
  String get settingsNoCustomModels => 'No manual models';

  @override
  String get settingsNoOnlineModels => 'No online models';

  @override
  String get settingsNoBundledModels => 'No bundled models';

  @override
  String get settingsModelOriginOnline => 'Online';

  @override
  String get settingsModelOriginBundled => 'Bundled';

  @override
  String get settingsModelOriginManual => 'Manual';

  @override
  String get settingsRemoveManualModelConfirmTitle =>
      'Delete this manual model?';

  @override
  String get settingsRemoveManualModelConfirmBody =>
      'This cannot be undone. The model leaves the catalog, and its connection and compact overrides are cleared. History, bills, and session costs stay unchanged.';

  @override
  String get settingsRemoveManualModelConfirmAction => 'Delete';

  @override
  String get settingsRemoveManualModelFailed =>
      'Could not delete this manual model.';

  @override
  String get settingsManualModelIdConflict =>
      'A model with this model_id already exists in the online or bundled catalog.';

  @override
  String settingsBundledModels(int count) {
    return '$count bundled';
  }

  @override
  String get settingsDefaultBadge => 'default';

  @override
  String get settingsReadyBadge => 'ready';

  @override
  String get settingsSetupBadge => 'setup';

  @override
  String get settingsUsageTitle => 'Usage';

  @override
  String settingsUsageUpdated(String updatedAt) {
    return 'Updated $updatedAt';
  }

  @override
  String get settingsUsageAvailableBalance => 'Available balance';

  @override
  String get settingsUsageBalanceUnavailable => 'Balance unavailable';

  @override
  String get settingsUsageBalanceSufficient => 'Balance sufficient';

  @override
  String get settingsUsageBalanceInsufficient => 'Insufficient balance';

  @override
  String get settingsUsageTotalBalance => 'Total available';

  @override
  String get settingsUsageGrantedBalance => 'Granted balance';

  @override
  String get settingsUsageToppedUpBalance => 'Topped-up balance';

  @override
  String settingsUsageGranted(String amount) {
    return 'Granted $amount';
  }

  @override
  String settingsUsageToppedUp(String amount) {
    return 'Topped up $amount';
  }

  @override
  String get settingsUsageRefreshing => 'Refreshing usage...';

  @override
  String get settingsUsageChecking => 'Checking usage...';

  @override
  String get settingsUsageCheckingShort => 'Checking usage';

  @override
  String get settingsUsageNotLoaded => 'Usage not loaded';

  @override
  String get settingsUsageUnsupported => 'Unsupported';

  @override
  String get settingsUsageNotSupported => 'Usage not supported';

  @override
  String get settingsUsageMissingKey => 'Missing key';

  @override
  String get settingsUsageFailed => 'Usage failed';

  @override
  String get settingsUsageQueryFailed => 'Usage query failed';

  @override
  String get settingsUsageApiKeyMissing => 'Account API key is not configured';

  @override
  String settingsUsageUnsupportedForAccount(String accountName) {
    return 'Usage is not supported for $accountName';
  }

  @override
  String get settingsUsageNotChecked => 'Not checked';

  @override
  String get settingsUsageUnavailable => 'Usage is unavailable';

  @override
  String get settingsUsageError => 'Could not load usage';

  @override
  String get settingsUsageNoQuota => 'No quota details returned.';

  @override
  String get settingsUsageTools => 'Tools';

  @override
  String get settingsUsageToken => 'Token usage';

  @override
  String get settingsUsageSpend => 'Spend';

  @override
  String get settingsUsageRemaining => 'Remaining';

  @override
  String get settingsUsageUsed => 'Used';

  @override
  String get settingsUsageFiveHourQuota => '5 hour quota';

  @override
  String get settingsUsageWeeklyQuota => 'Weekly quota';

  @override
  String get settingsUsageMcpQuota => 'MCP quota';

  @override
  String get settingsUsageQuota => 'Quota';

  @override
  String settingsUsageQuotaRemaining(String remaining, String total) {
    return '$remaining of $total remaining';
  }

  @override
  String settingsUsageQuotaUsed(String current, String total) {
    return '$current of $total used';
  }

  @override
  String settingsUsagePercentRemaining(String percent) {
    return '$percent remaining';
  }

  @override
  String settingsUsageReset(String time) {
    return 'Reset $time';
  }

  @override
  String get settingsInstructionsTitle => 'Instructions';

  @override
  String get settingsInstructionsSubtitle =>
      'Applies to every turn. Changes save automatically when you stop typing.';

  @override
  String get settingsBaseInstructions => 'Base instructions';

  @override
  String get settingsDeveloperInstructions => 'Developer instructions';

  @override
  String get settingsUserContext => 'User context';

  @override
  String get settingsBaseInstructionsHint =>
      'General rules for the assistant to follow';

  @override
  String get settingsDeveloperInstructionsHint =>
      'Development conventions, tools and verification steps';

  @override
  String get settingsUserContextHint =>
      'Your preferences and background for the assistant';

  @override
  String get settingsSkillsTitle => 'Skills';

  @override
  String get settingsSkillsSubtitle => 'Project, user and system skills';

  @override
  String get settingsDiscover => 'Discover';

  @override
  String get settingsDiscovering => 'Discovering';

  @override
  String get settingsFilterSkills => 'Filter skills';

  @override
  String get settingsOpenProjectToDiscoverSkills =>
      'Open a project to discover skills';

  @override
  String get settingsNoSkillsMatchFilter => 'No skills match this filter';

  @override
  String get settingsSkillsDiscoverySources =>
      'Skills are discovered from the selected workspace and configured user/system sources.';

  @override
  String get settingsClearSearchOrDiscoverAgain =>
      'Clear the search or run discovery again.';

  @override
  String get settingsNoSkillsTitle => 'No skills found';

  @override
  String get settingsNoSkillsMessage =>
      'Try another filter or discover skills for this project.';

  @override
  String get settingsRoleExplorerDescription =>
      'Explore code and collect context.';

  @override
  String get settingsRolePlannerDescription =>
      'Understand requests, plan work, coordinate subagents, integrate and verify results.';

  @override
  String get settingsRoleExecutorDescription => 'Apply edits and run tools.';

  @override
  String get settingsRoleWorktreeExecutorDescription =>
      'Apply edits and run tools in an isolated Git worktree.';

  @override
  String get settingsRoleReviewerDescription =>
      'Review results and verify risk.';

  @override
  String get settingsRoleFallbackDescription => 'Studio role';

  @override
  String get settingsModelField => 'Model';

  @override
  String get settingsMcpTitle => 'MCP';

  @override
  String get settingsMcpSubtitle =>
      'Model Context Protocol servers and inline endpoints.';

  @override
  String get settingsMcpRefresh => 'Refresh';

  @override
  String get settingsMcpReconnect => 'Reconnect';

  @override
  String get settingsMcpResetAll => 'Reset all';

  @override
  String get settingsMcpResetConfirmTitle => 'Reset all MCP servers?';

  @override
  String get settingsMcpResetConfirmBody =>
      'Every configured MCP connection will be rebuilt. Active turns keep their current leased generation.';

  @override
  String get settingsMcpResetConfirmAction => 'Reset all';

  @override
  String get settingsEndpoint => 'Endpoint';

  @override
  String get settingsMcpEmptyTitle => 'No MCP servers';

  @override
  String get settingsMcpEmptyMessage =>
      'Configured MCP servers will appear here.';

  @override
  String get settingsLspTitle => 'Language servers';

  @override
  String get settingsLspSubtitle => 'Configuration sources and server status';

  @override
  String get settingsLspRefresh => 'Refresh';

  @override
  String get settingsLspReload => 'Probe project';

  @override
  String get settingsLspReset => 'Reset';

  @override
  String get settingsLspResetWorkspace => 'Reset project root';

  @override
  String get settingsLspConfigurationMissing => 'Configuration file not found';

  @override
  String settingsLspConfigurationHint(Object id) {
    return 'Configure this server in .anywork/lsp/$id.toml.';
  }

  @override
  String settingsLspPhase(Object phase) {
    return 'Phase: $phase';
  }

  @override
  String get settingsLspPhaseLoading => 'Loading configuration';

  @override
  String get settingsLspPhaseProbing => 'Probing';

  @override
  String get settingsLspPhaseStarting => 'Starting';

  @override
  String get settingsLspPhaseInitializing => 'Initializing';

  @override
  String get settingsLspPhaseReady => 'Ready';

  @override
  String get settingsLspPhaseFailed => 'Failed';

  @override
  String get settingsLspPhaseStopped => 'Stopped';

  @override
  String get settingsLspPhaseDisabled => 'Disabled';

  @override
  String get settingsLspActivityIndexing => 'Indexing';

  @override
  String get settingsLspActivityBusy => 'Busy';

  @override
  String get settingsLspEmptyTitle => 'No language servers';

  @override
  String get settingsLspEmptyMessage =>
      'Add an LSP configuration file to load and initialize a language server.';

  @override
  String get settingsSecurityTitle => 'Security';

  @override
  String get settingsSecurityModeSubtitle =>
      'Tools always run with full access.';

  @override
  String settingsCurrentMode(String mode) {
    return 'Current: $mode';
  }

  @override
  String get settingsWorkspaceBoundary =>
      'Workspace and worktree restrictions still apply.';

  @override
  String get settingsGeneralTitle => 'General';

  @override
  String get settingsGeneralSubtitle =>
      'Interface preferences saved into the Studio store.';

  @override
  String get settingsFollowActiveTurn => 'Follow active turn';

  @override
  String get settingsFollowActiveTurnSubtitle =>
      'Keep new timeline output pinned to the latest turn.';

  @override
  String get settingsInterfaceLanguage => 'Interface language';

  @override
  String get settingsInterfaceLanguageSubtitle =>
      'Change the interface language without changing conversation content.';

  @override
  String get settingsLanguageSystem => 'Follow system';

  @override
  String get settingsCompactTimeline => 'Compact timeline';

  @override
  String get settingsCompactTimelineSubtitle =>
      'Reduce message spacing for denser reading.';

  @override
  String get settingsWebSearchTitle => 'Web search';

  @override
  String get settingsWebSearchSubtitle =>
      'Search through an eligible OpenAI account. Changes apply from the next turn.';

  @override
  String get settingsWebSearchConfiguredMode => 'Configured mode';

  @override
  String get settingsWebSearchEffectiveMode => 'Effective mode';

  @override
  String get settingsWebSearchAccount => 'OpenAI account';

  @override
  String get settingsWebSearchModel => 'Search model';

  @override
  String get settingsWebSearchMode => 'Mode';

  @override
  String get settingsWebSearchModeDisabled => 'Disabled';

  @override
  String get settingsWebSearchModeCached => 'Cached';

  @override
  String get settingsWebSearchModeIndexed => 'Indexed';

  @override
  String get settingsWebSearchModeLive => 'Live';

  @override
  String get settingsWebSearchContextSize => 'Context size';

  @override
  String get settingsWebSearchContextLow => 'Low';

  @override
  String get settingsWebSearchContextMedium => 'Medium';

  @override
  String get settingsWebSearchContextHigh => 'High';

  @override
  String get settingsServiceDefault => 'Service default';

  @override
  String get settingsWebSearchAllowedDomains => 'Allowed domains';

  @override
  String get settingsWebSearchDomainsHint => 'example.com, docs.example.com';

  @override
  String get settingsWebSearchCountry => 'Country';

  @override
  String get settingsWebSearchRegion => 'Region';

  @override
  String get settingsWebSearchCity => 'City';

  @override
  String get settingsWebSearchTimezone => 'Timezone';

  @override
  String get settingsWebSearchAvailable => 'Available';

  @override
  String get settingsWebSearchDisabled => 'Disabled';

  @override
  String get settingsWebSearchMissingCredential => 'Missing credential';

  @override
  String get settingsWebSearchUnsupportedAccount => 'Unsupported account';

  @override
  String get settingsWebSearchUnsupportedModel => 'Unsupported model';

  @override
  String get settingsWebSearchMissingCredentialReason =>
      'No credentialed account originating from the OpenAI template is available. Remote web search is fully disabled.';

  @override
  String get settingsWebSearchUnsupportedAccountReason =>
      'The current account does not expose this web search backend.';

  @override
  String get settingsWebSearchUnsupportedModelReason =>
      'The current route cannot expose either the function tool or hosted web search.';

  @override
  String get settingsNotAvailable => 'Not available';

  @override
  String get settingsSaveWebSearch => 'Save web search';

  @override
  String get settingsWebSearchUnsaved => 'Unsaved search settings';

  @override
  String get settingsDeepSeekWebSearchTitle => 'DeepSeek native web search';

  @override
  String get settingsDeepSeekWebSearchSubtitle =>
      'Other available web search is tried first; DeepSeek web search is used only as a billed fallback when other search is unconfigured, unavailable, or fails. Search and fetch are billed per request.';

  @override
  String get settingsDeepSeekWebSearchAccount => 'DeepSeek account';

  @override
  String get settingsDeepSeekWebSearchConfigured => 'Search configured';

  @override
  String get settingsDeepSeekWebSearchEffective => 'Search effective';

  @override
  String get settingsDeepSeekWebSearchEnabled => 'Enabled';

  @override
  String get settingsDeepSeekWebSearchEnableLabel => 'Web search';

  @override
  String get settingsDeepSeekWebFetchEnableLabel => 'Page fetch';

  @override
  String get settingsDeepSeekWebFetchConfigured => 'Fetch configured';

  @override
  String get settingsDeepSeekWebFetchEffective => 'Fetch effective';

  @override
  String get settingsStudioUpdateTitle => 'anywork update';

  @override
  String settingsStudioUpdateDisabled(String version) {
    return 'Version $version. Automatic updates are unavailable for this platform or build.';
  }

  @override
  String settingsStudioUpdateCurrent(String version) {
    return 'Current version: $version';
  }

  @override
  String settingsStudioUpdateChecking(String version) {
    return 'Version $version. Checking for updates...';
  }

  @override
  String settingsStudioUpdateLatest(String version) {
    return 'Version $version is up to date.';
  }

  @override
  String settingsStudioUpdateAvailable(String current, String latest) {
    return 'Version $current is installed. Version $latest is available.';
  }

  @override
  String settingsStudioUpdateDownloading(String version, int progress) {
    return 'Downloading version $version: $progress%';
  }

  @override
  String settingsStudioUpdateVerifying(String version) {
    return 'Verifying version $version...';
  }

  @override
  String settingsStudioUpdateInstallerLaunched(String version) {
    return 'Installer for version $version started.';
  }

  @override
  String settingsStudioUpdateFailed(String error) {
    return 'Update failed: $error';
  }

  @override
  String get settingsStudioUpdatePreparing => 'Preparing update…';

  @override
  String get settingsStudioUpdateWhenReady => 'Install and restart when ready';

  @override
  String get settingsStudioUpdateCancelling => 'Cancelling update…';

  @override
  String get settingsStudioUpdateCancelled =>
      'Update cancelled. You can retry anytime.';

  @override
  String get settingsStudioUpdateCheck => 'Check for updates';

  @override
  String get settingsStudioUpdateInstall => 'Download, install and restart';

  @override
  String get settingsStudioUpdateRestart => 'Install and restart';

  @override
  String settingsStudioUpdateReady(String version) {
    return 'Version $version is downloaded and will install when you close anywork.';
  }

  @override
  String get settingsStudioUpdateReleaseNotes => 'Release notes';

  @override
  String get timelineWebSearchTitle => 'Web search';

  @override
  String get timelineWebSearchSearching => 'Searching the web';

  @override
  String get timelineWebSearchOpening => 'Opening a web page';

  @override
  String get timelineWebSearchFinding => 'Finding text on a page';

  @override
  String get timelineWebSearchSearched => 'Searched the web';

  @override
  String get timelineWebSearchOpened => 'Opened a web page';

  @override
  String get timelineWebSearchFound => 'Searched page text';

  @override
  String get timelineWebSearchFailed => 'Web search failed';

  @override
  String get timelineWebSearchOpenFailed => 'Couldn\'t open a web page';

  @override
  String get timelineWebSearchFindFailed => 'Page search failed';

  @override
  String get timelineWebSearchResults => 'Result links';

  @override
  String get timelineLspQueryTitle => 'LSP query';

  @override
  String timelineLspQueryTitleWithDetail(String detail) {
    return 'LSP query · $detail';
  }

  @override
  String get timelineLspCapabilitiesTitle => 'LSP capabilities';

  @override
  String get modalityText => 'Text';

  @override
  String get modalityImage => 'Vision';

  @override
  String get modalityAudio => 'Audio';

  @override
  String get modalityVideo => 'Video';

  @override
  String get modalityFile => 'File';

  @override
  String get composerAddUrlTitle => 'Add URL';

  @override
  String get composerAddUrlConfirm => 'Add';

  @override
  String get composerAttachmentAddTooltip => 'Add attachment';

  @override
  String get composerAttachmentUnsupportedTooltip =>
      'The current model does not support attachments';

  @override
  String get composerAttachmentPickLocal => 'Choose local files';

  @override
  String get composerAttachmentRemoveTooltip => 'Remove';

  @override
  String get composerClipboardImageUnsupported =>
      'The current model does not support pasted images.';

  @override
  String get composerClipboardReadFailed => 'Unable to read the clipboard.';

  @override
  String get composerClipboardImageProcessingFailed =>
      'Unable to process the clipboard image. Check that it is valid and within the safety limits.';

  @override
  String settingsModelOutputCapabilities(String capabilities) {
    return 'Outputs: $capabilities';
  }

  @override
  String get settingsAgentsTitle => 'Agent Profiles';

  @override
  String get settingsAgentsSubtitle =>
      'Enable and configure subagents by purpose; directory mode restricts built-in file writes, not OS access.';

  @override
  String get settingsAgentsAddUserProfile => 'Add user profile';

  @override
  String get settingsAgentsEditTooltip => 'Edit';

  @override
  String settingsWorktreeRecoveryTitle(int count) {
    return 'Workspace checks ($count)';
  }

  @override
  String get sidebarOriginalWorkspace => 'View original workspace';

  @override
  String get sidebarOriginalWorkspaceUnknown =>
      'No original workspace was recorded for this session.';

  @override
  String settingsWorktreeBase(String commit) {
    return 'base $commit';
  }

  @override
  String settingsWorktreeHead(String commit) {
    return 'head $commit';
  }

  @override
  String get settingsWorktreeHeadUnavailable => 'head unavailable';

  @override
  String settingsWorktreeChangedFiles(String files) {
    return 'Pending Git changes: $files';
  }

  @override
  String settingsWorktreeIgnoredFiles(String files) {
    return 'Ignored local files: $files';
  }

  @override
  String get settingsWorktreeCleanup => 'Remove worktree (keep branch)';

  @override
  String get settingsWorktreeOwnerSession => 'Session worktree';

  @override
  String get settingsWorktreeOwnerChild => 'Child agent worktree';

  @override
  String get settingsAgentProfileAddTitle => 'Add user agent profile';

  @override
  String get settingsAgentProfileEditTitle => 'Edit user agent profile';

  @override
  String get settingsAgentProfileIdField => 'Agent ID';

  @override
  String get settingsAgentProfileDisplayNameField => 'Display name';

  @override
  String get settingsAgentProfileDescriptionField => 'Description';

  @override
  String get settingsAgentProfileWhenToUseField => 'Best for';

  @override
  String get settingsAgentProfileInstructionsField => 'System instructions';

  @override
  String get settingsAgentProfileAccountField => 'Account';

  @override
  String get agentBackendLabel => 'Backend';

  @override
  String get settingsAgentProfileAcpAccountField => 'ACP connection';

  @override
  String get settingsAgentProfileOpenAcpAccounts => 'Open ACP account settings';

  @override
  String settingsAgentProfileAcpAccountDisabled(String name, String id) {
    return '$name ($id, disabled)';
  }

  @override
  String settingsAgentProfileAcpAccountUnverified(String id) {
    return '$id (not verified against account settings)';
  }

  @override
  String get settingsAgentProfileEffortDefault => 'Use model default';

  @override
  String get settingsAgentProfileWorkspaceModeField => 'Workspace mode';

  @override
  String get settingsAgentWorkspaceModeUnrestricted => 'Unrestricted';

  @override
  String get settingsAgentWorkspaceModeDirectory => 'Directory';

  @override
  String get settingsAgentWorkspaceModeWorktree => 'Worktree';

  @override
  String get settingsAgentWorkspaceModeReview => 'Review';

  @override
  String get settingsAgentProfileWorkspaceDirectoryHint =>
      'Directory mode limits built-in file writes to the project only; it is not an OS sandbox, and shell, Git, and MCP can still bypass it.';

  @override
  String get settingsAgentProfileWorkspaceReviewHint =>
      'Review mode requires the reviewed agent ID at dispatch time and adopts that agent\'s workspace and boundary; system instructions keep it review-only.';

  @override
  String get settingsAgentProfileEnabledTitle => 'Enabled';

  @override
  String get settingsAgentProfileEnabledSubtitle =>
      'Disabled profiles keep their TOML file but no longer appear in the agent tool catalog.';

  @override
  String get settingsAgentProfileRequired => 'Required';

  @override
  String get settingsServiceCapabilitiesTitle => 'Service capabilities';

  @override
  String get settingsCapabilitySourceField => 'Capability source';

  @override
  String get settingsCapabilitySourceTemplate => 'Follow template defaults';

  @override
  String get settingsCapabilitySourceExplicit => 'Explicit override';

  @override
  String get settingsHostedWebSearchField => 'Hosted Web Search';

  @override
  String get settingsHostedWebSearchDialectField => 'Hosted Web Search dialect';

  @override
  String get settingsStandaloneWebSearchField => 'Standalone Web Search';

  @override
  String get settingsProgrammaticToolCallingField =>
      'Programmatic Tool Calling';

  @override
  String get settingsCapabilityEnabled => 'Enabled';

  @override
  String get settingsCapabilityDisabled => 'Disabled';

  @override
  String get settingsDefaultConnectionField => 'Default connection';

  @override
  String get settingsCurrentConnectionField => 'Current connection';

  @override
  String get settingsSupportedConnectionsLabel => 'Supported connections';

  @override
  String get settingsAgentRoutesTitle => 'System agent model routing';

  @override
  String get settingsStateChecking => 'Checking';

  @override
  String get settingsStateAvailable => 'Available';

  @override
  String get settingsStateUnavailable => 'Unavailable';

  @override
  String get settingsStateDisabled => 'Disabled';

  @override
  String get settingsMcpStateMissingCredential => 'Missing credential';

  @override
  String get settingsLspActivityIdle => 'Idle';

  @override
  String get roleExplorer => 'Explorer';

  @override
  String get rolePlanner => 'Main agent';

  @override
  String get roleExecutor => 'Executor';

  @override
  String get roleWorktreeExecutor => 'Worktree executor';

  @override
  String get roleReviewer => 'Reviewer';

  @override
  String get roleEmpty => 'Agent';

  @override
  String get settingsNoCharge => 'No charge';

  @override
  String get settingsNoChargeHelp =>
      'On: declare future model calls on this account as not charged. Off: clear the billing override and restore automatic classification. Token, cache and performance statistics and model reference prices are preserved. Other categories estimate costs when prices and usage are available.';

  @override
  String get settingsModelAdvanced => 'Optional model settings';

  @override
  String get settingsContextBudget => 'Context budget (tokens)';

  @override
  String get settingsOutputBudget => 'Maximum output (tokens)';

  @override
  String get settingsModelAutoCompactTitle => 'Context compaction threshold';

  @override
  String get settingsModelAutoCompactRestore => 'Reset to automatic';

  @override
  String get settingsModelAutoCompactSaving => 'Applying automatically…';

  @override
  String get settingsModelAutoCompactSaveFailed =>
      'Could not apply. Your input is kept.';

  @override
  String get settingsModelAutoCompactRetry => 'Retry';

  @override
  String get settingsModelAutoCompactOverrideLabel => 'Mode';

  @override
  String get settingsModelAutoCompactEffectiveLabel => 'Effective';

  @override
  String get settingsModelAutoCompactUsingDefault => 'Automatic';

  @override
  String get settingsModelAutoCompactInputLabel => 'Threshold (tokens)';

  @override
  String get settingsModelAutoCompactInvalid =>
      'Enter a positive integer token count.';

  @override
  String get settingsModelAutoCompactHelp =>
      'Leave empty to use the model default. Custom thresholds can use up to 90% of the maximum context window.';

  @override
  String get settingsModelAutoCompactUnknownCapacity =>
      'Context capacity is unknown, so an automatic compaction threshold cannot be calculated.';

  @override
  String get settingsPriceInput => 'Input';

  @override
  String get settingsPriceOutput => 'Output';

  @override
  String get settingsPriceCacheRead => 'Cache read';

  @override
  String get settingsPriceCacheWrite => 'Cache write';

  @override
  String get settingsSystemAgentsGroup => 'System subagents';

  @override
  String get settingsUserAgentsGroup => 'User subagents';

  @override
  String get settingsAppearanceGroup => 'Appearance & conversation';

  @override
  String get settingsNetworkGroup => 'Search & network';

  @override
  String get settingsUpdatesGroup => 'Application updates';

  @override
  String get settingsModelsGroup => 'Models & agents';

  @override
  String get settingsExtensionsGroup => 'Tools & services';

  @override
  String get settingsPreferencesGroup => 'Preferences';

  @override
  String get settingsFilterAgents => 'Filter agents';

  @override
  String get timelineToolArguments => 'Arguments';

  @override
  String get timelineToolOutput => 'Output';

  @override
  String get costPurposeMain => 'Main conversation';

  @override
  String get costPurposeSummary => 'Summarization';

  @override
  String get costPurposeReview => 'Review';

  @override
  String get costPurposeTitle => 'Title';

  @override
  String get costPurposeUnknown => 'Unknown purpose';

  @override
  String get timelineRawRecord => 'Original history record';

  @override
  String get timelineRuntimeNotice => 'Runtime notice';

  @override
  String get timelineRuntimeNoticeDetail =>
      'This session continued after it was stopped. This entry is a runtime notice and carries no user input.';

  @override
  String get sidebarSearch => 'Search projects and sessions';

  @override
  String get sidebarAll => 'All';

  @override
  String get sidebarRunning => 'Running';

  @override
  String get sidebarAttention => 'Needs attention';

  @override
  String get sidebarAddProject => 'Add project';

  @override
  String get sidebarLocalProject => 'Local project';

  @override
  String get sidebarLocalHint => 'Choose a folder on this computer';

  @override
  String get sidebarRemoteProject => 'Remote project';

  @override
  String get sidebarRemoteHint => 'Connect to a remote folder over SSH';

  @override
  String get sidebarContinue => 'Continue';

  @override
  String get sidebarBack => 'Back';

  @override
  String get sidebarConnect => 'Connect and choose folder';

  @override
  String get sidebarSaveConnect => 'Save and connect';

  @override
  String get sidebarSearchConnections => 'Search configured connections';

  @override
  String get sidebarNoConnections => 'No remote connections yet';

  @override
  String get sidebarNewConnection => 'New remote connection';

  @override
  String get sidebarNoResults => 'No matching projects or sessions';

  @override
  String get sidebarEmptyProject =>
      'No sessions yet. Use + on this project to start';

  @override
  String get sidebarStandaloneSessions => 'Non-project sessions';

  @override
  String get sidebarNewStandaloneSession => 'New non-project session';

  @override
  String get sidebarStandaloneEmpty => 'No non-project sessions yet.';

  @override
  String sidebarStandalonePrepareFailed(String error) {
    return 'Couldn\'t prepare a workspace: $error. Select New session to retry.';
  }

  @override
  String get sidebarEarlier => 'Show earlier sessions';

  @override
  String get sidebarArchived => 'Archived';

  @override
  String get sidebarRestore => 'Unarchive session';

  @override
  String get sidebarPin => 'Pin';

  @override
  String get sidebarUnpin => 'Unpin';

  @override
  String get sidebarNavigation => 'Project navigation';

  @override
  String get sidebarResize => 'Resize sidebar; use arrows, Home to reset';

  @override
  String get planResize => 'Resize plan details; use arrows, Home to reset';

  @override
  String get sidebarLocal => 'Local';

  @override
  String get sidebarDetailUpdatedNow => 'Updated just now';

  @override
  String sidebarDetailUpdatedMinutesAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Updated $count minutes ago',
      one: 'Updated 1 minute ago',
    );
    return '$_temp0';
  }

  @override
  String sidebarDetailUpdatedHoursAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Updated $count hours ago',
      one: 'Updated 1 hour ago',
    );
    return '$_temp0';
  }

  @override
  String sidebarDetailUpdatedDaysAgo(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Updated $count days ago',
      one: 'Updated 1 day ago',
    );
    return '$_temp0';
  }

  @override
  String get sidebarNotChecked => 'Not checked';

  @override
  String get sidebarConnectionSaved =>
      'Configuration saved; connection failed. Edit or retry';

  @override
  String get sidebarCopyPath => 'Copy path';

  @override
  String get sidebarRetry => 'Retry';

  @override
  String get settingsSshRemoteHelper => 'helper';

  @override
  String statusThroughputValue(String value) {
    return '$value t/s';
  }

  @override
  String get statusThroughputUnavailable => '- t/s';

  @override
  String get workflowStateTriage => 'Triage';

  @override
  String get workflowStateSimple => 'Direct';

  @override
  String get workflowStatePlanning => 'Planning';

  @override
  String get workflowStateEditingDocuments => 'Editing docs';

  @override
  String get workflowStateWorking => 'Working';

  @override
  String get workflowStateIntegrating => 'Integrating';

  @override
  String get workflowStateReviewing => 'Reviewing';

  @override
  String get workflowStateCompleted => 'Completed';

  @override
  String get workflowStateStopped => 'Stopped';

  @override
  String get workflowModeAuto => 'Auto';

  @override
  String get workflowModeSimple => 'Simple';

  @override
  String get workflowModeTask => 'Task';

  @override
  String get attachmentFallback => 'Attachment';

  @override
  String get timelineAgentTimedOut => 'timed out';

  @override
  String timelineToolUnknownStatus(String name, String status) {
    return '$name · $status';
  }

  @override
  String get timelineTodoStatusUnknown => 'Unknown';

  @override
  String get settingsApiKeyOptional => 'API key (optional)';

  @override
  String get modelProtocolResponses => 'Responses';

  @override
  String get modelProtocolChatCompletions => 'Chat Completions';

  @override
  String get modelProtocolGeminiGenerateContent =>
      'Gemini API (generateContent)';

  @override
  String get modelConnectionWebSocket => 'WS';

  @override
  String get modelConnectionHttp => 'HTTP';

  @override
  String get settingsProtocolChatCompletionsHttp => 'Chat Completions (HTTP)';

  @override
  String get settingsProtocolResponsesHttp => 'Responses (HTTP)';

  @override
  String get settingsProtocolGeminiGenerateContentHttp =>
      'Gemini API (generateContent, HTTP)';

  @override
  String settingsAgentRouteUnavailable(String route) {
    return '$route (unavailable)';
  }

  @override
  String settingsPriceTierUnit(String currency) {
    return '$currency per 1M tokens';
  }

  @override
  String get threadStatusIdle => 'Idle';

  @override
  String get threadStatusCancelling => 'Stopping current execution';

  @override
  String get threadStatusClosed => 'Closed';

  @override
  String get threadStatusCloseFailed => 'Close failed';

  @override
  String get toolStatusAwaitingApproval => 'Awaiting approval';

  @override
  String get toolStatusFailed => 'Failed';

  @override
  String get toolStatusDenied => 'Denied';

  @override
  String get toolStatusCancelled => 'Cancelled';

  @override
  String get toolStatusCancelling => 'Cancelling';

  @override
  String get settingsAccountCatalogUnavailable =>
      'Account catalog is unavailable.';

  @override
  String get settingsAccountTemplateUnavailable =>
      'Account template is unavailable.';

  @override
  String get settingsAccountMissingCredential => 'Missing credential';

  @override
  String get settingsSshStateDisconnected => 'Disconnected';

  @override
  String get settingsSshStateConnecting => 'Connecting';

  @override
  String get settingsSshStateWaitingForInput => 'Waiting for input';

  @override
  String get settingsSyncStateReconnecting => 'Reconnecting';

  @override
  String get settingsSshStateClosing => 'Disconnecting';

  @override
  String get settingsSshStateFailed => 'Failed';

  @override
  String get settingsWorktreeStatePrepared => 'Prepared';

  @override
  String get settingsWorktreeStateActive => 'Bound';

  @override
  String get settingsWorktreeStatePreserved => 'Preserved';

  @override
  String get settingsWorktreeStateCleanupRequested => 'Cleanup requested';

  @override
  String get settingsWorktreeStateCleaned => 'Cleaned';

  @override
  String get settingsWorktreeDirty => 'Local content present';

  @override
  String get settingsWorktreeClean => 'No pending changes or extra files';

  @override
  String get settingsWorktreeDirtyUnknown => 'Local content status unknown';

  @override
  String get settingsWorktreeChangedFilesUnknown =>
      'Local file status is not yet known. Retry the inspection.';

  @override
  String get settingsWorktreeInspectionAvailable => 'Worktree verified';

  @override
  String get settingsWorktreeInspectionMissing => 'Worktree missing';

  @override
  String get settingsWorktreeInspectionIdentityMismatch =>
      'Worktree identity mismatch';

  @override
  String get settingsWorktreeInspectionUnavailable => 'Inspection unavailable';

  @override
  String get settingsWorktreeDetached =>
      'Verified detached HEAD (no current branch)';

  @override
  String get settingsWorktreeBranchUnknown => 'Current branch unknown';

  @override
  String get settingsWorktreeRetry => 'Retry inspection';

  @override
  String get startupPreparing => 'Preparing application…';

  @override
  String get startupStorage => 'Opening local data…';

  @override
  String get startupConfiguration => 'Loading configuration…';

  @override
  String get startupProjects => 'Loading projects…';

  @override
  String get startupResources => 'Preparing skill resources…';

  @override
  String get startupState => 'Loading workspace…';

  @override
  String get workspaceLoading => 'Loading conversation history…';

  @override
  String get recoveryChecking =>
      'Checking conversation history and workspaces…';

  @override
  String get recoveryCheckFailed =>
      'Conversation and workspace check did not complete';

  @override
  String get agentRoleRetired =>
      'This subagent role has been retired. History is read-only.';

  @override
  String get conversationActivityPreparing => 'Preparing';

  @override
  String get conversationActivityCompacting => 'Compacting context';

  @override
  String get conversationActivityRunningTool => 'Running';

  @override
  String get conversationActivitySaveFailed => 'Save failed';

  @override
  String get conversationActivitySavePaused => 'Saving paused';

  @override
  String get conversationActivityResumeReady => 'Saved, waiting to resume';

  @override
  String get conversationActivityResumeRequired => 'Waiting for save recovery';

  @override
  String get conversationActivityStopping => 'Stopping';

  @override
  String get startupWaiting => 'Waiting for initialization steps…';

  @override
  String get startupClosing => 'Closing local data…';

  @override
  String get startupBackingUp => 'Backing up unrecoverable data…';

  @override
  String get startupResetting => 'Rebuilding initial settings…';

  @override
  String get startupServices => 'Starting services…';

  @override
  String get startupRecoveredNotice =>
      'Unrecoverable data was backed up and initial settings restored. Backup location:';

  @override
  String get settingsModelCatalogDefault => 'Bundled models';

  @override
  String get settingsModelCatalogCached => 'Last successful model list';

  @override
  String get settingsModelCatalogOnline => 'Models from this account';

  @override
  String get settingsModelCatalogChecked => 'Last checked';

  @override
  String get settingsModelCatalogFailed =>
      'Model sync failed. The current list is still available.';

  @override
  String get settingsModelCatalogCacheWarning =>
      'The saved model list could not be loaded. Showing bundled models.';

  @override
  String get settingsModelCatalogEmpty => 'This account has no models.';

  @override
  String get settingsModelCatalogRestartHint =>
      'Restart the app to sync again.';

  @override
  String get timelineActivityTitle => 'Thinking and tools';

  @override
  String get timelineContextCompacted => 'Compaction completed';

  @override
  String timelineCompactionDetail(int before, int after) {
    return 'Before: $before; after: $after tokens';
  }

  @override
  String get timelineUserInputAnswered => 'You answered';

  @override
  String get timelineUserInputAwaiting => 'Awaiting your answer';

  @override
  String get timelineUserInputCancelled => 'Questions cancelled';

  @override
  String get timelineUserInputTitle => 'Questions';

  @override
  String get timelineUserInputStatusAnswered => 'Answered';

  @override
  String get timelineUserInputStatusAwaiting => 'Awaiting answer';

  @override
  String get timelineUserInputStatusCancelled => 'Cancelled';

  @override
  String timelineUserInputQuestionCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count questions',
      one: '1 question',
    );
    return '$_temp0';
  }

  @override
  String get timelineUserInputYourAnswer => 'Your answer';

  @override
  String get timelineUserInputNoAnswer => 'No answer provided';

  @override
  String get timelineUserInputOptions => 'Options';

  @override
  String get settingsModelParametersUnknown => 'Model parameters unknown';

  @override
  String get settingsModelPriceUnknown => 'Price unknown';

  @override
  String modelTextFilterExcluded(String model, String reasons) {
    return '$model: excluded from text models ($reasons)';
  }

  @override
  String get modelTextInputUnsupported => 'Text input unsupported';

  @override
  String get modelTextOutputUnsupported => 'Text output unsupported';

  @override
  String get modelTextFilterEmpty =>
      'No matching text models. Check model parameters in account settings.';

  @override
  String get modeEditorTitle => 'Work modes';

  @override
  String get modeEditorNewMode => 'New mode';

  @override
  String get modeEditorImportJson => 'Import JSON';

  @override
  String get modeEditorSearchHint => 'Find name or id';

  @override
  String get modeEditorBuiltInGroup => 'Built-in';

  @override
  String get modeEditorMyModesGroup => 'My modes';

  @override
  String get modeEditorNoMatches => 'No matching work modes.';

  @override
  String get modeEditorCatalogReadOnlyHint =>
      'Built-in modes are read-only. Duplicate one to customize stages.';

  @override
  String get modeEditorReadOnly => 'Read-only';

  @override
  String get modeEditorUnsaved => 'Unsaved';

  @override
  String get modeEditorUndo => 'Undo';

  @override
  String get modeEditorRedo => 'Redo';

  @override
  String get modeEditorReload => 'Reload';

  @override
  String get modeEditorDuplicate => 'Duplicate';

  @override
  String get modeEditorDeleteMode => 'Delete mode';

  @override
  String get modeEditorSave => 'Save';

  @override
  String get modeEditorTabFlow => 'Flow';

  @override
  String get modeEditorTabJson => 'JSON';

  @override
  String get modeEditorTabSettings => 'Settings';

  @override
  String get modeEditorTabPreview => 'Preview';

  @override
  String get modeEditorDraftUnsaved => 'Draft unsaved';

  @override
  String get modeEditorSelectOrCreate => 'Select or create a work mode.';

  @override
  String modeEditorOpenNotice(String id) {
    return 'Opened $id';
  }

  @override
  String modeEditorSaveValidationIssues(int count) {
    return 'Validation found $count issues before save.';
  }

  @override
  String modeEditorPreSaveValidationFailed(String error) {
    return 'Pre-save validation failed: $error';
  }

  @override
  String get modeEditorSaved => 'Mode saved. Changes apply from the next turn.';

  @override
  String get modeEditorSaveFailed => 'Save failed.';

  @override
  String get modeEditorReloaded => 'Mode definition reloaded.';

  @override
  String get modeEditorReloadFailed => 'Reload failed.';

  @override
  String get modeEditorDeleteFailed => 'Delete failed.';

  @override
  String get modeEditorDeleted => 'Mode deleted; thread history is kept.';

  @override
  String get modeEditorCopySuffix => 'copy';

  @override
  String get modeEditorCopyCreated =>
      'Copy created as a draft; save to publish it.';

  @override
  String get modeEditorDraftCreated => 'Draft created. Save after validation.';

  @override
  String modeEditorImportReadFailed(String error) {
    return 'Could not read mode JSON: $error';
  }

  @override
  String get modeEditorImportObjectRequired => 'Mode JSON must be an object.';

  @override
  String get modeEditorInvalidModeId => 'Mode id must look like mode.example.';

  @override
  String get modeEditorBuiltInCannotOverwrite =>
      'Built-in modes cannot be overwritten.';

  @override
  String get modeEditorImportedDraft =>
      'Configuration loaded as a draft; save to publish it.';

  @override
  String get modeEditorJsonCopied => 'Mode JSON copied.';

  @override
  String modeEditorSchemaReadFailed(String error) {
    return 'Could not read schema: $error';
  }

  @override
  String get modeEditorValidationPassed => 'Validation passed.';

  @override
  String modeEditorIssuesFound(int count) {
    return '$count issues found.';
  }

  @override
  String modeEditorValidationFailed(String error) {
    return 'Validation failed: $error';
  }

  @override
  String get modeEditorJsonApplied => 'JSON applied to the draft.';

  @override
  String get modeEditorJsonApplyFailed => 'JSON could not be applied.';

  @override
  String get modeEditorJsonApplyFix =>
      'JSON could not be applied; fix the syntax or fields.';

  @override
  String get modeEditorPreviewReasonDefault =>
      'Manually confirm stage completion and guard';

  @override
  String modeEditorPreviewFailed(String error) {
    return 'Preview failed: $error';
  }

  @override
  String modeEditorMaxStates(int count) {
    return 'At most $count states are supported.';
  }

  @override
  String get modeEditorNewFinalState => 'New final state';

  @override
  String get modeEditorNewStage => 'New work stage';

  @override
  String get modeEditorFinalStateAdded =>
      'Final state added. Add an incoming path.';

  @override
  String get modeEditorStageAdded =>
      'Stage added. Add incoming and outgoing transitions.';

  @override
  String get modeEditorContinueGuardPlaceholder =>
      'Continue when the guard is satisfied.';

  @override
  String get modeEditorTransitionAdded =>
      'Transition added. Complete its guard.';

  @override
  String get modeEditorNeedTwoStates =>
      'Add at least two states before creating a transition.';

  @override
  String get modeEditorLayoutReset =>
      'Layout reset. The workflow definition is unchanged.';

  @override
  String get modeEditorWorkflowEnabled => 'Workflow enabled.';

  @override
  String get modeEditorWorkflow => 'Workflow';

  @override
  String get modeEditorWorkflowGoalText =>
      'Complete the task in stages with a reviewable path.';

  @override
  String get modeEditorStart => 'Start';

  @override
  String get modeEditorStageInstructionsPlaceholder =>
      'Describe the work for this stage.';

  @override
  String get modeEditorStageCriterionPlaceholder =>
      'This stage goal is satisfied.';

  @override
  String get modeEditorDone => 'Done';

  @override
  String get modeEditorTransitionGuardPlaceholder =>
      'The result satisfies the goal.';

  @override
  String get modeEditorPromptDescription =>
      'Describe this mode responsibilities, sequence, and boundaries.';

  @override
  String get modeEditorPortIn => 'In';

  @override
  String get modeEditorPortOut => 'Out';

  @override
  String get modeEditorGuardRequiredShort => 'Guard required';

  @override
  String get modeEditorDuplicateTransition =>
      'A transition between those states already exists.';

  @override
  String get modeEditorInitialBadge => 'Start';

  @override
  String get modeEditorStageAction => 'Stage';

  @override
  String get modeEditorFinalLabel => 'Final';

  @override
  String get modeEditorTransitionAction => 'Transition';

  @override
  String get modeEditorValidate => 'Validate';

  @override
  String get modeEditorAutoLayout => 'Auto layout';

  @override
  String get modeEditorZoomOut => 'Zoom out';

  @override
  String get modeEditorZoomIn => 'Zoom in';

  @override
  String get modeEditorFitView => 'Fit view';

  @override
  String get modeEditorFlowInspector => 'Flow inspector';

  @override
  String get modeEditorNoWorkflow => 'This mode has no workflow';

  @override
  String get modeEditorNoWorkflowReadOnlyHint =>
      'Duplicate this mode to add stages and transitions.';

  @override
  String get modeEditorNoWorkflowEnableHint =>
      'Enabling a workflow adds a starting stage and a final state.';

  @override
  String get modeEditorEnableWorkflow => 'Enable workflow';

  @override
  String get modeEditorUnsavedTitle => 'Unsaved draft';

  @override
  String get modeEditorUnsavedBody =>
      'Save the current changes before continuing, or discard this draft.';

  @override
  String get modeEditorCancel => 'Cancel';

  @override
  String get modeEditorDiscard => 'Discard';

  @override
  String get modeEditorSaveAndContinue => 'Save and continue';

  @override
  String get modeEditorNewWorkMode => 'New work mode';

  @override
  String get modeEditorModeName => 'Mode name';

  @override
  String get modeEditorModeNameHint => 'For example: Research';

  @override
  String get modeEditorModeNameRequired => 'Enter a mode name.';

  @override
  String get modeEditorModeId => 'Mode id';

  @override
  String get modeEditorModeIdFormat =>
      'Use the form mode.example with lowercase letters, digits, - and _.';

  @override
  String get modeEditorModeIdExists => 'That mode id already exists.';

  @override
  String get modeEditorStartingPoint => 'Starting point';

  @override
  String get modeEditorMinimalWorkflow => 'Minimal workflow';

  @override
  String get modeEditorNoWorkflowTemplate => 'No workflow';

  @override
  String get modeEditorCreateMode => 'Create mode';

  @override
  String get modeEditorImportDialogTitle => 'Import mode JSON';

  @override
  String get modeEditorImportDialogBody =>
      'Paste mode JSON. Built-in modes stay read-only; an existing custom id opens as an unsaved draft.';

  @override
  String get modeEditorLoadAsDraft => 'Load as draft';

  @override
  String get modeEditorSchemaDialogTitle => 'Mode JSON schema';

  @override
  String get modeEditorClose => 'Close';

  @override
  String get modeEditorDeleteDialogTitle => 'Delete this work mode?';

  @override
  String modeEditorDeleteDialogBody(String displayName) {
    return 'Remove the \"$displayName\" definition. Thread history is kept.';
  }

  @override
  String get modeEditorConfirmDelete => 'Delete';

  @override
  String get modeEditorRemoveStateTitle => 'Delete this state?';

  @override
  String modeEditorRemoveStateBody(String title, int transitionCount) {
    return 'Delete \"$title\" and its $transitionCount related transitions. Undo can restore it.';
  }

  @override
  String get modeEditorDeleteState => 'Delete state';

  @override
  String get modeEditorRemoveWorkflowTitle => 'Remove workflow?';

  @override
  String get modeEditorRemoveWorkflowBody =>
      'The mode can still chat, but stage graph and workflow tools are removed. Undo is available before saving.';

  @override
  String get modeEditorRemoveWorkflow => 'Remove workflow';

  @override
  String get modeEditorStateIdInvalid =>
      'Use lowercase letters, digits, - and _ only.';

  @override
  String get modeEditorStateIdExists => 'That state id exists.';

  @override
  String get modeEditorRenameStateTitle => 'Rename state id';

  @override
  String get modeEditorStateId => 'State id';

  @override
  String get modeEditorApply => 'Apply';

  @override
  String get modeEditorAddTransition => 'Add transition';

  @override
  String get modeEditorSourceState => 'Source state';

  @override
  String get modeEditorChooseSource => 'Choose a source.';

  @override
  String get modeEditorTargetState => 'Target state';

  @override
  String get modeEditorChooseTarget => 'Choose a target.';

  @override
  String get modeEditorTransitionGuard => 'Transition guard';

  @override
  String get modeEditorTransitionGuardHint =>
      'For example: after the user confirms scope';

  @override
  String get modeEditorGuardRequiredField => 'Enter a guard.';

  @override
  String get modeEditorCollapse => 'Collapse';

  @override
  String get modeEditorDetailStage => 'Stage details';

  @override
  String get modeEditorDetailTransition => 'Transition details';

  @override
  String get modeEditorFocusAll => 'All';

  @override
  String get modeEditorFocusSelected => 'Focused';

  @override
  String modeEditorDimmedEdges(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Dimmed $count unrelated transitions',
    );
    return '$_temp0';
  }

  @override
  String get modeEditorViewStage => 'View stage';

  @override
  String get modeEditorNoWorkflowPeriod => 'This mode has no workflow.';

  @override
  String get modeEditorInspectorSelectHint =>
      'Select a stage or transition on the canvas to edit its fields.';

  @override
  String get modeEditorRenameId => 'Rename id';

  @override
  String get modeEditorStageTitle => 'Stage title';

  @override
  String get modeEditorStageKind => 'Stage kind';

  @override
  String get modeEditorAtomicStage => 'Atomic stage';

  @override
  String get modeEditorFinalState => 'Final state';

  @override
  String get modeEditorInitialStateSwitch => 'Initial state';

  @override
  String get modeEditorInitialStateLockedHint =>
      'The workflow always keeps one initial state; enable another stage instead.';

  @override
  String get modeEditorInitialStateHint => 'A run starts from this stage.';

  @override
  String get modeEditorStageInstructions => 'Stage instructions';

  @override
  String get modeEditorCompletionCriteriaTitle => 'Completion criteria';

  @override
  String get modeEditorCompletionCriteria =>
      'Completion criteria (one per line)';

  @override
  String get modeEditorAtomicCriteriaRequired =>
      'An atomic stage needs at least one completion criterion; Rust validates on save.';

  @override
  String get modeEditorOutgoingTransitions => 'Outgoing transitions';

  @override
  String get modeEditorAdd => 'Add';

  @override
  String get modeEditorNoOutgoing => 'No outgoing transitions.';

  @override
  String get modeEditorDeleteTransition => 'Delete transition';

  @override
  String get modeEditorStateTransition => 'State transition';

  @override
  String get modeEditorTransitionRuleHint =>
      'One transition per source/target pair; multiple successors, self loops and cycles are allowed.';

  @override
  String modeEditorValidationIssuesCount(int count) {
    return '$count issues';
  }

  @override
  String get modeEditorNotValidated => 'Not validated';

  @override
  String get modeEditorApplyJson => 'Apply JSON';

  @override
  String get modeEditorCopyJson => 'Copy JSON';

  @override
  String get modeEditorSchemaLabel => 'Schema';

  @override
  String get modeEditorReadOnlyCopyHint => 'Read-only: copy or validate';

  @override
  String get modeEditorJsonHint =>
      'Mode JSON keeps the six top-level fields plus editor layout.';

  @override
  String get modeEditorModeSettingsTitle => 'Mode settings';

  @override
  String get modeEditorModeSettingsSubtitle =>
      'Execution definition and editor layout are stored separately; layout never changes workflow identity.';

  @override
  String get modeEditorDisplayName => 'Display name';

  @override
  String get modeEditorDescription => 'Description';

  @override
  String get modeEditorOrder => 'Order';

  @override
  String get modeEditorRawPrompt => 'Raw prompt';

  @override
  String get modeEditorRawPromptHelper =>
      'This is the full mode prompt injected without GUI rewriting.';

  @override
  String get modeEditorWorkflowTitle => 'Workflow title';

  @override
  String get modeEditorWorkflowGoal => 'Workflow goal';

  @override
  String get modeEditorInitialStateLabel => 'Initial state';

  @override
  String modeEditorWorkflowSummary(int states, int transitions) {
    return '$states states · $transitions transitions';
  }

  @override
  String get modeEditorNoWorkflowToolHint =>
      'Without a workflow there is no stage graph or workflow tools.';

  @override
  String get modeEditorPreviewUnavailable =>
      'This mode has no workflow to preview.';

  @override
  String get modeEditorRunPreview => 'Run preview';

  @override
  String get modeEditorPreviewSubtitle =>
      'Bounded replay uses the production Rust state machine; it never rewrites the configured initial state.';

  @override
  String get modeEditorStartPreview => 'Start preview';

  @override
  String get modeEditorRestart => 'Restart';

  @override
  String get modeEditorTransitionReason => 'Transition reason';

  @override
  String get modeEditorTransitionReasonHint =>
      'Manually confirm stage completion and guard';

  @override
  String get modeEditorTransitionReasonHelper =>
      'Sent as the reason when advancing to a successor.';

  @override
  String modeEditorAllowedNextStates(int count) {
    return 'Allowed next states · $count';
  }

  @override
  String get modeEditorTerminalReached =>
      'Reached a final state. Restarting never rewrites the saved initial state.';

  @override
  String get modeEditorPreviewIntroText =>
      'Preview starts from the current JSON document. Each step follows one valid transition from the current state and keeps the path in this preview.';

  @override
  String get modeEditorPreviewAccepted => 'Preview accepted.';

  @override
  String get modeEditorPreviewRejected => 'Preview rejected.';

  @override
  String get modeEditorCurrentStage => 'Current stage';

  @override
  String get modeEditorPath => 'Path';

  @override
  String get modeEditorAdvance => 'Advance';

  @override
  String get modeEditorPreviewHistory => 'Preview history';

  @override
  String get modeDeletedUsingSnapshot => 'Deleted mode · using saved snapshot';

  @override
  String get modeDeletedChooseAnother =>
      'This mode was deleted. Choose another mode.';

  @override
  String get modeSnapshotBadge => 'Snapshot';

  @override
  String get modeDeletedBadge => 'Deleted';

  @override
  String get settingsAccountProtocol => 'Account protocol';

  @override
  String get statisticsGroupTotal => 'Group total';

  @override
  String get statisticsAllEfforts => 'All effort levels';

  @override
  String get statisticsEffortBreakdownTitle =>
      'Effort and request tier breakdown';

  @override
  String get statisticsRequestedServiceTier => 'Request speed tier';

  @override
  String get statisticsAllServiceTiers => 'All request tiers';

  @override
  String get statisticsServiceTierStandard => 'Standard';

  @override
  String get statisticsServiceTierUnrecorded => 'Not recorded';

  @override
  String get statisticsServiceTierNotApplicable => 'Not applicable';

  @override
  String get accountProtocolOpenAi => 'OpenAI';

  @override
  String get accountProtocolDeepSeek => 'DeepSeek';

  @override
  String get accountProtocolZhipu => 'Zhipu';

  @override
  String get accountProtocolMiMo => 'MiMo';

  @override
  String get accountProtocolXai => 'xAI';

  @override
  String get accountProtocolGemini => 'Google Gemini';

  @override
  String get accountProtocolCustom => 'Custom (OpenAI compatible)';

  @override
  String get timelineWaitToolsTitle => 'Waiting for tools';

  @override
  String get timelineWaitMessagesTitle =>
      'Waiting for a subagent or new message';

  @override
  String get timelineWaitTimerTitle => 'Timer';

  @override
  String get timelineWaitTimerElapsed => 'Timer elapsed';

  @override
  String get timelineWaitReady => 'A waited source is ready';

  @override
  String get timelineWaitMessagesReady => 'A new message arrived';

  @override
  String get timelineWaitTimedOut => 'Wait timed out';

  @override
  String get timelineWaitCancelled => 'Wait cancelled';

  @override
  String get timelineWaitFailed => 'Wait failed';

  @override
  String get timelineWaitInterrupted => 'Wait stopped';

  @override
  String timelineWaitTargetCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count tasks',
      one: '1 task',
    );
    return '$_temp0';
  }

  @override
  String get timelineWaitMessageSource => 'New messages';

  @override
  String timelineWaitMaxDuration(String duration) {
    return 'up to $duration';
  }

  @override
  String timelineWaitTimerDuration(String duration) {
    return '$duration';
  }

  @override
  String get timelineWaitMessagesMayWake =>
      'A new message can wake this wait early';

  @override
  String get timelineWaitAnyTerminalRule =>
      'Continue when any selected task finishes';

  @override
  String get timelineWaitAllSucceededRule =>
      'Continue when all selected tasks succeed';

  @override
  String get timelineWaitAnyReadyRule =>
      'Returns when any selected task or a new message is ready';

  @override
  String get timelineWaitDiagnostics => 'Diagnostics';

  @override
  String get timelineWaitUnknownStatus => 'Unknown';

  @override
  String get timelineWaitStatusRunning => 'Running';

  @override
  String get timelineWaitStatusSucceeded => 'Succeeded';

  @override
  String get timelineWaitStatusFailed => 'Failed';

  @override
  String get timelineWaitStatusCancelled => 'Cancelled';

  @override
  String get timelineWaitStatusInterrupted => 'Stopped';

  @override
  String get conversationActivityWaitingApi => 'Waiting for response';

  @override
  String conversationActivityWaitingDuration(String duration) {
    return 'Waited $duration';
  }

  @override
  String get conversationActivitySteering => 'Resuming with new input';

  @override
  String get conversationActivityWaitingTools => 'Waiting for tools';

  @override
  String get conversationActivityWaitingMessages =>
      'Waiting for a subagent or new message';

  @override
  String get conversationActivityWaitingTimer => 'Timer';

  @override
  String get settingsModelAutoCompactAdjusted =>
      'The effective threshold was adjusted to fit the latest maximum context window.';

  @override
  String get modelContextParametersInvalid => 'Inconsistent context parameters';

  @override
  String get statusCompactNow => 'Compact now';

  @override
  String get statusCompacting => 'Compacting…';

  @override
  String get statusCompactionFailed => 'Compaction failed. Try again.';

  @override
  String get settingsModelAutoCompactCustom => 'Custom';

  @override
  String get acpAccountPickerTitle => 'Add account';

  @override
  String get acpAccountPickerNativeGroup => 'Model API account';

  @override
  String get acpAccountPickerAcpGroup => 'Agent integration (ACP)';

  @override
  String get acpAccountNoApiKeyHint =>
      'No API key needed — the official program handles sign-in.';

  @override
  String get acpAccountSaveAndConnect => 'Add and connect';

  @override
  String acpAccountSavedConnectIncomplete(String reason) {
    return 'Account saved. Connection not finished: $reason';
  }

  @override
  String acpAccountSaveFailed(String reason) {
    return 'Could not save this integration: $reason';
  }

  @override
  String get acpAccountProviderChip => 'ACP';

  @override
  String get acpAccountScopeNotice =>
      'This version only configures the account and sign-in. ACP chat and model selection are not available yet.';

  @override
  String get acpAccountRemoveNotLogout =>
      'Removing an integration does not sign out the official program.';

  @override
  String get acpAccountRemoveFailed => 'Could not remove this integration.';

  @override
  String get acpAuthUnchecked => 'Connection not checked yet.';

  @override
  String get acpAuthChecking => 'Checking connection…';

  @override
  String get acpInitialConfigurationStale =>
      'Showing the last available configuration';

  @override
  String get sessionDraftReopen => 'Edit draft configuration';

  @override
  String get sessionDraftRecover => 'Recover first submission';

  @override
  String get sessionDraftAbandon => 'Abandon submission';

  @override
  String get sessionDraftAbandonDetails =>
      'You can start a new draft after abandoning this submission. The provider may already have created a session or received the message. Its workspace and session files will be kept.';

  @override
  String get acpAuthRequiredTitle => 'Sign-in required';

  @override
  String get acpAuthRequiredBody =>
      'The official program reported the sign-in methods below.';

  @override
  String get acpAuthMethodLabel => 'Sign-in method';

  @override
  String get acpAuthLogin => 'Sign in';

  @override
  String get acpAuthAuthenticatingTitle => 'Waiting for sign-in';

  @override
  String get acpAuthAuthenticatingBody =>
      'Finish signing in inside the official sign-in window. This page keeps following the same attempt.';

  @override
  String get acpAuthVerifyingTitle => 'Verifying sign-in…';

  @override
  String get acpAuthVerifiedTitle => 'Connected';

  @override
  String acpAuthVerifiedAt(String time) {
    return 'Verified $time';
  }

  @override
  String get acpAuthRecheck => 'Check again';

  @override
  String get acpAuthCheck => 'Check connection';

  @override
  String get acpAuthCancel => 'Cancel sign-in';

  @override
  String get acpAuthCancelCheck => 'Cancel check';

  @override
  String get acpAuthCancelling => 'Cancelling…';

  @override
  String get acpAuthCancelled => 'Cancelled.';

  @override
  String get acpAuthFailedTitle => 'Connection failed';

  @override
  String get acpAuthTerminalOnly =>
      'The server only offers terminal sign-in, which this version does not support.';

  @override
  String get acpAuthUnsupportedOnly =>
      'The server only offers sign-in methods this version does not implement.';

  @override
  String get acpAuthClosingTitle => 'Finishing cleanup';

  @override
  String get acpAuthClosingBody =>
      'The protocol exchange is over; the process and its pipes are still being joined. No new attempt starts until this settles.';

  @override
  String get acpAuthServerUnknown => 'The server did not provide its identity.';

  @override
  String get acpAuthMethodSelectHint => 'Choose a sign-in method';

  @override
  String get acpAuthMethodRequired => 'Select a sign-in method to continue.';

  @override
  String get acpAuthRowClosing => 'Cleaning up';

  @override
  String get acpAccountInstallOpen => 'Open official guide';

  @override
  String get acpAuthNoMethods =>
      'The server did not offer a usable sign-in method.';

  @override
  String get acpAuthRetry => 'Retry';

  @override
  String get acpAuthEditConfig => 'Edit configuration';

  @override
  String get acpAuthDone => 'Done';

  @override
  String get acpAuthDiagnostics => 'Technical details';

  @override
  String acpAuthStageLabel(String stage) {
    return 'Stage: $stage';
  }

  @override
  String acpAuthCodeLabel(String code) {
    return 'Reason: $code';
  }

  @override
  String get acpAuthRowUnchecked => 'Not checked';

  @override
  String get acpAuthRowChecking => 'Checking';

  @override
  String get acpAuthRowRequired => 'Sign-in required';

  @override
  String get acpAuthRowAuthenticating => 'Signing in';

  @override
  String get acpAuthRowVerifying => 'Verifying';

  @override
  String get acpAuthRowVerified => 'Connected';

  @override
  String get acpAuthRowCancelling => 'Cancelling';

  @override
  String get acpAuthRowCancelled => 'Cancelled';

  @override
  String get acpAuthRowFailed => 'Connection failed';

  @override
  String get acpAccountDetailsSummary =>
      'Official ACP integration — no API key needed.';

  @override
  String get acpAccountConnectionInfoTitle => 'Connection details';

  @override
  String get acpAccountProviderLabel => 'Provider';

  @override
  String acpAuthFailureSummary(String reason, String stage) {
    return '$reason ($stage)';
  }

  @override
  String get acpFailureCodeStartup => 'Process start failed';

  @override
  String get acpFailureCodeMissingExecutable => 'Server program not found';

  @override
  String get acpFailureCodeIo => 'I/O error';

  @override
  String get acpFailureCodeUnsupportedVersion => 'Unsupported protocol version';

  @override
  String get acpFailureCodeUnsupportedMethod => 'Unsupported sign-in method';

  @override
  String get acpFailureCodeAuthentication => 'Sign-in failed';

  @override
  String get acpFailureCodeProbe => 'Connection check failed';

  @override
  String get acpFailureCodeProtocol => 'Protocol error';

  @override
  String get acpFailureCodeTransport => 'Transport error';

  @override
  String get acpFailureCodeTimeout => 'Timed out';

  @override
  String get acpFailureCodeResourceLimit => 'Resource limit reached';

  @override
  String get acpFailureCodeCancelled => 'Cancelled';

  @override
  String get acpFailureCodeConfigChanged => 'Configuration changed';

  @override
  String get acpFailureCodeCleanup => 'Cleanup failed';

  @override
  String get acpFailureStageProcess => 'during process start';

  @override
  String get acpFailureStageConfig => 'during configuration read';

  @override
  String get acpFailureStageInitialize => 'during initialization';

  @override
  String get acpFailureStageAuthenticate => 'during sign-in';

  @override
  String get acpFailureStageProbe => 'during connection check';

  @override
  String get acpFailureStageClose => 'during session close';

  @override
  String get acpFailureStageCleanup => 'during cleanup';

  @override
  String get acpFailureMissingExecutableRecovery =>
      'Check the configured executable path.';

  @override
  String get acpFailureCleanupRemoteProbeClose =>
      'Could not close the remote ACP probe session.';

  @override
  String get acpFailureCleanupLocalProcessPipe =>
      'Local ACP process or pipe cleanup failed.';

  @override
  String get studioFailureCodeNotInitialized => 'Not initialized';

  @override
  String get studioFailureCodeRuntimeStopped => 'Runtime stopped';

  @override
  String get studioFailureCodeInstanceBusy => 'Another operation is running';

  @override
  String get studioFailureCodeInvalidArgument => 'Invalid request';

  @override
  String get studioFailureCodeNotFound => 'Not found';

  @override
  String get studioFailureCodeBusy => 'Busy';

  @override
  String get studioFailureCodeConflict => 'Conflict';

  @override
  String get studioFailureCodeStaleRevision => 'Outdated revision';

  @override
  String get studioFailureCodePermissionDenied => 'Permission denied';

  @override
  String get studioFailureCodeCancelled => 'Cancelled';

  @override
  String get studioFailureCodeCancellationTooLate => 'Too late to cancel';

  @override
  String get studioFailureCodeOverloaded => 'Overloaded';

  @override
  String get studioFailureCodeUnavailable => 'Unavailable';

  @override
  String get studioFailureCodeProtocol => 'Protocol error';

  @override
  String get studioFailureCodeStorage => 'Storage error';

  @override
  String get studioFailureCodeUpdate => 'Update error';

  @override
  String get studioFailureCodeInternal => 'Internal error';

  @override
  String get acpAuthCancellingBody =>
      'Waiting for the sign-in window and its process to finish.';

  @override
  String get acpAuthCancelledBody =>
      'No attempt is running now. You can check or sign in again.';

  @override
  String acpAuthCommandFailure(String reason) {
    return 'The request was not accepted. $reason';
  }

  @override
  String get acpAuthCommandUnavailable => 'The request could not be completed.';

  @override
  String get botsPlatformFeishu => 'Feishu';

  @override
  String get botsPlatformFeishuChina => 'Feishu China';

  @override
  String get botsModelTitle => 'Model & reasoning';

  @override
  String get botsAccessTitle => 'Access control';

  @override
  String get botsConnectionSettings => 'App & advanced';

  @override
  String get botsWorkspace => 'Workspace';

  @override
  String get botsPlatformTools => 'Messages & test send';

  @override
  String get botsBackToList => 'Back to bots';

  @override
  String get botsSearchHint => 'Search bots or App ID';

  @override
  String botsCountLabel(int count) {
    return '$count total';
  }

  @override
  String botsPendingPairingCount(int count) {
    return '$count pending';
  }

  @override
  String get botsUnconfiguredModel => 'No model';

  @override
  String get botsEmptySearchTitle => 'No matching bots';

  @override
  String get botsClearSearch => 'Clear search';

  @override
  String get botsSetupRecommended => 'Recommended';

  @override
  String get botsSetupScanTag => 'Auto-configures scopes & events';

  @override
  String get botsSetupManualTag => 'Use App ID & App Secret';

  @override
  String get botsNameHint => 'e.g. Dev Assistant';

  @override
  String get botsScanStartAction => 'Generate Feishu QR code';

  @override
  String get botsPermissionsExpandTitle =>
      'App scopes & event (7 scopes · 1 event)';

  @override
  String get botsCopyPermissionsJson => 'Copy permissions JSON';

  @override
  String get botsCopyEventName => 'Copy event';

  @override
  String get botsCopied => 'Copied';

  @override
  String get botsManualStep1Title => 'Prepare app in Feishu Console';

  @override
  String get botsManualStep1ItemCapability => 'Enable Bot capability';

  @override
  String get botsManualStep1ItemPermissions =>
      'Permissions → Batch import JSON';

  @override
  String get botsManualStep1ItemCredentials =>
      'Credentials → Copy App ID & Secret';

  @override
  String get botsManualStep2Title => 'Save credentials';

  @override
  String get botsManualStep3Title => 'Connect first, then subscribe & publish';

  @override
  String get botsManualStep3OrderNote =>
      'Feishu requires an active local WebSocket connection before saving long-connection events';

  @override
  String get botsManualStep3ItemConnect =>
      'Enable connection on details until Connected';

  @override
  String get botsManualStep3ItemEvent =>
      'Events → Long connection → Add im.message.receive_v1';

  @override
  String get botsManualStep3ItemPublish =>
      'Version & Release → Set availability & publish';

  @override
  String get botsSaveAndContinue => 'Save & continue';

  @override
  String get botsScanPhoneCaption => 'Scan with Feishu';

  @override
  String get botsChecklistTitle => 'Feishu setup checklist';

  @override
  String get botsChecklistStep1 => 'Connect long connection';

  @override
  String get botsChecklistStep2 =>
      'Subscribe im.message.receive_v1 via long connection';

  @override
  String get botsChecklistStep3 => 'Publish version & send first message';

  @override
  String get botsGroupAuthorizedBadge => 'Authorized';

  @override
  String get botsEmptyConversations => 'No conversations yet';

  @override
  String get botsPairingTitle => 'Pairing requests';

  @override
  String get botsPairingResendNote =>
      'After approval, ask the sender to resend';

  @override
  String get botsCredentialLabel => 'Secret';

  @override
  String get botsEditorBasicSection => 'Basic';

  @override
  String get botsEditorCredentialsSection => 'Feishu credentials';

  @override
  String get botsTestSendTitle => 'Test send';

  @override
  String get botsEmptyMessages => 'No readable messages';

  @override
  String get botsGroupHistoryPermissionTip =>
      'Group history may require im:message.group_msg in Feishu Console';

  @override
  String get settingsSshNextPage => 'Next page';

  @override
  String acpInstallUnsupportedPlatform(String version) {
    return 'No official managed build of $version exists for this platform.';
  }

  @override
  String get acpFailureStagePrepare => 'Preparing the managed server';

  @override
  String get acpFailureCodePreparationRequired =>
      'The managed server is not prepared yet';

  @override
  String get acpFailureCodeInstallationInvalid =>
      'The prepared server is incomplete or damaged';

  @override
  String get acpFailureCodeUnsupportedPlatform =>
      'No official managed build for this platform';

  @override
  String get acpFailureCodeServerVersionMismatch =>
      'The server version is not the supported one';

  @override
  String get acpInstallFactVersion => 'Version';

  @override
  String get acpInstallFactTarget => 'Platform';

  @override
  String get acpInstallFactStage => 'Stage';

  @override
  String get acpInstallFactRetries => 'Automatic retries';

  @override
  String acpInstallRetryValue(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count times',
      zero: 'None',
    );
    return '$_temp0';
  }

  @override
  String acpInstallProgressDownloaded(String done, String total) {
    return '$done of $total downloaded';
  }

  @override
  String acpInstallProgressUnknown(String done) {
    return '$done downloaded, total unknown';
  }

  @override
  String acpInstallProgressVerified(String done, String total) {
    return '$done of $total verified';
  }

  @override
  String acpInstallProgressVerifiedUnknown(String done) {
    return '$done verified, total unknown';
  }

  @override
  String acpInstallProgressExtracted(String done, String total) {
    return '$done of $total extracted';
  }

  @override
  String acpInstallProgressExtractedUnknown(String done) {
    return '$done extracted, total unknown';
  }

  @override
  String acpInstallProgressProcessed(String done, String total) {
    return '$done of $total processed';
  }

  @override
  String acpInstallProgressProcessedUnknown(String done) {
    return '$done processed, total unknown';
  }

  @override
  String acpInstallProgressPercent(int percent) {
    return '$percent%';
  }

  @override
  String acpInstallSpeed(String speed) {
    return '$speed/s';
  }

  @override
  String get acpInstallStageResolve => 'Reading the official manifest';

  @override
  String get acpInstallStageWaitForLock => 'Waiting for the install lock';

  @override
  String get acpInstallStageDownload => 'Downloading package';

  @override
  String get acpInstallStageVerify => 'Verifying package';

  @override
  String get acpInstallStageExtract => 'Extracting files';

  @override
  String get acpInstallStagePublish => 'Publishing installation';

  @override
  String get acpInstallStageClose => 'Closing download';

  @override
  String get acpInstallStart => 'Download and prepare';

  @override
  String get acpInstallRestart => 'Prepare again';

  @override
  String get acpInstallCancel => 'Cancel download';

  @override
  String get acpInstallCancelling => 'Cancelling…';

  @override
  String get acpInstallCancelSharedHint =>
      'Preparing is shared: cancelling stops this preparation and leaves saved accounts untouched.';

  @override
  String get acpInstallUsePrepared => 'Use prepared server';

  @override
  String acpInstallUsePreparedHint(String version, String target) {
    return 'An existing prepared $version ($target) can be claimed for this account.';
  }

  @override
  String get acpInstallReadyTitle => 'Server ready';

  @override
  String get acpInstallReadyBody =>
      'Preparing never saves an account or signs in.';

  @override
  String get acpInstallReusedBadge => 'Reused existing installation';

  @override
  String get acpInstallFailureRetry => 'Retry preparation';

  @override
  String get acpInstallTrustOfficialHttps =>
      'Trust boundary: official HTTPS source, no publisher checksum provided.';

  @override
  String get acpInstallPendingAdmission => 'Accepting the preparation request…';

  @override
  String acpInstallCommandFailed(String reason) {
    return 'The request was not accepted. $reason';
  }

  @override
  String acpInstallFailureSummary(String reason, String stage) {
    return '$reason ($stage)';
  }

  @override
  String get acpInstallFailureCodeUnsupportedPlatform =>
      'This platform is not supported';

  @override
  String get acpInstallFailureCodeSourceRejected => 'Source rejected';

  @override
  String get acpInstallFailureCodeNetwork => 'Network error';

  @override
  String get acpInstallFailureCodeTimeout => 'Timed out';

  @override
  String get acpInstallFailureCodeTooLarge => 'Package exceeds the limit';

  @override
  String get acpInstallFailureCodeChecksumMismatch => 'Checksum mismatch';

  @override
  String get acpInstallFailureCodeInvalidArchive => 'Invalid package';

  @override
  String get acpInstallFailureCodeMissingExecutable =>
      'Server program missing in package';

  @override
  String get acpInstallFailureCodeCacheCorrupt =>
      'Existing installation is corrupt';

  @override
  String get acpInstallFailureCodeIo => 'File system error';

  @override
  String get acpInstallFailureCodeBusy => 'Another preparation is running';

  @override
  String get acpInstallFailureCodeStaleOperation =>
      'Preparation was superseded';

  @override
  String get acpInstallFailureCodeCancelled => 'Cancelled';

  @override
  String get acpInstallFailureCodeResourceClose => 'Cleanup failed';

  @override
  String get acpAccountTermsOpen => 'Terms of service';

  @override
  String get acpAccountTermsTitle => 'Official terms';

  @override
  String get delegationSettingsTitle => 'Subagent delegation';

  @override
  String get delegationDefaultMode => 'Default delegation mode';

  @override
  String get delegationDefaultPreference => 'Default automatic preference';

  @override
  String get delegationModeLabel => 'Delegation mode';

  @override
  String get delegationPreferenceLabel => 'Automatic preference';

  @override
  String get delegationProfile => 'Fixed configuration template';

  @override
  String get delegationAutomatic => 'Automatic model selection';

  @override
  String get delegationEconomy => 'Economy';

  @override
  String get delegationBalanced => 'Balanced';

  @override
  String get delegationFast => 'Fast';

  @override
  String get delegationOnlyAutomatic =>
      'Only applies to automatic model selection. The value is kept in fixed configuration template mode.';

  @override
  String get delegationEconomyHint =>
      'Prefer lower expected total cost while meeting task capability and quality needs. Unknown prices are not free.';

  @override
  String get delegationBalancedHint =>
      'Balance task fit, recent evaluations, cost, and completion time without lowering quality requirements.';

  @override
  String get delegationFastHint =>
      'Prefer shorter overall completion time while meeting capability, quality, and review requirements.';

  @override
  String get delegationFollowDefault => 'Follow default';

  @override
  String get delegationSessionSettings => 'Session settings';

  @override
  String get delegationInherited =>
      'Following the latest default until submission';

  @override
  String get delegationOverride => 'Only this draft';

  @override
  String get delegationFrozen => 'Saved at session creation · read-only';

  @override
  String get delegationModelNotRecorded => 'Model not recorded';

  @override
  String get settingsModelEnabled => 'Enabled';

  @override
  String get settingsModelEnabledHint =>
      'Applies to all new model selections and subagent delegation. Running calls are not interrupted. Bundled models absent from the online list can be enabled manually; the server determines actual availability.';

  @override
  String get settingsModelDisabled => 'Disabled for new selections';

  @override
  String get settingsModelSaving => 'Saving…';

  @override
  String get settingsModelSaveFailed =>
      'Not saved. The switch shows the last confirmed value. Toggle again to retry.';

  @override
  String get settingsBillingKind => 'Billing category';

  @override
  String get settingsBillingAutomatic => 'Automatic · no explicit override';

  @override
  String get settingsBillingMetered => 'Metered';

  @override
  String get settingsBillingSubscription => 'Subscription / plan';

  @override
  String get settingsBillingUnknown => 'Unknown';

  @override
  String get settingsBillingOverride => 'Explicit override';

  @override
  String get settingsModelDetails => 'Model details';

  @override
  String get modelDetailLoading => 'Loading model details…';

  @override
  String get modelDetailUnknown => 'Unknown / not verified';

  @override
  String get modelDetailAvailable => 'Locally eligible for new selections';

  @override
  String get modelDetailAvailabilityHint =>
      'Local eligibility does not guarantee provider health, subscription validity, or remaining quota.';

  @override
  String get modelDetailSummary => 'Description and task fit';

  @override
  String get modelDetailLimitations => 'Limitations';

  @override
  String get modelDetailCapabilities => 'Capabilities and limits';

  @override
  String get modelDetailEfforts => 'Allowed reasoning efforts';

  @override
  String get modelDetailNoEffort => 'No reasoning effort parameter';

  @override
  String get modelDetailPricing => 'Prices per million tokens';

  @override
  String get modelDetailPriceInput => 'Input';

  @override
  String get modelDetailPriceOutput => 'Output';

  @override
  String get modelDetailPriceCacheRead => 'Cache read';

  @override
  String get modelDetailPriceCacheWrite => 'Cache write';

  @override
  String get modelDetailSources => 'Sources and verification';

  @override
  String get modelDetailOfficial => 'Official documentation';

  @override
  String get modelDetailBenchmark => 'Independent benchmark';

  @override
  String get modelDetailCommunity => 'Community feedback';

  @override
  String get modelDetailVerifiedAt => 'Verified';

  @override
  String get modelDetailMeasurement => 'Measurement conditions';

  @override
  String get modelDetailPerformance => 'Local call performance';

  @override
  String get modelDetailThroughput => 'Tokens/s (including first-token wait)';

  @override
  String get modelDetailTtft => 'Average time to first token (ms)';

  @override
  String get modelDetailSamples => 'Call samples';

  @override
  String get modelDetailTtftSamples => 'First-token samples';

  @override
  String get modelDetailUpdatedAt => 'Updated';

  @override
  String get modelDetailPerformanceHint =>
      'Observed locally; account, network, effort, and task affect these samples. This is not a provider guarantee or a task evaluation.';

  @override
  String get modelDetailEvaluations =>
      'Recent final task evaluations (up to 10)';

  @override
  String get modelDetailEvaluationsEmpty =>
      'No final task evaluations for this exact account and model yet.';

  @override
  String get modelDetailEvaluationsHint =>
      'Each child has one effective final evaluation. Small samples are not statistically conclusive; unrateable outcomes are not low scores.';

  @override
  String get modelDetailEvaluationPassed => 'Passed';

  @override
  String get modelDetailEvaluationFailed => 'Failed';

  @override
  String get modelDetailEvaluationNotRated => 'Unable to assess';

  @override
  String get modelDetailQuality => 'Quality';

  @override
  String get modelDetailInstructionFollowing => 'Instruction following';

  @override
  String get modelDetailTaskReasoning => 'Reasoning';

  @override
  String get modelDetailTaskCoding => 'Coding';

  @override
  String get modelDetailTaskTooling => 'Tool use and orchestration';

  @override
  String get modelDetailTaskLongContext => 'Long context';

  @override
  String get modelDetailTaskMultimodal => 'Multimodal';

  @override
  String get modelDetailTaskGeneral => 'General';

  @override
  String get modelDetailRetry => 'Reload details';

  @override
  String get modelDetailClose => 'Close';

  @override
  String get modelDetailStale =>
      'This model\'s canonical identity changed. Reload its details.';

  @override
  String get composerContinue => 'Continue';

  @override
  String get composerContinueTooltip =>
      'Continue the interrupted work without new input';

  @override
  String get composerStopping => 'Stopping';

  @override
  String get composerContinuing => 'Continuing';

  @override
  String get composerContinueReasonUserStop => 'Stopped by the user';

  @override
  String get composerContinueReasonHostShutdown =>
      'The app exited while this session was still running';

  @override
  String get composerContinueReasonProcessInterrupted =>
      'The process was interrupted';

  @override
  String get composerContinueReasonStepLimit => 'The step budget ran out';

  @override
  String get composerContinueReasonExecutionFailed => 'Execution failed';

  @override
  String get composerContinueReasonUnknown => 'Execution was interrupted';

  @override
  String get composerBlockedStorage =>
      'Saving has not finished yet, so continuing is unavailable.';

  @override
  String get composerBlockedModel =>
      'The current model is unavailable, so continuing is unavailable.';

  @override
  String get composerBlockedAccountDisabled =>
      'This model account is disabled. Enable the account or select another model.';

  @override
  String get composerBlockedWorkspace =>
      'The session workspace is unavailable, so continuing is unavailable.';

  @override
  String get composerBlockedArchived =>
      'This session is archived, so continuing is unavailable.';

  @override
  String get composerBlockerUnknown =>
      'The last action could not be confirmed. Check the session state before retrying.';

  @override
  String get composerFailureChildRequiresParentScheduling =>
      'A child agent is scheduled by the main agent.';

  @override
  String get composerFailureContinuationUnavailable =>
      'There is no interrupted work left to continue.';

  @override
  String get composerFailureStaleContinuation =>
      'The observed continuation point is out of date.';

  @override
  String get composerFailureStaleExecution =>
      'The observed execution already ended or was replaced.';

  @override
  String get composerFailureExecutionInProgress =>
      'The session is still executing or settling.';

  @override
  String get composerFailureInteractionNotHosted =>
      'This interaction is decided in the main session.';

  @override
  String get composerFailureStaleInteraction =>
      'This interaction was already updated. Open it again.';

  @override
  String agentStopSemantics(String name) {
    return 'Stop member $name';
  }

  @override
  String get agentStopping => 'Stopping';

  @override
  String get agentListStatusWaiting => 'Waiting';

  @override
  String get agentListStatusFailed => 'Failed';

  @override
  String get agentListStatusUnknown => 'Unknown';

  @override
  String get agentListStatusApproval => 'Approval';

  @override
  String get agentListStatusInput => 'Input';

  @override
  String get agentStopWaitingScheduling =>
      'Stopped, waiting for the main agent to schedule';

  @override
  String agentStopFailed(String message) {
    return 'Stop was not accepted: $message';
  }

  @override
  String get composerAgentReadOnlyTitle => 'Child session (read-only)';

  @override
  String get composerAgentReadOnlyWaiting =>
      'Waiting for the main agent to schedule this member.';

  @override
  String get composerAgentReadOnlyScope =>
      'History, progress, model and workspace are shown for review only. Ask the main agent when this member should continue.';

  @override
  String get composerAgentReadOnlyPending =>
      'A pending question or permission request is decided in the main session.';

  @override
  String childInteractionFrom(String agent) {
    return 'From $agent';
  }

  @override
  String childInteractionRevision(int revision) {
    return 'Revision $revision';
  }

  @override
  String get childInteractionAnswerSaved =>
      'The answer is saved. The main agent decides whether this member continues.';

  @override
  String get childInteractionApprovalResolved =>
      'The original permission wait is decided. The original call may continue when it was approved, and is not executed when it was denied.';

  @override
  String childInteractionDecideFailed(String message) {
    return 'The decision was not accepted: $message';
  }

  @override
  String childInteractionLoadFailed(String message) {
    return 'Child interactions could not be read: $message';
  }

  @override
  String get childInteractionRetry => 'Reload';

  @override
  String get childInteractionDecisionAccepted =>
      'The decision was accepted. Waiting for the session to confirm it.';

  @override
  String recoveryDiagnostic(
    String id,
    String owner,
    String impact,
    String detail,
    String actions,
  ) {
    return 'Recovery issue $id\n$owner · $impact\n$detail\nAvailable recovery actions: $actions';
  }

  @override
  String get recoveryOwnerApplication => 'Application';

  @override
  String recoveryOwnerProject(String workspaceId) {
    return 'Project $workspaceId';
  }

  @override
  String recoveryOwnerThread(String threadId, String workspaceId) {
    return 'Session $threadId · workspace $workspaceId';
  }

  @override
  String get accountsAuthApiKey => 'API key';

  @override
  String get accountsAuthChatGpt => 'ChatGPT subscription';

  @override
  String get accountsChatGptLogin => 'Continue with ChatGPT';

  @override
  String get accountsChatGptNotConnected => 'No ChatGPT account linked';

  @override
  String get accountsChatGptPreparing => 'Preparing secure sign-in…';

  @override
  String get accountsChatGptWaitingBrowser =>
      'Complete sign-in in your browser.';

  @override
  String get accountsChatGptChecking => 'Verifying the ChatGPT connection…';

  @override
  String get accountsChatGptConnected => 'ChatGPT plan authorized';

  @override
  String get accountsAuthorizedBadge => 'Authorized';

  @override
  String get accountsChatGptPermissionMissing =>
      'Connected without plan access';

  @override
  String get accountsChatGptCancelled => 'Sign-in was cancelled.';

  @override
  String get accountsChatGptAuthorizationDenied =>
      'ChatGPT did not grant authorization.';

  @override
  String get accountsChatGptExpired => 'The sign-in link expired. Start again.';

  @override
  String get accountsChatGptFailed =>
      'ChatGPT sign-in could not be completed. Retry.';

  @override
  String get accountsChatGptCancel => 'Cancel sign-in';

  @override
  String get accountsChatGptUsage => 'Manage usage';

  @override
  String get accountsChatGptPending => 'Registration awaiting verification';

  @override
  String get accountsChatGptNeedsReauthorization => 'Reauthorization required';

  @override
  String get accountsChatGptSignedOut => 'Signed out';

  @override
  String get accountsChatGptNeedsMigration => 'Connection needs migration';

  @override
  String get accountsChatGptVerified =>
      'Identity verified. Save to apply this connection.';

  @override
  String get accountsChatGptIdentity => 'ChatGPT account';

  @override
  String get accountsChatGptInvalidClient =>
      'ChatGPT rejected this app registration. Contact support.';

  @override
  String get accountsChatGptBrowserUnavailable =>
      'Could not open the system browser. Check your default browser and try again.';

  @override
  String get accountsChatGptEnablePlanUsage => 'Enable plan usage';

  @override
  String get accountsChatGptPlanConsentDetails =>
      'Allow anywork to use your ChatGPT plan for model requests. Requests may count against your plan limits or use credits you authorize in ChatGPT.';

  @override
  String get accountsChatGptAuthorize => 'Continue with ChatGPT';

  @override
  String get accountsChatGptPlanConfirmed => 'You\'re using your ChatGPT plan';

  @override
  String get accountsChatGptPlanConfirmedDetails =>
      'Eligible requests use your plan allowance or credits you authorize in ChatGPT.';

  @override
  String get accountsChatGptPlanGotIt => 'Got it';

  @override
  String get accountsChatGptPlanConfirmationSaveFailed =>
      'Could not save your acknowledgement.';

  @override
  String get chatGptPlanLimitReached => 'ChatGPT plan usage limit reached';

  @override
  String get chatGptPlanIneligible =>
      'ChatGPT plan usage is unavailable for this account or workspace. Switch accounts.';

  @override
  String get chatGptPlanLimitManageHint =>
      'Manage usage from Accounts, then refresh models.';

  @override
  String get accountsChatGptReauthorize => 'Reauthorize';

  @override
  String get accountsChatGptRetryVerification => 'Retry verification';

  @override
  String get accountsChatGptDiscardRegistration => 'Discard registration';

  @override
  String get accountsChatGptMigrate => 'Reconnect with ChatGPT';

  @override
  String get accountsChatGptConfirmWorkspace => 'Confirm the ChatGPT workspace';

  @override
  String get accountsChatGptConfirmWorkspaceDetails =>
      'In your browser, select the ChatGPT account and workspace to link to this account. The old connection will only be replaced after you save.';

  @override
  String get accountsChatGptSignOut => 'Sign out';

  @override
  String get accountsChatGptSignOutConfirm =>
      'This disconnects the account and stops its active requests. Your account settings are kept.';

  @override
  String get accountsChatGptSignedOutRemoteConfirmed =>
      'Signed out and disconnected from ChatGPT.';

  @override
  String get accountsChatGptSignedOutLocalOnly =>
      'Signed out on this device. ChatGPT did not confirm disconnection; disconnect anywork in ChatGPT Settings.';

  @override
  String get accountsChatGptOpenSettings => 'Open ChatGPT settings';

  @override
  String get accountsChatGptOpenSettingsFailed =>
      'Could not open ChatGPT settings.';

  @override
  String get accountsChatGptApiKeyRequired =>
      'Enter a new API key when switching to API key authentication.';

  @override
  String get accountsChatGptOpenUsageFailed =>
      'Could not open ChatGPT usage settings.';

  @override
  String get recoveryUnknownOwner => 'Not recorded';

  @override
  String get recoveryImpactAdvisory =>
      'Attention required; access and execution remain available';

  @override
  String get recoveryImpactExecutionBlocked =>
      'Execution is blocked; safe history remains readable';

  @override
  String get recoveryImpactAccessBlocked => 'Access and execution are blocked';

  @override
  String get recoveryNoAvailableActions => 'None currently available';

  @override
  String get usageUnknown => 'Unknown';

  @override
  String get usageFirstOutputNote =>
      'A completed item marks the client’s first observation of complete tool input, not the provider’s first token; decode time can be 0.';

  @override
  String get usageStatisticsGapNote =>
      'A statistics synchronization gap is separate from unknown cumulative usage; recovered synchronization does not prove complete historical usage.';

  @override
  String get acpUsageTitle => 'Account quota';

  @override
  String get acpUsageQuery => 'Query quota';

  @override
  String get acpUsageRefresh => 'Refresh quota';

  @override
  String get acpUsageNotQueried => 'Account quota has not been queried.';

  @override
  String get acpUsageNotApplicable =>
      'Plan quota is not available for this authentication method.';

  @override
  String get acpUsageUnavailable =>
      'The server has not provided quota data yet.';

  @override
  String get acpUsageNoLimits => 'The server reported no quota limits.';

  @override
  String get acpUsageNoActiveLimits =>
      'This model group reported no active quota windows.';

  @override
  String get acpUsageFailed => 'Quota query failed. Try again.';

  @override
  String get acpUsageInvalidResponse =>
      'The server returned an unrecognized quota report.';

  @override
  String get acpUsageDisabled => 'Disabled';

  @override
  String get acpUsageUnknown => 'Remaining amount unknown';

  @override
  String get acpEditorStepBasicTitle => '1. Account information';

  @override
  String get acpEditorStepBasicSubtitle =>
      'Set a display name for this Antigravity account in anywork. No API key is needed.';

  @override
  String get acpEditorStepPrepareTitle => '2. Prepare official managed server';

  @override
  String get acpEditorStepPrepareSubtitle =>
      'anywork automatically verifies or downloads the official Google Antigravity server (1.x).';

  @override
  String get acpEditorStepConnectTitle => '3. Save and sign in with Google';

  @override
  String get acpEditorStepConnectSubtitle =>
      'Once the server is ready, click Save and connect to open account details and sign in with Google in your browser.';

  @override
  String get acpInstallIdleHint =>
      'Click Download and prepare below to reuse an existing installation or download from the official source.';

  @override
  String get acpInstallClaimHint =>
      'A prepared managed server is available. Click Use prepared server below to bind it to this draft.';

  @override
  String get acpInstallReadyConfirmedHint =>
      'The official managed server is ready and bound to this draft. You can now click Save and connect.';

  @override
  String get acpAuthCheckingSubtitle =>
      'Starting the local managed server and checking sign-in status (cold start may take 20–40s; if a browser opens, complete authorization there)…';

  @override
  String get acpAuthVerifyingSubtitle =>
      'Verifying credentials and probe session (if a browser opens, complete Google authorization there)…';

  @override
  String get acpAuthConnectedSubtitle =>
      'The local managed server is running and verified with Google Antigravity.';

  @override
  String get acpAuthRecommendedBadge => 'Recommended';

  @override
  String get acpMethodOauthPersonalDesc =>
      'Sign in with your personal Google account in the browser (recommended)';

  @override
  String get acpMethodOauthBusinessDesc =>
      'Sign in with a Google Cloud identity that has a Gemini Enterprise license';

  @override
  String get acpMethodGeminiApiKeyDesc =>
      'Use a Gemini API key from Google AI Studio (requires GEMINI_API_KEY in host environment)';

  @override
  String get acpMethodAgentPlatformDesc =>
      'Connect to a Gemini Enterprise Agent Platform deployment';

  @override
  String get acpServiceInfoSectionTitle => 'Managed server and connection';

  @override
  String get conversationActivityResponding => 'Generating response';

  @override
  String get timelineBackgroundResults => 'Background results';

  @override
  String get planDocumentNotReady => 'The document reader is not ready yet.';

  @override
  String get interactionDetailsTitle => 'Interaction details';

  @override
  String get interactionDetailsNextPage => 'Next page of interaction details';

  @override
  String get interactionDetailsOpenFull => 'View full interaction details';

  @override
  String get interactionDetailsQuestionDetailsReadOnly =>
      'Question details (read-only)';

  @override
  String get interactionDetailsApprovalDetailsReadOnly =>
      'Approval details (read-only)';

  @override
  String get interactionDetailsBudgetExceeded =>
      'The details exceed the read budget.';

  @override
  String get interactionDetailsInvalidLength =>
      'The details resource has an invalid length.';

  @override
  String get interactionDetailsDiscontinuous =>
      'The details resource windows are not continuous.';

  @override
  String get interactionDetailsNoProgress =>
      'Reading the details resource made no progress.';

  @override
  String get interactionDetailsReadFailed =>
      'Failed to read the details resource.';

  @override
  String get interactionDetailsInvalidFormat =>
      'The interaction details have an invalid format.';

  @override
  String get timelineGroupUnfinished => 'Work unfinished';

  @override
  String get timelineGroupRecord => 'Work record';

  @override
  String timelineGroupActiveCount(int count) {
    return '$count running';
  }

  @override
  String get composerNoProject => 'No project';

  @override
  String get composerProjectSearch => 'Search projects, paths or SSH';

  @override
  String get composerNewProject => 'New project…';

  @override
  String get composerFixedLocalDirectory => 'Fixed project directory';

  @override
  String get composerWorktreeHint =>
      'Create an isolated worktree from Git HEAD';

  @override
  String get composerLocalDirectoryHint => 'Use the project directory directly';

  @override
  String get composerEnvironmentLocked =>
      'Preparing the session; settings cannot be changed yet';

  @override
  String get composerEffortUnsupported =>
      'The current model does not support reasoning effort';

  @override
  String get acpAccountSource => 'Connection';

  @override
  String get acpSourceLocal => 'Local agy';

  @override
  String get acpSourceCommand => 'Custom command';

  @override
  String get acpSourceManaged => 'Managed installation';

  @override
  String get acpCommandLabel => 'Program';

  @override
  String get acpArgsLabel => 'Arguments';

  @override
  String get acpArgumentLabel => 'Argument';

  @override
  String get acpAddArgument => 'Add argument';

  @override
  String get acpEnvironmentLabel => 'Environment';

  @override
  String get acpEnvironmentKey => 'Key';

  @override
  String get acpEnvironmentValue => 'Value';

  @override
  String get acpAddEnvironment => 'Add environment variable';

  @override
  String get accountsDisabled => 'Disabled';

  @override
  String get accountsDisableAccount => 'Disable account';

  @override
  String get accountsEnableAccount => 'Enable account';

  @override
  String get acpAccountEnabled => 'Enable account';

  @override
  String get acpDetectionIdle => 'Not checked';

  @override
  String get acpDetectionChecking => 'Checking local agy';

  @override
  String get acpDetectionMissing =>
      'agy not found. Enter its path or choose another connection.';

  @override
  String get acpDetectionUnsupported =>
      'This agy does not support ACP. Update it or choose another connection.';

  @override
  String get acpDetectionFailed => 'Detection failed. Check again.';

  @override
  String get acpDetectionCancelling => 'Cancelling detection';

  @override
  String get acpDetectionCancelled => 'Detection cancelled';

  @override
  String get acpDetectionRefresh => 'Check again';

  @override
  String get acpInvalidCommand =>
      'Enter a PATH program name or absolute path; enter arguments separately.';

  @override
  String get acpInvalidEnvironment =>
      'Environment keys must be unique, nonempty, and contain no equals sign.';

  @override
  String get acpRemoveEntry => 'Remove';

  @override
  String get accountsApi => 'API';

  @override
  String get accountsAcp => 'ACP';

  @override
  String get acpBackendNativeLabel => 'anywork';

  @override
  String get acpBackendNativeHint => 'Built-in model API runtime';

  @override
  String get acpBackendServicesHeader => 'ACP services';

  @override
  String get acpBackendReadyBadge => 'Enabled';

  @override
  String get acpStartCreatingAction => 'Starting…';

  @override
  String get acpSessionConnectingTitle => 'Connecting to ACP service…';

  @override
  String get acpSessionReadyEmptyTitle => 'ACP session is ready';

  @override
  String acpSessionReadyEmptyWithService(String serviceName) {
    return '$serviceName is ready';
  }

  @override
  String get acpCapabilityImage => 'Image input';

  @override
  String get acpCapabilityAudio => 'Audio input';

  @override
  String get acpCapabilityEmbeddedContext => 'Embedded context';

  @override
  String get acpCapabilityLoadSession => 'Load history';

  @override
  String get acpCapabilityResumeSession => 'Resume session';

  @override
  String get acpCapabilityListSessions => 'External sessions';

  @override
  String get acpNoticeErrorTitle => 'ACP session error';

  @override
  String get acpNoticeDisconnected =>
      'The ACP connection closed. Existing output remains readable.';

  @override
  String get acpNoticeObservationEnded => 'Session observation has ended.';

  @override
  String get acpNoticeGapWindowExceeded =>
      'Streaming observation encountered a gap (buffer window exceeded); displayed content may be incomplete.';

  @override
  String get acpNoticeGapDisconnected =>
      'Streaming observation encountered a gap (connection interrupted); displayed content may be incomplete.';

  @override
  String get acpNoticeGapEncoding =>
      'Streaming observation encountered a gap (frame decoding issue); displayed content may be incomplete.';

  @override
  String get acpNoticeResumedWithoutHistory =>
      'Resumed an external session without replaying prior messages; earlier history may exist on the peer.';

  @override
  String get acpNoticeResidentWithoutObservation =>
      'Attached to a resident session without prior stream history; earlier content is not assumed complete.';

  @override
  String get acpNoticeIncompleteHistory =>
      'Loaded history is incomplete; displayed messages cannot be assumed complete.';

  @override
  String get acpReconnectAction => 'Reconnect';

  @override
  String get acpStatusConnecting => 'Connecting';

  @override
  String get acpStatusReady => 'Ready';

  @override
  String get acpStatusRunning => 'Running';

  @override
  String get acpStatusWaitingForWake => 'Waiting to resume';

  @override
  String get acpStatusStopping => 'Stopping';

  @override
  String get acpStatusDisconnected => 'Disconnected';

  @override
  String get acpClosedHistoryTitle => 'Session history unavailable';

  @override
  String get acpClosedHistoryUnavailable =>
      'Messages are not stored locally. After a close request, the app does not reopen this ACP session.';

  @override
  String get acpStatusObservationEnded => 'Ended';

  @override
  String acpStatusCompleted(String reason) {
    return 'Completed · $reason';
  }

  @override
  String get acpStopReasonEndTurn => 'Turn finished';

  @override
  String get acpStopReasonMaxTokens => 'Max tokens reached';

  @override
  String get acpStopReasonMaxTurnRequests => 'Request limit reached';

  @override
  String get acpStopReasonRefusal => 'Declined';

  @override
  String get acpStopReasonCancelled => 'Interrupted';

  @override
  String get acpProvenanceReplay => 'Loaded history';

  @override
  String get acpProvenanceResumed => 'Resumed';

  @override
  String acpUsageReadout(String used, String size) {
    return 'Context $used / $size';
  }

  @override
  String get acpPlanTitle => 'Execution plan';

  @override
  String acpPlanProgress(int completed, int total) {
    return '$completed / $total done';
  }

  @override
  String get acpPlanPriorityHigh => 'High';

  @override
  String get acpPlanPriorityMedium => 'Medium';

  @override
  String get acpPlanPriorityLow => 'Low';

  @override
  String get acpPlanStatusPending => 'Pending';

  @override
  String get acpPlanStatusInProgress => 'In progress';

  @override
  String get acpPlanStatusCompleted => 'Completed';

  @override
  String get acpPermissionTitle => 'Permission requested';

  @override
  String acpPermissionQueueBadge(int count) {
    return '$count pending';
  }

  @override
  String get acpPermissionCancel => 'Cancel';

  @override
  String get acpPermissionAllowForSession => 'Allow for session';

  @override
  String get acpPermissionAllowForSessionTooltip =>
      'Remember this exact tool identity in memory for the current session only and auto-approve future matching requests once without modifying agent-wide settings.';

  @override
  String get acpPermissionSubmitting => 'Submitting decision…';

  @override
  String get acpConfigModeFallbackLabel => 'Mode';

  @override
  String get acpConfigMoreLabel => 'More settings';

  @override
  String acpConfigMoreCountLabel(int count) {
    return 'More ($count)';
  }

  @override
  String get acpConfigApplying => 'Applying configuration…';

  @override
  String acpConfigFailed(String error) {
    return 'Configuration failed: $error';
  }

  @override
  String get acpConfigBooleanOn => 'On';

  @override
  String get acpConfigBooleanOff => 'Off';

  @override
  String get acpComposerHint =>
      'Message ACP agent (Enter to send, Shift+Enter for newline)…';

  @override
  String get acpComposerSendTooltip => 'Send';

  @override
  String get acpComposerInterruptTooltip => 'Interrupt';

  @override
  String get acpComposerBlockerOpening => 'Opening ACP session…';

  @override
  String get acpComposerBlockerInitializing => 'Initializing ACP session…';

  @override
  String get acpComposerBlockerDisconnected => 'ACP connection is closed';

  @override
  String get acpComposerBlockerEnded => 'ACP observation has ended';

  @override
  String get acpComposerBlockerNotReady => 'ACP session is not ready';

  @override
  String get acpComposerBlockerConfigPending =>
      'Applying configuration; wait before sending';

  @override
  String acpComposerBlockerConfigError(String error) {
    return 'Configuration failed: $error';
  }

  @override
  String get acpComposerBlockerSending => 'Sending message…';

  @override
  String get acpComposerBlockerRunning => 'Response in progress';

  @override
  String get acpContentThoughtLabel => 'Thinking';

  @override
  String acpProcessGroupSummary(int count, int toolCount) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count activities',
      one: '1 activity',
    );
    String _temp1 = intl.Intl.pluralLogic(
      toolCount,
      locale: localeName,
      other: '$toolCount tools',
      one: '1 tool',
    );
    return 'Process · $_temp0 · $_temp1';
  }

  @override
  String acpProcessGroupToolsOnly(int toolCount) {
    String _temp0 = intl.Intl.pluralLogic(
      toolCount,
      locale: localeName,
      other: 'Ran $toolCount tools',
      one: 'Ran 1 tool',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupThoughtsOnly(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count thoughts',
      one: 'Thought once',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupActivitiesOnly(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count activities',
      one: '1 activity',
    );
    return 'Process · $_temp0';
  }

  @override
  String acpProcessGroupRunningToolsMeta(int toolCount) {
    String _temp0 = intl.Intl.pluralLogic(
      toolCount,
      locale: localeName,
      other: '$toolCount tools',
      one: '1 tool',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupRunningActivitiesMeta(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count activities',
      one: '1 activity',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartRead(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Read $count items',
      one: 'Read 1 item',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartEdit(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Edited $count items',
      one: 'Edited 1 item',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartExecute(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Ran $count commands',
      one: 'Ran 1 command',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartSearch(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count searches',
      one: '1 search',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartRunCode(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 'Ran code $count times',
      one: 'Ran code once',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartTask(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count task operations',
      one: '1 task operation',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupPartWait(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count waits',
      one: '1 wait',
    );
    return '$_temp0';
  }

  @override
  String get acpToolDiscoverTools => 'Discover tools';

  @override
  String get acpToolManageTasks => 'Manage tasks';

  @override
  String acpProcessGroupPartOtherTools(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count tools',
      one: '1 tool',
    );
    return '$_temp0';
  }

  @override
  String acpProcessGroupFailedPill(int count) {
    return '$count failed';
  }

  @override
  String get acpToolRawPayloadToggle => 'Raw arguments & output';

  @override
  String get acpLiveWaitingResponse => 'Waiting for response';

  @override
  String get acpLiveStreamingResponse => 'Generating response';

  @override
  String get acpToolKindRead => 'Read';

  @override
  String get acpToolKindEdit => 'Edit';

  @override
  String get acpToolKindDelete => 'Delete';

  @override
  String get acpToolKindMove => 'Move';

  @override
  String get acpToolKindSearch => 'Search';

  @override
  String get acpToolKindExecute => 'Execute';

  @override
  String get acpToolKindThink => 'Think';

  @override
  String get acpToolKindFetch => 'Fetch';

  @override
  String get acpToolKindSwitchMode => 'Switch mode';

  @override
  String get acpToolKindOther => 'Tool';

  @override
  String get acpContentAudioLabel => 'Audio content';

  @override
  String get acpContentResourceLabel => 'Embedded resource';

  @override
  String acpContentBinarySummary(String mimeType, int byteCount) {
    return '$mimeType · $byteCount bytes';
  }

  @override
  String get acpContentCopyUri => 'Copy reference';

  @override
  String get acpContentOpenLink => 'Open link';

  @override
  String acpToolTerminalPrefix(String id) {
    return 'Terminal $id';
  }

  @override
  String acpUpdateCompaction(String status) {
    return 'Context compaction · $status';
  }

  @override
  String get acpCompactionStatusInProgress => 'In progress';

  @override
  String get acpCompactionStatusCompleted => 'Completed';

  @override
  String get acpCompactionStatusFailed => 'Failed';

  @override
  String get acpCompactionStatusCancelled => 'Cancelled';

  @override
  String get acpCompactionSummaryTitle => 'Context summary';

  @override
  String get acpHistorySubtitle =>
      'Browse peer sessions on this ACP service to load history or resume execution.';

  @override
  String acpMediaOpenLinkFailed(String error) {
    return 'Could not open link: $error';
  }

  @override
  String acpMediaImageLoadFailed(String error) {
    return 'Failed to decode image: $error';
  }

  @override
  String get timelineLspStatusTitle => 'LSP status';

  @override
  String get timelineLspCapabilitiesRunning =>
      'Checking language server capabilities';

  @override
  String get timelineLspCapabilitiesSucceeded =>
      'Checked language server capabilities';

  @override
  String get timelineLspCapabilitiesFailed =>
      'Language server capability check failed';

  @override
  String get timelineLspStatusRunning => 'Checking language server status';

  @override
  String get timelineLspStatusSucceeded => 'Checked language server status';

  @override
  String get timelineLspStatusFailed => 'Language server status check failed';

  @override
  String get timelineLspOpDefinition => 'Definition';

  @override
  String get timelineLspOpDefinitionRunning => 'Locating definition';

  @override
  String get timelineLspOpDefinitionSucceeded => 'Located definition';

  @override
  String get timelineLspOpDefinitionFailed => 'Failed to locate definition';

  @override
  String get timelineLspOpImplementation => 'Implementation';

  @override
  String get timelineLspOpImplementationRunning => 'Finding implementations';

  @override
  String get timelineLspOpImplementationSucceeded => 'Found implementations';

  @override
  String get timelineLspOpImplementationFailed =>
      'Failed to find implementations';

  @override
  String get timelineLspOpReferences => 'References';

  @override
  String get timelineLspOpReferencesRunning => 'Finding references';

  @override
  String get timelineLspOpReferencesSucceeded => 'Found references';

  @override
  String get timelineLspOpReferencesFailed => 'Failed to find references';

  @override
  String get timelineLspOpHover => 'Hover';

  @override
  String get timelineLspOpHoverRunning => 'Reading hover info';

  @override
  String get timelineLspOpHoverSucceeded => 'Read hover info';

  @override
  String get timelineLspOpHoverFailed => 'Failed to read hover info';

  @override
  String get timelineLspOpDocumentSymbol => 'Document symbols';

  @override
  String get timelineLspOpDocumentSymbolRunning => 'Reading document symbols';

  @override
  String get timelineLspOpDocumentSymbolSucceeded => 'Read document symbols';

  @override
  String get timelineLspOpDocumentSymbolFailed =>
      'Failed to read document symbols';

  @override
  String get timelineLspOpWorkspaceSymbol => 'Workspace symbols';

  @override
  String get timelineLspOpWorkspaceSymbolRunning => 'Searching symbols';

  @override
  String get timelineLspOpWorkspaceSymbolSucceeded => 'Searched symbols';

  @override
  String get timelineLspOpWorkspaceSymbolFailed => 'Failed to search symbols';

  @override
  String get timelineLspOpPrepareCallHierarchy => 'Call hierarchy';

  @override
  String get timelineLspOpIncomingCalls => 'Incoming calls';

  @override
  String get timelineLspOpOutgoingCalls => 'Outgoing calls';

  @override
  String get timelineLspOpCallHierarchyRunning => 'Analyzing call hierarchy';

  @override
  String get timelineLspOpCallHierarchySucceeded => 'Analyzed call hierarchy';

  @override
  String get timelineLspOpCallHierarchyFailed =>
      'Failed to analyze call hierarchy';

  @override
  String get timelineLspOpDiagnostics => 'Diagnostics';

  @override
  String get timelineLspOpDiagnosticsRunning => 'Checking diagnostics';

  @override
  String get timelineLspOpDiagnosticsSucceeded => 'Checked diagnostics';

  @override
  String get timelineLspOpDiagnosticsFailed => 'Failed to check diagnostics';

  @override
  String timelineLspResultCountFiles(int count, int files) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count matches',
      one: '1 match',
    );
    String _temp1 = intl.Intl.pluralLogic(
      files,
      locale: localeName,
      other: '$files files',
      one: '1 file',
    );
    return '$_temp0 · $_temp1';
  }

  @override
  String timelineLspResultCountOnly(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count results',
      one: '1 result',
    );
    return '$_temp0';
  }

  @override
  String timelineLspMaxResultsLimit(int limit) {
    return 'Limit $limit';
  }

  @override
  String get timelineLspQueryKeywordLabel => 'Query';

  @override
  String get timelineLspNoDefinitions => 'No matching definitions found';

  @override
  String get timelineLspNoImplementations =>
      'No matching implementations found';

  @override
  String get timelineLspNoReferences => 'No matching references found';

  @override
  String get timelineLspNoHover => 'No hover information at this position';

  @override
  String get timelineLspNoDocumentSymbols => 'No document symbols found';

  @override
  String get timelineLspNoWorkspaceSymbols =>
      'No matching workspace symbols found';

  @override
  String get timelineLspNoCallHierarchy => 'No call hierarchy items found';

  @override
  String get timelineLspNoDiagnosticsClean => 'No diagnostics reported';

  @override
  String timelineLspOmittedItems(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count more items omitted',
      one: '1 more item omitted',
    );
    return '$_temp0';
  }

  @override
  String timelineLspPreviewTruncated(String size) {
    return 'Result preview truncated ($size omitted)';
  }

  @override
  String timelineLspCapabilitiesSummary(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count ready language servers',
      one: '1 ready language server',
    );
    return '$_temp0';
  }

  @override
  String get timelineLspCapabilitiesEmpty =>
      'No ready language servers in this workspace';

  @override
  String timelineLspStatusSummary(int ready, int total) {
    return '$ready ready of $total';
  }

  @override
  String get timelineLspStatusEmpty =>
      'No language servers configured in this workspace';

  @override
  String get timelineLspStateMissingCommand => 'Missing command';

  @override
  String get acpDraftUseCurrentConfiguration => 'Use current configuration';

  @override
  String get timelineToolDetailProgram => 'Program';

  @override
  String get timelineToolDetailStdin => 'Standard input';

  @override
  String get timelineToolDetailQuery => 'Query';

  @override
  String get timelineToolDetailFile => 'File';

  @override
  String get timelineToolDetailContent => 'Content';

  @override
  String get timelineToolDetailPatch => 'Patch';

  @override
  String get timelineToolDetailWriteMode => 'Write mode';

  @override
  String get timelineToolWriteCreate => 'Create file';

  @override
  String get timelineToolWriteOverwrite => 'Overwrite file';

  @override
  String get timelineToolWriteAppend => 'Append content';

  @override
  String get timelineToolDetailCollision => 'If the destination exists';

  @override
  String get timelineToolCollisionReject => 'Do not overwrite';

  @override
  String get timelineToolCollisionOverwrite => 'Overwrite';

  @override
  String get timelineToolDetailTask => 'Task';

  @override
  String get timelineToolDetailProfile => 'Collaboration profile';

  @override
  String timelineToolAcpRequestedOptions(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count requested ACP options',
      one: '1 requested ACP option',
    );
    return '$_temp0';
  }

  @override
  String timelineToolAcpMoreOptions(int count) {
    return '+$count more';
  }

  @override
  String get timelineToolDetailTaskDescription => 'Task description';

  @override
  String get timelineToolDetailDeleteObject => 'Delete target';

  @override
  String get timelineToolDeleteEmptyDirectory => 'Empty directory';

  @override
  String get timelineToolDeleteRecursiveDirectory =>
      'Directory and its contents';

  @override
  String get timelineToolDetailMessage => 'Message';

  @override
  String get timelineToolDetailDescription => 'Description';

  @override
  String get timelineToolDetailReason => 'Reason';

  @override
  String get timelineToolDetailStageResult => 'Stage result';

  @override
  String get timelineToolDetailEvidence => 'Evidence';

  @override
  String get timelineToolDetailPlanContent => 'Plan content';

  @override
  String get timelineToolDetailWait => 'Wait';

  @override
  String get timelineToolDetailWebpage => 'Web page';

  @override
  String get timelineToolDetailFind => 'Find';

  @override
  String get timelineToolDetailWeather => 'Weather';

  @override
  String get timelineToolDetailOpenPageLink => 'Open page link';

  @override
  String get timelineToolDetailFinance => 'Market data';

  @override
  String get timelineToolDetailSports => 'Sports';

  @override
  String get timelineToolDetailTimezone => 'Time zone';

  @override
  String get timelineToolDetailScreenshot => 'Page screenshot';

  @override
  String get timelineToolDetailSource => 'Source';

  @override
  String get timelineToolDetailStdout => 'Standard output';

  @override
  String get timelineToolDetailStderr => 'Standard error';

  @override
  String get timelineToolDetailAcceptedBytes => 'Accepted input bytes';

  @override
  String get timelineToolDetailInputCloseState => 'Input close state';

  @override
  String get timelineToolDetailInputOutcome => 'Input outcome';

  @override
  String get timelineToolDetailInputDiagnostic => 'Input diagnostic';

  @override
  String get timelineToolDetailExitCode => 'Exit code';

  @override
  String get timelineToolDetailSignal => 'Signal';

  @override
  String get timelineToolDetailStatus => 'Status';

  @override
  String get timelineToolStatusTimedOut => 'Timed out';

  @override
  String get timelineToolDetailStartLine => 'Start line';

  @override
  String get timelineToolDetailEndLine => 'End line';

  @override
  String get timelineToolDetailNote => 'Note';

  @override
  String get timelineToolDetailLine => 'Line';

  @override
  String get timelineToolDetailSearchResults => 'Search results';

  @override
  String get timelineToolDetailMatches => 'Matches';

  @override
  String get timelineToolDetailResult => 'Result';

  @override
  String get timelineToolDetailTitle => 'Title';

  @override
  String get timelineToolDetailLink => 'Link';

  @override
  String get timelineToolDetailSummary => 'Summary';

  @override
  String get timelineToolDetailColumn => 'Column';

  @override
  String get timelineToolDetailBefore => 'Before';

  @override
  String get timelineToolDetailAfter => 'After';

  @override
  String get timelineToolDetailExists => 'Exists';

  @override
  String get timelineToolDetailYes => 'Yes';

  @override
  String get timelineToolDetailNo => 'No';

  @override
  String get timelineToolDetailType => 'Type';

  @override
  String get timelineToolDetailBytes => 'Bytes';

  @override
  String get timelineToolDetailReadOnly => 'Read-only';

  @override
  String get timelineToolDetailModifiedAt => 'Modified at';

  @override
  String get timelineToolDetailInputAccepted => 'Task input accepted';

  @override
  String get timelineToolDetailReport => 'Report';

  @override
  String get timelineToolDetailTaskStatus => 'Task status';

  @override
  String get timelineToolDetailWaitTimedOut => 'Wait timed out';

  @override
  String get timelineToolDetailMessagesReady => 'Messages ready';

  @override
  String get timelineToolDetailPlanPhase => 'Plan phase';

  @override
  String get timelineToolDetailPlan => 'Plan';

  @override
  String get timelineToolDetailRevisionFeedback => 'Revision feedback';

  @override
  String get timelineToolDetailAvailableOperations => 'Available operations';

  @override
  String get timelineToolDetailOperation => 'Operation';

  @override
  String get timelineToolDetailTargetPhase => 'Target phase';

  @override
  String get timelineToolDetailCondition => 'Condition';

  @override
  String get timelineToolDetailAction => 'Action';

  @override
  String get timelineToolDetailHistory => 'History';

  @override
  String get timelineToolDetailCurrentPlan => 'Current plan';

  @override
  String get timelineToolDetailWorkflow => 'Workflow';

  @override
  String get timelineToolWorkflowNotStarted => 'Not started';

  @override
  String get timelineToolDetailGoal => 'Goal';

  @override
  String get timelineToolDetailCurrentPhase => 'Current phase';

  @override
  String get timelineToolDetailStageInstructions => 'Stage instructions';

  @override
  String get timelineToolDetailCompletionCriteria => 'Completion criteria';

  @override
  String get timelineToolDetailAvailableTransitions => 'Available transitions';

  @override
  String get timelineToolDetailTransitionGuard => 'Transition guard';

  @override
  String get timelineToolDetailStages => 'Stages';

  @override
  String get timelineToolDetailError => 'Error';

  @override
  String get timelineToolDetailDiagnostic => 'Diagnostic';

  @override
  String get timelineToolDetailDiagnosticDetail => 'Diagnostic detail';

  @override
  String get timelineToolDetailDiagnosticCode => 'Diagnostic code';

  @override
  String get timelineToolDetailNone => 'None';

  @override
  String get timelineToolInvalidWriteMode => 'Missing or invalid write mode';

  @override
  String get timelineToolInvalidCollision =>
      'Invalid destination collision policy';

  @override
  String get timelineToolMissingTransferPaths =>
      'Missing source or destination file';

  @override
  String get timelineToolInvalidDeleteMode =>
      'Missing or invalid delete target type';

  @override
  String get timelineToolInvalidEvidence => 'Invalid stage completion evidence';

  @override
  String get timelineToolMissingCompletion =>
      'Missing stage completion description';

  @override
  String get timelineToolMissingDuration => 'Missing wait duration';

  @override
  String get timelineToolInvalidSearchQuery => 'Invalid search query';

  @override
  String get timelineToolMissingSearchQuery => 'Missing search query';

  @override
  String get timelineToolMissingWebUrl => 'Missing web page URL';

  @override
  String get timelineToolUnknownWebQuery => 'Unrecognized web query';

  @override
  String get timelineToolNoWebQuery => 'No displayable web query provided';

  @override
  String get timelineToolStreamMalformed => 'Malformed program output stream';

  @override
  String get timelineToolExecutionMalformed => 'Malformed program result';

  @override
  String get timelineToolStatMalformed => 'Malformed file metadata';

  @override
  String get timelineToolOperationRejected => 'Operation not accepted';

  @override
  String get timelineToolResultPending => 'Result pending confirmation';

  @override
  String get timelineToolAcceptanceUnavailable =>
      'Acceptance receipt unavailable: incomplete window or invalid format';

  @override
  String get timelineToolNumberOutOfRange =>
      'Malformed tool content: number out of range';

  @override
  String get timelineToolStructuredUnavailable =>
      'Structured result unavailable: incomplete window or invalid format';

  @override
  String get timelineToolExpectedStructured =>
      'Structured result unavailable: expected a result object or list';

  @override
  String get timelineToolExpectedObject => 'Expected a tool input object';

  @override
  String get timelineToolExpectedText => 'Expected a text result';

  @override
  String get timelineToolResultMalformed => 'Malformed result content';

  @override
  String get timelineToolNoSemanticContent =>
      'This result has no displayable semantic content';

  @override
  String get timelineToolUnknownFormat => 'Unknown tool display format';

  @override
  String get timelineToolArchivedUnfinished => 'Unfinished when archived';

  @override
  String get timelineToolNotResumed => 'Tool has not resumed';

  @override
  String get timelineToolSpawnRejected => 'Initial task input not accepted';

  @override
  String get timelineToolWorkflowRejected => 'Workflow change not accepted';

  @override
  String timelineToolContentMalformed(String reason) {
    return 'Malformed tool content: $reason';
  }

  @override
  String timelineToolInvalidField(String field) {
    return 'Missing or invalid $field';
  }

  @override
  String timelineToolFieldMalformed(String field) {
    return 'Malformed content for $field';
  }

  @override
  String timelineToolSeconds(num seconds) {
    return '$seconds seconds';
  }

  @override
  String timelineToolWebLinkReference(String reference, int link) {
    return '$reference · link $link';
  }

  @override
  String timelineToolWebPageReference(String reference, int page) {
    return '$reference · page $page';
  }

  @override
  String get timelineToolStateQueued => 'Queued';

  @override
  String get timelineToolStateRunning => 'Running';

  @override
  String get timelineToolStateSucceeded => 'Succeeded';

  @override
  String get timelineToolStateCompleted => 'Completed';

  @override
  String get timelineToolStateFailed => 'Failed';

  @override
  String get timelineToolStateCancelled => 'Cancelled';

  @override
  String get timelineToolStateInterrupted => 'Interrupted';

  @override
  String get timelineToolStateIdle => 'Idle';

  @override
  String get timelineToolStateWaitingTool => 'Waiting for a tool';

  @override
  String get timelineToolStateWaitingInteraction => 'Waiting for interaction';

  @override
  String get timelineToolStateCancelling => 'Cancelling';

  @override
  String get timelineToolStateClosing => 'Closing';

  @override
  String get timelineToolStateClosed => 'Closed';

  @override
  String get timelineToolStateFaulted => 'Faulted';

  @override
  String get timelineToolStateBudgetLimited => 'Budget limit reached';

  @override
  String get timelineToolStateReady => 'Ready';

  @override
  String get timelineToolInputOpen => 'Open';

  @override
  String get timelineToolInputClosing => 'Closing';

  @override
  String get timelineToolInputClosed => 'Closed';

  @override
  String get timelineToolInputComplete => 'Fully accepted';

  @override
  String get timelineToolInputCancelled => 'Cancelled';

  @override
  String get timelineToolInputPartial => 'Partially accepted';

  @override
  String get timelineToolInputFailed => 'Acceptance failed';

  @override
  String get timelineToolPlanDrafting => 'Drafting';

  @override
  String get timelineToolPlanAwaitingConfirmation => 'Awaiting confirmation';

  @override
  String get timelineToolPlanRevisionRequested => 'Revision requested';

  @override
  String get timelineToolPlanApproved => 'Approved';

  @override
  String get timelineToolPlanSubmit => 'Submit plan';

  @override
  String get timelineToolPlanApprove => 'Approve plan';

  @override
  String get timelineToolPlanRequestRevision => 'Request revision';

  @override
  String get timelineToolPlanRestart => 'Restart planning';

  @override
  String get timelineToolWorkflowActive => 'Active';

  @override
  String get timelineToolWorkflowTerminal => 'Finished';

  @override
  String get timelineToolFileTypeFile => 'File';

  @override
  String get timelineToolFileTypeDirectory => 'Directory';

  @override
  String get timelineToolFileTypeOther => 'Other';

  @override
  String get timelineToolNameExec => 'Execute command';

  @override
  String get timelineToolNameRunCode => 'Run code';

  @override
  String get timelineToolNameWriteStdin => 'Write standard input';

  @override
  String get timelineToolNameReadSessionNote => 'Read session note';

  @override
  String get timelineToolNameSearchSessionNote => 'Search session note';

  @override
  String get timelineToolNameWriteSessionNote => 'Write session note';

  @override
  String get timelineToolNameApplySessionNotePatch => 'Patch session note';

  @override
  String get timelineToolNameStatPath => 'Inspect file metadata';

  @override
  String get timelineToolNameWriteFile => 'Write file';

  @override
  String get timelineToolNameApplyPatch => 'Apply patch';

  @override
  String get timelineToolNameCreateDirectory => 'Create directory';

  @override
  String get timelineToolNameDeletePath => 'Delete path';

  @override
  String get timelineToolNameCopyPath => 'Copy path';

  @override
  String get timelineToolNameMovePath => 'Move path';

  @override
  String get timelineToolNameSpawnAgent => 'Delegate task';

  @override
  String get timelineToolNameSendMessage => 'Send message';

  @override
  String get timelineToolNameWait => 'Wait for tasks';

  @override
  String get timelineToolNameSleep => 'Wait for timer';

  @override
  String get timelineToolNameViewImage => 'View image';

  @override
  String get timelineToolNameShowFiles => 'Show files';

  @override
  String get timelineToolNamePlanCurrent => 'Read current plan';

  @override
  String get timelineToolNamePlanNext => 'Read available plan operations';

  @override
  String get timelineToolNamePlanHistory => 'Read plan history';

  @override
  String get timelineToolNamePlanSubmit => 'Submit plan';

  @override
  String get timelineToolNamePlanRestart => 'Restart planning';

  @override
  String get timelineToolNameWorkflowCurrent => 'Read current workflow';

  @override
  String get timelineToolNameWorkflowNext => 'Read next workflow stages';

  @override
  String get timelineToolNameWorkflowGraph => 'Read workflow graph';

  @override
  String get timelineToolNameWorkflowHistory => 'Read workflow history';

  @override
  String get timelineToolNameWorkflowTransition => 'Advance workflow';

  @override
  String get timelineToolNameWorkflowRestart => 'Restart workflow';

  @override
  String get timelineToolNameWebSearch => 'Web query';

  @override
  String get timelineToolNameDeepseekWebSearch => 'DeepSeek web search';

  @override
  String get timelineToolNameDeepseekWebFetch => 'DeepSeek web fetch';

  @override
  String get liveStatusConnectionDisconnected => 'Live updates disconnected';

  @override
  String get liveStatusConnectionReconnecting => 'Reconnecting live updates';

  @override
  String liveStatusModelReconnecting(int attempt, int max) {
    return 'Model disconnected, retrying ($attempt/$max)';
  }

  @override
  String get timelineConnectionModelDisconnected =>
      'Model connection disconnected';

  @override
  String get timelineConnectionModelReconnected =>
      'Model connection reconnected';

  @override
  String get timelineConnectionSshDisconnected => 'SSH connection disconnected';

  @override
  String get timelineConnectionSshReconnected => 'SSH connection reconnected';

  @override
  String get timelineConnectionGenericDisconnected => 'Connection disconnected';

  @override
  String get timelineConnectionGenericReconnected => 'Connection reconnected';

  @override
  String get liveStatusMembersUnavailable => 'Member view unavailable';

  @override
  String get liveStatusMembersLoading => 'Loading sealed members…';

  @override
  String get liveStatusRetryAction => 'Retry';

  @override
  String liveStatusContentRangeWindow(int start, int end, int total) {
    return 'Bytes $start–$end / $total';
  }

  @override
  String get liveStatusContentFirstSegment => 'First chunk';

  @override
  String get liveStatusContentNextSegment => 'Next chunk';

  @override
  String get timelinePatchUnavailableHint =>
      'Patch hunk unavailable: content is incomplete or cannot be parsed';

  @override
  String get timelinePatchFileAdd => 'Add';

  @override
  String get timelinePatchFileUpdate => 'Update';

  @override
  String get timelinePatchFileDelete => 'Delete';

  @override
  String get timelineToolCallFallback => 'Tool call';

  @override
  String get timelineToolArgumentsIncompleteTitle =>
      'Tool arguments incomplete';

  @override
  String get timelineToolArgumentsIncompleteDetail =>
      'The argument window did not include the complete body';

  @override
  String get timelineToolIdentityMismatchTitle => 'Tool identity mismatch';

  @override
  String get timelineToolIdentityMismatchDetail =>
      'Declared call identity differs from completion payload';

  @override
  String timelineToolMalformedLabel(String name) {
    return '$name · Malformed content';
  }

  @override
  String timelineToolDeferredLabel(String name) {
    return '$name · Body loaded on demand';
  }

  @override
  String get timelineToolDeferredReason =>
      'Arguments are loaded on demand; full content has not been retrieved yet';

  @override
  String timelineToolParseFailed(String reason) {
    return 'Current tool content cannot be parsed: $reason';
  }

  @override
  String get acpContextWindowTitle => 'Context window';

  @override
  String get acpSnapshotLiveBadge => 'Live';

  @override
  String get acpSnapshotRetainedBadge => 'Last snapshot';

  @override
  String acpContextRemainingLabel(String tokens) {
    return '$tokens remaining';
  }

  @override
  String acpContextOverCapacityLabel(String tokens) {
    return 'Over capacity by $tokens';
  }

  @override
  String get acpContextNotReported => 'Context usage not reported by agent';

  @override
  String acpContextExactTokens(String used, String size) {
    return '$used / $size exact tokens';
  }

  @override
  String get acpMetricCostTitle => 'Session cost';

  @override
  String get acpMetricTurnsTitle => 'Completed turns';

  @override
  String acpMetricTurnsValue(int count) {
    return '$count';
  }

  @override
  String get acpDetailSessionSection => 'Session & configuration';

  @override
  String get acpDetailLastStopReason => 'Last finish';

  @override
  String get acpDetailUpdatedAt => 'Updated';

  @override
  String get acpDetailCapabilitiesSection => 'Capabilities & identity';

  @override
  String get acpDetailSessionId => 'Remote session';

  @override
  String get acpSessionDetailTitle => 'Session info';

  @override
  String get accountsCategoryAll => 'All';

  @override
  String get accountsCategoryAcp => 'ACP Agents';

  @override
  String get accountsCategoryNative => 'API Accounts';

  @override
  String accountsUpgradableCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: 's',
      one: '',
    );
    return '$count update$_temp0';
  }

  @override
  String get acpManagedBadge => 'Managed';

  @override
  String get acpLocalBadge => 'Local command';

  @override
  String acpVersionTag(String version) {
    return 'v$version';
  }

  @override
  String get acpUpgradeCheck => 'Check for updates';

  @override
  String get acpUpgradeChecking => 'Checking for updates…';

  @override
  String acpUpgradeUpToDate(String version) {
    return 'Up to date · v$version';
  }

  @override
  String get acpUpgradeAvailableTitle => 'Update available';

  @override
  String acpUpgradeAvailableVersions(String current, String latest) {
    return 'v$current → v$latest';
  }

  @override
  String acpUpgradeAction(String version) {
    return 'Upgrade to v$version';
  }

  @override
  String get acpUpgradeActionGeneric => 'Upgrade now';

  @override
  String acpUpgradeUpgrading(String version) {
    return 'Upgrading to v$version';
  }

  @override
  String acpUpgradePendingSwitch(String version) {
    return 'Installed v$version; will switch once active sessions end';
  }

  @override
  String acpUpgradeIncompatibleMajor(String version) {
    return 'v$version available (update anywork to support major v2)';
  }

  @override
  String get acpUpgradeCheckFailed => 'Update check failed. Try again.';

  @override
  String get acpUpgradeRetryCheck => 'Retry check';

  @override
  String get acpManagedServerTitle => 'Managed server & updates';

  @override
  String get timelineTurnFailed => 'Turn failed';

  @override
  String get timelineTurnCompleted => 'Turn completed';

  @override
  String get timelineTurnBudgetLimited => 'Turn reached budget limit';

  @override
  String timelineTurnOutcomeFallback(String state) {
    return 'Turn · $state';
  }

  @override
  String get timelineOutcomeNoMessage => 'No error details were provided.';

  @override
  String get timelineOutcomeTechnicalDetails => 'Technical details';

  @override
  String get timelineOutcomeRawRecord => 'Public raw record';

  @override
  String get timelineOutcomeCopyMessage => 'Copy error message';

  @override
  String get timelineOutcomeCopied => 'Copied';

  @override
  String get timelineOutcomeShowMore => 'Show full message';

  @override
  String get timelineOutcomeShowLess => 'Collapse';

  @override
  String get timelineFailureCategoryProvider => 'Model provider';

  @override
  String get timelineFailureCategoryProviderCapacity => 'Provider capacity';

  @override
  String get timelineFailureCategoryTool => 'Tool execution';

  @override
  String get timelineFailureCategoryValidation => 'Input validation';

  @override
  String get timelineFailureCategoryProtocol => 'Protocol';

  @override
  String get timelineFailureCategoryInternal => 'Internal';

  @override
  String get timelineProviderKindAuth => 'Authentication';

  @override
  String get timelineProviderKindAuthz => 'Authorization';

  @override
  String get timelineProviderKindQuota => 'Balance or quota exhausted';

  @override
  String get timelineProviderKindRateLimit => 'Temporary rate limit';

  @override
  String get timelineProviderKindServiceBusy => 'Service busy';

  @override
  String get timelineProviderKindContextLimit => 'Context limit exceeded';

  @override
  String get timelineProviderKindInvalidRequest => 'Invalid request';

  @override
  String get timelineProviderKindContentBlocked => 'Content blocked';

  @override
  String get timelineProviderKindOutputLimit => 'Output limit reached';

  @override
  String get timelineProviderKindTransport => 'Network transport';

  @override
  String get timelineProviderKindProtocol => 'Response protocol';

  @override
  String get timelineRetryableHint => 'May be eligible for retry';

  @override
  String timelineRetryAfterSeconds(String seconds) {
    return 'Provider suggests waiting ${seconds}s';
  }

  @override
  String get timelineRetryPermanent => 'Not auto-retried';

  @override
  String get timelineRetryWaitUnrepresentable =>
      'Provider wait is beyond the supported range';

  @override
  String timelineRecoveryRetryCount(int count, int limit) {
    return 'Retries used: $count of $limit';
  }

  @override
  String timelineRecoveryRetryCountOnly(int count) {
    return 'Retries used: $count';
  }

  @override
  String timelineRecoveryRetryLimit(int limit) {
    return 'Retry limit: $limit';
  }

  @override
  String timelineRecoveryWaitMillis(String millis) {
    return '$millis ms';
  }

  @override
  String timelineRecoveryWaitSeconds(String seconds) {
    return '$seconds s';
  }

  @override
  String timelineRecoveryScheduledWait(String duration) {
    return 'Scheduled wait: $duration';
  }

  @override
  String timelineRecoveryAttempt(int count, int limit) {
    return 'Retry $count of $limit';
  }

  @override
  String get timelineRecoveryRepairing => 'Repairing the model request';

  @override
  String get timelineRecoveryWaiting => 'Waiting to retry the model request';

  @override
  String get timelineRecoveryRetrying => 'Retrying the model request';

  @override
  String get timelineRecoveryRecovered => 'Model request recovered';

  @override
  String get timelineRecoveryFailed => 'Model request recovery stopped';

  @override
  String get timelineRecoveryActionHttpFallback => 'Switch to HTTP';

  @override
  String get timelineRecoveryActionRefreshAttachments => 'Refresh attachments';

  @override
  String get timelineRecoveryActionFullContext => 'Resend the full context';

  @override
  String get timelineRecoveryStopBudgetExhausted =>
      'Automatic recovery stopped after reaching the retry limit.';

  @override
  String get timelineRecoveryStopSideEffects =>
      'Automatic recovery stopped because retrying could repeat an external action.';

  @override
  String get timelineRecoveryStopSaveFailed =>
      'Automatic recovery stopped because the recovery state could not be saved.';

  @override
  String get timelineRecoveryStopRepairFailed =>
      'Automatic recovery stopped because the repair failed.';

  @override
  String get timelineRecoveryStopWaitUnrepresentable =>
      'Automatic recovery stopped because the required wait is too long to schedule safely.';

  @override
  String get timelineRecoveryStopContextCompactionRequired =>
      'The input needs to be compacted before execution can continue.';

  @override
  String get timelineRecoveryStopPermanentFailure =>
      'This failure cannot be recovered automatically.';

  @override
  String get timelineRecoveryStopCancelled =>
      'Automatic recovery was cancelled.';

  @override
  String get timelineDetailErrorType => 'Provider error type';

  @override
  String get timelineDetailRequestId => 'Provider request ID';

  @override
  String get timelineDetailFailureStage => 'Failure stage';

  @override
  String get timelineFailureStageUnknown => 'Unknown stage';

  @override
  String get timelineFailureStageRequest => 'Request';

  @override
  String get timelineFailureStageHandshake => 'Connection handshake';

  @override
  String get timelineFailureStageStream => 'Response stream';

  @override
  String get timelineFailureStageAttachment => 'Attachment handling';

  @override
  String get timelineDetailRecoveryAction => 'Last recovery action';

  @override
  String get timelineDetailLastRecoveryWait => 'Last scheduled wait';

  @override
  String get timelineDetailRecoveryError => 'Recovery error';

  @override
  String get timelineBudgetLimitModelStep => 'Model steps';

  @override
  String get timelineBudgetLimitToolCall => 'Tool calls';

  @override
  String get timelineBudgetLimitWait => 'Wait steps';

  @override
  String get timelineBudgetLimitWallClock => 'Wall-clock duration';

  @override
  String get timelineBudgetLimitAgentCount => 'Subagent count';

  @override
  String get timelineBudgetLimitAgentDepth => 'Subagent depth';

  @override
  String get timelineBudgetLimitFinalization => 'Finalization';

  @override
  String timelineBudgetLimitMessage(String limit) {
    return 'Execution stopped after reaching the $limit limit.';
  }

  @override
  String timelineBudgetUsageModelSteps(int count) {
    return 'Steps $count';
  }

  @override
  String timelineBudgetUsageToolCalls(int count) {
    return 'Tools $count';
  }

  @override
  String timelineBudgetUsageWaitCalls(int count) {
    return 'Waits $count';
  }

  @override
  String get timelineBudgetRolloverSucceeded => 'Context compacted';

  @override
  String timelineBudgetRolloverFailed(String error) {
    return 'Context compaction failed: $error';
  }

  @override
  String get timelineDetailCategory => 'Source';

  @override
  String get timelineDetailProviderKind => 'Failure type';

  @override
  String get timelineDetailCode => 'Error code';

  @override
  String get timelineDetailHttpStatus => 'HTTP status';

  @override
  String get timelineDetailRetry => 'Retry hint';

  @override
  String get timelineDetailDuration => 'Duration';

  @override
  String get timelineDetailBudgetKind => 'Limit reached';

  @override
  String get timelineDetailRollover => 'Context rollover';

  @override
  String get timelineOutcomeStatusFailed => 'Failed';

  @override
  String get timelineOutcomeStatusDenied => 'Denied';

  @override
  String get timelineOutcomeStatusCancelled => 'Cancelled';

  @override
  String get timelineOutcomeStatusCompleted => 'Completed';

  @override
  String get timelineOutcomeStatusSucceeded => 'Succeeded';

  @override
  String get modeSelectorAddMode => 'Add mode';

  @override
  String get workflowGraphPanelTitle => 'Workflow graph';

  @override
  String get workflowGraphPanelCloseTooltip => 'Close workflow graph';

  @override
  String get workflowGraphPanelEmpty => 'No workflow state yet';

  @override
  String get workflowGraphPanelLoadFailed => 'Failed to load workflow graph';

  @override
  String get workflowGraphPanelRetry => 'Retry';

  @override
  String get workflowGraphStateCurrent => 'Current';

  @override
  String get workflowGraphStateVisited => 'Visited';

  @override
  String get workflowGraphStateNext => 'Next';

  @override
  String get workflowGraphStateRework => 'Rework';

  @override
  String get workflowGraphStateForced => 'Forced';

  @override
  String get workflowGraphStateFinal => 'Final';

  @override
  String get workflowGraphFocusCurrent => 'Center on current stage';

  @override
  String get workflowGraphShowAllEdges => 'Show all paths';

  @override
  String get workflowGraphFocusKeyEdges => 'Focus key paths';

  @override
  String get workflowGraphNextRoutesTitle => 'Available routes';

  @override
  String get workflowGraphRouteKindForward => 'Forward';

  @override
  String get workflowGraphRouteKindRework => 'Rework';

  @override
  String get workflowGraphRouteKindAbort => 'Stop';

  @override
  String get workflowGraphTransitionCondition => 'Condition';

  @override
  String get timelineToolNamePlanTransition => 'Plan transition';

  @override
  String get timelineToolDetailForceTransition => 'Forced';

  @override
  String get accountsGeminiModeAiStudio => 'AI Studio';

  @override
  String get accountsGeminiModeVertexAi => 'Vertex AI';

  @override
  String get accountsGeminiModeCustom => 'Custom endpoint';

  @override
  String get accountsGeminiHintAiStudio =>
      'Access the Gemini API with a Google AI Studio API key (x-goog-api-key), including online model listing.';

  @override
  String get accountsGeminiHintVertexAi =>
      'Access Gemini models with a Vertex AI API key (x-goog-api-key). The global endpoint is recommended.';

  @override
  String get accountsGeminiHintCustom =>
      'Connect to a custom Gemini API (generateContent) endpoint using x-goog-api-key authentication.';

  @override
  String get accountsGeminiBadgeHeader => 'x-goog-api-key';

  @override
  String get accountsGeminiBadgeMultimodal => 'Multimodal';

  @override
  String get accountsGeminiBadgeDiscovery => 'Online catalog';

  @override
  String get accountsGeminiBadgeBundledCatalog => 'Built-in catalog';

  @override
  String get accountsGeminiEndpointPresetsLabel => 'Endpoints';

  @override
  String get accountsGeminiPresetGlobal => 'global (Recommended)';

  @override
  String get accountsGeminiPresetAiStudioOfficial => 'Gemini API (v1beta)';

  @override
  String get accountsGeminiCredentialLabelVertex => 'Vertex AI API key';

  @override
  String get accountsGeminiCredentialLabelAiStudio => 'Gemini API key';

  @override
  String timelineDiffStatLabel(int additions, int deletions) {
    return '$additions additions, $deletions deletions';
  }

  @override
  String get timelinePatchCopyPath => 'Copy path';

  @override
  String get acpCopyMessage => 'Copy message';

  @override
  String get acpPlanCompletedHeadline => 'Execution plan completed';

  @override
  String get acpSlashMenuLabel => 'Slash commands';

  @override
  String get acpSlashMenuNoMatches => 'No matching commands';

  @override
  String get acpHistorySearchHint => 'Search title, path, or session ID';

  @override
  String acpHistorySearchCount(int matched, int total) {
    return '$matched of $total';
  }

  @override
  String get acpHistorySearchEmpty => 'No matching external sessions';

  @override
  String get rightSidebarCollapse => 'Collapse right sidebar';

  @override
  String get rightSidebarExpand => 'Expand right sidebar';

  @override
  String get rightSidebarResize =>
      'Resize right sidebar; drag or double-tap to reset';

  @override
  String get rightSidebarTabWorkflow => 'Workflow';

  @override
  String get rightSidebarTabPlan => 'Plan';

  @override
  String get rightSidebarTabPlanHistory => 'Plan history';

  @override
  String get rightSidebarTabTodo => 'Todo';

  @override
  String get rightSidebarTabSteps => 'Steps';

  @override
  String get rightSidebarCloseFile => 'Close file';

  @override
  String get rightSidebarClosePlanHistory => 'Close plan history';

  @override
  String fileReadingFailed(String error) {
    return 'Failed to read file: $error';
  }

  @override
  String get fileReadingExpired => 'File reading session expired';

  @override
  String get fileReadingClosed => 'File reading closed or switched';

  @override
  String get openMarkdownInSidebar => 'Read in right sidebar';

  @override
  String acpStepsStatusTooltip(int completed, int total) {
    return 'Execution steps $completed/$total';
  }

  @override
  String get conversationActivityReconnecting => 'Reconnecting';

  @override
  String conversationActivityReconnectingMeta(int attempt, int maxAttempts) {
    return 'Attempt $attempt/$maxAttempts';
  }

  @override
  String conversationActivityReconnectingAttemptMeta(int attempt) {
    return 'Attempt $attempt';
  }

  @override
  String get conversationActivityAttentionDefault => 'Action required';

  @override
  String get conversationActivityWaitingChild => 'Subagent waiting';

  @override
  String get liveWorkKindThinking => 'Thinking';

  @override
  String get liveWorkKindRead => 'Read';

  @override
  String get liveWorkKindEdit => 'Edit';

  @override
  String get liveWorkKindSearch => 'Search';

  @override
  String get liveWorkKindExec => 'Run';

  @override
  String get liveWorkKindWait => 'Wait';

  @override
  String get liveWorkKindAgent => 'Agent';

  @override
  String get liveWorkKindTool => 'Tool';

  @override
  String get timelineToolNameReadAgentSession => 'Read agent session';

  @override
  String get timelineToolNameEvaluateAgent => 'Evaluate subagent';

  @override
  String get timelineToolNameListAgents => 'List subagents';

  @override
  String get timelineToolNameInterruptAgent => 'Interrupt subagent';

  @override
  String get timelineToolNameCloseAgent => 'Close subagent';

  @override
  String get timelineToolNameWaitAgent => 'Wait for subagent';

  @override
  String get timelineToolReadAgentSessionRunning => 'Reading session';

  @override
  String get timelineToolReadAgentSessionSucceeded => 'Read session';

  @override
  String get timelineToolReadAgentSessionFailed => 'Failed to read session';

  @override
  String get timelineToolEvaluateAgentRunning => 'Evaluating subagent';

  @override
  String get timelineToolEvaluateAgentSucceeded => 'Evaluated subagent';

  @override
  String get timelineToolEvaluateAgentFailed => 'Subagent evaluation failed';

  @override
  String get timelineToolListAgentsRunning => 'Listing subagents';

  @override
  String get timelineToolListAgentsSucceeded => 'Listed subagents';

  @override
  String get timelineToolListAgentsFailed => 'Failed to list subagents';

  @override
  String get timelineToolInterruptAgentRunning => 'Interrupting subagent';

  @override
  String get timelineToolInterruptAgentSucceeded => 'Interrupted subagent';

  @override
  String get timelineToolInterruptAgentFailed => 'Failed to interrupt subagent';

  @override
  String get timelineToolCloseAgentRunning => 'Closing subagent';

  @override
  String get timelineToolCloseAgentSucceeded => 'Closed subagent';

  @override
  String get timelineToolCloseAgentFailed => 'Failed to close subagent';

  @override
  String get timelineToolWaitAgentRunning => 'Waiting for subagent';

  @override
  String get timelineToolWaitAgentSucceeded => 'Received subagent report';

  @override
  String get timelineToolWaitAgentFailed => 'Failed to wait for subagent';

  @override
  String get timelineToolDetailTarget => 'Target';

  @override
  String get timelineToolDetailAgent => 'Agent';

  @override
  String get timelineToolDetailRole => 'Role';

  @override
  String get timelineToolDetailRating => 'Rating';

  @override
  String get timelineToolDetailComment => 'Comment';

  @override
  String get timelineToolDetailCursor => 'Cursor';

  @override
  String get timelineToolDetailCount => 'Count';

  @override
  String timelineToolBackgroundStarted(String name) {
    return '$name moved to background';
  }

  @override
  String timelineToolBackgrounded(String name) {
    return '$name running in background';
  }

  @override
  String timelineToolWaiting(String name) {
    return '$name waiting';
  }

  @override
  String get timelineToolStateBackgroundStarted => 'Moved to background';

  @override
  String get timelineToolStateBackgrounded => 'Backgrounded';

  @override
  String get timelineToolStateWaiting => 'Waiting';

  @override
  String get workGroupAgentRole => 'Role';

  @override
  String get workGroupAgentTask => 'Task';

  @override
  String get workGroupAgentStatus => 'Status';

  @override
  String workGroupAgentRunning(String name) {
    return 'Subagent running · $name';
  }

  @override
  String workGroupAgentCompleted(String name) {
    return 'Subagent completed · $name';
  }

  @override
  String workGroupAgentFailed(String name) {
    return 'Subagent failed · $name';
  }

  @override
  String workGroupAgentCancelled(String name) {
    return 'Subagent cancelled · $name';
  }

  @override
  String get workGroupFileChangeTitle => 'File change';

  @override
  String workGroupFileChanged(String path) {
    return 'Changed file · $path';
  }

  @override
  String get workGroupSkillTitle => 'Skill';

  @override
  String workGroupSkillActivated(String name) {
    return 'Activated skill · $name';
  }

  @override
  String get statisticsAllSources => 'All sources';

  @override
  String get statisticsAllEvidence => 'All evidence';

  @override
  String get statisticsAllAccounts => 'All accounts';

  @override
  String get statisticsAllAgents => 'All agents';

  @override
  String statisticsUnitAcpPromptCalls(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count calls',
      one: '1 call',
    );
    return 'ACP prompt · $_temp0';
  }

  @override
  String get statisticsSource => 'Source';

  @override
  String get statisticsEvidence => 'Evidence';

  @override
  String get statisticsUnit => 'Unit';

  @override
  String get statisticsSourceNativeApi => 'Native API';

  @override
  String get statisticsSourceAcpProtocol => 'ACP protocol';

  @override
  String get statisticsSourceAgyLog => 'AGY log';

  @override
  String get statisticsEvidenceMeasured => 'Measured';

  @override
  String get statisticsEvidenceEstimated => 'Estimated';

  @override
  String get statisticsUnitApiAttempt => 'API attempt';

  @override
  String get statisticsUnitAcpPrompt => 'ACP prompt';

  @override
  String get statisticsUnitAcpGeneration => 'ACP generation';

  @override
  String statisticsUnitAcpGenerationCalls(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count calls',
      one: '1 call',
    );
    return 'ACP generation · $_temp0';
  }

  @override
  String get composerCancelPreparation => 'Cancel preparation';

  @override
  String get attachmentSnapshot => 'Snapshot';

  @override
  String get attachmentLocation => 'Location';

  @override
  String get attachmentLocationUnavailable => 'No accessible path is available';

  @override
  String get attachmentLocate => 'Show file location';

  @override
  String get attachmentAwaitingReceipt => 'Awaiting confirmation';

  @override
  String get attachmentSubmitted => 'Sent';

  @override
  String get attachmentFallbackUnsupported =>
      'Direct delivery is not supported by this model';

  @override
  String get attachmentFallbackUnsafe =>
      'This source cannot be delivered directly';

  @override
  String get attachmentFallbackBudget => 'Exceeds the direct delivery budget';

  @override
  String get attachmentLocationChecking => 'Checking file location';

  @override
  String get attachmentLocationUnreachable =>
      'File is missing or unavailable on this device';

  @override
  String get attachmentLocationQueryFailed => 'Could not check file location';

  @override
  String get attachmentLocationRevealFailed => 'Could not show file location';

  @override
  String get agentInfoSubagents => 'Subagents';

  @override
  String agentInfoEffortValue(String effort) {
    String _temp0 = intl.Intl.selectLogic(effort, {
      'low': 'Low reasoning',
      'medium': 'Medium reasoning',
      'high': 'High reasoning',
      'xhigh': 'Extra high reasoning',
      'other': 'Reasoning $effort',
    });
    return '$_temp0';
  }

  @override
  String get agentInfoChild => 'Child agent';

  @override
  String get agentInfoRefresh => 'Refresh information';

  @override
  String get agentInfoModel => 'Model';

  @override
  String get agentInfoEffort => 'Reasoning effort';

  @override
  String get agentInfoModeAndContext => 'Mode and context';

  @override
  String get agentInfoMode => 'Mode';

  @override
  String get agentInfoContextUsage => 'Context usage';

  @override
  String get agentInfoHostMode => 'Host Mode';

  @override
  String get agentInfoPeerMode => 'Peer Mode';

  @override
  String get agentInfoUnavailable => 'Unavailable';

  @override
  String get agentInfoNotSpecified => 'Not specified';

  @override
  String get agentInfoNotReported => 'Not reported';

  @override
  String get agentInfoRouteFrozen => 'Route frozen';

  @override
  String get agentInfoModelUnavailable => 'Model unavailable';

  @override
  String get agentInfoLatestRun => 'Latest run';

  @override
  String get agentInfoContextWindow => 'Context window';

  @override
  String get agentInfoMaximum => 'Maximum context window';

  @override
  String get agentInfoAutoCompact => 'Auto compact threshold';

  @override
  String get agentInfoPrompt => 'Final system prompt';

  @override
  String get agentInfoHostInstructions => 'Studio host instructions';

  @override
  String get agentInfoMerged => 'Merged';

  @override
  String get agentInfoSearch => 'Search prompt';

  @override
  String get agentInfoShowRaw => 'Show raw text';

  @override
  String get agentInfoShowMarkdown => 'Show Markdown';

  @override
  String get agentInfoCopy => 'Copy';

  @override
  String get agentInfoCopied => 'Copied';

  @override
  String get agentInfoHash => 'Hash';

  @override
  String get agentInfoColdUnreadable => 'Unavailable in cold session';

  @override
  String get agentInfoPromptNotInitialized => 'Not initialized';

  @override
  String get agentInfoPromptUnavailable => 'No content';

  @override
  String get agentInfoUserContext => 'Project and user context';

  @override
  String get agentInfoWorkspace => 'Workspace and permissions';

  @override
  String get agentInfoWorkspaceRoot => 'Workspace root';

  @override
  String get agentInfoProjectRoot => 'Project root';

  @override
  String get agentInfoWorkspaceMode => 'Workspace mode';

  @override
  String get agentInfoWritablePaths => 'Writable scope';

  @override
  String get agentInfoWritableScopeUnnarrowed =>
      'Writable scope is not narrowed';

  @override
  String get agentInfoProjectReadOnly => 'Read-only within the project';

  @override
  String get agentInfoActiveTools => 'Active services';

  @override
  String get agentInfoSkills => 'Skills';

  @override
  String get agentInfoDelegation => 'Auto delegation';

  @override
  String get agentInfoHostState => 'Latest host state';

  @override
  String get agentInfoConfigOptions => 'Peer configuration';

  @override
  String get agentInfoNoOptions => 'No options';

  @override
  String get agentInfoCapabilities => 'Protocol capabilities';

  @override
  String get agentInfoServerInfo => 'Server';

  @override
  String get agentInfoWorkspaceAndHost => 'Workspace and Host MCP';

  @override
  String get agentInfoBusinessRoot => 'Business workspace root';

  @override
  String get agentInfoRemoteTarget => 'SSH remote target';

  @override
  String get agentInfoProtocolCwd => 'ACP local cwd';

  @override
  String get agentInfoHostMcp => 'Host MCP';

  @override
  String get agentInfoInjected => 'Injected';

  @override
  String get agentInfoNotInjected => 'Not injected';

  @override
  String get agentInfoInstructionsPrivateChannel => 'Private channel';

  @override
  String get agentInfoInstructionsSent => 'Sent';

  @override
  String get agentInfoInstructionsPending => 'Pending delivery';

  @override
  String get agentInfoRetry => 'Retry';

  @override
  String get agentInfoSource => 'Source';

  @override
  String get agentInfoScope => 'Scope';

  @override
  String get agentInfoRevision => 'Revision';

  @override
  String get agentInfoServiceKind => 'Service kind';

  @override
  String get agentInfoPeerSession => 'Peer session';

  @override
  String get agentInfoCompletedTurns => 'Completed turns';

  @override
  String get agentInfoStopReason => 'Stop reason';

  @override
  String agentInfoSources(int count) {
    return '$count sources';
  }

  @override
  String agentInfoCharacterCount(int count) {
    return '$count characters';
  }

  @override
  String agentInfoMatches(int count) {
    return '$count matches';
  }

  @override
  String agentInfoToolCount(int count) {
    return '$count tools';
  }

  @override
  String get conversationTaskProcess => 'Process';

  @override
  String conversationTaskWakeInterval(String interval) {
    return 'Wake every $interval';
  }

  @override
  String get conversationTaskWakeDisabled => 'Periodic wakeups disabled';

  @override
  String get agentInfoBackgroundTasks => 'Background tasks';

  @override
  String get agentInfoCurrent => 'Current agent';

  @override
  String get agentInfoBackToList => 'Back to list';

  @override
  String get agentInfoAwaitingStorage => 'Awaiting save';

  @override
  String get agentInfoClosing => 'Closing';

  @override
  String get agentInfoCloseRequested => 'Close requested';

  @override
  String get rightSidebarSwitch => 'Switch panel';

  @override
  String get agentInfoParentTask => 'Parent task';

  @override
  String get agentInfoUpdated => 'Updated';

  @override
  String get agentInfoChildStatusRunning => 'Running';

  @override
  String get agentInfoChildStatusWaiting => 'Waiting for input';

  @override
  String get agentInfoChildStatusStopping => 'Stopping';

  @override
  String agentInfoObservedCalls(int count) {
    return '$count calls observed';
  }

  @override
  String get markdownCopyCode => 'Copy code';

  @override
  String get markdownCodeCopied => 'Copied!';

  @override
  String costCurrencyCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count currencies',
      one: '1 currency',
    );
    return '$_temp0';
  }

  @override
  String get sidebarViewSessionDetails => 'View session details';

  @override
  String get costStandard => 'Standard Cost';

  @override
  String get costActual => 'Actual Cost';

  @override
  String get costUnknown => 'Unknown';

  @override
  String get costNoRecords => 'No records';

  @override
  String get sessionCostLoading => 'Reading session costs';

  @override
  String get sessionCostUnavailable => 'Session costs are unavailable';

  @override
  String get sessionCostReadFailed => 'Unable to read session costs';

  @override
  String get costPartial => 'Partial coverage';

  @override
  String get costAccountGroupsUnaligned =>
      'Account groups and session totals are out of sync';

  @override
  String get costAccountGroupsRefreshing => 'Refreshing account groups…';

  @override
  String get costPartialSubtotal => 'Known subtotal. Some costs are unknown.';

  @override
  String get costPartialShort => 'Partial';

  @override
  String get costEstimated => 'Estimated';

  @override
  String get costConfirmed => 'Confirmed';

  @override
  String get costReportGap => 'Unresolved cumulative report';

  @override
  String get costArithmeticGap => 'Amount cannot be fully calculated';

  @override
  String get costConflict => 'Conflicting records';

  @override
  String get costPending => 'Ledger update pending';

  @override
  String get costLedgerGap => 'Ledger records missing';

  @override
  String get costReadFailed => 'Unable to read cost ledger';

  @override
  String get costNativeAttempts => 'API attempts';

  @override
  String get costAcpPrompts => 'ACP prompts';

  @override
  String costCoverage(String known, String total) {
    return '$known/$total priced';
  }

  @override
  String costCoveredByReport(String count) {
    return '$count covered by cumulative reports';
  }

  @override
  String get costZero => '0.00';

  @override
  String get costStatistics => 'Cost statistics';

  @override
  String get costGroupAgent => 'Agent';

  @override
  String get costGroupAccount => 'Account';

  @override
  String get costGroupModel => 'Model';

  @override
  String get costGroupPurpose => 'Purpose';

  @override
  String get costGroupDay => 'By day';

  @override
  String get costUnattributed => 'Unattributed cumulative reports';

  @override
  String get costGroupBy => 'Group by';

  @override
  String get costAllTime => 'All time';

  @override
  String get costToday => 'Today';

  @override
  String get costLastWeek => 'Last 7 days';

  @override
  String get costAccountTotals => 'Session costs by account';

  @override
  String get costLatestCall => 'Latest completed call';

  @override
  String get costInput => 'Input';

  @override
  String get costOutput => 'Output';

  @override
  String get costCacheRead => 'Cache read';

  @override
  String get costCacheWrite => 'Cache write';

  @override
  String get costCacheSavings => 'Cache savings (reference)';

  @override
  String get costOfficialRates => 'Official catalog rates';

  @override
  String get costAccountRates => 'Account rates';

  @override
  String get costTariffUnknown => 'No known tariff';

  @override
  String get costTariffStandard => 'Estimate using the standard tariff';

  @override
  String get costTariffCustom => 'Configured account tariff';

  @override
  String get costOverage => 'Subscription overage';

  @override
  String get costOverageUnknown => 'Unknown';

  @override
  String get costOverageIncluded => 'No additional charge (included)';

  @override
  String get costOverageMetered => 'Pay as you go';

  @override
  String get costCurrentPolicy => 'Current actual billing policy';

  @override
  String get costReasonMissingUsage => 'Missing usage';

  @override
  String get costReasonMissingPrice => 'Missing price';

  @override
  String get costReasonMissingCacheUsage => 'Missing cache usage';

  @override
  String get costReasonInvalidUsage => 'Invalid usage';

  @override
  String get costReasonUnknownModel => 'Unknown model';

  @override
  String get costReasonUnknownBillingPolicy => 'Unknown billing policy';

  @override
  String get costReasonUnknownQuotaConsumption => 'Unknown quota consumption';

  @override
  String get costReasonAmbiguousProviderReport => 'Ambiguous provider report';

  @override
  String get costReasonLegacyUnknown => 'Unknown historical cost';

  @override
  String get costReasonDisabled => 'Pricing disabled';

  @override
  String get costReasonArithmeticOverflow =>
      'Amount exceeds calculation limits';

  @override
  String get costReasonUnsupportedServiceTier => 'Unsupported service tier';

  @override
  String get costReasonFreeQuota => 'Within free quota';

  @override
  String get costReasonNoCharge => 'No charge';

  @override
  String get costReasonZeroRate => 'Zero rate';

  @override
  String get costReasonNoBillableUsage => 'No billable usage';

  @override
  String get costEvidenceProviderReported => 'Provider-reported estimate';

  @override
  String get costEvidencePolicy => 'Billing policy';

  @override
  String get costEvidenceLegacy => 'Historical estimate';

  @override
  String get costEstimatedConfirmed => 'Estimated + confirmed';

  @override
  String get costInlineCoverage => 'Inline coverage';

  @override
  String get costTelemetryTitle => 'Pricing coverage';

  @override
  String get costTelemetryStandardBasis => 'Standard basis';

  @override
  String get costTelemetryActualBasis => 'Actual basis';

  @override
  String get costMainAgentBadge => 'Main';

  @override
  String get costLedgerDiagnostics => 'Ledger diagnostics';

  @override
  String get costLastMonth => 'Last 30 days';

  @override
  String costUnpricedInline(int count) {
    return 'Unpriced in this basis · $count items';
  }

  @override
  String costUnpricedBucket(int count, int calls) {
    return 'Unpriced · $count items · $calls calls';
  }

  @override
  String costUnpricedItemCalls(int count) {
    return '$count calls';
  }

  @override
  String get sessionCostDialogTitle => 'Session cost';

  @override
  String get statisticsTabCosts => 'Costs';

  @override
  String get statisticsTabPerformance => 'Performance';

  @override
  String get statisticsTabHistory => 'Call records';

  @override
  String get statisticsPerfModelsCounted => 'Models counted';

  @override
  String get statisticsPerfTotalSamples => 'Total samples';

  @override
  String get statisticsPerfTotalOutputTokens => 'Total output tokens';

  @override
  String get statisticsPerfAverageThroughput => 'Average throughput';

  @override
  String get statisticsViewRecords => 'Records';

  @override
  String get timelineConnectionModelIncidentRecovered =>
      'Model connection interrupted & restored';

  @override
  String get timelineConnectionModelReconnecting =>
      'Model connection interrupted, retrying';

  @override
  String get timelineConnectionSshIncidentRecovered =>
      'SSH connection interrupted & restored';

  @override
  String get timelineConnectionGenericIncidentRecovered =>
      'Connection interrupted & restored';

  @override
  String get timelineConnectionReasonConnectionLimit =>
      'WebSocket session duration limit reached';

  @override
  String get timelineConnectionReasonTimeout => 'Connection timed out';

  @override
  String get timelineConnectionReasonReset =>
      'Connection interrupted or reset by peer';

  @override
  String get timelineConnectionReasonServiceUnavailable =>
      'Upstream service temporarily unavailable';

  @override
  String get timelineConnectionReasonPartialStream =>
      'Stream ended unexpectedly';

  @override
  String get timelineConnectionReasonTransportError =>
      'Network transport error';

  @override
  String get timelineConnectionReasonSshDisconnected =>
      'SSH tunnel disconnected';

  @override
  String get timelineConnectionReasonSshFailed =>
      'SSH connection establishment failed';

  @override
  String timelineConnectionPillRetryCount(int count) {
    String _temp0 = intl.Intl.pluralLogic(
      count,
      locale: localeName,
      other: '$count retries',
      one: '1 retry',
    );
    return '$_temp0';
  }

  @override
  String timelineConnectionPillAttemptProgress(int attempt, int max) {
    return 'Retry $attempt/$max';
  }

  @override
  String get timelineConnectionPillRecoverable => 'Auto-reconnecting';

  @override
  String get timelineConnectionPillUnrecoverable => 'Recovery failed';

  @override
  String timelineConnectionDurationSeconds(String seconds) {
    return '${seconds}s';
  }

  @override
  String timelineConnectionDurationMinutesSeconds(int minutes, String seconds) {
    return '${minutes}m ${seconds}s';
  }

  @override
  String get timelineConnectionDetailsToggle => 'Connection details';

  @override
  String get timelineConnectionFieldScope => 'Scope';

  @override
  String get timelineConnectionFieldTransport => 'Transport';

  @override
  String get timelineConnectionFieldAttempts => 'Attempts';

  @override
  String get timelineConnectionFieldDuration => 'Duration';

  @override
  String get timelineConnectionFieldTarget => 'Target';

  @override
  String get timelineConnectionFieldCode => 'Error code';

  @override
  String get timelineConnectionFieldStatus => 'Status';

  @override
  String get timelineConnectionScopeModel => 'Model inference channel';

  @override
  String get timelineConnectionScopeSsh => 'SSH remote tunnel';

  @override
  String get timelineConnectionScopeGeneric => 'Network connection';

  @override
  String get timelineConnectionStatusRecovered => 'Recovered and continued';

  @override
  String get timelineConnectionStatusRetrying => 'Recovering automatically';

  @override
  String get timelineConnectionStatusFailed => 'Disconnected (not recovered)';

  @override
  String get timelineConnectionTraceTitle => 'Event trace';

  @override
  String get timelineConnectionRawDiagnostic => 'Raw diagnostic';

  @override
  String get timelineConnectionCopyDiagnostic => 'Copy diagnostic';

  @override
  String timelineConnectionAttemptSummary(int attempt, int max) {
    return 'Attempt $attempt / $max';
  }

  @override
  String timelineConnectionAttemptSingle(int attempt) {
    return 'Attempt $attempt';
  }

  @override
  String get liveStatusModelReconnectingTitle =>
      'Model connection interrupted, reconnecting';

  @override
  String liveStatusRetryLimitHint(int max) {
    return 'Auto-reconnecting (max $max attempts)';
  }

  @override
  String get remoteCompactionPolicy => 'Native remote compaction';

  @override
  String get remoteCompactionAuto => 'Automatic (default)';

  @override
  String get remoteCompactionEnabled => 'Enabled';

  @override
  String get remoteCompactionDisabled => 'Disabled';

  @override
  String get remoteCompactionResponsesOnly =>
      'Applies only to Responses models.';

  @override
  String get accountResponseIdleTimeout => 'Response idle timeout (seconds)';

  @override
  String get accountResponseIdleTimeoutUnit => 's';

  @override
  String get accountResponseIdleTimeoutRange =>
      'Enter a whole number from 15 to 3600 seconds.';

  @override
  String get accountResponseIdleTimeoutHelper =>
      'Leave empty for defaults: 120s for the first response and 300s between subsequent updates; a set value overrides both.';

  @override
  String get acpModelPriceInput => 'In';

  @override
  String get acpModelPriceOutput => 'Out';

  @override
  String get acpModelPricePlanner => 'Planner';

  @override
  String get acpModelPriceExecutor => 'Default executor';

  @override
  String get acpModelPriceUnit => 'USD / 1M tokens';

  @override
  String get acpModelPriceReferenceLabel => 'Reference';

  @override
  String get acpModelPriceReference =>
      'Official API reference price, not an Antigravity charge. The default executor may change.';

  @override
  String get sessionReferenceRemove => 'Remove session reference';

  @override
  String get sessionReferenceAgain => 'Reference again';

  @override
  String get sessionReferenceNoMatches => 'No matching sessions on this page';

  @override
  String get sessionReferenceLimit => 'Reference up to 16 sessions per message';

  @override
  String get sessionReferenceUnknownProject => 'Project unavailable';

  @override
  String get sessionReferenceCurrentProject => 'This project';

  @override
  String get sessionReferenceOtherProjects => 'Other projects';

  @override
  String get accountsNameColumn => 'Account';

  @override
  String get accountsBillingColumn => 'Billing';

  @override
  String get accountsStateColumn => 'Status';

  @override
  String get accountsUsageColumn => 'Balance / Remaining';

  @override
  String get accountsDisabledGroup => 'Disabled';

  @override
  String get accountsInspectorTitle => 'Account details';

  @override
  String get accountsInspectorPrev => 'Previous account';

  @override
  String get accountsInspectorNext => 'Next account';

  @override
  String get accountsInspectorClose => 'Collapse details';

  @override
  String get accountsInspectorOpen => 'Show selected details';

  @override
  String get accountsInspectorOpenDetails => 'Full details';

  @override
  String get accountsInspectorRemainingQuota => 'Remaining quota';

  @override
  String get accountsUsageRetainedShort => 'Last reading kept';

  @override
  String get accountsQuotaExhausted => 'Quota exhausted';

  @override
  String get accountsQuotaExpired => 'Plan expired';

  @override
  String get accountsQuotaInsufficientBalance => 'Insufficient balance';

  @override
  String get accountsQuotaPendingVerification => 'Pending verification';

  @override
  String get accountsQuotaPendingVerificationHint =>
      'Check time reached; awaiting the next request to confirm.';

  @override
  String get accountsQuotaScopeAccount => 'Entire account';

  @override
  String accountsQuotaScopeModel(String modelId) {
    return 'Model $modelId';
  }

  @override
  String accountsQuotaNextCheck(String time) {
    return 'Next check $time';
  }

  @override
  String get acpAccountConnectionTitle => 'Connection & sign-in';

  @override
  String get acpAccountRestart => 'Restart and retry';

  @override
  String get acpAccountRestarting => 'Restarting connection…';

  @override
  String get acpAccountRestartBusy =>
      'Restart did not run: the connection was in use or closing. Finish the active work or wait for it to close, then retry. No conversation was interrupted.';

  @override
  String get accountsChatGptRefreshLogin => 'Refresh login status';

  @override
  String get accountsChatGptRefreshingLogin => 'Checking login status…';

  @override
  String get accountsChatGptLoginRefreshed => 'Online login check succeeded';

  @override
  String get accountsChatGptRefreshUnauthorized =>
      'ChatGPT did not authorize the online check. Refresh again to retry.';

  @override
  String get accountsChatGptRefreshForbidden =>
      'ChatGPT denied access. Check this account’s permissions or subscription, then retry.';

  @override
  String get accountsChatGptRefreshUnknown =>
      'Could not verify the result of this online check. Refresh again to retry.';

  @override
  String get accountsChatGptRefreshNetwork =>
      'Could not reach ChatGPT. Check your network, then retry.';

  @override
  String get accountsChatGptSignInAgain => 'Sign in again';

  @override
  String accountsUsageAttemptFailedAt(String time) {
    return 'Failed at $time';
  }
}
