// Flutter 3.50 gen-l10n still emits the SDK's deprecated localization delegates.
// ignore_for_file: deprecated_member_use

import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:material_ui/material_ui.dart' show GlobalMaterialLocalizations;
import 'package:intl/intl.dart' as intl;

import 'app_localizations_en.dart';
import 'app_localizations_zh.dart';

// ignore_for_file: type=lint

/// Callers can lookup localized strings with an instance of AppLocalizations
/// returned by `AppLocalizations.of(context)`.
///
/// Applications need to include `AppLocalizations.delegate()` in their app's
/// `localizationDelegates` list, and the locales they support in the app's
/// `supportedLocales` list. For example:
///
/// ```dart
/// import 'l10n/app_localizations.dart';
///
/// return MaterialApp(
///   localizationsDelegates: AppLocalizations.localizationsDelegates,
///   supportedLocales: AppLocalizations.supportedLocales,
///   home: MyApplicationHome(),
/// );
/// ```
///
/// ## Update pubspec.yaml
///
/// Please make sure to update your pubspec.yaml to include the following
/// packages:
///
/// ```yaml
/// dependencies:
///   # Internationalization support.
///   flutter_localizations:
///     sdk: flutter
///   intl: any # Use the pinned version from flutter_localizations
///
///   # Rest of dependencies
/// ```
///
/// ## iOS Applications
///
/// iOS applications define key application metadata, including supported
/// locales, in an Info.plist file that is built into the application bundle.
/// To configure the locales supported by your app, you’ll need to edit this
/// file.
///
/// First, open your project’s ios/Runner.xcworkspace Xcode workspace file.
/// Then, in the Project Navigator, open the Info.plist file under the Runner
/// project’s Runner folder.
///
/// Next, select the Information Property List item, select Add Item from the
/// Editor menu, then select Localizations from the pop-up menu.
///
/// Select and expand the newly-created Localizations item then, for each
/// locale your application supports, add a new item and select the locale
/// you wish to add from the pop-up menu in the Value field. This list should
/// be consistent with the languages listed in the AppLocalizations.supportedLocales
/// property.
abstract class AppLocalizations {
  AppLocalizations(String locale)
    : localeName = intl.Intl.canonicalizedLocale(locale.toString());

  final String localeName;

  static AppLocalizations of(BuildContext context) {
    return Localizations.of<AppLocalizations>(context, AppLocalizations)!;
  }

  static const LocalizationsDelegate<AppLocalizations> delegate =
      _AppLocalizationsDelegate();

  /// A list of this localizations delegate along with the default localizations
  /// delegates.
  ///
  /// Returns a list of localizations delegates containing this delegate along with
  /// GlobalMaterialLocalizations.delegates.
  ///
  /// Additional delegates can be added by appending to this list in
  /// MaterialApp. This list does not have to be used at all if a custom list
  /// of delegates is preferred or required.
  static const List<LocalizationsDelegate<dynamic>> localizationsDelegates =
      <LocalizationsDelegate<dynamic>>[
        delegate,
        ...GlobalMaterialLocalizations.delegates,
      ];

  /// A list of this localizations delegate's supported locales.
  static const List<Locale> supportedLocales = <Locale>[
    Locale('en'),
    Locale('zh'),
  ];

  /// No description provided for @setupAddAccount.
  ///
  /// In en, this message translates to:
  /// **'Add account'**
  String get setupAddAccount;

  /// No description provided for @setupAddDeepSeek.
  ///
  /// In en, this message translates to:
  /// **'Add DeepSeek account'**
  String get setupAddDeepSeek;

  /// No description provided for @setupChooseModel.
  ///
  /// In en, this message translates to:
  /// **'Choose model'**
  String get setupChooseModel;

  /// No description provided for @setupAddModel.
  ///
  /// In en, this message translates to:
  /// **'Add model'**
  String get setupAddModel;

  /// No description provided for @setupEnableAccount.
  ///
  /// In en, this message translates to:
  /// **'Enable account'**
  String get setupEnableAccount;

  /// No description provided for @setupFixAccount.
  ///
  /// In en, this message translates to:
  /// **'Check account'**
  String get setupFixAccount;

  /// No description provided for @setupAddKey.
  ///
  /// In en, this message translates to:
  /// **'Add API key'**
  String get setupAddKey;

  /// No description provided for @setupReselectModel.
  ///
  /// In en, this message translates to:
  /// **'Choose another model'**
  String get setupReselectModel;

  /// No description provided for @setupRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get setupRetry;

  /// No description provided for @setupLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading'**
  String get setupLoading;

  /// No description provided for @setupSpeechInput.
  ///
  /// In en, this message translates to:
  /// **'Voice input'**
  String get setupSpeechInput;

  /// No description provided for @setupReadAloud.
  ///
  /// In en, this message translates to:
  /// **'Read aloud'**
  String get setupReadAloud;

  /// No description provided for @setupClear.
  ///
  /// In en, this message translates to:
  /// **'Clear selection'**
  String get setupClear;

  /// No description provided for @setupModelUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Model unavailable'**
  String get setupModelUnavailable;

  /// No description provided for @speechInput.
  ///
  /// In en, this message translates to:
  /// **'Voice input'**
  String get speechInput;

  /// No description provided for @speechFinish.
  ///
  /// In en, this message translates to:
  /// **'Finish recording and transcribe'**
  String get speechFinish;

  /// No description provided for @speechCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel voice input'**
  String get speechCancel;

  /// No description provided for @speechTranscribing.
  ///
  /// In en, this message translates to:
  /// **'Transcribing'**
  String get speechTranscribing;

  /// No description provided for @speechReadAloud.
  ///
  /// In en, this message translates to:
  /// **'Read aloud'**
  String get speechReadAloud;

  /// No description provided for @speechStopReading.
  ///
  /// In en, this message translates to:
  /// **'Stop reading'**
  String get speechStopReading;

  /// No description provided for @speechLoading.
  ///
  /// In en, this message translates to:
  /// **'Generating speech'**
  String get speechLoading;

  /// No description provided for @speechMicrophoneError.
  ///
  /// In en, this message translates to:
  /// **'Can\'t record. Check your microphone connection and system permissions.'**
  String get speechMicrophoneError;

  /// No description provided for @speechPlaybackError.
  ///
  /// In en, this message translates to:
  /// **'Can\'t play speech. Check your audio output device.'**
  String get speechPlaybackError;

  /// No description provided for @speechEmptyError.
  ///
  /// In en, this message translates to:
  /// **'No speech detected. Move closer to the microphone and try again.'**
  String get speechEmptyError;

  /// No description provided for @speechLimitError.
  ///
  /// In en, this message translates to:
  /// **'Speech service limit exceeded. Try a shorter recording or response.'**
  String get speechLimitError;

  /// No description provided for @speechAuthenticationError.
  ///
  /// In en, this message translates to:
  /// **'Invalid API key or missing speech permissions.'**
  String get speechAuthenticationError;

  /// No description provided for @speechPaymentError.
  ///
  /// In en, this message translates to:
  /// **'Insufficient balance for speech. Top up or switch accounts.'**
  String get speechPaymentError;

  /// No description provided for @speechRateLimitError.
  ///
  /// In en, this message translates to:
  /// **'Too many speech requests. Try again later.'**
  String get speechRateLimitError;

  /// No description provided for @speechUnavailableError.
  ///
  /// In en, this message translates to:
  /// **'Speech is unavailable for the selected account.'**
  String get speechUnavailableError;

  /// No description provided for @speechNetworkError.
  ///
  /// In en, this message translates to:
  /// **'Speech request failed. Check your connection or try again later.'**
  String get speechNetworkError;

  /// No description provided for @resourceProject.
  ///
  /// In en, this message translates to:
  /// **'Project'**
  String get resourceProject;

  /// No description provided for @resourceUser.
  ///
  /// In en, this message translates to:
  /// **'User'**
  String get resourceUser;

  /// No description provided for @resourceExternal.
  ///
  /// In en, this message translates to:
  /// **'External'**
  String get resourceExternal;

  /// No description provided for @resourceHost.
  ///
  /// In en, this message translates to:
  /// **'Host'**
  String get resourceHost;

  /// No description provided for @resourceRemote.
  ///
  /// In en, this message translates to:
  /// **'Remote'**
  String get resourceRemote;

  /// No description provided for @mcpAdd.
  ///
  /// In en, this message translates to:
  /// **'Add server'**
  String get mcpAdd;

  /// No description provided for @mcpSearch.
  ///
  /// In en, this message translates to:
  /// **'Search servers'**
  String get mcpSearch;

  /// No description provided for @mcpNoResults.
  ///
  /// In en, this message translates to:
  /// **'No matching servers'**
  String get mcpNoResults;

  /// No description provided for @mcpHost.
  ///
  /// In en, this message translates to:
  /// **'This computer'**
  String get mcpHost;

  /// No description provided for @mcpLocal.
  ///
  /// In en, this message translates to:
  /// **'Local command'**
  String get mcpLocal;

  /// No description provided for @mcpRemote.
  ///
  /// In en, this message translates to:
  /// **'HTTP address'**
  String get mcpRemote;

  /// No description provided for @mcpBuiltin.
  ///
  /// In en, this message translates to:
  /// **'Built-in'**
  String get mcpBuiltin;

  /// No description provided for @mcpCustom.
  ///
  /// In en, this message translates to:
  /// **'Custom'**
  String get mcpCustom;

  /// No description provided for @mcpOverride.
  ///
  /// In en, this message translates to:
  /// **'Override for SSH'**
  String get mcpOverride;

  /// No description provided for @mcpInherited.
  ///
  /// In en, this message translates to:
  /// **'From this computer'**
  String get mcpInherited;

  /// No description provided for @mcpRestore.
  ///
  /// In en, this message translates to:
  /// **'Restore inheritance'**
  String get mcpRestore;

  /// No description provided for @mcpDisableHere.
  ///
  /// In en, this message translates to:
  /// **'Disable here'**
  String get mcpDisableHere;

  /// No description provided for @mcpDisabledHere.
  ///
  /// In en, this message translates to:
  /// **'Disabled here'**
  String get mcpDisabledHere;

  /// No description provided for @mcpDelete.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get mcpDelete;

  /// No description provided for @mcpDeleteTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete this MCP configuration?'**
  String get mcpDeleteTitle;

  /// No description provided for @mcpRestoreTitle.
  ///
  /// In en, this message translates to:
  /// **'Remove the override and use this computer’s configuration?'**
  String get mcpRestoreTitle;

  /// No description provided for @mcpEdit.
  ///
  /// In en, this message translates to:
  /// **'Edit server'**
  String get mcpEdit;

  /// No description provided for @mcpForm.
  ///
  /// In en, this message translates to:
  /// **'Form'**
  String get mcpForm;

  /// No description provided for @mcpId.
  ///
  /// In en, this message translates to:
  /// **'Server ID'**
  String get mcpId;

  /// No description provided for @mcpCommand.
  ///
  /// In en, this message translates to:
  /// **'Command or executable path'**
  String get mcpCommand;

  /// No description provided for @mcpArgs.
  ///
  /// In en, this message translates to:
  /// **'Arguments, one per line'**
  String get mcpArgs;

  /// No description provided for @mcpAdvanced.
  ///
  /// In en, this message translates to:
  /// **'Advanced'**
  String get mcpAdvanced;

  /// No description provided for @mcpEnv.
  ///
  /// In en, this message translates to:
  /// **'Environment variables, one NAME=value per line'**
  String get mcpEnv;

  /// No description provided for @mcpHeaders.
  ///
  /// In en, this message translates to:
  /// **'Headers, one Name=value per line'**
  String get mcpHeaders;

  /// No description provided for @mcpToken.
  ///
  /// In en, this message translates to:
  /// **'Token environment variable'**
  String get mcpToken;

  /// No description provided for @mcpCwd.
  ///
  /// In en, this message translates to:
  /// **'Working directory'**
  String get mcpCwd;

  /// No description provided for @mcpStartup.
  ///
  /// In en, this message translates to:
  /// **'Startup mode'**
  String get mcpStartup;

  /// No description provided for @mcpStartupTimeout.
  ///
  /// In en, this message translates to:
  /// **'Startup timeout (s)'**
  String get mcpStartupTimeout;

  /// No description provided for @mcpToolTimeout.
  ///
  /// In en, this message translates to:
  /// **'Tool timeout (s)'**
  String get mcpToolTimeout;

  /// No description provided for @mcpAllow.
  ///
  /// In en, this message translates to:
  /// **'Allowed tools, one per line'**
  String get mcpAllow;

  /// No description provided for @mcpLimit.
  ///
  /// In en, this message translates to:
  /// **'Only allow listed tools'**
  String get mcpLimit;

  /// No description provided for @mcpBlock.
  ///
  /// In en, this message translates to:
  /// **'Blocked tools, one per line'**
  String get mcpBlock;

  /// No description provided for @mcpRequired.
  ///
  /// In en, this message translates to:
  /// **'Require at session startup'**
  String get mcpRequired;

  /// No description provided for @mcpEnable.
  ///
  /// In en, this message translates to:
  /// **'Enable server'**
  String get mcpEnable;

  /// No description provided for @mcpInvalidPair.
  ///
  /// In en, this message translates to:
  /// **'Use a different name for each Name=value pair.'**
  String get mcpInvalidPair;

  /// No description provided for @mcpInvalidNumber.
  ///
  /// In en, this message translates to:
  /// **'Enter a positive whole number.'**
  String get mcpInvalidNumber;

  /// No description provided for @mcpComputer.
  ///
  /// In en, this message translates to:
  /// **'Computer Use'**
  String get mcpComputer;

  /// No description provided for @mcpComputerDetail.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek Harness can inspect apps and control the keyboard and pointer. You choose what to allow when prompted.'**
  String get mcpComputerDetail;

  /// No description provided for @mcpComputerHint.
  ///
  /// In en, this message translates to:
  /// **'Install DeepSeek Harness on Windows or macOS.'**
  String get mcpComputerHint;

  /// No description provided for @mcpUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Requires Windows or macOS'**
  String get mcpUnsupported;

  /// No description provided for @mcpNotFound.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek Harness not found'**
  String get mcpNotFound;

  /// No description provided for @mcpDetect.
  ///
  /// In en, this message translates to:
  /// **'Detect again'**
  String get mcpDetect;

  /// No description provided for @mcpDetecting.
  ///
  /// In en, this message translates to:
  /// **'Checking DeepSeek Harness…'**
  String get mcpDetecting;

  /// No description provided for @mcpChoose.
  ///
  /// In en, this message translates to:
  /// **'Choose dsh…'**
  String get mcpChoose;

  /// No description provided for @mcpMissing.
  ///
  /// In en, this message translates to:
  /// **'Setup needed'**
  String get mcpMissing;

  /// No description provided for @mcpZhipuAccountRequired.
  ///
  /// In en, this message translates to:
  /// **'Requires an enabled Zhipu Coding Plan account'**
  String get mcpZhipuAccountRequired;

  /// No description provided for @mcpInvalid.
  ///
  /// In en, this message translates to:
  /// **'Invalid configuration'**
  String get mcpInvalid;

  /// No description provided for @mcpRepair.
  ///
  /// In en, this message translates to:
  /// **'Repair'**
  String get mcpRepair;

  /// No description provided for @mcpMore.
  ///
  /// In en, this message translates to:
  /// **'More actions'**
  String get mcpMore;

  /// No description provided for @mcpFailed.
  ///
  /// In en, this message translates to:
  /// **'Connection failed'**
  String get mcpFailed;

  /// No description provided for @networkDrive.
  ///
  /// In en, this message translates to:
  /// **'Network drive'**
  String get networkDrive;

  /// No description provided for @mountNetworkDrive.
  ///
  /// In en, this message translates to:
  /// **'Map read-only network drive'**
  String get mountNetworkDrive;

  /// No description provided for @unmountNetworkDrive.
  ///
  /// In en, this message translates to:
  /// **'Disconnect network drive'**
  String get unmountNetworkDrive;

  /// No description provided for @copyNetworkPath.
  ///
  /// In en, this message translates to:
  /// **'Copy local path'**
  String get copyNetworkPath;

  /// No description provided for @networkDriveEnabled.
  ///
  /// In en, this message translates to:
  /// **'Allow read-only drives for SSH workspaces'**
  String get networkDriveEnabled;

  /// No description provided for @openExternalDocument.
  ///
  /// In en, this message translates to:
  /// **'Open with default app'**
  String get openExternalDocument;

  /// No description provided for @openIndependentCopy.
  ///
  /// In en, this message translates to:
  /// **'Open a local copy'**
  String get openIndependentCopy;

  /// No description provided for @openedIndependentCopy.
  ///
  /// In en, this message translates to:
  /// **'Opened a local copy. Changes won\'t sync to the remote file.'**
  String get openedIndependentCopy;

  /// No description provided for @driveUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Mount failed. Check Rclone and WinFsp or FUSE.'**
  String get driveUnsupported;

  /// No description provided for @openNetworkFolder.
  ///
  /// In en, this message translates to:
  /// **'Open in file manager'**
  String get openNetworkFolder;

  /// No description provided for @workspaceLinkFailure.
  ///
  /// In en, this message translates to:
  /// **'Could not open workspace file'**
  String get workspaceLinkFailure;

  /// No description provided for @workspaceUnavailableImage.
  ///
  /// In en, this message translates to:
  /// **'Could not load image'**
  String get workspaceUnavailableImage;

  /// No description provided for @composerSpeed.
  ///
  /// In en, this message translates to:
  /// **'Speed'**
  String get composerSpeed;

  /// No description provided for @composerSpeedStandard.
  ///
  /// In en, this message translates to:
  /// **'Standard'**
  String get composerSpeedStandard;

  /// No description provided for @acpConnectionReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Reconnecting'**
  String get acpConnectionReconnecting;

  /// No description provided for @studioFailureConversationResyncRequired.
  ///
  /// In en, this message translates to:
  /// **'Conversation content needs to be synchronized again. Please retry.'**
  String get studioFailureConversationResyncRequired;

  /// No description provided for @conversationDirectoryUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Session information is unavailable. Please retry.'**
  String get conversationDirectoryUnavailable;

  /// No description provided for @acpHistoryButton.
  ///
  /// In en, this message translates to:
  /// **'External sessions'**
  String get acpHistoryButton;

  /// No description provided for @acpHistoryOpenPanel.
  ///
  /// In en, this message translates to:
  /// **'View external sessions'**
  String get acpHistoryOpenPanel;

  /// No description provided for @acpHistoryNoOwner.
  ///
  /// In en, this message translates to:
  /// **'No active ACP session'**
  String get acpHistoryNoOwner;

  /// No description provided for @acpHistoryOwnerLoading.
  ///
  /// In en, this message translates to:
  /// **'Opening ACP session'**
  String get acpHistoryOwnerLoading;

  /// No description provided for @acpHistoryUnknownCapability.
  ///
  /// In en, this message translates to:
  /// **'The ACP service capability is not known yet'**
  String get acpHistoryUnknownCapability;

  /// No description provided for @acpHistoryUnsupported.
  ///
  /// In en, this message translates to:
  /// **'This ACP service cannot list sessions'**
  String get acpHistoryUnsupported;

  /// No description provided for @acpHistoryNotReady.
  ///
  /// In en, this message translates to:
  /// **'ACP session is not ready'**
  String get acpHistoryNotReady;

  /// No description provided for @acpHistoryTitle.
  ///
  /// In en, this message translates to:
  /// **'External ACP sessions'**
  String get acpHistoryTitle;

  /// No description provided for @acpHistoryClose.
  ///
  /// In en, this message translates to:
  /// **'Close'**
  String get acpHistoryClose;

  /// No description provided for @acpHistoryRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh'**
  String get acpHistoryRefresh;

  /// No description provided for @acpHistoryLoadMore.
  ///
  /// In en, this message translates to:
  /// **'Load more'**
  String get acpHistoryLoadMore;

  /// No description provided for @acpHistoryLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading sessions…'**
  String get acpHistoryLoading;

  /// No description provided for @acpHistoryEmpty.
  ///
  /// In en, this message translates to:
  /// **'No external sessions'**
  String get acpHistoryEmpty;

  /// No description provided for @acpHistoryActions.
  ///
  /// In en, this message translates to:
  /// **'Open options'**
  String get acpHistoryActions;

  /// No description provided for @acpHistoryLoad.
  ///
  /// In en, this message translates to:
  /// **'Load history'**
  String get acpHistoryLoad;

  /// No description provided for @acpHistoryResume.
  ///
  /// In en, this message translates to:
  /// **'Resume'**
  String get acpHistoryResume;

  /// No description provided for @acpHistoryResumeNote.
  ///
  /// In en, this message translates to:
  /// **'Resume does not replay history'**
  String get acpHistoryResumeNote;

  /// No description provided for @acpHistoryLoadNote.
  ///
  /// In en, this message translates to:
  /// **'Load replays history when supported by the peer'**
  String get acpHistoryLoadNote;

  /// No description provided for @acpHistoryUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This session cannot be opened with the available capabilities'**
  String get acpHistoryUnavailable;

  /// No description provided for @acpHistoryOpening.
  ///
  /// In en, this message translates to:
  /// **'Opening…'**
  String get acpHistoryOpening;

  /// No description provided for @acpHistoryOpened.
  ///
  /// In en, this message translates to:
  /// **'Opened'**
  String get acpHistoryOpened;

  /// No description provided for @acpHistoryUnknown.
  ///
  /// In en, this message translates to:
  /// **'The open result is unknown. Do not retry; check the conversation list.'**
  String get acpHistoryUnknown;

  /// No description provided for @acpHistoryListFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not read sessions'**
  String get acpHistoryListFailed;

  /// No description provided for @acpHistoryCwd.
  ///
  /// In en, this message translates to:
  /// **'cwd'**
  String get acpHistoryCwd;

  /// No description provided for @acpHistoryUpdated.
  ///
  /// In en, this message translates to:
  /// **'Updated'**
  String get acpHistoryUpdated;

  /// No description provided for @acpConversationNoServices.
  ///
  /// In en, this message translates to:
  /// **'No ACP services added'**
  String get acpConversationNoServices;

  /// No description provided for @acpConversationServiceDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get acpConversationServiceDisabled;

  /// No description provided for @acpConversationManageServices.
  ///
  /// In en, this message translates to:
  /// **'Manage ACP services'**
  String get acpConversationManageServices;

  /// No description provided for @accountsModelModalityCapabilities.
  ///
  /// In en, this message translates to:
  /// **'Input/output modalities and capabilities'**
  String get accountsModelModalityCapabilities;

  /// No description provided for @accountsModelContextThreshold.
  ///
  /// In en, this message translates to:
  /// **'Context and compaction threshold'**
  String get accountsModelContextThreshold;

  /// No description provided for @accountsModelProtocolOrigin.
  ///
  /// In en, this message translates to:
  /// **'Protocol and model origin'**
  String get accountsModelProtocolOrigin;

  /// No description provided for @accountsSupportedConnections.
  ///
  /// In en, this message translates to:
  /// **'Supported connections'**
  String get accountsSupportedConnections;

  /// No description provided for @accountsVisibleCount.
  ///
  /// In en, this message translates to:
  /// **'Showing {count} accounts'**
  String accountsVisibleCount(int count);

  /// No description provided for @accountsTemplateProtocol.
  ///
  /// In en, this message translates to:
  /// **'Protocol'**
  String get accountsTemplateProtocol;

  /// No description provided for @accountsTemplateDefaultEndpoint.
  ///
  /// In en, this message translates to:
  /// **'Default endpoint'**
  String get accountsTemplateDefaultEndpoint;

  /// No description provided for @accountsTemplateDefaultBilling.
  ///
  /// In en, this message translates to:
  /// **'Template default billing'**
  String get accountsTemplateDefaultBilling;

  /// No description provided for @accountsTemplateCapabilities.
  ///
  /// In en, this message translates to:
  /// **'Catalog and usage capabilities'**
  String get accountsTemplateCapabilities;

  /// No description provided for @accountsTemplateDiscoverySupported.
  ///
  /// In en, this message translates to:
  /// **'Online model catalog sync supported'**
  String get accountsTemplateDiscoverySupported;

  /// No description provided for @accountsTemplateDiscoveryUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Online model catalog sync not supported'**
  String get accountsTemplateDiscoveryUnsupported;

  /// No description provided for @accountsTemplateUsageSupported.
  ///
  /// In en, this message translates to:
  /// **'Usage queries supported'**
  String get accountsTemplateUsageSupported;

  /// No description provided for @accountsTemplateUsageUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Usage queries not supported'**
  String get accountsTemplateUsageUnsupported;

  /// No description provided for @accountsTemplateUsageUnknown.
  ///
  /// In en, this message translates to:
  /// **'Usage query capability not provided'**
  String get accountsTemplateUsageUnknown;

  /// No description provided for @accountsSetDefaultOnCreate.
  ///
  /// In en, this message translates to:
  /// **'Set as default model for new chats in Auto mode'**
  String get accountsSetDefaultOnCreate;

  /// No description provided for @accountsCreatedDefaultIncomplete.
  ///
  /// In en, this message translates to:
  /// **'Account created; setting the default did not complete'**
  String get accountsCreatedDefaultIncomplete;

  /// No description provided for @accountsUnconfirmedSaveDiscardWarning.
  ///
  /// In en, this message translates to:
  /// **'Save outcome is not confirmed. Discarding only clears local edits; it does not cancel the submitted save, and the saved state may still change.'**
  String get accountsUnconfirmedSaveDiscardWarning;

  /// No description provided for @accountsConnectionBillingTitle.
  ///
  /// In en, this message translates to:
  /// **'Connection, credentials & billing'**
  String get accountsConnectionBillingTitle;

  /// No description provided for @accountsTemplatesHint.
  ///
  /// In en, this message translates to:
  /// **'Search for a template, then review its connection settings. Changing templates is handled before replacing your edits.'**
  String get accountsTemplatesHint;

  /// No description provided for @accountsTemplateNativeGroup.
  ///
  /// In en, this message translates to:
  /// **'Model APIs'**
  String get accountsTemplateNativeGroup;

  /// No description provided for @accountsTemplateAcpGroup.
  ///
  /// In en, this message translates to:
  /// **'Managed integrations'**
  String get accountsTemplateAcpGroup;

  /// No description provided for @accountsBackToAccount.
  ///
  /// In en, this message translates to:
  /// **'Back to {accountName}'**
  String accountsBackToAccount(String accountName);

  /// No description provided for @accountsStateStale.
  ///
  /// In en, this message translates to:
  /// **'The connection changed. Showing previous data until the current account is observed. Your input is kept.'**
  String get accountsStateStale;

  /// No description provided for @accountsSavePending.
  ///
  /// In en, this message translates to:
  /// **'The change was accepted. Waiting for this account to be observed and saved.'**
  String get accountsSavePending;

  /// No description provided for @accountsUnknownSaveOutcome.
  ///
  /// In en, this message translates to:
  /// **'The save result is unknown. Your input is kept; do not submit a replacement request blindly.'**
  String get accountsUnknownSaveOutcome;

  /// No description provided for @accountsRequiredField.
  ///
  /// In en, this message translates to:
  /// **'Enter a non-empty value.'**
  String get accountsRequiredField;

  /// No description provided for @accountsDuplicateModel.
  ///
  /// In en, this message translates to:
  /// **'Each manual model must have a unique ID.'**
  String get accountsDuplicateModel;

  /// No description provided for @accountsOutputBudget.
  ///
  /// In en, this message translates to:
  /// **'The output budget must not exceed the context window.'**
  String get accountsOutputBudget;

  /// No description provided for @accountsOutputModalities.
  ///
  /// In en, this message translates to:
  /// **'Output modalities'**
  String get accountsOutputModalities;

  /// No description provided for @accountsSavedConnectionFailed.
  ///
  /// In en, this message translates to:
  /// **'The account was saved, but the connection request failed.'**
  String get accountsSavedConnectionFailed;

  /// No description provided for @accountsTargetMissing.
  ///
  /// In en, this message translates to:
  /// **'This account no longer exists.'**
  String get accountsTargetMissing;

  /// No description provided for @accountsStatusColumn.
  ///
  /// In en, this message translates to:
  /// **'Billing & status'**
  String get accountsStatusColumn;

  /// No description provided for @accountsBalanceColumn.
  ///
  /// In en, this message translates to:
  /// **'Balance & quota'**
  String get accountsBalanceColumn;

  /// No description provided for @accountsSettingsSection.
  ///
  /// In en, this message translates to:
  /// **'Account settings'**
  String get accountsSettingsSection;

  /// No description provided for @accountsAdvancedSection.
  ///
  /// In en, this message translates to:
  /// **'Advanced information'**
  String get accountsAdvancedSection;

  /// No description provided for @accountsSyncModels.
  ///
  /// In en, this message translates to:
  /// **'Sync models'**
  String get accountsSyncModels;

  /// No description provided for @accountsSyncUnsupported.
  ///
  /// In en, this message translates to:
  /// **'This account does not support model discovery.'**
  String get accountsSyncUnsupported;

  /// No description provided for @accountsSyncingModels.
  ///
  /// In en, this message translates to:
  /// **'Syncing models…'**
  String get accountsSyncingModels;

  /// No description provided for @accountsQueryIdle.
  ///
  /// In en, this message translates to:
  /// **'Usage has not been checked yet.'**
  String get accountsQueryIdle;

  /// No description provided for @accountsQueryUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Usage queries are not supported by this account.'**
  String get accountsQueryUnsupported;

  /// No description provided for @accountsQueryFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not refresh usage.'**
  String get accountsQueryFailed;

  /// No description provided for @accountsQueryConfigurationFailed.
  ///
  /// In en, this message translates to:
  /// **'Check the account settings and credentials.'**
  String get accountsQueryConfigurationFailed;

  /// No description provided for @accountsUsageLastGood.
  ///
  /// In en, this message translates to:
  /// **'Showing the last successful data.'**
  String get accountsUsageLastGood;

  /// No description provided for @accountsLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading accounts…'**
  String get accountsLoading;

  /// No description provided for @accountsRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get accountsRetry;

  /// No description provided for @accountsAutomatic.
  ///
  /// In en, this message translates to:
  /// **'Automatic'**
  String get accountsAutomatic;

  /// No description provided for @accountsOverride.
  ///
  /// In en, this message translates to:
  /// **'Override'**
  String get accountsOverride;

  /// No description provided for @accountsSource.
  ///
  /// In en, this message translates to:
  /// **'Source'**
  String get accountsSource;

  /// No description provided for @accountsVerifySignIn.
  ///
  /// In en, this message translates to:
  /// **'Verify sign-in'**
  String get accountsVerifySignIn;

  /// No description provided for @accountsLowQuota.
  ///
  /// In en, this message translates to:
  /// **'Low remaining quota'**
  String get accountsLowQuota;

  /// No description provided for @accountsRemaining.
  ///
  /// In en, this message translates to:
  /// **'Remaining'**
  String get accountsRemaining;

  /// No description provided for @accountsPriceTiers.
  ///
  /// In en, this message translates to:
  /// **'Tiered prices'**
  String get accountsPriceTiers;

  /// No description provided for @accountsPerformance.
  ///
  /// In en, this message translates to:
  /// **'Performance samples'**
  String get accountsPerformance;

  /// No description provided for @accountsEvaluations.
  ///
  /// In en, this message translates to:
  /// **'Recent evaluations (up to 10)'**
  String get accountsEvaluations;

  /// No description provided for @accountsReadout.
  ///
  /// In en, this message translates to:
  /// **'Load performance & evaluations'**
  String get accountsReadout;

  /// No description provided for @accountsModelDetails.
  ///
  /// In en, this message translates to:
  /// **'Details & evaluations'**
  String get accountsModelDetails;

  /// No description provided for @accountsSpecsTab.
  ///
  /// In en, this message translates to:
  /// **'Specifications & performance'**
  String get accountsSpecsTab;

  /// No description provided for @accountsPriceMissing.
  ///
  /// In en, this message translates to:
  /// **'No verified tiered prices for this model.'**
  String get accountsPriceMissing;

  /// No description provided for @accountsPerformanceMissing.
  ///
  /// In en, this message translates to:
  /// **'No local performance samples yet.'**
  String get accountsPerformanceMissing;

  /// No description provided for @accountsEvaluationWindow.
  ///
  /// In en, this message translates to:
  /// **'Summary of the latest 10 evaluations only; unrated outcomes are excluded from score averages.'**
  String get accountsEvaluationWindow;

  /// No description provided for @accountsFilterAll.
  ///
  /// In en, this message translates to:
  /// **'All outcomes'**
  String get accountsFilterAll;

  /// No description provided for @accountsFilterCategory.
  ///
  /// In en, this message translates to:
  /// **'All categories'**
  String get accountsFilterCategory;

  /// No description provided for @accountsFilterScore.
  ///
  /// In en, this message translates to:
  /// **'Any quality score'**
  String get accountsFilterScore;

  /// No description provided for @accountsFilterEmpty.
  ///
  /// In en, this message translates to:
  /// **'No evaluations match these filters.'**
  String get accountsFilterEmpty;

  /// No description provided for @accountsSortNewest.
  ///
  /// In en, this message translates to:
  /// **'Newest first'**
  String get accountsSortNewest;

  /// No description provided for @accountsSortHighest.
  ///
  /// In en, this message translates to:
  /// **'Highest quality first'**
  String get accountsSortHighest;

  /// No description provided for @accountsSortLowest.
  ///
  /// In en, this message translates to:
  /// **'Lowest quality first'**
  String get accountsSortLowest;

  /// No description provided for @accountsCompactAdjusted.
  ///
  /// In en, this message translates to:
  /// **'The model applies a safety limit. Your requested value is preserved; the effective value below is authoritative.'**
  String get accountsCompactAdjusted;

  /// No description provided for @accountsConnection.
  ///
  /// In en, this message translates to:
  /// **'Connection'**
  String get accountsConnection;

  /// No description provided for @accountsHttp.
  ///
  /// In en, this message translates to:
  /// **'HTTP'**
  String get accountsHttp;

  /// No description provided for @accountsWebSocket.
  ///
  /// In en, this message translates to:
  /// **'WebSocket'**
  String get accountsWebSocket;

  /// No description provided for @accountsUnsavedTitle.
  ///
  /// In en, this message translates to:
  /// **'Save account changes?'**
  String get accountsUnsavedTitle;

  /// No description provided for @accountsUnsavedBody.
  ///
  /// In en, this message translates to:
  /// **'Save before leaving, discard your changes, or keep editing. If saving fails, your input stays here.'**
  String get accountsUnsavedBody;

  /// No description provided for @accountsDiscard.
  ///
  /// In en, this message translates to:
  /// **'Discard changes'**
  String get accountsDiscard;

  /// No description provided for @accountsKeepEditing.
  ///
  /// In en, this message translates to:
  /// **'Keep editing'**
  String get accountsKeepEditing;

  /// No description provided for @accountsDirty.
  ///
  /// In en, this message translates to:
  /// **'Unsaved changes'**
  String get accountsDirty;

  /// No description provided for @accountsTemplatePickerHint.
  ///
  /// In en, this message translates to:
  /// **'Choose a model API account or an official ACP integration.'**
  String get accountsTemplatePickerHint;

  /// No description provided for @accountsDeleteTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete this account?'**
  String get accountsDeleteTitle;

  /// No description provided for @accountsDeleteBody.
  ///
  /// In en, this message translates to:
  /// **'Only remove the selected account after checking references. History and bills are kept. Removing an ACP integration does not sign out the official program.'**
  String get accountsDeleteBody;

  /// No description provided for @accountsBack.
  ///
  /// In en, this message translates to:
  /// **'Back to accounts'**
  String get accountsBack;

  /// No description provided for @accountsClearSearch.
  ///
  /// In en, this message translates to:
  /// **'Clear search'**
  String get accountsClearSearch;

  /// No description provided for @accountsShowCredential.
  ///
  /// In en, this message translates to:
  /// **'Show credential'**
  String get accountsShowCredential;

  /// No description provided for @accountsHideCredential.
  ///
  /// In en, this message translates to:
  /// **'Hide credential'**
  String get accountsHideCredential;

  /// No description provided for @promptAccepted.
  ///
  /// In en, this message translates to:
  /// **'Accepted'**
  String get promptAccepted;

  /// No description provided for @composerSendAndContinue.
  ///
  /// In en, this message translates to:
  /// **'Send and continue'**
  String get composerSendAndContinue;

  /// No description provided for @appTitle.
  ///
  /// In en, this message translates to:
  /// **'anywork'**
  String get appTitle;

  /// No description provided for @trayShowWindow.
  ///
  /// In en, this message translates to:
  /// **'Show main window'**
  String get trayShowWindow;

  /// No description provided for @trayExit.
  ///
  /// In en, this message translates to:
  /// **'Exit'**
  String get trayExit;

  /// No description provided for @sidebarProjects.
  ///
  /// In en, this message translates to:
  /// **'Projects'**
  String get sidebarProjects;

  /// No description provided for @sidebarSessions.
  ///
  /// In en, this message translates to:
  /// **'Sessions'**
  String get sidebarSessions;

  /// No description provided for @sidebarLoadingMore.
  ///
  /// In en, this message translates to:
  /// **'Loading more sessions…'**
  String get sidebarLoadingMore;

  /// No description provided for @sidebarLoadError.
  ///
  /// In en, this message translates to:
  /// **'Failed to load more sessions'**
  String get sidebarLoadError;

  /// No description provided for @shutdownTitle.
  ///
  /// In en, this message translates to:
  /// **'Shutting down safely'**
  String get shutdownTitle;

  /// No description provided for @shutdownUpdateTitle.
  ///
  /// In en, this message translates to:
  /// **'Closing to install update {version}'**
  String shutdownUpdateTitle(String version);

  /// No description provided for @shutdownUpdateSaving.
  ///
  /// In en, this message translates to:
  /// **'Stopping chats and saving data…'**
  String get shutdownUpdateSaving;

  /// No description provided for @shutdownUpdateRestartHint.
  ///
  /// In en, this message translates to:
  /// **'The installer can finish the update after the app closes and then reopen it.'**
  String get shutdownUpdateRestartHint;

  /// No description provided for @shutdownUpdateHandoffFailed.
  ///
  /// In en, this message translates to:
  /// **'Couldn’t start the installer for version {version} ({reason}). Reopen the app and use Update to try again.'**
  String shutdownUpdateHandoffFailed(String version, String reason);

  /// No description provided for @shutdownUpdateHandoffUnknown.
  ///
  /// In en, this message translates to:
  /// **'The installation outcome for version {version} is unknown. Wait for the installer to finish, then check the installed version.'**
  String shutdownUpdateHandoffUnknown(String version);

  /// No description provided for @shutdownUpdateVersionUnknown.
  ///
  /// In en, this message translates to:
  /// **'unknown'**
  String get shutdownUpdateVersionUnknown;

  /// No description provided for @shutdownUpdateNotReady.
  ///
  /// In en, this message translates to:
  /// **'the verified update is no longer ready'**
  String get shutdownUpdateNotReady;

  /// No description provided for @shutdownUpdateHandoffTimedOut.
  ///
  /// In en, this message translates to:
  /// **'starting the installer timed out'**
  String get shutdownUpdateHandoffTimedOut;

  /// No description provided for @shutdownUpdateInstallerLaunchFailed.
  ///
  /// In en, this message translates to:
  /// **'the system could not start it'**
  String get shutdownUpdateInstallerLaunchFailed;

  /// No description provided for @shutdownUpdateInstallerWaiting.
  ///
  /// In en, this message translates to:
  /// **'The installer for version {version} has started and will wait for the app to close.'**
  String shutdownUpdateInstallerWaiting(String version);

  /// No description provided for @shutdownIncomplete.
  ///
  /// In en, this message translates to:
  /// **'The app could not finish shutting down cleanly.'**
  String get shutdownIncomplete;

  /// No description provided for @shutdownFinalizing.
  ///
  /// In en, this message translates to:
  /// **'Finishing up'**
  String get shutdownFinalizing;

  /// No description provided for @shutdownFinalizingHint.
  ///
  /// In en, this message translates to:
  /// **'Necessary diagnostics were recorded; the app will exit automatically.'**
  String get shutdownFinalizingHint;

  /// No description provided for @shutdownPhaseStoppingSubscriptions.
  ///
  /// In en, this message translates to:
  /// **'Stopping subscriptions'**
  String get shutdownPhaseStoppingSubscriptions;

  /// No description provided for @shutdownPhaseCancellingTurns.
  ///
  /// In en, this message translates to:
  /// **'Stopping active turns'**
  String get shutdownPhaseCancellingTurns;

  /// No description provided for @shutdownPhaseFlushingPersistence.
  ///
  /// In en, this message translates to:
  /// **'Saving sessions'**
  String get shutdownPhaseFlushingPersistence;

  /// No description provided for @shutdownPhaseStoppingAgents.
  ///
  /// In en, this message translates to:
  /// **'Stopping collaborative agents'**
  String get shutdownPhaseStoppingAgents;

  /// No description provided for @shutdownPhaseStoppingMcp.
  ///
  /// In en, this message translates to:
  /// **'Stopping MCP servers'**
  String get shutdownPhaseStoppingMcp;

  /// No description provided for @shutdownPhaseStoppingLsp.
  ///
  /// In en, this message translates to:
  /// **'Stopping language servers'**
  String get shutdownPhaseStoppingLsp;

  /// No description provided for @shutdownPhaseClosingStores.
  ///
  /// In en, this message translates to:
  /// **'Closing databases'**
  String get shutdownPhaseClosingStores;

  /// No description provided for @shutdownPhaseStopped.
  ///
  /// In en, this message translates to:
  /// **'Runtime stopped'**
  String get shutdownPhaseStopped;

  /// No description provided for @shutdownPendingCommits.
  ///
  /// In en, this message translates to:
  /// **'{count} commits pending'**
  String shutdownPendingCommits(int count);

  /// No description provided for @sidebarCloseProject.
  ///
  /// In en, this message translates to:
  /// **'Close project'**
  String get sidebarCloseProject;

  /// No description provided for @sidebarArchiveProjectConfirmTitle.
  ///
  /// In en, this message translates to:
  /// **'Archive project'**
  String get sidebarArchiveProjectConfirmTitle;

  /// No description provided for @sidebarArchiveProjectConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'Archiving “{project}” archives its sessions, discards the project draft, and cleans up managed session worktrees. Uncommitted or unintegrated content in those worktrees will be permanently lost. Continue?'**
  String sidebarArchiveProjectConfirmBody(String project);

  /// No description provided for @sidebarArchiveProjectConfirmAction.
  ///
  /// In en, this message translates to:
  /// **'Archive project'**
  String get sidebarArchiveProjectConfirmAction;

  /// No description provided for @sidebarArchiveSession.
  ///
  /// In en, this message translates to:
  /// **'Archive session'**
  String get sidebarArchiveSession;

  /// No description provided for @sidebarArchiveSessionFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not archive this session.'**
  String get sidebarArchiveSessionFailed;

  /// No description provided for @sidebarArchiveSessionBusy.
  ///
  /// In en, this message translates to:
  /// **'Could not archive this session. It may still be running.'**
  String get sidebarArchiveSessionBusy;

  /// No description provided for @sidebarArchiveSessionFailedReason.
  ///
  /// In en, this message translates to:
  /// **'Could not archive this session: {reason} (diagnostic ID: {correlationId})'**
  String sidebarArchiveSessionFailedReason(String reason, String correlationId);

  /// No description provided for @sidebarArchiveSessionConfirmTitle.
  ///
  /// In en, this message translates to:
  /// **'Archive session'**
  String get sidebarArchiveSessionConfirmTitle;

  /// No description provided for @sidebarArchiveSessionConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'Archiving stops this session and its child sessions, saves a snapshot of the current workspace, then removes the managed worktree and clears temporary files. Unarchiving rebuilds it and restores the snapshot. Conversation history and attachments are kept.'**
  String get sidebarArchiveSessionConfirmBody;

  /// No description provided for @sidebarArchiveSessionConfirmAction.
  ///
  /// In en, this message translates to:
  /// **'Archive'**
  String get sidebarArchiveSessionConfirmAction;

  /// No description provided for @sidebarArchiveSessionSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Archived “{title}”'**
  String sidebarArchiveSessionSucceeded(String title);

  /// No description provided for @sidebarArchiveSessionResultFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not archive “{title}”. {reason}'**
  String sidebarArchiveSessionResultFailed(String title, String reason);

  /// No description provided for @sidebarDeleteSession.
  ///
  /// In en, this message translates to:
  /// **'Delete session'**
  String get sidebarDeleteSession;

  /// No description provided for @sidebarDeleteSessionConfirmTitle.
  ///
  /// In en, this message translates to:
  /// **'Permanently delete “{title}” and all its child sessions?'**
  String sidebarDeleteSessionConfirmTitle(String title);

  /// No description provided for @sidebarDeleteSessionConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'This permanently deletes the tree’s chat history, attachments and resources, notes and plans, reports and evaluations, call statistics, temporary files, artifacts, the managed worktree, and its archive restore snapshot. This cannot be undone. The ordinary project directory is not affected.'**
  String get sidebarDeleteSessionConfirmBody;

  /// No description provided for @sidebarDeleteSessionConfirmAction.
  ///
  /// In en, this message translates to:
  /// **'Delete permanently'**
  String get sidebarDeleteSessionConfirmAction;

  /// No description provided for @sidebarDeleteSessionSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Deleted “{title}”'**
  String sidebarDeleteSessionSucceeded(String title);

  /// No description provided for @sidebarDeleteSessionResultFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not delete “{title}”. {reason}'**
  String sidebarDeleteSessionResultFailed(String title, String reason);

  /// No description provided for @sidebarRenameSession.
  ///
  /// In en, this message translates to:
  /// **'Rename session'**
  String get sidebarRenameSession;

  /// No description provided for @sidebarRenameSessionTitle.
  ///
  /// In en, this message translates to:
  /// **'Rename session'**
  String get sidebarRenameSessionTitle;

  /// No description provided for @sidebarRenameSessionInput.
  ///
  /// In en, this message translates to:
  /// **'Session title'**
  String get sidebarRenameSessionInput;

  /// No description provided for @sidebarRenameSessionEmpty.
  ///
  /// In en, this message translates to:
  /// **'Enter a session title.'**
  String get sidebarRenameSessionEmpty;

  /// No description provided for @sidebarRenameSessionTooLong.
  ///
  /// In en, this message translates to:
  /// **'Session titles can be at most 80 characters.'**
  String get sidebarRenameSessionTooLong;

  /// No description provided for @sidebarRenameSessionFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not rename this session.'**
  String get sidebarRenameSessionFailed;

  /// No description provided for @commonCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get commonCancel;

  /// No description provided for @commonSave.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get commonSave;

  /// No description provided for @sidebarNewSession.
  ///
  /// In en, this message translates to:
  /// **'New session'**
  String get sidebarNewSession;

  /// No description provided for @sidebarSessionWorktree.
  ///
  /// In en, this message translates to:
  /// **'Session worktree'**
  String get sidebarSessionWorktree;

  /// No description provided for @sidebarWorktreeIssue.
  ///
  /// In en, this message translates to:
  /// **'Worktree issue'**
  String get sidebarWorktreeIssue;

  /// No description provided for @sidebarArchiveWorktreeMissingConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'The worktree directory no longer exists, so archiving stops this session and its child sessions and clears temporary files without saving a workspace snapshot. Conversation history and attachments are kept.'**
  String get sidebarArchiveWorktreeMissingConfirmBody;

  /// No description provided for @composerWorktreeBaseTooltip.
  ///
  /// In en, this message translates to:
  /// **'Worktree base branch'**
  String get composerWorktreeBaseTooltip;

  /// No description provided for @composerWorktreeBaseDefault.
  ///
  /// In en, this message translates to:
  /// **'Default (current HEAD)'**
  String get composerWorktreeBaseDefault;

  /// No description provided for @composerWorktreeBaseSearch.
  ///
  /// In en, this message translates to:
  /// **'Search branches'**
  String get composerWorktreeBaseSearch;

  /// No description provided for @composerWorktreeBaseRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh branch list'**
  String get composerWorktreeBaseRefresh;

  /// No description provided for @composerWorktreeBaseUnborn.
  ///
  /// In en, this message translates to:
  /// **'The repository has no commits yet'**
  String get composerWorktreeBaseUnborn;

  /// No description provided for @worktreeStatusHeadTag.
  ///
  /// In en, this message translates to:
  /// **'HEAD'**
  String get worktreeStatusHeadTag;

  /// No description provided for @worktreeStatusDetached.
  ///
  /// In en, this message translates to:
  /// **'detached @ {commit}'**
  String worktreeStatusDetached(String commit);

  /// No description provided for @worktreeStatusChangedCount.
  ///
  /// In en, this message translates to:
  /// **'+{count}'**
  String worktreeStatusChangedCount(int count);

  /// No description provided for @worktreeStatusBaseline.
  ///
  /// In en, this message translates to:
  /// **'Base {ref} · {commit}'**
  String worktreeStatusBaseline(String ref, String commit);

  /// No description provided for @worktreeStatusMissing.
  ///
  /// In en, this message translates to:
  /// **'Worktree missing'**
  String get worktreeStatusMissing;

  /// No description provided for @worktreeStatusAnomaly.
  ///
  /// In en, this message translates to:
  /// **'Worktree issue'**
  String get worktreeStatusAnomaly;

  /// No description provided for @worktreeStatusMigrationPending.
  ///
  /// In en, this message translates to:
  /// **'Migration pending'**
  String get worktreeStatusMigrationPending;

  /// No description provided for @worktreeStatusCreateBranch.
  ///
  /// In en, this message translates to:
  /// **'Create branch here…'**
  String get worktreeStatusCreateBranch;

  /// No description provided for @worktreeStatusRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh status'**
  String get worktreeStatusRefresh;

  /// No description provided for @worktreeStatusCopyPath.
  ///
  /// In en, this message translates to:
  /// **'Copy worktree path'**
  String get worktreeStatusCopyPath;

  /// No description provided for @worktreeStatusCopyOriginalPath.
  ///
  /// In en, this message translates to:
  /// **'Copy original path'**
  String get worktreeStatusCopyOriginalPath;

  /// No description provided for @worktreeStatusRecreate.
  ///
  /// In en, this message translates to:
  /// **'Recreate worktree'**
  String get worktreeStatusRecreate;

  /// No description provided for @worktreeStatusRetryMigration.
  ///
  /// In en, this message translates to:
  /// **'Retry worktree migration'**
  String get worktreeStatusRetryMigration;

  /// No description provided for @worktreeStatusRecreated.
  ///
  /// In en, this message translates to:
  /// **'Worktree recreated'**
  String get worktreeStatusRecreated;

  /// No description provided for @worktreeStatusMigrationRetried.
  ///
  /// In en, this message translates to:
  /// **'Worktree migration completed'**
  String get worktreeStatusMigrationRetried;

  /// No description provided for @worktreeStatusPathCopied.
  ///
  /// In en, this message translates to:
  /// **'Worktree path copied'**
  String get worktreeStatusPathCopied;

  /// No description provided for @worktreeCreateBranchTitle.
  ///
  /// In en, this message translates to:
  /// **'Create branch here'**
  String get worktreeCreateBranchTitle;

  /// No description provided for @worktreeCreateBranchHint.
  ///
  /// In en, this message translates to:
  /// **'feat/my-branch'**
  String get worktreeCreateBranchHint;

  /// No description provided for @worktreeCreateBranchConfirm.
  ///
  /// In en, this message translates to:
  /// **'Create'**
  String get worktreeCreateBranchConfirm;

  /// No description provided for @worktreeCreateBranchEmpty.
  ///
  /// In en, this message translates to:
  /// **'Branch name cannot be empty.'**
  String get worktreeCreateBranchEmpty;

  /// No description provided for @worktreeCreateBranchInvalid.
  ///
  /// In en, this message translates to:
  /// **'Branch name cannot contain spaces.'**
  String get worktreeCreateBranchInvalid;

  /// No description provided for @worktreeCreateBranchSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Created branch {name}'**
  String worktreeCreateBranchSucceeded(String name);

  /// No description provided for @missingWorktreeTitle.
  ///
  /// In en, this message translates to:
  /// **'The worktree directory no longer exists'**
  String get missingWorktreeTitle;

  /// No description provided for @missingWorktreeSnapshotTag.
  ///
  /// In en, this message translates to:
  /// **'Restore snapshot available'**
  String get missingWorktreeSnapshotTag;

  /// No description provided for @missingWorktreeArchive.
  ///
  /// In en, this message translates to:
  /// **'Archive session'**
  String get missingWorktreeArchive;

  /// No description provided for @missingWorktreeRecreate.
  ///
  /// In en, this message translates to:
  /// **'Recreate worktree'**
  String get missingWorktreeRecreate;

  /// No description provided for @missingWorktreeComposerBlocked.
  ///
  /// In en, this message translates to:
  /// **'The worktree is missing; recreate it before sending'**
  String get missingWorktreeComposerBlocked;

  /// No description provided for @sidebarOpenProject.
  ///
  /// In en, this message translates to:
  /// **'Open project'**
  String get sidebarOpenProject;

  /// No description provided for @sidebarSettings.
  ///
  /// In en, this message translates to:
  /// **'Settings'**
  String get sidebarSettings;

  /// No description provided for @sidebarUpdateNow.
  ///
  /// In en, this message translates to:
  /// **'Update'**
  String get sidebarUpdateNow;

  /// No description provided for @runtimeFatalTitle.
  ///
  /// In en, this message translates to:
  /// **'anywork could not start'**
  String get runtimeFatalTitle;

  /// No description provided for @runtimeFatalRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get runtimeFatalRetry;

  /// No description provided for @persistenceDegraded.
  ///
  /// In en, this message translates to:
  /// **'Saving is temporarily unavailable. {count} in-memory update(s) are waiting; you can continue the conversation.'**
  String persistenceDegraded(int count);

  /// No description provided for @persistenceRecovering.
  ///
  /// In en, this message translates to:
  /// **'Saving has recovered and is flushing {count} pending update(s). You can continue the conversation.'**
  String persistenceRecovering(int count);

  /// No description provided for @persistenceBlocked.
  ///
  /// In en, this message translates to:
  /// **'Saving is blocked with {count} pending update(s) and needs attention.'**
  String persistenceBlocked(int count);

  /// No description provided for @persistenceExecutionPaused.
  ///
  /// In en, this message translates to:
  /// **'Saving failed; execution is paused.'**
  String get persistenceExecutionPaused;

  /// No description provided for @persistenceNewWorkPaused.
  ///
  /// In en, this message translates to:
  /// **'Saving failed; new work is paused while in-flight work winds down.'**
  String get persistenceNewWorkPaused;

  /// No description provided for @persistenceRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry saving'**
  String get persistenceRetry;

  /// No description provided for @threadUnopenedTitle.
  ///
  /// In en, this message translates to:
  /// **'Session not opened yet'**
  String get threadUnopenedTitle;

  /// No description provided for @threadUnopenedBody.
  ///
  /// In en, this message translates to:
  /// **'This session is only selected. Open it to load its current state and history; nothing resumes until you send a message.'**
  String get threadUnopenedBody;

  /// No description provided for @threadOpenAction.
  ///
  /// In en, this message translates to:
  /// **'Open session'**
  String get threadOpenAction;

  /// No description provided for @timelineMemberEarlierStages.
  ///
  /// In en, this message translates to:
  /// **'Earlier recorded stages'**
  String get timelineMemberEarlierStages;

  /// No description provided for @timelineMemberData.
  ///
  /// In en, this message translates to:
  /// **'Structured data'**
  String get timelineMemberData;

  /// No description provided for @timelineMemberContentDirectory.
  ///
  /// In en, this message translates to:
  /// **'Content directory'**
  String get timelineMemberContentDirectory;

  /// No description provided for @timelineItemBodyLoad.
  ///
  /// In en, this message translates to:
  /// **'Load full content'**
  String get timelineItemBodyLoad;

  /// No description provided for @timelineItemBodyLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading full content…'**
  String get timelineItemBodyLoading;

  /// No description provided for @timelineItemBodyPending.
  ///
  /// In en, this message translates to:
  /// **'Full content is not durable yet; retry shortly.'**
  String get timelineItemBodyPending;

  /// No description provided for @timelineItemBodyRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get timelineItemBodyRetry;

  /// No description provided for @timelineItemBodyUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Full content is unavailable from this data source.'**
  String get timelineItemBodyUnavailable;

  /// No description provided for @persistenceQueueTitle.
  ///
  /// In en, this message translates to:
  /// **'Persistence diagnostics'**
  String get persistenceQueueTitle;

  /// No description provided for @persistenceQueueUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Queue pressure is unavailable from this data source.'**
  String get persistenceQueueUnavailable;

  /// No description provided for @persistenceQueuePending.
  ///
  /// In en, this message translates to:
  /// **'Queued: {operations} operation(s), {bytes} byte(s)'**
  String persistenceQueuePending(int operations, int bytes);

  /// No description provided for @persistenceQueueInFlight.
  ///
  /// In en, this message translates to:
  /// **'Writing: {bytes} byte(s)'**
  String persistenceQueueInFlight(int bytes);

  /// No description provided for @persistenceQueueOldestAge.
  ///
  /// In en, this message translates to:
  /// **'Oldest unsaved: {millis} ms'**
  String persistenceQueueOldestAge(int millis);

  /// No description provided for @persistenceQueueError.
  ///
  /// In en, this message translates to:
  /// **'Last error: {message}'**
  String persistenceQueueError(String message);

  /// No description provided for @persistenceQueueRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh diagnostics'**
  String get persistenceQueueRefresh;

  /// No description provided for @persistenceQueueShowDetails.
  ///
  /// In en, this message translates to:
  /// **'Show diagnostics'**
  String get persistenceQueueShowDetails;

  /// No description provided for @persistenceQueueHideDetails.
  ///
  /// In en, this message translates to:
  /// **'Hide diagnostics'**
  String get persistenceQueueHideDetails;

  /// No description provided for @persistenceHistoryPaused.
  ///
  /// In en, this message translates to:
  /// **'Session history saving is paused'**
  String get persistenceHistoryPaused;

  /// No description provided for @persistenceHistoryWriteFailed.
  ///
  /// In en, this message translates to:
  /// **'History save failed'**
  String get persistenceHistoryWriteFailed;

  /// No description provided for @persistenceHistoryRetrySave.
  ///
  /// In en, this message translates to:
  /// **'Retry saving'**
  String get persistenceHistoryRetrySave;

  /// No description provided for @persistenceHistoryResume.
  ///
  /// In en, this message translates to:
  /// **'Resume execution'**
  String get persistenceHistoryResume;

  /// No description provided for @persistenceHistoryResumeHint.
  ///
  /// In en, this message translates to:
  /// **'Retry saving to enable resume'**
  String get persistenceHistoryResumeHint;

  /// No description provided for @persistenceStatisticsGap.
  ///
  /// In en, this message translates to:
  /// **'Call statistics are incomplete; missing usage is unknown, not zero.'**
  String get persistenceStatisticsGap;

  /// No description provided for @recoveryGlobalWarning.
  ///
  /// In en, this message translates to:
  /// **'{count} recovery issue(s) need attention'**
  String recoveryGlobalWarning(int count);

  /// No description provided for @recoveryArchiveNotice.
  ///
  /// In en, this message translates to:
  /// **'Migration could not continue. Previous data was archived and anywork started with default settings. Archive:'**
  String get recoveryArchiveNotice;

  /// No description provided for @recoveryArchiveDismiss.
  ///
  /// In en, this message translates to:
  /// **'Dismiss archive notice'**
  String get recoveryArchiveDismiss;

  /// No description provided for @sidebarNew.
  ///
  /// In en, this message translates to:
  /// **'New'**
  String get sidebarNew;

  /// No description provided for @sidebarOpen.
  ///
  /// In en, this message translates to:
  /// **'Open'**
  String get sidebarOpen;

  /// No description provided for @shellNoSession.
  ///
  /// In en, this message translates to:
  /// **'New session'**
  String get shellNoSession;

  /// No description provided for @startPageWelcome.
  ///
  /// In en, this message translates to:
  /// **'What can I help you build?'**
  String get startPageWelcome;

  /// No description provided for @preparationTitle.
  ///
  /// In en, this message translates to:
  /// **'Preparing your session'**
  String get preparationTitle;

  /// No description provided for @preparationSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Your request will start once the workspace is ready.'**
  String get preparationSubtitle;

  /// No description provided for @preparationFailedTitle.
  ///
  /// In en, this message translates to:
  /// **'Environment setup incomplete'**
  String get preparationFailedTitle;

  /// No description provided for @preparationRetainedBody.
  ///
  /// In en, this message translates to:
  /// **'Your prompt and attachments are kept in this submission. Retrying uses its original settings and does not change your current draft.'**
  String get preparationRetainedBody;

  /// No description provided for @preparationUnknownTitle.
  ///
  /// In en, this message translates to:
  /// **'Creation outcome unconfirmed'**
  String get preparationUnknownTitle;

  /// No description provided for @preparationUnknownBody.
  ///
  /// In en, this message translates to:
  /// **'The connection ended before session creation was confirmed. Do not send again.'**
  String get preparationUnknownBody;

  /// No description provided for @preparationCheckProject.
  ///
  /// In en, this message translates to:
  /// **'Check project'**
  String get preparationCheckProject;

  /// No description provided for @preparationWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Prepare workspace'**
  String get preparationWorkspace;

  /// No description provided for @preparationInitializeSession.
  ///
  /// In en, this message translates to:
  /// **'Initialize session'**
  String get preparationInitializeSession;

  /// No description provided for @preparationSubmitPrompt.
  ///
  /// In en, this message translates to:
  /// **'Submit request'**
  String get preparationSubmitPrompt;

  /// No description provided for @preparationWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting to begin…'**
  String get preparationWaiting;

  /// No description provided for @preparationCheckingProject.
  ///
  /// In en, this message translates to:
  /// **'Checking the project and session configuration…'**
  String get preparationCheckingProject;

  /// No description provided for @preparationPreparingWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Preparing the session workspace…'**
  String get preparationPreparingWorkspace;

  /// No description provided for @preparationResolvingRepository.
  ///
  /// In en, this message translates to:
  /// **'Checking the Git repository and base commit…'**
  String get preparationResolvingRepository;

  /// No description provided for @preparationCreatingWorktree.
  ///
  /// In en, this message translates to:
  /// **'Creating the worktree and checking out files…'**
  String get preparationCreatingWorktree;

  /// No description provided for @preparationInitializingSession.
  ///
  /// In en, this message translates to:
  /// **'Initializing the session environment…'**
  String get preparationInitializingSession;

  /// No description provided for @preparationSubmittingPrompt.
  ///
  /// In en, this message translates to:
  /// **'Submitting your first request…'**
  String get preparationSubmittingPrompt;

  /// No description provided for @preparationMoreDetails.
  ///
  /// In en, this message translates to:
  /// **'More details'**
  String get preparationMoreDetails;

  /// No description provided for @preparationProjectLabel.
  ///
  /// In en, this message translates to:
  /// **'Project'**
  String get preparationProjectLabel;

  /// No description provided for @preparationRemoteLabel.
  ///
  /// In en, this message translates to:
  /// **'Remote host'**
  String get preparationRemoteLabel;

  /// No description provided for @preparationPathLabel.
  ///
  /// In en, this message translates to:
  /// **'Workspace path'**
  String get preparationPathLabel;

  /// No description provided for @preparationBranchLabel.
  ///
  /// In en, this message translates to:
  /// **'Worktree branch'**
  String get preparationBranchLabel;

  /// No description provided for @preparationDiagnosticLabel.
  ///
  /// In en, this message translates to:
  /// **'Diagnostic ID'**
  String get preparationDiagnosticLabel;

  /// No description provided for @preparationStepComplete.
  ///
  /// In en, this message translates to:
  /// **'Complete'**
  String get preparationStepComplete;

  /// No description provided for @preparationStepPending.
  ///
  /// In en, this message translates to:
  /// **'Pending'**
  String get preparationStepPending;

  /// No description provided for @preparationStepRunning.
  ///
  /// In en, this message translates to:
  /// **'In progress'**
  String get preparationStepRunning;

  /// No description provided for @preparationStepFailed.
  ///
  /// In en, this message translates to:
  /// **'Incomplete'**
  String get preparationStepFailed;

  /// No description provided for @startPageProject.
  ///
  /// In en, this message translates to:
  /// **'Working in {project}'**
  String startPageProject(String project);

  /// No description provided for @startPageStandaloneBody.
  ///
  /// In en, this message translates to:
  /// **'No project needed. Files are saved in your Documents/anywork folder.'**
  String get startPageStandaloneBody;

  /// No description provided for @startPageOpenProjectTitle.
  ///
  /// In en, this message translates to:
  /// **'Open a project to get started'**
  String get startPageOpenProjectTitle;

  /// No description provided for @startPageOpenProjectBody.
  ///
  /// In en, this message translates to:
  /// **'Choose a project from the sidebar before sending your first message.'**
  String get startPageOpenProjectBody;

  /// No description provided for @shellSessionUpdated.
  ///
  /// In en, this message translates to:
  /// **'{mode} · updated {time}'**
  String shellSessionUpdated(String mode, String time);

  /// No description provided for @settingsScopeGlobal.
  ///
  /// In en, this message translates to:
  /// **'Global'**
  String get settingsScopeGlobal;

  /// No description provided for @settingsScopeProject.
  ///
  /// In en, this message translates to:
  /// **'Project'**
  String get settingsScopeProject;

  /// No description provided for @settingsProjectTitle.
  ///
  /// In en, this message translates to:
  /// **'Project settings'**
  String get settingsProjectTitle;

  /// No description provided for @settingsSelectProject.
  ///
  /// In en, this message translates to:
  /// **'Select a project'**
  String get settingsSelectProject;

  /// No description provided for @settingsNoProjects.
  ///
  /// In en, this message translates to:
  /// **'No open projects'**
  String get settingsNoProjects;

  /// No description provided for @settingsProjectUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This project is no longer available. Select another project.'**
  String get settingsProjectUnavailable;

  /// No description provided for @settingsSkillDiscoveryProject.
  ///
  /// In en, this message translates to:
  /// **'Discovery project'**
  String get settingsSkillDiscoveryProject;

  /// No description provided for @settingsChooseSkillDiscoveryProject.
  ///
  /// In en, this message translates to:
  /// **'Select a project to discover skills'**
  String get settingsChooseSkillDiscoveryProject;

  /// No description provided for @settingsProjectSkillsEmpty.
  ///
  /// In en, this message translates to:
  /// **'No skills discovered'**
  String get settingsProjectSkillsEmpty;

  /// No description provided for @settingsSkillUnknownSource.
  ///
  /// In en, this message translates to:
  /// **'Unknown source'**
  String get settingsSkillUnknownSource;

  /// No description provided for @settingsSkillDisabledGlobally.
  ///
  /// In en, this message translates to:
  /// **'Disabled globally'**
  String get settingsSkillDisabledGlobally;

  /// No description provided for @settingsSkillGlobalSwitch.
  ///
  /// In en, this message translates to:
  /// **'Global skill switch'**
  String get settingsSkillGlobalSwitch;

  /// No description provided for @settingsManageGlobal.
  ///
  /// In en, this message translates to:
  /// **'Manage in global settings'**
  String get settingsManageGlobal;

  /// No description provided for @settingsMcpScopeUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This SSH environment is unavailable.'**
  String get settingsMcpScopeUnavailable;

  /// No description provided for @settingsMcpConfiguredOnSsh.
  ///
  /// In en, this message translates to:
  /// **'Configured on SSH'**
  String get settingsMcpConfiguredOnSsh;

  /// No description provided for @settingsMcpEntryEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get settingsMcpEntryEnabled;

  /// No description provided for @settingsBack.
  ///
  /// In en, this message translates to:
  /// **'Back'**
  String get settingsBack;

  /// No description provided for @settingsBackToChat.
  ///
  /// In en, this message translates to:
  /// **'Back to chat'**
  String get settingsBackToChat;

  /// No description provided for @settingsWorkspaceGroup.
  ///
  /// In en, this message translates to:
  /// **'Workspace'**
  String get settingsWorkspaceGroup;

  /// No description provided for @settingsSystemGroup.
  ///
  /// In en, this message translates to:
  /// **'System'**
  String get settingsSystemGroup;

  /// No description provided for @settingsAccountsTab.
  ///
  /// In en, this message translates to:
  /// **'Accounts'**
  String get settingsAccountsTab;

  /// No description provided for @settingsInstructionsTab.
  ///
  /// In en, this message translates to:
  /// **'Instructions'**
  String get settingsInstructionsTab;

  /// No description provided for @settingsSkillsTab.
  ///
  /// In en, this message translates to:
  /// **'Skills'**
  String get settingsSkillsTab;

  /// No description provided for @settingsAgentsTab.
  ///
  /// In en, this message translates to:
  /// **'Agents'**
  String get settingsAgentsTab;

  /// No description provided for @settingsMcpTab.
  ///
  /// In en, this message translates to:
  /// **'MCP'**
  String get settingsMcpTab;

  /// No description provided for @settingsLspTab.
  ///
  /// In en, this message translates to:
  /// **'LSP'**
  String get settingsLspTab;

  /// No description provided for @settingsStatisticsTab.
  ///
  /// In en, this message translates to:
  /// **'Statistics'**
  String get settingsStatisticsTab;

  /// No description provided for @settingsSecurityTab.
  ///
  /// In en, this message translates to:
  /// **'Security'**
  String get settingsSecurityTab;

  /// No description provided for @settingsGeneralTab.
  ///
  /// In en, this message translates to:
  /// **'General'**
  String get settingsGeneralTab;

  /// No description provided for @settingsSshTab.
  ///
  /// In en, this message translates to:
  /// **'SSH'**
  String get settingsSshTab;

  /// No description provided for @settingsBotsTab.
  ///
  /// In en, this message translates to:
  /// **'Bots'**
  String get settingsBotsTab;

  /// No description provided for @settingsBotsTitle.
  ///
  /// In en, this message translates to:
  /// **'Feishu bots'**
  String get settingsBotsTitle;

  /// No description provided for @settingsBotsAdd.
  ///
  /// In en, this message translates to:
  /// **'Add bot'**
  String get settingsBotsAdd;

  /// No description provided for @settingsBotsEmptyTitle.
  ///
  /// In en, this message translates to:
  /// **'No bots yet'**
  String get settingsBotsEmptyTitle;

  /// No description provided for @settingsBotsSetupTitle.
  ///
  /// In en, this message translates to:
  /// **'Add Feishu bot'**
  String get settingsBotsSetupTitle;

  /// No description provided for @settingsBotsName.
  ///
  /// In en, this message translates to:
  /// **'Bot name'**
  String get settingsBotsName;

  /// No description provided for @settingsBotsNoProject.
  ///
  /// In en, this message translates to:
  /// **'No associated project'**
  String get settingsBotsNoProject;

  /// No description provided for @settingsBotsProject.
  ///
  /// In en, this message translates to:
  /// **'Linked project'**
  String get settingsBotsProject;

  /// No description provided for @settingsBotsRiskAck.
  ///
  /// In en, this message translates to:
  /// **'Remote messages can run local tools with full-access'**
  String get settingsBotsRiskAck;

  /// No description provided for @settingsBotsScan.
  ///
  /// In en, this message translates to:
  /// **'Scan to create Feishu app'**
  String get settingsBotsScan;

  /// No description provided for @settingsBotsManual.
  ///
  /// In en, this message translates to:
  /// **'Connect existing app'**
  String get settingsBotsManual;

  /// No description provided for @settingsBotsAppId.
  ///
  /// In en, this message translates to:
  /// **'App ID'**
  String get settingsBotsAppId;

  /// No description provided for @settingsBotsSecret.
  ///
  /// In en, this message translates to:
  /// **'App Secret'**
  String get settingsBotsSecret;

  /// No description provided for @settingsBotsSave.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get settingsBotsSave;

  /// No description provided for @settingsBotsPendingTitle.
  ///
  /// In en, this message translates to:
  /// **'Pending local save'**
  String get settingsBotsPendingTitle;

  /// No description provided for @settingsBotsPendingPreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing credentials'**
  String get settingsBotsPendingPreparing;

  /// No description provided for @settingsBotsPendingUncertain.
  ///
  /// In en, this message translates to:
  /// **'Commit needs verification'**
  String get settingsBotsPendingUncertain;

  /// No description provided for @settingsBotsPendingCleanup.
  ///
  /// In en, this message translates to:
  /// **'Cleanup pending'**
  String get settingsBotsPendingCleanup;

  /// No description provided for @settingsBotsPendingCleanupCommitted.
  ///
  /// In en, this message translates to:
  /// **'Saved; cleanup pending'**
  String get settingsBotsPendingCleanupCommitted;

  /// No description provided for @settingsBotsPendingIdle.
  ///
  /// In en, this message translates to:
  /// **'Idle'**
  String get settingsBotsPendingIdle;

  /// No description provided for @settingsBotsVerify.
  ///
  /// In en, this message translates to:
  /// **'Verify'**
  String get settingsBotsVerify;

  /// No description provided for @settingsBotsConnectionConnected.
  ///
  /// In en, this message translates to:
  /// **'Connected'**
  String get settingsBotsConnectionConnected;

  /// No description provided for @settingsBotsConnectionConnecting.
  ///
  /// In en, this message translates to:
  /// **'Connecting'**
  String get settingsBotsConnectionConnecting;

  /// No description provided for @settingsBotsConnectionFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get settingsBotsConnectionFailed;

  /// No description provided for @settingsBotsConnectionIdle.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get settingsBotsConnectionIdle;

  /// No description provided for @settingsBotsCredentialStored.
  ///
  /// In en, this message translates to:
  /// **'Secret saved'**
  String get settingsBotsCredentialStored;

  /// No description provided for @settingsBotsCredentialSession.
  ///
  /// In en, this message translates to:
  /// **'Session-only secret'**
  String get settingsBotsCredentialSession;

  /// No description provided for @settingsBotsCredentialMissing.
  ///
  /// In en, this message translates to:
  /// **'Secret missing'**
  String get settingsBotsCredentialMissing;

  /// No description provided for @settingsBotsCredentialUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Secret unavailable'**
  String get settingsBotsCredentialUnavailable;

  /// No description provided for @settingsBotsRegistrationStatus.
  ///
  /// In en, this message translates to:
  /// **'{status}'**
  String settingsBotsRegistrationStatus(String status);

  /// No description provided for @settingsBotsOpenLink.
  ///
  /// In en, this message translates to:
  /// **'Open in browser'**
  String get settingsBotsOpenLink;

  /// No description provided for @settingsBotsOpenFeishu.
  ///
  /// In en, this message translates to:
  /// **'Open in Feishu'**
  String get settingsBotsOpenFeishu;

  /// No description provided for @settingsBotsOpenLinkFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not open link; scan QR or copy link'**
  String get settingsBotsOpenLinkFailed;

  /// No description provided for @settingsBotsOpenChat.
  ///
  /// In en, this message translates to:
  /// **'Open in Feishu'**
  String get settingsBotsOpenChat;

  /// No description provided for @settingsBotsOpenChatBrowser.
  ///
  /// In en, this message translates to:
  /// **'Open in web'**
  String get settingsBotsOpenChatBrowser;

  /// No description provided for @settingsBotsPolicyDenied.
  ///
  /// In en, this message translates to:
  /// **'Feishu access policy denied API requests for this app'**
  String get settingsBotsPolicyDenied;

  /// No description provided for @settingsBotsPolicyDeniedHint.
  ///
  /// In en, this message translates to:
  /// **'Ask your org admin to allow this app\'s access policy, then retry'**
  String get settingsBotsPolicyDeniedHint;

  /// No description provided for @settingsBotsPlatformCode.
  ///
  /// In en, this message translates to:
  /// **'Code {code}'**
  String settingsBotsPlatformCode(String code);

  /// No description provided for @settingsBotsCopyLink.
  ///
  /// In en, this message translates to:
  /// **'Copy link'**
  String get settingsBotsCopyLink;

  /// No description provided for @settingsBotsRegistrationBusy.
  ///
  /// In en, this message translates to:
  /// **'Committing local configuration; cannot cancel now'**
  String get settingsBotsRegistrationBusy;

  /// No description provided for @settingsBotsCancelRegistration.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get settingsBotsCancelRegistration;

  /// No description provided for @settingsBotsRegIdle.
  ///
  /// In en, this message translates to:
  /// **'Idle'**
  String get settingsBotsRegIdle;

  /// No description provided for @settingsBotsRegPreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing'**
  String get settingsBotsRegPreparing;

  /// No description provided for @settingsBotsRegWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting for Feishu'**
  String get settingsBotsRegWaiting;

  /// No description provided for @settingsBotsRegSlowDown.
  ///
  /// In en, this message translates to:
  /// **'Waiting (rate limited)'**
  String get settingsBotsRegSlowDown;

  /// No description provided for @settingsBotsRegCommitting.
  ///
  /// In en, this message translates to:
  /// **'Saving configuration'**
  String get settingsBotsRegCommitting;

  /// No description provided for @settingsBotsRegCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get settingsBotsRegCompleted;

  /// No description provided for @settingsBotsRegDenied.
  ///
  /// In en, this message translates to:
  /// **'Denied'**
  String get settingsBotsRegDenied;

  /// No description provided for @settingsBotsRegExpired.
  ///
  /// In en, this message translates to:
  /// **'Expired'**
  String get settingsBotsRegExpired;

  /// No description provided for @settingsBotsRegCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get settingsBotsRegCancelled;

  /// No description provided for @settingsBotsRegFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get settingsBotsRegFailed;

  /// No description provided for @settingsBotsQrFailed.
  ///
  /// In en, this message translates to:
  /// **'QR code unavailable; use the links to continue'**
  String get settingsBotsQrFailed;

  /// No description provided for @settingsBotsAppIdLocked.
  ///
  /// In en, this message translates to:
  /// **'Locked after activity'**
  String get settingsBotsAppIdLocked;

  /// No description provided for @settingsBotsEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enable connection'**
  String get settingsBotsEnabled;

  /// No description provided for @settingsBotsRetryConnection.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get settingsBotsRetryConnection;

  /// No description provided for @settingsBotsTools.
  ///
  /// In en, this message translates to:
  /// **'Allow project bot tools'**
  String get settingsBotsTools;

  /// No description provided for @settingsBotsTrustedUsers.
  ///
  /// In en, this message translates to:
  /// **'Trusted users'**
  String get settingsBotsTrustedUsers;

  /// No description provided for @settingsBotsTrustedChats.
  ///
  /// In en, this message translates to:
  /// **'Trusted groups'**
  String get settingsBotsTrustedChats;

  /// No description provided for @settingsBotsRevoke.
  ///
  /// In en, this message translates to:
  /// **'Revoke'**
  String get settingsBotsRevoke;

  /// No description provided for @settingsBotsApprove.
  ///
  /// In en, this message translates to:
  /// **'Approve'**
  String get settingsBotsApprove;

  /// No description provided for @settingsBotsClearPairing.
  ///
  /// In en, this message translates to:
  /// **'Dismiss'**
  String get settingsBotsClearPairing;

  /// No description provided for @settingsBotsClearPairingHint.
  ///
  /// In en, this message translates to:
  /// **'Clears request only without changing trust'**
  String get settingsBotsClearPairingHint;

  /// No description provided for @settingsBotsNoTrustedUsers.
  ///
  /// In en, this message translates to:
  /// **'No trusted users'**
  String get settingsBotsNoTrustedUsers;

  /// No description provided for @settingsBotsNoTrustedChats.
  ///
  /// In en, this message translates to:
  /// **'No trusted groups'**
  String get settingsBotsNoTrustedChats;

  /// No description provided for @settingsBotsConversations.
  ///
  /// In en, this message translates to:
  /// **'Conversations'**
  String get settingsBotsConversations;

  /// No description provided for @settingsBotsRefreshConversations.
  ///
  /// In en, this message translates to:
  /// **'Refresh'**
  String get settingsBotsRefreshConversations;

  /// No description provided for @settingsBotsMessages.
  ///
  /// In en, this message translates to:
  /// **'Message history'**
  String get settingsBotsMessages;

  /// No description provided for @settingsBotsSendHint.
  ///
  /// In en, this message translates to:
  /// **'Write a Markdown message'**
  String get settingsBotsSendHint;

  /// No description provided for @settingsBotsSend.
  ///
  /// In en, this message translates to:
  /// **'Send'**
  String get settingsBotsSend;

  /// No description provided for @settingsBotsSendStatus.
  ///
  /// In en, this message translates to:
  /// **'Send status: {status}'**
  String settingsBotsSendStatus(String status);

  /// No description provided for @settingsBotsSourceGroup.
  ///
  /// In en, this message translates to:
  /// **'Group'**
  String get settingsBotsSourceGroup;

  /// No description provided for @settingsBotsSourceDirect.
  ///
  /// In en, this message translates to:
  /// **'Direct'**
  String get settingsBotsSourceDirect;

  /// No description provided for @settingsBotsEdit.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get settingsBotsEdit;

  /// No description provided for @botsDeleteConfig.
  ///
  /// In en, this message translates to:
  /// **'Delete configuration'**
  String get botsDeleteConfig;

  /// No description provided for @botsDeleteConfigTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete configuration for {name}?'**
  String botsDeleteConfigTitle(String name);

  /// No description provided for @botsDeleteConfigBody.
  ///
  /// In en, this message translates to:
  /// **'This disconnects the bot and removes its local credentials. Saved conversations and the Feishu app are kept.'**
  String get botsDeleteConfigBody;

  /// No description provided for @settingsBotsDismiss.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get settingsBotsDismiss;

  /// No description provided for @settingsBotsPreserveSecret.
  ///
  /// In en, this message translates to:
  /// **'Leave blank to keep existing secret'**
  String get settingsBotsPreserveSecret;

  /// No description provided for @settingsBotsClearSecret.
  ///
  /// In en, this message translates to:
  /// **'Remove saved secret'**
  String get settingsBotsClearSecret;

  /// No description provided for @settingsBotsOperationFailed.
  ///
  /// In en, this message translates to:
  /// **'Operation failed; check current state and retry'**
  String get settingsBotsOperationFailed;

  /// No description provided for @settingsBotsModelMissing.
  ///
  /// In en, this message translates to:
  /// **'No model configured yet; set a model before expecting remote replies'**
  String get settingsBotsModelMissing;

  /// No description provided for @settingsBotsApproveGroup.
  ///
  /// In en, this message translates to:
  /// **'Authorize group'**
  String get settingsBotsApproveGroup;

  /// No description provided for @settingsBotsNextPage.
  ///
  /// In en, this message translates to:
  /// **'Load more'**
  String get settingsBotsNextPage;

  /// No description provided for @settingsBotsRefreshMessages.
  ///
  /// In en, this message translates to:
  /// **'Refresh'**
  String get settingsBotsRefreshMessages;

  /// No description provided for @settingsBotsOpenConsole.
  ///
  /// In en, this message translates to:
  /// **'Open Feishu Console'**
  String get settingsBotsOpenConsole;

  /// No description provided for @settingsBotsOpenConsoleFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not open Feishu Console'**
  String get settingsBotsOpenConsoleFailed;

  /// No description provided for @settingsBotsConnectionReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Reconnecting'**
  String get settingsBotsConnectionReconnecting;

  /// No description provided for @settingsBotsSendOperation.
  ///
  /// In en, this message translates to:
  /// **'Operation'**
  String get settingsBotsSendOperation;

  /// No description provided for @settingsBotsNoReplay.
  ///
  /// In en, this message translates to:
  /// **'Some content may have been delivered; retained without auto-replay'**
  String get settingsBotsNoReplay;

  /// No description provided for @settingsBotsSendSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Delivered'**
  String get settingsBotsSendSucceeded;

  /// No description provided for @settingsBotsSendPartial.
  ///
  /// In en, this message translates to:
  /// **'Partially delivered'**
  String get settingsBotsSendPartial;

  /// No description provided for @settingsBotsSendRejected.
  ///
  /// In en, this message translates to:
  /// **'Rejected'**
  String get settingsBotsSendRejected;

  /// No description provided for @settingsBotsSendUnknown.
  ///
  /// In en, this message translates to:
  /// **'Outcome unknown'**
  String get settingsBotsSendUnknown;

  /// No description provided for @settingsSshTitle.
  ///
  /// In en, this message translates to:
  /// **'Remote development'**
  String get settingsSshTitle;

  /// No description provided for @settingsSshSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Servers come from your ~/.ssh/config; anywork manages only its own marked blocks.'**
  String get settingsSshSubtitle;

  /// No description provided for @settingsSshAdd.
  ///
  /// In en, this message translates to:
  /// **'Add server'**
  String get settingsSshAdd;

  /// No description provided for @settingsSshEmpty.
  ///
  /// In en, this message translates to:
  /// **'No SSH servers yet.'**
  String get settingsSshEmpty;

  /// No description provided for @settingsSshManagedByCore.
  ///
  /// In en, this message translates to:
  /// **'OpenSSH and the minimal remote helper are managed locally.'**
  String get settingsSshManagedByCore;

  /// No description provided for @settingsSshTest.
  ///
  /// In en, this message translates to:
  /// **'Test connection'**
  String get settingsSshTest;

  /// No description provided for @settingsSshReconnect.
  ///
  /// In en, this message translates to:
  /// **'Reconnect'**
  String get settingsSshReconnect;

  /// No description provided for @settingsSshReconnectHint.
  ///
  /// In en, this message translates to:
  /// **'Reconnect to load the latest remote environment. Running remote commands will be interrupted.'**
  String get settingsSshReconnectHint;

  /// No description provided for @settingsSshOpenProject.
  ///
  /// In en, this message translates to:
  /// **'Open project'**
  String get settingsSshOpenProject;

  /// No description provided for @settingsSshEdit.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get settingsSshEdit;

  /// No description provided for @settingsSshDelete.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get settingsSshDelete;

  /// No description provided for @settingsSshReady.
  ///
  /// In en, this message translates to:
  /// **'Ready'**
  String get settingsSshReady;

  /// No description provided for @settingsSshDeleteTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete SSH server?'**
  String get settingsSshDeleteTitle;

  /// No description provided for @settingsSshDeleteBody.
  ///
  /// In en, this message translates to:
  /// **'Delete {name}? Projects using this server must be removed first.'**
  String settingsSshDeleteBody(String name);

  /// No description provided for @settingsSshAlias.
  ///
  /// In en, this message translates to:
  /// **'Alias (Host)'**
  String get settingsSshAlias;

  /// No description provided for @settingsSshProjectName.
  ///
  /// In en, this message translates to:
  /// **'Project name'**
  String get settingsSshProjectName;

  /// No description provided for @settingsSshHost.
  ///
  /// In en, this message translates to:
  /// **'Host'**
  String get settingsSshHost;

  /// No description provided for @settingsSshUsername.
  ///
  /// In en, this message translates to:
  /// **'Username'**
  String get settingsSshUsername;

  /// No description provided for @settingsSshPort.
  ///
  /// In en, this message translates to:
  /// **'Port'**
  String get settingsSshPort;

  /// No description provided for @settingsSshIdentityFile.
  ///
  /// In en, this message translates to:
  /// **'Identity file (optional)'**
  String get settingsSshIdentityFile;

  /// No description provided for @settingsSshIdentityHelper.
  ///
  /// In en, this message translates to:
  /// **'Uses the ssh agent when left empty.'**
  String get settingsSshIdentityHelper;

  /// No description provided for @settingsSshEditTitle.
  ///
  /// In en, this message translates to:
  /// **'Edit SSH server'**
  String get settingsSshEditTitle;

  /// No description provided for @settingsSshPassword.
  ///
  /// In en, this message translates to:
  /// **'Password (optional)'**
  String get settingsSshPassword;

  /// No description provided for @settingsSshPasswordHelper.
  ///
  /// In en, this message translates to:
  /// **'Saved in your system credential store, never written to ~/.ssh/config. Leave empty to use a key or prompt on connect.'**
  String get settingsSshPasswordHelper;

  /// No description provided for @settingsSshPasswordSavedHint.
  ///
  /// In en, this message translates to:
  /// **'Password saved — leave empty to keep'**
  String get settingsSshPasswordSavedHint;

  /// No description provided for @settingsSshPasswordClear.
  ///
  /// In en, this message translates to:
  /// **'Clear saved password'**
  String get settingsSshPasswordClear;

  /// No description provided for @settingsSshPasswordClearedHint.
  ///
  /// In en, this message translates to:
  /// **'Saved password will be cleared on save'**
  String get settingsSshPasswordClearedHint;

  /// No description provided for @settingsSshPasswordBadge.
  ///
  /// In en, this message translates to:
  /// **'Password saved'**
  String get settingsSshPasswordBadge;

  /// No description provided for @settingsSshKeyBadge.
  ///
  /// In en, this message translates to:
  /// **'Key: {path}'**
  String settingsSshKeyBadge(String path);

  /// No description provided for @settingsSshAuthPromptTitle.
  ///
  /// In en, this message translates to:
  /// **'Enter SSH password'**
  String get settingsSshAuthPromptTitle;

  /// No description provided for @settingsSshAuthPromptSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Password authentication is required to connect to {target}.'**
  String settingsSshAuthPromptSubtitle(String target);

  /// No description provided for @settingsSshAuthPasswordLabel.
  ///
  /// In en, this message translates to:
  /// **'SSH password'**
  String get settingsSshAuthPasswordLabel;

  /// No description provided for @settingsSshAuthPasswordRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter the SSH password'**
  String get settingsSshAuthPasswordRequired;

  /// No description provided for @settingsSshAuthRememberPassword.
  ///
  /// In en, this message translates to:
  /// **'Save password in system credential store'**
  String get settingsSshAuthRememberPassword;

  /// No description provided for @settingsSshAuthConnect.
  ///
  /// In en, this message translates to:
  /// **'Connect'**
  String get settingsSshAuthConnect;

  /// No description provided for @settingsSshPasswordAuthUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This server does not offer password authentication. Configure an SSH key or start ssh-agent.'**
  String get settingsSshPasswordAuthUnavailable;

  /// No description provided for @settingsSshReadOnlyEntry.
  ///
  /// In en, this message translates to:
  /// **'Hand-written entry — edit it in ~/.ssh/config.'**
  String get settingsSshReadOnlyEntry;

  /// No description provided for @settingsSshSave.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get settingsSshSave;

  /// No description provided for @settingsSshAliasRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter an alias'**
  String get settingsSshAliasRequired;

  /// No description provided for @settingsSshAliasInvalid.
  ///
  /// In en, this message translates to:
  /// **'Alias must be a single token without spaces or wildcards'**
  String get settingsSshAliasInvalid;

  /// No description provided for @settingsSshAliasHelper.
  ///
  /// In en, this message translates to:
  /// **'Stored as a Host entry in ~/.ssh/config; cannot be renamed later.'**
  String get settingsSshAliasHelper;

  /// No description provided for @settingsSshHostRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter a host address'**
  String get settingsSshHostRequired;

  /// No description provided for @settingsSshUsernameRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter a username'**
  String get settingsSshUsernameRequired;

  /// No description provided for @settingsSshPortInvalid.
  ///
  /// In en, this message translates to:
  /// **'Port must be a number from 1 to 65535'**
  String get settingsSshPortInvalid;

  /// No description provided for @settingsSshChooseDirectory.
  ///
  /// In en, this message translates to:
  /// **'Choose remote directory'**
  String get settingsSshChooseDirectory;

  /// No description provided for @settingsSshOpenThisDirectory.
  ///
  /// In en, this message translates to:
  /// **'Open this directory'**
  String get settingsSshOpenThisDirectory;

  /// No description provided for @settingsSshGo.
  ///
  /// In en, this message translates to:
  /// **'Go'**
  String get settingsSshGo;

  /// No description provided for @settingsSshDirectoryPathLabel.
  ///
  /// In en, this message translates to:
  /// **'Remote path'**
  String get settingsSshDirectoryPathLabel;

  /// No description provided for @settingsSshDirectoryPathHint.
  ///
  /// In en, this message translates to:
  /// **'/home/user/project'**
  String get settingsSshDirectoryPathHint;

  /// No description provided for @settingsSshPathRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter a remote directory path'**
  String get settingsSshPathRequired;

  /// No description provided for @settingsSshPathAbsolute.
  ///
  /// In en, this message translates to:
  /// **'Path must be an absolute POSIX path starting with /'**
  String get settingsSshPathAbsolute;

  /// No description provided for @settingsSshDirectoryEmpty.
  ///
  /// In en, this message translates to:
  /// **'This directory is empty'**
  String get settingsSshDirectoryEmpty;

  /// No description provided for @settingsSshDirectoryEmptyHint.
  ///
  /// In en, this message translates to:
  /// **'No subdirectories here — you can still open this directory.'**
  String get settingsSshDirectoryEmptyHint;

  /// No description provided for @settingsSshUp.
  ///
  /// In en, this message translates to:
  /// **'Parent directory'**
  String get settingsSshUp;

  /// No description provided for @settingsSshOpenFailed.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t open this directory. Check the server and try again.'**
  String get settingsSshOpenFailed;

  /// No description provided for @composerHint.
  ///
  /// In en, this message translates to:
  /// **'Describe what you need...'**
  String get composerHint;

  /// No description provided for @composerModelSearch.
  ///
  /// In en, this message translates to:
  /// **'Search models or agents'**
  String get composerModelSearch;

  /// No description provided for @composerModelSearchEmpty.
  ///
  /// In en, this message translates to:
  /// **'No matching models or agents'**
  String get composerModelSearchEmpty;

  /// No description provided for @composerManageModels.
  ///
  /// In en, this message translates to:
  /// **'Manage models and agents'**
  String get composerManageModels;

  /// No description provided for @composerSend.
  ///
  /// In en, this message translates to:
  /// **'Send'**
  String get composerSend;

  /// No description provided for @composerStop.
  ///
  /// In en, this message translates to:
  /// **'Stop'**
  String get composerStop;

  /// No description provided for @composerSubmissionSending.
  ///
  /// In en, this message translates to:
  /// **'Sending'**
  String get composerSubmissionSending;

  /// No description provided for @timelineInputPending.
  ///
  /// In en, this message translates to:
  /// **'Waiting to be included in a model request'**
  String get timelineInputPending;

  /// No description provided for @composerSubmissionAccepted.
  ///
  /// In en, this message translates to:
  /// **'Received, waiting for sync'**
  String get composerSubmissionAccepted;

  /// No description provided for @composerSubmissionFailed.
  ///
  /// In en, this message translates to:
  /// **'Send failed'**
  String get composerSubmissionFailed;

  /// No description provided for @composerSubmissionUnknown.
  ///
  /// In en, this message translates to:
  /// **'Send outcome unconfirmed'**
  String get composerSubmissionUnknown;

  /// No description provided for @composerRetrySubmission.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get composerRetrySubmission;

  /// No description provided for @composerRemoveSubmission.
  ///
  /// In en, this message translates to:
  /// **'Remove'**
  String get composerRemoveSubmission;

  /// No description provided for @compileModeSimple.
  ///
  /// In en, this message translates to:
  /// **'Simple'**
  String get compileModeSimple;

  /// No description provided for @compileModeTask.
  ///
  /// In en, this message translates to:
  /// **'Task'**
  String get compileModeTask;

  /// No description provided for @statusCost.
  ///
  /// In en, this message translates to:
  /// **'Cost'**
  String get statusCost;

  /// No description provided for @statusCapabilitiesTitle.
  ///
  /// In en, this message translates to:
  /// **'Started items'**
  String get statusCapabilitiesTitle;

  /// No description provided for @statusServiceConnecting.
  ///
  /// In en, this message translates to:
  /// **'Connecting'**
  String get statusServiceConnecting;

  /// No description provided for @statusServiceStopping.
  ///
  /// In en, this message translates to:
  /// **'Stopping'**
  String get statusServiceStopping;

  /// No description provided for @statusServiceUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Unsupported'**
  String get statusServiceUnsupported;

  /// No description provided for @statusSessionMode.
  ///
  /// In en, this message translates to:
  /// **'Session mode'**
  String get statusSessionMode;

  /// No description provided for @statusSessionModeLocked.
  ///
  /// In en, this message translates to:
  /// **'Session mode cannot change while the session is running or a workflow is active'**
  String get statusSessionModeLocked;

  /// No description provided for @statusSelectorsNotReady.
  ///
  /// In en, this message translates to:
  /// **'Session settings are not ready yet, or a submission is in flight; the selection is unavailable for now.'**
  String get statusSelectorsNotReady;

  /// No description provided for @statusModeNeedsProject.
  ///
  /// In en, this message translates to:
  /// **'Choose a project before setting the session mode.'**
  String get statusModeNeedsProject;

  /// No description provided for @composerWorkspaceModeLabel.
  ///
  /// In en, this message translates to:
  /// **'Session workspace'**
  String get composerWorkspaceModeLabel;

  /// No description provided for @composerWorkspaceModeLocal.
  ///
  /// In en, this message translates to:
  /// **'Project directory'**
  String get composerWorkspaceModeLocal;

  /// No description provided for @composerWorkspaceModeWorktree.
  ///
  /// In en, this message translates to:
  /// **'New worktree'**
  String get composerWorkspaceModeWorktree;

  /// No description provided for @statusPlannerModel.
  ///
  /// In en, this message translates to:
  /// **'Main agent model'**
  String get statusPlannerModel;

  /// No description provided for @composerRefreshEditor.
  ///
  /// In en, this message translates to:
  /// **'Refresh editor'**
  String get composerRefreshEditor;

  /// No description provided for @composerRecoverWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Check workspace again'**
  String get composerRecoverWorkspace;

  /// No description provided for @statusModelRouteUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Current model unavailable; show reason'**
  String get statusModelRouteUnavailable;

  /// No description provided for @statusModelRouteUnavailableDetail.
  ///
  /// In en, this message translates to:
  /// **'Current model unavailable: {reason}'**
  String statusModelRouteUnavailableDetail(String reason);

  /// No description provided for @statusModelRouteUnavailableFallback.
  ///
  /// In en, this message translates to:
  /// **'The current model route is unavailable. Check the account and model settings.'**
  String get statusModelRouteUnavailableFallback;

  /// No description provided for @statusModelSwitchWhileInactive.
  ///
  /// In en, this message translates to:
  /// **'This session is closing, closed, or unavailable due to an error. Restore it before changing the model.'**
  String get statusModelSwitchWhileInactive;

  /// No description provided for @statusModelNoticeDismiss.
  ///
  /// In en, this message translates to:
  /// **'Dismiss model notice'**
  String get statusModelNoticeDismiss;

  /// No description provided for @statusExecutorModel.
  ///
  /// In en, this message translates to:
  /// **'Executor model'**
  String get statusExecutorModel;

  /// No description provided for @statusReasoningEffort.
  ///
  /// In en, this message translates to:
  /// **'Reasoning effort'**
  String get statusReasoningEffort;

  /// No description provided for @contextAgentUsage.
  ///
  /// In en, this message translates to:
  /// **'Agent usage'**
  String get contextAgentUsage;

  /// No description provided for @contextAgentCosts.
  ///
  /// In en, this message translates to:
  /// **'Agent costs'**
  String get contextAgentCosts;

  /// No description provided for @contextInputTokens.
  ///
  /// In en, this message translates to:
  /// **'Input'**
  String get contextInputTokens;

  /// No description provided for @contextOutputTokens.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get contextOutputTokens;

  /// No description provided for @contextReasoningTokens.
  ///
  /// In en, this message translates to:
  /// **'Reasoning tokens'**
  String get contextReasoningTokens;

  /// No description provided for @contextModelCalls.
  ///
  /// In en, this message translates to:
  /// **'Model calls'**
  String get contextModelCalls;

  /// No description provided for @contextAcpInternalCalls.
  ///
  /// In en, this message translates to:
  /// **'Verified internal calls'**
  String get contextAcpInternalCalls;

  /// No description provided for @contextCacheHitRate.
  ///
  /// In en, this message translates to:
  /// **'Cache hit rate'**
  String get contextCacheHitRate;

  /// No description provided for @contextTotalTokens.
  ///
  /// In en, this message translates to:
  /// **'Total'**
  String get contextTotalTokens;

  /// No description provided for @contextPartial.
  ///
  /// In en, this message translates to:
  /// **'Partial'**
  String get contextPartial;

  /// No description provided for @contextNotApplicable.
  ///
  /// In en, this message translates to:
  /// **'N/A'**
  String get contextNotApplicable;

  /// No description provided for @contextNoSamples.
  ///
  /// In en, this message translates to:
  /// **'No samples'**
  String get contextNoSamples;

  /// No description provided for @contextCoverageRatio.
  ///
  /// In en, this message translates to:
  /// **'{covered}/{applicable}'**
  String contextCoverageRatio(String covered, String applicable);

  /// No description provided for @contextLiveGap.
  ///
  /// In en, this message translates to:
  /// **'Live rate interrupted'**
  String get contextLiveGap;

  /// No description provided for @contextAdmissionGap.
  ///
  /// In en, this message translates to:
  /// **'Ledger gap ({count})'**
  String contextAdmissionGap(String count);

  /// No description provided for @contextAdmissionGapIds.
  ///
  /// In en, this message translates to:
  /// **'Recent IDs: {ids}'**
  String contextAdmissionGapIds(String ids);

  /// No description provided for @coverageReasonProviderUnreported.
  ///
  /// In en, this message translates to:
  /// **'Unreported'**
  String get coverageReasonProviderUnreported;

  /// No description provided for @coverageReasonNotApplicable.
  ///
  /// In en, this message translates to:
  /// **'N/A'**
  String get coverageReasonNotApplicable;

  /// No description provided for @coverageReasonNonTerminal.
  ///
  /// In en, this message translates to:
  /// **'Non-terminal'**
  String get coverageReasonNonTerminal;

  /// No description provided for @coverageReasonCancelledBeforeUsage.
  ///
  /// In en, this message translates to:
  /// **'Cancelled before usage'**
  String get coverageReasonCancelledBeforeUsage;

  /// No description provided for @coverageReasonInvalid.
  ///
  /// In en, this message translates to:
  /// **'Invalid'**
  String get coverageReasonInvalid;

  /// No description provided for @coverageReasonLegacyUnknown.
  ///
  /// In en, this message translates to:
  /// **'Legacy unknown'**
  String get coverageReasonLegacyUnknown;

  /// No description provided for @coverageReasonLedgerAdmissionGap.
  ///
  /// In en, this message translates to:
  /// **'Ledger gap'**
  String get coverageReasonLedgerAdmissionGap;

  /// No description provided for @coverageReasonOverflow.
  ///
  /// In en, this message translates to:
  /// **'Overflow'**
  String get coverageReasonOverflow;

  /// No description provided for @admissionGapQueueFull.
  ///
  /// In en, this message translates to:
  /// **'Queue full'**
  String get admissionGapQueueFull;

  /// No description provided for @admissionGapQueueBytes.
  ///
  /// In en, this message translates to:
  /// **'Queue bytes limit'**
  String get admissionGapQueueBytes;

  /// No description provided for @admissionGapWriterClosed.
  ///
  /// In en, this message translates to:
  /// **'Writer closed'**
  String get admissionGapWriterClosed;

  /// No description provided for @admissionGapUnattributed.
  ///
  /// In en, this message translates to:
  /// **'Unattributed'**
  String get admissionGapUnattributed;

  /// No description provided for @admissionGapInvalid.
  ///
  /// In en, this message translates to:
  /// **'Invalid record'**
  String get admissionGapInvalid;

  /// No description provided for @admissionGapConflict.
  ///
  /// In en, this message translates to:
  /// **'Record conflict'**
  String get admissionGapConflict;

  /// No description provided for @admissionGapOverflow.
  ///
  /// In en, this message translates to:
  /// **'Counter overflow'**
  String get admissionGapOverflow;

  /// No description provided for @admissionGapWriterPanic.
  ///
  /// In en, this message translates to:
  /// **'Writer panic'**
  String get admissionGapWriterPanic;

  /// No description provided for @admissionGapPostLeaseRejected.
  ///
  /// In en, this message translates to:
  /// **'Rejected after lease'**
  String get admissionGapPostLeaseRejected;

  /// No description provided for @admissionGapScopeSession.
  ///
  /// In en, this message translates to:
  /// **'Session'**
  String get admissionGapScopeSession;

  /// No description provided for @admissionGapScopeGlobal.
  ///
  /// In en, this message translates to:
  /// **'Global'**
  String get admissionGapScopeGlobal;

  /// No description provided for @contextGapsStale.
  ///
  /// In en, this message translates to:
  /// **'Gap summary refreshing'**
  String get contextGapsStale;

  /// No description provided for @statsHistoryDiagnostics.
  ///
  /// In en, this message translates to:
  /// **'Call diagnostics'**
  String get statsHistoryDiagnostics;

  /// No description provided for @statsHistoryMissingOnly.
  ///
  /// In en, this message translates to:
  /// **'Issues only'**
  String get statsHistoryMissingOnly;

  /// No description provided for @statsHistoryAllFields.
  ///
  /// In en, this message translates to:
  /// **'All fields'**
  String get statsHistoryAllFields;

  /// No description provided for @statsHistoryLoadMore.
  ///
  /// In en, this message translates to:
  /// **'Load more'**
  String get statsHistoryLoadMore;

  /// No description provided for @statsHistoryEmpty.
  ///
  /// In en, this message translates to:
  /// **'No matching calls'**
  String get statsHistoryEmpty;

  /// No description provided for @statsHistoryRecordId.
  ///
  /// In en, this message translates to:
  /// **'Record'**
  String get statsHistoryRecordId;

  /// No description provided for @statsHistoryOutcome.
  ///
  /// In en, this message translates to:
  /// **'Outcome'**
  String get statsHistoryOutcome;

  /// No description provided for @statsHistoryAccountModel.
  ///
  /// In en, this message translates to:
  /// **'Account / Model'**
  String get statsHistoryAccountModel;

  /// No description provided for @statsHistoryPurpose.
  ///
  /// In en, this message translates to:
  /// **'Purpose'**
  String get statsHistoryPurpose;

  /// No description provided for @statsHistoryCompletedAt.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get statsHistoryCompletedAt;

  /// No description provided for @statsHistoryIssues.
  ///
  /// In en, this message translates to:
  /// **'Issues'**
  String get statsHistoryIssues;

  /// No description provided for @statsFieldInput.
  ///
  /// In en, this message translates to:
  /// **'Input'**
  String get statsFieldInput;

  /// No description provided for @statsFieldOutput.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get statsFieldOutput;

  /// No description provided for @statsFieldCacheRead.
  ///
  /// In en, this message translates to:
  /// **'Cache read'**
  String get statsFieldCacheRead;

  /// No description provided for @statsFieldCacheWrite.
  ///
  /// In en, this message translates to:
  /// **'Cache write'**
  String get statsFieldCacheWrite;

  /// No description provided for @statsFieldReasoning.
  ///
  /// In en, this message translates to:
  /// **'Reasoning'**
  String get statsFieldReasoning;

  /// No description provided for @statsFieldTotal.
  ///
  /// In en, this message translates to:
  /// **'Total'**
  String get statsFieldTotal;

  /// No description provided for @statsFieldInferenceCount.
  ///
  /// In en, this message translates to:
  /// **'Calls'**
  String get statsFieldInferenceCount;

  /// No description provided for @statsFieldCachePair.
  ///
  /// In en, this message translates to:
  /// **'Cache pair'**
  String get statsFieldCachePair;

  /// No description provided for @statsFieldThroughputPair.
  ///
  /// In en, this message translates to:
  /// **'Throughput'**
  String get statsFieldThroughputPair;

  /// No description provided for @statsOutcomeSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Succeeded'**
  String get statsOutcomeSucceeded;

  /// No description provided for @statsOutcomeFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get statsOutcomeFailed;

  /// No description provided for @statsOutcomeCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get statsOutcomeCancelled;

  /// No description provided for @statsOutcomeUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get statsOutcomeUnknown;

  /// No description provided for @statsHistoryRecentGapIds.
  ///
  /// In en, this message translates to:
  /// **'Recent gap IDs'**
  String get statsHistoryRecentGapIds;

  /// No description provided for @statsHistoryShowAll.
  ///
  /// In en, this message translates to:
  /// **'All calls'**
  String get statsHistoryShowAll;

  /// No description provided for @statusContextLabel.
  ///
  /// In en, this message translates to:
  /// **'Context'**
  String get statusContextLabel;

  /// No description provided for @statusContextRemainingLabel.
  ///
  /// In en, this message translates to:
  /// **'To compact'**
  String get statusContextRemainingLabel;

  /// No description provided for @statusContextOverLimitValue.
  ///
  /// In en, this message translates to:
  /// **'{tokens} over'**
  String statusContextOverLimitValue(String tokens);

  /// No description provided for @statusModelMaxContextLabel.
  ///
  /// In en, this message translates to:
  /// **'Max context'**
  String get statusModelMaxContextLabel;

  /// No description provided for @statusAutoCompactLimitLabel.
  ///
  /// In en, this message translates to:
  /// **'Compact at'**
  String get statusAutoCompactLimitLabel;

  /// No description provided for @sessionAllAgentsCostTooltip.
  ///
  /// In en, this message translates to:
  /// **'Cost for all agents in this session'**
  String get sessionAllAgentsCostTooltip;

  /// No description provided for @sessionCostIncompleteUsage.
  ///
  /// In en, this message translates to:
  /// **'Incomplete usage'**
  String get sessionCostIncompleteUsage;

  /// No description provided for @sessionMoreActionsTooltip.
  ///
  /// In en, this message translates to:
  /// **'More actions'**
  String get sessionMoreActionsTooltip;

  /// No description provided for @sessionOpenWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Open workspace'**
  String get sessionOpenWorkspace;

  /// No description provided for @sessionOpenWith.
  ///
  /// In en, this message translates to:
  /// **'Open with'**
  String get sessionOpenWith;

  /// No description provided for @sessionOpenInVsCode.
  ///
  /// In en, this message translates to:
  /// **'Open in VS Code'**
  String get sessionOpenInVsCode;

  /// No description provided for @sessionOpenInZed.
  ///
  /// In en, this message translates to:
  /// **'Open in Zed'**
  String get sessionOpenInZed;

  /// No description provided for @sessionOpenInTerminal.
  ///
  /// In en, this message translates to:
  /// **'Open in terminal'**
  String get sessionOpenInTerminal;

  /// No description provided for @sessionVsCodeUnavailable.
  ///
  /// In en, this message translates to:
  /// **'VS Code was not found on this machine'**
  String get sessionVsCodeUnavailable;

  /// No description provided for @sessionZedUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Zed was not found on this machine'**
  String get sessionZedUnavailable;

  /// No description provided for @sessionTerminalUnavailableWindows.
  ///
  /// In en, this message translates to:
  /// **'Windows Terminal (wt.exe) was not found'**
  String get sessionTerminalUnavailableWindows;

  /// No description provided for @sessionTerminalUnavailableLinux.
  ///
  /// In en, this message translates to:
  /// **'xdg-terminal-exec or x-terminal-emulator was not found'**
  String get sessionTerminalUnavailableLinux;

  /// No description provided for @sessionTerminalUnavailableGeneric.
  ///
  /// In en, this message translates to:
  /// **'External terminals are unsupported on this platform'**
  String get sessionTerminalUnavailableGeneric;

  /// No description provided for @sessionVsCodeOpenFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to open VS Code'**
  String get sessionVsCodeOpenFailed;

  /// No description provided for @sessionZedOpenFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to open Zed'**
  String get sessionZedOpenFailed;

  /// No description provided for @sessionTerminalOpenFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to open terminal'**
  String get sessionTerminalOpenFailed;

  /// No description provided for @sessionOpenServerMissing.
  ///
  /// In en, this message translates to:
  /// **'The SSH alias for this project is no longer in ~/.ssh/config'**
  String get sessionOpenServerMissing;

  /// No description provided for @statisticsAcpTextEstimate.
  ///
  /// In en, this message translates to:
  /// **'ACP text estimate'**
  String get statisticsAcpTextEstimate;

  /// No description provided for @acpTokenSpeedSemantics.
  ///
  /// In en, this message translates to:
  /// **'Token speed: {speed}'**
  String acpTokenSpeedSemantics(String speed);

  /// No description provided for @statusLastConfirmedAgentTokenSpeed.
  ///
  /// In en, this message translates to:
  /// **'Last confirmed output speed (includes the first-token wait)'**
  String get statusLastConfirmedAgentTokenSpeed;

  /// No description provided for @settingsStatisticsTitle.
  ///
  /// In en, this message translates to:
  /// **'Statistics'**
  String get settingsStatisticsTitle;

  /// No description provided for @settingsStatisticsSummaryTitle.
  ///
  /// In en, this message translates to:
  /// **'Model summary'**
  String get settingsStatisticsSummaryTitle;

  /// No description provided for @settingsStatisticsHistoryTitle.
  ///
  /// In en, this message translates to:
  /// **'Call history'**
  String get settingsStatisticsHistoryTitle;

  /// No description provided for @statisticsRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh'**
  String get statisticsRefresh;

  /// No description provided for @statisticsRefreshing.
  ///
  /// In en, this message translates to:
  /// **'Refreshing'**
  String get statisticsRefreshing;

  /// No description provided for @statisticsPreviousPage.
  ///
  /// In en, this message translates to:
  /// **'Previous page'**
  String get statisticsPreviousPage;

  /// No description provided for @statisticsNextPage.
  ///
  /// In en, this message translates to:
  /// **'Next page'**
  String get statisticsNextPage;

  /// No description provided for @statisticsItemRange.
  ///
  /// In en, this message translates to:
  /// **'{first}–{last} of {total}'**
  String statisticsItemRange(int first, int last, int total);

  /// No description provided for @statisticsPageNumber.
  ///
  /// In en, this message translates to:
  /// **'{page} / {pages}'**
  String statisticsPageNumber(int page, int pages);

  /// No description provided for @settingsStatisticsAllModels.
  ///
  /// In en, this message translates to:
  /// **'All models'**
  String get settingsStatisticsAllModels;

  /// No description provided for @settingsStatisticsEmpty.
  ///
  /// In en, this message translates to:
  /// **'No call history yet.'**
  String get settingsStatisticsEmpty;

  /// No description provided for @settingsStatisticsSummaryEmpty.
  ///
  /// In en, this message translates to:
  /// **'No model performance summaries yet.'**
  String get settingsStatisticsSummaryEmpty;

  /// No description provided for @settingsStatisticsFilteredEmpty.
  ///
  /// In en, this message translates to:
  /// **'No calls match these filters.'**
  String get settingsStatisticsFilteredEmpty;

  /// No description provided for @settingsStatisticsGapTitle.
  ///
  /// In en, this message translates to:
  /// **'Statistics have gaps'**
  String get settingsStatisticsGapTitle;

  /// No description provided for @settingsStatisticsGapBody.
  ///
  /// In en, this message translates to:
  /// **'Some calls could not be recorded; summaries and history may be incomplete.'**
  String get settingsStatisticsGapBody;

  /// No description provided for @settingsStatisticsReadFailedTitle.
  ///
  /// In en, this message translates to:
  /// **'Could not read statistics'**
  String get settingsStatisticsReadFailedTitle;

  /// No description provided for @settingsStatisticsReadFailedBody.
  ///
  /// In en, this message translates to:
  /// **'The displayed data may be unavailable or out of date.'**
  String get settingsStatisticsReadFailedBody;

  /// No description provided for @settingsStatisticsMismatchesOnly.
  ///
  /// In en, this message translates to:
  /// **'Mismatches only'**
  String get settingsStatisticsMismatchesOnly;

  /// No description provided for @settingsStatisticsMismatchEmpty.
  ///
  /// In en, this message translates to:
  /// **'No model mismatches match these filters.'**
  String get settingsStatisticsMismatchEmpty;

  /// No description provided for @statisticsModel.
  ///
  /// In en, this message translates to:
  /// **'Model / Account'**
  String get statisticsModel;

  /// No description provided for @statisticsHistoryModelHeader.
  ///
  /// In en, this message translates to:
  /// **'Model'**
  String get statisticsHistoryModelHeader;

  /// No description provided for @statisticsConfiguredModel.
  ///
  /// In en, this message translates to:
  /// **'Configured model'**
  String get statisticsConfiguredModel;

  /// No description provided for @statisticsSentModel.
  ///
  /// In en, this message translates to:
  /// **'Sent model'**
  String get statisticsSentModel;

  /// No description provided for @statisticsReportedModel.
  ///
  /// In en, this message translates to:
  /// **'Reported model'**
  String get statisticsReportedModel;

  /// No description provided for @statisticsUpstreamReportedModel.
  ///
  /// In en, this message translates to:
  /// **'Upstream response model'**
  String get statisticsUpstreamReportedModel;

  /// No description provided for @statisticsModelMatched.
  ///
  /// In en, this message translates to:
  /// **'Matched'**
  String get statisticsModelMatched;

  /// No description provided for @statisticsModelMismatched.
  ///
  /// In en, this message translates to:
  /// **'Mismatch'**
  String get statisticsModelMismatched;

  /// No description provided for @statisticsModelMismatchBadge.
  ///
  /// In en, this message translates to:
  /// **'Model mismatch'**
  String get statisticsModelMismatchBadge;

  /// No description provided for @statisticsModelUnreported.
  ///
  /// In en, this message translates to:
  /// **'Not reported'**
  String get statisticsModelUnreported;

  /// No description provided for @statisticsReasoningEffort.
  ///
  /// In en, this message translates to:
  /// **'Reasoning effort'**
  String get statisticsReasoningEffort;

  /// No description provided for @statisticsReasoningEffortUnspecified.
  ///
  /// In en, this message translates to:
  /// **'Unspecified / not recorded'**
  String get statisticsReasoningEffortUnspecified;

  /// No description provided for @statisticsSpeed.
  ///
  /// In en, this message translates to:
  /// **'Output TPS (incl. first content)'**
  String get statisticsSpeed;

  /// No description provided for @statisticsSamples.
  ///
  /// In en, this message translates to:
  /// **'Samples'**
  String get statisticsSamples;

  /// No description provided for @statisticsInputTokens.
  ///
  /// In en, this message translates to:
  /// **'Input tokens'**
  String get statisticsInputTokens;

  /// No description provided for @statisticsCacheReadTokens.
  ///
  /// In en, this message translates to:
  /// **'Cache read tokens'**
  String get statisticsCacheReadTokens;

  /// No description provided for @statisticsCacheWriteTokens.
  ///
  /// In en, this message translates to:
  /// **'Cache write tokens'**
  String get statisticsCacheWriteTokens;

  /// No description provided for @statisticsTotalTokens.
  ///
  /// In en, this message translates to:
  /// **'Total tokens'**
  String get statisticsTotalTokens;

  /// No description provided for @statisticsOutputTokens.
  ///
  /// In en, this message translates to:
  /// **'Output tokens'**
  String get statisticsOutputTokens;

  /// No description provided for @statisticsAverageTtft.
  ///
  /// In en, this message translates to:
  /// **'Average first content'**
  String get statisticsAverageTtft;

  /// No description provided for @statisticsAverageResponse.
  ///
  /// In en, this message translates to:
  /// **'Average total response'**
  String get statisticsAverageResponse;

  /// No description provided for @statisticsCompletedAt.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get statisticsCompletedAt;

  /// No description provided for @statisticsDecode.
  ///
  /// In en, this message translates to:
  /// **'After first content'**
  String get statisticsDecode;

  /// No description provided for @statisticsTotalResponse.
  ///
  /// In en, this message translates to:
  /// **'Total response'**
  String get statisticsTotalResponse;

  /// No description provided for @statisticsTtftSampleCount.
  ///
  /// In en, this message translates to:
  /// **'{count} first-content samples'**
  String statisticsTtftSampleCount(int count);

  /// No description provided for @settingsStatisticsThroughputNote.
  ///
  /// In en, this message translates to:
  /// **'Output TPS = provider-reported output tokens × 1000 ÷ total response time (including the first-content wait). Total response runs from the request that produced the result to its normalized terminal event; failed retries, backoff, tool execution and post-terminal collection or saving are excluded. First content is the client’s first observation of non-empty text, reasoning, tool-input increments or complete tool input; the source is shown per call, not claimed as the provider’s first token. Output may include reasoning tokens without double counting. Time after first content is diagnostic, may be 0, and is not hardware decode time. Missing historical counters, sources and timing remain unknown, not 0.'**
  String get settingsStatisticsThroughputNote;

  /// No description provided for @statusTurnQueued.
  ///
  /// In en, this message translates to:
  /// **'Queued'**
  String get statusTurnQueued;

  /// No description provided for @statusTurnPreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing context'**
  String get statusTurnPreparing;

  /// No description provided for @statusTurnResponding.
  ///
  /// In en, this message translates to:
  /// **'Responding'**
  String get statusTurnResponding;

  /// No description provided for @statusTurnPlanning.
  ///
  /// In en, this message translates to:
  /// **'Planning'**
  String get statusTurnPlanning;

  /// No description provided for @statusTurnRunningTool.
  ///
  /// In en, this message translates to:
  /// **'Running tool'**
  String get statusTurnRunningTool;

  /// No description provided for @statusTurnWaitingForApproval.
  ///
  /// In en, this message translates to:
  /// **'Waiting for tool approval'**
  String get statusTurnWaitingForApproval;

  /// No description provided for @statusTurnWaitingForUserInput.
  ///
  /// In en, this message translates to:
  /// **'Waiting for input'**
  String get statusTurnWaitingForUserInput;

  /// No description provided for @statusTurnPersisting.
  ///
  /// In en, this message translates to:
  /// **'Saving turn'**
  String get statusTurnPersisting;

  /// No description provided for @statusInteractionToolApproval.
  ///
  /// In en, this message translates to:
  /// **'Waiting for tool approval'**
  String get statusInteractionToolApproval;

  /// No description provided for @statusInteractionUserInput.
  ///
  /// In en, this message translates to:
  /// **'Waiting for input'**
  String get statusInteractionUserInput;

  /// No description provided for @statusSkillsCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 skill} other{{count} skills}}'**
  String statusSkillsCount(int count);

  /// No description provided for @statusMcpCount.
  ///
  /// In en, this message translates to:
  /// **'{count} MCP'**
  String statusMcpCount(int count);

  /// No description provided for @statusLspCount.
  ///
  /// In en, this message translates to:
  /// **'{count} LSP'**
  String statusLspCount(int count);

  /// No description provided for @statusLspIndexing.
  ///
  /// In en, this message translates to:
  /// **'Indexing'**
  String get statusLspIndexing;

  /// No description provided for @statusLspBusy.
  ///
  /// In en, this message translates to:
  /// **'Working'**
  String get statusLspBusy;

  /// No description provided for @statusLspActivityPercentage.
  ///
  /// In en, this message translates to:
  /// **'{percentage}%'**
  String statusLspActivityPercentage(int percentage);

  /// No description provided for @statusAgentsCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 agent} other{{count} agents}}'**
  String statusAgentsCount(int count);

  /// No description provided for @statusSkillsSection.
  ///
  /// In en, this message translates to:
  /// **'Skills'**
  String get statusSkillsSection;

  /// No description provided for @agentSwitcherRunningCount.
  ///
  /// In en, this message translates to:
  /// **'{count} running'**
  String agentSwitcherRunningCount(int count);

  /// No description provided for @agentSwitcherWaitingCount.
  ///
  /// In en, this message translates to:
  /// **'{count} waiting for input'**
  String agentSwitcherWaitingCount(int count);

  /// No description provided for @statusMcpSection.
  ///
  /// In en, this message translates to:
  /// **'MCP'**
  String get statusMcpSection;

  /// No description provided for @statusMcpToolCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 tool} other{{count} tools}}'**
  String statusMcpToolCount(int count);

  /// No description provided for @statusMcpInactive.
  ///
  /// In en, this message translates to:
  /// **'Not active'**
  String get statusMcpInactive;

  /// No description provided for @statusLspSection.
  ///
  /// In en, this message translates to:
  /// **'LSP'**
  String get statusLspSection;

  /// No description provided for @agentDetailStatusQueued.
  ///
  /// In en, this message translates to:
  /// **'Queued'**
  String get agentDetailStatusQueued;

  /// No description provided for @agentDetailStatusRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get agentDetailStatusRunning;

  /// No description provided for @agentDetailStatusCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get agentDetailStatusCompleted;

  /// No description provided for @agentDetailStatusErrored.
  ///
  /// In en, this message translates to:
  /// **'Errored'**
  String get agentDetailStatusErrored;

  /// No description provided for @agentDetailStatusInterrupted.
  ///
  /// In en, this message translates to:
  /// **'Interrupted'**
  String get agentDetailStatusInterrupted;

  /// No description provided for @agentDetailStatusShutdown.
  ///
  /// In en, this message translates to:
  /// **'Shutdown'**
  String get agentDetailStatusShutdown;

  /// No description provided for @agentDetailPathLabel.
  ///
  /// In en, this message translates to:
  /// **'Path'**
  String get agentDetailPathLabel;

  /// No description provided for @timelineEmptyTitle.
  ///
  /// In en, this message translates to:
  /// **'No messages yet'**
  String get timelineEmptyTitle;

  /// No description provided for @timelineEmptyMessage.
  ///
  /// In en, this message translates to:
  /// **'Open a project or start a session to begin.'**
  String get timelineEmptyMessage;

  /// No description provided for @timelineExternalLinkOpenFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to open this link.'**
  String get timelineExternalLinkOpenFailed;

  /// No description provided for @timelineAttachment.
  ///
  /// In en, this message translates to:
  /// **'Attachment'**
  String get timelineAttachment;

  /// No description provided for @timelineImageLoadFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to load this image.'**
  String get timelineImageLoadFailed;

  /// No description provided for @timelineImageRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get timelineImageRetry;

  /// No description provided for @timelineImageClose.
  ///
  /// In en, this message translates to:
  /// **'Close image preview'**
  String get timelineImageClose;

  /// No description provided for @timelineImageCardTitle.
  ///
  /// In en, this message translates to:
  /// **'Image card'**
  String get timelineImageCardTitle;

  /// No description provided for @timelineImageCardEmpty.
  ///
  /// In en, this message translates to:
  /// **'This image is unavailable'**
  String get timelineImageCardEmpty;

  /// No description provided for @timelineRemoteImageSource.
  ///
  /// In en, this message translates to:
  /// **'External image from {host}'**
  String timelineRemoteImageSource(String host);

  /// No description provided for @timelineRemoteImageOpen.
  ///
  /// In en, this message translates to:
  /// **'Click to load and preview'**
  String get timelineRemoteImageOpen;

  /// No description provided for @timelineRemoteImageLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading image'**
  String get timelineRemoteImageLoading;

  /// No description provided for @timelineRemoteImageRejected.
  ///
  /// In en, this message translates to:
  /// **'This external image cannot be loaded.'**
  String get timelineRemoteImageRejected;

  /// No description provided for @timelineFileDownload.
  ///
  /// In en, this message translates to:
  /// **'Download'**
  String get timelineFileDownload;

  /// No description provided for @timelineFileDownloadPause.
  ///
  /// In en, this message translates to:
  /// **'Pause download'**
  String get timelineFileDownloadPause;

  /// No description provided for @timelineFileDownloadResume.
  ///
  /// In en, this message translates to:
  /// **'Resume download'**
  String get timelineFileDownloadResume;

  /// No description provided for @timelineFileDownloadStop.
  ///
  /// In en, this message translates to:
  /// **'Stop download'**
  String get timelineFileDownloadStop;

  /// No description provided for @timelineFileDownloadComplete.
  ///
  /// In en, this message translates to:
  /// **'Download complete'**
  String get timelineFileDownloadComplete;

  /// No description provided for @timelineFileDownloadPaused.
  ///
  /// In en, this message translates to:
  /// **'Paused'**
  String get timelineFileDownloadPaused;

  /// No description provided for @timelineFileDownloadSelecting.
  ///
  /// In en, this message translates to:
  /// **'Choosing destination'**
  String get timelineFileDownloadSelecting;

  /// No description provided for @timelineFileOpenExternal.
  ///
  /// In en, this message translates to:
  /// **'Open with default app'**
  String get timelineFileOpenExternal;

  /// No description provided for @timelineFileOpenFolder.
  ///
  /// In en, this message translates to:
  /// **'Open containing folder'**
  String get timelineFileOpenFolder;

  /// No description provided for @timelineFileSaveAs.
  ///
  /// In en, this message translates to:
  /// **'Save as'**
  String get timelineFileSaveAs;

  /// No description provided for @timelineFileMoreActions.
  ///
  /// In en, this message translates to:
  /// **'More actions'**
  String get timelineFileMoreActions;

  /// No description provided for @timelineFileReadInPanel.
  ///
  /// In en, this message translates to:
  /// **'Read in panel'**
  String get timelineFileReadInPanel;

  /// No description provided for @timelineFileCopyFile.
  ///
  /// In en, this message translates to:
  /// **'Copy file'**
  String get timelineFileCopyFile;

  /// No description provided for @timelineFileCopyLocalPath.
  ///
  /// In en, this message translates to:
  /// **'Copy local path'**
  String get timelineFileCopyLocalPath;

  /// No description provided for @timelineFileCopyRemotePath.
  ///
  /// In en, this message translates to:
  /// **'Copy remote path'**
  String get timelineFileCopyRemotePath;

  /// No description provided for @timelineFileCopyRelativePath.
  ///
  /// In en, this message translates to:
  /// **'Copy relative path'**
  String get timelineFileCopyRelativePath;

  /// No description provided for @timelineFileOpenSavedCopy.
  ///
  /// In en, this message translates to:
  /// **'Open saved copy'**
  String get timelineFileOpenSavedCopy;

  /// No description provided for @timelineFileRevealSavedCopy.
  ///
  /// In en, this message translates to:
  /// **'Show saved copy in folder'**
  String get timelineFileRevealSavedCopy;

  /// No description provided for @timelineFileCopied.
  ///
  /// In en, this message translates to:
  /// **'File copied to clipboard'**
  String get timelineFileCopied;

  /// No description provided for @timelineFileCopyFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not copy file to clipboard'**
  String get timelineFileCopyFailed;

  /// No description provided for @timelineFilePathCopied.
  ///
  /// In en, this message translates to:
  /// **'Local path copied'**
  String get timelineFilePathCopied;

  /// No description provided for @timelineFileRemotePathCopied.
  ///
  /// In en, this message translates to:
  /// **'Remote path copied'**
  String get timelineFileRemotePathCopied;

  /// No description provided for @timelineFileRelativePathCopied.
  ///
  /// In en, this message translates to:
  /// **'Relative path copied'**
  String get timelineFileRelativePathCopied;

  /// No description provided for @timelineFileCopyPathFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not copy path'**
  String get timelineFileCopyPathFailed;

  /// No description provided for @timelineJumpToLatest.
  ///
  /// In en, this message translates to:
  /// **'Back to latest'**
  String get timelineJumpToLatest;

  /// No description provided for @timelineJumpToLatestWithNewOutput.
  ///
  /// In en, this message translates to:
  /// **'New output · Back to latest'**
  String get timelineJumpToLatestWithNewOutput;

  /// No description provided for @timelineNew.
  ///
  /// In en, this message translates to:
  /// **'New'**
  String get timelineNew;

  /// No description provided for @timelineLoadEarlier.
  ///
  /// In en, this message translates to:
  /// **'Load earlier messages'**
  String get timelineLoadEarlier;

  /// No description provided for @timelineActivityNotLoaded.
  ///
  /// In en, this message translates to:
  /// **'More activity to load'**
  String get timelineActivityNotLoaded;

  /// No description provided for @timelineDetailUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This content is no longer available'**
  String get timelineDetailUnavailable;

  /// No description provided for @timelineReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Reconnecting messages… Current content is preserved.'**
  String get timelineReconnecting;

  /// No description provided for @timelineConnectionFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to synchronize messages. Current content is preserved.'**
  String get timelineConnectionFailed;

  /// No description provided for @timelineReasoningFallback.
  ///
  /// In en, this message translates to:
  /// **'Thinking'**
  String get timelineReasoningFallback;

  /// No description provided for @timelineReasoningActive.
  ///
  /// In en, this message translates to:
  /// **'Thinking'**
  String get timelineReasoningActive;

  /// No description provided for @timelineReasoningEnded.
  ///
  /// In en, this message translates to:
  /// **'Thought ended'**
  String get timelineReasoningEnded;

  /// No description provided for @timelineReasoningFailed.
  ///
  /// In en, this message translates to:
  /// **'Thinking failed'**
  String get timelineReasoningFailed;

  /// No description provided for @timelineReasoningCancelled.
  ///
  /// In en, this message translates to:
  /// **'Thinking cancelled'**
  String get timelineReasoningCancelled;

  /// No description provided for @timelineReasoningElapsedUnderSecond.
  ///
  /// In en, this message translates to:
  /// **'Thought for less than 1s'**
  String get timelineReasoningElapsedUnderSecond;

  /// No description provided for @timelineReasoningElapsedDuration.
  ///
  /// In en, this message translates to:
  /// **'Thought for {duration}'**
  String timelineReasoningElapsedDuration(String duration);

  /// No description provided for @timelineGroupWorkedUnderSecond.
  ///
  /// In en, this message translates to:
  /// **'Worked for less than 1s'**
  String get timelineGroupWorkedUnderSecond;

  /// No description provided for @timelineGroupWorkedDuration.
  ///
  /// In en, this message translates to:
  /// **'Worked for {duration}'**
  String timelineGroupWorkedDuration(String duration);

  /// No description provided for @timelineGroupExecutingUnderSecond.
  ///
  /// In en, this message translates to:
  /// **'Running for less than 1s'**
  String get timelineGroupExecutingUnderSecond;

  /// No description provided for @timelineGroupExecutingDuration.
  ///
  /// In en, this message translates to:
  /// **'Running for {duration}'**
  String timelineGroupExecutingDuration(String duration);

  /// No description provided for @timelineGroupClosing.
  ///
  /// In en, this message translates to:
  /// **'Finishing work'**
  String get timelineGroupClosing;

  /// No description provided for @timelineReasoningSummary.
  ///
  /// In en, this message translates to:
  /// **'Summary'**
  String get timelineReasoningSummary;

  /// No description provided for @timelineReasoningContent.
  ///
  /// In en, this message translates to:
  /// **'Content'**
  String get timelineReasoningContent;

  /// No description provided for @timelineReasoningBudgetLimited.
  ///
  /// In en, this message translates to:
  /// **'Reasoning budget reached'**
  String get timelineReasoningBudgetLimited;

  /// No description provided for @timelineToolFallback.
  ///
  /// In en, this message translates to:
  /// **'Tool'**
  String get timelineToolFallback;

  /// No description provided for @timelineToolGroupTitle.
  ///
  /// In en, this message translates to:
  /// **'Tool activity'**
  String get timelineToolGroupTitle;

  /// No description provided for @timelineToolGroupSummary.
  ///
  /// In en, this message translates to:
  /// **'{count} tools'**
  String timelineToolGroupSummary(int count);

  /// No description provided for @timelineToolGroupSummaryRunning.
  ///
  /// In en, this message translates to:
  /// **'{count} tools, {runningCount} running'**
  String timelineToolGroupSummaryRunning(int count, int runningCount);

  /// No description provided for @timelineToolGroupSummaryIssues.
  ///
  /// In en, this message translates to:
  /// **'{count} tools, {issueCount} need attention'**
  String timelineToolGroupSummaryIssues(int count, int issueCount);

  /// No description provided for @timelineToolGroupSummaryRunningWithIssues.
  ///
  /// In en, this message translates to:
  /// **'{count} tools, {runningCount} running, {issueCount} need attention'**
  String timelineToolGroupSummaryRunningWithIssues(
    int count,
    int runningCount,
    int issueCount,
  );

  /// No description provided for @timelineSkillActivated.
  ///
  /// In en, this message translates to:
  /// **'Activated skill · {name}'**
  String timelineSkillActivated(String name);

  /// No description provided for @timelineSkillAgentActivated.
  ///
  /// In en, this message translates to:
  /// **'Agent activated skill · {name}'**
  String timelineSkillAgentActivated(String name);

  /// No description provided for @timelineParentAgent.
  ///
  /// In en, this message translates to:
  /// **'Parent agent'**
  String get timelineParentAgent;

  /// No description provided for @timelineSkillUserActivated.
  ///
  /// In en, this message translates to:
  /// **'User activated skill · {name}'**
  String timelineSkillUserActivated(String name);

  /// No description provided for @timelineAgentFallback.
  ///
  /// In en, this message translates to:
  /// **'Agent'**
  String get timelineAgentFallback;

  /// No description provided for @timelineViewImageRead.
  ///
  /// In en, this message translates to:
  /// **'Image read'**
  String get timelineViewImageRead;

  /// No description provided for @timelineImagesViewed.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{Read 1 image} other{Read {count} images}}'**
  String timelineImagesViewed(int count);

  /// No description provided for @timelineImagesProduced.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 image} other{{count} images}}'**
  String timelineImagesProduced(int count);

  /// No description provided for @timelineViewImageReading.
  ///
  /// In en, this message translates to:
  /// **'Reading image'**
  String get timelineViewImageReading;

  /// No description provided for @timelineViewImageFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to read image'**
  String get timelineViewImageFailed;

  /// No description provided for @timelineViewImageStopped.
  ///
  /// In en, this message translates to:
  /// **'Stopped reading image'**
  String get timelineViewImageStopped;

  /// No description provided for @timelineToolReadCompleted.
  ///
  /// In en, this message translates to:
  /// **'Read'**
  String get timelineToolReadCompleted;

  /// No description provided for @timelineToolReadReading.
  ///
  /// In en, this message translates to:
  /// **'Reading'**
  String get timelineToolReadReading;

  /// No description provided for @timelineToolReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to read'**
  String get timelineToolReadFailed;

  /// No description provided for @timelineToolEditSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Edited'**
  String get timelineToolEditSucceeded;

  /// No description provided for @timelineToolEditRunning.
  ///
  /// In en, this message translates to:
  /// **'Editing'**
  String get timelineToolEditRunning;

  /// No description provided for @timelineToolEditFailed.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t edit'**
  String get timelineToolEditFailed;

  /// No description provided for @timelineToolPatchFilesMore.
  ///
  /// In en, this message translates to:
  /// **'{first}, and {more} more'**
  String timelineToolPatchFilesMore(String first, int more);

  /// No description provided for @timelineSessionNoteName.
  ///
  /// In en, this message translates to:
  /// **'session note'**
  String get timelineSessionNoteName;

  /// No description provided for @timelineToolCommandRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get timelineToolCommandRunning;

  /// No description provided for @timelineToolCommandFailed.
  ///
  /// In en, this message translates to:
  /// **'Command failed'**
  String get timelineToolCommandFailed;

  /// No description provided for @timelineToolStdinSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Wrote input'**
  String get timelineToolStdinSucceeded;

  /// No description provided for @timelineToolStdinRunning.
  ///
  /// In en, this message translates to:
  /// **'Writing input'**
  String get timelineToolStdinRunning;

  /// No description provided for @timelineToolStdinFailed.
  ///
  /// In en, this message translates to:
  /// **'Input not written'**
  String get timelineToolStdinFailed;

  /// No description provided for @timelineToolElapsedUnderSecond.
  ///
  /// In en, this message translates to:
  /// **'Took less than 1s'**
  String get timelineToolElapsedUnderSecond;

  /// No description provided for @timelineToolElapsedDuration.
  ///
  /// In en, this message translates to:
  /// **'Took {duration}'**
  String timelineToolElapsedDuration(String duration);

  /// No description provided for @timelineToolSearchSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Searched'**
  String get timelineToolSearchSucceeded;

  /// No description provided for @timelineToolSearchRunning.
  ///
  /// In en, this message translates to:
  /// **'Searching'**
  String get timelineToolSearchRunning;

  /// No description provided for @timelineToolSearchFailed.
  ///
  /// In en, this message translates to:
  /// **'Search failed'**
  String get timelineToolSearchFailed;

  /// No description provided for @timelineToolAgentSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Spawned subagent'**
  String get timelineToolAgentSucceeded;

  /// No description provided for @timelineToolAgentRunning.
  ///
  /// In en, this message translates to:
  /// **'Subagent running'**
  String get timelineToolAgentRunning;

  /// No description provided for @timelineToolAgentFailed.
  ///
  /// In en, this message translates to:
  /// **'Subagent failed'**
  String get timelineToolAgentFailed;

  /// No description provided for @timelineToolMessageSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Sent message'**
  String get timelineToolMessageSucceeded;

  /// No description provided for @timelineToolMessageRunning.
  ///
  /// In en, this message translates to:
  /// **'Sending message'**
  String get timelineToolMessageRunning;

  /// No description provided for @timelineToolMessageFailed.
  ///
  /// In en, this message translates to:
  /// **'Message not sent'**
  String get timelineToolMessageFailed;

  /// No description provided for @timelineToolCreateSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Created directory'**
  String get timelineToolCreateSucceeded;

  /// No description provided for @timelineToolCreateRunning.
  ///
  /// In en, this message translates to:
  /// **'Creating directory'**
  String get timelineToolCreateRunning;

  /// No description provided for @timelineToolCreateFailed.
  ///
  /// In en, this message translates to:
  /// **'Directory not created'**
  String get timelineToolCreateFailed;

  /// No description provided for @timelineToolDeleteSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Deleted'**
  String get timelineToolDeleteSucceeded;

  /// No description provided for @timelineToolDeleteRunning.
  ///
  /// In en, this message translates to:
  /// **'Deleting'**
  String get timelineToolDeleteRunning;

  /// No description provided for @timelineToolDeleteFailed.
  ///
  /// In en, this message translates to:
  /// **'Not deleted'**
  String get timelineToolDeleteFailed;

  /// No description provided for @timelineToolCopySucceeded.
  ///
  /// In en, this message translates to:
  /// **'Copied'**
  String get timelineToolCopySucceeded;

  /// No description provided for @timelineToolCopyRunning.
  ///
  /// In en, this message translates to:
  /// **'Copying'**
  String get timelineToolCopyRunning;

  /// No description provided for @timelineToolCopyFailed.
  ///
  /// In en, this message translates to:
  /// **'Not copied'**
  String get timelineToolCopyFailed;

  /// No description provided for @timelineToolMoveSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Moved'**
  String get timelineToolMoveSucceeded;

  /// No description provided for @timelineToolMoveRunning.
  ///
  /// In en, this message translates to:
  /// **'Moving'**
  String get timelineToolMoveRunning;

  /// No description provided for @timelineToolMoveFailed.
  ///
  /// In en, this message translates to:
  /// **'Not moved'**
  String get timelineToolMoveFailed;

  /// No description provided for @timelineToolFetchSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Fetched web page'**
  String get timelineToolFetchSucceeded;

  /// No description provided for @timelineToolFetchRunning.
  ///
  /// In en, this message translates to:
  /// **'Fetching web page'**
  String get timelineToolFetchRunning;

  /// No description provided for @timelineToolFetchFailed.
  ///
  /// In en, this message translates to:
  /// **'Web page not fetched'**
  String get timelineToolFetchFailed;

  /// No description provided for @timelineToolPlanSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Updated plan'**
  String get timelineToolPlanSucceeded;

  /// No description provided for @timelineToolPlanRunning.
  ///
  /// In en, this message translates to:
  /// **'Updating plan'**
  String get timelineToolPlanRunning;

  /// No description provided for @timelineToolPlanFailed.
  ///
  /// In en, this message translates to:
  /// **'Plan update failed'**
  String get timelineToolPlanFailed;

  /// No description provided for @timelineToolWorkflowSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Updated workflow'**
  String get timelineToolWorkflowSucceeded;

  /// No description provided for @timelineToolWorkflowRunning.
  ///
  /// In en, this message translates to:
  /// **'Updating workflow'**
  String get timelineToolWorkflowRunning;

  /// No description provided for @timelineToolWorkflowFailed.
  ///
  /// In en, this message translates to:
  /// **'Workflow update failed'**
  String get timelineToolWorkflowFailed;

  /// No description provided for @timelineToolLspSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Queried code'**
  String get timelineToolLspSucceeded;

  /// No description provided for @timelineToolLspRunning.
  ///
  /// In en, this message translates to:
  /// **'Querying code'**
  String get timelineToolLspRunning;

  /// No description provided for @timelineToolLspFailed.
  ///
  /// In en, this message translates to:
  /// **'Code query failed'**
  String get timelineToolLspFailed;

  /// No description provided for @timelineToolWaitSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Waited'**
  String get timelineToolWaitSucceeded;

  /// No description provided for @timelineToolWaitRunning.
  ///
  /// In en, this message translates to:
  /// **'Waiting'**
  String get timelineToolWaitRunning;

  /// No description provided for @timelineToolWaitFailed.
  ///
  /// In en, this message translates to:
  /// **'Wait failed'**
  String get timelineToolWaitFailed;

  /// No description provided for @timelineTurnStopped.
  ///
  /// In en, this message translates to:
  /// **'Turn stopped'**
  String get timelineTurnStopped;

  /// No description provided for @timelineTurnCancelled.
  ///
  /// In en, this message translates to:
  /// **'Turn cancelled'**
  String get timelineTurnCancelled;

  /// No description provided for @timelineTurnRuntimeShutdown.
  ///
  /// In en, this message translates to:
  /// **'Runtime shut down; turn stopped'**
  String get timelineTurnRuntimeShutdown;

  /// No description provided for @timelineTurnAgentClosed.
  ///
  /// In en, this message translates to:
  /// **'Agent closed; turn stopped'**
  String get timelineTurnAgentClosed;

  /// No description provided for @timelineTurnRecoveryStopped.
  ///
  /// In en, this message translates to:
  /// **'Turn stopped during recovery'**
  String get timelineTurnRecoveryStopped;

  /// No description provided for @timelineTurnCoalesced.
  ///
  /// In en, this message translates to:
  /// **'Turn merged into a later turn'**
  String get timelineTurnCoalesced;

  /// No description provided for @timelineToolFailed.
  ///
  /// In en, this message translates to:
  /// **'{name} failed'**
  String timelineToolFailed(String name);

  /// No description provided for @timelineToolDenied.
  ///
  /// In en, this message translates to:
  /// **'{name} denied'**
  String timelineToolDenied(String name);

  /// No description provided for @timelineToolCancelled.
  ///
  /// In en, this message translates to:
  /// **'{name} cancelled'**
  String timelineToolCancelled(String name);

  /// No description provided for @timelineToolAwaitingApproval.
  ///
  /// In en, this message translates to:
  /// **'{name} awaiting approval'**
  String timelineToolAwaitingApproval(String name);

  /// No description provided for @timelineToolRunning.
  ///
  /// In en, this message translates to:
  /// **'{name} running'**
  String timelineToolRunning(String name);

  /// No description provided for @timelineToolExitCode.
  ///
  /// In en, this message translates to:
  /// **'exit code {code}'**
  String timelineToolExitCode(int code);

  /// No description provided for @timelineToolTimedOut.
  ///
  /// In en, this message translates to:
  /// **'timed out'**
  String get timelineToolTimedOut;

  /// No description provided for @agentDetailStatusClosing.
  ///
  /// In en, this message translates to:
  /// **'Closing'**
  String get agentDetailStatusClosing;

  /// No description provided for @timelineToolQueued.
  ///
  /// In en, this message translates to:
  /// **'{name} queued'**
  String timelineToolQueued(String name);

  /// No description provided for @timelineToolCancelling.
  ///
  /// In en, this message translates to:
  /// **'{name} cancelling'**
  String timelineToolCancelling(String name);

  /// No description provided for @timelineToolInterrupted.
  ///
  /// In en, this message translates to:
  /// **'{name} stopped'**
  String timelineToolInterrupted(String name);

  /// No description provided for @timelineAgentSubagent.
  ///
  /// In en, this message translates to:
  /// **'Subagent'**
  String get timelineAgentSubagent;

  /// No description provided for @timelineAgentSubagentMessage.
  ///
  /// In en, this message translates to:
  /// **'Subagent message'**
  String get timelineAgentSubagentMessage;

  /// No description provided for @timelineAgentWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting for subagents'**
  String get timelineAgentWaiting;

  /// No description provided for @timelineAgentClose.
  ///
  /// In en, this message translates to:
  /// **'Close subagent'**
  String get timelineAgentClose;

  /// No description provided for @timelineTodoListFallback.
  ///
  /// In en, this message translates to:
  /// **'Todo list'**
  String get timelineTodoListFallback;

  /// No description provided for @timelineTodoPending.
  ///
  /// In en, this message translates to:
  /// **'Pending'**
  String get timelineTodoPending;

  /// No description provided for @timelineTodoInProgress.
  ///
  /// In en, this message translates to:
  /// **'In progress'**
  String get timelineTodoInProgress;

  /// No description provided for @timelineTodoCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get timelineTodoCompleted;

  /// No description provided for @interactionQuestionsTitle.
  ///
  /// In en, this message translates to:
  /// **'A few questions'**
  String get interactionQuestionsTitle;

  /// No description provided for @interactionLastQuestion.
  ///
  /// In en, this message translates to:
  /// **'Last question'**
  String get interactionLastQuestion;

  /// No description provided for @interactionContinueAfterAnswer.
  ///
  /// In en, this message translates to:
  /// **'Continue after answering'**
  String get interactionContinueAfterAnswer;

  /// No description provided for @timelineRolledBack.
  ///
  /// In en, this message translates to:
  /// **'Rolled back from active context'**
  String get timelineRolledBack;

  /// No description provided for @interactionSubmitEmptyAnswersHint.
  ///
  /// In en, this message translates to:
  /// **'Unanswered questions are submitted as empty arrays.'**
  String get interactionSubmitEmptyAnswersHint;

  /// No description provided for @interactionAnsweredPendingHint.
  ///
  /// In en, this message translates to:
  /// **'{answeredCount} answered · {pendingCount} pending'**
  String interactionAnsweredPendingHint(int answeredCount, int pendingCount);

  /// No description provided for @interactionPreviousQuestion.
  ///
  /// In en, this message translates to:
  /// **'Previous'**
  String get interactionPreviousQuestion;

  /// No description provided for @interactionNextQuestion.
  ///
  /// In en, this message translates to:
  /// **'Next'**
  String get interactionNextQuestion;

  /// No description provided for @interactionSubmitAnswers.
  ///
  /// In en, this message translates to:
  /// **'Submit answers'**
  String get interactionSubmitAnswers;

  /// No description provided for @interactionNeedInputTitle.
  ///
  /// In en, this message translates to:
  /// **'Input needed'**
  String get interactionNeedInputTitle;

  /// No description provided for @interactionAnswerHint.
  ///
  /// In en, this message translates to:
  /// **'anywork will use this answer to continue the current question.'**
  String get interactionAnswerHint;

  /// No description provided for @interactionAnswerButton.
  ///
  /// In en, this message translates to:
  /// **'Answer'**
  String get interactionAnswerButton;

  /// No description provided for @interactionAnswerLabel.
  ///
  /// In en, this message translates to:
  /// **'Answer'**
  String get interactionAnswerLabel;

  /// No description provided for @interactionQuestionProgress.
  ///
  /// In en, this message translates to:
  /// **'Question {current} / {total}'**
  String interactionQuestionProgress(int current, int total);

  /// No description provided for @interactionAnsweredCount.
  ///
  /// In en, this message translates to:
  /// **'{count} answered'**
  String interactionAnsweredCount(int count);

  /// No description provided for @interactionQuestionTooltip.
  ///
  /// In en, this message translates to:
  /// **'Question {index}'**
  String interactionQuestionTooltip(int index);

  /// No description provided for @interactionCopyQuestion.
  ///
  /// In en, this message translates to:
  /// **'Copy question'**
  String get interactionCopyQuestion;

  /// No description provided for @timelineUserInputCopyReceipt.
  ///
  /// In en, this message translates to:
  /// **'Copy Q&A'**
  String get timelineUserInputCopyReceipt;

  /// No description provided for @interactionQuestionFallback.
  ///
  /// In en, this message translates to:
  /// **'Question'**
  String get interactionQuestionFallback;

  /// No description provided for @interactionCustomAnswerLabel.
  ///
  /// In en, this message translates to:
  /// **'Custom answer'**
  String get interactionCustomAnswerLabel;

  /// No description provided for @interactionTextHint.
  ///
  /// In en, this message translates to:
  /// **'Enter your answer...'**
  String get interactionTextHint;

  /// No description provided for @interactionPermissionTitle.
  ///
  /// In en, this message translates to:
  /// **'Permission needed'**
  String get interactionPermissionTitle;

  /// No description provided for @interactionPermissionSubtitle.
  ///
  /// In en, this message translates to:
  /// **'anywork wants to run a tool call'**
  String get interactionPermissionSubtitle;

  /// No description provided for @interactionPermissionFooterHint.
  ///
  /// In en, this message translates to:
  /// **'The tool runs in the current working directory.'**
  String get interactionPermissionFooterHint;

  /// No description provided for @interactionReject.
  ///
  /// In en, this message translates to:
  /// **'Reject'**
  String get interactionReject;

  /// No description provided for @interactionApprove.
  ///
  /// In en, this message translates to:
  /// **'Approve'**
  String get interactionApprove;

  /// No description provided for @interactionReasonLabel.
  ///
  /// In en, this message translates to:
  /// **'Reason'**
  String get interactionReasonLabel;

  /// No description provided for @interactionPlanAwaitingConfirmation.
  ///
  /// In en, this message translates to:
  /// **'Awaiting confirmation'**
  String get interactionPlanAwaitingConfirmation;

  /// No description provided for @interactionPlanApproved.
  ///
  /// In en, this message translates to:
  /// **'Approved'**
  String get interactionPlanApproved;

  /// No description provided for @planDetailDrafting.
  ///
  /// In en, this message translates to:
  /// **'Drafting'**
  String get planDetailDrafting;

  /// No description provided for @planDetailRevisionRequested.
  ///
  /// In en, this message translates to:
  /// **'Changes requested'**
  String get planDetailRevisionRequested;

  /// No description provided for @planDecisionSubmitting.
  ///
  /// In en, this message translates to:
  /// **'Submitting your decision…'**
  String get planDecisionSubmitting;

  /// No description provided for @statusPlanEntry.
  ///
  /// In en, this message translates to:
  /// **'Plan'**
  String get statusPlanEntry;

  /// No description provided for @interactionPlanViewDetails.
  ///
  /// In en, this message translates to:
  /// **'View full plan'**
  String get interactionPlanViewDetails;

  /// No description provided for @interactionPlanCollapseDetails.
  ///
  /// In en, this message translates to:
  /// **'Collapse plan'**
  String get interactionPlanCollapseDetails;

  /// No description provided for @interactionPlanDetailsTitle.
  ///
  /// In en, this message translates to:
  /// **'Implementation plan'**
  String get interactionPlanDetailsTitle;

  /// No description provided for @interactionPlanConfirmFooterHint.
  ///
  /// In en, this message translates to:
  /// **'Confirming starts the document-editing checkpoint in {mode} mode.'**
  String interactionPlanConfirmFooterHint(String mode);

  /// No description provided for @interactionPlanAdjust.
  ///
  /// In en, this message translates to:
  /// **'Requested changes'**
  String get interactionPlanAdjust;

  /// No description provided for @interactionPlanConfirmAction.
  ///
  /// In en, this message translates to:
  /// **'Approve plan'**
  String get interactionPlanConfirmAction;

  /// No description provided for @interactionPlanAdjustHint.
  ///
  /// In en, this message translates to:
  /// **'Write what you would like to change…'**
  String get interactionPlanAdjustHint;

  /// No description provided for @interactionPlanAdjustSubmit.
  ///
  /// In en, this message translates to:
  /// **'Submit changes'**
  String get interactionPlanAdjustSubmit;

  /// No description provided for @planExpandReading.
  ///
  /// In en, this message translates to:
  /// **'Read full width'**
  String get planExpandReading;

  /// No description provided for @planRestoreSplit.
  ///
  /// In en, this message translates to:
  /// **'Restore side-by-side'**
  String get planRestoreSplit;

  /// No description provided for @planReceiptApproved.
  ///
  /// In en, this message translates to:
  /// **'Plan approved'**
  String get planReceiptApproved;

  /// No description provided for @planReceiptRevisionRequested.
  ///
  /// In en, this message translates to:
  /// **'Plan changes requested'**
  String get planReceiptRevisionRequested;

  /// No description provided for @planReceiptCancelled.
  ///
  /// In en, this message translates to:
  /// **'Plan confirmation cancelled'**
  String get planReceiptCancelled;

  /// No description provided for @planReceiptAnswered.
  ///
  /// In en, this message translates to:
  /// **'Plan confirmation answered'**
  String get planReceiptAnswered;

  /// No description provided for @planReceiptStatusCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get planReceiptStatusCancelled;

  /// No description provided for @planReceiptStatusAnswered.
  ///
  /// In en, this message translates to:
  /// **'Answered'**
  String get planReceiptStatusAnswered;

  /// No description provided for @planReceiptYourReply.
  ///
  /// In en, this message translates to:
  /// **'Your reply'**
  String get planReceiptYourReply;

  /// No description provided for @planReceiptYourFeedback.
  ///
  /// In en, this message translates to:
  /// **'Requested changes'**
  String get planReceiptYourFeedback;

  /// No description provided for @planReceiptApproveReply.
  ///
  /// In en, this message translates to:
  /// **'Approved this plan for execution'**
  String get planReceiptApproveReply;

  /// No description provided for @settingsAccountsTitle.
  ///
  /// In en, this message translates to:
  /// **'Accounts'**
  String get settingsAccountsTitle;

  /// No description provided for @settingsAccountsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Accounts, credentials, models, and usage'**
  String get settingsAccountsSubtitle;

  /// No description provided for @settingsRefreshUsage.
  ///
  /// In en, this message translates to:
  /// **'Refresh usage'**
  String get settingsRefreshUsage;

  /// No description provided for @settingsAddAccount.
  ///
  /// In en, this message translates to:
  /// **'Add account'**
  String get settingsAddAccount;

  /// No description provided for @settingsSearchAccounts.
  ///
  /// In en, this message translates to:
  /// **'Search accounts'**
  String get settingsSearchAccounts;

  /// No description provided for @settingsNoAccountsMatchTitle.
  ///
  /// In en, this message translates to:
  /// **'No accounts match this filter'**
  String get settingsNoAccountsMatchTitle;

  /// No description provided for @settingsNoAccountsMatchMessage.
  ///
  /// In en, this message translates to:
  /// **'Clear the search to see all configured accounts.'**
  String get settingsNoAccountsMatchMessage;

  /// No description provided for @settingsNoAccountsTitle.
  ///
  /// In en, this message translates to:
  /// **'No accounts found'**
  String get settingsNoAccountsTitle;

  /// No description provided for @settingsNoAccountsMessage.
  ///
  /// In en, this message translates to:
  /// **'Add an account to configure credentials and models.'**
  String get settingsNoAccountsMessage;

  /// No description provided for @settingsDefaultAccount.
  ///
  /// In en, this message translates to:
  /// **'Default account'**
  String get settingsDefaultAccount;

  /// No description provided for @settingsSetAsDefaultAccount.
  ///
  /// In en, this message translates to:
  /// **'Set as default'**
  String get settingsSetAsDefaultAccount;

  /// No description provided for @settingsOpenDetails.
  ///
  /// In en, this message translates to:
  /// **'Open details'**
  String get settingsOpenDetails;

  /// No description provided for @settingsAccountActions.
  ///
  /// In en, this message translates to:
  /// **'Account actions'**
  String get settingsAccountActions;

  /// No description provided for @settingsEditAccount.
  ///
  /// In en, this message translates to:
  /// **'Edit account'**
  String get settingsEditAccount;

  /// No description provided for @settingsDeleteAccount.
  ///
  /// In en, this message translates to:
  /// **'Delete account'**
  String get settingsDeleteAccount;

  /// No description provided for @settingsNoAccountSelected.
  ///
  /// In en, this message translates to:
  /// **'No account selected'**
  String get settingsNoAccountSelected;

  /// No description provided for @settingsAccountTitle.
  ///
  /// In en, this message translates to:
  /// **'Account'**
  String get settingsAccountTitle;

  /// No description provided for @settingsAccountModelsTitle.
  ///
  /// In en, this message translates to:
  /// **'Models'**
  String get settingsAccountModelsTitle;

  /// No description provided for @settingsAccountConnectionTitle.
  ///
  /// In en, this message translates to:
  /// **'Connection'**
  String get settingsAccountConnectionTitle;

  /// No description provided for @settingsAccountDefaultModelsTitle.
  ///
  /// In en, this message translates to:
  /// **'Default catalog (not yet synced)'**
  String get settingsAccountDefaultModelsTitle;

  /// No description provided for @settingsAccountCustomModelsTitle.
  ///
  /// In en, this message translates to:
  /// **'Manual models'**
  String get settingsAccountCustomModelsTitle;

  /// No description provided for @settingsAccountOnlineModelsTitle.
  ///
  /// In en, this message translates to:
  /// **'Online models'**
  String get settingsAccountOnlineModelsTitle;

  /// No description provided for @settingsNewAccount.
  ///
  /// In en, this message translates to:
  /// **'New account'**
  String get settingsNewAccount;

  /// No description provided for @accountNameDuplicate.
  ///
  /// In en, this message translates to:
  /// **'This account name is already in use'**
  String get accountNameDuplicate;

  /// No description provided for @accountUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Account unavailable'**
  String get accountUnavailable;

  /// No description provided for @statisticsSampleWindow.
  ///
  /// In en, this message translates to:
  /// **'Latest 3,000 valid samples'**
  String get statisticsSampleWindow;

  /// No description provided for @settingsAccountTemplate.
  ///
  /// In en, this message translates to:
  /// **'Account template'**
  String get settingsAccountTemplate;

  /// No description provided for @settingsCustomAccount.
  ///
  /// In en, this message translates to:
  /// **'Custom account'**
  String get settingsCustomAccount;

  /// No description provided for @settingsDefaultModel.
  ///
  /// In en, this message translates to:
  /// **'Default model'**
  String get settingsDefaultModel;

  /// No description provided for @settingsApiKey.
  ///
  /// In en, this message translates to:
  /// **'API key'**
  String get settingsApiKey;

  /// No description provided for @settingsApiKeyKeepCurrent.
  ///
  /// In en, this message translates to:
  /// **'API key (leave blank to keep current)'**
  String get settingsApiKeyKeepCurrent;

  /// No description provided for @settingsConfigured.
  ///
  /// In en, this message translates to:
  /// **'configured'**
  String get settingsConfigured;

  /// No description provided for @settingsMissing.
  ///
  /// In en, this message translates to:
  /// **'missing'**
  String get settingsMissing;

  /// No description provided for @settingsDisplayName.
  ///
  /// In en, this message translates to:
  /// **'Display name'**
  String get settingsDisplayName;

  /// No description provided for @settingsProtocolType.
  ///
  /// In en, this message translates to:
  /// **'Protocol type'**
  String get settingsProtocolType;

  /// No description provided for @settingsBaseUrl.
  ///
  /// In en, this message translates to:
  /// **'Base URL'**
  String get settingsBaseUrl;

  /// No description provided for @settingsModelId.
  ///
  /// In en, this message translates to:
  /// **'Model model_id'**
  String get settingsModelId;

  /// No description provided for @settingsReasoningEfforts.
  ///
  /// In en, this message translates to:
  /// **'Reasoning efforts'**
  String get settingsReasoningEfforts;

  /// No description provided for @settingsEdit.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get settingsEdit;

  /// No description provided for @settingsCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get settingsCancel;

  /// No description provided for @settingsSave.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get settingsSave;

  /// No description provided for @settingsAddModel.
  ///
  /// In en, this message translates to:
  /// **'Add model'**
  String get settingsAddModel;

  /// No description provided for @settingsRemoveModel.
  ///
  /// In en, this message translates to:
  /// **'Remove model'**
  String get settingsRemoveModel;

  /// No description provided for @settingsNoCustomModels.
  ///
  /// In en, this message translates to:
  /// **'No manual models'**
  String get settingsNoCustomModels;

  /// No description provided for @settingsNoOnlineModels.
  ///
  /// In en, this message translates to:
  /// **'No online models'**
  String get settingsNoOnlineModels;

  /// No description provided for @settingsNoBundledModels.
  ///
  /// In en, this message translates to:
  /// **'No bundled models'**
  String get settingsNoBundledModels;

  /// No description provided for @settingsModelOriginOnline.
  ///
  /// In en, this message translates to:
  /// **'Online'**
  String get settingsModelOriginOnline;

  /// No description provided for @settingsModelOriginBundled.
  ///
  /// In en, this message translates to:
  /// **'Bundled'**
  String get settingsModelOriginBundled;

  /// No description provided for @settingsModelOriginManual.
  ///
  /// In en, this message translates to:
  /// **'Manual'**
  String get settingsModelOriginManual;

  /// No description provided for @settingsRemoveManualModelConfirmTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete this manual model?'**
  String get settingsRemoveManualModelConfirmTitle;

  /// No description provided for @settingsRemoveManualModelConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'This cannot be undone. The model leaves the catalog, and its connection and compact overrides are cleared. History, bills, and session costs stay unchanged.'**
  String get settingsRemoveManualModelConfirmBody;

  /// No description provided for @settingsRemoveManualModelConfirmAction.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get settingsRemoveManualModelConfirmAction;

  /// No description provided for @settingsRemoveManualModelFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not delete this manual model.'**
  String get settingsRemoveManualModelFailed;

  /// No description provided for @settingsManualModelIdConflict.
  ///
  /// In en, this message translates to:
  /// **'A model with this model_id already exists in the online or bundled catalog.'**
  String get settingsManualModelIdConflict;

  /// No description provided for @settingsBundledModels.
  ///
  /// In en, this message translates to:
  /// **'{count} bundled'**
  String settingsBundledModels(int count);

  /// No description provided for @settingsDefaultBadge.
  ///
  /// In en, this message translates to:
  /// **'default'**
  String get settingsDefaultBadge;

  /// No description provided for @settingsReadyBadge.
  ///
  /// In en, this message translates to:
  /// **'ready'**
  String get settingsReadyBadge;

  /// No description provided for @settingsSetupBadge.
  ///
  /// In en, this message translates to:
  /// **'setup'**
  String get settingsSetupBadge;

  /// No description provided for @settingsUsageTitle.
  ///
  /// In en, this message translates to:
  /// **'Usage'**
  String get settingsUsageTitle;

  /// No description provided for @settingsUsageUpdated.
  ///
  /// In en, this message translates to:
  /// **'Updated {updatedAt}'**
  String settingsUsageUpdated(String updatedAt);

  /// No description provided for @settingsUsageAvailableBalance.
  ///
  /// In en, this message translates to:
  /// **'Available balance'**
  String get settingsUsageAvailableBalance;

  /// No description provided for @settingsUsageBalanceUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Balance unavailable'**
  String get settingsUsageBalanceUnavailable;

  /// No description provided for @settingsUsageBalanceSufficient.
  ///
  /// In en, this message translates to:
  /// **'Balance sufficient'**
  String get settingsUsageBalanceSufficient;

  /// No description provided for @settingsUsageBalanceInsufficient.
  ///
  /// In en, this message translates to:
  /// **'Insufficient balance'**
  String get settingsUsageBalanceInsufficient;

  /// No description provided for @settingsUsageTotalBalance.
  ///
  /// In en, this message translates to:
  /// **'Total available'**
  String get settingsUsageTotalBalance;

  /// No description provided for @settingsUsageGrantedBalance.
  ///
  /// In en, this message translates to:
  /// **'Granted balance'**
  String get settingsUsageGrantedBalance;

  /// No description provided for @settingsUsageToppedUpBalance.
  ///
  /// In en, this message translates to:
  /// **'Topped-up balance'**
  String get settingsUsageToppedUpBalance;

  /// No description provided for @settingsUsageGranted.
  ///
  /// In en, this message translates to:
  /// **'Granted {amount}'**
  String settingsUsageGranted(String amount);

  /// No description provided for @settingsUsageToppedUp.
  ///
  /// In en, this message translates to:
  /// **'Topped up {amount}'**
  String settingsUsageToppedUp(String amount);

  /// No description provided for @settingsUsageRefreshing.
  ///
  /// In en, this message translates to:
  /// **'Refreshing usage...'**
  String get settingsUsageRefreshing;

  /// No description provided for @settingsUsageChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking usage...'**
  String get settingsUsageChecking;

  /// No description provided for @settingsUsageCheckingShort.
  ///
  /// In en, this message translates to:
  /// **'Checking usage'**
  String get settingsUsageCheckingShort;

  /// No description provided for @settingsUsageNotLoaded.
  ///
  /// In en, this message translates to:
  /// **'Usage not loaded'**
  String get settingsUsageNotLoaded;

  /// No description provided for @settingsUsageUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Unsupported'**
  String get settingsUsageUnsupported;

  /// No description provided for @settingsUsageNotSupported.
  ///
  /// In en, this message translates to:
  /// **'Usage not supported'**
  String get settingsUsageNotSupported;

  /// No description provided for @settingsUsageMissingKey.
  ///
  /// In en, this message translates to:
  /// **'Missing key'**
  String get settingsUsageMissingKey;

  /// No description provided for @settingsUsageFailed.
  ///
  /// In en, this message translates to:
  /// **'Usage failed'**
  String get settingsUsageFailed;

  /// No description provided for @settingsUsageQueryFailed.
  ///
  /// In en, this message translates to:
  /// **'Usage query failed'**
  String get settingsUsageQueryFailed;

  /// No description provided for @settingsUsageApiKeyMissing.
  ///
  /// In en, this message translates to:
  /// **'Account API key is not configured'**
  String get settingsUsageApiKeyMissing;

  /// No description provided for @settingsUsageUnsupportedForAccount.
  ///
  /// In en, this message translates to:
  /// **'Usage is not supported for {accountName}'**
  String settingsUsageUnsupportedForAccount(String accountName);

  /// No description provided for @settingsUsageNotChecked.
  ///
  /// In en, this message translates to:
  /// **'Not checked'**
  String get settingsUsageNotChecked;

  /// No description provided for @settingsUsageUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Usage is unavailable'**
  String get settingsUsageUnavailable;

  /// No description provided for @settingsUsageError.
  ///
  /// In en, this message translates to:
  /// **'Could not load usage'**
  String get settingsUsageError;

  /// No description provided for @settingsUsageNoQuota.
  ///
  /// In en, this message translates to:
  /// **'No quota details returned.'**
  String get settingsUsageNoQuota;

  /// No description provided for @settingsUsageTools.
  ///
  /// In en, this message translates to:
  /// **'Tools'**
  String get settingsUsageTools;

  /// No description provided for @settingsUsageToken.
  ///
  /// In en, this message translates to:
  /// **'Token usage'**
  String get settingsUsageToken;

  /// No description provided for @settingsUsageSpend.
  ///
  /// In en, this message translates to:
  /// **'Spend'**
  String get settingsUsageSpend;

  /// No description provided for @settingsUsageRemaining.
  ///
  /// In en, this message translates to:
  /// **'Remaining'**
  String get settingsUsageRemaining;

  /// No description provided for @settingsUsageUsed.
  ///
  /// In en, this message translates to:
  /// **'Used'**
  String get settingsUsageUsed;

  /// No description provided for @settingsUsageFiveHourQuota.
  ///
  /// In en, this message translates to:
  /// **'5 hour quota'**
  String get settingsUsageFiveHourQuota;

  /// No description provided for @settingsUsageWeeklyQuota.
  ///
  /// In en, this message translates to:
  /// **'Weekly quota'**
  String get settingsUsageWeeklyQuota;

  /// No description provided for @settingsUsageMcpQuota.
  ///
  /// In en, this message translates to:
  /// **'MCP quota'**
  String get settingsUsageMcpQuota;

  /// No description provided for @settingsUsageQuota.
  ///
  /// In en, this message translates to:
  /// **'Quota'**
  String get settingsUsageQuota;

  /// No description provided for @settingsUsageQuotaRemaining.
  ///
  /// In en, this message translates to:
  /// **'{remaining} of {total} remaining'**
  String settingsUsageQuotaRemaining(String remaining, String total);

  /// No description provided for @settingsUsageQuotaUsed.
  ///
  /// In en, this message translates to:
  /// **'{current} of {total} used'**
  String settingsUsageQuotaUsed(String current, String total);

  /// No description provided for @settingsUsagePercentRemaining.
  ///
  /// In en, this message translates to:
  /// **'{percent} remaining'**
  String settingsUsagePercentRemaining(String percent);

  /// No description provided for @settingsUsageReset.
  ///
  /// In en, this message translates to:
  /// **'Reset {time}'**
  String settingsUsageReset(String time);

  /// No description provided for @settingsInstructionsTitle.
  ///
  /// In en, this message translates to:
  /// **'Instructions'**
  String get settingsInstructionsTitle;

  /// No description provided for @settingsInstructionsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Applies to every turn. Changes save automatically when you stop typing.'**
  String get settingsInstructionsSubtitle;

  /// No description provided for @settingsBaseInstructions.
  ///
  /// In en, this message translates to:
  /// **'Base instructions'**
  String get settingsBaseInstructions;

  /// No description provided for @settingsDeveloperInstructions.
  ///
  /// In en, this message translates to:
  /// **'Developer instructions'**
  String get settingsDeveloperInstructions;

  /// No description provided for @settingsUserContext.
  ///
  /// In en, this message translates to:
  /// **'User context'**
  String get settingsUserContext;

  /// No description provided for @settingsBaseInstructionsHint.
  ///
  /// In en, this message translates to:
  /// **'General rules for the assistant to follow'**
  String get settingsBaseInstructionsHint;

  /// No description provided for @settingsDeveloperInstructionsHint.
  ///
  /// In en, this message translates to:
  /// **'Development conventions, tools and verification steps'**
  String get settingsDeveloperInstructionsHint;

  /// No description provided for @settingsUserContextHint.
  ///
  /// In en, this message translates to:
  /// **'Your preferences and background for the assistant'**
  String get settingsUserContextHint;

  /// No description provided for @settingsSkillsTitle.
  ///
  /// In en, this message translates to:
  /// **'Skills'**
  String get settingsSkillsTitle;

  /// No description provided for @settingsSkillsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Project, user and system skills'**
  String get settingsSkillsSubtitle;

  /// No description provided for @settingsDiscover.
  ///
  /// In en, this message translates to:
  /// **'Discover'**
  String get settingsDiscover;

  /// No description provided for @settingsDiscovering.
  ///
  /// In en, this message translates to:
  /// **'Discovering'**
  String get settingsDiscovering;

  /// No description provided for @settingsFilterSkills.
  ///
  /// In en, this message translates to:
  /// **'Filter skills'**
  String get settingsFilterSkills;

  /// No description provided for @settingsOpenProjectToDiscoverSkills.
  ///
  /// In en, this message translates to:
  /// **'Open a project to discover skills'**
  String get settingsOpenProjectToDiscoverSkills;

  /// No description provided for @settingsNoSkillsMatchFilter.
  ///
  /// In en, this message translates to:
  /// **'No skills match this filter'**
  String get settingsNoSkillsMatchFilter;

  /// No description provided for @settingsSkillsDiscoverySources.
  ///
  /// In en, this message translates to:
  /// **'Skills are discovered from the selected workspace and configured user/system sources.'**
  String get settingsSkillsDiscoverySources;

  /// No description provided for @settingsClearSearchOrDiscoverAgain.
  ///
  /// In en, this message translates to:
  /// **'Clear the search or run discovery again.'**
  String get settingsClearSearchOrDiscoverAgain;

  /// No description provided for @settingsNoSkillsTitle.
  ///
  /// In en, this message translates to:
  /// **'No skills found'**
  String get settingsNoSkillsTitle;

  /// No description provided for @settingsNoSkillsMessage.
  ///
  /// In en, this message translates to:
  /// **'Try another filter or discover skills for this project.'**
  String get settingsNoSkillsMessage;

  /// No description provided for @settingsRoleExplorerDescription.
  ///
  /// In en, this message translates to:
  /// **'Explore code and collect context.'**
  String get settingsRoleExplorerDescription;

  /// No description provided for @settingsRolePlannerDescription.
  ///
  /// In en, this message translates to:
  /// **'Understand requests, plan work, coordinate subagents, integrate and verify results.'**
  String get settingsRolePlannerDescription;

  /// No description provided for @settingsRoleExecutorDescription.
  ///
  /// In en, this message translates to:
  /// **'Apply edits and run tools.'**
  String get settingsRoleExecutorDescription;

  /// No description provided for @settingsRoleWorktreeExecutorDescription.
  ///
  /// In en, this message translates to:
  /// **'Apply edits and run tools in an isolated Git worktree.'**
  String get settingsRoleWorktreeExecutorDescription;

  /// No description provided for @settingsRoleReviewerDescription.
  ///
  /// In en, this message translates to:
  /// **'Review results and verify risk.'**
  String get settingsRoleReviewerDescription;

  /// No description provided for @settingsRoleFallbackDescription.
  ///
  /// In en, this message translates to:
  /// **'Studio role'**
  String get settingsRoleFallbackDescription;

  /// No description provided for @settingsModelField.
  ///
  /// In en, this message translates to:
  /// **'Model'**
  String get settingsModelField;

  /// No description provided for @settingsMcpTitle.
  ///
  /// In en, this message translates to:
  /// **'MCP'**
  String get settingsMcpTitle;

  /// No description provided for @settingsMcpSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Model Context Protocol servers and inline endpoints.'**
  String get settingsMcpSubtitle;

  /// No description provided for @settingsMcpRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh'**
  String get settingsMcpRefresh;

  /// No description provided for @settingsMcpReconnect.
  ///
  /// In en, this message translates to:
  /// **'Reconnect'**
  String get settingsMcpReconnect;

  /// No description provided for @settingsMcpResetAll.
  ///
  /// In en, this message translates to:
  /// **'Reset all'**
  String get settingsMcpResetAll;

  /// No description provided for @settingsMcpResetConfirmTitle.
  ///
  /// In en, this message translates to:
  /// **'Reset all MCP servers?'**
  String get settingsMcpResetConfirmTitle;

  /// No description provided for @settingsMcpResetConfirmBody.
  ///
  /// In en, this message translates to:
  /// **'Every configured MCP connection will be rebuilt. Active turns keep their current leased generation.'**
  String get settingsMcpResetConfirmBody;

  /// No description provided for @settingsMcpResetConfirmAction.
  ///
  /// In en, this message translates to:
  /// **'Reset all'**
  String get settingsMcpResetConfirmAction;

  /// No description provided for @settingsEndpoint.
  ///
  /// In en, this message translates to:
  /// **'Endpoint'**
  String get settingsEndpoint;

  /// No description provided for @settingsMcpEmptyTitle.
  ///
  /// In en, this message translates to:
  /// **'No MCP servers'**
  String get settingsMcpEmptyTitle;

  /// No description provided for @settingsMcpEmptyMessage.
  ///
  /// In en, this message translates to:
  /// **'Configured MCP servers will appear here.'**
  String get settingsMcpEmptyMessage;

  /// No description provided for @settingsLspTitle.
  ///
  /// In en, this message translates to:
  /// **'Language servers'**
  String get settingsLspTitle;

  /// No description provided for @settingsLspSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Configuration sources and server status'**
  String get settingsLspSubtitle;

  /// No description provided for @settingsLspRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh'**
  String get settingsLspRefresh;

  /// No description provided for @settingsLspReload.
  ///
  /// In en, this message translates to:
  /// **'Probe project'**
  String get settingsLspReload;

  /// No description provided for @settingsLspReset.
  ///
  /// In en, this message translates to:
  /// **'Reset'**
  String get settingsLspReset;

  /// No description provided for @settingsLspResetWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Reset project root'**
  String get settingsLspResetWorkspace;

  /// No description provided for @settingsLspConfigurationMissing.
  ///
  /// In en, this message translates to:
  /// **'Configuration file not found'**
  String get settingsLspConfigurationMissing;

  /// No description provided for @settingsLspConfigurationHint.
  ///
  /// In en, this message translates to:
  /// **'Configure this server in .anywork/lsp/{id}.toml.'**
  String settingsLspConfigurationHint(Object id);

  /// No description provided for @settingsLspPhase.
  ///
  /// In en, this message translates to:
  /// **'Phase: {phase}'**
  String settingsLspPhase(Object phase);

  /// No description provided for @settingsLspPhaseLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading configuration'**
  String get settingsLspPhaseLoading;

  /// No description provided for @settingsLspPhaseProbing.
  ///
  /// In en, this message translates to:
  /// **'Probing'**
  String get settingsLspPhaseProbing;

  /// No description provided for @settingsLspPhaseStarting.
  ///
  /// In en, this message translates to:
  /// **'Starting'**
  String get settingsLspPhaseStarting;

  /// No description provided for @settingsLspPhaseInitializing.
  ///
  /// In en, this message translates to:
  /// **'Initializing'**
  String get settingsLspPhaseInitializing;

  /// No description provided for @settingsLspPhaseReady.
  ///
  /// In en, this message translates to:
  /// **'Ready'**
  String get settingsLspPhaseReady;

  /// No description provided for @settingsLspPhaseFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get settingsLspPhaseFailed;

  /// No description provided for @settingsLspPhaseStopped.
  ///
  /// In en, this message translates to:
  /// **'Stopped'**
  String get settingsLspPhaseStopped;

  /// No description provided for @settingsLspPhaseDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get settingsLspPhaseDisabled;

  /// No description provided for @settingsLspActivityIndexing.
  ///
  /// In en, this message translates to:
  /// **'Indexing'**
  String get settingsLspActivityIndexing;

  /// No description provided for @settingsLspActivityBusy.
  ///
  /// In en, this message translates to:
  /// **'Busy'**
  String get settingsLspActivityBusy;

  /// No description provided for @settingsLspEmptyTitle.
  ///
  /// In en, this message translates to:
  /// **'No language servers'**
  String get settingsLspEmptyTitle;

  /// No description provided for @settingsLspEmptyMessage.
  ///
  /// In en, this message translates to:
  /// **'Add an LSP configuration file to load and initialize a language server.'**
  String get settingsLspEmptyMessage;

  /// No description provided for @settingsSecurityTitle.
  ///
  /// In en, this message translates to:
  /// **'Security'**
  String get settingsSecurityTitle;

  /// No description provided for @settingsSecurityModeSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Tools always run with full access.'**
  String get settingsSecurityModeSubtitle;

  /// No description provided for @settingsCurrentMode.
  ///
  /// In en, this message translates to:
  /// **'Current: {mode}'**
  String settingsCurrentMode(String mode);

  /// No description provided for @settingsWorkspaceBoundary.
  ///
  /// In en, this message translates to:
  /// **'Workspace and worktree restrictions still apply.'**
  String get settingsWorkspaceBoundary;

  /// No description provided for @settingsGeneralTitle.
  ///
  /// In en, this message translates to:
  /// **'General'**
  String get settingsGeneralTitle;

  /// No description provided for @settingsSpeechGroup.
  ///
  /// In en, this message translates to:
  /// **'Speech'**
  String get settingsSpeechGroup;

  /// No description provided for @settingsSpeechRecognitionService.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek Speech Recognition'**
  String get settingsSpeechRecognitionService;

  /// No description provided for @settingsSpeechSynthesisService.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek Speech Synthesis'**
  String get settingsSpeechSynthesisService;

  /// No description provided for @settingsReadAloudVoice.
  ///
  /// In en, this message translates to:
  /// **'Read-aloud voice'**
  String get settingsReadAloudVoice;

  /// No description provided for @settingsReadAloudVoiceStella.
  ///
  /// In en, this message translates to:
  /// **'Stella'**
  String get settingsReadAloudVoiceStella;

  /// No description provided for @settingsReadAloudVoiceTide.
  ///
  /// In en, this message translates to:
  /// **'Tide'**
  String get settingsReadAloudVoiceTide;

  /// No description provided for @settingsSpeechBillingNotice.
  ///
  /// In en, this message translates to:
  /// **'Recordings or text are sent to the selected service and may incur charges.'**
  String get settingsSpeechBillingNotice;

  /// No description provided for @settingsInteractionSound.
  ///
  /// In en, this message translates to:
  /// **'Play a sound when I need to act'**
  String get settingsInteractionSound;

  /// No description provided for @settingsKeepScreenAwake.
  ///
  /// In en, this message translates to:
  /// **'Keep the screen awake while a conversation is working'**
  String get settingsKeepScreenAwake;

  /// No description provided for @settingsGeneralSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Interface preferences saved into the Studio store.'**
  String get settingsGeneralSubtitle;

  /// No description provided for @settingsFollowActiveTurn.
  ///
  /// In en, this message translates to:
  /// **'Follow active turn'**
  String get settingsFollowActiveTurn;

  /// No description provided for @settingsFollowActiveTurnSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Keep new timeline output pinned to the latest turn.'**
  String get settingsFollowActiveTurnSubtitle;

  /// No description provided for @settingsInterfaceLanguage.
  ///
  /// In en, this message translates to:
  /// **'Interface language'**
  String get settingsInterfaceLanguage;

  /// No description provided for @settingsInterfaceLanguageSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Change the interface language without changing conversation content.'**
  String get settingsInterfaceLanguageSubtitle;

  /// No description provided for @settingsLanguageSystem.
  ///
  /// In en, this message translates to:
  /// **'Follow system'**
  String get settingsLanguageSystem;

  /// No description provided for @settingsCompactTimeline.
  ///
  /// In en, this message translates to:
  /// **'Compact timeline'**
  String get settingsCompactTimeline;

  /// No description provided for @settingsCompactTimelineSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Reduce message spacing for denser reading.'**
  String get settingsCompactTimelineSubtitle;

  /// No description provided for @settingsWebSearchTitle.
  ///
  /// In en, this message translates to:
  /// **'Web search'**
  String get settingsWebSearchTitle;

  /// No description provided for @settingsWebSearchSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Search through an eligible OpenAI account. Changes apply from the next turn.'**
  String get settingsWebSearchSubtitle;

  /// No description provided for @settingsWebSearchConfiguredMode.
  ///
  /// In en, this message translates to:
  /// **'Configured mode'**
  String get settingsWebSearchConfiguredMode;

  /// No description provided for @settingsWebSearchEffectiveMode.
  ///
  /// In en, this message translates to:
  /// **'Effective mode'**
  String get settingsWebSearchEffectiveMode;

  /// No description provided for @settingsWebSearchAccount.
  ///
  /// In en, this message translates to:
  /// **'OpenAI account'**
  String get settingsWebSearchAccount;

  /// No description provided for @settingsWebSearchModel.
  ///
  /// In en, this message translates to:
  /// **'Search model'**
  String get settingsWebSearchModel;

  /// No description provided for @settingsWebSearchMode.
  ///
  /// In en, this message translates to:
  /// **'Mode'**
  String get settingsWebSearchMode;

  /// No description provided for @settingsWebSearchModeDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get settingsWebSearchModeDisabled;

  /// No description provided for @settingsWebSearchModeCached.
  ///
  /// In en, this message translates to:
  /// **'Cached'**
  String get settingsWebSearchModeCached;

  /// No description provided for @settingsWebSearchModeIndexed.
  ///
  /// In en, this message translates to:
  /// **'Indexed'**
  String get settingsWebSearchModeIndexed;

  /// No description provided for @settingsWebSearchModeLive.
  ///
  /// In en, this message translates to:
  /// **'Live'**
  String get settingsWebSearchModeLive;

  /// No description provided for @settingsWebSearchContextSize.
  ///
  /// In en, this message translates to:
  /// **'Context size'**
  String get settingsWebSearchContextSize;

  /// No description provided for @settingsWebSearchContextLow.
  ///
  /// In en, this message translates to:
  /// **'Low'**
  String get settingsWebSearchContextLow;

  /// No description provided for @settingsWebSearchContextMedium.
  ///
  /// In en, this message translates to:
  /// **'Medium'**
  String get settingsWebSearchContextMedium;

  /// No description provided for @settingsWebSearchContextHigh.
  ///
  /// In en, this message translates to:
  /// **'High'**
  String get settingsWebSearchContextHigh;

  /// No description provided for @settingsServiceDefault.
  ///
  /// In en, this message translates to:
  /// **'Service default'**
  String get settingsServiceDefault;

  /// No description provided for @settingsWebSearchAllowedDomains.
  ///
  /// In en, this message translates to:
  /// **'Allowed domains'**
  String get settingsWebSearchAllowedDomains;

  /// No description provided for @settingsWebSearchDomainsHint.
  ///
  /// In en, this message translates to:
  /// **'example.com, docs.example.com'**
  String get settingsWebSearchDomainsHint;

  /// No description provided for @settingsWebSearchCountry.
  ///
  /// In en, this message translates to:
  /// **'Country'**
  String get settingsWebSearchCountry;

  /// No description provided for @settingsWebSearchRegion.
  ///
  /// In en, this message translates to:
  /// **'Region'**
  String get settingsWebSearchRegion;

  /// No description provided for @settingsWebSearchCity.
  ///
  /// In en, this message translates to:
  /// **'City'**
  String get settingsWebSearchCity;

  /// No description provided for @settingsWebSearchTimezone.
  ///
  /// In en, this message translates to:
  /// **'Timezone'**
  String get settingsWebSearchTimezone;

  /// No description provided for @settingsWebSearchAvailable.
  ///
  /// In en, this message translates to:
  /// **'Available'**
  String get settingsWebSearchAvailable;

  /// No description provided for @settingsWebSearchDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get settingsWebSearchDisabled;

  /// No description provided for @settingsWebSearchMissingCredential.
  ///
  /// In en, this message translates to:
  /// **'Missing credential'**
  String get settingsWebSearchMissingCredential;

  /// No description provided for @settingsWebSearchUnsupportedAccount.
  ///
  /// In en, this message translates to:
  /// **'Unsupported account'**
  String get settingsWebSearchUnsupportedAccount;

  /// No description provided for @settingsWebSearchUnsupportedModel.
  ///
  /// In en, this message translates to:
  /// **'Unsupported model'**
  String get settingsWebSearchUnsupportedModel;

  /// No description provided for @settingsWebSearchMissingCredentialReason.
  ///
  /// In en, this message translates to:
  /// **'No credentialed account originating from the OpenAI template is available. Remote web search is fully disabled.'**
  String get settingsWebSearchMissingCredentialReason;

  /// No description provided for @settingsWebSearchUnsupportedAccountReason.
  ///
  /// In en, this message translates to:
  /// **'The current account does not expose this web search backend.'**
  String get settingsWebSearchUnsupportedAccountReason;

  /// No description provided for @settingsWebSearchUnsupportedModelReason.
  ///
  /// In en, this message translates to:
  /// **'The current route cannot expose either the function tool or hosted web search.'**
  String get settingsWebSearchUnsupportedModelReason;

  /// No description provided for @settingsNotAvailable.
  ///
  /// In en, this message translates to:
  /// **'Not available'**
  String get settingsNotAvailable;

  /// No description provided for @settingsSaveWebSearch.
  ///
  /// In en, this message translates to:
  /// **'Save web search'**
  String get settingsSaveWebSearch;

  /// No description provided for @settingsWebSearchUnsaved.
  ///
  /// In en, this message translates to:
  /// **'Unsaved search settings'**
  String get settingsWebSearchUnsaved;

  /// No description provided for @settingsDeepSeekWebSearchTitle.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek native web search'**
  String get settingsDeepSeekWebSearchTitle;

  /// No description provided for @settingsDeepSeekWebSearchSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Other available web search is tried first; DeepSeek web search is used only as a billed fallback when other search is unconfigured, unavailable, or fails. Search and fetch are billed per request.'**
  String get settingsDeepSeekWebSearchSubtitle;

  /// No description provided for @settingsDeepSeekWebSearchAccount.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek account'**
  String get settingsDeepSeekWebSearchAccount;

  /// No description provided for @settingsDeepSeekWebSearchConfigured.
  ///
  /// In en, this message translates to:
  /// **'Search configured'**
  String get settingsDeepSeekWebSearchConfigured;

  /// No description provided for @settingsDeepSeekWebSearchEffective.
  ///
  /// In en, this message translates to:
  /// **'Search effective'**
  String get settingsDeepSeekWebSearchEffective;

  /// No description provided for @settingsDeepSeekWebSearchEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get settingsDeepSeekWebSearchEnabled;

  /// No description provided for @settingsDeepSeekWebSearchEnableLabel.
  ///
  /// In en, this message translates to:
  /// **'Web search'**
  String get settingsDeepSeekWebSearchEnableLabel;

  /// No description provided for @settingsDeepSeekWebFetchEnableLabel.
  ///
  /// In en, this message translates to:
  /// **'Page fetch'**
  String get settingsDeepSeekWebFetchEnableLabel;

  /// No description provided for @settingsDeepSeekWebFetchConfigured.
  ///
  /// In en, this message translates to:
  /// **'Fetch configured'**
  String get settingsDeepSeekWebFetchConfigured;

  /// No description provided for @settingsDeepSeekWebFetchEffective.
  ///
  /// In en, this message translates to:
  /// **'Fetch effective'**
  String get settingsDeepSeekWebFetchEffective;

  /// No description provided for @settingsStudioUpdateTitle.
  ///
  /// In en, this message translates to:
  /// **'anywork update'**
  String get settingsStudioUpdateTitle;

  /// No description provided for @settingsStudioUpdateDisabled.
  ///
  /// In en, this message translates to:
  /// **'Version {version}. Automatic updates are unavailable for this platform or build.'**
  String settingsStudioUpdateDisabled(String version);

  /// No description provided for @settingsStudioUpdateCurrent.
  ///
  /// In en, this message translates to:
  /// **'Current version: {version}'**
  String settingsStudioUpdateCurrent(String version);

  /// No description provided for @settingsStudioUpdateChecking.
  ///
  /// In en, this message translates to:
  /// **'Version {version}. Checking for updates...'**
  String settingsStudioUpdateChecking(String version);

  /// No description provided for @settingsStudioUpdateLatest.
  ///
  /// In en, this message translates to:
  /// **'Version {version} is up to date.'**
  String settingsStudioUpdateLatest(String version);

  /// No description provided for @settingsStudioUpdateAvailable.
  ///
  /// In en, this message translates to:
  /// **'Version {current} is installed. Version {latest} is available.'**
  String settingsStudioUpdateAvailable(String current, String latest);

  /// No description provided for @settingsStudioUpdateDownloading.
  ///
  /// In en, this message translates to:
  /// **'Downloading version {version}: {progress}%'**
  String settingsStudioUpdateDownloading(String version, int progress);

  /// No description provided for @settingsStudioUpdateVerifying.
  ///
  /// In en, this message translates to:
  /// **'Verifying version {version}...'**
  String settingsStudioUpdateVerifying(String version);

  /// No description provided for @settingsStudioUpdateInstallerLaunched.
  ///
  /// In en, this message translates to:
  /// **'Installer for version {version} started.'**
  String settingsStudioUpdateInstallerLaunched(String version);

  /// No description provided for @settingsStudioUpdateFailed.
  ///
  /// In en, this message translates to:
  /// **'Update failed: {error}'**
  String settingsStudioUpdateFailed(String error);

  /// No description provided for @settingsStudioUpdatePreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing update…'**
  String get settingsStudioUpdatePreparing;

  /// No description provided for @settingsStudioUpdateWhenReady.
  ///
  /// In en, this message translates to:
  /// **'Install and restart when ready'**
  String get settingsStudioUpdateWhenReady;

  /// No description provided for @settingsStudioUpdateCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling update…'**
  String get settingsStudioUpdateCancelling;

  /// No description provided for @settingsStudioUpdateCancelled.
  ///
  /// In en, this message translates to:
  /// **'Update cancelled. You can retry anytime.'**
  String get settingsStudioUpdateCancelled;

  /// No description provided for @settingsStudioUpdateCheck.
  ///
  /// In en, this message translates to:
  /// **'Check for updates'**
  String get settingsStudioUpdateCheck;

  /// No description provided for @settingsStudioUpdateInstall.
  ///
  /// In en, this message translates to:
  /// **'Download, install and restart'**
  String get settingsStudioUpdateInstall;

  /// No description provided for @settingsStudioUpdateRestart.
  ///
  /// In en, this message translates to:
  /// **'Install and restart'**
  String get settingsStudioUpdateRestart;

  /// No description provided for @settingsStudioUpdateReady.
  ///
  /// In en, this message translates to:
  /// **'Version {version} is downloaded and will install when you close anywork.'**
  String settingsStudioUpdateReady(String version);

  /// No description provided for @settingsStudioUpdateReleaseNotes.
  ///
  /// In en, this message translates to:
  /// **'Release notes'**
  String get settingsStudioUpdateReleaseNotes;

  /// No description provided for @timelineWebSearchTitle.
  ///
  /// In en, this message translates to:
  /// **'Web search'**
  String get timelineWebSearchTitle;

  /// No description provided for @timelineWebSearchSearching.
  ///
  /// In en, this message translates to:
  /// **'Searching the web'**
  String get timelineWebSearchSearching;

  /// No description provided for @timelineWebSearchOpening.
  ///
  /// In en, this message translates to:
  /// **'Opening a web page'**
  String get timelineWebSearchOpening;

  /// No description provided for @timelineWebSearchFinding.
  ///
  /// In en, this message translates to:
  /// **'Finding text on a page'**
  String get timelineWebSearchFinding;

  /// No description provided for @timelineWebSearchSearched.
  ///
  /// In en, this message translates to:
  /// **'Searched the web'**
  String get timelineWebSearchSearched;

  /// No description provided for @timelineWebSearchOpened.
  ///
  /// In en, this message translates to:
  /// **'Opened a web page'**
  String get timelineWebSearchOpened;

  /// No description provided for @timelineWebSearchFound.
  ///
  /// In en, this message translates to:
  /// **'Searched page text'**
  String get timelineWebSearchFound;

  /// No description provided for @timelineWebSearchFailed.
  ///
  /// In en, this message translates to:
  /// **'Web search failed'**
  String get timelineWebSearchFailed;

  /// No description provided for @timelineWebSearchOpenFailed.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t open a web page'**
  String get timelineWebSearchOpenFailed;

  /// No description provided for @timelineWebSearchFindFailed.
  ///
  /// In en, this message translates to:
  /// **'Page search failed'**
  String get timelineWebSearchFindFailed;

  /// No description provided for @timelineWebSearchResults.
  ///
  /// In en, this message translates to:
  /// **'Result links'**
  String get timelineWebSearchResults;

  /// No description provided for @timelineLspQueryTitle.
  ///
  /// In en, this message translates to:
  /// **'LSP query'**
  String get timelineLspQueryTitle;

  /// No description provided for @timelineLspQueryTitleWithDetail.
  ///
  /// In en, this message translates to:
  /// **'LSP query · {detail}'**
  String timelineLspQueryTitleWithDetail(String detail);

  /// No description provided for @timelineLspCapabilitiesTitle.
  ///
  /// In en, this message translates to:
  /// **'LSP capabilities'**
  String get timelineLspCapabilitiesTitle;

  /// No description provided for @modalityText.
  ///
  /// In en, this message translates to:
  /// **'Text'**
  String get modalityText;

  /// No description provided for @modalityImage.
  ///
  /// In en, this message translates to:
  /// **'Vision'**
  String get modalityImage;

  /// No description provided for @modalityAudio.
  ///
  /// In en, this message translates to:
  /// **'Audio'**
  String get modalityAudio;

  /// No description provided for @modalityVideo.
  ///
  /// In en, this message translates to:
  /// **'Video'**
  String get modalityVideo;

  /// No description provided for @modalityFile.
  ///
  /// In en, this message translates to:
  /// **'File'**
  String get modalityFile;

  /// No description provided for @composerAddUrlTitle.
  ///
  /// In en, this message translates to:
  /// **'Add URL'**
  String get composerAddUrlTitle;

  /// No description provided for @composerAddUrlConfirm.
  ///
  /// In en, this message translates to:
  /// **'Add'**
  String get composerAddUrlConfirm;

  /// No description provided for @composerAttachmentAddTooltip.
  ///
  /// In en, this message translates to:
  /// **'Add attachment'**
  String get composerAttachmentAddTooltip;

  /// No description provided for @composerAttachmentUnsupportedTooltip.
  ///
  /// In en, this message translates to:
  /// **'The current model does not support attachments'**
  String get composerAttachmentUnsupportedTooltip;

  /// No description provided for @composerAttachmentPickLocal.
  ///
  /// In en, this message translates to:
  /// **'Choose local files'**
  String get composerAttachmentPickLocal;

  /// No description provided for @composerAttachmentRemoveTooltip.
  ///
  /// In en, this message translates to:
  /// **'Remove'**
  String get composerAttachmentRemoveTooltip;

  /// No description provided for @composerClipboardImageUnsupported.
  ///
  /// In en, this message translates to:
  /// **'The current model does not support pasted images.'**
  String get composerClipboardImageUnsupported;

  /// No description provided for @composerClipboardReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to read the clipboard.'**
  String get composerClipboardReadFailed;

  /// No description provided for @composerClipboardImageProcessingFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to process the clipboard image. Check that it is valid and within the safety limits.'**
  String get composerClipboardImageProcessingFailed;

  /// No description provided for @settingsModelOutputCapabilities.
  ///
  /// In en, this message translates to:
  /// **'Outputs: {capabilities}'**
  String settingsModelOutputCapabilities(String capabilities);

  /// No description provided for @settingsAgentsTitle.
  ///
  /// In en, this message translates to:
  /// **'Agent Profiles'**
  String get settingsAgentsTitle;

  /// No description provided for @settingsAgentsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Enable and configure subagents by purpose; directory mode restricts built-in file writes, not OS access.'**
  String get settingsAgentsSubtitle;

  /// No description provided for @settingsAgentsAddUserProfile.
  ///
  /// In en, this message translates to:
  /// **'Add user profile'**
  String get settingsAgentsAddUserProfile;

  /// No description provided for @settingsAgentsEditTooltip.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get settingsAgentsEditTooltip;

  /// No description provided for @settingsWorktreeRecoveryTitle.
  ///
  /// In en, this message translates to:
  /// **'Workspace checks ({count})'**
  String settingsWorktreeRecoveryTitle(int count);

  /// No description provided for @sidebarOriginalWorkspace.
  ///
  /// In en, this message translates to:
  /// **'View original workspace'**
  String get sidebarOriginalWorkspace;

  /// No description provided for @sidebarOriginalWorkspaceUnknown.
  ///
  /// In en, this message translates to:
  /// **'No original workspace was recorded for this session.'**
  String get sidebarOriginalWorkspaceUnknown;

  /// No description provided for @settingsWorktreeBase.
  ///
  /// In en, this message translates to:
  /// **'base {commit}'**
  String settingsWorktreeBase(String commit);

  /// No description provided for @settingsWorktreeHead.
  ///
  /// In en, this message translates to:
  /// **'head {commit}'**
  String settingsWorktreeHead(String commit);

  /// No description provided for @settingsWorktreeHeadUnavailable.
  ///
  /// In en, this message translates to:
  /// **'head unavailable'**
  String get settingsWorktreeHeadUnavailable;

  /// No description provided for @settingsWorktreeChangedFiles.
  ///
  /// In en, this message translates to:
  /// **'Pending Git changes: {files}'**
  String settingsWorktreeChangedFiles(String files);

  /// No description provided for @settingsWorktreeIgnoredFiles.
  ///
  /// In en, this message translates to:
  /// **'Ignored local files: {files}'**
  String settingsWorktreeIgnoredFiles(String files);

  /// No description provided for @settingsWorktreeCleanup.
  ///
  /// In en, this message translates to:
  /// **'Remove worktree (keep branch)'**
  String get settingsWorktreeCleanup;

  /// No description provided for @settingsWorktreeOwnerSession.
  ///
  /// In en, this message translates to:
  /// **'Session worktree'**
  String get settingsWorktreeOwnerSession;

  /// No description provided for @settingsWorktreeOwnerChild.
  ///
  /// In en, this message translates to:
  /// **'Child agent worktree'**
  String get settingsWorktreeOwnerChild;

  /// No description provided for @settingsAgentProfileAddTitle.
  ///
  /// In en, this message translates to:
  /// **'Add user agent profile'**
  String get settingsAgentProfileAddTitle;

  /// No description provided for @settingsAgentProfileEditTitle.
  ///
  /// In en, this message translates to:
  /// **'Edit user agent profile'**
  String get settingsAgentProfileEditTitle;

  /// No description provided for @settingsAgentProfileIdField.
  ///
  /// In en, this message translates to:
  /// **'Agent ID'**
  String get settingsAgentProfileIdField;

  /// No description provided for @settingsAgentProfileDisplayNameField.
  ///
  /// In en, this message translates to:
  /// **'Display name'**
  String get settingsAgentProfileDisplayNameField;

  /// No description provided for @settingsAgentProfileDescriptionField.
  ///
  /// In en, this message translates to:
  /// **'Description'**
  String get settingsAgentProfileDescriptionField;

  /// No description provided for @settingsAgentProfileWhenToUseField.
  ///
  /// In en, this message translates to:
  /// **'Best for'**
  String get settingsAgentProfileWhenToUseField;

  /// No description provided for @settingsAgentProfileInstructionsField.
  ///
  /// In en, this message translates to:
  /// **'System instructions'**
  String get settingsAgentProfileInstructionsField;

  /// No description provided for @settingsAgentProfileAccountField.
  ///
  /// In en, this message translates to:
  /// **'Account'**
  String get settingsAgentProfileAccountField;

  /// No description provided for @agentBackendLabel.
  ///
  /// In en, this message translates to:
  /// **'Backend'**
  String get agentBackendLabel;

  /// No description provided for @settingsAgentProfileAcpAccountField.
  ///
  /// In en, this message translates to:
  /// **'ACP connection'**
  String get settingsAgentProfileAcpAccountField;

  /// No description provided for @settingsAgentProfileOpenAcpAccounts.
  ///
  /// In en, this message translates to:
  /// **'Open ACP account settings'**
  String get settingsAgentProfileOpenAcpAccounts;

  /// No description provided for @settingsAgentProfileAcpAccountDisabled.
  ///
  /// In en, this message translates to:
  /// **'{name} (disabled)'**
  String settingsAgentProfileAcpAccountDisabled(String name);

  /// No description provided for @settingsAgentProfileAcpAccountUnverified.
  ///
  /// In en, this message translates to:
  /// **'Not verified against account settings'**
  String get settingsAgentProfileAcpAccountUnverified;

  /// No description provided for @settingsAgentProfileEffortDefault.
  ///
  /// In en, this message translates to:
  /// **'Use model default'**
  String get settingsAgentProfileEffortDefault;

  /// No description provided for @settingsAgentProfileWorkspaceModeField.
  ///
  /// In en, this message translates to:
  /// **'Workspace mode'**
  String get settingsAgentProfileWorkspaceModeField;

  /// No description provided for @settingsAgentWorkspaceModeUnrestricted.
  ///
  /// In en, this message translates to:
  /// **'Unrestricted'**
  String get settingsAgentWorkspaceModeUnrestricted;

  /// No description provided for @settingsAgentWorkspaceModeDirectory.
  ///
  /// In en, this message translates to:
  /// **'Directory'**
  String get settingsAgentWorkspaceModeDirectory;

  /// No description provided for @settingsAgentWorkspaceModeWorktree.
  ///
  /// In en, this message translates to:
  /// **'Worktree'**
  String get settingsAgentWorkspaceModeWorktree;

  /// No description provided for @settingsAgentWorkspaceModeReview.
  ///
  /// In en, this message translates to:
  /// **'Review'**
  String get settingsAgentWorkspaceModeReview;

  /// No description provided for @settingsAgentProfileWorkspaceDirectoryHint.
  ///
  /// In en, this message translates to:
  /// **'Directory mode limits built-in file writes to the project only; it is not an OS sandbox, and shell, Git, and MCP can still bypass it.'**
  String get settingsAgentProfileWorkspaceDirectoryHint;

  /// No description provided for @settingsAgentProfileWorkspaceReviewHint.
  ///
  /// In en, this message translates to:
  /// **'Review mode requires the reviewed agent ID at dispatch time and adopts that agent\'s workspace and boundary; system instructions keep it review-only.'**
  String get settingsAgentProfileWorkspaceReviewHint;

  /// No description provided for @settingsAgentProfileEnabledTitle.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get settingsAgentProfileEnabledTitle;

  /// No description provided for @settingsAgentProfileEnabledSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Disabled profiles keep their TOML file but no longer appear in the agent tool catalog.'**
  String get settingsAgentProfileEnabledSubtitle;

  /// No description provided for @settingsAgentProfileRequired.
  ///
  /// In en, this message translates to:
  /// **'Required'**
  String get settingsAgentProfileRequired;

  /// No description provided for @settingsServiceCapabilitiesTitle.
  ///
  /// In en, this message translates to:
  /// **'Service capabilities'**
  String get settingsServiceCapabilitiesTitle;

  /// No description provided for @settingsCapabilitySourceField.
  ///
  /// In en, this message translates to:
  /// **'Capability source'**
  String get settingsCapabilitySourceField;

  /// No description provided for @settingsCapabilitySourceTemplate.
  ///
  /// In en, this message translates to:
  /// **'Follow template defaults'**
  String get settingsCapabilitySourceTemplate;

  /// No description provided for @settingsCapabilitySourceExplicit.
  ///
  /// In en, this message translates to:
  /// **'Explicit override'**
  String get settingsCapabilitySourceExplicit;

  /// No description provided for @settingsHostedWebSearchField.
  ///
  /// In en, this message translates to:
  /// **'Hosted Web Search'**
  String get settingsHostedWebSearchField;

  /// No description provided for @settingsHostedWebSearchDialectField.
  ///
  /// In en, this message translates to:
  /// **'Hosted Web Search dialect'**
  String get settingsHostedWebSearchDialectField;

  /// No description provided for @settingsStandaloneWebSearchField.
  ///
  /// In en, this message translates to:
  /// **'Standalone Web Search'**
  String get settingsStandaloneWebSearchField;

  /// No description provided for @settingsProgrammaticToolCallingField.
  ///
  /// In en, this message translates to:
  /// **'Programmatic Tool Calling'**
  String get settingsProgrammaticToolCallingField;

  /// No description provided for @settingsCapabilityEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get settingsCapabilityEnabled;

  /// No description provided for @settingsCapabilityDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get settingsCapabilityDisabled;

  /// No description provided for @settingsDefaultConnectionField.
  ///
  /// In en, this message translates to:
  /// **'Default connection'**
  String get settingsDefaultConnectionField;

  /// No description provided for @settingsCurrentConnectionField.
  ///
  /// In en, this message translates to:
  /// **'Current connection'**
  String get settingsCurrentConnectionField;

  /// No description provided for @settingsSupportedConnectionsLabel.
  ///
  /// In en, this message translates to:
  /// **'Supported connections'**
  String get settingsSupportedConnectionsLabel;

  /// No description provided for @settingsAgentRoutesTitle.
  ///
  /// In en, this message translates to:
  /// **'System agent model routing'**
  String get settingsAgentRoutesTitle;

  /// No description provided for @settingsStateChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking'**
  String get settingsStateChecking;

  /// No description provided for @settingsStateAvailable.
  ///
  /// In en, this message translates to:
  /// **'Available'**
  String get settingsStateAvailable;

  /// No description provided for @settingsStateUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Unavailable'**
  String get settingsStateUnavailable;

  /// No description provided for @settingsStateDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get settingsStateDisabled;

  /// No description provided for @settingsMcpStateMissingCredential.
  ///
  /// In en, this message translates to:
  /// **'Missing credential'**
  String get settingsMcpStateMissingCredential;

  /// No description provided for @settingsLspActivityIdle.
  ///
  /// In en, this message translates to:
  /// **'Idle'**
  String get settingsLspActivityIdle;

  /// No description provided for @roleExplorer.
  ///
  /// In en, this message translates to:
  /// **'Explorer'**
  String get roleExplorer;

  /// No description provided for @rolePlanner.
  ///
  /// In en, this message translates to:
  /// **'Main agent'**
  String get rolePlanner;

  /// No description provided for @roleExecutor.
  ///
  /// In en, this message translates to:
  /// **'Executor'**
  String get roleExecutor;

  /// No description provided for @roleWorktreeExecutor.
  ///
  /// In en, this message translates to:
  /// **'Worktree executor'**
  String get roleWorktreeExecutor;

  /// No description provided for @roleReviewer.
  ///
  /// In en, this message translates to:
  /// **'Reviewer'**
  String get roleReviewer;

  /// No description provided for @roleEmpty.
  ///
  /// In en, this message translates to:
  /// **'Agent'**
  String get roleEmpty;

  /// No description provided for @settingsNoCharge.
  ///
  /// In en, this message translates to:
  /// **'No charge'**
  String get settingsNoCharge;

  /// No description provided for @settingsNoChargeHelp.
  ///
  /// In en, this message translates to:
  /// **'On: declare future model calls on this account as not charged. Off: clear the billing override and restore automatic classification. Token, cache and performance statistics and model reference prices are preserved. Other categories estimate costs when prices and usage are available.'**
  String get settingsNoChargeHelp;

  /// No description provided for @settingsModelAdvanced.
  ///
  /// In en, this message translates to:
  /// **'Optional model settings'**
  String get settingsModelAdvanced;

  /// No description provided for @settingsContextBudget.
  ///
  /// In en, this message translates to:
  /// **'Context budget (tokens)'**
  String get settingsContextBudget;

  /// No description provided for @settingsOutputBudget.
  ///
  /// In en, this message translates to:
  /// **'Maximum output (tokens)'**
  String get settingsOutputBudget;

  /// No description provided for @settingsModelAutoCompactTitle.
  ///
  /// In en, this message translates to:
  /// **'Context compaction threshold'**
  String get settingsModelAutoCompactTitle;

  /// No description provided for @settingsModelAutoCompactRestore.
  ///
  /// In en, this message translates to:
  /// **'Reset to automatic'**
  String get settingsModelAutoCompactRestore;

  /// No description provided for @settingsModelAutoCompactSaving.
  ///
  /// In en, this message translates to:
  /// **'Applying automatically…'**
  String get settingsModelAutoCompactSaving;

  /// No description provided for @settingsModelAutoCompactSaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not apply. Your input is kept.'**
  String get settingsModelAutoCompactSaveFailed;

  /// No description provided for @settingsModelAutoCompactRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get settingsModelAutoCompactRetry;

  /// No description provided for @settingsModelAutoCompactOverrideLabel.
  ///
  /// In en, this message translates to:
  /// **'Mode'**
  String get settingsModelAutoCompactOverrideLabel;

  /// No description provided for @settingsModelAutoCompactEffectiveLabel.
  ///
  /// In en, this message translates to:
  /// **'Effective'**
  String get settingsModelAutoCompactEffectiveLabel;

  /// No description provided for @settingsModelAutoCompactUsingDefault.
  ///
  /// In en, this message translates to:
  /// **'Automatic'**
  String get settingsModelAutoCompactUsingDefault;

  /// No description provided for @settingsModelAutoCompactInputLabel.
  ///
  /// In en, this message translates to:
  /// **'Threshold (tokens)'**
  String get settingsModelAutoCompactInputLabel;

  /// No description provided for @settingsModelAutoCompactInvalid.
  ///
  /// In en, this message translates to:
  /// **'Enter a positive integer token count.'**
  String get settingsModelAutoCompactInvalid;

  /// No description provided for @settingsModelAutoCompactHelp.
  ///
  /// In en, this message translates to:
  /// **'Leave empty to use the model default. Custom thresholds can use up to 90% of the maximum context window.'**
  String get settingsModelAutoCompactHelp;

  /// No description provided for @settingsModelAutoCompactUnknownCapacity.
  ///
  /// In en, this message translates to:
  /// **'Context capacity is unknown, so an automatic compaction threshold cannot be calculated.'**
  String get settingsModelAutoCompactUnknownCapacity;

  /// No description provided for @settingsPriceInput.
  ///
  /// In en, this message translates to:
  /// **'Input'**
  String get settingsPriceInput;

  /// No description provided for @settingsPriceOutput.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get settingsPriceOutput;

  /// No description provided for @settingsPriceCacheRead.
  ///
  /// In en, this message translates to:
  /// **'Cache read'**
  String get settingsPriceCacheRead;

  /// No description provided for @settingsPriceCacheWrite.
  ///
  /// In en, this message translates to:
  /// **'Cache write'**
  String get settingsPriceCacheWrite;

  /// No description provided for @settingsSystemAgentsGroup.
  ///
  /// In en, this message translates to:
  /// **'System subagents'**
  String get settingsSystemAgentsGroup;

  /// No description provided for @settingsUserAgentsGroup.
  ///
  /// In en, this message translates to:
  /// **'User subagents'**
  String get settingsUserAgentsGroup;

  /// No description provided for @settingsAppearanceGroup.
  ///
  /// In en, this message translates to:
  /// **'Appearance & conversation'**
  String get settingsAppearanceGroup;

  /// No description provided for @settingsNetworkGroup.
  ///
  /// In en, this message translates to:
  /// **'Search & network'**
  String get settingsNetworkGroup;

  /// No description provided for @settingsUpdatesGroup.
  ///
  /// In en, this message translates to:
  /// **'Application updates'**
  String get settingsUpdatesGroup;

  /// No description provided for @settingsModelsGroup.
  ///
  /// In en, this message translates to:
  /// **'Models & agents'**
  String get settingsModelsGroup;

  /// No description provided for @settingsExtensionsGroup.
  ///
  /// In en, this message translates to:
  /// **'Tools & services'**
  String get settingsExtensionsGroup;

  /// No description provided for @settingsPreferencesGroup.
  ///
  /// In en, this message translates to:
  /// **'Preferences'**
  String get settingsPreferencesGroup;

  /// No description provided for @settingsFilterAgents.
  ///
  /// In en, this message translates to:
  /// **'Filter agents'**
  String get settingsFilterAgents;

  /// No description provided for @timelineToolArguments.
  ///
  /// In en, this message translates to:
  /// **'Arguments'**
  String get timelineToolArguments;

  /// No description provided for @timelineToolOutput.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get timelineToolOutput;

  /// No description provided for @costPurposeMain.
  ///
  /// In en, this message translates to:
  /// **'Main conversation'**
  String get costPurposeMain;

  /// No description provided for @costPurposeSummary.
  ///
  /// In en, this message translates to:
  /// **'Summarization'**
  String get costPurposeSummary;

  /// No description provided for @costPurposeReview.
  ///
  /// In en, this message translates to:
  /// **'Review'**
  String get costPurposeReview;

  /// No description provided for @costPurposeTitle.
  ///
  /// In en, this message translates to:
  /// **'Title'**
  String get costPurposeTitle;

  /// No description provided for @costPurposeUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown purpose'**
  String get costPurposeUnknown;

  /// No description provided for @timelineRawRecord.
  ///
  /// In en, this message translates to:
  /// **'Original history record'**
  String get timelineRawRecord;

  /// No description provided for @timelineRuntimeNotice.
  ///
  /// In en, this message translates to:
  /// **'Runtime notice'**
  String get timelineRuntimeNotice;

  /// No description provided for @timelineRuntimeNoticeDetail.
  ///
  /// In en, this message translates to:
  /// **'This session continued after it was stopped. This entry is a runtime notice and carries no user input.'**
  String get timelineRuntimeNoticeDetail;

  /// No description provided for @sidebarSearch.
  ///
  /// In en, this message translates to:
  /// **'Search projects and sessions'**
  String get sidebarSearch;

  /// No description provided for @sidebarAll.
  ///
  /// In en, this message translates to:
  /// **'All'**
  String get sidebarAll;

  /// No description provided for @sidebarRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get sidebarRunning;

  /// No description provided for @sidebarAttention.
  ///
  /// In en, this message translates to:
  /// **'Needs attention'**
  String get sidebarAttention;

  /// No description provided for @sidebarAddProject.
  ///
  /// In en, this message translates to:
  /// **'Add project'**
  String get sidebarAddProject;

  /// No description provided for @sidebarLocalProject.
  ///
  /// In en, this message translates to:
  /// **'Local project'**
  String get sidebarLocalProject;

  /// No description provided for @sidebarLocalHint.
  ///
  /// In en, this message translates to:
  /// **'Choose a folder on this computer'**
  String get sidebarLocalHint;

  /// No description provided for @sidebarRemoteProject.
  ///
  /// In en, this message translates to:
  /// **'Remote project'**
  String get sidebarRemoteProject;

  /// No description provided for @sidebarRemoteHint.
  ///
  /// In en, this message translates to:
  /// **'Connect to a remote folder over SSH'**
  String get sidebarRemoteHint;

  /// No description provided for @sidebarContinue.
  ///
  /// In en, this message translates to:
  /// **'Continue'**
  String get sidebarContinue;

  /// No description provided for @sidebarBack.
  ///
  /// In en, this message translates to:
  /// **'Back'**
  String get sidebarBack;

  /// No description provided for @sidebarConnect.
  ///
  /// In en, this message translates to:
  /// **'Connect and choose folder'**
  String get sidebarConnect;

  /// No description provided for @sidebarSaveConnect.
  ///
  /// In en, this message translates to:
  /// **'Save and connect'**
  String get sidebarSaveConnect;

  /// No description provided for @sidebarSearchConnections.
  ///
  /// In en, this message translates to:
  /// **'Search configured connections'**
  String get sidebarSearchConnections;

  /// No description provided for @sidebarNoConnections.
  ///
  /// In en, this message translates to:
  /// **'No remote connections yet'**
  String get sidebarNoConnections;

  /// No description provided for @sidebarNewConnection.
  ///
  /// In en, this message translates to:
  /// **'New remote connection'**
  String get sidebarNewConnection;

  /// No description provided for @sidebarNoResults.
  ///
  /// In en, this message translates to:
  /// **'No matching projects or sessions'**
  String get sidebarNoResults;

  /// No description provided for @sidebarEmptyProject.
  ///
  /// In en, this message translates to:
  /// **'No sessions yet. Use + on this project to start'**
  String get sidebarEmptyProject;

  /// No description provided for @sidebarStandaloneSessions.
  ///
  /// In en, this message translates to:
  /// **'Non-project sessions'**
  String get sidebarStandaloneSessions;

  /// No description provided for @sidebarNewStandaloneSession.
  ///
  /// In en, this message translates to:
  /// **'New non-project session'**
  String get sidebarNewStandaloneSession;

  /// No description provided for @sidebarStandaloneEmpty.
  ///
  /// In en, this message translates to:
  /// **'No non-project sessions yet.'**
  String get sidebarStandaloneEmpty;

  /// No description provided for @sidebarStandalonePrepareFailed.
  ///
  /// In en, this message translates to:
  /// **'Couldn\'t prepare a workspace: {error}. Select New session to retry.'**
  String sidebarStandalonePrepareFailed(String error);

  /// No description provided for @sidebarEarlier.
  ///
  /// In en, this message translates to:
  /// **'Show earlier sessions'**
  String get sidebarEarlier;

  /// No description provided for @sidebarArchived.
  ///
  /// In en, this message translates to:
  /// **'Archived'**
  String get sidebarArchived;

  /// No description provided for @sidebarRestore.
  ///
  /// In en, this message translates to:
  /// **'Unarchive session'**
  String get sidebarRestore;

  /// No description provided for @sidebarPin.
  ///
  /// In en, this message translates to:
  /// **'Pin'**
  String get sidebarPin;

  /// No description provided for @sidebarUnpin.
  ///
  /// In en, this message translates to:
  /// **'Unpin'**
  String get sidebarUnpin;

  /// No description provided for @sidebarNavigation.
  ///
  /// In en, this message translates to:
  /// **'Project navigation'**
  String get sidebarNavigation;

  /// No description provided for @sidebarResize.
  ///
  /// In en, this message translates to:
  /// **'Resize sidebar; use arrows, Home to reset'**
  String get sidebarResize;

  /// No description provided for @planResize.
  ///
  /// In en, this message translates to:
  /// **'Resize plan details; use arrows, Home to reset'**
  String get planResize;

  /// No description provided for @sidebarLocal.
  ///
  /// In en, this message translates to:
  /// **'Local'**
  String get sidebarLocal;

  /// No description provided for @sidebarDetailUpdatedNow.
  ///
  /// In en, this message translates to:
  /// **'Updated just now'**
  String get sidebarDetailUpdatedNow;

  /// No description provided for @sidebarDetailUpdatedMinutesAgo.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{Updated 1 minute ago} other{Updated {count} minutes ago}}'**
  String sidebarDetailUpdatedMinutesAgo(int count);

  /// No description provided for @sidebarDetailUpdatedHoursAgo.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{Updated 1 hour ago} other{Updated {count} hours ago}}'**
  String sidebarDetailUpdatedHoursAgo(int count);

  /// No description provided for @sidebarDetailUpdatedDaysAgo.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{Updated 1 day ago} other{Updated {count} days ago}}'**
  String sidebarDetailUpdatedDaysAgo(int count);

  /// No description provided for @sidebarNotChecked.
  ///
  /// In en, this message translates to:
  /// **'Not checked'**
  String get sidebarNotChecked;

  /// No description provided for @sidebarConnectionSaved.
  ///
  /// In en, this message translates to:
  /// **'Configuration saved; connection failed. Edit or retry'**
  String get sidebarConnectionSaved;

  /// No description provided for @sidebarCopyPath.
  ///
  /// In en, this message translates to:
  /// **'Copy path'**
  String get sidebarCopyPath;

  /// No description provided for @sidebarRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get sidebarRetry;

  /// No description provided for @settingsSshRemoteHelper.
  ///
  /// In en, this message translates to:
  /// **'helper'**
  String get settingsSshRemoteHelper;

  /// No description provided for @statusThroughputValue.
  ///
  /// In en, this message translates to:
  /// **'{value} t/s'**
  String statusThroughputValue(String value);

  /// No description provided for @statusThroughputUnavailable.
  ///
  /// In en, this message translates to:
  /// **'- t/s'**
  String get statusThroughputUnavailable;

  /// No description provided for @workflowStateTriage.
  ///
  /// In en, this message translates to:
  /// **'Triage'**
  String get workflowStateTriage;

  /// No description provided for @workflowStateSimple.
  ///
  /// In en, this message translates to:
  /// **'Direct'**
  String get workflowStateSimple;

  /// No description provided for @workflowStatePlanning.
  ///
  /// In en, this message translates to:
  /// **'Planning'**
  String get workflowStatePlanning;

  /// No description provided for @workflowStateEditingDocuments.
  ///
  /// In en, this message translates to:
  /// **'Editing docs'**
  String get workflowStateEditingDocuments;

  /// No description provided for @workflowStateWorking.
  ///
  /// In en, this message translates to:
  /// **'Working'**
  String get workflowStateWorking;

  /// No description provided for @workflowStateIntegrating.
  ///
  /// In en, this message translates to:
  /// **'Integrating'**
  String get workflowStateIntegrating;

  /// No description provided for @workflowStateReviewing.
  ///
  /// In en, this message translates to:
  /// **'Reviewing'**
  String get workflowStateReviewing;

  /// No description provided for @workflowStateCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get workflowStateCompleted;

  /// No description provided for @workflowStateStopped.
  ///
  /// In en, this message translates to:
  /// **'Stopped'**
  String get workflowStateStopped;

  /// No description provided for @workflowModeAuto.
  ///
  /// In en, this message translates to:
  /// **'Auto'**
  String get workflowModeAuto;

  /// No description provided for @workflowModeSimple.
  ///
  /// In en, this message translates to:
  /// **'Simple'**
  String get workflowModeSimple;

  /// No description provided for @workflowModeTask.
  ///
  /// In en, this message translates to:
  /// **'Task'**
  String get workflowModeTask;

  /// No description provided for @attachmentFallback.
  ///
  /// In en, this message translates to:
  /// **'Attachment'**
  String get attachmentFallback;

  /// No description provided for @timelineAgentTimedOut.
  ///
  /// In en, this message translates to:
  /// **'timed out'**
  String get timelineAgentTimedOut;

  /// No description provided for @timelineToolUnknownStatus.
  ///
  /// In en, this message translates to:
  /// **'{name} · {status}'**
  String timelineToolUnknownStatus(String name, String status);

  /// No description provided for @timelineTodoStatusUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get timelineTodoStatusUnknown;

  /// No description provided for @settingsApiKeyOptional.
  ///
  /// In en, this message translates to:
  /// **'API key (optional)'**
  String get settingsApiKeyOptional;

  /// No description provided for @modelProtocolResponses.
  ///
  /// In en, this message translates to:
  /// **'Responses'**
  String get modelProtocolResponses;

  /// No description provided for @modelProtocolChatCompletions.
  ///
  /// In en, this message translates to:
  /// **'Chat Completions'**
  String get modelProtocolChatCompletions;

  /// No description provided for @modelProtocolGeminiGenerateContent.
  ///
  /// In en, this message translates to:
  /// **'Gemini API (generateContent)'**
  String get modelProtocolGeminiGenerateContent;

  /// No description provided for @modelConnectionWebSocket.
  ///
  /// In en, this message translates to:
  /// **'WS'**
  String get modelConnectionWebSocket;

  /// No description provided for @modelConnectionHttp.
  ///
  /// In en, this message translates to:
  /// **'HTTP'**
  String get modelConnectionHttp;

  /// No description provided for @settingsProtocolChatCompletionsHttp.
  ///
  /// In en, this message translates to:
  /// **'Chat Completions (HTTP)'**
  String get settingsProtocolChatCompletionsHttp;

  /// No description provided for @settingsProtocolResponsesHttp.
  ///
  /// In en, this message translates to:
  /// **'Responses (HTTP)'**
  String get settingsProtocolResponsesHttp;

  /// No description provided for @settingsProtocolGeminiGenerateContentHttp.
  ///
  /// In en, this message translates to:
  /// **'Gemini API (generateContent, HTTP)'**
  String get settingsProtocolGeminiGenerateContentHttp;

  /// No description provided for @settingsAgentRouteUnavailable.
  ///
  /// In en, this message translates to:
  /// **'{route} (unavailable)'**
  String settingsAgentRouteUnavailable(String route);

  /// No description provided for @settingsPriceTierUnit.
  ///
  /// In en, this message translates to:
  /// **'{currency} per 1M tokens'**
  String settingsPriceTierUnit(String currency);

  /// No description provided for @threadStatusIdle.
  ///
  /// In en, this message translates to:
  /// **'Idle'**
  String get threadStatusIdle;

  /// No description provided for @threadStatusCancelling.
  ///
  /// In en, this message translates to:
  /// **'Stopping current execution'**
  String get threadStatusCancelling;

  /// No description provided for @threadStatusClosed.
  ///
  /// In en, this message translates to:
  /// **'Closed'**
  String get threadStatusClosed;

  /// No description provided for @threadStatusCloseFailed.
  ///
  /// In en, this message translates to:
  /// **'Close failed'**
  String get threadStatusCloseFailed;

  /// No description provided for @toolStatusAwaitingApproval.
  ///
  /// In en, this message translates to:
  /// **'Awaiting approval'**
  String get toolStatusAwaitingApproval;

  /// No description provided for @toolStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get toolStatusFailed;

  /// No description provided for @toolStatusDenied.
  ///
  /// In en, this message translates to:
  /// **'Denied'**
  String get toolStatusDenied;

  /// No description provided for @toolStatusCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get toolStatusCancelled;

  /// No description provided for @toolStatusCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling'**
  String get toolStatusCancelling;

  /// No description provided for @settingsAccountCatalogUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Account catalog is unavailable.'**
  String get settingsAccountCatalogUnavailable;

  /// No description provided for @settingsAccountTemplateUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Account template is unavailable.'**
  String get settingsAccountTemplateUnavailable;

  /// No description provided for @settingsAccountMissingCredential.
  ///
  /// In en, this message translates to:
  /// **'Missing credential'**
  String get settingsAccountMissingCredential;

  /// No description provided for @settingsSshStateDisconnected.
  ///
  /// In en, this message translates to:
  /// **'Disconnected'**
  String get settingsSshStateDisconnected;

  /// No description provided for @settingsSshStateConnecting.
  ///
  /// In en, this message translates to:
  /// **'Connecting'**
  String get settingsSshStateConnecting;

  /// No description provided for @settingsSshStateWaitingForInput.
  ///
  /// In en, this message translates to:
  /// **'Waiting for input'**
  String get settingsSshStateWaitingForInput;

  /// No description provided for @settingsSyncStateReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Reconnecting'**
  String get settingsSyncStateReconnecting;

  /// No description provided for @settingsSshStateClosing.
  ///
  /// In en, this message translates to:
  /// **'Disconnecting'**
  String get settingsSshStateClosing;

  /// No description provided for @settingsSshStateFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get settingsSshStateFailed;

  /// No description provided for @settingsWorktreeStatePrepared.
  ///
  /// In en, this message translates to:
  /// **'Prepared'**
  String get settingsWorktreeStatePrepared;

  /// No description provided for @settingsWorktreeStateActive.
  ///
  /// In en, this message translates to:
  /// **'Bound'**
  String get settingsWorktreeStateActive;

  /// No description provided for @settingsWorktreeStatePreserved.
  ///
  /// In en, this message translates to:
  /// **'Preserved'**
  String get settingsWorktreeStatePreserved;

  /// No description provided for @settingsWorktreeStateCleanupRequested.
  ///
  /// In en, this message translates to:
  /// **'Cleanup requested'**
  String get settingsWorktreeStateCleanupRequested;

  /// No description provided for @settingsWorktreeStateCleaned.
  ///
  /// In en, this message translates to:
  /// **'Cleaned'**
  String get settingsWorktreeStateCleaned;

  /// No description provided for @settingsWorktreeDirty.
  ///
  /// In en, this message translates to:
  /// **'Local content present'**
  String get settingsWorktreeDirty;

  /// No description provided for @settingsWorktreeClean.
  ///
  /// In en, this message translates to:
  /// **'No pending changes or extra files'**
  String get settingsWorktreeClean;

  /// No description provided for @settingsWorktreeDirtyUnknown.
  ///
  /// In en, this message translates to:
  /// **'Local content status unknown'**
  String get settingsWorktreeDirtyUnknown;

  /// No description provided for @settingsWorktreeChangedFilesUnknown.
  ///
  /// In en, this message translates to:
  /// **'Local file status is not yet known. Retry the inspection.'**
  String get settingsWorktreeChangedFilesUnknown;

  /// No description provided for @settingsWorktreeInspectionAvailable.
  ///
  /// In en, this message translates to:
  /// **'Worktree verified'**
  String get settingsWorktreeInspectionAvailable;

  /// No description provided for @settingsWorktreeInspectionMissing.
  ///
  /// In en, this message translates to:
  /// **'Worktree missing'**
  String get settingsWorktreeInspectionMissing;

  /// No description provided for @settingsWorktreeInspectionIdentityMismatch.
  ///
  /// In en, this message translates to:
  /// **'Worktree identity mismatch'**
  String get settingsWorktreeInspectionIdentityMismatch;

  /// No description provided for @settingsWorktreeInspectionUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Inspection unavailable'**
  String get settingsWorktreeInspectionUnavailable;

  /// No description provided for @settingsWorktreeDetached.
  ///
  /// In en, this message translates to:
  /// **'Verified detached HEAD (no current branch)'**
  String get settingsWorktreeDetached;

  /// No description provided for @settingsWorktreeBranchUnknown.
  ///
  /// In en, this message translates to:
  /// **'Current branch unknown'**
  String get settingsWorktreeBranchUnknown;

  /// No description provided for @settingsWorktreeRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry inspection'**
  String get settingsWorktreeRetry;

  /// No description provided for @startupPreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing application…'**
  String get startupPreparing;

  /// No description provided for @startupStorage.
  ///
  /// In en, this message translates to:
  /// **'Opening local data…'**
  String get startupStorage;

  /// No description provided for @startupConfiguration.
  ///
  /// In en, this message translates to:
  /// **'Loading configuration…'**
  String get startupConfiguration;

  /// No description provided for @startupProjects.
  ///
  /// In en, this message translates to:
  /// **'Loading projects…'**
  String get startupProjects;

  /// No description provided for @startupResources.
  ///
  /// In en, this message translates to:
  /// **'Preparing skill resources…'**
  String get startupResources;

  /// No description provided for @startupState.
  ///
  /// In en, this message translates to:
  /// **'Loading workspace…'**
  String get startupState;

  /// No description provided for @workspaceLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading conversation history…'**
  String get workspaceLoading;

  /// No description provided for @recoveryChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking conversation history and workspaces…'**
  String get recoveryChecking;

  /// No description provided for @recoveryCheckFailed.
  ///
  /// In en, this message translates to:
  /// **'Conversation and workspace check did not complete'**
  String get recoveryCheckFailed;

  /// No description provided for @agentRoleRetired.
  ///
  /// In en, this message translates to:
  /// **'This subagent role has been retired. History is read-only.'**
  String get agentRoleRetired;

  /// No description provided for @conversationActivityPreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing'**
  String get conversationActivityPreparing;

  /// No description provided for @conversationActivityCompacting.
  ///
  /// In en, this message translates to:
  /// **'Compacting context'**
  String get conversationActivityCompacting;

  /// No description provided for @conversationActivityRunningTool.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get conversationActivityRunningTool;

  /// No description provided for @conversationActivitySaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Save failed'**
  String get conversationActivitySaveFailed;

  /// No description provided for @conversationActivitySavePaused.
  ///
  /// In en, this message translates to:
  /// **'Saving paused'**
  String get conversationActivitySavePaused;

  /// No description provided for @conversationActivityResumeReady.
  ///
  /// In en, this message translates to:
  /// **'Saved, waiting to resume'**
  String get conversationActivityResumeReady;

  /// No description provided for @conversationActivityResumeRequired.
  ///
  /// In en, this message translates to:
  /// **'Waiting for save recovery'**
  String get conversationActivityResumeRequired;

  /// No description provided for @conversationActivityStopping.
  ///
  /// In en, this message translates to:
  /// **'Stopping'**
  String get conversationActivityStopping;

  /// No description provided for @startupWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting for initialization steps…'**
  String get startupWaiting;

  /// No description provided for @startupClosing.
  ///
  /// In en, this message translates to:
  /// **'Closing local data…'**
  String get startupClosing;

  /// No description provided for @startupBackingUp.
  ///
  /// In en, this message translates to:
  /// **'Backing up unrecoverable data…'**
  String get startupBackingUp;

  /// No description provided for @startupResetting.
  ///
  /// In en, this message translates to:
  /// **'Rebuilding initial settings…'**
  String get startupResetting;

  /// No description provided for @startupServices.
  ///
  /// In en, this message translates to:
  /// **'Starting services…'**
  String get startupServices;

  /// No description provided for @startupRecoveredNotice.
  ///
  /// In en, this message translates to:
  /// **'Unrecoverable data was backed up and initial settings restored. Backup location:'**
  String get startupRecoveredNotice;

  /// No description provided for @settingsModelCatalogDefault.
  ///
  /// In en, this message translates to:
  /// **'Bundled models'**
  String get settingsModelCatalogDefault;

  /// No description provided for @settingsModelCatalogCached.
  ///
  /// In en, this message translates to:
  /// **'Last successful model list'**
  String get settingsModelCatalogCached;

  /// No description provided for @settingsModelCatalogOnline.
  ///
  /// In en, this message translates to:
  /// **'Models from this account'**
  String get settingsModelCatalogOnline;

  /// No description provided for @settingsModelCatalogChecked.
  ///
  /// In en, this message translates to:
  /// **'Last checked'**
  String get settingsModelCatalogChecked;

  /// No description provided for @settingsModelCatalogFailed.
  ///
  /// In en, this message translates to:
  /// **'Model sync failed. The current list is still available.'**
  String get settingsModelCatalogFailed;

  /// No description provided for @settingsModelCatalogCacheWarning.
  ///
  /// In en, this message translates to:
  /// **'The saved model list could not be loaded. Showing bundled models.'**
  String get settingsModelCatalogCacheWarning;

  /// No description provided for @settingsModelCatalogEmpty.
  ///
  /// In en, this message translates to:
  /// **'This account has no models.'**
  String get settingsModelCatalogEmpty;

  /// No description provided for @settingsModelCatalogRestartHint.
  ///
  /// In en, this message translates to:
  /// **'Restart the app to sync again.'**
  String get settingsModelCatalogRestartHint;

  /// No description provided for @timelineActivityTitle.
  ///
  /// In en, this message translates to:
  /// **'Thinking and tools'**
  String get timelineActivityTitle;

  /// No description provided for @timelineContextCompacted.
  ///
  /// In en, this message translates to:
  /// **'Compaction completed'**
  String get timelineContextCompacted;

  /// No description provided for @timelineCompactionDetail.
  ///
  /// In en, this message translates to:
  /// **'Before: {before}; after: {after} tokens'**
  String timelineCompactionDetail(int before, int after);

  /// No description provided for @timelineUserInputAnswered.
  ///
  /// In en, this message translates to:
  /// **'You answered'**
  String get timelineUserInputAnswered;

  /// No description provided for @timelineUserInputAwaiting.
  ///
  /// In en, this message translates to:
  /// **'Awaiting your answer'**
  String get timelineUserInputAwaiting;

  /// No description provided for @timelineUserInputCancelled.
  ///
  /// In en, this message translates to:
  /// **'Questions cancelled'**
  String get timelineUserInputCancelled;

  /// No description provided for @timelineUserInputTitle.
  ///
  /// In en, this message translates to:
  /// **'Questions'**
  String get timelineUserInputTitle;

  /// No description provided for @timelineUserInputStatusAnswered.
  ///
  /// In en, this message translates to:
  /// **'Answered'**
  String get timelineUserInputStatusAnswered;

  /// No description provided for @timelineUserInputStatusAwaiting.
  ///
  /// In en, this message translates to:
  /// **'Awaiting answer'**
  String get timelineUserInputStatusAwaiting;

  /// No description provided for @timelineUserInputStatusCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get timelineUserInputStatusCancelled;

  /// No description provided for @timelineUserInputQuestionCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 question} other{{count} questions}}'**
  String timelineUserInputQuestionCount(int count);

  /// No description provided for @timelineUserInputYourAnswer.
  ///
  /// In en, this message translates to:
  /// **'Your answer'**
  String get timelineUserInputYourAnswer;

  /// No description provided for @timelineUserInputNoAnswer.
  ///
  /// In en, this message translates to:
  /// **'No answer provided'**
  String get timelineUserInputNoAnswer;

  /// No description provided for @timelineUserInputOptions.
  ///
  /// In en, this message translates to:
  /// **'Options'**
  String get timelineUserInputOptions;

  /// No description provided for @settingsModelParametersUnknown.
  ///
  /// In en, this message translates to:
  /// **'Model parameters unknown'**
  String get settingsModelParametersUnknown;

  /// No description provided for @settingsModelPriceUnknown.
  ///
  /// In en, this message translates to:
  /// **'Price unknown'**
  String get settingsModelPriceUnknown;

  /// No description provided for @modelTextFilterExcluded.
  ///
  /// In en, this message translates to:
  /// **'{model}: excluded from text models ({reasons})'**
  String modelTextFilterExcluded(String model, String reasons);

  /// No description provided for @modelTextInputUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Text input unsupported'**
  String get modelTextInputUnsupported;

  /// No description provided for @modelTextOutputUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Text output unsupported'**
  String get modelTextOutputUnsupported;

  /// No description provided for @modelTextFilterEmpty.
  ///
  /// In en, this message translates to:
  /// **'No matching text models. Check model parameters in account settings.'**
  String get modelTextFilterEmpty;

  /// No description provided for @modeEditorTitle.
  ///
  /// In en, this message translates to:
  /// **'Work modes'**
  String get modeEditorTitle;

  /// No description provided for @modeEditorNewMode.
  ///
  /// In en, this message translates to:
  /// **'New mode'**
  String get modeEditorNewMode;

  /// No description provided for @modeEditorImportJson.
  ///
  /// In en, this message translates to:
  /// **'Import JSON'**
  String get modeEditorImportJson;

  /// No description provided for @modeEditorSearchHint.
  ///
  /// In en, this message translates to:
  /// **'Find name or id'**
  String get modeEditorSearchHint;

  /// No description provided for @modeEditorBuiltInGroup.
  ///
  /// In en, this message translates to:
  /// **'Built-in'**
  String get modeEditorBuiltInGroup;

  /// No description provided for @modeEditorMyModesGroup.
  ///
  /// In en, this message translates to:
  /// **'My modes'**
  String get modeEditorMyModesGroup;

  /// No description provided for @modeEditorNoMatches.
  ///
  /// In en, this message translates to:
  /// **'No matching work modes.'**
  String get modeEditorNoMatches;

  /// No description provided for @modeEditorCatalogReadOnlyHint.
  ///
  /// In en, this message translates to:
  /// **'Built-in modes are read-only. Duplicate one to customize stages.'**
  String get modeEditorCatalogReadOnlyHint;

  /// No description provided for @modeEditorReadOnly.
  ///
  /// In en, this message translates to:
  /// **'Read-only'**
  String get modeEditorReadOnly;

  /// No description provided for @modeEditorUnsaved.
  ///
  /// In en, this message translates to:
  /// **'Unsaved'**
  String get modeEditorUnsaved;

  /// No description provided for @modeEditorUndo.
  ///
  /// In en, this message translates to:
  /// **'Undo'**
  String get modeEditorUndo;

  /// No description provided for @modeEditorRedo.
  ///
  /// In en, this message translates to:
  /// **'Redo'**
  String get modeEditorRedo;

  /// No description provided for @modeEditorReload.
  ///
  /// In en, this message translates to:
  /// **'Reload'**
  String get modeEditorReload;

  /// No description provided for @modeEditorDuplicate.
  ///
  /// In en, this message translates to:
  /// **'Duplicate'**
  String get modeEditorDuplicate;

  /// No description provided for @modeEditorDeleteMode.
  ///
  /// In en, this message translates to:
  /// **'Delete mode'**
  String get modeEditorDeleteMode;

  /// No description provided for @modeEditorSave.
  ///
  /// In en, this message translates to:
  /// **'Save'**
  String get modeEditorSave;

  /// No description provided for @modeEditorTabFlow.
  ///
  /// In en, this message translates to:
  /// **'Flow'**
  String get modeEditorTabFlow;

  /// No description provided for @modeEditorTabJson.
  ///
  /// In en, this message translates to:
  /// **'JSON'**
  String get modeEditorTabJson;

  /// No description provided for @modeEditorTabSettings.
  ///
  /// In en, this message translates to:
  /// **'Settings'**
  String get modeEditorTabSettings;

  /// No description provided for @modeEditorTabPreview.
  ///
  /// In en, this message translates to:
  /// **'Preview'**
  String get modeEditorTabPreview;

  /// No description provided for @modeEditorDraftUnsaved.
  ///
  /// In en, this message translates to:
  /// **'Draft unsaved'**
  String get modeEditorDraftUnsaved;

  /// No description provided for @modeEditorSelectOrCreate.
  ///
  /// In en, this message translates to:
  /// **'Select or create a work mode.'**
  String get modeEditorSelectOrCreate;

  /// No description provided for @modeEditorOpenNotice.
  ///
  /// In en, this message translates to:
  /// **'Opened {id}'**
  String modeEditorOpenNotice(String id);

  /// No description provided for @modeEditorSaveValidationIssues.
  ///
  /// In en, this message translates to:
  /// **'Validation found {count} issues before save.'**
  String modeEditorSaveValidationIssues(int count);

  /// No description provided for @modeEditorPreSaveValidationFailed.
  ///
  /// In en, this message translates to:
  /// **'Pre-save validation failed: {error}'**
  String modeEditorPreSaveValidationFailed(String error);

  /// No description provided for @modeEditorSaved.
  ///
  /// In en, this message translates to:
  /// **'Mode saved. Changes apply from the next turn.'**
  String get modeEditorSaved;

  /// No description provided for @modeEditorSaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Save failed.'**
  String get modeEditorSaveFailed;

  /// No description provided for @modeEditorReloaded.
  ///
  /// In en, this message translates to:
  /// **'Mode definition reloaded.'**
  String get modeEditorReloaded;

  /// No description provided for @modeEditorReloadFailed.
  ///
  /// In en, this message translates to:
  /// **'Reload failed.'**
  String get modeEditorReloadFailed;

  /// No description provided for @modeEditorDeleteFailed.
  ///
  /// In en, this message translates to:
  /// **'Delete failed.'**
  String get modeEditorDeleteFailed;

  /// No description provided for @modeEditorDeleted.
  ///
  /// In en, this message translates to:
  /// **'Mode deleted; thread history is kept.'**
  String get modeEditorDeleted;

  /// No description provided for @modeEditorCopySuffix.
  ///
  /// In en, this message translates to:
  /// **'copy'**
  String get modeEditorCopySuffix;

  /// No description provided for @modeEditorCopyCreated.
  ///
  /// In en, this message translates to:
  /// **'Copy created as a draft; save to publish it.'**
  String get modeEditorCopyCreated;

  /// No description provided for @modeEditorDraftCreated.
  ///
  /// In en, this message translates to:
  /// **'Draft created. Save after validation.'**
  String get modeEditorDraftCreated;

  /// No description provided for @modeEditorImportReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not read mode JSON: {error}'**
  String modeEditorImportReadFailed(String error);

  /// No description provided for @modeEditorImportObjectRequired.
  ///
  /// In en, this message translates to:
  /// **'Mode JSON must be an object.'**
  String get modeEditorImportObjectRequired;

  /// No description provided for @modeEditorInvalidModeId.
  ///
  /// In en, this message translates to:
  /// **'Mode id must look like mode.example.'**
  String get modeEditorInvalidModeId;

  /// No description provided for @modeEditorBuiltInCannotOverwrite.
  ///
  /// In en, this message translates to:
  /// **'Built-in modes cannot be overwritten.'**
  String get modeEditorBuiltInCannotOverwrite;

  /// No description provided for @modeEditorImportedDraft.
  ///
  /// In en, this message translates to:
  /// **'Configuration loaded as a draft; save to publish it.'**
  String get modeEditorImportedDraft;

  /// No description provided for @modeEditorJsonCopied.
  ///
  /// In en, this message translates to:
  /// **'Mode JSON copied.'**
  String get modeEditorJsonCopied;

  /// No description provided for @modeEditorSchemaReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not read schema: {error}'**
  String modeEditorSchemaReadFailed(String error);

  /// No description provided for @modeEditorValidationPassed.
  ///
  /// In en, this message translates to:
  /// **'Validation passed.'**
  String get modeEditorValidationPassed;

  /// No description provided for @modeEditorIssuesFound.
  ///
  /// In en, this message translates to:
  /// **'{count} issues found.'**
  String modeEditorIssuesFound(int count);

  /// No description provided for @modeEditorValidationFailed.
  ///
  /// In en, this message translates to:
  /// **'Validation failed: {error}'**
  String modeEditorValidationFailed(String error);

  /// No description provided for @modeEditorJsonApplied.
  ///
  /// In en, this message translates to:
  /// **'JSON applied to the draft.'**
  String get modeEditorJsonApplied;

  /// No description provided for @modeEditorJsonApplyFailed.
  ///
  /// In en, this message translates to:
  /// **'JSON could not be applied.'**
  String get modeEditorJsonApplyFailed;

  /// No description provided for @modeEditorJsonApplyFix.
  ///
  /// In en, this message translates to:
  /// **'JSON could not be applied; fix the syntax or fields.'**
  String get modeEditorJsonApplyFix;

  /// No description provided for @modeEditorPreviewReasonDefault.
  ///
  /// In en, this message translates to:
  /// **'Manually confirm stage completion and guard'**
  String get modeEditorPreviewReasonDefault;

  /// No description provided for @modeEditorPreviewFailed.
  ///
  /// In en, this message translates to:
  /// **'Preview failed: {error}'**
  String modeEditorPreviewFailed(String error);

  /// No description provided for @modeEditorMaxStates.
  ///
  /// In en, this message translates to:
  /// **'At most {count} states are supported.'**
  String modeEditorMaxStates(int count);

  /// No description provided for @modeEditorNewFinalState.
  ///
  /// In en, this message translates to:
  /// **'New final state'**
  String get modeEditorNewFinalState;

  /// No description provided for @modeEditorNewStage.
  ///
  /// In en, this message translates to:
  /// **'New work stage'**
  String get modeEditorNewStage;

  /// No description provided for @modeEditorFinalStateAdded.
  ///
  /// In en, this message translates to:
  /// **'Final state added. Add an incoming path.'**
  String get modeEditorFinalStateAdded;

  /// No description provided for @modeEditorStageAdded.
  ///
  /// In en, this message translates to:
  /// **'Stage added. Add incoming and outgoing transitions.'**
  String get modeEditorStageAdded;

  /// No description provided for @modeEditorContinueGuardPlaceholder.
  ///
  /// In en, this message translates to:
  /// **'Continue when the guard is satisfied.'**
  String get modeEditorContinueGuardPlaceholder;

  /// No description provided for @modeEditorTransitionAdded.
  ///
  /// In en, this message translates to:
  /// **'Transition added. Complete its guard.'**
  String get modeEditorTransitionAdded;

  /// No description provided for @modeEditorNeedTwoStates.
  ///
  /// In en, this message translates to:
  /// **'Add at least two states before creating a transition.'**
  String get modeEditorNeedTwoStates;

  /// No description provided for @modeEditorLayoutReset.
  ///
  /// In en, this message translates to:
  /// **'Layout reset. The workflow definition is unchanged.'**
  String get modeEditorLayoutReset;

  /// No description provided for @modeEditorWorkflowEnabled.
  ///
  /// In en, this message translates to:
  /// **'Workflow enabled.'**
  String get modeEditorWorkflowEnabled;

  /// No description provided for @modeEditorWorkflow.
  ///
  /// In en, this message translates to:
  /// **'Workflow'**
  String get modeEditorWorkflow;

  /// No description provided for @modeEditorWorkflowGoalText.
  ///
  /// In en, this message translates to:
  /// **'Complete the task in stages with a reviewable path.'**
  String get modeEditorWorkflowGoalText;

  /// No description provided for @modeEditorStart.
  ///
  /// In en, this message translates to:
  /// **'Start'**
  String get modeEditorStart;

  /// No description provided for @modeEditorStageInstructionsPlaceholder.
  ///
  /// In en, this message translates to:
  /// **'Describe the work for this stage.'**
  String get modeEditorStageInstructionsPlaceholder;

  /// No description provided for @modeEditorStageCriterionPlaceholder.
  ///
  /// In en, this message translates to:
  /// **'This stage goal is satisfied.'**
  String get modeEditorStageCriterionPlaceholder;

  /// No description provided for @modeEditorDone.
  ///
  /// In en, this message translates to:
  /// **'Done'**
  String get modeEditorDone;

  /// No description provided for @modeEditorTransitionGuardPlaceholder.
  ///
  /// In en, this message translates to:
  /// **'The result satisfies the goal.'**
  String get modeEditorTransitionGuardPlaceholder;

  /// No description provided for @modeEditorPromptDescription.
  ///
  /// In en, this message translates to:
  /// **'Describe this mode responsibilities, sequence, and boundaries.'**
  String get modeEditorPromptDescription;

  /// No description provided for @modeEditorPortIn.
  ///
  /// In en, this message translates to:
  /// **'In'**
  String get modeEditorPortIn;

  /// No description provided for @modeEditorPortOut.
  ///
  /// In en, this message translates to:
  /// **'Out'**
  String get modeEditorPortOut;

  /// No description provided for @modeEditorGuardRequiredShort.
  ///
  /// In en, this message translates to:
  /// **'Guard required'**
  String get modeEditorGuardRequiredShort;

  /// No description provided for @modeEditorDuplicateTransition.
  ///
  /// In en, this message translates to:
  /// **'A transition between those states already exists.'**
  String get modeEditorDuplicateTransition;

  /// No description provided for @modeEditorInitialBadge.
  ///
  /// In en, this message translates to:
  /// **'Start'**
  String get modeEditorInitialBadge;

  /// No description provided for @modeEditorStageAction.
  ///
  /// In en, this message translates to:
  /// **'Stage'**
  String get modeEditorStageAction;

  /// No description provided for @modeEditorFinalLabel.
  ///
  /// In en, this message translates to:
  /// **'Final'**
  String get modeEditorFinalLabel;

  /// No description provided for @modeEditorTransitionAction.
  ///
  /// In en, this message translates to:
  /// **'Transition'**
  String get modeEditorTransitionAction;

  /// No description provided for @modeEditorValidate.
  ///
  /// In en, this message translates to:
  /// **'Validate'**
  String get modeEditorValidate;

  /// No description provided for @modeEditorAutoLayout.
  ///
  /// In en, this message translates to:
  /// **'Auto layout'**
  String get modeEditorAutoLayout;

  /// No description provided for @modeEditorZoomOut.
  ///
  /// In en, this message translates to:
  /// **'Zoom out'**
  String get modeEditorZoomOut;

  /// No description provided for @modeEditorZoomIn.
  ///
  /// In en, this message translates to:
  /// **'Zoom in'**
  String get modeEditorZoomIn;

  /// No description provided for @modeEditorFitView.
  ///
  /// In en, this message translates to:
  /// **'Fit view'**
  String get modeEditorFitView;

  /// No description provided for @modeEditorFlowInspector.
  ///
  /// In en, this message translates to:
  /// **'Flow inspector'**
  String get modeEditorFlowInspector;

  /// No description provided for @modeEditorNoWorkflow.
  ///
  /// In en, this message translates to:
  /// **'This mode has no workflow'**
  String get modeEditorNoWorkflow;

  /// No description provided for @modeEditorNoWorkflowReadOnlyHint.
  ///
  /// In en, this message translates to:
  /// **'Duplicate this mode to add stages and transitions.'**
  String get modeEditorNoWorkflowReadOnlyHint;

  /// No description provided for @modeEditorNoWorkflowEnableHint.
  ///
  /// In en, this message translates to:
  /// **'Enabling a workflow adds a starting stage and a final state.'**
  String get modeEditorNoWorkflowEnableHint;

  /// No description provided for @modeEditorEnableWorkflow.
  ///
  /// In en, this message translates to:
  /// **'Enable workflow'**
  String get modeEditorEnableWorkflow;

  /// No description provided for @modeEditorUnsavedTitle.
  ///
  /// In en, this message translates to:
  /// **'Unsaved draft'**
  String get modeEditorUnsavedTitle;

  /// No description provided for @modeEditorUnsavedBody.
  ///
  /// In en, this message translates to:
  /// **'Save the current changes before continuing, or discard this draft.'**
  String get modeEditorUnsavedBody;

  /// No description provided for @modeEditorCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get modeEditorCancel;

  /// No description provided for @modeEditorDiscard.
  ///
  /// In en, this message translates to:
  /// **'Discard'**
  String get modeEditorDiscard;

  /// No description provided for @modeEditorSaveAndContinue.
  ///
  /// In en, this message translates to:
  /// **'Save and continue'**
  String get modeEditorSaveAndContinue;

  /// No description provided for @modeEditorNewWorkMode.
  ///
  /// In en, this message translates to:
  /// **'New work mode'**
  String get modeEditorNewWorkMode;

  /// No description provided for @modeEditorModeName.
  ///
  /// In en, this message translates to:
  /// **'Mode name'**
  String get modeEditorModeName;

  /// No description provided for @modeEditorModeNameHint.
  ///
  /// In en, this message translates to:
  /// **'For example: Research'**
  String get modeEditorModeNameHint;

  /// No description provided for @modeEditorModeNameRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter a mode name.'**
  String get modeEditorModeNameRequired;

  /// No description provided for @modeEditorModeId.
  ///
  /// In en, this message translates to:
  /// **'Mode id'**
  String get modeEditorModeId;

  /// No description provided for @modeEditorModeIdFormat.
  ///
  /// In en, this message translates to:
  /// **'Use the form mode.example with lowercase letters, digits, - and _.'**
  String get modeEditorModeIdFormat;

  /// No description provided for @modeEditorModeIdExists.
  ///
  /// In en, this message translates to:
  /// **'That mode id already exists.'**
  String get modeEditorModeIdExists;

  /// No description provided for @modeEditorStartingPoint.
  ///
  /// In en, this message translates to:
  /// **'Starting point'**
  String get modeEditorStartingPoint;

  /// No description provided for @modeEditorMinimalWorkflow.
  ///
  /// In en, this message translates to:
  /// **'Minimal workflow'**
  String get modeEditorMinimalWorkflow;

  /// No description provided for @modeEditorNoWorkflowTemplate.
  ///
  /// In en, this message translates to:
  /// **'No workflow'**
  String get modeEditorNoWorkflowTemplate;

  /// No description provided for @modeEditorCreateMode.
  ///
  /// In en, this message translates to:
  /// **'Create mode'**
  String get modeEditorCreateMode;

  /// No description provided for @modeEditorImportDialogTitle.
  ///
  /// In en, this message translates to:
  /// **'Import mode JSON'**
  String get modeEditorImportDialogTitle;

  /// No description provided for @modeEditorImportDialogBody.
  ///
  /// In en, this message translates to:
  /// **'Paste mode JSON. Built-in modes stay read-only; an existing custom id opens as an unsaved draft.'**
  String get modeEditorImportDialogBody;

  /// No description provided for @modeEditorLoadAsDraft.
  ///
  /// In en, this message translates to:
  /// **'Load as draft'**
  String get modeEditorLoadAsDraft;

  /// No description provided for @modeEditorSchemaDialogTitle.
  ///
  /// In en, this message translates to:
  /// **'Mode JSON schema'**
  String get modeEditorSchemaDialogTitle;

  /// No description provided for @modeEditorClose.
  ///
  /// In en, this message translates to:
  /// **'Close'**
  String get modeEditorClose;

  /// No description provided for @modeEditorDeleteDialogTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete this work mode?'**
  String get modeEditorDeleteDialogTitle;

  /// No description provided for @modeEditorDeleteDialogBody.
  ///
  /// In en, this message translates to:
  /// **'Remove the \"{displayName}\" definition. Thread history is kept.'**
  String modeEditorDeleteDialogBody(String displayName);

  /// No description provided for @modeEditorConfirmDelete.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get modeEditorConfirmDelete;

  /// No description provided for @modeEditorRemoveStateTitle.
  ///
  /// In en, this message translates to:
  /// **'Delete this state?'**
  String get modeEditorRemoveStateTitle;

  /// No description provided for @modeEditorRemoveStateBody.
  ///
  /// In en, this message translates to:
  /// **'Delete \"{title}\" and its {transitionCount} related transitions. Undo can restore it.'**
  String modeEditorRemoveStateBody(String title, int transitionCount);

  /// No description provided for @modeEditorDeleteState.
  ///
  /// In en, this message translates to:
  /// **'Delete state'**
  String get modeEditorDeleteState;

  /// No description provided for @modeEditorRemoveWorkflowTitle.
  ///
  /// In en, this message translates to:
  /// **'Remove workflow?'**
  String get modeEditorRemoveWorkflowTitle;

  /// No description provided for @modeEditorRemoveWorkflowBody.
  ///
  /// In en, this message translates to:
  /// **'The mode can still chat, but stage graph and workflow tools are removed. Undo is available before saving.'**
  String get modeEditorRemoveWorkflowBody;

  /// No description provided for @modeEditorRemoveWorkflow.
  ///
  /// In en, this message translates to:
  /// **'Remove workflow'**
  String get modeEditorRemoveWorkflow;

  /// No description provided for @modeEditorStateIdInvalid.
  ///
  /// In en, this message translates to:
  /// **'Use lowercase letters, digits, - and _ only.'**
  String get modeEditorStateIdInvalid;

  /// No description provided for @modeEditorStateIdExists.
  ///
  /// In en, this message translates to:
  /// **'That state id exists.'**
  String get modeEditorStateIdExists;

  /// No description provided for @modeEditorRenameStateTitle.
  ///
  /// In en, this message translates to:
  /// **'Rename state id'**
  String get modeEditorRenameStateTitle;

  /// No description provided for @modeEditorStateId.
  ///
  /// In en, this message translates to:
  /// **'State id'**
  String get modeEditorStateId;

  /// No description provided for @modeEditorApply.
  ///
  /// In en, this message translates to:
  /// **'Apply'**
  String get modeEditorApply;

  /// No description provided for @modeEditorAddTransition.
  ///
  /// In en, this message translates to:
  /// **'Add transition'**
  String get modeEditorAddTransition;

  /// No description provided for @modeEditorSourceState.
  ///
  /// In en, this message translates to:
  /// **'Source state'**
  String get modeEditorSourceState;

  /// No description provided for @modeEditorChooseSource.
  ///
  /// In en, this message translates to:
  /// **'Choose a source.'**
  String get modeEditorChooseSource;

  /// No description provided for @modeEditorTargetState.
  ///
  /// In en, this message translates to:
  /// **'Target state'**
  String get modeEditorTargetState;

  /// No description provided for @modeEditorChooseTarget.
  ///
  /// In en, this message translates to:
  /// **'Choose a target.'**
  String get modeEditorChooseTarget;

  /// No description provided for @modeEditorTransitionGuard.
  ///
  /// In en, this message translates to:
  /// **'Transition guard'**
  String get modeEditorTransitionGuard;

  /// No description provided for @modeEditorTransitionGuardHint.
  ///
  /// In en, this message translates to:
  /// **'For example: after the user confirms scope'**
  String get modeEditorTransitionGuardHint;

  /// No description provided for @modeEditorGuardRequiredField.
  ///
  /// In en, this message translates to:
  /// **'Enter a guard.'**
  String get modeEditorGuardRequiredField;

  /// No description provided for @modeEditorCollapse.
  ///
  /// In en, this message translates to:
  /// **'Collapse'**
  String get modeEditorCollapse;

  /// No description provided for @modeEditorDetailStage.
  ///
  /// In en, this message translates to:
  /// **'Stage details'**
  String get modeEditorDetailStage;

  /// No description provided for @modeEditorDetailTransition.
  ///
  /// In en, this message translates to:
  /// **'Transition details'**
  String get modeEditorDetailTransition;

  /// No description provided for @modeEditorFocusAll.
  ///
  /// In en, this message translates to:
  /// **'All'**
  String get modeEditorFocusAll;

  /// No description provided for @modeEditorFocusSelected.
  ///
  /// In en, this message translates to:
  /// **'Focused'**
  String get modeEditorFocusSelected;

  /// No description provided for @modeEditorDimmedEdges.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, other{Dimmed {count} unrelated transitions}}'**
  String modeEditorDimmedEdges(int count);

  /// No description provided for @modeEditorViewStage.
  ///
  /// In en, this message translates to:
  /// **'View stage'**
  String get modeEditorViewStage;

  /// No description provided for @modeEditorNoWorkflowPeriod.
  ///
  /// In en, this message translates to:
  /// **'This mode has no workflow.'**
  String get modeEditorNoWorkflowPeriod;

  /// No description provided for @modeEditorInspectorSelectHint.
  ///
  /// In en, this message translates to:
  /// **'Select a stage or transition on the canvas to edit its fields.'**
  String get modeEditorInspectorSelectHint;

  /// No description provided for @modeEditorRenameId.
  ///
  /// In en, this message translates to:
  /// **'Rename id'**
  String get modeEditorRenameId;

  /// No description provided for @modeEditorStageTitle.
  ///
  /// In en, this message translates to:
  /// **'Stage title'**
  String get modeEditorStageTitle;

  /// No description provided for @modeEditorStageKind.
  ///
  /// In en, this message translates to:
  /// **'Stage kind'**
  String get modeEditorStageKind;

  /// No description provided for @modeEditorAtomicStage.
  ///
  /// In en, this message translates to:
  /// **'Atomic stage'**
  String get modeEditorAtomicStage;

  /// No description provided for @modeEditorFinalState.
  ///
  /// In en, this message translates to:
  /// **'Final state'**
  String get modeEditorFinalState;

  /// No description provided for @modeEditorInitialStateSwitch.
  ///
  /// In en, this message translates to:
  /// **'Initial state'**
  String get modeEditorInitialStateSwitch;

  /// No description provided for @modeEditorInitialStateLockedHint.
  ///
  /// In en, this message translates to:
  /// **'The workflow always keeps one initial state; enable another stage instead.'**
  String get modeEditorInitialStateLockedHint;

  /// No description provided for @modeEditorInitialStateHint.
  ///
  /// In en, this message translates to:
  /// **'A run starts from this stage.'**
  String get modeEditorInitialStateHint;

  /// No description provided for @modeEditorStageInstructions.
  ///
  /// In en, this message translates to:
  /// **'Stage instructions'**
  String get modeEditorStageInstructions;

  /// No description provided for @modeEditorCompletionCriteriaTitle.
  ///
  /// In en, this message translates to:
  /// **'Completion criteria'**
  String get modeEditorCompletionCriteriaTitle;

  /// No description provided for @modeEditorCompletionCriteria.
  ///
  /// In en, this message translates to:
  /// **'Completion criteria (one per line)'**
  String get modeEditorCompletionCriteria;

  /// No description provided for @modeEditorAtomicCriteriaRequired.
  ///
  /// In en, this message translates to:
  /// **'An atomic stage needs at least one completion criterion; Rust validates on save.'**
  String get modeEditorAtomicCriteriaRequired;

  /// No description provided for @modeEditorOutgoingTransitions.
  ///
  /// In en, this message translates to:
  /// **'Outgoing transitions'**
  String get modeEditorOutgoingTransitions;

  /// No description provided for @modeEditorAdd.
  ///
  /// In en, this message translates to:
  /// **'Add'**
  String get modeEditorAdd;

  /// No description provided for @modeEditorNoOutgoing.
  ///
  /// In en, this message translates to:
  /// **'No outgoing transitions.'**
  String get modeEditorNoOutgoing;

  /// No description provided for @modeEditorDeleteTransition.
  ///
  /// In en, this message translates to:
  /// **'Delete transition'**
  String get modeEditorDeleteTransition;

  /// No description provided for @modeEditorStateTransition.
  ///
  /// In en, this message translates to:
  /// **'State transition'**
  String get modeEditorStateTransition;

  /// No description provided for @modeEditorTransitionRuleHint.
  ///
  /// In en, this message translates to:
  /// **'One transition per source/target pair; multiple successors, self loops and cycles are allowed.'**
  String get modeEditorTransitionRuleHint;

  /// No description provided for @modeEditorValidationIssuesCount.
  ///
  /// In en, this message translates to:
  /// **'{count} issues'**
  String modeEditorValidationIssuesCount(int count);

  /// No description provided for @modeEditorNotValidated.
  ///
  /// In en, this message translates to:
  /// **'Not validated'**
  String get modeEditorNotValidated;

  /// No description provided for @modeEditorApplyJson.
  ///
  /// In en, this message translates to:
  /// **'Apply JSON'**
  String get modeEditorApplyJson;

  /// No description provided for @modeEditorCopyJson.
  ///
  /// In en, this message translates to:
  /// **'Copy JSON'**
  String get modeEditorCopyJson;

  /// No description provided for @modeEditorSchemaLabel.
  ///
  /// In en, this message translates to:
  /// **'Schema'**
  String get modeEditorSchemaLabel;

  /// No description provided for @modeEditorReadOnlyCopyHint.
  ///
  /// In en, this message translates to:
  /// **'Read-only: copy or validate'**
  String get modeEditorReadOnlyCopyHint;

  /// No description provided for @modeEditorJsonHint.
  ///
  /// In en, this message translates to:
  /// **'Mode JSON keeps the six top-level fields plus editor layout.'**
  String get modeEditorJsonHint;

  /// No description provided for @modeEditorModeSettingsTitle.
  ///
  /// In en, this message translates to:
  /// **'Mode settings'**
  String get modeEditorModeSettingsTitle;

  /// No description provided for @modeEditorModeSettingsSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Execution definition and editor layout are stored separately; layout never changes workflow identity.'**
  String get modeEditorModeSettingsSubtitle;

  /// No description provided for @modeEditorDisplayName.
  ///
  /// In en, this message translates to:
  /// **'Display name'**
  String get modeEditorDisplayName;

  /// No description provided for @modeEditorDescription.
  ///
  /// In en, this message translates to:
  /// **'Description'**
  String get modeEditorDescription;

  /// No description provided for @modeEditorOrder.
  ///
  /// In en, this message translates to:
  /// **'Order'**
  String get modeEditorOrder;

  /// No description provided for @modeEditorRawPrompt.
  ///
  /// In en, this message translates to:
  /// **'Raw prompt'**
  String get modeEditorRawPrompt;

  /// No description provided for @modeEditorRawPromptHelper.
  ///
  /// In en, this message translates to:
  /// **'This is the full mode prompt injected without GUI rewriting.'**
  String get modeEditorRawPromptHelper;

  /// No description provided for @modeEditorWorkflowTitle.
  ///
  /// In en, this message translates to:
  /// **'Workflow title'**
  String get modeEditorWorkflowTitle;

  /// No description provided for @modeEditorWorkflowGoal.
  ///
  /// In en, this message translates to:
  /// **'Workflow goal'**
  String get modeEditorWorkflowGoal;

  /// No description provided for @modeEditorInitialStateLabel.
  ///
  /// In en, this message translates to:
  /// **'Initial state'**
  String get modeEditorInitialStateLabel;

  /// No description provided for @modeEditorWorkflowSummary.
  ///
  /// In en, this message translates to:
  /// **'{states} states · {transitions} transitions'**
  String modeEditorWorkflowSummary(int states, int transitions);

  /// No description provided for @modeEditorNoWorkflowToolHint.
  ///
  /// In en, this message translates to:
  /// **'Without a workflow there is no stage graph or workflow tools.'**
  String get modeEditorNoWorkflowToolHint;

  /// No description provided for @modeEditorPreviewUnavailable.
  ///
  /// In en, this message translates to:
  /// **'This mode has no workflow to preview.'**
  String get modeEditorPreviewUnavailable;

  /// No description provided for @modeEditorRunPreview.
  ///
  /// In en, this message translates to:
  /// **'Run preview'**
  String get modeEditorRunPreview;

  /// No description provided for @modeEditorPreviewSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Bounded replay uses the production Rust state machine; it never rewrites the configured initial state.'**
  String get modeEditorPreviewSubtitle;

  /// No description provided for @modeEditorStartPreview.
  ///
  /// In en, this message translates to:
  /// **'Start preview'**
  String get modeEditorStartPreview;

  /// No description provided for @modeEditorRestart.
  ///
  /// In en, this message translates to:
  /// **'Restart'**
  String get modeEditorRestart;

  /// No description provided for @modeEditorTransitionReason.
  ///
  /// In en, this message translates to:
  /// **'Transition reason'**
  String get modeEditorTransitionReason;

  /// No description provided for @modeEditorTransitionReasonHint.
  ///
  /// In en, this message translates to:
  /// **'Manually confirm stage completion and guard'**
  String get modeEditorTransitionReasonHint;

  /// No description provided for @modeEditorTransitionReasonHelper.
  ///
  /// In en, this message translates to:
  /// **'Sent as the reason when advancing to a successor.'**
  String get modeEditorTransitionReasonHelper;

  /// No description provided for @modeEditorAllowedNextStates.
  ///
  /// In en, this message translates to:
  /// **'Allowed next states · {count}'**
  String modeEditorAllowedNextStates(int count);

  /// No description provided for @modeEditorTerminalReached.
  ///
  /// In en, this message translates to:
  /// **'Reached a final state. Restarting never rewrites the saved initial state.'**
  String get modeEditorTerminalReached;

  /// No description provided for @modeEditorPreviewIntroText.
  ///
  /// In en, this message translates to:
  /// **'Preview starts from the current JSON document. Each step follows one valid transition from the current state and keeps the path in this preview.'**
  String get modeEditorPreviewIntroText;

  /// No description provided for @modeEditorPreviewAccepted.
  ///
  /// In en, this message translates to:
  /// **'Preview accepted.'**
  String get modeEditorPreviewAccepted;

  /// No description provided for @modeEditorPreviewRejected.
  ///
  /// In en, this message translates to:
  /// **'Preview rejected.'**
  String get modeEditorPreviewRejected;

  /// No description provided for @modeEditorCurrentStage.
  ///
  /// In en, this message translates to:
  /// **'Current stage'**
  String get modeEditorCurrentStage;

  /// No description provided for @modeEditorPath.
  ///
  /// In en, this message translates to:
  /// **'Path'**
  String get modeEditorPath;

  /// No description provided for @modeEditorAdvance.
  ///
  /// In en, this message translates to:
  /// **'Advance'**
  String get modeEditorAdvance;

  /// No description provided for @modeEditorPreviewHistory.
  ///
  /// In en, this message translates to:
  /// **'Preview history'**
  String get modeEditorPreviewHistory;

  /// No description provided for @modeDeletedUsingSnapshot.
  ///
  /// In en, this message translates to:
  /// **'Deleted mode · using saved snapshot'**
  String get modeDeletedUsingSnapshot;

  /// No description provided for @modeDeletedChooseAnother.
  ///
  /// In en, this message translates to:
  /// **'This mode was deleted. Choose another mode.'**
  String get modeDeletedChooseAnother;

  /// No description provided for @modeSnapshotBadge.
  ///
  /// In en, this message translates to:
  /// **'Snapshot'**
  String get modeSnapshotBadge;

  /// No description provided for @modeDeletedBadge.
  ///
  /// In en, this message translates to:
  /// **'Deleted'**
  String get modeDeletedBadge;

  /// No description provided for @settingsAccountProtocol.
  ///
  /// In en, this message translates to:
  /// **'Account protocol'**
  String get settingsAccountProtocol;

  /// No description provided for @statisticsGroupTotal.
  ///
  /// In en, this message translates to:
  /// **'Group total'**
  String get statisticsGroupTotal;

  /// No description provided for @statisticsAllEfforts.
  ///
  /// In en, this message translates to:
  /// **'All effort levels'**
  String get statisticsAllEfforts;

  /// No description provided for @statisticsEffortBreakdownTitle.
  ///
  /// In en, this message translates to:
  /// **'Effort and request tier breakdown'**
  String get statisticsEffortBreakdownTitle;

  /// No description provided for @statisticsRequestedServiceTier.
  ///
  /// In en, this message translates to:
  /// **'Request speed tier'**
  String get statisticsRequestedServiceTier;

  /// No description provided for @statisticsAllServiceTiers.
  ///
  /// In en, this message translates to:
  /// **'All request tiers'**
  String get statisticsAllServiceTiers;

  /// No description provided for @statisticsServiceTierStandard.
  ///
  /// In en, this message translates to:
  /// **'Standard'**
  String get statisticsServiceTierStandard;

  /// No description provided for @statisticsServiceTierUnrecorded.
  ///
  /// In en, this message translates to:
  /// **'Not recorded'**
  String get statisticsServiceTierUnrecorded;

  /// No description provided for @statisticsServiceTierNotApplicable.
  ///
  /// In en, this message translates to:
  /// **'Not applicable'**
  String get statisticsServiceTierNotApplicable;

  /// No description provided for @accountProtocolOpenAi.
  ///
  /// In en, this message translates to:
  /// **'OpenAI'**
  String get accountProtocolOpenAi;

  /// No description provided for @accountProtocolDeepSeek.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek'**
  String get accountProtocolDeepSeek;

  /// No description provided for @accountProtocolZhipu.
  ///
  /// In en, this message translates to:
  /// **'Zhipu'**
  String get accountProtocolZhipu;

  /// No description provided for @accountProtocolMiMo.
  ///
  /// In en, this message translates to:
  /// **'MiMo'**
  String get accountProtocolMiMo;

  /// No description provided for @accountProtocolXai.
  ///
  /// In en, this message translates to:
  /// **'xAI'**
  String get accountProtocolXai;

  /// No description provided for @accountProtocolGemini.
  ///
  /// In en, this message translates to:
  /// **'Google Gemini'**
  String get accountProtocolGemini;

  /// No description provided for @accountProtocolCustom.
  ///
  /// In en, this message translates to:
  /// **'Custom (OpenAI compatible)'**
  String get accountProtocolCustom;

  /// No description provided for @timelineWaitToolsTitle.
  ///
  /// In en, this message translates to:
  /// **'Waiting for tools'**
  String get timelineWaitToolsTitle;

  /// No description provided for @timelineWaitMessagesTitle.
  ///
  /// In en, this message translates to:
  /// **'Waiting for a subagent or new message'**
  String get timelineWaitMessagesTitle;

  /// No description provided for @timelineWaitTimerTitle.
  ///
  /// In en, this message translates to:
  /// **'Timer'**
  String get timelineWaitTimerTitle;

  /// No description provided for @timelineWaitTimerElapsed.
  ///
  /// In en, this message translates to:
  /// **'Timer elapsed'**
  String get timelineWaitTimerElapsed;

  /// No description provided for @timelineWaitReady.
  ///
  /// In en, this message translates to:
  /// **'A waited source is ready'**
  String get timelineWaitReady;

  /// No description provided for @timelineWaitMessagesReady.
  ///
  /// In en, this message translates to:
  /// **'A new message arrived'**
  String get timelineWaitMessagesReady;

  /// No description provided for @timelineWaitTimedOut.
  ///
  /// In en, this message translates to:
  /// **'Wait timed out'**
  String get timelineWaitTimedOut;

  /// No description provided for @timelineWaitCancelled.
  ///
  /// In en, this message translates to:
  /// **'Wait cancelled'**
  String get timelineWaitCancelled;

  /// No description provided for @timelineWaitFailed.
  ///
  /// In en, this message translates to:
  /// **'Wait failed'**
  String get timelineWaitFailed;

  /// No description provided for @timelineWaitInterrupted.
  ///
  /// In en, this message translates to:
  /// **'Wait stopped'**
  String get timelineWaitInterrupted;

  /// No description provided for @timelineWaitTargetCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 task} other{{count} tasks}}'**
  String timelineWaitTargetCount(int count);

  /// No description provided for @timelineWaitMessageSource.
  ///
  /// In en, this message translates to:
  /// **'New messages'**
  String get timelineWaitMessageSource;

  /// No description provided for @timelineWaitMaxDuration.
  ///
  /// In en, this message translates to:
  /// **'up to {duration}'**
  String timelineWaitMaxDuration(String duration);

  /// No description provided for @timelineWaitTimerDuration.
  ///
  /// In en, this message translates to:
  /// **'{duration}'**
  String timelineWaitTimerDuration(String duration);

  /// No description provided for @timelineWaitMessagesMayWake.
  ///
  /// In en, this message translates to:
  /// **'A new message can wake this wait early'**
  String get timelineWaitMessagesMayWake;

  /// No description provided for @timelineWaitAnyTerminalRule.
  ///
  /// In en, this message translates to:
  /// **'Continue when any selected task finishes'**
  String get timelineWaitAnyTerminalRule;

  /// No description provided for @timelineWaitAllSucceededRule.
  ///
  /// In en, this message translates to:
  /// **'Continue when all selected tasks succeed'**
  String get timelineWaitAllSucceededRule;

  /// No description provided for @timelineWaitAnyReadyRule.
  ///
  /// In en, this message translates to:
  /// **'Returns when any selected task or a new message is ready'**
  String get timelineWaitAnyReadyRule;

  /// No description provided for @timelineWaitDiagnostics.
  ///
  /// In en, this message translates to:
  /// **'Diagnostics'**
  String get timelineWaitDiagnostics;

  /// No description provided for @timelineWaitUnknownStatus.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get timelineWaitUnknownStatus;

  /// No description provided for @timelineWaitStatusRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get timelineWaitStatusRunning;

  /// No description provided for @timelineWaitStatusSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Succeeded'**
  String get timelineWaitStatusSucceeded;

  /// No description provided for @timelineWaitStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get timelineWaitStatusFailed;

  /// No description provided for @timelineWaitStatusCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get timelineWaitStatusCancelled;

  /// No description provided for @timelineWaitStatusInterrupted.
  ///
  /// In en, this message translates to:
  /// **'Stopped'**
  String get timelineWaitStatusInterrupted;

  /// No description provided for @conversationActivityWaitingApi.
  ///
  /// In en, this message translates to:
  /// **'Waiting for response'**
  String get conversationActivityWaitingApi;

  /// No description provided for @conversationActivityWaitingDuration.
  ///
  /// In en, this message translates to:
  /// **'Waited {duration}'**
  String conversationActivityWaitingDuration(String duration);

  /// No description provided for @conversationActivitySteering.
  ///
  /// In en, this message translates to:
  /// **'Resuming with new input'**
  String get conversationActivitySteering;

  /// No description provided for @conversationActivityWaitingTools.
  ///
  /// In en, this message translates to:
  /// **'Waiting for tools'**
  String get conversationActivityWaitingTools;

  /// No description provided for @conversationActivityWaitingMessages.
  ///
  /// In en, this message translates to:
  /// **'Waiting for a subagent or new message'**
  String get conversationActivityWaitingMessages;

  /// No description provided for @conversationActivityWaitingTimer.
  ///
  /// In en, this message translates to:
  /// **'Timer'**
  String get conversationActivityWaitingTimer;

  /// No description provided for @settingsModelAutoCompactAdjusted.
  ///
  /// In en, this message translates to:
  /// **'The effective threshold was adjusted to fit the latest maximum context window.'**
  String get settingsModelAutoCompactAdjusted;

  /// No description provided for @modelContextParametersInvalid.
  ///
  /// In en, this message translates to:
  /// **'Inconsistent context parameters'**
  String get modelContextParametersInvalid;

  /// No description provided for @statusCompactNow.
  ///
  /// In en, this message translates to:
  /// **'Compact now'**
  String get statusCompactNow;

  /// No description provided for @statusCompacting.
  ///
  /// In en, this message translates to:
  /// **'Compacting…'**
  String get statusCompacting;

  /// No description provided for @statusCompactionFailed.
  ///
  /// In en, this message translates to:
  /// **'Compaction failed. Try again.'**
  String get statusCompactionFailed;

  /// No description provided for @settingsModelAutoCompactCustom.
  ///
  /// In en, this message translates to:
  /// **'Custom'**
  String get settingsModelAutoCompactCustom;

  /// No description provided for @acpAccountPickerTitle.
  ///
  /// In en, this message translates to:
  /// **'Add account'**
  String get acpAccountPickerTitle;

  /// No description provided for @acpAccountPickerNativeGroup.
  ///
  /// In en, this message translates to:
  /// **'Model API account'**
  String get acpAccountPickerNativeGroup;

  /// No description provided for @acpAccountPickerAcpGroup.
  ///
  /// In en, this message translates to:
  /// **'Agent integration (ACP)'**
  String get acpAccountPickerAcpGroup;

  /// No description provided for @acpAccountNoApiKeyHint.
  ///
  /// In en, this message translates to:
  /// **'No API key needed — the official program handles sign-in.'**
  String get acpAccountNoApiKeyHint;

  /// No description provided for @acpAccountSaveAndConnect.
  ///
  /// In en, this message translates to:
  /// **'Add and connect'**
  String get acpAccountSaveAndConnect;

  /// No description provided for @acpAccountSavedConnectIncomplete.
  ///
  /// In en, this message translates to:
  /// **'Account saved. Connection not finished: {reason}'**
  String acpAccountSavedConnectIncomplete(String reason);

  /// No description provided for @acpAccountSaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not save this integration: {reason}'**
  String acpAccountSaveFailed(String reason);

  /// No description provided for @acpAccountProviderChip.
  ///
  /// In en, this message translates to:
  /// **'ACP'**
  String get acpAccountProviderChip;

  /// No description provided for @acpAccountScopeNotice.
  ///
  /// In en, this message translates to:
  /// **'This version only configures the account and sign-in. ACP chat and model selection are not available yet.'**
  String get acpAccountScopeNotice;

  /// No description provided for @acpAccountRemoveNotLogout.
  ///
  /// In en, this message translates to:
  /// **'Removing an integration does not sign out the official program.'**
  String get acpAccountRemoveNotLogout;

  /// No description provided for @acpAccountRemoveFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not remove this integration.'**
  String get acpAccountRemoveFailed;

  /// No description provided for @acpAuthUnchecked.
  ///
  /// In en, this message translates to:
  /// **'Connection not checked yet.'**
  String get acpAuthUnchecked;

  /// No description provided for @acpAuthChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking connection…'**
  String get acpAuthChecking;

  /// No description provided for @acpInitialConfigurationStale.
  ///
  /// In en, this message translates to:
  /// **'Showing the last available configuration'**
  String get acpInitialConfigurationStale;

  /// No description provided for @sessionDraftReopen.
  ///
  /// In en, this message translates to:
  /// **'Edit draft configuration'**
  String get sessionDraftReopen;

  /// No description provided for @sessionDraftRecover.
  ///
  /// In en, this message translates to:
  /// **'Recover first submission'**
  String get sessionDraftRecover;

  /// No description provided for @sessionDraftAbandon.
  ///
  /// In en, this message translates to:
  /// **'Abandon submission'**
  String get sessionDraftAbandon;

  /// No description provided for @sessionDraftAbandonDetails.
  ///
  /// In en, this message translates to:
  /// **'You can start a new draft after abandoning this submission. The provider may already have created a session or received the message. Its workspace and session files will be kept.'**
  String get sessionDraftAbandonDetails;

  /// No description provided for @acpAuthRequiredTitle.
  ///
  /// In en, this message translates to:
  /// **'Sign-in required'**
  String get acpAuthRequiredTitle;

  /// No description provided for @acpAuthRequiredBody.
  ///
  /// In en, this message translates to:
  /// **'The official program reported the sign-in methods below.'**
  String get acpAuthRequiredBody;

  /// No description provided for @acpAuthMethodLabel.
  ///
  /// In en, this message translates to:
  /// **'Sign-in method'**
  String get acpAuthMethodLabel;

  /// No description provided for @acpAuthLogin.
  ///
  /// In en, this message translates to:
  /// **'Sign in'**
  String get acpAuthLogin;

  /// No description provided for @acpAuthAuthenticatingTitle.
  ///
  /// In en, this message translates to:
  /// **'Waiting for sign-in'**
  String get acpAuthAuthenticatingTitle;

  /// No description provided for @acpAuthAuthenticatingBody.
  ///
  /// In en, this message translates to:
  /// **'Finish signing in inside the official sign-in window. This page keeps following the same attempt.'**
  String get acpAuthAuthenticatingBody;

  /// No description provided for @acpAuthVerifyingTitle.
  ///
  /// In en, this message translates to:
  /// **'Verifying sign-in…'**
  String get acpAuthVerifyingTitle;

  /// No description provided for @acpAuthVerifiedTitle.
  ///
  /// In en, this message translates to:
  /// **'Connected'**
  String get acpAuthVerifiedTitle;

  /// No description provided for @acpAuthVerifiedAt.
  ///
  /// In en, this message translates to:
  /// **'Verified {time}'**
  String acpAuthVerifiedAt(String time);

  /// No description provided for @acpAuthRecheck.
  ///
  /// In en, this message translates to:
  /// **'Check again'**
  String get acpAuthRecheck;

  /// No description provided for @acpAuthCheck.
  ///
  /// In en, this message translates to:
  /// **'Check connection'**
  String get acpAuthCheck;

  /// No description provided for @acpAuthCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel sign-in'**
  String get acpAuthCancel;

  /// No description provided for @acpAuthCancelCheck.
  ///
  /// In en, this message translates to:
  /// **'Cancel check'**
  String get acpAuthCancelCheck;

  /// No description provided for @acpAuthCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling…'**
  String get acpAuthCancelling;

  /// No description provided for @acpAuthCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled.'**
  String get acpAuthCancelled;

  /// No description provided for @acpAuthFailedTitle.
  ///
  /// In en, this message translates to:
  /// **'Connection failed'**
  String get acpAuthFailedTitle;

  /// No description provided for @acpAuthTerminalOnly.
  ///
  /// In en, this message translates to:
  /// **'The server only offers terminal sign-in, which this version does not support.'**
  String get acpAuthTerminalOnly;

  /// No description provided for @acpAuthUnsupportedOnly.
  ///
  /// In en, this message translates to:
  /// **'The server only offers sign-in methods this version does not implement.'**
  String get acpAuthUnsupportedOnly;

  /// No description provided for @acpAuthClosingTitle.
  ///
  /// In en, this message translates to:
  /// **'Finishing cleanup'**
  String get acpAuthClosingTitle;

  /// No description provided for @acpAuthClosingBody.
  ///
  /// In en, this message translates to:
  /// **'The protocol exchange is over; the process and its pipes are still being joined. No new attempt starts until this settles.'**
  String get acpAuthClosingBody;

  /// No description provided for @acpAuthServerUnknown.
  ///
  /// In en, this message translates to:
  /// **'The server did not provide its identity.'**
  String get acpAuthServerUnknown;

  /// No description provided for @acpAuthMethodSelectHint.
  ///
  /// In en, this message translates to:
  /// **'Choose a sign-in method'**
  String get acpAuthMethodSelectHint;

  /// No description provided for @acpAuthMethodRequired.
  ///
  /// In en, this message translates to:
  /// **'Select a sign-in method to continue.'**
  String get acpAuthMethodRequired;

  /// No description provided for @acpAuthRowClosing.
  ///
  /// In en, this message translates to:
  /// **'Cleaning up'**
  String get acpAuthRowClosing;

  /// No description provided for @acpAccountInstallOpen.
  ///
  /// In en, this message translates to:
  /// **'Open official guide'**
  String get acpAccountInstallOpen;

  /// No description provided for @acpAuthNoMethods.
  ///
  /// In en, this message translates to:
  /// **'The server did not offer a usable sign-in method.'**
  String get acpAuthNoMethods;

  /// No description provided for @acpAuthRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get acpAuthRetry;

  /// No description provided for @acpAuthEditConfig.
  ///
  /// In en, this message translates to:
  /// **'Edit configuration'**
  String get acpAuthEditConfig;

  /// No description provided for @acpAuthDone.
  ///
  /// In en, this message translates to:
  /// **'Done'**
  String get acpAuthDone;

  /// No description provided for @acpAuthDiagnostics.
  ///
  /// In en, this message translates to:
  /// **'Technical details'**
  String get acpAuthDiagnostics;

  /// No description provided for @acpAuthStageLabel.
  ///
  /// In en, this message translates to:
  /// **'Stage: {stage}'**
  String acpAuthStageLabel(String stage);

  /// No description provided for @acpAuthCodeLabel.
  ///
  /// In en, this message translates to:
  /// **'Reason: {code}'**
  String acpAuthCodeLabel(String code);

  /// No description provided for @acpAuthRowUnchecked.
  ///
  /// In en, this message translates to:
  /// **'Not checked'**
  String get acpAuthRowUnchecked;

  /// No description provided for @acpAuthRowChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking'**
  String get acpAuthRowChecking;

  /// No description provided for @acpAuthRowRequired.
  ///
  /// In en, this message translates to:
  /// **'Sign-in required'**
  String get acpAuthRowRequired;

  /// No description provided for @acpAuthRowAuthenticating.
  ///
  /// In en, this message translates to:
  /// **'Signing in'**
  String get acpAuthRowAuthenticating;

  /// No description provided for @acpAuthRowVerifying.
  ///
  /// In en, this message translates to:
  /// **'Verifying'**
  String get acpAuthRowVerifying;

  /// No description provided for @acpAuthRowVerified.
  ///
  /// In en, this message translates to:
  /// **'Connected'**
  String get acpAuthRowVerified;

  /// No description provided for @acpAuthRowCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling'**
  String get acpAuthRowCancelling;

  /// No description provided for @acpAuthRowCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get acpAuthRowCancelled;

  /// No description provided for @acpAuthRowFailed.
  ///
  /// In en, this message translates to:
  /// **'Connection failed'**
  String get acpAuthRowFailed;

  /// No description provided for @acpAccountDetailsSummary.
  ///
  /// In en, this message translates to:
  /// **'Official ACP integration — no API key needed.'**
  String get acpAccountDetailsSummary;

  /// No description provided for @acpAccountConnectionInfoTitle.
  ///
  /// In en, this message translates to:
  /// **'Connection details'**
  String get acpAccountConnectionInfoTitle;

  /// No description provided for @acpAccountProviderLabel.
  ///
  /// In en, this message translates to:
  /// **'Provider'**
  String get acpAccountProviderLabel;

  /// No description provided for @acpAuthFailureSummary.
  ///
  /// In en, this message translates to:
  /// **'{reason} ({stage})'**
  String acpAuthFailureSummary(String reason, String stage);

  /// No description provided for @acpFailureCodeStartup.
  ///
  /// In en, this message translates to:
  /// **'Process start failed'**
  String get acpFailureCodeStartup;

  /// No description provided for @acpFailureCodeMissingExecutable.
  ///
  /// In en, this message translates to:
  /// **'Server program not found'**
  String get acpFailureCodeMissingExecutable;

  /// No description provided for @acpFailureCodeIo.
  ///
  /// In en, this message translates to:
  /// **'I/O error'**
  String get acpFailureCodeIo;

  /// No description provided for @acpFailureCodeUnsupportedVersion.
  ///
  /// In en, this message translates to:
  /// **'Unsupported protocol version'**
  String get acpFailureCodeUnsupportedVersion;

  /// No description provided for @acpFailureCodeUnsupportedMethod.
  ///
  /// In en, this message translates to:
  /// **'Unsupported sign-in method'**
  String get acpFailureCodeUnsupportedMethod;

  /// No description provided for @acpFailureCodeAuthentication.
  ///
  /// In en, this message translates to:
  /// **'Sign-in failed'**
  String get acpFailureCodeAuthentication;

  /// No description provided for @acpFailureCodeProbe.
  ///
  /// In en, this message translates to:
  /// **'Connection check failed'**
  String get acpFailureCodeProbe;

  /// No description provided for @acpFailureCodeProtocol.
  ///
  /// In en, this message translates to:
  /// **'Protocol error'**
  String get acpFailureCodeProtocol;

  /// No description provided for @acpFailureCodeTransport.
  ///
  /// In en, this message translates to:
  /// **'Transport error'**
  String get acpFailureCodeTransport;

  /// No description provided for @acpFailureCodeTimeout.
  ///
  /// In en, this message translates to:
  /// **'Timed out'**
  String get acpFailureCodeTimeout;

  /// No description provided for @acpFailureCodeResourceLimit.
  ///
  /// In en, this message translates to:
  /// **'Resource limit reached'**
  String get acpFailureCodeResourceLimit;

  /// No description provided for @acpFailureCodeCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get acpFailureCodeCancelled;

  /// No description provided for @acpFailureCodeConfigChanged.
  ///
  /// In en, this message translates to:
  /// **'Configuration changed'**
  String get acpFailureCodeConfigChanged;

  /// No description provided for @acpFailureCodeCleanup.
  ///
  /// In en, this message translates to:
  /// **'Cleanup failed'**
  String get acpFailureCodeCleanup;

  /// No description provided for @acpFailureStageProcess.
  ///
  /// In en, this message translates to:
  /// **'during process start'**
  String get acpFailureStageProcess;

  /// No description provided for @acpFailureStageConfig.
  ///
  /// In en, this message translates to:
  /// **'during configuration read'**
  String get acpFailureStageConfig;

  /// No description provided for @acpFailureStageInitialize.
  ///
  /// In en, this message translates to:
  /// **'during initialization'**
  String get acpFailureStageInitialize;

  /// No description provided for @acpFailureStageAuthenticate.
  ///
  /// In en, this message translates to:
  /// **'during sign-in'**
  String get acpFailureStageAuthenticate;

  /// No description provided for @acpFailureStageProbe.
  ///
  /// In en, this message translates to:
  /// **'during connection check'**
  String get acpFailureStageProbe;

  /// No description provided for @acpFailureStageClose.
  ///
  /// In en, this message translates to:
  /// **'during session close'**
  String get acpFailureStageClose;

  /// No description provided for @acpFailureStageCleanup.
  ///
  /// In en, this message translates to:
  /// **'during cleanup'**
  String get acpFailureStageCleanup;

  /// No description provided for @acpFailureMissingExecutableRecovery.
  ///
  /// In en, this message translates to:
  /// **'Check the configured executable path.'**
  String get acpFailureMissingExecutableRecovery;

  /// No description provided for @acpFailureCleanupRemoteProbeClose.
  ///
  /// In en, this message translates to:
  /// **'Could not close the remote ACP probe session.'**
  String get acpFailureCleanupRemoteProbeClose;

  /// No description provided for @acpFailureCleanupLocalProcessPipe.
  ///
  /// In en, this message translates to:
  /// **'Local ACP process or pipe cleanup failed.'**
  String get acpFailureCleanupLocalProcessPipe;

  /// No description provided for @studioFailureCodeNotInitialized.
  ///
  /// In en, this message translates to:
  /// **'Not initialized'**
  String get studioFailureCodeNotInitialized;

  /// No description provided for @studioFailureCodeRuntimeStopped.
  ///
  /// In en, this message translates to:
  /// **'Runtime stopped'**
  String get studioFailureCodeRuntimeStopped;

  /// No description provided for @studioFailureCodeInstanceBusy.
  ///
  /// In en, this message translates to:
  /// **'Another operation is running'**
  String get studioFailureCodeInstanceBusy;

  /// No description provided for @studioFailureCodeInvalidArgument.
  ///
  /// In en, this message translates to:
  /// **'Invalid request'**
  String get studioFailureCodeInvalidArgument;

  /// No description provided for @studioFailureCodeNotFound.
  ///
  /// In en, this message translates to:
  /// **'Not found'**
  String get studioFailureCodeNotFound;

  /// No description provided for @studioFailureCodeBusy.
  ///
  /// In en, this message translates to:
  /// **'Busy'**
  String get studioFailureCodeBusy;

  /// No description provided for @studioFailureCodeConflict.
  ///
  /// In en, this message translates to:
  /// **'Conflict'**
  String get studioFailureCodeConflict;

  /// No description provided for @studioFailureCodeStaleRevision.
  ///
  /// In en, this message translates to:
  /// **'Outdated revision'**
  String get studioFailureCodeStaleRevision;

  /// No description provided for @studioFailureCodePermissionDenied.
  ///
  /// In en, this message translates to:
  /// **'Permission denied'**
  String get studioFailureCodePermissionDenied;

  /// No description provided for @studioFailureCodeCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get studioFailureCodeCancelled;

  /// No description provided for @studioFailureCodeCancellationTooLate.
  ///
  /// In en, this message translates to:
  /// **'Too late to cancel'**
  String get studioFailureCodeCancellationTooLate;

  /// No description provided for @studioFailureCodeOverloaded.
  ///
  /// In en, this message translates to:
  /// **'Overloaded'**
  String get studioFailureCodeOverloaded;

  /// No description provided for @studioFailureCodeUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Unavailable'**
  String get studioFailureCodeUnavailable;

  /// No description provided for @studioFailureCodeProtocol.
  ///
  /// In en, this message translates to:
  /// **'Protocol error'**
  String get studioFailureCodeProtocol;

  /// No description provided for @studioFailureCodeStorage.
  ///
  /// In en, this message translates to:
  /// **'Storage error'**
  String get studioFailureCodeStorage;

  /// No description provided for @studioFailureCodeUpdate.
  ///
  /// In en, this message translates to:
  /// **'Update error'**
  String get studioFailureCodeUpdate;

  /// No description provided for @studioFailureCodeInternal.
  ///
  /// In en, this message translates to:
  /// **'Internal error'**
  String get studioFailureCodeInternal;

  /// No description provided for @acpAuthCancellingBody.
  ///
  /// In en, this message translates to:
  /// **'Waiting for the sign-in window and its process to finish.'**
  String get acpAuthCancellingBody;

  /// No description provided for @acpAuthCancelledBody.
  ///
  /// In en, this message translates to:
  /// **'No attempt is running now. You can check or sign in again.'**
  String get acpAuthCancelledBody;

  /// No description provided for @acpAuthCommandFailure.
  ///
  /// In en, this message translates to:
  /// **'The request was not accepted. {reason}'**
  String acpAuthCommandFailure(String reason);

  /// No description provided for @acpAuthCommandUnavailable.
  ///
  /// In en, this message translates to:
  /// **'The request could not be completed.'**
  String get acpAuthCommandUnavailable;

  /// No description provided for @botsPlatformFeishu.
  ///
  /// In en, this message translates to:
  /// **'Feishu'**
  String get botsPlatformFeishu;

  /// No description provided for @botsPlatformFeishuChina.
  ///
  /// In en, this message translates to:
  /// **'Feishu China'**
  String get botsPlatformFeishuChina;

  /// No description provided for @botsModelTitle.
  ///
  /// In en, this message translates to:
  /// **'Model & reasoning'**
  String get botsModelTitle;

  /// No description provided for @botsAccessTitle.
  ///
  /// In en, this message translates to:
  /// **'Access control'**
  String get botsAccessTitle;

  /// No description provided for @botsConnectionSettings.
  ///
  /// In en, this message translates to:
  /// **'App & advanced'**
  String get botsConnectionSettings;

  /// No description provided for @botsWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Workspace'**
  String get botsWorkspace;

  /// No description provided for @botsPlatformTools.
  ///
  /// In en, this message translates to:
  /// **'Messages & test send'**
  String get botsPlatformTools;

  /// No description provided for @botsBackToList.
  ///
  /// In en, this message translates to:
  /// **'Back to bots'**
  String get botsBackToList;

  /// No description provided for @botsSearchHint.
  ///
  /// In en, this message translates to:
  /// **'Search bots or App ID'**
  String get botsSearchHint;

  /// No description provided for @botsCountLabel.
  ///
  /// In en, this message translates to:
  /// **'{count} total'**
  String botsCountLabel(int count);

  /// No description provided for @botsPendingPairingCount.
  ///
  /// In en, this message translates to:
  /// **'{count} pending'**
  String botsPendingPairingCount(int count);

  /// No description provided for @botsUnconfiguredModel.
  ///
  /// In en, this message translates to:
  /// **'No model'**
  String get botsUnconfiguredModel;

  /// No description provided for @botsEmptySearchTitle.
  ///
  /// In en, this message translates to:
  /// **'No matching bots'**
  String get botsEmptySearchTitle;

  /// No description provided for @botsClearSearch.
  ///
  /// In en, this message translates to:
  /// **'Clear search'**
  String get botsClearSearch;

  /// No description provided for @botsSetupRecommended.
  ///
  /// In en, this message translates to:
  /// **'Recommended'**
  String get botsSetupRecommended;

  /// No description provided for @botsSetupScanTag.
  ///
  /// In en, this message translates to:
  /// **'Auto-configures scopes & events'**
  String get botsSetupScanTag;

  /// No description provided for @botsSetupManualTag.
  ///
  /// In en, this message translates to:
  /// **'Use App ID & App Secret'**
  String get botsSetupManualTag;

  /// No description provided for @botsNameHint.
  ///
  /// In en, this message translates to:
  /// **'e.g. Dev Assistant'**
  String get botsNameHint;

  /// No description provided for @botsScanStartAction.
  ///
  /// In en, this message translates to:
  /// **'Generate Feishu QR code'**
  String get botsScanStartAction;

  /// No description provided for @botsPermissionsExpandTitle.
  ///
  /// In en, this message translates to:
  /// **'App scopes & event (7 scopes · 1 event)'**
  String get botsPermissionsExpandTitle;

  /// No description provided for @botsCopyPermissionsJson.
  ///
  /// In en, this message translates to:
  /// **'Copy permissions JSON'**
  String get botsCopyPermissionsJson;

  /// No description provided for @botsCopyEventName.
  ///
  /// In en, this message translates to:
  /// **'Copy event'**
  String get botsCopyEventName;

  /// No description provided for @botsCopied.
  ///
  /// In en, this message translates to:
  /// **'Copied'**
  String get botsCopied;

  /// No description provided for @botsManualStep1Title.
  ///
  /// In en, this message translates to:
  /// **'Prepare app in Feishu Console'**
  String get botsManualStep1Title;

  /// No description provided for @botsManualStep1ItemCapability.
  ///
  /// In en, this message translates to:
  /// **'Enable Bot capability'**
  String get botsManualStep1ItemCapability;

  /// No description provided for @botsManualStep1ItemPermissions.
  ///
  /// In en, this message translates to:
  /// **'Permissions → Batch import JSON'**
  String get botsManualStep1ItemPermissions;

  /// No description provided for @botsManualStep1ItemCredentials.
  ///
  /// In en, this message translates to:
  /// **'Credentials → Copy App ID & Secret'**
  String get botsManualStep1ItemCredentials;

  /// No description provided for @botsManualStep2Title.
  ///
  /// In en, this message translates to:
  /// **'Save credentials'**
  String get botsManualStep2Title;

  /// No description provided for @botsManualStep3Title.
  ///
  /// In en, this message translates to:
  /// **'Connect first, then subscribe & publish'**
  String get botsManualStep3Title;

  /// No description provided for @botsManualStep3OrderNote.
  ///
  /// In en, this message translates to:
  /// **'Feishu requires an active local WebSocket connection before saving long-connection events'**
  String get botsManualStep3OrderNote;

  /// No description provided for @botsManualStep3ItemConnect.
  ///
  /// In en, this message translates to:
  /// **'Enable connection on details until Connected'**
  String get botsManualStep3ItemConnect;

  /// No description provided for @botsManualStep3ItemEvent.
  ///
  /// In en, this message translates to:
  /// **'Events → Long connection → Add im.message.receive_v1'**
  String get botsManualStep3ItemEvent;

  /// No description provided for @botsManualStep3ItemPublish.
  ///
  /// In en, this message translates to:
  /// **'Version & Release → Set availability & publish'**
  String get botsManualStep3ItemPublish;

  /// No description provided for @botsSaveAndContinue.
  ///
  /// In en, this message translates to:
  /// **'Save & continue'**
  String get botsSaveAndContinue;

  /// No description provided for @botsScanPhoneCaption.
  ///
  /// In en, this message translates to:
  /// **'Scan with Feishu'**
  String get botsScanPhoneCaption;

  /// No description provided for @botsChecklistTitle.
  ///
  /// In en, this message translates to:
  /// **'Feishu setup checklist'**
  String get botsChecklistTitle;

  /// No description provided for @botsChecklistStep1.
  ///
  /// In en, this message translates to:
  /// **'Connect long connection'**
  String get botsChecklistStep1;

  /// No description provided for @botsChecklistStep2.
  ///
  /// In en, this message translates to:
  /// **'Subscribe im.message.receive_v1 via long connection'**
  String get botsChecklistStep2;

  /// No description provided for @botsChecklistStep3.
  ///
  /// In en, this message translates to:
  /// **'Publish version & send first message'**
  String get botsChecklistStep3;

  /// No description provided for @botsGroupAuthorizedBadge.
  ///
  /// In en, this message translates to:
  /// **'Authorized'**
  String get botsGroupAuthorizedBadge;

  /// No description provided for @botsEmptyConversations.
  ///
  /// In en, this message translates to:
  /// **'No conversations yet'**
  String get botsEmptyConversations;

  /// No description provided for @botsPairingTitle.
  ///
  /// In en, this message translates to:
  /// **'Pairing requests'**
  String get botsPairingTitle;

  /// No description provided for @botsPairingResendNote.
  ///
  /// In en, this message translates to:
  /// **'After approval, ask the sender to resend'**
  String get botsPairingResendNote;

  /// No description provided for @botsCredentialLabel.
  ///
  /// In en, this message translates to:
  /// **'Secret'**
  String get botsCredentialLabel;

  /// No description provided for @botsEditorBasicSection.
  ///
  /// In en, this message translates to:
  /// **'Basic'**
  String get botsEditorBasicSection;

  /// No description provided for @botsEditorCredentialsSection.
  ///
  /// In en, this message translates to:
  /// **'Feishu credentials'**
  String get botsEditorCredentialsSection;

  /// No description provided for @botsTestSendTitle.
  ///
  /// In en, this message translates to:
  /// **'Test send'**
  String get botsTestSendTitle;

  /// No description provided for @botsEmptyMessages.
  ///
  /// In en, this message translates to:
  /// **'No readable messages'**
  String get botsEmptyMessages;

  /// No description provided for @botsGroupHistoryPermissionTip.
  ///
  /// In en, this message translates to:
  /// **'Group history may require im:message.group_msg in Feishu Console'**
  String get botsGroupHistoryPermissionTip;

  /// No description provided for @settingsSshNextPage.
  ///
  /// In en, this message translates to:
  /// **'Next page'**
  String get settingsSshNextPage;

  /// No description provided for @acpInstallUnsupportedPlatform.
  ///
  /// In en, this message translates to:
  /// **'No official managed build of {version} exists for this platform.'**
  String acpInstallUnsupportedPlatform(String version);

  /// No description provided for @acpFailureStagePrepare.
  ///
  /// In en, this message translates to:
  /// **'Preparing the managed server'**
  String get acpFailureStagePrepare;

  /// No description provided for @acpFailureCodePreparationRequired.
  ///
  /// In en, this message translates to:
  /// **'The managed server is not prepared yet'**
  String get acpFailureCodePreparationRequired;

  /// No description provided for @acpFailureCodeInstallationInvalid.
  ///
  /// In en, this message translates to:
  /// **'The prepared server is incomplete or damaged'**
  String get acpFailureCodeInstallationInvalid;

  /// No description provided for @acpFailureCodeUnsupportedPlatform.
  ///
  /// In en, this message translates to:
  /// **'No official managed build for this platform'**
  String get acpFailureCodeUnsupportedPlatform;

  /// No description provided for @acpFailureCodeServerVersionMismatch.
  ///
  /// In en, this message translates to:
  /// **'The server version is not the supported one'**
  String get acpFailureCodeServerVersionMismatch;

  /// No description provided for @acpInstallFactVersion.
  ///
  /// In en, this message translates to:
  /// **'Version'**
  String get acpInstallFactVersion;

  /// No description provided for @acpInstallFactTarget.
  ///
  /// In en, this message translates to:
  /// **'Platform'**
  String get acpInstallFactTarget;

  /// No description provided for @acpInstallFactStage.
  ///
  /// In en, this message translates to:
  /// **'Stage'**
  String get acpInstallFactStage;

  /// No description provided for @acpInstallFactRetries.
  ///
  /// In en, this message translates to:
  /// **'Automatic retries'**
  String get acpInstallFactRetries;

  /// No description provided for @acpInstallRetryValue.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =0{None} other{{count} times}}'**
  String acpInstallRetryValue(int count);

  /// No description provided for @acpInstallProgressDownloaded.
  ///
  /// In en, this message translates to:
  /// **'{done} of {total} downloaded'**
  String acpInstallProgressDownloaded(String done, String total);

  /// No description provided for @acpInstallProgressUnknown.
  ///
  /// In en, this message translates to:
  /// **'{done} downloaded, total unknown'**
  String acpInstallProgressUnknown(String done);

  /// No description provided for @acpInstallProgressVerified.
  ///
  /// In en, this message translates to:
  /// **'{done} of {total} verified'**
  String acpInstallProgressVerified(String done, String total);

  /// No description provided for @acpInstallProgressVerifiedUnknown.
  ///
  /// In en, this message translates to:
  /// **'{done} verified, total unknown'**
  String acpInstallProgressVerifiedUnknown(String done);

  /// No description provided for @acpInstallProgressExtracted.
  ///
  /// In en, this message translates to:
  /// **'{done} of {total} extracted'**
  String acpInstallProgressExtracted(String done, String total);

  /// No description provided for @acpInstallProgressExtractedUnknown.
  ///
  /// In en, this message translates to:
  /// **'{done} extracted, total unknown'**
  String acpInstallProgressExtractedUnknown(String done);

  /// No description provided for @acpInstallProgressProcessed.
  ///
  /// In en, this message translates to:
  /// **'{done} of {total} processed'**
  String acpInstallProgressProcessed(String done, String total);

  /// No description provided for @acpInstallProgressProcessedUnknown.
  ///
  /// In en, this message translates to:
  /// **'{done} processed, total unknown'**
  String acpInstallProgressProcessedUnknown(String done);

  /// No description provided for @acpInstallProgressPercent.
  ///
  /// In en, this message translates to:
  /// **'{percent}%'**
  String acpInstallProgressPercent(int percent);

  /// No description provided for @acpInstallSpeed.
  ///
  /// In en, this message translates to:
  /// **'{speed}/s'**
  String acpInstallSpeed(String speed);

  /// No description provided for @acpInstallStageResolve.
  ///
  /// In en, this message translates to:
  /// **'Reading the official manifest'**
  String get acpInstallStageResolve;

  /// No description provided for @acpInstallStageWaitForLock.
  ///
  /// In en, this message translates to:
  /// **'Waiting for the install lock'**
  String get acpInstallStageWaitForLock;

  /// No description provided for @acpInstallStageDownload.
  ///
  /// In en, this message translates to:
  /// **'Downloading package'**
  String get acpInstallStageDownload;

  /// No description provided for @acpInstallStageVerify.
  ///
  /// In en, this message translates to:
  /// **'Verifying package'**
  String get acpInstallStageVerify;

  /// No description provided for @acpInstallStageExtract.
  ///
  /// In en, this message translates to:
  /// **'Extracting files'**
  String get acpInstallStageExtract;

  /// No description provided for @acpInstallStagePublish.
  ///
  /// In en, this message translates to:
  /// **'Publishing installation'**
  String get acpInstallStagePublish;

  /// No description provided for @acpInstallStageClose.
  ///
  /// In en, this message translates to:
  /// **'Closing download'**
  String get acpInstallStageClose;

  /// No description provided for @acpInstallStart.
  ///
  /// In en, this message translates to:
  /// **'Download and prepare'**
  String get acpInstallStart;

  /// No description provided for @acpInstallRestart.
  ///
  /// In en, this message translates to:
  /// **'Prepare again'**
  String get acpInstallRestart;

  /// No description provided for @acpInstallCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel download'**
  String get acpInstallCancel;

  /// No description provided for @acpInstallCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling…'**
  String get acpInstallCancelling;

  /// No description provided for @acpInstallCancelSharedHint.
  ///
  /// In en, this message translates to:
  /// **'Preparing is shared: cancelling stops this preparation and leaves saved accounts untouched.'**
  String get acpInstallCancelSharedHint;

  /// No description provided for @acpInstallUsePrepared.
  ///
  /// In en, this message translates to:
  /// **'Use prepared server'**
  String get acpInstallUsePrepared;

  /// No description provided for @acpInstallUsePreparedHint.
  ///
  /// In en, this message translates to:
  /// **'An existing prepared {version} ({target}) can be claimed for this account.'**
  String acpInstallUsePreparedHint(String version, String target);

  /// No description provided for @acpInstallReadyTitle.
  ///
  /// In en, this message translates to:
  /// **'Server ready'**
  String get acpInstallReadyTitle;

  /// No description provided for @acpInstallReadyBody.
  ///
  /// In en, this message translates to:
  /// **'Preparing never saves an account or signs in.'**
  String get acpInstallReadyBody;

  /// No description provided for @acpInstallReusedBadge.
  ///
  /// In en, this message translates to:
  /// **'Reused existing installation'**
  String get acpInstallReusedBadge;

  /// No description provided for @acpInstallFailureRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry preparation'**
  String get acpInstallFailureRetry;

  /// No description provided for @acpInstallTrustOfficialHttps.
  ///
  /// In en, this message translates to:
  /// **'Trust boundary: official HTTPS source, no publisher checksum provided.'**
  String get acpInstallTrustOfficialHttps;

  /// No description provided for @acpInstallPendingAdmission.
  ///
  /// In en, this message translates to:
  /// **'Accepting the preparation request…'**
  String get acpInstallPendingAdmission;

  /// No description provided for @acpInstallCommandFailed.
  ///
  /// In en, this message translates to:
  /// **'The request was not accepted. {reason}'**
  String acpInstallCommandFailed(String reason);

  /// No description provided for @acpInstallFailureSummary.
  ///
  /// In en, this message translates to:
  /// **'{reason} ({stage})'**
  String acpInstallFailureSummary(String reason, String stage);

  /// No description provided for @acpInstallFailureCodeUnsupportedPlatform.
  ///
  /// In en, this message translates to:
  /// **'This platform is not supported'**
  String get acpInstallFailureCodeUnsupportedPlatform;

  /// No description provided for @acpInstallFailureCodeSourceRejected.
  ///
  /// In en, this message translates to:
  /// **'Source rejected'**
  String get acpInstallFailureCodeSourceRejected;

  /// No description provided for @acpInstallFailureCodeNetwork.
  ///
  /// In en, this message translates to:
  /// **'Network error'**
  String get acpInstallFailureCodeNetwork;

  /// No description provided for @acpInstallFailureCodeTimeout.
  ///
  /// In en, this message translates to:
  /// **'Timed out'**
  String get acpInstallFailureCodeTimeout;

  /// No description provided for @acpInstallFailureCodeTooLarge.
  ///
  /// In en, this message translates to:
  /// **'Package exceeds the limit'**
  String get acpInstallFailureCodeTooLarge;

  /// No description provided for @acpInstallFailureCodeChecksumMismatch.
  ///
  /// In en, this message translates to:
  /// **'Checksum mismatch'**
  String get acpInstallFailureCodeChecksumMismatch;

  /// No description provided for @acpInstallFailureCodeInvalidArchive.
  ///
  /// In en, this message translates to:
  /// **'Invalid package'**
  String get acpInstallFailureCodeInvalidArchive;

  /// No description provided for @acpInstallFailureCodeMissingExecutable.
  ///
  /// In en, this message translates to:
  /// **'Server program missing in package'**
  String get acpInstallFailureCodeMissingExecutable;

  /// No description provided for @acpInstallFailureCodeCacheCorrupt.
  ///
  /// In en, this message translates to:
  /// **'Existing installation is corrupt'**
  String get acpInstallFailureCodeCacheCorrupt;

  /// No description provided for @acpInstallFailureCodeIo.
  ///
  /// In en, this message translates to:
  /// **'File system error'**
  String get acpInstallFailureCodeIo;

  /// No description provided for @acpInstallFailureCodeBusy.
  ///
  /// In en, this message translates to:
  /// **'Another preparation is running'**
  String get acpInstallFailureCodeBusy;

  /// No description provided for @acpInstallFailureCodeStaleOperation.
  ///
  /// In en, this message translates to:
  /// **'Preparation was superseded'**
  String get acpInstallFailureCodeStaleOperation;

  /// No description provided for @acpInstallFailureCodeCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get acpInstallFailureCodeCancelled;

  /// No description provided for @acpInstallFailureCodeResourceClose.
  ///
  /// In en, this message translates to:
  /// **'Cleanup failed'**
  String get acpInstallFailureCodeResourceClose;

  /// No description provided for @acpAccountTermsOpen.
  ///
  /// In en, this message translates to:
  /// **'Terms of service'**
  String get acpAccountTermsOpen;

  /// No description provided for @acpAccountTermsTitle.
  ///
  /// In en, this message translates to:
  /// **'Official terms'**
  String get acpAccountTermsTitle;

  /// No description provided for @delegationSettingsTitle.
  ///
  /// In en, this message translates to:
  /// **'Subagent delegation'**
  String get delegationSettingsTitle;

  /// No description provided for @delegationDefaultMode.
  ///
  /// In en, this message translates to:
  /// **'Default delegation mode'**
  String get delegationDefaultMode;

  /// No description provided for @delegationDefaultPreference.
  ///
  /// In en, this message translates to:
  /// **'Default automatic preference'**
  String get delegationDefaultPreference;

  /// No description provided for @delegationModeLabel.
  ///
  /// In en, this message translates to:
  /// **'Delegation mode'**
  String get delegationModeLabel;

  /// No description provided for @delegationPreferenceLabel.
  ///
  /// In en, this message translates to:
  /// **'Automatic preference'**
  String get delegationPreferenceLabel;

  /// No description provided for @delegationProfile.
  ///
  /// In en, this message translates to:
  /// **'Fixed configuration template'**
  String get delegationProfile;

  /// No description provided for @delegationAutomatic.
  ///
  /// In en, this message translates to:
  /// **'Automatic model selection'**
  String get delegationAutomatic;

  /// No description provided for @delegationEconomy.
  ///
  /// In en, this message translates to:
  /// **'Economy'**
  String get delegationEconomy;

  /// No description provided for @delegationBalanced.
  ///
  /// In en, this message translates to:
  /// **'Balanced'**
  String get delegationBalanced;

  /// No description provided for @delegationFast.
  ///
  /// In en, this message translates to:
  /// **'Fast'**
  String get delegationFast;

  /// No description provided for @delegationOnlyAutomatic.
  ///
  /// In en, this message translates to:
  /// **'Only applies to automatic model selection. The value is kept in fixed configuration template mode.'**
  String get delegationOnlyAutomatic;

  /// No description provided for @delegationEconomyHint.
  ///
  /// In en, this message translates to:
  /// **'Prefer lower expected total cost while meeting task capability and quality needs. Unknown prices are not free.'**
  String get delegationEconomyHint;

  /// No description provided for @delegationBalancedHint.
  ///
  /// In en, this message translates to:
  /// **'Balance task fit, recent evaluations, cost, and completion time without lowering quality requirements.'**
  String get delegationBalancedHint;

  /// No description provided for @delegationFastHint.
  ///
  /// In en, this message translates to:
  /// **'Prefer shorter overall completion time while meeting capability, quality, and review requirements.'**
  String get delegationFastHint;

  /// No description provided for @delegationFollowDefault.
  ///
  /// In en, this message translates to:
  /// **'Follow default'**
  String get delegationFollowDefault;

  /// No description provided for @delegationSessionSettings.
  ///
  /// In en, this message translates to:
  /// **'Session settings'**
  String get delegationSessionSettings;

  /// No description provided for @delegationInherited.
  ///
  /// In en, this message translates to:
  /// **'Following the latest default until submission'**
  String get delegationInherited;

  /// No description provided for @delegationOverride.
  ///
  /// In en, this message translates to:
  /// **'Only this draft'**
  String get delegationOverride;

  /// No description provided for @delegationFrozen.
  ///
  /// In en, this message translates to:
  /// **'Saved at session creation · read-only'**
  String get delegationFrozen;

  /// No description provided for @delegationModelNotRecorded.
  ///
  /// In en, this message translates to:
  /// **'Model not recorded'**
  String get delegationModelNotRecorded;

  /// No description provided for @settingsModelEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get settingsModelEnabled;

  /// No description provided for @settingsModelEnabledHint.
  ///
  /// In en, this message translates to:
  /// **'Applies to all new model selections and subagent delegation. Running calls are not interrupted. Bundled models absent from the online list can be enabled manually; the server determines actual availability.'**
  String get settingsModelEnabledHint;

  /// No description provided for @settingsModelDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled for new selections'**
  String get settingsModelDisabled;

  /// No description provided for @settingsModelSaving.
  ///
  /// In en, this message translates to:
  /// **'Saving…'**
  String get settingsModelSaving;

  /// No description provided for @settingsModelSaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Not saved. The switch shows the last confirmed value. Toggle again to retry.'**
  String get settingsModelSaveFailed;

  /// No description provided for @settingsBillingKind.
  ///
  /// In en, this message translates to:
  /// **'Billing category'**
  String get settingsBillingKind;

  /// No description provided for @settingsBillingAutomatic.
  ///
  /// In en, this message translates to:
  /// **'Automatic · no explicit override'**
  String get settingsBillingAutomatic;

  /// No description provided for @settingsBillingMetered.
  ///
  /// In en, this message translates to:
  /// **'Metered'**
  String get settingsBillingMetered;

  /// No description provided for @settingsBillingSubscription.
  ///
  /// In en, this message translates to:
  /// **'Subscription / plan'**
  String get settingsBillingSubscription;

  /// No description provided for @settingsBillingUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get settingsBillingUnknown;

  /// No description provided for @settingsBillingOverride.
  ///
  /// In en, this message translates to:
  /// **'Explicit override'**
  String get settingsBillingOverride;

  /// No description provided for @settingsModelDetails.
  ///
  /// In en, this message translates to:
  /// **'Model details'**
  String get settingsModelDetails;

  /// No description provided for @modelDetailLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading model details…'**
  String get modelDetailLoading;

  /// No description provided for @modelDetailUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown / not verified'**
  String get modelDetailUnknown;

  /// No description provided for @modelDetailAvailable.
  ///
  /// In en, this message translates to:
  /// **'Locally eligible for new selections'**
  String get modelDetailAvailable;

  /// No description provided for @modelDetailAvailabilityHint.
  ///
  /// In en, this message translates to:
  /// **'Local eligibility does not guarantee provider health, subscription validity, or remaining quota.'**
  String get modelDetailAvailabilityHint;

  /// No description provided for @modelDetailSummary.
  ///
  /// In en, this message translates to:
  /// **'Description and task fit'**
  String get modelDetailSummary;

  /// No description provided for @modelDetailLimitations.
  ///
  /// In en, this message translates to:
  /// **'Limitations'**
  String get modelDetailLimitations;

  /// No description provided for @modelDetailCapabilities.
  ///
  /// In en, this message translates to:
  /// **'Capabilities and limits'**
  String get modelDetailCapabilities;

  /// No description provided for @modelDetailEfforts.
  ///
  /// In en, this message translates to:
  /// **'Allowed reasoning efforts'**
  String get modelDetailEfforts;

  /// No description provided for @modelDetailNoEffort.
  ///
  /// In en, this message translates to:
  /// **'No reasoning effort parameter'**
  String get modelDetailNoEffort;

  /// No description provided for @modelDetailPricing.
  ///
  /// In en, this message translates to:
  /// **'Prices per million tokens'**
  String get modelDetailPricing;

  /// No description provided for @modelDetailPriceInput.
  ///
  /// In en, this message translates to:
  /// **'Input'**
  String get modelDetailPriceInput;

  /// No description provided for @modelDetailPriceOutput.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get modelDetailPriceOutput;

  /// No description provided for @modelDetailPriceCacheRead.
  ///
  /// In en, this message translates to:
  /// **'Cache read'**
  String get modelDetailPriceCacheRead;

  /// No description provided for @modelDetailPriceCacheWrite.
  ///
  /// In en, this message translates to:
  /// **'Cache write'**
  String get modelDetailPriceCacheWrite;

  /// No description provided for @modelDetailSources.
  ///
  /// In en, this message translates to:
  /// **'Sources and verification'**
  String get modelDetailSources;

  /// No description provided for @modelDetailOfficial.
  ///
  /// In en, this message translates to:
  /// **'Official documentation'**
  String get modelDetailOfficial;

  /// No description provided for @modelDetailBenchmark.
  ///
  /// In en, this message translates to:
  /// **'Independent benchmark'**
  String get modelDetailBenchmark;

  /// No description provided for @modelDetailCommunity.
  ///
  /// In en, this message translates to:
  /// **'Community feedback'**
  String get modelDetailCommunity;

  /// No description provided for @modelDetailVerifiedAt.
  ///
  /// In en, this message translates to:
  /// **'Verified'**
  String get modelDetailVerifiedAt;

  /// No description provided for @modelDetailMeasurement.
  ///
  /// In en, this message translates to:
  /// **'Measurement conditions'**
  String get modelDetailMeasurement;

  /// No description provided for @modelDetailPerformance.
  ///
  /// In en, this message translates to:
  /// **'Local call performance'**
  String get modelDetailPerformance;

  /// No description provided for @modelDetailThroughput.
  ///
  /// In en, this message translates to:
  /// **'Tokens/s (including first-token wait)'**
  String get modelDetailThroughput;

  /// No description provided for @modelDetailTtft.
  ///
  /// In en, this message translates to:
  /// **'Average time to first token (ms)'**
  String get modelDetailTtft;

  /// No description provided for @modelDetailSamples.
  ///
  /// In en, this message translates to:
  /// **'Call samples'**
  String get modelDetailSamples;

  /// No description provided for @modelDetailTtftSamples.
  ///
  /// In en, this message translates to:
  /// **'First-token samples'**
  String get modelDetailTtftSamples;

  /// No description provided for @modelDetailUpdatedAt.
  ///
  /// In en, this message translates to:
  /// **'Updated'**
  String get modelDetailUpdatedAt;

  /// No description provided for @modelDetailPerformanceHint.
  ///
  /// In en, this message translates to:
  /// **'Observed locally; account, network, effort, and task affect these samples. This is not a provider guarantee or a task evaluation.'**
  String get modelDetailPerformanceHint;

  /// No description provided for @modelDetailEvaluations.
  ///
  /// In en, this message translates to:
  /// **'Recent final task evaluations (up to 10)'**
  String get modelDetailEvaluations;

  /// No description provided for @modelDetailEvaluationsEmpty.
  ///
  /// In en, this message translates to:
  /// **'No final task evaluations for this exact account and model yet.'**
  String get modelDetailEvaluationsEmpty;

  /// No description provided for @modelDetailEvaluationsHint.
  ///
  /// In en, this message translates to:
  /// **'Each child has one effective final evaluation. Small samples are not statistically conclusive; unrateable outcomes are not low scores.'**
  String get modelDetailEvaluationsHint;

  /// No description provided for @modelDetailEvaluationPassed.
  ///
  /// In en, this message translates to:
  /// **'Passed'**
  String get modelDetailEvaluationPassed;

  /// No description provided for @modelDetailEvaluationFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get modelDetailEvaluationFailed;

  /// No description provided for @modelDetailEvaluationNotRated.
  ///
  /// In en, this message translates to:
  /// **'Unable to assess'**
  String get modelDetailEvaluationNotRated;

  /// No description provided for @modelDetailQuality.
  ///
  /// In en, this message translates to:
  /// **'Quality'**
  String get modelDetailQuality;

  /// No description provided for @modelDetailInstructionFollowing.
  ///
  /// In en, this message translates to:
  /// **'Instruction following'**
  String get modelDetailInstructionFollowing;

  /// No description provided for @modelDetailTaskReasoning.
  ///
  /// In en, this message translates to:
  /// **'Reasoning'**
  String get modelDetailTaskReasoning;

  /// No description provided for @modelDetailTaskCoding.
  ///
  /// In en, this message translates to:
  /// **'Coding'**
  String get modelDetailTaskCoding;

  /// No description provided for @modelDetailTaskTooling.
  ///
  /// In en, this message translates to:
  /// **'Tool use and orchestration'**
  String get modelDetailTaskTooling;

  /// No description provided for @modelDetailTaskLongContext.
  ///
  /// In en, this message translates to:
  /// **'Long context'**
  String get modelDetailTaskLongContext;

  /// No description provided for @modelDetailTaskMultimodal.
  ///
  /// In en, this message translates to:
  /// **'Multimodal'**
  String get modelDetailTaskMultimodal;

  /// No description provided for @modelDetailTaskGeneral.
  ///
  /// In en, this message translates to:
  /// **'General'**
  String get modelDetailTaskGeneral;

  /// No description provided for @modelDetailRetry.
  ///
  /// In en, this message translates to:
  /// **'Reload details'**
  String get modelDetailRetry;

  /// No description provided for @modelDetailClose.
  ///
  /// In en, this message translates to:
  /// **'Close'**
  String get modelDetailClose;

  /// No description provided for @modelDetailStale.
  ///
  /// In en, this message translates to:
  /// **'This model\'s canonical identity changed. Reload its details.'**
  String get modelDetailStale;

  /// No description provided for @composerContinue.
  ///
  /// In en, this message translates to:
  /// **'Continue'**
  String get composerContinue;

  /// No description provided for @composerContinueTooltip.
  ///
  /// In en, this message translates to:
  /// **'Continue the interrupted work without new input'**
  String get composerContinueTooltip;

  /// No description provided for @composerStopping.
  ///
  /// In en, this message translates to:
  /// **'Stopping'**
  String get composerStopping;

  /// No description provided for @composerContinuing.
  ///
  /// In en, this message translates to:
  /// **'Continuing'**
  String get composerContinuing;

  /// No description provided for @composerContinueReasonUserStop.
  ///
  /// In en, this message translates to:
  /// **'Stopped by the user'**
  String get composerContinueReasonUserStop;

  /// No description provided for @composerContinueReasonHostShutdown.
  ///
  /// In en, this message translates to:
  /// **'The app exited while this session was still running'**
  String get composerContinueReasonHostShutdown;

  /// No description provided for @composerContinueReasonProcessInterrupted.
  ///
  /// In en, this message translates to:
  /// **'The process was interrupted'**
  String get composerContinueReasonProcessInterrupted;

  /// No description provided for @composerContinueReasonStepLimit.
  ///
  /// In en, this message translates to:
  /// **'The step budget ran out'**
  String get composerContinueReasonStepLimit;

  /// No description provided for @composerContinueReasonExecutionFailed.
  ///
  /// In en, this message translates to:
  /// **'Execution failed'**
  String get composerContinueReasonExecutionFailed;

  /// No description provided for @composerContinueReasonUnknown.
  ///
  /// In en, this message translates to:
  /// **'Execution was interrupted'**
  String get composerContinueReasonUnknown;

  /// No description provided for @composerBlockedStorage.
  ///
  /// In en, this message translates to:
  /// **'Saving has not finished yet, so continuing is unavailable.'**
  String get composerBlockedStorage;

  /// No description provided for @composerBlockedModel.
  ///
  /// In en, this message translates to:
  /// **'The current model is unavailable, so continuing is unavailable.'**
  String get composerBlockedModel;

  /// No description provided for @composerBlockedAccountDisabled.
  ///
  /// In en, this message translates to:
  /// **'This model account is disabled. Enable the account or select another model.'**
  String get composerBlockedAccountDisabled;

  /// No description provided for @composerBlockedWorkspace.
  ///
  /// In en, this message translates to:
  /// **'The session workspace is unavailable, so continuing is unavailable.'**
  String get composerBlockedWorkspace;

  /// No description provided for @composerBlockedArchived.
  ///
  /// In en, this message translates to:
  /// **'This session is archived, so continuing is unavailable.'**
  String get composerBlockedArchived;

  /// No description provided for @composerBlockerUnknown.
  ///
  /// In en, this message translates to:
  /// **'The last action could not be confirmed. Check the session state before retrying.'**
  String get composerBlockerUnknown;

  /// No description provided for @composerFailureChildRequiresParentScheduling.
  ///
  /// In en, this message translates to:
  /// **'A child agent is scheduled by the main agent.'**
  String get composerFailureChildRequiresParentScheduling;

  /// No description provided for @composerFailureContinuationUnavailable.
  ///
  /// In en, this message translates to:
  /// **'There is no interrupted work left to continue.'**
  String get composerFailureContinuationUnavailable;

  /// No description provided for @composerFailureStaleContinuation.
  ///
  /// In en, this message translates to:
  /// **'The observed continuation point is out of date.'**
  String get composerFailureStaleContinuation;

  /// No description provided for @composerFailureStaleExecution.
  ///
  /// In en, this message translates to:
  /// **'The observed execution already ended or was replaced.'**
  String get composerFailureStaleExecution;

  /// No description provided for @composerFailureExecutionInProgress.
  ///
  /// In en, this message translates to:
  /// **'The session is still executing or settling.'**
  String get composerFailureExecutionInProgress;

  /// No description provided for @composerFailureInteractionNotHosted.
  ///
  /// In en, this message translates to:
  /// **'This interaction is decided in the main session.'**
  String get composerFailureInteractionNotHosted;

  /// No description provided for @composerFailureStaleInteraction.
  ///
  /// In en, this message translates to:
  /// **'This interaction was already updated. Open it again.'**
  String get composerFailureStaleInteraction;

  /// No description provided for @agentStopSemantics.
  ///
  /// In en, this message translates to:
  /// **'Stop member {name}'**
  String agentStopSemantics(String name);

  /// No description provided for @agentStopping.
  ///
  /// In en, this message translates to:
  /// **'Stopping'**
  String get agentStopping;

  /// No description provided for @agentListStatusWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting'**
  String get agentListStatusWaiting;

  /// No description provided for @agentListStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get agentListStatusFailed;

  /// No description provided for @agentListStatusUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get agentListStatusUnknown;

  /// No description provided for @agentListStatusApproval.
  ///
  /// In en, this message translates to:
  /// **'Approval'**
  String get agentListStatusApproval;

  /// No description provided for @agentListStatusInput.
  ///
  /// In en, this message translates to:
  /// **'Input'**
  String get agentListStatusInput;

  /// No description provided for @agentStopWaitingScheduling.
  ///
  /// In en, this message translates to:
  /// **'Stopped, waiting for the main agent to schedule'**
  String get agentStopWaitingScheduling;

  /// No description provided for @agentStopFailed.
  ///
  /// In en, this message translates to:
  /// **'Stop was not accepted: {message}'**
  String agentStopFailed(String message);

  /// No description provided for @composerAgentReadOnlyTitle.
  ///
  /// In en, this message translates to:
  /// **'Child session (read-only)'**
  String get composerAgentReadOnlyTitle;

  /// No description provided for @composerAgentReadOnlyWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting for the main agent to schedule this member.'**
  String get composerAgentReadOnlyWaiting;

  /// No description provided for @composerAgentReadOnlyScope.
  ///
  /// In en, this message translates to:
  /// **'History, progress, model and workspace are shown for review only. Ask the main agent when this member should continue.'**
  String get composerAgentReadOnlyScope;

  /// No description provided for @composerAgentReadOnlyPending.
  ///
  /// In en, this message translates to:
  /// **'A pending question or permission request is decided in the main session.'**
  String get composerAgentReadOnlyPending;

  /// No description provided for @childInteractionFrom.
  ///
  /// In en, this message translates to:
  /// **'From {agent}'**
  String childInteractionFrom(String agent);

  /// No description provided for @childInteractionRevision.
  ///
  /// In en, this message translates to:
  /// **'Revision {revision}'**
  String childInteractionRevision(int revision);

  /// No description provided for @childInteractionAnswerSaved.
  ///
  /// In en, this message translates to:
  /// **'The answer is saved. The main agent decides whether this member continues.'**
  String get childInteractionAnswerSaved;

  /// No description provided for @childInteractionApprovalResolved.
  ///
  /// In en, this message translates to:
  /// **'The original permission wait is decided. The original call may continue when it was approved, and is not executed when it was denied.'**
  String get childInteractionApprovalResolved;

  /// No description provided for @childInteractionDecideFailed.
  ///
  /// In en, this message translates to:
  /// **'The decision was not accepted: {message}'**
  String childInteractionDecideFailed(String message);

  /// No description provided for @childInteractionLoadFailed.
  ///
  /// In en, this message translates to:
  /// **'Child interactions could not be read: {message}'**
  String childInteractionLoadFailed(String message);

  /// No description provided for @childInteractionRetry.
  ///
  /// In en, this message translates to:
  /// **'Reload'**
  String get childInteractionRetry;

  /// No description provided for @childInteractionDecisionAccepted.
  ///
  /// In en, this message translates to:
  /// **'The decision was accepted. Waiting for the session to confirm it.'**
  String get childInteractionDecisionAccepted;

  /// No description provided for @recoveryDiagnostic.
  ///
  /// In en, this message translates to:
  /// **'Recovery issue {id}\n{owner} · {impact}\n{detail}\nAvailable recovery actions: {actions}'**
  String recoveryDiagnostic(
    String id,
    String owner,
    String impact,
    String detail,
    String actions,
  );

  /// No description provided for @recoveryOwnerApplication.
  ///
  /// In en, this message translates to:
  /// **'Application'**
  String get recoveryOwnerApplication;

  /// No description provided for @recoveryOwnerProject.
  ///
  /// In en, this message translates to:
  /// **'Project {workspaceId}'**
  String recoveryOwnerProject(String workspaceId);

  /// No description provided for @recoveryOwnerThread.
  ///
  /// In en, this message translates to:
  /// **'Session {threadId} · workspace {workspaceId}'**
  String recoveryOwnerThread(String threadId, String workspaceId);

  /// No description provided for @accountsAuthApiKey.
  ///
  /// In en, this message translates to:
  /// **'API key'**
  String get accountsAuthApiKey;

  /// No description provided for @accountsAuthChatGpt.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT subscription'**
  String get accountsAuthChatGpt;

  /// No description provided for @accountsChatGptLogin.
  ///
  /// In en, this message translates to:
  /// **'Continue with ChatGPT'**
  String get accountsChatGptLogin;

  /// No description provided for @accountsChatGptNotConnected.
  ///
  /// In en, this message translates to:
  /// **'No ChatGPT account linked'**
  String get accountsChatGptNotConnected;

  /// No description provided for @accountsChatGptPreparing.
  ///
  /// In en, this message translates to:
  /// **'Preparing secure sign-in…'**
  String get accountsChatGptPreparing;

  /// No description provided for @accountsChatGptWaitingBrowser.
  ///
  /// In en, this message translates to:
  /// **'Complete sign-in in your browser.'**
  String get accountsChatGptWaitingBrowser;

  /// No description provided for @accountsChatGptChecking.
  ///
  /// In en, this message translates to:
  /// **'Verifying the ChatGPT connection…'**
  String get accountsChatGptChecking;

  /// No description provided for @accountsChatGptConnected.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT plan authorized'**
  String get accountsChatGptConnected;

  /// No description provided for @accountsAuthorizedBadge.
  ///
  /// In en, this message translates to:
  /// **'Authorized'**
  String get accountsAuthorizedBadge;

  /// No description provided for @accountsChatGptPermissionMissing.
  ///
  /// In en, this message translates to:
  /// **'Connected without plan access'**
  String get accountsChatGptPermissionMissing;

  /// No description provided for @accountsChatGptCancelled.
  ///
  /// In en, this message translates to:
  /// **'Sign-in was cancelled.'**
  String get accountsChatGptCancelled;

  /// No description provided for @accountsChatGptAuthorizationDenied.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT did not grant authorization.'**
  String get accountsChatGptAuthorizationDenied;

  /// No description provided for @accountsChatGptExpired.
  ///
  /// In en, this message translates to:
  /// **'The sign-in link expired. Start again.'**
  String get accountsChatGptExpired;

  /// No description provided for @accountsChatGptFailed.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT sign-in could not be completed. Retry.'**
  String get accountsChatGptFailed;

  /// No description provided for @accountsChatGptCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel sign-in'**
  String get accountsChatGptCancel;

  /// No description provided for @accountsChatGptUsage.
  ///
  /// In en, this message translates to:
  /// **'Manage usage'**
  String get accountsChatGptUsage;

  /// No description provided for @accountsChatGptPending.
  ///
  /// In en, this message translates to:
  /// **'Registration awaiting verification'**
  String get accountsChatGptPending;

  /// No description provided for @accountsChatGptNeedsReauthorization.
  ///
  /// In en, this message translates to:
  /// **'Reauthorization required'**
  String get accountsChatGptNeedsReauthorization;

  /// No description provided for @accountsChatGptSignedOut.
  ///
  /// In en, this message translates to:
  /// **'Signed out'**
  String get accountsChatGptSignedOut;

  /// No description provided for @accountsChatGptNeedsMigration.
  ///
  /// In en, this message translates to:
  /// **'Connection needs migration'**
  String get accountsChatGptNeedsMigration;

  /// No description provided for @accountsChatGptVerified.
  ///
  /// In en, this message translates to:
  /// **'Identity verified. Save to apply this connection.'**
  String get accountsChatGptVerified;

  /// No description provided for @accountsChatGptIdentity.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT account'**
  String get accountsChatGptIdentity;

  /// No description provided for @accountsChatGptInvalidClient.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT rejected this app registration. Contact support.'**
  String get accountsChatGptInvalidClient;

  /// No description provided for @accountsChatGptBrowserUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Could not open the system browser. Check your default browser and try again.'**
  String get accountsChatGptBrowserUnavailable;

  /// No description provided for @accountsChatGptEnablePlanUsage.
  ///
  /// In en, this message translates to:
  /// **'Enable plan usage'**
  String get accountsChatGptEnablePlanUsage;

  /// No description provided for @accountsChatGptPlanConsentDetails.
  ///
  /// In en, this message translates to:
  /// **'Allow anywork to use your ChatGPT plan for model requests. Requests may count against your plan limits or use credits you authorize in ChatGPT.'**
  String get accountsChatGptPlanConsentDetails;

  /// No description provided for @accountsChatGptAuthorize.
  ///
  /// In en, this message translates to:
  /// **'Continue with ChatGPT'**
  String get accountsChatGptAuthorize;

  /// No description provided for @accountsChatGptPlanConfirmed.
  ///
  /// In en, this message translates to:
  /// **'You\'re using your ChatGPT plan'**
  String get accountsChatGptPlanConfirmed;

  /// No description provided for @accountsChatGptPlanConfirmedDetails.
  ///
  /// In en, this message translates to:
  /// **'Eligible requests use your plan allowance or credits you authorize in ChatGPT.'**
  String get accountsChatGptPlanConfirmedDetails;

  /// No description provided for @accountsChatGptPlanGotIt.
  ///
  /// In en, this message translates to:
  /// **'Got it'**
  String get accountsChatGptPlanGotIt;

  /// No description provided for @accountsChatGptPlanConfirmationSaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not save your acknowledgement.'**
  String get accountsChatGptPlanConfirmationSaveFailed;

  /// No description provided for @chatGptPlanLimitReached.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT plan usage limit reached'**
  String get chatGptPlanLimitReached;

  /// No description provided for @chatGptPlanIneligible.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT plan usage is unavailable for this account or workspace. Switch accounts.'**
  String get chatGptPlanIneligible;

  /// No description provided for @chatGptPlanLimitManageHint.
  ///
  /// In en, this message translates to:
  /// **'Manage usage from Accounts, then refresh models.'**
  String get chatGptPlanLimitManageHint;

  /// No description provided for @accountsChatGptReauthorize.
  ///
  /// In en, this message translates to:
  /// **'Reauthorize'**
  String get accountsChatGptReauthorize;

  /// No description provided for @accountsChatGptRetryVerification.
  ///
  /// In en, this message translates to:
  /// **'Retry verification'**
  String get accountsChatGptRetryVerification;

  /// No description provided for @accountsChatGptDiscardRegistration.
  ///
  /// In en, this message translates to:
  /// **'Discard registration'**
  String get accountsChatGptDiscardRegistration;

  /// No description provided for @accountsChatGptMigrate.
  ///
  /// In en, this message translates to:
  /// **'Reconnect with ChatGPT'**
  String get accountsChatGptMigrate;

  /// No description provided for @accountsChatGptConfirmWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Confirm the ChatGPT workspace'**
  String get accountsChatGptConfirmWorkspace;

  /// No description provided for @accountsChatGptConfirmWorkspaceDetails.
  ///
  /// In en, this message translates to:
  /// **'In your browser, select the ChatGPT account and workspace to link to this account. The old connection will only be replaced after you save.'**
  String get accountsChatGptConfirmWorkspaceDetails;

  /// No description provided for @accountsChatGptSignOut.
  ///
  /// In en, this message translates to:
  /// **'Sign out'**
  String get accountsChatGptSignOut;

  /// No description provided for @accountsChatGptSignOutConfirm.
  ///
  /// In en, this message translates to:
  /// **'This disconnects the account and stops its active requests. Your account settings are kept.'**
  String get accountsChatGptSignOutConfirm;

  /// No description provided for @accountsChatGptSignedOutRemoteConfirmed.
  ///
  /// In en, this message translates to:
  /// **'Signed out and disconnected from ChatGPT.'**
  String get accountsChatGptSignedOutRemoteConfirmed;

  /// No description provided for @accountsChatGptSignedOutLocalOnly.
  ///
  /// In en, this message translates to:
  /// **'Signed out on this device. ChatGPT did not confirm disconnection; disconnect anywork in ChatGPT Settings.'**
  String get accountsChatGptSignedOutLocalOnly;

  /// No description provided for @accountsChatGptOpenSettings.
  ///
  /// In en, this message translates to:
  /// **'Open ChatGPT settings'**
  String get accountsChatGptOpenSettings;

  /// No description provided for @accountsChatGptOpenSettingsFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not open ChatGPT settings.'**
  String get accountsChatGptOpenSettingsFailed;

  /// No description provided for @accountsChatGptApiKeyRequired.
  ///
  /// In en, this message translates to:
  /// **'Enter a new API key when switching to API key authentication.'**
  String get accountsChatGptApiKeyRequired;

  /// No description provided for @accountsChatGptOpenUsageFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not open ChatGPT usage settings.'**
  String get accountsChatGptOpenUsageFailed;

  /// No description provided for @recoveryUnknownOwner.
  ///
  /// In en, this message translates to:
  /// **'Not recorded'**
  String get recoveryUnknownOwner;

  /// No description provided for @recoveryImpactAdvisory.
  ///
  /// In en, this message translates to:
  /// **'Attention required; access and execution remain available'**
  String get recoveryImpactAdvisory;

  /// No description provided for @recoveryImpactExecutionBlocked.
  ///
  /// In en, this message translates to:
  /// **'Execution is blocked; safe history remains readable'**
  String get recoveryImpactExecutionBlocked;

  /// No description provided for @recoveryImpactAccessBlocked.
  ///
  /// In en, this message translates to:
  /// **'Access and execution are blocked'**
  String get recoveryImpactAccessBlocked;

  /// No description provided for @recoveryNoAvailableActions.
  ///
  /// In en, this message translates to:
  /// **'None currently available'**
  String get recoveryNoAvailableActions;

  /// No description provided for @usageUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get usageUnknown;

  /// No description provided for @usageFirstOutputNote.
  ///
  /// In en, this message translates to:
  /// **'A completed item marks the client’s first observation of complete tool input, not the provider’s first token; decode time can be 0.'**
  String get usageFirstOutputNote;

  /// No description provided for @usageStatisticsGapNote.
  ///
  /// In en, this message translates to:
  /// **'A statistics synchronization gap is separate from unknown cumulative usage; recovered synchronization does not prove complete historical usage.'**
  String get usageStatisticsGapNote;

  /// No description provided for @acpUsageTitle.
  ///
  /// In en, this message translates to:
  /// **'Account quota'**
  String get acpUsageTitle;

  /// No description provided for @acpUsageQuery.
  ///
  /// In en, this message translates to:
  /// **'Query quota'**
  String get acpUsageQuery;

  /// No description provided for @acpUsageRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh quota'**
  String get acpUsageRefresh;

  /// No description provided for @acpUsageNotQueried.
  ///
  /// In en, this message translates to:
  /// **'Account quota has not been queried.'**
  String get acpUsageNotQueried;

  /// No description provided for @acpUsageNotApplicable.
  ///
  /// In en, this message translates to:
  /// **'Plan quota is not available for this authentication method.'**
  String get acpUsageNotApplicable;

  /// No description provided for @acpUsageUnavailable.
  ///
  /// In en, this message translates to:
  /// **'The server has not provided quota data yet.'**
  String get acpUsageUnavailable;

  /// No description provided for @acpUsageNoLimits.
  ///
  /// In en, this message translates to:
  /// **'The server reported no quota limits.'**
  String get acpUsageNoLimits;

  /// No description provided for @acpUsageNoActiveLimits.
  ///
  /// In en, this message translates to:
  /// **'This model group reported no active quota windows.'**
  String get acpUsageNoActiveLimits;

  /// No description provided for @acpUsageFailed.
  ///
  /// In en, this message translates to:
  /// **'Quota query failed. Try again.'**
  String get acpUsageFailed;

  /// No description provided for @acpUsageInvalidResponse.
  ///
  /// In en, this message translates to:
  /// **'The server returned an unrecognized quota report.'**
  String get acpUsageInvalidResponse;

  /// No description provided for @acpUsageDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get acpUsageDisabled;

  /// No description provided for @acpUsageUnknown.
  ///
  /// In en, this message translates to:
  /// **'Remaining amount unknown'**
  String get acpUsageUnknown;

  /// No description provided for @acpEditorStepBasicTitle.
  ///
  /// In en, this message translates to:
  /// **'1. Account information'**
  String get acpEditorStepBasicTitle;

  /// No description provided for @acpEditorStepBasicSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Set a display name for this Antigravity account in anywork. No API key is needed.'**
  String get acpEditorStepBasicSubtitle;

  /// No description provided for @acpEditorStepPrepareTitle.
  ///
  /// In en, this message translates to:
  /// **'2. Prepare official managed server'**
  String get acpEditorStepPrepareTitle;

  /// No description provided for @acpEditorStepPrepareSubtitle.
  ///
  /// In en, this message translates to:
  /// **'anywork automatically verifies or downloads the official Google Antigravity server (1.x).'**
  String get acpEditorStepPrepareSubtitle;

  /// No description provided for @acpEditorStepConnectTitle.
  ///
  /// In en, this message translates to:
  /// **'3. Save and sign in with Google'**
  String get acpEditorStepConnectTitle;

  /// No description provided for @acpEditorStepConnectSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Once the server is ready, click Save and connect to open account details and sign in with Google in your browser.'**
  String get acpEditorStepConnectSubtitle;

  /// No description provided for @acpInstallIdleHint.
  ///
  /// In en, this message translates to:
  /// **'Click Download and prepare below to reuse an existing installation or download from the official source.'**
  String get acpInstallIdleHint;

  /// No description provided for @acpInstallClaimHint.
  ///
  /// In en, this message translates to:
  /// **'A prepared managed server is available. Click Use prepared server below to bind it to this draft.'**
  String get acpInstallClaimHint;

  /// No description provided for @acpInstallReadyConfirmedHint.
  ///
  /// In en, this message translates to:
  /// **'The official managed server is ready and bound to this draft. You can now click Save and connect.'**
  String get acpInstallReadyConfirmedHint;

  /// No description provided for @acpAuthCheckingSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Starting the local managed server and checking sign-in status (cold start may take 20–40s; if a browser opens, complete authorization there)…'**
  String get acpAuthCheckingSubtitle;

  /// No description provided for @acpAuthVerifyingSubtitle.
  ///
  /// In en, this message translates to:
  /// **'Verifying credentials and probe session (if a browser opens, complete Google authorization there)…'**
  String get acpAuthVerifyingSubtitle;

  /// No description provided for @acpAuthConnectedSubtitle.
  ///
  /// In en, this message translates to:
  /// **'The local managed server is running and verified with Google Antigravity.'**
  String get acpAuthConnectedSubtitle;

  /// No description provided for @acpAuthRecommendedBadge.
  ///
  /// In en, this message translates to:
  /// **'Recommended'**
  String get acpAuthRecommendedBadge;

  /// No description provided for @acpMethodOauthPersonalDesc.
  ///
  /// In en, this message translates to:
  /// **'Sign in with your personal Google account in the browser (recommended)'**
  String get acpMethodOauthPersonalDesc;

  /// No description provided for @acpMethodOauthBusinessDesc.
  ///
  /// In en, this message translates to:
  /// **'Sign in with a Google Cloud identity that has a Gemini Enterprise license'**
  String get acpMethodOauthBusinessDesc;

  /// No description provided for @acpMethodGeminiApiKeyDesc.
  ///
  /// In en, this message translates to:
  /// **'Use a Gemini API key from Google AI Studio (requires GEMINI_API_KEY in host environment)'**
  String get acpMethodGeminiApiKeyDesc;

  /// No description provided for @acpMethodAgentPlatformDesc.
  ///
  /// In en, this message translates to:
  /// **'Connect to a Gemini Enterprise Agent Platform deployment'**
  String get acpMethodAgentPlatformDesc;

  /// No description provided for @acpServiceInfoSectionTitle.
  ///
  /// In en, this message translates to:
  /// **'Managed server and connection'**
  String get acpServiceInfoSectionTitle;

  /// No description provided for @conversationActivityResponding.
  ///
  /// In en, this message translates to:
  /// **'Generating response'**
  String get conversationActivityResponding;

  /// No description provided for @timelineBackgroundResults.
  ///
  /// In en, this message translates to:
  /// **'Background results'**
  String get timelineBackgroundResults;

  /// No description provided for @planDocumentNotReady.
  ///
  /// In en, this message translates to:
  /// **'The document reader is not ready yet.'**
  String get planDocumentNotReady;

  /// No description provided for @interactionDetailsTitle.
  ///
  /// In en, this message translates to:
  /// **'Interaction details'**
  String get interactionDetailsTitle;

  /// No description provided for @interactionDetailsNextPage.
  ///
  /// In en, this message translates to:
  /// **'Next page of interaction details'**
  String get interactionDetailsNextPage;

  /// No description provided for @interactionDetailsOpenFull.
  ///
  /// In en, this message translates to:
  /// **'View full interaction details'**
  String get interactionDetailsOpenFull;

  /// No description provided for @interactionDetailsQuestionDetailsReadOnly.
  ///
  /// In en, this message translates to:
  /// **'Question details (read-only)'**
  String get interactionDetailsQuestionDetailsReadOnly;

  /// No description provided for @interactionDetailsApprovalDetailsReadOnly.
  ///
  /// In en, this message translates to:
  /// **'Approval details (read-only)'**
  String get interactionDetailsApprovalDetailsReadOnly;

  /// No description provided for @interactionDetailsBudgetExceeded.
  ///
  /// In en, this message translates to:
  /// **'The details exceed the read budget.'**
  String get interactionDetailsBudgetExceeded;

  /// No description provided for @interactionDetailsInvalidLength.
  ///
  /// In en, this message translates to:
  /// **'The details resource has an invalid length.'**
  String get interactionDetailsInvalidLength;

  /// No description provided for @interactionDetailsDiscontinuous.
  ///
  /// In en, this message translates to:
  /// **'The details resource windows are not continuous.'**
  String get interactionDetailsDiscontinuous;

  /// No description provided for @interactionDetailsNoProgress.
  ///
  /// In en, this message translates to:
  /// **'Reading the details resource made no progress.'**
  String get interactionDetailsNoProgress;

  /// No description provided for @interactionDetailsReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to read the details resource.'**
  String get interactionDetailsReadFailed;

  /// No description provided for @interactionDetailsInvalidFormat.
  ///
  /// In en, this message translates to:
  /// **'The interaction details have an invalid format.'**
  String get interactionDetailsInvalidFormat;

  /// No description provided for @timelineGroupUnfinished.
  ///
  /// In en, this message translates to:
  /// **'Work unfinished'**
  String get timelineGroupUnfinished;

  /// No description provided for @timelineGroupRecord.
  ///
  /// In en, this message translates to:
  /// **'Work record'**
  String get timelineGroupRecord;

  /// No description provided for @timelineGroupActiveCount.
  ///
  /// In en, this message translates to:
  /// **'{count} running'**
  String timelineGroupActiveCount(int count);

  /// No description provided for @composerNoProject.
  ///
  /// In en, this message translates to:
  /// **'No project'**
  String get composerNoProject;

  /// No description provided for @composerProjectSearch.
  ///
  /// In en, this message translates to:
  /// **'Search projects, paths or SSH'**
  String get composerProjectSearch;

  /// No description provided for @composerNewProject.
  ///
  /// In en, this message translates to:
  /// **'New project…'**
  String get composerNewProject;

  /// No description provided for @composerFixedLocalDirectory.
  ///
  /// In en, this message translates to:
  /// **'Fixed project directory'**
  String get composerFixedLocalDirectory;

  /// No description provided for @composerWorktreeHint.
  ///
  /// In en, this message translates to:
  /// **'Create an isolated worktree from Git HEAD'**
  String get composerWorktreeHint;

  /// No description provided for @composerLocalDirectoryHint.
  ///
  /// In en, this message translates to:
  /// **'Use the project directory directly'**
  String get composerLocalDirectoryHint;

  /// No description provided for @composerEnvironmentLocked.
  ///
  /// In en, this message translates to:
  /// **'Preparing the session; settings cannot be changed yet'**
  String get composerEnvironmentLocked;

  /// No description provided for @composerEffortUnsupported.
  ///
  /// In en, this message translates to:
  /// **'The current model does not support reasoning effort'**
  String get composerEffortUnsupported;

  /// No description provided for @acpAccountSource.
  ///
  /// In en, this message translates to:
  /// **'Connection'**
  String get acpAccountSource;

  /// No description provided for @acpSourceLocal.
  ///
  /// In en, this message translates to:
  /// **'Local agy'**
  String get acpSourceLocal;

  /// No description provided for @acpSourceCommand.
  ///
  /// In en, this message translates to:
  /// **'Custom command'**
  String get acpSourceCommand;

  /// No description provided for @acpSourceManaged.
  ///
  /// In en, this message translates to:
  /// **'Managed installation'**
  String get acpSourceManaged;

  /// No description provided for @acpCommandLabel.
  ///
  /// In en, this message translates to:
  /// **'Program'**
  String get acpCommandLabel;

  /// No description provided for @acpArgsLabel.
  ///
  /// In en, this message translates to:
  /// **'Arguments'**
  String get acpArgsLabel;

  /// No description provided for @acpArgumentLabel.
  ///
  /// In en, this message translates to:
  /// **'Argument'**
  String get acpArgumentLabel;

  /// No description provided for @acpAddArgument.
  ///
  /// In en, this message translates to:
  /// **'Add argument'**
  String get acpAddArgument;

  /// No description provided for @acpEnvironmentLabel.
  ///
  /// In en, this message translates to:
  /// **'Environment'**
  String get acpEnvironmentLabel;

  /// No description provided for @acpEnvironmentKey.
  ///
  /// In en, this message translates to:
  /// **'Key'**
  String get acpEnvironmentKey;

  /// No description provided for @acpEnvironmentValue.
  ///
  /// In en, this message translates to:
  /// **'Value'**
  String get acpEnvironmentValue;

  /// No description provided for @acpAddEnvironment.
  ///
  /// In en, this message translates to:
  /// **'Add environment variable'**
  String get acpAddEnvironment;

  /// No description provided for @accountsDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get accountsDisabled;

  /// No description provided for @accountsDisableAccount.
  ///
  /// In en, this message translates to:
  /// **'Disable account'**
  String get accountsDisableAccount;

  /// No description provided for @accountsEnableAccount.
  ///
  /// In en, this message translates to:
  /// **'Enable account'**
  String get accountsEnableAccount;

  /// No description provided for @acpAccountEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enable account'**
  String get acpAccountEnabled;

  /// No description provided for @acpDetectionIdle.
  ///
  /// In en, this message translates to:
  /// **'Not checked'**
  String get acpDetectionIdle;

  /// No description provided for @acpDetectionChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking local agy'**
  String get acpDetectionChecking;

  /// No description provided for @acpDetectionMissing.
  ///
  /// In en, this message translates to:
  /// **'agy not found. Enter its path or choose another connection.'**
  String get acpDetectionMissing;

  /// No description provided for @acpDetectionUnsupported.
  ///
  /// In en, this message translates to:
  /// **'This agy does not support ACP. Update it or choose another connection.'**
  String get acpDetectionUnsupported;

  /// No description provided for @acpDetectionFailed.
  ///
  /// In en, this message translates to:
  /// **'Detection failed. Check again.'**
  String get acpDetectionFailed;

  /// No description provided for @acpDetectionCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling detection'**
  String get acpDetectionCancelling;

  /// No description provided for @acpDetectionCancelled.
  ///
  /// In en, this message translates to:
  /// **'Detection cancelled'**
  String get acpDetectionCancelled;

  /// No description provided for @acpDetectionRefresh.
  ///
  /// In en, this message translates to:
  /// **'Check again'**
  String get acpDetectionRefresh;

  /// No description provided for @acpInvalidCommand.
  ///
  /// In en, this message translates to:
  /// **'Enter a PATH program name or absolute path; enter arguments separately.'**
  String get acpInvalidCommand;

  /// No description provided for @acpInvalidEnvironment.
  ///
  /// In en, this message translates to:
  /// **'Environment keys must be unique, nonempty, and contain no equals sign.'**
  String get acpInvalidEnvironment;

  /// No description provided for @acpRemoveEntry.
  ///
  /// In en, this message translates to:
  /// **'Remove'**
  String get acpRemoveEntry;

  /// No description provided for @accountsApi.
  ///
  /// In en, this message translates to:
  /// **'API'**
  String get accountsApi;

  /// No description provided for @accountsAcp.
  ///
  /// In en, this message translates to:
  /// **'ACP'**
  String get accountsAcp;

  /// No description provided for @acpBackendNativeLabel.
  ///
  /// In en, this message translates to:
  /// **'anywork'**
  String get acpBackendNativeLabel;

  /// No description provided for @acpBackendNativeHint.
  ///
  /// In en, this message translates to:
  /// **'Built-in model API runtime'**
  String get acpBackendNativeHint;

  /// No description provided for @acpBackendServicesHeader.
  ///
  /// In en, this message translates to:
  /// **'ACP services'**
  String get acpBackendServicesHeader;

  /// No description provided for @acpBackendReadyBadge.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get acpBackendReadyBadge;

  /// No description provided for @acpStartCreatingAction.
  ///
  /// In en, this message translates to:
  /// **'Starting…'**
  String get acpStartCreatingAction;

  /// No description provided for @acpSessionConnectingTitle.
  ///
  /// In en, this message translates to:
  /// **'Connecting to ACP service…'**
  String get acpSessionConnectingTitle;

  /// No description provided for @acpSessionReadyEmptyTitle.
  ///
  /// In en, this message translates to:
  /// **'ACP session is ready'**
  String get acpSessionReadyEmptyTitle;

  /// No description provided for @acpSessionReadyEmptyWithService.
  ///
  /// In en, this message translates to:
  /// **'{serviceName} is ready'**
  String acpSessionReadyEmptyWithService(String serviceName);

  /// No description provided for @acpCapabilityImage.
  ///
  /// In en, this message translates to:
  /// **'Image input'**
  String get acpCapabilityImage;

  /// No description provided for @acpCapabilityAudio.
  ///
  /// In en, this message translates to:
  /// **'Audio input'**
  String get acpCapabilityAudio;

  /// No description provided for @acpCapabilityEmbeddedContext.
  ///
  /// In en, this message translates to:
  /// **'Embedded context'**
  String get acpCapabilityEmbeddedContext;

  /// No description provided for @acpCapabilityLoadSession.
  ///
  /// In en, this message translates to:
  /// **'Load history'**
  String get acpCapabilityLoadSession;

  /// No description provided for @acpCapabilityResumeSession.
  ///
  /// In en, this message translates to:
  /// **'Resume session'**
  String get acpCapabilityResumeSession;

  /// No description provided for @acpCapabilityListSessions.
  ///
  /// In en, this message translates to:
  /// **'External sessions'**
  String get acpCapabilityListSessions;

  /// No description provided for @acpNoticeErrorTitle.
  ///
  /// In en, this message translates to:
  /// **'ACP session error'**
  String get acpNoticeErrorTitle;

  /// No description provided for @acpNoticeDisconnected.
  ///
  /// In en, this message translates to:
  /// **'The ACP connection closed. Existing output remains readable.'**
  String get acpNoticeDisconnected;

  /// No description provided for @acpNoticeObservationEnded.
  ///
  /// In en, this message translates to:
  /// **'Session observation has ended.'**
  String get acpNoticeObservationEnded;

  /// No description provided for @acpNoticeGapWindowExceeded.
  ///
  /// In en, this message translates to:
  /// **'Streaming observation encountered a gap (buffer window exceeded); displayed content may be incomplete.'**
  String get acpNoticeGapWindowExceeded;

  /// No description provided for @acpNoticeGapDisconnected.
  ///
  /// In en, this message translates to:
  /// **'Streaming observation encountered a gap (connection interrupted); displayed content may be incomplete.'**
  String get acpNoticeGapDisconnected;

  /// No description provided for @acpNoticeGapEncoding.
  ///
  /// In en, this message translates to:
  /// **'Streaming observation encountered a gap (frame decoding issue); displayed content may be incomplete.'**
  String get acpNoticeGapEncoding;

  /// No description provided for @acpNoticeResumedWithoutHistory.
  ///
  /// In en, this message translates to:
  /// **'Resumed an external session without replaying prior messages; earlier history may exist on the peer.'**
  String get acpNoticeResumedWithoutHistory;

  /// No description provided for @acpNoticeResidentWithoutObservation.
  ///
  /// In en, this message translates to:
  /// **'Attached to a resident session without prior stream history; earlier content is not assumed complete.'**
  String get acpNoticeResidentWithoutObservation;

  /// No description provided for @acpNoticeIncompleteHistory.
  ///
  /// In en, this message translates to:
  /// **'Loaded history is incomplete; displayed messages cannot be assumed complete.'**
  String get acpNoticeIncompleteHistory;

  /// No description provided for @acpReconnectAction.
  ///
  /// In en, this message translates to:
  /// **'Reconnect'**
  String get acpReconnectAction;

  /// No description provided for @acpStatusConnecting.
  ///
  /// In en, this message translates to:
  /// **'Connecting'**
  String get acpStatusConnecting;

  /// No description provided for @acpStatusReady.
  ///
  /// In en, this message translates to:
  /// **'Ready'**
  String get acpStatusReady;

  /// No description provided for @acpStatusRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get acpStatusRunning;

  /// No description provided for @acpStatusWaitingForWake.
  ///
  /// In en, this message translates to:
  /// **'Waiting to resume'**
  String get acpStatusWaitingForWake;

  /// No description provided for @acpStatusStopping.
  ///
  /// In en, this message translates to:
  /// **'Stopping'**
  String get acpStatusStopping;

  /// No description provided for @acpStatusDisconnected.
  ///
  /// In en, this message translates to:
  /// **'Disconnected'**
  String get acpStatusDisconnected;

  /// No description provided for @acpClosedHistoryTitle.
  ///
  /// In en, this message translates to:
  /// **'Session history unavailable'**
  String get acpClosedHistoryTitle;

  /// No description provided for @acpClosedHistoryUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Messages are not stored locally. After a close request, the app does not reopen this ACP session.'**
  String get acpClosedHistoryUnavailable;

  /// No description provided for @acpStatusObservationEnded.
  ///
  /// In en, this message translates to:
  /// **'Ended'**
  String get acpStatusObservationEnded;

  /// No description provided for @acpStatusCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed · {reason}'**
  String acpStatusCompleted(String reason);

  /// No description provided for @acpStopReasonEndTurn.
  ///
  /// In en, this message translates to:
  /// **'Turn finished'**
  String get acpStopReasonEndTurn;

  /// No description provided for @acpStopReasonMaxTokens.
  ///
  /// In en, this message translates to:
  /// **'Max tokens reached'**
  String get acpStopReasonMaxTokens;

  /// No description provided for @acpStopReasonMaxTurnRequests.
  ///
  /// In en, this message translates to:
  /// **'Request limit reached'**
  String get acpStopReasonMaxTurnRequests;

  /// No description provided for @acpStopReasonRefusal.
  ///
  /// In en, this message translates to:
  /// **'Declined'**
  String get acpStopReasonRefusal;

  /// No description provided for @acpStopReasonCancelled.
  ///
  /// In en, this message translates to:
  /// **'Interrupted'**
  String get acpStopReasonCancelled;

  /// No description provided for @acpProvenanceReplay.
  ///
  /// In en, this message translates to:
  /// **'Loaded history'**
  String get acpProvenanceReplay;

  /// No description provided for @acpProvenanceResumed.
  ///
  /// In en, this message translates to:
  /// **'Resumed'**
  String get acpProvenanceResumed;

  /// No description provided for @acpUsageReadout.
  ///
  /// In en, this message translates to:
  /// **'Context {used} / {size}'**
  String acpUsageReadout(String used, String size);

  /// No description provided for @acpPlanTitle.
  ///
  /// In en, this message translates to:
  /// **'Execution plan'**
  String get acpPlanTitle;

  /// No description provided for @acpPlanProgress.
  ///
  /// In en, this message translates to:
  /// **'{completed} / {total} done'**
  String acpPlanProgress(int completed, int total);

  /// No description provided for @acpPlanPriorityHigh.
  ///
  /// In en, this message translates to:
  /// **'High'**
  String get acpPlanPriorityHigh;

  /// No description provided for @acpPlanPriorityMedium.
  ///
  /// In en, this message translates to:
  /// **'Medium'**
  String get acpPlanPriorityMedium;

  /// No description provided for @acpPlanPriorityLow.
  ///
  /// In en, this message translates to:
  /// **'Low'**
  String get acpPlanPriorityLow;

  /// No description provided for @acpPlanStatusPending.
  ///
  /// In en, this message translates to:
  /// **'Pending'**
  String get acpPlanStatusPending;

  /// No description provided for @acpPlanStatusInProgress.
  ///
  /// In en, this message translates to:
  /// **'In progress'**
  String get acpPlanStatusInProgress;

  /// No description provided for @acpPlanStatusCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get acpPlanStatusCompleted;

  /// No description provided for @acpPermissionTitle.
  ///
  /// In en, this message translates to:
  /// **'Permission requested'**
  String get acpPermissionTitle;

  /// No description provided for @acpPermissionQueueBadge.
  ///
  /// In en, this message translates to:
  /// **'{count} pending'**
  String acpPermissionQueueBadge(int count);

  /// No description provided for @acpPermissionCancel.
  ///
  /// In en, this message translates to:
  /// **'Cancel'**
  String get acpPermissionCancel;

  /// No description provided for @acpPermissionAllowForSession.
  ///
  /// In en, this message translates to:
  /// **'Allow for session'**
  String get acpPermissionAllowForSession;

  /// No description provided for @acpPermissionAllowForSessionTooltip.
  ///
  /// In en, this message translates to:
  /// **'Remember this exact tool identity in memory for the current session only and auto-approve future matching requests once without modifying agent-wide settings.'**
  String get acpPermissionAllowForSessionTooltip;

  /// No description provided for @acpPermissionSubmitting.
  ///
  /// In en, this message translates to:
  /// **'Submitting decision…'**
  String get acpPermissionSubmitting;

  /// No description provided for @acpConfigModeFallbackLabel.
  ///
  /// In en, this message translates to:
  /// **'Mode'**
  String get acpConfigModeFallbackLabel;

  /// No description provided for @acpConfigMoreLabel.
  ///
  /// In en, this message translates to:
  /// **'More settings'**
  String get acpConfigMoreLabel;

  /// No description provided for @acpConfigMoreCountLabel.
  ///
  /// In en, this message translates to:
  /// **'More ({count})'**
  String acpConfigMoreCountLabel(int count);

  /// No description provided for @acpConfigApplying.
  ///
  /// In en, this message translates to:
  /// **'Applying configuration…'**
  String get acpConfigApplying;

  /// No description provided for @acpConfigFailed.
  ///
  /// In en, this message translates to:
  /// **'Configuration failed: {error}'**
  String acpConfigFailed(String error);

  /// No description provided for @acpConfigBooleanOn.
  ///
  /// In en, this message translates to:
  /// **'On'**
  String get acpConfigBooleanOn;

  /// No description provided for @acpConfigBooleanOff.
  ///
  /// In en, this message translates to:
  /// **'Off'**
  String get acpConfigBooleanOff;

  /// No description provided for @acpComposerHint.
  ///
  /// In en, this message translates to:
  /// **'Message ACP agent (Enter to send, Shift+Enter for newline)…'**
  String get acpComposerHint;

  /// No description provided for @acpComposerSendTooltip.
  ///
  /// In en, this message translates to:
  /// **'Send'**
  String get acpComposerSendTooltip;

  /// No description provided for @acpComposerInterruptTooltip.
  ///
  /// In en, this message translates to:
  /// **'Interrupt'**
  String get acpComposerInterruptTooltip;

  /// No description provided for @acpComposerBlockerOpening.
  ///
  /// In en, this message translates to:
  /// **'Opening ACP session…'**
  String get acpComposerBlockerOpening;

  /// No description provided for @acpComposerBlockerInitializing.
  ///
  /// In en, this message translates to:
  /// **'Initializing ACP session…'**
  String get acpComposerBlockerInitializing;

  /// No description provided for @acpComposerBlockerDisconnected.
  ///
  /// In en, this message translates to:
  /// **'ACP connection is closed'**
  String get acpComposerBlockerDisconnected;

  /// No description provided for @acpComposerBlockerEnded.
  ///
  /// In en, this message translates to:
  /// **'ACP observation has ended'**
  String get acpComposerBlockerEnded;

  /// No description provided for @acpComposerBlockerNotReady.
  ///
  /// In en, this message translates to:
  /// **'ACP session is not ready'**
  String get acpComposerBlockerNotReady;

  /// No description provided for @acpComposerBlockerConfigPending.
  ///
  /// In en, this message translates to:
  /// **'Applying configuration; wait before sending'**
  String get acpComposerBlockerConfigPending;

  /// No description provided for @acpComposerBlockerConfigError.
  ///
  /// In en, this message translates to:
  /// **'Configuration failed: {error}'**
  String acpComposerBlockerConfigError(String error);

  /// No description provided for @acpComposerBlockerSending.
  ///
  /// In en, this message translates to:
  /// **'Sending message…'**
  String get acpComposerBlockerSending;

  /// No description provided for @acpComposerBlockerRunning.
  ///
  /// In en, this message translates to:
  /// **'Response in progress'**
  String get acpComposerBlockerRunning;

  /// No description provided for @acpContentThoughtLabel.
  ///
  /// In en, this message translates to:
  /// **'Thinking'**
  String get acpContentThoughtLabel;

  /// No description provided for @acpProcessGroupRunningToolsMeta.
  ///
  /// In en, this message translates to:
  /// **'{toolCount, plural, =1{1 tool} other{{toolCount} tools}}'**
  String acpProcessGroupRunningToolsMeta(int toolCount);

  /// No description provided for @acpProcessGroupRunningActivitiesMeta.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 activity} other{{count} activities}}'**
  String acpProcessGroupRunningActivitiesMeta(int count);

  /// No description provided for @acpToolDiscoverTools.
  ///
  /// In en, this message translates to:
  /// **'Discover tools'**
  String get acpToolDiscoverTools;

  /// No description provided for @acpToolManageTasks.
  ///
  /// In en, this message translates to:
  /// **'Manage tasks'**
  String get acpToolManageTasks;

  /// No description provided for @acpProcessGroupFailedPill.
  ///
  /// In en, this message translates to:
  /// **'{count} failed'**
  String acpProcessGroupFailedPill(int count);

  /// No description provided for @acpToolRawPayloadToggle.
  ///
  /// In en, this message translates to:
  /// **'Raw arguments & output'**
  String get acpToolRawPayloadToggle;

  /// No description provided for @acpLiveWaitingResponse.
  ///
  /// In en, this message translates to:
  /// **'Waiting for response'**
  String get acpLiveWaitingResponse;

  /// No description provided for @acpToolKindRead.
  ///
  /// In en, this message translates to:
  /// **'Read'**
  String get acpToolKindRead;

  /// No description provided for @acpToolKindEdit.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get acpToolKindEdit;

  /// No description provided for @acpToolKindDelete.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get acpToolKindDelete;

  /// No description provided for @acpToolKindMove.
  ///
  /// In en, this message translates to:
  /// **'Move'**
  String get acpToolKindMove;

  /// No description provided for @acpToolKindSearch.
  ///
  /// In en, this message translates to:
  /// **'Search'**
  String get acpToolKindSearch;

  /// No description provided for @acpToolKindExecute.
  ///
  /// In en, this message translates to:
  /// **'Execute'**
  String get acpToolKindExecute;

  /// No description provided for @acpToolKindThink.
  ///
  /// In en, this message translates to:
  /// **'Think'**
  String get acpToolKindThink;

  /// No description provided for @acpToolKindFetch.
  ///
  /// In en, this message translates to:
  /// **'Fetch'**
  String get acpToolKindFetch;

  /// No description provided for @acpToolKindSwitchMode.
  ///
  /// In en, this message translates to:
  /// **'Switch mode'**
  String get acpToolKindSwitchMode;

  /// No description provided for @acpToolKindOther.
  ///
  /// In en, this message translates to:
  /// **'Tool'**
  String get acpToolKindOther;

  /// No description provided for @acpContentAudioLabel.
  ///
  /// In en, this message translates to:
  /// **'Audio content'**
  String get acpContentAudioLabel;

  /// No description provided for @acpContentResourceLabel.
  ///
  /// In en, this message translates to:
  /// **'Embedded resource'**
  String get acpContentResourceLabel;

  /// No description provided for @acpContentBinarySummary.
  ///
  /// In en, this message translates to:
  /// **'{mimeType} · {byteCount} bytes'**
  String acpContentBinarySummary(String mimeType, int byteCount);

  /// No description provided for @acpContentCopyUri.
  ///
  /// In en, this message translates to:
  /// **'Copy reference'**
  String get acpContentCopyUri;

  /// No description provided for @acpContentOpenLink.
  ///
  /// In en, this message translates to:
  /// **'Open link'**
  String get acpContentOpenLink;

  /// No description provided for @acpToolTerminalPrefix.
  ///
  /// In en, this message translates to:
  /// **'Terminal {id}'**
  String acpToolTerminalPrefix(String id);

  /// No description provided for @acpUpdateCompaction.
  ///
  /// In en, this message translates to:
  /// **'Context compaction · {status}'**
  String acpUpdateCompaction(String status);

  /// No description provided for @acpCompactionStatusInProgress.
  ///
  /// In en, this message translates to:
  /// **'In progress'**
  String get acpCompactionStatusInProgress;

  /// No description provided for @acpCompactionStatusCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get acpCompactionStatusCompleted;

  /// No description provided for @acpCompactionStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get acpCompactionStatusFailed;

  /// No description provided for @acpCompactionStatusCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get acpCompactionStatusCancelled;

  /// No description provided for @acpCompactionSummaryTitle.
  ///
  /// In en, this message translates to:
  /// **'Context summary'**
  String get acpCompactionSummaryTitle;

  /// No description provided for @acpHistorySubtitle.
  ///
  /// In en, this message translates to:
  /// **'Browse peer sessions on this ACP service to load history or resume execution.'**
  String get acpHistorySubtitle;

  /// No description provided for @acpMediaOpenLinkFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not open link: {error}'**
  String acpMediaOpenLinkFailed(String error);

  /// No description provided for @acpMediaImageLoadFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to decode image: {error}'**
  String acpMediaImageLoadFailed(String error);

  /// No description provided for @timelineLspStatusTitle.
  ///
  /// In en, this message translates to:
  /// **'LSP status'**
  String get timelineLspStatusTitle;

  /// No description provided for @timelineLspCapabilitiesRunning.
  ///
  /// In en, this message translates to:
  /// **'Checking language server capabilities'**
  String get timelineLspCapabilitiesRunning;

  /// No description provided for @timelineLspCapabilitiesSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Checked language server capabilities'**
  String get timelineLspCapabilitiesSucceeded;

  /// No description provided for @timelineLspCapabilitiesFailed.
  ///
  /// In en, this message translates to:
  /// **'Language server capability check failed'**
  String get timelineLspCapabilitiesFailed;

  /// No description provided for @timelineLspStatusRunning.
  ///
  /// In en, this message translates to:
  /// **'Checking language server status'**
  String get timelineLspStatusRunning;

  /// No description provided for @timelineLspStatusSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Checked language server status'**
  String get timelineLspStatusSucceeded;

  /// No description provided for @timelineLspStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Language server status check failed'**
  String get timelineLspStatusFailed;

  /// No description provided for @timelineLspOpDefinition.
  ///
  /// In en, this message translates to:
  /// **'Definition'**
  String get timelineLspOpDefinition;

  /// No description provided for @timelineLspOpDefinitionRunning.
  ///
  /// In en, this message translates to:
  /// **'Locating definition'**
  String get timelineLspOpDefinitionRunning;

  /// No description provided for @timelineLspOpDefinitionSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Located definition'**
  String get timelineLspOpDefinitionSucceeded;

  /// No description provided for @timelineLspOpDefinitionFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to locate definition'**
  String get timelineLspOpDefinitionFailed;

  /// No description provided for @timelineLspOpImplementation.
  ///
  /// In en, this message translates to:
  /// **'Implementation'**
  String get timelineLspOpImplementation;

  /// No description provided for @timelineLspOpImplementationRunning.
  ///
  /// In en, this message translates to:
  /// **'Finding implementations'**
  String get timelineLspOpImplementationRunning;

  /// No description provided for @timelineLspOpImplementationSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Found implementations'**
  String get timelineLspOpImplementationSucceeded;

  /// No description provided for @timelineLspOpImplementationFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to find implementations'**
  String get timelineLspOpImplementationFailed;

  /// No description provided for @timelineLspOpReferences.
  ///
  /// In en, this message translates to:
  /// **'References'**
  String get timelineLspOpReferences;

  /// No description provided for @timelineLspOpReferencesRunning.
  ///
  /// In en, this message translates to:
  /// **'Finding references'**
  String get timelineLspOpReferencesRunning;

  /// No description provided for @timelineLspOpReferencesSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Found references'**
  String get timelineLspOpReferencesSucceeded;

  /// No description provided for @timelineLspOpReferencesFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to find references'**
  String get timelineLspOpReferencesFailed;

  /// No description provided for @timelineLspOpHover.
  ///
  /// In en, this message translates to:
  /// **'Hover'**
  String get timelineLspOpHover;

  /// No description provided for @timelineLspOpHoverRunning.
  ///
  /// In en, this message translates to:
  /// **'Reading hover info'**
  String get timelineLspOpHoverRunning;

  /// No description provided for @timelineLspOpHoverSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Read hover info'**
  String get timelineLspOpHoverSucceeded;

  /// No description provided for @timelineLspOpHoverFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to read hover info'**
  String get timelineLspOpHoverFailed;

  /// No description provided for @timelineLspOpDocumentSymbol.
  ///
  /// In en, this message translates to:
  /// **'Document symbols'**
  String get timelineLspOpDocumentSymbol;

  /// No description provided for @timelineLspOpDocumentSymbolRunning.
  ///
  /// In en, this message translates to:
  /// **'Reading document symbols'**
  String get timelineLspOpDocumentSymbolRunning;

  /// No description provided for @timelineLspOpDocumentSymbolSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Read document symbols'**
  String get timelineLspOpDocumentSymbolSucceeded;

  /// No description provided for @timelineLspOpDocumentSymbolFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to read document symbols'**
  String get timelineLspOpDocumentSymbolFailed;

  /// No description provided for @timelineLspOpWorkspaceSymbol.
  ///
  /// In en, this message translates to:
  /// **'Workspace symbols'**
  String get timelineLspOpWorkspaceSymbol;

  /// No description provided for @timelineLspOpWorkspaceSymbolRunning.
  ///
  /// In en, this message translates to:
  /// **'Searching symbols'**
  String get timelineLspOpWorkspaceSymbolRunning;

  /// No description provided for @timelineLspOpWorkspaceSymbolSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Searched symbols'**
  String get timelineLspOpWorkspaceSymbolSucceeded;

  /// No description provided for @timelineLspOpWorkspaceSymbolFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to search symbols'**
  String get timelineLspOpWorkspaceSymbolFailed;

  /// No description provided for @timelineLspOpPrepareCallHierarchy.
  ///
  /// In en, this message translates to:
  /// **'Call hierarchy'**
  String get timelineLspOpPrepareCallHierarchy;

  /// No description provided for @timelineLspOpIncomingCalls.
  ///
  /// In en, this message translates to:
  /// **'Incoming calls'**
  String get timelineLspOpIncomingCalls;

  /// No description provided for @timelineLspOpOutgoingCalls.
  ///
  /// In en, this message translates to:
  /// **'Outgoing calls'**
  String get timelineLspOpOutgoingCalls;

  /// No description provided for @timelineLspOpCallHierarchyRunning.
  ///
  /// In en, this message translates to:
  /// **'Analyzing call hierarchy'**
  String get timelineLspOpCallHierarchyRunning;

  /// No description provided for @timelineLspOpCallHierarchySucceeded.
  ///
  /// In en, this message translates to:
  /// **'Analyzed call hierarchy'**
  String get timelineLspOpCallHierarchySucceeded;

  /// No description provided for @timelineLspOpCallHierarchyFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to analyze call hierarchy'**
  String get timelineLspOpCallHierarchyFailed;

  /// No description provided for @timelineLspOpDiagnostics.
  ///
  /// In en, this message translates to:
  /// **'Diagnostics'**
  String get timelineLspOpDiagnostics;

  /// No description provided for @timelineLspOpDiagnosticsRunning.
  ///
  /// In en, this message translates to:
  /// **'Checking diagnostics'**
  String get timelineLspOpDiagnosticsRunning;

  /// No description provided for @timelineLspOpDiagnosticsSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Checked diagnostics'**
  String get timelineLspOpDiagnosticsSucceeded;

  /// No description provided for @timelineLspOpDiagnosticsFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to check diagnostics'**
  String get timelineLspOpDiagnosticsFailed;

  /// No description provided for @timelineLspResultCountFiles.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 match} other{{count} matches}} · {files, plural, =1{1 file} other{{files} files}}'**
  String timelineLspResultCountFiles(int count, int files);

  /// No description provided for @timelineLspResultCountOnly.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 result} other{{count} results}}'**
  String timelineLspResultCountOnly(int count);

  /// No description provided for @timelineLspMaxResultsLimit.
  ///
  /// In en, this message translates to:
  /// **'Limit {limit}'**
  String timelineLspMaxResultsLimit(int limit);

  /// No description provided for @timelineLspQueryKeywordLabel.
  ///
  /// In en, this message translates to:
  /// **'Query'**
  String get timelineLspQueryKeywordLabel;

  /// No description provided for @timelineLspNoDefinitions.
  ///
  /// In en, this message translates to:
  /// **'No matching definitions found'**
  String get timelineLspNoDefinitions;

  /// No description provided for @timelineLspNoImplementations.
  ///
  /// In en, this message translates to:
  /// **'No matching implementations found'**
  String get timelineLspNoImplementations;

  /// No description provided for @timelineLspNoReferences.
  ///
  /// In en, this message translates to:
  /// **'No matching references found'**
  String get timelineLspNoReferences;

  /// No description provided for @timelineLspNoHover.
  ///
  /// In en, this message translates to:
  /// **'No hover information at this position'**
  String get timelineLspNoHover;

  /// No description provided for @timelineLspNoDocumentSymbols.
  ///
  /// In en, this message translates to:
  /// **'No document symbols found'**
  String get timelineLspNoDocumentSymbols;

  /// No description provided for @timelineLspNoWorkspaceSymbols.
  ///
  /// In en, this message translates to:
  /// **'No matching workspace symbols found'**
  String get timelineLspNoWorkspaceSymbols;

  /// No description provided for @timelineLspNoCallHierarchy.
  ///
  /// In en, this message translates to:
  /// **'No call hierarchy items found'**
  String get timelineLspNoCallHierarchy;

  /// No description provided for @timelineLspNoDiagnosticsClean.
  ///
  /// In en, this message translates to:
  /// **'No diagnostics reported'**
  String get timelineLspNoDiagnosticsClean;

  /// No description provided for @timelineLspOmittedItems.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 more item omitted} other{{count} more items omitted}}'**
  String timelineLspOmittedItems(int count);

  /// No description provided for @timelineLspPreviewTruncated.
  ///
  /// In en, this message translates to:
  /// **'Result preview truncated ({size} omitted)'**
  String timelineLspPreviewTruncated(String size);

  /// No description provided for @timelineLspCapabilitiesSummary.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 ready language server} other{{count} ready language servers}}'**
  String timelineLspCapabilitiesSummary(int count);

  /// No description provided for @timelineLspCapabilitiesEmpty.
  ///
  /// In en, this message translates to:
  /// **'No ready language servers in this workspace'**
  String get timelineLspCapabilitiesEmpty;

  /// No description provided for @timelineLspStatusSummary.
  ///
  /// In en, this message translates to:
  /// **'{ready} ready of {total}'**
  String timelineLspStatusSummary(int ready, int total);

  /// No description provided for @timelineLspStatusEmpty.
  ///
  /// In en, this message translates to:
  /// **'No language servers configured in this workspace'**
  String get timelineLspStatusEmpty;

  /// No description provided for @timelineLspStateMissingCommand.
  ///
  /// In en, this message translates to:
  /// **'Missing command'**
  String get timelineLspStateMissingCommand;

  /// No description provided for @acpDraftUseCurrentConfiguration.
  ///
  /// In en, this message translates to:
  /// **'Use current configuration'**
  String get acpDraftUseCurrentConfiguration;

  /// No description provided for @timelineToolDetailProgram.
  ///
  /// In en, this message translates to:
  /// **'Program'**
  String get timelineToolDetailProgram;

  /// No description provided for @timelineToolDetailStdin.
  ///
  /// In en, this message translates to:
  /// **'Standard input'**
  String get timelineToolDetailStdin;

  /// No description provided for @timelineToolDetailQuery.
  ///
  /// In en, this message translates to:
  /// **'Query'**
  String get timelineToolDetailQuery;

  /// No description provided for @timelineToolDetailFile.
  ///
  /// In en, this message translates to:
  /// **'File'**
  String get timelineToolDetailFile;

  /// No description provided for @timelineToolDetailContent.
  ///
  /// In en, this message translates to:
  /// **'Content'**
  String get timelineToolDetailContent;

  /// No description provided for @timelineToolDetailPatch.
  ///
  /// In en, this message translates to:
  /// **'Patch'**
  String get timelineToolDetailPatch;

  /// No description provided for @timelineToolDetailWriteMode.
  ///
  /// In en, this message translates to:
  /// **'Write mode'**
  String get timelineToolDetailWriteMode;

  /// No description provided for @timelineToolWriteCreate.
  ///
  /// In en, this message translates to:
  /// **'Create file'**
  String get timelineToolWriteCreate;

  /// No description provided for @timelineToolWriteOverwrite.
  ///
  /// In en, this message translates to:
  /// **'Overwrite file'**
  String get timelineToolWriteOverwrite;

  /// No description provided for @timelineToolWriteAppend.
  ///
  /// In en, this message translates to:
  /// **'Append content'**
  String get timelineToolWriteAppend;

  /// No description provided for @timelineToolDetailCollision.
  ///
  /// In en, this message translates to:
  /// **'If the destination exists'**
  String get timelineToolDetailCollision;

  /// No description provided for @timelineToolCollisionReject.
  ///
  /// In en, this message translates to:
  /// **'Do not overwrite'**
  String get timelineToolCollisionReject;

  /// No description provided for @timelineToolCollisionOverwrite.
  ///
  /// In en, this message translates to:
  /// **'Overwrite'**
  String get timelineToolCollisionOverwrite;

  /// No description provided for @timelineToolDetailTask.
  ///
  /// In en, this message translates to:
  /// **'Task'**
  String get timelineToolDetailTask;

  /// No description provided for @timelineToolDetailProfile.
  ///
  /// In en, this message translates to:
  /// **'Collaboration profile'**
  String get timelineToolDetailProfile;

  /// No description provided for @timelineToolAcpRequestedOptions.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 requested ACP option} other{{count} requested ACP options}}'**
  String timelineToolAcpRequestedOptions(int count);

  /// No description provided for @timelineToolAcpMoreOptions.
  ///
  /// In en, this message translates to:
  /// **'+{count} more'**
  String timelineToolAcpMoreOptions(int count);

  /// No description provided for @timelineToolDetailTaskDescription.
  ///
  /// In en, this message translates to:
  /// **'Task description'**
  String get timelineToolDetailTaskDescription;

  /// No description provided for @timelineToolDetailDeleteObject.
  ///
  /// In en, this message translates to:
  /// **'Delete target'**
  String get timelineToolDetailDeleteObject;

  /// No description provided for @timelineToolDeleteEmptyDirectory.
  ///
  /// In en, this message translates to:
  /// **'Empty directory'**
  String get timelineToolDeleteEmptyDirectory;

  /// No description provided for @timelineToolDeleteRecursiveDirectory.
  ///
  /// In en, this message translates to:
  /// **'Directory and its contents'**
  String get timelineToolDeleteRecursiveDirectory;

  /// No description provided for @timelineToolDetailMessage.
  ///
  /// In en, this message translates to:
  /// **'Message'**
  String get timelineToolDetailMessage;

  /// No description provided for @timelineToolDetailDescription.
  ///
  /// In en, this message translates to:
  /// **'Description'**
  String get timelineToolDetailDescription;

  /// No description provided for @timelineToolDetailReason.
  ///
  /// In en, this message translates to:
  /// **'Reason'**
  String get timelineToolDetailReason;

  /// No description provided for @timelineToolDetailStageResult.
  ///
  /// In en, this message translates to:
  /// **'Stage result'**
  String get timelineToolDetailStageResult;

  /// No description provided for @timelineToolDetailEvidence.
  ///
  /// In en, this message translates to:
  /// **'Evidence'**
  String get timelineToolDetailEvidence;

  /// No description provided for @timelineToolDetailPlanContent.
  ///
  /// In en, this message translates to:
  /// **'Plan content'**
  String get timelineToolDetailPlanContent;

  /// No description provided for @timelineToolDetailWait.
  ///
  /// In en, this message translates to:
  /// **'Wait'**
  String get timelineToolDetailWait;

  /// No description provided for @timelineToolDetailWebpage.
  ///
  /// In en, this message translates to:
  /// **'Web page'**
  String get timelineToolDetailWebpage;

  /// No description provided for @timelineToolDetailFind.
  ///
  /// In en, this message translates to:
  /// **'Find'**
  String get timelineToolDetailFind;

  /// No description provided for @timelineToolDetailWeather.
  ///
  /// In en, this message translates to:
  /// **'Weather'**
  String get timelineToolDetailWeather;

  /// No description provided for @timelineToolDetailOpenPageLink.
  ///
  /// In en, this message translates to:
  /// **'Open page link'**
  String get timelineToolDetailOpenPageLink;

  /// No description provided for @timelineToolDetailFinance.
  ///
  /// In en, this message translates to:
  /// **'Market data'**
  String get timelineToolDetailFinance;

  /// No description provided for @timelineToolDetailSports.
  ///
  /// In en, this message translates to:
  /// **'Sports'**
  String get timelineToolDetailSports;

  /// No description provided for @timelineToolDetailTimezone.
  ///
  /// In en, this message translates to:
  /// **'Time zone'**
  String get timelineToolDetailTimezone;

  /// No description provided for @timelineToolDetailScreenshot.
  ///
  /// In en, this message translates to:
  /// **'Page screenshot'**
  String get timelineToolDetailScreenshot;

  /// No description provided for @timelineToolDetailSource.
  ///
  /// In en, this message translates to:
  /// **'Source'**
  String get timelineToolDetailSource;

  /// No description provided for @timelineToolDetailStdout.
  ///
  /// In en, this message translates to:
  /// **'Standard output'**
  String get timelineToolDetailStdout;

  /// No description provided for @timelineToolDetailStderr.
  ///
  /// In en, this message translates to:
  /// **'Standard error'**
  String get timelineToolDetailStderr;

  /// No description provided for @timelineToolDetailAcceptedBytes.
  ///
  /// In en, this message translates to:
  /// **'Accepted input bytes'**
  String get timelineToolDetailAcceptedBytes;

  /// No description provided for @timelineToolDetailInputCloseState.
  ///
  /// In en, this message translates to:
  /// **'Input close state'**
  String get timelineToolDetailInputCloseState;

  /// No description provided for @timelineToolDetailInputOutcome.
  ///
  /// In en, this message translates to:
  /// **'Input outcome'**
  String get timelineToolDetailInputOutcome;

  /// No description provided for @timelineToolDetailInputDiagnostic.
  ///
  /// In en, this message translates to:
  /// **'Input diagnostic'**
  String get timelineToolDetailInputDiagnostic;

  /// No description provided for @timelineToolDetailExitCode.
  ///
  /// In en, this message translates to:
  /// **'Exit code'**
  String get timelineToolDetailExitCode;

  /// No description provided for @timelineToolDetailSignal.
  ///
  /// In en, this message translates to:
  /// **'Signal'**
  String get timelineToolDetailSignal;

  /// No description provided for @timelineToolDetailStatus.
  ///
  /// In en, this message translates to:
  /// **'Status'**
  String get timelineToolDetailStatus;

  /// No description provided for @timelineToolStatusTimedOut.
  ///
  /// In en, this message translates to:
  /// **'Timed out'**
  String get timelineToolStatusTimedOut;

  /// No description provided for @timelineToolDetailStartLine.
  ///
  /// In en, this message translates to:
  /// **'Start line'**
  String get timelineToolDetailStartLine;

  /// No description provided for @timelineToolDetailEndLine.
  ///
  /// In en, this message translates to:
  /// **'End line'**
  String get timelineToolDetailEndLine;

  /// No description provided for @timelineToolDetailNote.
  ///
  /// In en, this message translates to:
  /// **'Note'**
  String get timelineToolDetailNote;

  /// No description provided for @timelineToolDetailLine.
  ///
  /// In en, this message translates to:
  /// **'Line'**
  String get timelineToolDetailLine;

  /// No description provided for @timelineToolDetailSearchResults.
  ///
  /// In en, this message translates to:
  /// **'Search results'**
  String get timelineToolDetailSearchResults;

  /// No description provided for @timelineToolDetailMatches.
  ///
  /// In en, this message translates to:
  /// **'Matches'**
  String get timelineToolDetailMatches;

  /// No description provided for @timelineToolDetailResult.
  ///
  /// In en, this message translates to:
  /// **'Result'**
  String get timelineToolDetailResult;

  /// No description provided for @timelineToolDetailTitle.
  ///
  /// In en, this message translates to:
  /// **'Title'**
  String get timelineToolDetailTitle;

  /// No description provided for @timelineToolDetailLink.
  ///
  /// In en, this message translates to:
  /// **'Link'**
  String get timelineToolDetailLink;

  /// No description provided for @timelineToolDetailSummary.
  ///
  /// In en, this message translates to:
  /// **'Summary'**
  String get timelineToolDetailSummary;

  /// No description provided for @timelineToolDetailColumn.
  ///
  /// In en, this message translates to:
  /// **'Column'**
  String get timelineToolDetailColumn;

  /// No description provided for @timelineToolDetailBefore.
  ///
  /// In en, this message translates to:
  /// **'Before'**
  String get timelineToolDetailBefore;

  /// No description provided for @timelineToolDetailAfter.
  ///
  /// In en, this message translates to:
  /// **'After'**
  String get timelineToolDetailAfter;

  /// No description provided for @timelineToolDetailExists.
  ///
  /// In en, this message translates to:
  /// **'Exists'**
  String get timelineToolDetailExists;

  /// No description provided for @timelineToolDetailYes.
  ///
  /// In en, this message translates to:
  /// **'Yes'**
  String get timelineToolDetailYes;

  /// No description provided for @timelineToolDetailNo.
  ///
  /// In en, this message translates to:
  /// **'No'**
  String get timelineToolDetailNo;

  /// No description provided for @timelineToolDetailType.
  ///
  /// In en, this message translates to:
  /// **'Type'**
  String get timelineToolDetailType;

  /// No description provided for @timelineToolDetailBytes.
  ///
  /// In en, this message translates to:
  /// **'Bytes'**
  String get timelineToolDetailBytes;

  /// No description provided for @timelineToolDetailReadOnly.
  ///
  /// In en, this message translates to:
  /// **'Read-only'**
  String get timelineToolDetailReadOnly;

  /// No description provided for @timelineToolDetailModifiedAt.
  ///
  /// In en, this message translates to:
  /// **'Modified at'**
  String get timelineToolDetailModifiedAt;

  /// No description provided for @timelineToolDetailInputAccepted.
  ///
  /// In en, this message translates to:
  /// **'Task input accepted'**
  String get timelineToolDetailInputAccepted;

  /// No description provided for @timelineToolDetailReport.
  ///
  /// In en, this message translates to:
  /// **'Report'**
  String get timelineToolDetailReport;

  /// No description provided for @timelineToolDetailTaskStatus.
  ///
  /// In en, this message translates to:
  /// **'Task status'**
  String get timelineToolDetailTaskStatus;

  /// No description provided for @timelineToolDetailWaitTimedOut.
  ///
  /// In en, this message translates to:
  /// **'Wait timed out'**
  String get timelineToolDetailWaitTimedOut;

  /// No description provided for @timelineToolDetailMessagesReady.
  ///
  /// In en, this message translates to:
  /// **'Messages ready'**
  String get timelineToolDetailMessagesReady;

  /// No description provided for @timelineToolDetailPlanPhase.
  ///
  /// In en, this message translates to:
  /// **'Plan phase'**
  String get timelineToolDetailPlanPhase;

  /// No description provided for @timelineToolDetailPlan.
  ///
  /// In en, this message translates to:
  /// **'Plan'**
  String get timelineToolDetailPlan;

  /// No description provided for @timelineToolDetailRevisionFeedback.
  ///
  /// In en, this message translates to:
  /// **'Revision feedback'**
  String get timelineToolDetailRevisionFeedback;

  /// No description provided for @timelineToolDetailAvailableOperations.
  ///
  /// In en, this message translates to:
  /// **'Available operations'**
  String get timelineToolDetailAvailableOperations;

  /// No description provided for @timelineToolDetailOperation.
  ///
  /// In en, this message translates to:
  /// **'Operation'**
  String get timelineToolDetailOperation;

  /// No description provided for @timelineToolDetailTargetPhase.
  ///
  /// In en, this message translates to:
  /// **'Target phase'**
  String get timelineToolDetailTargetPhase;

  /// No description provided for @timelineToolDetailCondition.
  ///
  /// In en, this message translates to:
  /// **'Condition'**
  String get timelineToolDetailCondition;

  /// No description provided for @timelineToolDetailAction.
  ///
  /// In en, this message translates to:
  /// **'Action'**
  String get timelineToolDetailAction;

  /// No description provided for @timelineToolDetailHistory.
  ///
  /// In en, this message translates to:
  /// **'History'**
  String get timelineToolDetailHistory;

  /// No description provided for @timelineToolDetailCurrentPlan.
  ///
  /// In en, this message translates to:
  /// **'Current plan'**
  String get timelineToolDetailCurrentPlan;

  /// No description provided for @timelineToolDetailWorkflow.
  ///
  /// In en, this message translates to:
  /// **'Workflow'**
  String get timelineToolDetailWorkflow;

  /// No description provided for @timelineToolWorkflowNotStarted.
  ///
  /// In en, this message translates to:
  /// **'Not started'**
  String get timelineToolWorkflowNotStarted;

  /// No description provided for @timelineToolDetailGoal.
  ///
  /// In en, this message translates to:
  /// **'Goal'**
  String get timelineToolDetailGoal;

  /// No description provided for @timelineToolDetailCurrentPhase.
  ///
  /// In en, this message translates to:
  /// **'Current phase'**
  String get timelineToolDetailCurrentPhase;

  /// No description provided for @timelineToolDetailStageInstructions.
  ///
  /// In en, this message translates to:
  /// **'Stage instructions'**
  String get timelineToolDetailStageInstructions;

  /// No description provided for @timelineToolDetailCompletionCriteria.
  ///
  /// In en, this message translates to:
  /// **'Completion criteria'**
  String get timelineToolDetailCompletionCriteria;

  /// No description provided for @timelineToolDetailAvailableTransitions.
  ///
  /// In en, this message translates to:
  /// **'Available transitions'**
  String get timelineToolDetailAvailableTransitions;

  /// No description provided for @timelineToolDetailTransitionGuard.
  ///
  /// In en, this message translates to:
  /// **'Transition guard'**
  String get timelineToolDetailTransitionGuard;

  /// No description provided for @timelineToolDetailStages.
  ///
  /// In en, this message translates to:
  /// **'Stages'**
  String get timelineToolDetailStages;

  /// No description provided for @timelineToolDetailError.
  ///
  /// In en, this message translates to:
  /// **'Error'**
  String get timelineToolDetailError;

  /// No description provided for @timelineToolDetailDiagnostic.
  ///
  /// In en, this message translates to:
  /// **'Diagnostic'**
  String get timelineToolDetailDiagnostic;

  /// No description provided for @timelineToolDetailDiagnosticDetail.
  ///
  /// In en, this message translates to:
  /// **'Diagnostic detail'**
  String get timelineToolDetailDiagnosticDetail;

  /// No description provided for @timelineToolDetailDiagnosticCode.
  ///
  /// In en, this message translates to:
  /// **'Diagnostic code'**
  String get timelineToolDetailDiagnosticCode;

  /// No description provided for @timelineToolDetailNone.
  ///
  /// In en, this message translates to:
  /// **'None'**
  String get timelineToolDetailNone;

  /// No description provided for @timelineToolInvalidWriteMode.
  ///
  /// In en, this message translates to:
  /// **'Missing or invalid write mode'**
  String get timelineToolInvalidWriteMode;

  /// No description provided for @timelineToolInvalidCollision.
  ///
  /// In en, this message translates to:
  /// **'Invalid destination collision policy'**
  String get timelineToolInvalidCollision;

  /// No description provided for @timelineToolMissingTransferPaths.
  ///
  /// In en, this message translates to:
  /// **'Missing source or destination file'**
  String get timelineToolMissingTransferPaths;

  /// No description provided for @timelineToolInvalidDeleteMode.
  ///
  /// In en, this message translates to:
  /// **'Missing or invalid delete target type'**
  String get timelineToolInvalidDeleteMode;

  /// No description provided for @timelineToolInvalidEvidence.
  ///
  /// In en, this message translates to:
  /// **'Invalid stage completion evidence'**
  String get timelineToolInvalidEvidence;

  /// No description provided for @timelineToolMissingCompletion.
  ///
  /// In en, this message translates to:
  /// **'Missing stage completion description'**
  String get timelineToolMissingCompletion;

  /// No description provided for @timelineToolMissingDuration.
  ///
  /// In en, this message translates to:
  /// **'Missing wait duration'**
  String get timelineToolMissingDuration;

  /// No description provided for @timelineToolInvalidSearchQuery.
  ///
  /// In en, this message translates to:
  /// **'Invalid search query'**
  String get timelineToolInvalidSearchQuery;

  /// No description provided for @timelineToolMissingSearchQuery.
  ///
  /// In en, this message translates to:
  /// **'Missing search query'**
  String get timelineToolMissingSearchQuery;

  /// No description provided for @timelineToolMissingWebUrl.
  ///
  /// In en, this message translates to:
  /// **'Missing web page URL'**
  String get timelineToolMissingWebUrl;

  /// No description provided for @timelineToolUnknownWebQuery.
  ///
  /// In en, this message translates to:
  /// **'Unrecognized web query'**
  String get timelineToolUnknownWebQuery;

  /// No description provided for @timelineToolNoWebQuery.
  ///
  /// In en, this message translates to:
  /// **'No displayable web query provided'**
  String get timelineToolNoWebQuery;

  /// No description provided for @timelineToolStreamMalformed.
  ///
  /// In en, this message translates to:
  /// **'Malformed program output stream'**
  String get timelineToolStreamMalformed;

  /// No description provided for @timelineToolExecutionMalformed.
  ///
  /// In en, this message translates to:
  /// **'Malformed program result'**
  String get timelineToolExecutionMalformed;

  /// No description provided for @timelineToolStatMalformed.
  ///
  /// In en, this message translates to:
  /// **'Malformed file metadata'**
  String get timelineToolStatMalformed;

  /// No description provided for @timelineToolOperationRejected.
  ///
  /// In en, this message translates to:
  /// **'Operation not accepted'**
  String get timelineToolOperationRejected;

  /// No description provided for @timelineToolResultPending.
  ///
  /// In en, this message translates to:
  /// **'Result pending confirmation'**
  String get timelineToolResultPending;

  /// No description provided for @timelineToolAcceptanceUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Acceptance receipt unavailable: incomplete window or invalid format'**
  String get timelineToolAcceptanceUnavailable;

  /// No description provided for @timelineToolNumberOutOfRange.
  ///
  /// In en, this message translates to:
  /// **'Malformed tool content: number out of range'**
  String get timelineToolNumberOutOfRange;

  /// No description provided for @timelineToolStructuredUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Structured result unavailable: incomplete window or invalid format'**
  String get timelineToolStructuredUnavailable;

  /// No description provided for @timelineToolExpectedStructured.
  ///
  /// In en, this message translates to:
  /// **'Structured result unavailable: expected a result object or list'**
  String get timelineToolExpectedStructured;

  /// No description provided for @timelineToolExpectedObject.
  ///
  /// In en, this message translates to:
  /// **'Expected a tool input object'**
  String get timelineToolExpectedObject;

  /// No description provided for @timelineToolExpectedText.
  ///
  /// In en, this message translates to:
  /// **'Expected a text result'**
  String get timelineToolExpectedText;

  /// No description provided for @timelineToolResultMalformed.
  ///
  /// In en, this message translates to:
  /// **'Malformed result content'**
  String get timelineToolResultMalformed;

  /// No description provided for @timelineToolNoSemanticContent.
  ///
  /// In en, this message translates to:
  /// **'This result has no displayable semantic content'**
  String get timelineToolNoSemanticContent;

  /// No description provided for @timelineToolUnknownFormat.
  ///
  /// In en, this message translates to:
  /// **'Unknown tool display format'**
  String get timelineToolUnknownFormat;

  /// No description provided for @timelineToolArchivedUnfinished.
  ///
  /// In en, this message translates to:
  /// **'Unfinished when archived'**
  String get timelineToolArchivedUnfinished;

  /// No description provided for @timelineToolNotResumed.
  ///
  /// In en, this message translates to:
  /// **'Tool has not resumed'**
  String get timelineToolNotResumed;

  /// No description provided for @timelineToolSpawnRejected.
  ///
  /// In en, this message translates to:
  /// **'Initial task input not accepted'**
  String get timelineToolSpawnRejected;

  /// No description provided for @timelineToolWorkflowRejected.
  ///
  /// In en, this message translates to:
  /// **'Workflow change not accepted'**
  String get timelineToolWorkflowRejected;

  /// No description provided for @timelineToolContentMalformed.
  ///
  /// In en, this message translates to:
  /// **'Malformed tool content: {reason}'**
  String timelineToolContentMalformed(String reason);

  /// No description provided for @timelineToolInvalidField.
  ///
  /// In en, this message translates to:
  /// **'Missing or invalid {field}'**
  String timelineToolInvalidField(String field);

  /// No description provided for @timelineToolFieldMalformed.
  ///
  /// In en, this message translates to:
  /// **'Malformed content for {field}'**
  String timelineToolFieldMalformed(String field);

  /// No description provided for @timelineToolSeconds.
  ///
  /// In en, this message translates to:
  /// **'{seconds} seconds'**
  String timelineToolSeconds(num seconds);

  /// No description provided for @timelineToolWebLinkReference.
  ///
  /// In en, this message translates to:
  /// **'{reference} · link {link}'**
  String timelineToolWebLinkReference(String reference, int link);

  /// No description provided for @timelineToolWebPageReference.
  ///
  /// In en, this message translates to:
  /// **'{reference} · page {page}'**
  String timelineToolWebPageReference(String reference, int page);

  /// No description provided for @timelineToolStateQueued.
  ///
  /// In en, this message translates to:
  /// **'Queued'**
  String get timelineToolStateQueued;

  /// No description provided for @timelineToolStateRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get timelineToolStateRunning;

  /// No description provided for @timelineToolStateSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Succeeded'**
  String get timelineToolStateSucceeded;

  /// No description provided for @timelineToolStateCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get timelineToolStateCompleted;

  /// No description provided for @timelineToolStateFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get timelineToolStateFailed;

  /// No description provided for @timelineToolStateCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get timelineToolStateCancelled;

  /// No description provided for @timelineToolStateInterrupted.
  ///
  /// In en, this message translates to:
  /// **'Interrupted'**
  String get timelineToolStateInterrupted;

  /// No description provided for @timelineToolStateIdle.
  ///
  /// In en, this message translates to:
  /// **'Idle'**
  String get timelineToolStateIdle;

  /// No description provided for @timelineToolStateWaitingTool.
  ///
  /// In en, this message translates to:
  /// **'Waiting for a tool'**
  String get timelineToolStateWaitingTool;

  /// No description provided for @timelineToolStateWaitingInteraction.
  ///
  /// In en, this message translates to:
  /// **'Waiting for interaction'**
  String get timelineToolStateWaitingInteraction;

  /// No description provided for @timelineToolStateCancelling.
  ///
  /// In en, this message translates to:
  /// **'Cancelling'**
  String get timelineToolStateCancelling;

  /// No description provided for @timelineToolStateClosing.
  ///
  /// In en, this message translates to:
  /// **'Closing'**
  String get timelineToolStateClosing;

  /// No description provided for @timelineToolStateClosed.
  ///
  /// In en, this message translates to:
  /// **'Closed'**
  String get timelineToolStateClosed;

  /// No description provided for @timelineToolStateFaulted.
  ///
  /// In en, this message translates to:
  /// **'Faulted'**
  String get timelineToolStateFaulted;

  /// No description provided for @timelineToolStateBudgetLimited.
  ///
  /// In en, this message translates to:
  /// **'Budget limit reached'**
  String get timelineToolStateBudgetLimited;

  /// No description provided for @timelineToolStateReady.
  ///
  /// In en, this message translates to:
  /// **'Ready'**
  String get timelineToolStateReady;

  /// No description provided for @timelineToolInputOpen.
  ///
  /// In en, this message translates to:
  /// **'Open'**
  String get timelineToolInputOpen;

  /// No description provided for @timelineToolInputClosing.
  ///
  /// In en, this message translates to:
  /// **'Closing'**
  String get timelineToolInputClosing;

  /// No description provided for @timelineToolInputClosed.
  ///
  /// In en, this message translates to:
  /// **'Closed'**
  String get timelineToolInputClosed;

  /// No description provided for @timelineToolInputComplete.
  ///
  /// In en, this message translates to:
  /// **'Fully accepted'**
  String get timelineToolInputComplete;

  /// No description provided for @timelineToolInputCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get timelineToolInputCancelled;

  /// No description provided for @timelineToolInputPartial.
  ///
  /// In en, this message translates to:
  /// **'Partially accepted'**
  String get timelineToolInputPartial;

  /// No description provided for @timelineToolInputFailed.
  ///
  /// In en, this message translates to:
  /// **'Acceptance failed'**
  String get timelineToolInputFailed;

  /// No description provided for @timelineToolPlanDrafting.
  ///
  /// In en, this message translates to:
  /// **'Drafting'**
  String get timelineToolPlanDrafting;

  /// No description provided for @timelineToolPlanAwaitingConfirmation.
  ///
  /// In en, this message translates to:
  /// **'Awaiting confirmation'**
  String get timelineToolPlanAwaitingConfirmation;

  /// No description provided for @timelineToolPlanRevisionRequested.
  ///
  /// In en, this message translates to:
  /// **'Revision requested'**
  String get timelineToolPlanRevisionRequested;

  /// No description provided for @timelineToolPlanApproved.
  ///
  /// In en, this message translates to:
  /// **'Approved'**
  String get timelineToolPlanApproved;

  /// No description provided for @timelineToolPlanSubmit.
  ///
  /// In en, this message translates to:
  /// **'Submit plan'**
  String get timelineToolPlanSubmit;

  /// No description provided for @timelineToolPlanApprove.
  ///
  /// In en, this message translates to:
  /// **'Approve plan'**
  String get timelineToolPlanApprove;

  /// No description provided for @timelineToolPlanRequestRevision.
  ///
  /// In en, this message translates to:
  /// **'Request revision'**
  String get timelineToolPlanRequestRevision;

  /// No description provided for @timelineToolPlanRestart.
  ///
  /// In en, this message translates to:
  /// **'Restart planning'**
  String get timelineToolPlanRestart;

  /// No description provided for @timelineToolWorkflowActive.
  ///
  /// In en, this message translates to:
  /// **'Active'**
  String get timelineToolWorkflowActive;

  /// No description provided for @timelineToolWorkflowTerminal.
  ///
  /// In en, this message translates to:
  /// **'Finished'**
  String get timelineToolWorkflowTerminal;

  /// No description provided for @timelineToolFileTypeFile.
  ///
  /// In en, this message translates to:
  /// **'File'**
  String get timelineToolFileTypeFile;

  /// No description provided for @timelineToolFileTypeDirectory.
  ///
  /// In en, this message translates to:
  /// **'Directory'**
  String get timelineToolFileTypeDirectory;

  /// No description provided for @timelineToolFileTypeOther.
  ///
  /// In en, this message translates to:
  /// **'Other'**
  String get timelineToolFileTypeOther;

  /// No description provided for @timelineToolNameExec.
  ///
  /// In en, this message translates to:
  /// **'Execute command'**
  String get timelineToolNameExec;

  /// No description provided for @timelineToolNameRunCode.
  ///
  /// In en, this message translates to:
  /// **'Run code'**
  String get timelineToolNameRunCode;

  /// No description provided for @timelineToolNameWriteStdin.
  ///
  /// In en, this message translates to:
  /// **'Write standard input'**
  String get timelineToolNameWriteStdin;

  /// No description provided for @timelineToolNameReadSessionNote.
  ///
  /// In en, this message translates to:
  /// **'Read session note'**
  String get timelineToolNameReadSessionNote;

  /// No description provided for @timelineToolNameSearchSessionNote.
  ///
  /// In en, this message translates to:
  /// **'Search session note'**
  String get timelineToolNameSearchSessionNote;

  /// No description provided for @timelineToolNameWriteSessionNote.
  ///
  /// In en, this message translates to:
  /// **'Write session note'**
  String get timelineToolNameWriteSessionNote;

  /// No description provided for @timelineToolNameApplySessionNotePatch.
  ///
  /// In en, this message translates to:
  /// **'Patch session note'**
  String get timelineToolNameApplySessionNotePatch;

  /// No description provided for @timelineToolNameStatPath.
  ///
  /// In en, this message translates to:
  /// **'Inspect file metadata'**
  String get timelineToolNameStatPath;

  /// No description provided for @timelineToolNameWriteFile.
  ///
  /// In en, this message translates to:
  /// **'Write file'**
  String get timelineToolNameWriteFile;

  /// No description provided for @timelineToolNameApplyPatch.
  ///
  /// In en, this message translates to:
  /// **'Apply patch'**
  String get timelineToolNameApplyPatch;

  /// No description provided for @timelineToolNameCreateDirectory.
  ///
  /// In en, this message translates to:
  /// **'Create directory'**
  String get timelineToolNameCreateDirectory;

  /// No description provided for @timelineToolNameDeletePath.
  ///
  /// In en, this message translates to:
  /// **'Delete path'**
  String get timelineToolNameDeletePath;

  /// No description provided for @timelineToolNameCopyPath.
  ///
  /// In en, this message translates to:
  /// **'Copy path'**
  String get timelineToolNameCopyPath;

  /// No description provided for @timelineToolNameMovePath.
  ///
  /// In en, this message translates to:
  /// **'Move path'**
  String get timelineToolNameMovePath;

  /// No description provided for @timelineToolNameSpawnAgent.
  ///
  /// In en, this message translates to:
  /// **'Delegate task'**
  String get timelineToolNameSpawnAgent;

  /// No description provided for @timelineToolNameSendMessage.
  ///
  /// In en, this message translates to:
  /// **'Send message'**
  String get timelineToolNameSendMessage;

  /// No description provided for @timelineToolNameWait.
  ///
  /// In en, this message translates to:
  /// **'Wait for tasks'**
  String get timelineToolNameWait;

  /// No description provided for @timelineToolNameSleep.
  ///
  /// In en, this message translates to:
  /// **'Wait for timer'**
  String get timelineToolNameSleep;

  /// No description provided for @timelineToolNameViewImage.
  ///
  /// In en, this message translates to:
  /// **'View image'**
  String get timelineToolNameViewImage;

  /// No description provided for @timelineToolNameShowFiles.
  ///
  /// In en, this message translates to:
  /// **'Show files'**
  String get timelineToolNameShowFiles;

  /// No description provided for @timelineToolNamePlanCurrent.
  ///
  /// In en, this message translates to:
  /// **'Read current plan'**
  String get timelineToolNamePlanCurrent;

  /// No description provided for @timelineToolNamePlanNext.
  ///
  /// In en, this message translates to:
  /// **'Read available plan operations'**
  String get timelineToolNamePlanNext;

  /// No description provided for @timelineToolNamePlanHistory.
  ///
  /// In en, this message translates to:
  /// **'Read plan history'**
  String get timelineToolNamePlanHistory;

  /// No description provided for @timelineToolNamePlanSubmit.
  ///
  /// In en, this message translates to:
  /// **'Submit plan'**
  String get timelineToolNamePlanSubmit;

  /// No description provided for @timelineToolNamePlanRestart.
  ///
  /// In en, this message translates to:
  /// **'Restart planning'**
  String get timelineToolNamePlanRestart;

  /// No description provided for @timelineToolNameWorkflowCurrent.
  ///
  /// In en, this message translates to:
  /// **'Read current workflow'**
  String get timelineToolNameWorkflowCurrent;

  /// No description provided for @timelineToolNameWorkflowNext.
  ///
  /// In en, this message translates to:
  /// **'Read next workflow stages'**
  String get timelineToolNameWorkflowNext;

  /// No description provided for @timelineToolNameWorkflowGraph.
  ///
  /// In en, this message translates to:
  /// **'Read workflow graph'**
  String get timelineToolNameWorkflowGraph;

  /// No description provided for @timelineToolNameWorkflowHistory.
  ///
  /// In en, this message translates to:
  /// **'Read workflow history'**
  String get timelineToolNameWorkflowHistory;

  /// No description provided for @timelineToolNameWorkflowTransition.
  ///
  /// In en, this message translates to:
  /// **'Advance workflow'**
  String get timelineToolNameWorkflowTransition;

  /// No description provided for @timelineToolNameWorkflowRestart.
  ///
  /// In en, this message translates to:
  /// **'Restart workflow'**
  String get timelineToolNameWorkflowRestart;

  /// No description provided for @timelineToolNameWebSearch.
  ///
  /// In en, this message translates to:
  /// **'Web query'**
  String get timelineToolNameWebSearch;

  /// No description provided for @timelineToolNameDeepseekWebSearch.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek web search'**
  String get timelineToolNameDeepseekWebSearch;

  /// No description provided for @timelineToolNameDeepseekWebFetch.
  ///
  /// In en, this message translates to:
  /// **'DeepSeek web fetch'**
  String get timelineToolNameDeepseekWebFetch;

  /// No description provided for @liveStatusConnectionDisconnected.
  ///
  /// In en, this message translates to:
  /// **'Live updates disconnected'**
  String get liveStatusConnectionDisconnected;

  /// No description provided for @liveStatusConnectionReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Reconnecting live updates'**
  String get liveStatusConnectionReconnecting;

  /// No description provided for @liveStatusModelReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Model disconnected, retrying ({attempt}/{max})'**
  String liveStatusModelReconnecting(int attempt, int max);

  /// No description provided for @timelineConnectionModelDisconnected.
  ///
  /// In en, this message translates to:
  /// **'Model connection disconnected'**
  String get timelineConnectionModelDisconnected;

  /// No description provided for @timelineConnectionModelReconnected.
  ///
  /// In en, this message translates to:
  /// **'Model connection reconnected'**
  String get timelineConnectionModelReconnected;

  /// No description provided for @timelineConnectionSshDisconnected.
  ///
  /// In en, this message translates to:
  /// **'SSH connection disconnected'**
  String get timelineConnectionSshDisconnected;

  /// No description provided for @timelineConnectionSshReconnected.
  ///
  /// In en, this message translates to:
  /// **'SSH connection reconnected'**
  String get timelineConnectionSshReconnected;

  /// No description provided for @timelineConnectionGenericDisconnected.
  ///
  /// In en, this message translates to:
  /// **'Connection disconnected'**
  String get timelineConnectionGenericDisconnected;

  /// No description provided for @timelineConnectionGenericReconnected.
  ///
  /// In en, this message translates to:
  /// **'Connection reconnected'**
  String get timelineConnectionGenericReconnected;

  /// No description provided for @liveStatusMembersUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Member view unavailable'**
  String get liveStatusMembersUnavailable;

  /// No description provided for @liveStatusMembersLoading.
  ///
  /// In en, this message translates to:
  /// **'Loading sealed members…'**
  String get liveStatusMembersLoading;

  /// No description provided for @liveStatusRetryAction.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get liveStatusRetryAction;

  /// No description provided for @liveStatusContentRangeWindow.
  ///
  /// In en, this message translates to:
  /// **'Bytes {start}–{end} / {total}'**
  String liveStatusContentRangeWindow(int start, int end, int total);

  /// No description provided for @liveStatusContentFirstSegment.
  ///
  /// In en, this message translates to:
  /// **'First chunk'**
  String get liveStatusContentFirstSegment;

  /// No description provided for @liveStatusContentNextSegment.
  ///
  /// In en, this message translates to:
  /// **'Next chunk'**
  String get liveStatusContentNextSegment;

  /// No description provided for @timelinePatchUnavailableHint.
  ///
  /// In en, this message translates to:
  /// **'Patch hunk unavailable: content is incomplete or cannot be parsed'**
  String get timelinePatchUnavailableHint;

  /// No description provided for @timelinePatchFileAdd.
  ///
  /// In en, this message translates to:
  /// **'Add'**
  String get timelinePatchFileAdd;

  /// No description provided for @timelinePatchFileUpdate.
  ///
  /// In en, this message translates to:
  /// **'Update'**
  String get timelinePatchFileUpdate;

  /// No description provided for @timelinePatchFileDelete.
  ///
  /// In en, this message translates to:
  /// **'Delete'**
  String get timelinePatchFileDelete;

  /// No description provided for @timelineToolCallFallback.
  ///
  /// In en, this message translates to:
  /// **'Tool call'**
  String get timelineToolCallFallback;

  /// No description provided for @timelineToolArgumentsIncompleteTitle.
  ///
  /// In en, this message translates to:
  /// **'Tool arguments incomplete'**
  String get timelineToolArgumentsIncompleteTitle;

  /// No description provided for @timelineToolArgumentsIncompleteDetail.
  ///
  /// In en, this message translates to:
  /// **'The argument window did not include the complete body'**
  String get timelineToolArgumentsIncompleteDetail;

  /// No description provided for @timelineToolIdentityMismatchTitle.
  ///
  /// In en, this message translates to:
  /// **'Tool identity mismatch'**
  String get timelineToolIdentityMismatchTitle;

  /// No description provided for @timelineToolIdentityMismatchDetail.
  ///
  /// In en, this message translates to:
  /// **'Declared call identity differs from completion payload'**
  String get timelineToolIdentityMismatchDetail;

  /// No description provided for @timelineToolMalformedLabel.
  ///
  /// In en, this message translates to:
  /// **'{name} · Malformed content'**
  String timelineToolMalformedLabel(String name);

  /// No description provided for @timelineToolDeferredLabel.
  ///
  /// In en, this message translates to:
  /// **'{name} · Body loaded on demand'**
  String timelineToolDeferredLabel(String name);

  /// No description provided for @timelineToolDeferredReason.
  ///
  /// In en, this message translates to:
  /// **'Arguments are loaded on demand; full content has not been retrieved yet'**
  String get timelineToolDeferredReason;

  /// No description provided for @timelineToolParseFailed.
  ///
  /// In en, this message translates to:
  /// **'Current tool content cannot be parsed: {reason}'**
  String timelineToolParseFailed(String reason);

  /// No description provided for @acpContextWindowTitle.
  ///
  /// In en, this message translates to:
  /// **'Context window'**
  String get acpContextWindowTitle;

  /// No description provided for @acpSnapshotLiveBadge.
  ///
  /// In en, this message translates to:
  /// **'Live'**
  String get acpSnapshotLiveBadge;

  /// No description provided for @acpSnapshotRetainedBadge.
  ///
  /// In en, this message translates to:
  /// **'Last snapshot'**
  String get acpSnapshotRetainedBadge;

  /// No description provided for @acpContextRemainingLabel.
  ///
  /// In en, this message translates to:
  /// **'{tokens} remaining'**
  String acpContextRemainingLabel(String tokens);

  /// No description provided for @acpContextOverCapacityLabel.
  ///
  /// In en, this message translates to:
  /// **'Over capacity by {tokens}'**
  String acpContextOverCapacityLabel(String tokens);

  /// No description provided for @acpContextNotReported.
  ///
  /// In en, this message translates to:
  /// **'Context usage not reported by agent'**
  String get acpContextNotReported;

  /// No description provided for @acpContextExactTokens.
  ///
  /// In en, this message translates to:
  /// **'{used} / {size} exact tokens'**
  String acpContextExactTokens(String used, String size);

  /// No description provided for @acpMetricCostTitle.
  ///
  /// In en, this message translates to:
  /// **'Session cost'**
  String get acpMetricCostTitle;

  /// No description provided for @acpMetricTurnsTitle.
  ///
  /// In en, this message translates to:
  /// **'Completed turns'**
  String get acpMetricTurnsTitle;

  /// No description provided for @acpMetricTurnsValue.
  ///
  /// In en, this message translates to:
  /// **'{count}'**
  String acpMetricTurnsValue(int count);

  /// No description provided for @acpDetailSessionSection.
  ///
  /// In en, this message translates to:
  /// **'Session & configuration'**
  String get acpDetailSessionSection;

  /// No description provided for @acpDetailLastStopReason.
  ///
  /// In en, this message translates to:
  /// **'Last finish'**
  String get acpDetailLastStopReason;

  /// No description provided for @acpDetailUpdatedAt.
  ///
  /// In en, this message translates to:
  /// **'Updated'**
  String get acpDetailUpdatedAt;

  /// No description provided for @acpDetailCapabilitiesSection.
  ///
  /// In en, this message translates to:
  /// **'Capabilities & identity'**
  String get acpDetailCapabilitiesSection;

  /// No description provided for @acpDetailSessionId.
  ///
  /// In en, this message translates to:
  /// **'Remote session'**
  String get acpDetailSessionId;

  /// No description provided for @acpSessionDetailTitle.
  ///
  /// In en, this message translates to:
  /// **'Session info'**
  String get acpSessionDetailTitle;

  /// No description provided for @accountsCategoryAll.
  ///
  /// In en, this message translates to:
  /// **'All'**
  String get accountsCategoryAll;

  /// No description provided for @accountsCategoryAcp.
  ///
  /// In en, this message translates to:
  /// **'ACP Agents'**
  String get accountsCategoryAcp;

  /// No description provided for @accountsCategoryNative.
  ///
  /// In en, this message translates to:
  /// **'API Accounts'**
  String get accountsCategoryNative;

  /// No description provided for @accountsUpgradableCount.
  ///
  /// In en, this message translates to:
  /// **'{count} update{count, plural, =1{} other{s}}'**
  String accountsUpgradableCount(int count);

  /// No description provided for @acpManagedBadge.
  ///
  /// In en, this message translates to:
  /// **'Managed'**
  String get acpManagedBadge;

  /// No description provided for @acpLocalBadge.
  ///
  /// In en, this message translates to:
  /// **'Local command'**
  String get acpLocalBadge;

  /// No description provided for @acpVersionTag.
  ///
  /// In en, this message translates to:
  /// **'v{version}'**
  String acpVersionTag(String version);

  /// No description provided for @acpUpgradeCheck.
  ///
  /// In en, this message translates to:
  /// **'Check for updates'**
  String get acpUpgradeCheck;

  /// No description provided for @acpUpgradeChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking for updates…'**
  String get acpUpgradeChecking;

  /// No description provided for @acpUpgradeUpToDate.
  ///
  /// In en, this message translates to:
  /// **'Up to date · v{version}'**
  String acpUpgradeUpToDate(String version);

  /// No description provided for @acpUpgradeAvailableTitle.
  ///
  /// In en, this message translates to:
  /// **'Update available'**
  String get acpUpgradeAvailableTitle;

  /// No description provided for @acpUpgradeAvailableVersions.
  ///
  /// In en, this message translates to:
  /// **'v{current} → v{latest}'**
  String acpUpgradeAvailableVersions(String current, String latest);

  /// No description provided for @acpUpgradeAction.
  ///
  /// In en, this message translates to:
  /// **'Upgrade to v{version}'**
  String acpUpgradeAction(String version);

  /// No description provided for @acpUpgradeActionGeneric.
  ///
  /// In en, this message translates to:
  /// **'Upgrade now'**
  String get acpUpgradeActionGeneric;

  /// No description provided for @acpUpgradeUpgrading.
  ///
  /// In en, this message translates to:
  /// **'Upgrading to v{version}'**
  String acpUpgradeUpgrading(String version);

  /// No description provided for @acpUpgradePendingSwitch.
  ///
  /// In en, this message translates to:
  /// **'Installed v{version}; will switch once active sessions end'**
  String acpUpgradePendingSwitch(String version);

  /// No description provided for @acpUpgradeIncompatibleMajor.
  ///
  /// In en, this message translates to:
  /// **'v{version} available (update anywork to support major v2)'**
  String acpUpgradeIncompatibleMajor(String version);

  /// No description provided for @acpUpgradeCheckFailed.
  ///
  /// In en, this message translates to:
  /// **'Update check failed. Try again.'**
  String get acpUpgradeCheckFailed;

  /// No description provided for @acpUpgradeRetryCheck.
  ///
  /// In en, this message translates to:
  /// **'Retry check'**
  String get acpUpgradeRetryCheck;

  /// No description provided for @acpManagedServerTitle.
  ///
  /// In en, this message translates to:
  /// **'Managed server & updates'**
  String get acpManagedServerTitle;

  /// No description provided for @timelineTurnFailed.
  ///
  /// In en, this message translates to:
  /// **'Turn failed'**
  String get timelineTurnFailed;

  /// No description provided for @timelineTurnCompleted.
  ///
  /// In en, this message translates to:
  /// **'Turn completed'**
  String get timelineTurnCompleted;

  /// No description provided for @timelineTurnBudgetLimited.
  ///
  /// In en, this message translates to:
  /// **'Turn reached budget limit'**
  String get timelineTurnBudgetLimited;

  /// No description provided for @timelineTurnOutcomeFallback.
  ///
  /// In en, this message translates to:
  /// **'Turn · {state}'**
  String timelineTurnOutcomeFallback(String state);

  /// No description provided for @timelineOutcomeNoMessage.
  ///
  /// In en, this message translates to:
  /// **'No error details were provided.'**
  String get timelineOutcomeNoMessage;

  /// No description provided for @timelineOutcomeTechnicalDetails.
  ///
  /// In en, this message translates to:
  /// **'Technical details'**
  String get timelineOutcomeTechnicalDetails;

  /// No description provided for @timelineOutcomeRawRecord.
  ///
  /// In en, this message translates to:
  /// **'Public raw record'**
  String get timelineOutcomeRawRecord;

  /// No description provided for @timelineOutcomeCopyMessage.
  ///
  /// In en, this message translates to:
  /// **'Copy error message'**
  String get timelineOutcomeCopyMessage;

  /// No description provided for @timelineOutcomeCopied.
  ///
  /// In en, this message translates to:
  /// **'Copied'**
  String get timelineOutcomeCopied;

  /// No description provided for @timelineOutcomeShowMore.
  ///
  /// In en, this message translates to:
  /// **'Show full message'**
  String get timelineOutcomeShowMore;

  /// No description provided for @timelineOutcomeShowLess.
  ///
  /// In en, this message translates to:
  /// **'Collapse'**
  String get timelineOutcomeShowLess;

  /// No description provided for @timelineFailureCategoryProvider.
  ///
  /// In en, this message translates to:
  /// **'Model provider'**
  String get timelineFailureCategoryProvider;

  /// No description provided for @timelineFailureCategoryProviderCapacity.
  ///
  /// In en, this message translates to:
  /// **'Provider capacity'**
  String get timelineFailureCategoryProviderCapacity;

  /// No description provided for @timelineFailureCategoryTool.
  ///
  /// In en, this message translates to:
  /// **'Tool execution'**
  String get timelineFailureCategoryTool;

  /// No description provided for @timelineFailureCategoryValidation.
  ///
  /// In en, this message translates to:
  /// **'Input validation'**
  String get timelineFailureCategoryValidation;

  /// No description provided for @timelineFailureCategoryProtocol.
  ///
  /// In en, this message translates to:
  /// **'Protocol'**
  String get timelineFailureCategoryProtocol;

  /// No description provided for @timelineFailureCategoryInternal.
  ///
  /// In en, this message translates to:
  /// **'Internal'**
  String get timelineFailureCategoryInternal;

  /// No description provided for @timelineProviderKindAuth.
  ///
  /// In en, this message translates to:
  /// **'Authentication'**
  String get timelineProviderKindAuth;

  /// No description provided for @timelineProviderKindAuthz.
  ///
  /// In en, this message translates to:
  /// **'Authorization'**
  String get timelineProviderKindAuthz;

  /// No description provided for @timelineProviderKindQuota.
  ///
  /// In en, this message translates to:
  /// **'Balance or quota exhausted'**
  String get timelineProviderKindQuota;

  /// No description provided for @timelineProviderKindRateLimit.
  ///
  /// In en, this message translates to:
  /// **'Temporary rate limit'**
  String get timelineProviderKindRateLimit;

  /// No description provided for @timelineProviderKindServiceBusy.
  ///
  /// In en, this message translates to:
  /// **'Service busy'**
  String get timelineProviderKindServiceBusy;

  /// No description provided for @timelineProviderKindContextLimit.
  ///
  /// In en, this message translates to:
  /// **'Context limit exceeded'**
  String get timelineProviderKindContextLimit;

  /// No description provided for @timelineProviderKindInvalidRequest.
  ///
  /// In en, this message translates to:
  /// **'Invalid request'**
  String get timelineProviderKindInvalidRequest;

  /// No description provided for @timelineProviderKindContentBlocked.
  ///
  /// In en, this message translates to:
  /// **'Content blocked'**
  String get timelineProviderKindContentBlocked;

  /// No description provided for @timelineProviderKindOutputLimit.
  ///
  /// In en, this message translates to:
  /// **'Output limit reached'**
  String get timelineProviderKindOutputLimit;

  /// No description provided for @timelineProviderKindTransport.
  ///
  /// In en, this message translates to:
  /// **'Network transport'**
  String get timelineProviderKindTransport;

  /// No description provided for @timelineProviderKindProtocol.
  ///
  /// In en, this message translates to:
  /// **'Response protocol'**
  String get timelineProviderKindProtocol;

  /// No description provided for @timelineRetryableHint.
  ///
  /// In en, this message translates to:
  /// **'May be eligible for retry'**
  String get timelineRetryableHint;

  /// No description provided for @timelineRetryAfterSeconds.
  ///
  /// In en, this message translates to:
  /// **'Provider suggests waiting {seconds}s'**
  String timelineRetryAfterSeconds(String seconds);

  /// No description provided for @timelineRetryPermanent.
  ///
  /// In en, this message translates to:
  /// **'Not auto-retried'**
  String get timelineRetryPermanent;

  /// No description provided for @timelineRetryWaitUnrepresentable.
  ///
  /// In en, this message translates to:
  /// **'Provider wait is beyond the supported range'**
  String get timelineRetryWaitUnrepresentable;

  /// No description provided for @timelineRecoveryRetryCount.
  ///
  /// In en, this message translates to:
  /// **'Retries used: {count} of {limit}'**
  String timelineRecoveryRetryCount(int count, int limit);

  /// No description provided for @timelineRecoveryRetryCountOnly.
  ///
  /// In en, this message translates to:
  /// **'Retries used: {count}'**
  String timelineRecoveryRetryCountOnly(int count);

  /// No description provided for @timelineRecoveryRetryLimit.
  ///
  /// In en, this message translates to:
  /// **'Retry limit: {limit}'**
  String timelineRecoveryRetryLimit(int limit);

  /// No description provided for @timelineRecoveryWaitMillis.
  ///
  /// In en, this message translates to:
  /// **'{millis} ms'**
  String timelineRecoveryWaitMillis(String millis);

  /// No description provided for @timelineRecoveryWaitSeconds.
  ///
  /// In en, this message translates to:
  /// **'{seconds} s'**
  String timelineRecoveryWaitSeconds(String seconds);

  /// No description provided for @timelineRecoveryScheduledWait.
  ///
  /// In en, this message translates to:
  /// **'Scheduled wait: {duration}'**
  String timelineRecoveryScheduledWait(String duration);

  /// No description provided for @timelineRecoveryAttempt.
  ///
  /// In en, this message translates to:
  /// **'Retry {count} of {limit}'**
  String timelineRecoveryAttempt(int count, int limit);

  /// No description provided for @timelineRecoveryRepairing.
  ///
  /// In en, this message translates to:
  /// **'Repairing the model request'**
  String get timelineRecoveryRepairing;

  /// No description provided for @timelineRecoveryWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting to retry the model request'**
  String get timelineRecoveryWaiting;

  /// No description provided for @timelineRecoveryRetrying.
  ///
  /// In en, this message translates to:
  /// **'Retrying the model request'**
  String get timelineRecoveryRetrying;

  /// No description provided for @timelineRecoveryRecovered.
  ///
  /// In en, this message translates to:
  /// **'Model request recovered'**
  String get timelineRecoveryRecovered;

  /// No description provided for @timelineRecoveryFailed.
  ///
  /// In en, this message translates to:
  /// **'Model request recovery stopped'**
  String get timelineRecoveryFailed;

  /// No description provided for @timelineRecoveryActionHttpFallback.
  ///
  /// In en, this message translates to:
  /// **'Switch to HTTP'**
  String get timelineRecoveryActionHttpFallback;

  /// No description provided for @timelineRecoveryActionRefreshAttachments.
  ///
  /// In en, this message translates to:
  /// **'Refresh attachments'**
  String get timelineRecoveryActionRefreshAttachments;

  /// No description provided for @timelineRecoveryActionFullContext.
  ///
  /// In en, this message translates to:
  /// **'Resend the full context'**
  String get timelineRecoveryActionFullContext;

  /// No description provided for @timelineRecoveryStopBudgetExhausted.
  ///
  /// In en, this message translates to:
  /// **'Automatic recovery stopped after reaching the retry limit.'**
  String get timelineRecoveryStopBudgetExhausted;

  /// No description provided for @timelineRecoveryStopSideEffects.
  ///
  /// In en, this message translates to:
  /// **'Automatic recovery stopped because retrying could repeat an external action.'**
  String get timelineRecoveryStopSideEffects;

  /// No description provided for @timelineRecoveryStopSaveFailed.
  ///
  /// In en, this message translates to:
  /// **'Automatic recovery stopped because the recovery state could not be saved.'**
  String get timelineRecoveryStopSaveFailed;

  /// No description provided for @timelineRecoveryStopRepairFailed.
  ///
  /// In en, this message translates to:
  /// **'Automatic recovery stopped because the repair failed.'**
  String get timelineRecoveryStopRepairFailed;

  /// No description provided for @timelineRecoveryStopWaitUnrepresentable.
  ///
  /// In en, this message translates to:
  /// **'Automatic recovery stopped because the required wait is too long to schedule safely.'**
  String get timelineRecoveryStopWaitUnrepresentable;

  /// No description provided for @timelineRecoveryStopContextCompactionRequired.
  ///
  /// In en, this message translates to:
  /// **'The input needs to be compacted before execution can continue.'**
  String get timelineRecoveryStopContextCompactionRequired;

  /// No description provided for @timelineRecoveryStopPermanentFailure.
  ///
  /// In en, this message translates to:
  /// **'This failure cannot be recovered automatically.'**
  String get timelineRecoveryStopPermanentFailure;

  /// No description provided for @timelineRecoveryStopCancelled.
  ///
  /// In en, this message translates to:
  /// **'Automatic recovery was cancelled.'**
  String get timelineRecoveryStopCancelled;

  /// No description provided for @timelineDetailErrorType.
  ///
  /// In en, this message translates to:
  /// **'Provider error type'**
  String get timelineDetailErrorType;

  /// No description provided for @timelineDetailRequestId.
  ///
  /// In en, this message translates to:
  /// **'Provider request ID'**
  String get timelineDetailRequestId;

  /// No description provided for @timelineDetailFailureStage.
  ///
  /// In en, this message translates to:
  /// **'Failure stage'**
  String get timelineDetailFailureStage;

  /// No description provided for @timelineFailureStageUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown stage'**
  String get timelineFailureStageUnknown;

  /// No description provided for @timelineFailureStageRequest.
  ///
  /// In en, this message translates to:
  /// **'Request'**
  String get timelineFailureStageRequest;

  /// No description provided for @timelineFailureStageHandshake.
  ///
  /// In en, this message translates to:
  /// **'Connection handshake'**
  String get timelineFailureStageHandshake;

  /// No description provided for @timelineFailureStageStream.
  ///
  /// In en, this message translates to:
  /// **'Response stream'**
  String get timelineFailureStageStream;

  /// No description provided for @timelineFailureStageAttachment.
  ///
  /// In en, this message translates to:
  /// **'Attachment handling'**
  String get timelineFailureStageAttachment;

  /// No description provided for @timelineDetailRecoveryAction.
  ///
  /// In en, this message translates to:
  /// **'Last recovery action'**
  String get timelineDetailRecoveryAction;

  /// No description provided for @timelineDetailLastRecoveryWait.
  ///
  /// In en, this message translates to:
  /// **'Last scheduled wait'**
  String get timelineDetailLastRecoveryWait;

  /// No description provided for @timelineDetailRecoveryError.
  ///
  /// In en, this message translates to:
  /// **'Recovery error'**
  String get timelineDetailRecoveryError;

  /// No description provided for @timelineBudgetLimitModelStep.
  ///
  /// In en, this message translates to:
  /// **'Model steps'**
  String get timelineBudgetLimitModelStep;

  /// No description provided for @timelineBudgetLimitToolCall.
  ///
  /// In en, this message translates to:
  /// **'Tool calls'**
  String get timelineBudgetLimitToolCall;

  /// No description provided for @timelineBudgetLimitWait.
  ///
  /// In en, this message translates to:
  /// **'Wait steps'**
  String get timelineBudgetLimitWait;

  /// No description provided for @timelineBudgetLimitWallClock.
  ///
  /// In en, this message translates to:
  /// **'Wall-clock duration'**
  String get timelineBudgetLimitWallClock;

  /// No description provided for @timelineBudgetLimitAgentCount.
  ///
  /// In en, this message translates to:
  /// **'Subagent count'**
  String get timelineBudgetLimitAgentCount;

  /// No description provided for @timelineBudgetLimitAgentDepth.
  ///
  /// In en, this message translates to:
  /// **'Subagent depth'**
  String get timelineBudgetLimitAgentDepth;

  /// No description provided for @timelineBudgetLimitFinalization.
  ///
  /// In en, this message translates to:
  /// **'Finalization'**
  String get timelineBudgetLimitFinalization;

  /// No description provided for @timelineBudgetLimitMessage.
  ///
  /// In en, this message translates to:
  /// **'Execution stopped after reaching the {limit} limit.'**
  String timelineBudgetLimitMessage(String limit);

  /// No description provided for @timelineBudgetUsageModelSteps.
  ///
  /// In en, this message translates to:
  /// **'Steps {count}'**
  String timelineBudgetUsageModelSteps(int count);

  /// No description provided for @timelineBudgetUsageToolCalls.
  ///
  /// In en, this message translates to:
  /// **'Tools {count}'**
  String timelineBudgetUsageToolCalls(int count);

  /// No description provided for @timelineBudgetUsageWaitCalls.
  ///
  /// In en, this message translates to:
  /// **'Waits {count}'**
  String timelineBudgetUsageWaitCalls(int count);

  /// No description provided for @timelineBudgetRolloverSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Context compacted'**
  String get timelineBudgetRolloverSucceeded;

  /// No description provided for @timelineBudgetRolloverFailed.
  ///
  /// In en, this message translates to:
  /// **'Context compaction failed: {error}'**
  String timelineBudgetRolloverFailed(String error);

  /// No description provided for @timelineDetailCategory.
  ///
  /// In en, this message translates to:
  /// **'Source'**
  String get timelineDetailCategory;

  /// No description provided for @timelineDetailProviderKind.
  ///
  /// In en, this message translates to:
  /// **'Failure type'**
  String get timelineDetailProviderKind;

  /// No description provided for @timelineDetailCode.
  ///
  /// In en, this message translates to:
  /// **'Error code'**
  String get timelineDetailCode;

  /// No description provided for @timelineDetailHttpStatus.
  ///
  /// In en, this message translates to:
  /// **'HTTP status'**
  String get timelineDetailHttpStatus;

  /// No description provided for @timelineDetailRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry hint'**
  String get timelineDetailRetry;

  /// No description provided for @timelineDetailDuration.
  ///
  /// In en, this message translates to:
  /// **'Duration'**
  String get timelineDetailDuration;

  /// No description provided for @timelineDetailBudgetKind.
  ///
  /// In en, this message translates to:
  /// **'Limit reached'**
  String get timelineDetailBudgetKind;

  /// No description provided for @timelineDetailRollover.
  ///
  /// In en, this message translates to:
  /// **'Context rollover'**
  String get timelineDetailRollover;

  /// No description provided for @timelineOutcomeStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed'**
  String get timelineOutcomeStatusFailed;

  /// No description provided for @timelineOutcomeStatusDenied.
  ///
  /// In en, this message translates to:
  /// **'Denied'**
  String get timelineOutcomeStatusDenied;

  /// No description provided for @timelineOutcomeStatusCancelled.
  ///
  /// In en, this message translates to:
  /// **'Cancelled'**
  String get timelineOutcomeStatusCancelled;

  /// No description provided for @timelineOutcomeStatusCompleted.
  ///
  /// In en, this message translates to:
  /// **'Completed'**
  String get timelineOutcomeStatusCompleted;

  /// No description provided for @timelineOutcomeStatusSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Succeeded'**
  String get timelineOutcomeStatusSucceeded;

  /// No description provided for @modeSelectorAddMode.
  ///
  /// In en, this message translates to:
  /// **'Add mode'**
  String get modeSelectorAddMode;

  /// No description provided for @workflowGraphPanelTitle.
  ///
  /// In en, this message translates to:
  /// **'Workflow graph'**
  String get workflowGraphPanelTitle;

  /// No description provided for @workflowGraphPanelCloseTooltip.
  ///
  /// In en, this message translates to:
  /// **'Close workflow graph'**
  String get workflowGraphPanelCloseTooltip;

  /// No description provided for @workflowGraphPanelEmpty.
  ///
  /// In en, this message translates to:
  /// **'No workflow state yet'**
  String get workflowGraphPanelEmpty;

  /// No description provided for @workflowGraphPanelLoadFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to load workflow graph'**
  String get workflowGraphPanelLoadFailed;

  /// No description provided for @workflowGraphPanelRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get workflowGraphPanelRetry;

  /// No description provided for @workflowGraphStateCurrent.
  ///
  /// In en, this message translates to:
  /// **'Current'**
  String get workflowGraphStateCurrent;

  /// No description provided for @workflowGraphStateVisited.
  ///
  /// In en, this message translates to:
  /// **'Visited'**
  String get workflowGraphStateVisited;

  /// No description provided for @workflowGraphStateNext.
  ///
  /// In en, this message translates to:
  /// **'Next'**
  String get workflowGraphStateNext;

  /// No description provided for @workflowGraphStateRework.
  ///
  /// In en, this message translates to:
  /// **'Rework'**
  String get workflowGraphStateRework;

  /// No description provided for @workflowGraphStateForced.
  ///
  /// In en, this message translates to:
  /// **'Forced'**
  String get workflowGraphStateForced;

  /// No description provided for @workflowGraphStateFinal.
  ///
  /// In en, this message translates to:
  /// **'Final'**
  String get workflowGraphStateFinal;

  /// No description provided for @workflowGraphFocusCurrent.
  ///
  /// In en, this message translates to:
  /// **'Center on current stage'**
  String get workflowGraphFocusCurrent;

  /// No description provided for @workflowGraphShowAllEdges.
  ///
  /// In en, this message translates to:
  /// **'Show all paths'**
  String get workflowGraphShowAllEdges;

  /// No description provided for @workflowGraphFocusKeyEdges.
  ///
  /// In en, this message translates to:
  /// **'Focus key paths'**
  String get workflowGraphFocusKeyEdges;

  /// No description provided for @workflowGraphNextRoutesTitle.
  ///
  /// In en, this message translates to:
  /// **'Available routes'**
  String get workflowGraphNextRoutesTitle;

  /// No description provided for @workflowGraphRouteKindForward.
  ///
  /// In en, this message translates to:
  /// **'Forward'**
  String get workflowGraphRouteKindForward;

  /// No description provided for @workflowGraphRouteKindRework.
  ///
  /// In en, this message translates to:
  /// **'Rework'**
  String get workflowGraphRouteKindRework;

  /// No description provided for @workflowGraphRouteKindAbort.
  ///
  /// In en, this message translates to:
  /// **'Stop'**
  String get workflowGraphRouteKindAbort;

  /// No description provided for @workflowGraphTransitionCondition.
  ///
  /// In en, this message translates to:
  /// **'Condition'**
  String get workflowGraphTransitionCondition;

  /// No description provided for @timelineToolNamePlanTransition.
  ///
  /// In en, this message translates to:
  /// **'Plan transition'**
  String get timelineToolNamePlanTransition;

  /// No description provided for @timelineToolDetailForceTransition.
  ///
  /// In en, this message translates to:
  /// **'Forced'**
  String get timelineToolDetailForceTransition;

  /// No description provided for @accountsGeminiModeAiStudio.
  ///
  /// In en, this message translates to:
  /// **'AI Studio'**
  String get accountsGeminiModeAiStudio;

  /// No description provided for @accountsGeminiModeVertexAi.
  ///
  /// In en, this message translates to:
  /// **'Vertex AI'**
  String get accountsGeminiModeVertexAi;

  /// No description provided for @accountsGeminiModeCustom.
  ///
  /// In en, this message translates to:
  /// **'Custom endpoint'**
  String get accountsGeminiModeCustom;

  /// No description provided for @accountsGeminiHintAiStudio.
  ///
  /// In en, this message translates to:
  /// **'Access the Gemini API with a Google AI Studio API key (x-goog-api-key), including online model listing.'**
  String get accountsGeminiHintAiStudio;

  /// No description provided for @accountsGeminiHintVertexAi.
  ///
  /// In en, this message translates to:
  /// **'Access Gemini models with a Vertex AI API key (x-goog-api-key). The global endpoint is recommended.'**
  String get accountsGeminiHintVertexAi;

  /// No description provided for @accountsGeminiHintCustom.
  ///
  /// In en, this message translates to:
  /// **'Connect to a custom Gemini API (generateContent) endpoint using x-goog-api-key authentication.'**
  String get accountsGeminiHintCustom;

  /// No description provided for @accountsGeminiBadgeHeader.
  ///
  /// In en, this message translates to:
  /// **'x-goog-api-key'**
  String get accountsGeminiBadgeHeader;

  /// No description provided for @accountsGeminiBadgeMultimodal.
  ///
  /// In en, this message translates to:
  /// **'Multimodal'**
  String get accountsGeminiBadgeMultimodal;

  /// No description provided for @accountsGeminiBadgeDiscovery.
  ///
  /// In en, this message translates to:
  /// **'Online catalog'**
  String get accountsGeminiBadgeDiscovery;

  /// No description provided for @accountsGeminiBadgeBundledCatalog.
  ///
  /// In en, this message translates to:
  /// **'Built-in catalog'**
  String get accountsGeminiBadgeBundledCatalog;

  /// No description provided for @accountsGeminiEndpointPresetsLabel.
  ///
  /// In en, this message translates to:
  /// **'Endpoints'**
  String get accountsGeminiEndpointPresetsLabel;

  /// No description provided for @accountsGeminiPresetGlobal.
  ///
  /// In en, this message translates to:
  /// **'global (Recommended)'**
  String get accountsGeminiPresetGlobal;

  /// No description provided for @accountsGeminiPresetAiStudioOfficial.
  ///
  /// In en, this message translates to:
  /// **'Gemini API (v1beta)'**
  String get accountsGeminiPresetAiStudioOfficial;

  /// No description provided for @accountsGeminiCredentialLabelVertex.
  ///
  /// In en, this message translates to:
  /// **'Vertex AI API key'**
  String get accountsGeminiCredentialLabelVertex;

  /// No description provided for @accountsGeminiCredentialLabelAiStudio.
  ///
  /// In en, this message translates to:
  /// **'Gemini API key'**
  String get accountsGeminiCredentialLabelAiStudio;

  /// No description provided for @timelineDiffStatLabel.
  ///
  /// In en, this message translates to:
  /// **'{additions} additions, {deletions} deletions'**
  String timelineDiffStatLabel(int additions, int deletions);

  /// No description provided for @timelinePatchCopyPath.
  ///
  /// In en, this message translates to:
  /// **'Copy path'**
  String get timelinePatchCopyPath;

  /// No description provided for @acpCopyMessage.
  ///
  /// In en, this message translates to:
  /// **'Copy message'**
  String get acpCopyMessage;

  /// No description provided for @acpPlanCompletedHeadline.
  ///
  /// In en, this message translates to:
  /// **'Execution plan completed'**
  String get acpPlanCompletedHeadline;

  /// No description provided for @acpSlashMenuLabel.
  ///
  /// In en, this message translates to:
  /// **'Slash commands'**
  String get acpSlashMenuLabel;

  /// No description provided for @acpSlashMenuNoMatches.
  ///
  /// In en, this message translates to:
  /// **'No matching commands'**
  String get acpSlashMenuNoMatches;

  /// No description provided for @acpHistorySearchHint.
  ///
  /// In en, this message translates to:
  /// **'Search title, path, or session ID'**
  String get acpHistorySearchHint;

  /// No description provided for @acpHistorySearchCount.
  ///
  /// In en, this message translates to:
  /// **'{matched} of {total}'**
  String acpHistorySearchCount(int matched, int total);

  /// No description provided for @acpHistorySearchEmpty.
  ///
  /// In en, this message translates to:
  /// **'No matching external sessions'**
  String get acpHistorySearchEmpty;

  /// No description provided for @rightSidebarCollapse.
  ///
  /// In en, this message translates to:
  /// **'Collapse right sidebar'**
  String get rightSidebarCollapse;

  /// No description provided for @rightSidebarExpand.
  ///
  /// In en, this message translates to:
  /// **'Expand right sidebar'**
  String get rightSidebarExpand;

  /// No description provided for @rightSidebarResize.
  ///
  /// In en, this message translates to:
  /// **'Resize right sidebar; drag or double-tap to reset'**
  String get rightSidebarResize;

  /// No description provided for @rightSidebarTabWorkflow.
  ///
  /// In en, this message translates to:
  /// **'Workflow'**
  String get rightSidebarTabWorkflow;

  /// No description provided for @rightSidebarTabPlan.
  ///
  /// In en, this message translates to:
  /// **'Plan'**
  String get rightSidebarTabPlan;

  /// No description provided for @rightSidebarTabPlanHistory.
  ///
  /// In en, this message translates to:
  /// **'Plan history'**
  String get rightSidebarTabPlanHistory;

  /// No description provided for @rightSidebarTabTodo.
  ///
  /// In en, this message translates to:
  /// **'Todo'**
  String get rightSidebarTabTodo;

  /// No description provided for @rightSidebarTabSteps.
  ///
  /// In en, this message translates to:
  /// **'Steps'**
  String get rightSidebarTabSteps;

  /// No description provided for @rightSidebarCloseFile.
  ///
  /// In en, this message translates to:
  /// **'Close file'**
  String get rightSidebarCloseFile;

  /// No description provided for @rightSidebarClosePlanHistory.
  ///
  /// In en, this message translates to:
  /// **'Close plan history'**
  String get rightSidebarClosePlanHistory;

  /// No description provided for @fileReadingFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to read file: {error}'**
  String fileReadingFailed(String error);

  /// No description provided for @fileReadingExpired.
  ///
  /// In en, this message translates to:
  /// **'File reading session expired'**
  String get fileReadingExpired;

  /// No description provided for @fileReadingClosed.
  ///
  /// In en, this message translates to:
  /// **'File reading closed or switched'**
  String get fileReadingClosed;

  /// No description provided for @openMarkdownInSidebar.
  ///
  /// In en, this message translates to:
  /// **'Read in right sidebar'**
  String get openMarkdownInSidebar;

  /// No description provided for @acpStepsStatusTooltip.
  ///
  /// In en, this message translates to:
  /// **'Execution steps {completed}/{total}'**
  String acpStepsStatusTooltip(int completed, int total);

  /// No description provided for @conversationActivityReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Reconnecting'**
  String get conversationActivityReconnecting;

  /// No description provided for @conversationActivityReconnectingMeta.
  ///
  /// In en, this message translates to:
  /// **'Attempt {attempt}/{maxAttempts}'**
  String conversationActivityReconnectingMeta(int attempt, int maxAttempts);

  /// No description provided for @conversationActivityReconnectingAttemptMeta.
  ///
  /// In en, this message translates to:
  /// **'Attempt {attempt}'**
  String conversationActivityReconnectingAttemptMeta(int attempt);

  /// No description provided for @conversationActivityAttentionDefault.
  ///
  /// In en, this message translates to:
  /// **'Action required'**
  String get conversationActivityAttentionDefault;

  /// No description provided for @conversationActivityWaitingChild.
  ///
  /// In en, this message translates to:
  /// **'Subagent waiting'**
  String get conversationActivityWaitingChild;

  /// No description provided for @liveWorkKindThinking.
  ///
  /// In en, this message translates to:
  /// **'Thinking'**
  String get liveWorkKindThinking;

  /// No description provided for @liveWorkKindRead.
  ///
  /// In en, this message translates to:
  /// **'Read'**
  String get liveWorkKindRead;

  /// No description provided for @liveWorkKindEdit.
  ///
  /// In en, this message translates to:
  /// **'Edit'**
  String get liveWorkKindEdit;

  /// No description provided for @liveWorkKindSearch.
  ///
  /// In en, this message translates to:
  /// **'Search'**
  String get liveWorkKindSearch;

  /// No description provided for @liveWorkKindExec.
  ///
  /// In en, this message translates to:
  /// **'Run'**
  String get liveWorkKindExec;

  /// No description provided for @liveWorkKindWait.
  ///
  /// In en, this message translates to:
  /// **'Wait'**
  String get liveWorkKindWait;

  /// No description provided for @liveWorkKindAgent.
  ///
  /// In en, this message translates to:
  /// **'Agent'**
  String get liveWorkKindAgent;

  /// No description provided for @liveWorkKindTool.
  ///
  /// In en, this message translates to:
  /// **'Tool'**
  String get liveWorkKindTool;

  /// No description provided for @timelineToolNameReadAgentSession.
  ///
  /// In en, this message translates to:
  /// **'Read agent session'**
  String get timelineToolNameReadAgentSession;

  /// No description provided for @timelineToolNameEvaluateAgent.
  ///
  /// In en, this message translates to:
  /// **'Evaluate subagent'**
  String get timelineToolNameEvaluateAgent;

  /// No description provided for @timelineToolNameListAgents.
  ///
  /// In en, this message translates to:
  /// **'List subagents'**
  String get timelineToolNameListAgents;

  /// No description provided for @timelineToolNameInterruptAgent.
  ///
  /// In en, this message translates to:
  /// **'Interrupt subagent'**
  String get timelineToolNameInterruptAgent;

  /// No description provided for @timelineToolNameCloseAgent.
  ///
  /// In en, this message translates to:
  /// **'Close subagent'**
  String get timelineToolNameCloseAgent;

  /// No description provided for @timelineToolNameWaitAgent.
  ///
  /// In en, this message translates to:
  /// **'Wait for subagent'**
  String get timelineToolNameWaitAgent;

  /// No description provided for @timelineToolReadAgentSessionRunning.
  ///
  /// In en, this message translates to:
  /// **'Reading session'**
  String get timelineToolReadAgentSessionRunning;

  /// No description provided for @timelineToolReadAgentSessionSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Read session'**
  String get timelineToolReadAgentSessionSucceeded;

  /// No description provided for @timelineToolReadAgentSessionFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to read session'**
  String get timelineToolReadAgentSessionFailed;

  /// No description provided for @timelineToolEvaluateAgentRunning.
  ///
  /// In en, this message translates to:
  /// **'Evaluating subagent'**
  String get timelineToolEvaluateAgentRunning;

  /// No description provided for @timelineToolEvaluateAgentSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Evaluated subagent'**
  String get timelineToolEvaluateAgentSucceeded;

  /// No description provided for @timelineToolEvaluateAgentFailed.
  ///
  /// In en, this message translates to:
  /// **'Subagent evaluation failed'**
  String get timelineToolEvaluateAgentFailed;

  /// No description provided for @timelineToolListAgentsRunning.
  ///
  /// In en, this message translates to:
  /// **'Listing subagents'**
  String get timelineToolListAgentsRunning;

  /// No description provided for @timelineToolListAgentsSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Listed subagents'**
  String get timelineToolListAgentsSucceeded;

  /// No description provided for @timelineToolListAgentsFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to list subagents'**
  String get timelineToolListAgentsFailed;

  /// No description provided for @timelineToolInterruptAgentRunning.
  ///
  /// In en, this message translates to:
  /// **'Interrupting subagent'**
  String get timelineToolInterruptAgentRunning;

  /// No description provided for @timelineToolInterruptAgentSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Interrupted subagent'**
  String get timelineToolInterruptAgentSucceeded;

  /// No description provided for @timelineToolInterruptAgentFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to interrupt subagent'**
  String get timelineToolInterruptAgentFailed;

  /// No description provided for @timelineToolCloseAgentRunning.
  ///
  /// In en, this message translates to:
  /// **'Closing subagent'**
  String get timelineToolCloseAgentRunning;

  /// No description provided for @timelineToolCloseAgentSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Closed subagent'**
  String get timelineToolCloseAgentSucceeded;

  /// No description provided for @timelineToolCloseAgentFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to close subagent'**
  String get timelineToolCloseAgentFailed;

  /// No description provided for @timelineToolWaitAgentRunning.
  ///
  /// In en, this message translates to:
  /// **'Waiting for subagent'**
  String get timelineToolWaitAgentRunning;

  /// No description provided for @timelineToolWaitAgentSucceeded.
  ///
  /// In en, this message translates to:
  /// **'Received subagent report'**
  String get timelineToolWaitAgentSucceeded;

  /// No description provided for @timelineToolWaitAgentFailed.
  ///
  /// In en, this message translates to:
  /// **'Failed to wait for subagent'**
  String get timelineToolWaitAgentFailed;

  /// No description provided for @timelineToolDetailTarget.
  ///
  /// In en, this message translates to:
  /// **'Target'**
  String get timelineToolDetailTarget;

  /// No description provided for @timelineToolDetailAgent.
  ///
  /// In en, this message translates to:
  /// **'Agent'**
  String get timelineToolDetailAgent;

  /// No description provided for @timelineToolDetailRole.
  ///
  /// In en, this message translates to:
  /// **'Role'**
  String get timelineToolDetailRole;

  /// No description provided for @timelineToolDetailRating.
  ///
  /// In en, this message translates to:
  /// **'Rating'**
  String get timelineToolDetailRating;

  /// No description provided for @timelineToolDetailComment.
  ///
  /// In en, this message translates to:
  /// **'Comment'**
  String get timelineToolDetailComment;

  /// No description provided for @timelineToolDetailCursor.
  ///
  /// In en, this message translates to:
  /// **'Cursor'**
  String get timelineToolDetailCursor;

  /// No description provided for @timelineToolDetailCount.
  ///
  /// In en, this message translates to:
  /// **'Count'**
  String get timelineToolDetailCount;

  /// No description provided for @timelineToolBackgroundStarted.
  ///
  /// In en, this message translates to:
  /// **'{name} moved to background'**
  String timelineToolBackgroundStarted(String name);

  /// No description provided for @timelineToolBackgrounded.
  ///
  /// In en, this message translates to:
  /// **'{name} running in background'**
  String timelineToolBackgrounded(String name);

  /// No description provided for @timelineToolWaiting.
  ///
  /// In en, this message translates to:
  /// **'{name} waiting'**
  String timelineToolWaiting(String name);

  /// No description provided for @timelineToolStateBackgroundStarted.
  ///
  /// In en, this message translates to:
  /// **'Moved to background'**
  String get timelineToolStateBackgroundStarted;

  /// No description provided for @timelineToolStateBackgrounded.
  ///
  /// In en, this message translates to:
  /// **'Backgrounded'**
  String get timelineToolStateBackgrounded;

  /// No description provided for @timelineToolStateWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting'**
  String get timelineToolStateWaiting;

  /// No description provided for @workGroupAgentRole.
  ///
  /// In en, this message translates to:
  /// **'Role'**
  String get workGroupAgentRole;

  /// No description provided for @workGroupAgentTask.
  ///
  /// In en, this message translates to:
  /// **'Task'**
  String get workGroupAgentTask;

  /// No description provided for @workGroupAgentStatus.
  ///
  /// In en, this message translates to:
  /// **'Status'**
  String get workGroupAgentStatus;

  /// No description provided for @workGroupAgentRunning.
  ///
  /// In en, this message translates to:
  /// **'Subagent running · {name}'**
  String workGroupAgentRunning(String name);

  /// No description provided for @workGroupAgentCompleted.
  ///
  /// In en, this message translates to:
  /// **'Subagent completed · {name}'**
  String workGroupAgentCompleted(String name);

  /// No description provided for @workGroupAgentFailed.
  ///
  /// In en, this message translates to:
  /// **'Subagent failed · {name}'**
  String workGroupAgentFailed(String name);

  /// No description provided for @workGroupAgentCancelled.
  ///
  /// In en, this message translates to:
  /// **'Subagent cancelled · {name}'**
  String workGroupAgentCancelled(String name);

  /// No description provided for @workGroupFileChangeTitle.
  ///
  /// In en, this message translates to:
  /// **'File change'**
  String get workGroupFileChangeTitle;

  /// No description provided for @workGroupFileChanged.
  ///
  /// In en, this message translates to:
  /// **'Changed file · {path}'**
  String workGroupFileChanged(String path);

  /// No description provided for @workGroupSkillTitle.
  ///
  /// In en, this message translates to:
  /// **'Skill'**
  String get workGroupSkillTitle;

  /// No description provided for @workGroupSkillActivated.
  ///
  /// In en, this message translates to:
  /// **'Activated skill · {name}'**
  String workGroupSkillActivated(String name);

  /// No description provided for @statisticsAllSources.
  ///
  /// In en, this message translates to:
  /// **'All sources'**
  String get statisticsAllSources;

  /// No description provided for @statisticsAllEvidence.
  ///
  /// In en, this message translates to:
  /// **'All evidence'**
  String get statisticsAllEvidence;

  /// No description provided for @statisticsAllAccounts.
  ///
  /// In en, this message translates to:
  /// **'All accounts'**
  String get statisticsAllAccounts;

  /// No description provided for @statisticsAllAgents.
  ///
  /// In en, this message translates to:
  /// **'All agents'**
  String get statisticsAllAgents;

  /// No description provided for @statisticsUnitAcpPromptCalls.
  ///
  /// In en, this message translates to:
  /// **'ACP prompt · {count, plural, one{1 call} other{{count} calls}}'**
  String statisticsUnitAcpPromptCalls(int count);

  /// No description provided for @statisticsSource.
  ///
  /// In en, this message translates to:
  /// **'Source'**
  String get statisticsSource;

  /// No description provided for @statisticsEvidence.
  ///
  /// In en, this message translates to:
  /// **'Evidence'**
  String get statisticsEvidence;

  /// No description provided for @statisticsUnit.
  ///
  /// In en, this message translates to:
  /// **'Unit'**
  String get statisticsUnit;

  /// No description provided for @statisticsSourceNativeApi.
  ///
  /// In en, this message translates to:
  /// **'Native API'**
  String get statisticsSourceNativeApi;

  /// No description provided for @statisticsSourceAcpProtocol.
  ///
  /// In en, this message translates to:
  /// **'ACP protocol'**
  String get statisticsSourceAcpProtocol;

  /// No description provided for @statisticsSourceAgyLog.
  ///
  /// In en, this message translates to:
  /// **'AGY log'**
  String get statisticsSourceAgyLog;

  /// No description provided for @statisticsEvidenceMeasured.
  ///
  /// In en, this message translates to:
  /// **'Measured'**
  String get statisticsEvidenceMeasured;

  /// No description provided for @statisticsEvidenceEstimated.
  ///
  /// In en, this message translates to:
  /// **'Estimated'**
  String get statisticsEvidenceEstimated;

  /// No description provided for @statisticsUnitApiAttempt.
  ///
  /// In en, this message translates to:
  /// **'API attempt'**
  String get statisticsUnitApiAttempt;

  /// No description provided for @statisticsUnitAcpPrompt.
  ///
  /// In en, this message translates to:
  /// **'ACP prompt'**
  String get statisticsUnitAcpPrompt;

  /// No description provided for @statisticsUnitAcpGeneration.
  ///
  /// In en, this message translates to:
  /// **'ACP generation'**
  String get statisticsUnitAcpGeneration;

  /// No description provided for @statisticsUnitAcpGenerationCalls.
  ///
  /// In en, this message translates to:
  /// **'ACP generation · {count, plural, one{1 call} other{{count} calls}}'**
  String statisticsUnitAcpGenerationCalls(int count);

  /// No description provided for @composerCancelPreparation.
  ///
  /// In en, this message translates to:
  /// **'Cancel preparation'**
  String get composerCancelPreparation;

  /// No description provided for @attachmentSnapshot.
  ///
  /// In en, this message translates to:
  /// **'Snapshot'**
  String get attachmentSnapshot;

  /// No description provided for @attachmentLocation.
  ///
  /// In en, this message translates to:
  /// **'Location'**
  String get attachmentLocation;

  /// No description provided for @attachmentLocationUnavailable.
  ///
  /// In en, this message translates to:
  /// **'No accessible path is available'**
  String get attachmentLocationUnavailable;

  /// No description provided for @attachmentLocate.
  ///
  /// In en, this message translates to:
  /// **'Show file location'**
  String get attachmentLocate;

  /// No description provided for @attachmentAwaitingReceipt.
  ///
  /// In en, this message translates to:
  /// **'Awaiting confirmation'**
  String get attachmentAwaitingReceipt;

  /// No description provided for @attachmentSubmitted.
  ///
  /// In en, this message translates to:
  /// **'Sent'**
  String get attachmentSubmitted;

  /// No description provided for @attachmentFallbackUnsupported.
  ///
  /// In en, this message translates to:
  /// **'Direct delivery is not supported by this model'**
  String get attachmentFallbackUnsupported;

  /// No description provided for @attachmentFallbackUnsafe.
  ///
  /// In en, this message translates to:
  /// **'This source cannot be delivered directly'**
  String get attachmentFallbackUnsafe;

  /// No description provided for @attachmentFallbackBudget.
  ///
  /// In en, this message translates to:
  /// **'Exceeds the direct delivery budget'**
  String get attachmentFallbackBudget;

  /// No description provided for @attachmentLocationChecking.
  ///
  /// In en, this message translates to:
  /// **'Checking file location'**
  String get attachmentLocationChecking;

  /// No description provided for @attachmentLocationUnreachable.
  ///
  /// In en, this message translates to:
  /// **'File is missing or unavailable on this device'**
  String get attachmentLocationUnreachable;

  /// No description provided for @attachmentLocationQueryFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not check file location'**
  String get attachmentLocationQueryFailed;

  /// No description provided for @attachmentLocationRevealFailed.
  ///
  /// In en, this message translates to:
  /// **'Could not show file location'**
  String get attachmentLocationRevealFailed;

  /// No description provided for @agentInfoSubagents.
  ///
  /// In en, this message translates to:
  /// **'Subagents'**
  String get agentInfoSubagents;

  /// No description provided for @agentInfoEffortValue.
  ///
  /// In en, this message translates to:
  /// **'{effort, select, low{Low reasoning} medium{Medium reasoning} high{High reasoning} xhigh{Extra high reasoning} other{Reasoning {effort}}}'**
  String agentInfoEffortValue(String effort);

  /// No description provided for @agentInfoChild.
  ///
  /// In en, this message translates to:
  /// **'Child agent'**
  String get agentInfoChild;

  /// No description provided for @agentInfoRefresh.
  ///
  /// In en, this message translates to:
  /// **'Refresh information'**
  String get agentInfoRefresh;

  /// No description provided for @agentInfoModel.
  ///
  /// In en, this message translates to:
  /// **'Model'**
  String get agentInfoModel;

  /// No description provided for @agentInfoEffort.
  ///
  /// In en, this message translates to:
  /// **'Reasoning effort'**
  String get agentInfoEffort;

  /// No description provided for @agentInfoModeAndContext.
  ///
  /// In en, this message translates to:
  /// **'Mode and context'**
  String get agentInfoModeAndContext;

  /// No description provided for @agentInfoMode.
  ///
  /// In en, this message translates to:
  /// **'Mode'**
  String get agentInfoMode;

  /// No description provided for @agentInfoContextUsage.
  ///
  /// In en, this message translates to:
  /// **'Context usage'**
  String get agentInfoContextUsage;

  /// No description provided for @agentInfoHostMode.
  ///
  /// In en, this message translates to:
  /// **'Host Mode'**
  String get agentInfoHostMode;

  /// No description provided for @agentInfoPeerMode.
  ///
  /// In en, this message translates to:
  /// **'Peer Mode'**
  String get agentInfoPeerMode;

  /// No description provided for @agentInfoUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Unavailable'**
  String get agentInfoUnavailable;

  /// No description provided for @agentInfoNotSpecified.
  ///
  /// In en, this message translates to:
  /// **'Not specified'**
  String get agentInfoNotSpecified;

  /// No description provided for @agentInfoNotReported.
  ///
  /// In en, this message translates to:
  /// **'Not reported'**
  String get agentInfoNotReported;

  /// No description provided for @agentInfoRouteFrozen.
  ///
  /// In en, this message translates to:
  /// **'Route frozen'**
  String get agentInfoRouteFrozen;

  /// No description provided for @agentInfoModelUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Model unavailable'**
  String get agentInfoModelUnavailable;

  /// No description provided for @agentInfoLatestRun.
  ///
  /// In en, this message translates to:
  /// **'Latest run'**
  String get agentInfoLatestRun;

  /// No description provided for @agentInfoContextWindow.
  ///
  /// In en, this message translates to:
  /// **'Context window'**
  String get agentInfoContextWindow;

  /// No description provided for @agentInfoMaximum.
  ///
  /// In en, this message translates to:
  /// **'Maximum context window'**
  String get agentInfoMaximum;

  /// No description provided for @agentInfoAutoCompact.
  ///
  /// In en, this message translates to:
  /// **'Auto compact threshold'**
  String get agentInfoAutoCompact;

  /// No description provided for @agentInfoPrompt.
  ///
  /// In en, this message translates to:
  /// **'Final system prompt'**
  String get agentInfoPrompt;

  /// No description provided for @agentInfoHostInstructions.
  ///
  /// In en, this message translates to:
  /// **'Studio host instructions'**
  String get agentInfoHostInstructions;

  /// No description provided for @agentInfoMerged.
  ///
  /// In en, this message translates to:
  /// **'Merged'**
  String get agentInfoMerged;

  /// No description provided for @agentInfoSearch.
  ///
  /// In en, this message translates to:
  /// **'Search prompt'**
  String get agentInfoSearch;

  /// No description provided for @agentInfoShowRaw.
  ///
  /// In en, this message translates to:
  /// **'Show raw text'**
  String get agentInfoShowRaw;

  /// No description provided for @agentInfoShowMarkdown.
  ///
  /// In en, this message translates to:
  /// **'Show Markdown'**
  String get agentInfoShowMarkdown;

  /// No description provided for @agentInfoCopy.
  ///
  /// In en, this message translates to:
  /// **'Copy'**
  String get agentInfoCopy;

  /// No description provided for @agentInfoCopied.
  ///
  /// In en, this message translates to:
  /// **'Copied'**
  String get agentInfoCopied;

  /// No description provided for @agentInfoHash.
  ///
  /// In en, this message translates to:
  /// **'Hash'**
  String get agentInfoHash;

  /// No description provided for @agentInfoColdUnreadable.
  ///
  /// In en, this message translates to:
  /// **'Unavailable in cold session'**
  String get agentInfoColdUnreadable;

  /// No description provided for @agentInfoPromptNotInitialized.
  ///
  /// In en, this message translates to:
  /// **'Not initialized'**
  String get agentInfoPromptNotInitialized;

  /// No description provided for @agentInfoPromptUnavailable.
  ///
  /// In en, this message translates to:
  /// **'No content'**
  String get agentInfoPromptUnavailable;

  /// No description provided for @agentInfoUserContext.
  ///
  /// In en, this message translates to:
  /// **'Project and user context'**
  String get agentInfoUserContext;

  /// No description provided for @agentInfoWorkspace.
  ///
  /// In en, this message translates to:
  /// **'Workspace and permissions'**
  String get agentInfoWorkspace;

  /// No description provided for @agentInfoWorkspaceRoot.
  ///
  /// In en, this message translates to:
  /// **'Workspace root'**
  String get agentInfoWorkspaceRoot;

  /// No description provided for @agentInfoProjectRoot.
  ///
  /// In en, this message translates to:
  /// **'Project root'**
  String get agentInfoProjectRoot;

  /// No description provided for @agentInfoWorkspaceMode.
  ///
  /// In en, this message translates to:
  /// **'Workspace mode'**
  String get agentInfoWorkspaceMode;

  /// No description provided for @agentInfoWritablePaths.
  ///
  /// In en, this message translates to:
  /// **'Writable scope'**
  String get agentInfoWritablePaths;

  /// No description provided for @agentInfoWritableScopeUnnarrowed.
  ///
  /// In en, this message translates to:
  /// **'Writable scope is not narrowed'**
  String get agentInfoWritableScopeUnnarrowed;

  /// No description provided for @agentInfoProjectReadOnly.
  ///
  /// In en, this message translates to:
  /// **'Read-only within the project'**
  String get agentInfoProjectReadOnly;

  /// No description provided for @agentInfoActiveTools.
  ///
  /// In en, this message translates to:
  /// **'Active services'**
  String get agentInfoActiveTools;

  /// No description provided for @agentInfoSkills.
  ///
  /// In en, this message translates to:
  /// **'Skills'**
  String get agentInfoSkills;

  /// No description provided for @agentInfoDelegation.
  ///
  /// In en, this message translates to:
  /// **'Auto delegation'**
  String get agentInfoDelegation;

  /// No description provided for @agentInfoHostState.
  ///
  /// In en, this message translates to:
  /// **'Latest host state'**
  String get agentInfoHostState;

  /// No description provided for @agentInfoConfigOptions.
  ///
  /// In en, this message translates to:
  /// **'Peer configuration'**
  String get agentInfoConfigOptions;

  /// No description provided for @agentInfoNoOptions.
  ///
  /// In en, this message translates to:
  /// **'No options'**
  String get agentInfoNoOptions;

  /// No description provided for @agentInfoCapabilities.
  ///
  /// In en, this message translates to:
  /// **'Protocol capabilities'**
  String get agentInfoCapabilities;

  /// No description provided for @agentInfoServerInfo.
  ///
  /// In en, this message translates to:
  /// **'Server'**
  String get agentInfoServerInfo;

  /// No description provided for @agentInfoWorkspaceAndHost.
  ///
  /// In en, this message translates to:
  /// **'Workspace and Host MCP'**
  String get agentInfoWorkspaceAndHost;

  /// No description provided for @agentInfoBusinessRoot.
  ///
  /// In en, this message translates to:
  /// **'Business workspace root'**
  String get agentInfoBusinessRoot;

  /// No description provided for @agentInfoRemoteTarget.
  ///
  /// In en, this message translates to:
  /// **'SSH remote target'**
  String get agentInfoRemoteTarget;

  /// No description provided for @agentInfoProtocolCwd.
  ///
  /// In en, this message translates to:
  /// **'ACP local cwd'**
  String get agentInfoProtocolCwd;

  /// No description provided for @agentInfoHostMcp.
  ///
  /// In en, this message translates to:
  /// **'Host MCP'**
  String get agentInfoHostMcp;

  /// No description provided for @agentInfoInjected.
  ///
  /// In en, this message translates to:
  /// **'Injected'**
  String get agentInfoInjected;

  /// No description provided for @agentInfoNotInjected.
  ///
  /// In en, this message translates to:
  /// **'Not injected'**
  String get agentInfoNotInjected;

  /// No description provided for @agentInfoInstructionsPrivateChannel.
  ///
  /// In en, this message translates to:
  /// **'Private channel'**
  String get agentInfoInstructionsPrivateChannel;

  /// No description provided for @agentInfoInstructionsSent.
  ///
  /// In en, this message translates to:
  /// **'Sent'**
  String get agentInfoInstructionsSent;

  /// No description provided for @agentInfoInstructionsPending.
  ///
  /// In en, this message translates to:
  /// **'Pending delivery'**
  String get agentInfoInstructionsPending;

  /// No description provided for @agentInfoRetry.
  ///
  /// In en, this message translates to:
  /// **'Retry'**
  String get agentInfoRetry;

  /// No description provided for @agentInfoSource.
  ///
  /// In en, this message translates to:
  /// **'Source'**
  String get agentInfoSource;

  /// No description provided for @agentInfoScope.
  ///
  /// In en, this message translates to:
  /// **'Scope'**
  String get agentInfoScope;

  /// No description provided for @agentInfoRevision.
  ///
  /// In en, this message translates to:
  /// **'Revision'**
  String get agentInfoRevision;

  /// No description provided for @agentInfoServiceKind.
  ///
  /// In en, this message translates to:
  /// **'Service kind'**
  String get agentInfoServiceKind;

  /// No description provided for @agentInfoPeerSession.
  ///
  /// In en, this message translates to:
  /// **'Peer session'**
  String get agentInfoPeerSession;

  /// No description provided for @agentInfoCompletedTurns.
  ///
  /// In en, this message translates to:
  /// **'Completed turns'**
  String get agentInfoCompletedTurns;

  /// No description provided for @agentInfoStopReason.
  ///
  /// In en, this message translates to:
  /// **'Stop reason'**
  String get agentInfoStopReason;

  /// No description provided for @agentInfoSources.
  ///
  /// In en, this message translates to:
  /// **'{count} sources'**
  String agentInfoSources(int count);

  /// No description provided for @agentInfoCharacterCount.
  ///
  /// In en, this message translates to:
  /// **'{count} characters'**
  String agentInfoCharacterCount(int count);

  /// No description provided for @agentInfoMatches.
  ///
  /// In en, this message translates to:
  /// **'{count} matches'**
  String agentInfoMatches(int count);

  /// No description provided for @agentInfoToolCount.
  ///
  /// In en, this message translates to:
  /// **'{count} tools'**
  String agentInfoToolCount(int count);

  /// No description provided for @conversationTaskProcess.
  ///
  /// In en, this message translates to:
  /// **'Process'**
  String get conversationTaskProcess;

  /// No description provided for @conversationTaskWakeInterval.
  ///
  /// In en, this message translates to:
  /// **'Wake every {interval}'**
  String conversationTaskWakeInterval(String interval);

  /// No description provided for @conversationTaskWakeDisabled.
  ///
  /// In en, this message translates to:
  /// **'Periodic wakeups disabled'**
  String get conversationTaskWakeDisabled;

  /// No description provided for @agentInfoBackgroundTasks.
  ///
  /// In en, this message translates to:
  /// **'Background tasks'**
  String get agentInfoBackgroundTasks;

  /// No description provided for @agentInfoCurrent.
  ///
  /// In en, this message translates to:
  /// **'Current agent'**
  String get agentInfoCurrent;

  /// No description provided for @agentInfoBackToList.
  ///
  /// In en, this message translates to:
  /// **'Back to list'**
  String get agentInfoBackToList;

  /// No description provided for @agentInfoAwaitingStorage.
  ///
  /// In en, this message translates to:
  /// **'Awaiting save'**
  String get agentInfoAwaitingStorage;

  /// No description provided for @agentInfoClosing.
  ///
  /// In en, this message translates to:
  /// **'Closing'**
  String get agentInfoClosing;

  /// No description provided for @agentInfoCloseRequested.
  ///
  /// In en, this message translates to:
  /// **'Close requested'**
  String get agentInfoCloseRequested;

  /// No description provided for @rightSidebarSwitch.
  ///
  /// In en, this message translates to:
  /// **'Switch panel'**
  String get rightSidebarSwitch;

  /// No description provided for @agentInfoParentTask.
  ///
  /// In en, this message translates to:
  /// **'Parent task'**
  String get agentInfoParentTask;

  /// No description provided for @agentInfoUpdated.
  ///
  /// In en, this message translates to:
  /// **'Updated'**
  String get agentInfoUpdated;

  /// No description provided for @agentInfoChildStatusRunning.
  ///
  /// In en, this message translates to:
  /// **'Running'**
  String get agentInfoChildStatusRunning;

  /// No description provided for @agentInfoChildStatusWaiting.
  ///
  /// In en, this message translates to:
  /// **'Waiting for input'**
  String get agentInfoChildStatusWaiting;

  /// No description provided for @agentInfoChildStatusStopping.
  ///
  /// In en, this message translates to:
  /// **'Stopping'**
  String get agentInfoChildStatusStopping;

  /// No description provided for @agentInfoObservedCalls.
  ///
  /// In en, this message translates to:
  /// **'{count} calls observed'**
  String agentInfoObservedCalls(int count);

  /// No description provided for @markdownCopyCode.
  ///
  /// In en, this message translates to:
  /// **'Copy code'**
  String get markdownCopyCode;

  /// No description provided for @markdownCodeCopied.
  ///
  /// In en, this message translates to:
  /// **'Copied!'**
  String get markdownCodeCopied;

  /// No description provided for @costCurrencyCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, one{1 currency} other{{count} currencies}}'**
  String costCurrencyCount(int count);

  /// No description provided for @sidebarViewSessionDetails.
  ///
  /// In en, this message translates to:
  /// **'View session details'**
  String get sidebarViewSessionDetails;

  /// No description provided for @costStandard.
  ///
  /// In en, this message translates to:
  /// **'Standard Cost'**
  String get costStandard;

  /// No description provided for @costActual.
  ///
  /// In en, this message translates to:
  /// **'Actual Cost'**
  String get costActual;

  /// No description provided for @costUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get costUnknown;

  /// No description provided for @costNoRecords.
  ///
  /// In en, this message translates to:
  /// **'No records'**
  String get costNoRecords;

  /// No description provided for @sessionCostLoading.
  ///
  /// In en, this message translates to:
  /// **'Reading session costs'**
  String get sessionCostLoading;

  /// No description provided for @sessionCostUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Session costs are unavailable'**
  String get sessionCostUnavailable;

  /// No description provided for @sessionCostReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to read session costs'**
  String get sessionCostReadFailed;

  /// No description provided for @costPartial.
  ///
  /// In en, this message translates to:
  /// **'Partial coverage'**
  String get costPartial;

  /// No description provided for @costAccountGroupsUnaligned.
  ///
  /// In en, this message translates to:
  /// **'Account groups and session totals are out of sync'**
  String get costAccountGroupsUnaligned;

  /// No description provided for @costAccountGroupsRefreshing.
  ///
  /// In en, this message translates to:
  /// **'Refreshing account groups…'**
  String get costAccountGroupsRefreshing;

  /// No description provided for @costPartialSubtotal.
  ///
  /// In en, this message translates to:
  /// **'Known subtotal. Some costs are unknown.'**
  String get costPartialSubtotal;

  /// No description provided for @costPartialShort.
  ///
  /// In en, this message translates to:
  /// **'Partial'**
  String get costPartialShort;

  /// No description provided for @costEstimated.
  ///
  /// In en, this message translates to:
  /// **'Estimated'**
  String get costEstimated;

  /// No description provided for @costConfirmed.
  ///
  /// In en, this message translates to:
  /// **'Confirmed'**
  String get costConfirmed;

  /// No description provided for @costReportGap.
  ///
  /// In en, this message translates to:
  /// **'Unresolved cumulative report'**
  String get costReportGap;

  /// No description provided for @costArithmeticGap.
  ///
  /// In en, this message translates to:
  /// **'Amount cannot be fully calculated'**
  String get costArithmeticGap;

  /// No description provided for @costConflict.
  ///
  /// In en, this message translates to:
  /// **'Conflicting records'**
  String get costConflict;

  /// No description provided for @costPending.
  ///
  /// In en, this message translates to:
  /// **'Ledger update pending'**
  String get costPending;

  /// No description provided for @costLedgerGap.
  ///
  /// In en, this message translates to:
  /// **'Ledger records missing'**
  String get costLedgerGap;

  /// No description provided for @costReadFailed.
  ///
  /// In en, this message translates to:
  /// **'Unable to read cost ledger'**
  String get costReadFailed;

  /// No description provided for @costNativeAttempts.
  ///
  /// In en, this message translates to:
  /// **'API attempts'**
  String get costNativeAttempts;

  /// No description provided for @costAcpPrompts.
  ///
  /// In en, this message translates to:
  /// **'ACP prompts'**
  String get costAcpPrompts;

  /// No description provided for @costCoverage.
  ///
  /// In en, this message translates to:
  /// **'{known}/{total} priced'**
  String costCoverage(String known, String total);

  /// No description provided for @costCoveredByReport.
  ///
  /// In en, this message translates to:
  /// **'{count} covered by cumulative reports'**
  String costCoveredByReport(String count);

  /// No description provided for @costZero.
  ///
  /// In en, this message translates to:
  /// **'0.00'**
  String get costZero;

  /// No description provided for @costStatistics.
  ///
  /// In en, this message translates to:
  /// **'Cost statistics'**
  String get costStatistics;

  /// No description provided for @costGroupAgent.
  ///
  /// In en, this message translates to:
  /// **'Agent'**
  String get costGroupAgent;

  /// No description provided for @costGroupAccount.
  ///
  /// In en, this message translates to:
  /// **'Account'**
  String get costGroupAccount;

  /// No description provided for @costGroupModel.
  ///
  /// In en, this message translates to:
  /// **'Model'**
  String get costGroupModel;

  /// No description provided for @costGroupPurpose.
  ///
  /// In en, this message translates to:
  /// **'Purpose'**
  String get costGroupPurpose;

  /// No description provided for @costGroupDay.
  ///
  /// In en, this message translates to:
  /// **'By day'**
  String get costGroupDay;

  /// No description provided for @costUnattributed.
  ///
  /// In en, this message translates to:
  /// **'Unattributed cumulative reports'**
  String get costUnattributed;

  /// No description provided for @costGroupBy.
  ///
  /// In en, this message translates to:
  /// **'Group by'**
  String get costGroupBy;

  /// No description provided for @costAllTime.
  ///
  /// In en, this message translates to:
  /// **'All time'**
  String get costAllTime;

  /// No description provided for @costToday.
  ///
  /// In en, this message translates to:
  /// **'Today'**
  String get costToday;

  /// No description provided for @costLastWeek.
  ///
  /// In en, this message translates to:
  /// **'Last 7 days'**
  String get costLastWeek;

  /// No description provided for @costAccountTotals.
  ///
  /// In en, this message translates to:
  /// **'Session costs by account'**
  String get costAccountTotals;

  /// No description provided for @costLatestCall.
  ///
  /// In en, this message translates to:
  /// **'Latest completed call'**
  String get costLatestCall;

  /// No description provided for @costInput.
  ///
  /// In en, this message translates to:
  /// **'Input'**
  String get costInput;

  /// No description provided for @costOutput.
  ///
  /// In en, this message translates to:
  /// **'Output'**
  String get costOutput;

  /// No description provided for @costCacheRead.
  ///
  /// In en, this message translates to:
  /// **'Cache read'**
  String get costCacheRead;

  /// No description provided for @costCacheWrite.
  ///
  /// In en, this message translates to:
  /// **'Cache write'**
  String get costCacheWrite;

  /// No description provided for @costCacheSavings.
  ///
  /// In en, this message translates to:
  /// **'Cache savings (reference)'**
  String get costCacheSavings;

  /// No description provided for @costOfficialRates.
  ///
  /// In en, this message translates to:
  /// **'Official catalog rates'**
  String get costOfficialRates;

  /// No description provided for @costAccountRates.
  ///
  /// In en, this message translates to:
  /// **'Account rates'**
  String get costAccountRates;

  /// No description provided for @costTariffUnknown.
  ///
  /// In en, this message translates to:
  /// **'No known tariff'**
  String get costTariffUnknown;

  /// No description provided for @costTariffStandard.
  ///
  /// In en, this message translates to:
  /// **'Estimate using the standard tariff'**
  String get costTariffStandard;

  /// No description provided for @costTariffCustom.
  ///
  /// In en, this message translates to:
  /// **'Configured account tariff'**
  String get costTariffCustom;

  /// No description provided for @costOverage.
  ///
  /// In en, this message translates to:
  /// **'Subscription overage'**
  String get costOverage;

  /// No description provided for @costOverageUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown'**
  String get costOverageUnknown;

  /// No description provided for @costOverageIncluded.
  ///
  /// In en, this message translates to:
  /// **'No additional charge (included)'**
  String get costOverageIncluded;

  /// No description provided for @costOverageMetered.
  ///
  /// In en, this message translates to:
  /// **'Pay as you go'**
  String get costOverageMetered;

  /// No description provided for @costCurrentPolicy.
  ///
  /// In en, this message translates to:
  /// **'Current actual billing policy'**
  String get costCurrentPolicy;

  /// No description provided for @costReasonMissingUsage.
  ///
  /// In en, this message translates to:
  /// **'Missing usage'**
  String get costReasonMissingUsage;

  /// No description provided for @costReasonMissingPrice.
  ///
  /// In en, this message translates to:
  /// **'Missing price'**
  String get costReasonMissingPrice;

  /// No description provided for @costReasonMissingCacheUsage.
  ///
  /// In en, this message translates to:
  /// **'Missing cache usage'**
  String get costReasonMissingCacheUsage;

  /// No description provided for @costReasonInvalidUsage.
  ///
  /// In en, this message translates to:
  /// **'Invalid usage'**
  String get costReasonInvalidUsage;

  /// No description provided for @costReasonUnknownModel.
  ///
  /// In en, this message translates to:
  /// **'Unknown model'**
  String get costReasonUnknownModel;

  /// No description provided for @costReasonUnknownBillingPolicy.
  ///
  /// In en, this message translates to:
  /// **'Unknown billing policy'**
  String get costReasonUnknownBillingPolicy;

  /// No description provided for @costReasonUnknownQuotaConsumption.
  ///
  /// In en, this message translates to:
  /// **'Unknown quota consumption'**
  String get costReasonUnknownQuotaConsumption;

  /// No description provided for @costReasonAmbiguousProviderReport.
  ///
  /// In en, this message translates to:
  /// **'Ambiguous provider report'**
  String get costReasonAmbiguousProviderReport;

  /// No description provided for @costReasonLegacyUnknown.
  ///
  /// In en, this message translates to:
  /// **'Unknown historical cost'**
  String get costReasonLegacyUnknown;

  /// No description provided for @costReasonDisabled.
  ///
  /// In en, this message translates to:
  /// **'Pricing disabled'**
  String get costReasonDisabled;

  /// No description provided for @costReasonArithmeticOverflow.
  ///
  /// In en, this message translates to:
  /// **'Amount exceeds calculation limits'**
  String get costReasonArithmeticOverflow;

  /// No description provided for @costReasonUnsupportedServiceTier.
  ///
  /// In en, this message translates to:
  /// **'Unsupported service tier'**
  String get costReasonUnsupportedServiceTier;

  /// No description provided for @costReasonFreeQuota.
  ///
  /// In en, this message translates to:
  /// **'Within free quota'**
  String get costReasonFreeQuota;

  /// No description provided for @costReasonNoCharge.
  ///
  /// In en, this message translates to:
  /// **'No charge'**
  String get costReasonNoCharge;

  /// No description provided for @costReasonZeroRate.
  ///
  /// In en, this message translates to:
  /// **'Zero rate'**
  String get costReasonZeroRate;

  /// No description provided for @costReasonNoBillableUsage.
  ///
  /// In en, this message translates to:
  /// **'No billable usage'**
  String get costReasonNoBillableUsage;

  /// No description provided for @costEvidenceProviderReported.
  ///
  /// In en, this message translates to:
  /// **'Provider-reported estimate'**
  String get costEvidenceProviderReported;

  /// No description provided for @costEvidencePolicy.
  ///
  /// In en, this message translates to:
  /// **'Billing policy'**
  String get costEvidencePolicy;

  /// No description provided for @costEvidenceLegacy.
  ///
  /// In en, this message translates to:
  /// **'Historical estimate'**
  String get costEvidenceLegacy;

  /// No description provided for @costEstimatedConfirmed.
  ///
  /// In en, this message translates to:
  /// **'Estimated + confirmed'**
  String get costEstimatedConfirmed;

  /// No description provided for @costInlineCoverage.
  ///
  /// In en, this message translates to:
  /// **'Inline coverage'**
  String get costInlineCoverage;

  /// No description provided for @costTelemetryTitle.
  ///
  /// In en, this message translates to:
  /// **'Pricing coverage'**
  String get costTelemetryTitle;

  /// No description provided for @costTelemetryStandardBasis.
  ///
  /// In en, this message translates to:
  /// **'Standard basis'**
  String get costTelemetryStandardBasis;

  /// No description provided for @costTelemetryActualBasis.
  ///
  /// In en, this message translates to:
  /// **'Actual basis'**
  String get costTelemetryActualBasis;

  /// No description provided for @costMainAgentBadge.
  ///
  /// In en, this message translates to:
  /// **'Main'**
  String get costMainAgentBadge;

  /// No description provided for @costLedgerDiagnostics.
  ///
  /// In en, this message translates to:
  /// **'Ledger diagnostics'**
  String get costLedgerDiagnostics;

  /// No description provided for @costLastMonth.
  ///
  /// In en, this message translates to:
  /// **'Last 30 days'**
  String get costLastMonth;

  /// No description provided for @costUnpricedInline.
  ///
  /// In en, this message translates to:
  /// **'Unpriced in this basis · {count} items'**
  String costUnpricedInline(int count);

  /// No description provided for @costUnpricedBucket.
  ///
  /// In en, this message translates to:
  /// **'Unpriced · {count} items · {calls} calls'**
  String costUnpricedBucket(int count, int calls);

  /// No description provided for @costUnpricedItemCalls.
  ///
  /// In en, this message translates to:
  /// **'{count} calls'**
  String costUnpricedItemCalls(int count);

  /// No description provided for @sessionCostDialogTitle.
  ///
  /// In en, this message translates to:
  /// **'Session cost'**
  String get sessionCostDialogTitle;

  /// No description provided for @statisticsTabCosts.
  ///
  /// In en, this message translates to:
  /// **'Costs'**
  String get statisticsTabCosts;

  /// No description provided for @statisticsTabPerformance.
  ///
  /// In en, this message translates to:
  /// **'Performance'**
  String get statisticsTabPerformance;

  /// No description provided for @statisticsTabHistory.
  ///
  /// In en, this message translates to:
  /// **'Call records'**
  String get statisticsTabHistory;

  /// No description provided for @statisticsPerfModelsCounted.
  ///
  /// In en, this message translates to:
  /// **'Models counted'**
  String get statisticsPerfModelsCounted;

  /// No description provided for @statisticsPerfTotalSamples.
  ///
  /// In en, this message translates to:
  /// **'Total samples'**
  String get statisticsPerfTotalSamples;

  /// No description provided for @statisticsPerfTotalOutputTokens.
  ///
  /// In en, this message translates to:
  /// **'Total output tokens'**
  String get statisticsPerfTotalOutputTokens;

  /// No description provided for @statisticsPerfAverageThroughput.
  ///
  /// In en, this message translates to:
  /// **'Average throughput'**
  String get statisticsPerfAverageThroughput;

  /// No description provided for @statisticsViewRecords.
  ///
  /// In en, this message translates to:
  /// **'Records'**
  String get statisticsViewRecords;

  /// No description provided for @statisticsBreakdownEffortTier.
  ///
  /// In en, this message translates to:
  /// **'Effort / tier'**
  String get statisticsBreakdownEffortTier;

  /// No description provided for @statisticsBreakdownThroughput.
  ///
  /// In en, this message translates to:
  /// **'Throughput'**
  String get statisticsBreakdownThroughput;

  /// No description provided for @timelineConnectionModelIncidentRecovered.
  ///
  /// In en, this message translates to:
  /// **'Model connection interrupted & restored'**
  String get timelineConnectionModelIncidentRecovered;

  /// No description provided for @timelineConnectionModelReconnecting.
  ///
  /// In en, this message translates to:
  /// **'Model connection interrupted, retrying'**
  String get timelineConnectionModelReconnecting;

  /// No description provided for @timelineConnectionSshIncidentRecovered.
  ///
  /// In en, this message translates to:
  /// **'SSH connection interrupted & restored'**
  String get timelineConnectionSshIncidentRecovered;

  /// No description provided for @timelineConnectionGenericIncidentRecovered.
  ///
  /// In en, this message translates to:
  /// **'Connection interrupted & restored'**
  String get timelineConnectionGenericIncidentRecovered;

  /// No description provided for @timelineConnectionReasonConnectionLimit.
  ///
  /// In en, this message translates to:
  /// **'WebSocket session duration limit reached'**
  String get timelineConnectionReasonConnectionLimit;

  /// No description provided for @timelineConnectionReasonTimeout.
  ///
  /// In en, this message translates to:
  /// **'Connection timed out'**
  String get timelineConnectionReasonTimeout;

  /// No description provided for @timelineConnectionReasonReset.
  ///
  /// In en, this message translates to:
  /// **'Connection interrupted or reset by peer'**
  String get timelineConnectionReasonReset;

  /// No description provided for @timelineConnectionReasonServiceUnavailable.
  ///
  /// In en, this message translates to:
  /// **'Upstream service temporarily unavailable'**
  String get timelineConnectionReasonServiceUnavailable;

  /// No description provided for @timelineConnectionReasonPartialStream.
  ///
  /// In en, this message translates to:
  /// **'Stream ended unexpectedly'**
  String get timelineConnectionReasonPartialStream;

  /// No description provided for @timelineConnectionReasonTransportError.
  ///
  /// In en, this message translates to:
  /// **'Network transport error'**
  String get timelineConnectionReasonTransportError;

  /// No description provided for @timelineConnectionReasonSshDisconnected.
  ///
  /// In en, this message translates to:
  /// **'SSH tunnel disconnected'**
  String get timelineConnectionReasonSshDisconnected;

  /// No description provided for @timelineConnectionReasonSshFailed.
  ///
  /// In en, this message translates to:
  /// **'SSH connection establishment failed'**
  String get timelineConnectionReasonSshFailed;

  /// No description provided for @timelineConnectionPillRetryCount.
  ///
  /// In en, this message translates to:
  /// **'{count, plural, =1{1 retry} other{{count} retries}}'**
  String timelineConnectionPillRetryCount(int count);

  /// No description provided for @timelineConnectionPillAttemptProgress.
  ///
  /// In en, this message translates to:
  /// **'Retry {attempt}/{max}'**
  String timelineConnectionPillAttemptProgress(int attempt, int max);

  /// No description provided for @timelineConnectionPillRecoverable.
  ///
  /// In en, this message translates to:
  /// **'Auto-reconnecting'**
  String get timelineConnectionPillRecoverable;

  /// No description provided for @timelineConnectionPillUnrecoverable.
  ///
  /// In en, this message translates to:
  /// **'Recovery failed'**
  String get timelineConnectionPillUnrecoverable;

  /// No description provided for @timelineConnectionDurationSeconds.
  ///
  /// In en, this message translates to:
  /// **'{seconds}s'**
  String timelineConnectionDurationSeconds(String seconds);

  /// No description provided for @timelineConnectionDurationMinutesSeconds.
  ///
  /// In en, this message translates to:
  /// **'{minutes}m {seconds}s'**
  String timelineConnectionDurationMinutesSeconds(int minutes, String seconds);

  /// No description provided for @timelineConnectionDetailsToggle.
  ///
  /// In en, this message translates to:
  /// **'Connection details'**
  String get timelineConnectionDetailsToggle;

  /// No description provided for @timelineConnectionFieldScope.
  ///
  /// In en, this message translates to:
  /// **'Scope'**
  String get timelineConnectionFieldScope;

  /// No description provided for @timelineConnectionFieldTransport.
  ///
  /// In en, this message translates to:
  /// **'Transport'**
  String get timelineConnectionFieldTransport;

  /// No description provided for @timelineConnectionFieldAttempts.
  ///
  /// In en, this message translates to:
  /// **'Attempts'**
  String get timelineConnectionFieldAttempts;

  /// No description provided for @timelineConnectionFieldDuration.
  ///
  /// In en, this message translates to:
  /// **'Duration'**
  String get timelineConnectionFieldDuration;

  /// No description provided for @timelineConnectionFieldTarget.
  ///
  /// In en, this message translates to:
  /// **'Target'**
  String get timelineConnectionFieldTarget;

  /// No description provided for @timelineConnectionFieldCode.
  ///
  /// In en, this message translates to:
  /// **'Error code'**
  String get timelineConnectionFieldCode;

  /// No description provided for @timelineConnectionFieldStatus.
  ///
  /// In en, this message translates to:
  /// **'Status'**
  String get timelineConnectionFieldStatus;

  /// No description provided for @timelineConnectionScopeModel.
  ///
  /// In en, this message translates to:
  /// **'Model inference channel'**
  String get timelineConnectionScopeModel;

  /// No description provided for @timelineConnectionScopeSsh.
  ///
  /// In en, this message translates to:
  /// **'SSH remote tunnel'**
  String get timelineConnectionScopeSsh;

  /// No description provided for @timelineConnectionScopeGeneric.
  ///
  /// In en, this message translates to:
  /// **'Network connection'**
  String get timelineConnectionScopeGeneric;

  /// No description provided for @timelineConnectionStatusRecovered.
  ///
  /// In en, this message translates to:
  /// **'Recovered and continued'**
  String get timelineConnectionStatusRecovered;

  /// No description provided for @timelineConnectionStatusRetrying.
  ///
  /// In en, this message translates to:
  /// **'Recovering automatically'**
  String get timelineConnectionStatusRetrying;

  /// No description provided for @timelineConnectionStatusFailed.
  ///
  /// In en, this message translates to:
  /// **'Disconnected (not recovered)'**
  String get timelineConnectionStatusFailed;

  /// No description provided for @timelineConnectionTraceTitle.
  ///
  /// In en, this message translates to:
  /// **'Event trace'**
  String get timelineConnectionTraceTitle;

  /// No description provided for @timelineConnectionRawDiagnostic.
  ///
  /// In en, this message translates to:
  /// **'Raw diagnostic'**
  String get timelineConnectionRawDiagnostic;

  /// No description provided for @timelineConnectionCopyDiagnostic.
  ///
  /// In en, this message translates to:
  /// **'Copy diagnostic'**
  String get timelineConnectionCopyDiagnostic;

  /// No description provided for @timelineConnectionAttemptSummary.
  ///
  /// In en, this message translates to:
  /// **'Attempt {attempt} / {max}'**
  String timelineConnectionAttemptSummary(int attempt, int max);

  /// No description provided for @timelineConnectionAttemptSingle.
  ///
  /// In en, this message translates to:
  /// **'Attempt {attempt}'**
  String timelineConnectionAttemptSingle(int attempt);

  /// No description provided for @liveStatusModelReconnectingTitle.
  ///
  /// In en, this message translates to:
  /// **'Model connection interrupted, reconnecting'**
  String get liveStatusModelReconnectingTitle;

  /// No description provided for @liveStatusRetryLimitHint.
  ///
  /// In en, this message translates to:
  /// **'Auto-reconnecting (max {max} attempts)'**
  String liveStatusRetryLimitHint(int max);

  /// No description provided for @remoteCompactionPolicy.
  ///
  /// In en, this message translates to:
  /// **'Native remote compaction'**
  String get remoteCompactionPolicy;

  /// No description provided for @remoteCompactionAuto.
  ///
  /// In en, this message translates to:
  /// **'Automatic (default)'**
  String get remoteCompactionAuto;

  /// No description provided for @remoteCompactionEnabled.
  ///
  /// In en, this message translates to:
  /// **'Enabled'**
  String get remoteCompactionEnabled;

  /// No description provided for @remoteCompactionDisabled.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get remoteCompactionDisabled;

  /// No description provided for @remoteCompactionResponsesOnly.
  ///
  /// In en, this message translates to:
  /// **'Applies only to Responses models.'**
  String get remoteCompactionResponsesOnly;

  /// No description provided for @accountResponseIdleTimeout.
  ///
  /// In en, this message translates to:
  /// **'Response idle timeout (seconds)'**
  String get accountResponseIdleTimeout;

  /// No description provided for @accountResponseIdleTimeoutUnit.
  ///
  /// In en, this message translates to:
  /// **'s'**
  String get accountResponseIdleTimeoutUnit;

  /// No description provided for @accountResponseIdleTimeoutRange.
  ///
  /// In en, this message translates to:
  /// **'Enter a whole number from 15 to 3600 seconds.'**
  String get accountResponseIdleTimeoutRange;

  /// No description provided for @accountResponseIdleTimeoutHelper.
  ///
  /// In en, this message translates to:
  /// **'HTTP waits 120s for initial progress. WebSocket and subsequent updates allow 300s. A custom value applies to both.'**
  String get accountResponseIdleTimeoutHelper;

  /// No description provided for @acpModelPriceInput.
  ///
  /// In en, this message translates to:
  /// **'In'**
  String get acpModelPriceInput;

  /// No description provided for @acpModelPriceOutput.
  ///
  /// In en, this message translates to:
  /// **'Out'**
  String get acpModelPriceOutput;

  /// No description provided for @acpModelPricePlanner.
  ///
  /// In en, this message translates to:
  /// **'Planner'**
  String get acpModelPricePlanner;

  /// No description provided for @acpModelPriceExecutor.
  ///
  /// In en, this message translates to:
  /// **'Default executor'**
  String get acpModelPriceExecutor;

  /// No description provided for @acpModelPriceUnit.
  ///
  /// In en, this message translates to:
  /// **'USD / 1M tokens'**
  String get acpModelPriceUnit;

  /// No description provided for @acpModelPriceReferenceLabel.
  ///
  /// In en, this message translates to:
  /// **'Reference'**
  String get acpModelPriceReferenceLabel;

  /// No description provided for @acpModelPriceReference.
  ///
  /// In en, this message translates to:
  /// **'Official API reference price, not an Antigravity charge. The default executor may change.'**
  String get acpModelPriceReference;

  /// No description provided for @sessionReferenceRemove.
  ///
  /// In en, this message translates to:
  /// **'Remove session reference'**
  String get sessionReferenceRemove;

  /// No description provided for @sessionReferenceAgain.
  ///
  /// In en, this message translates to:
  /// **'Reference again'**
  String get sessionReferenceAgain;

  /// No description provided for @sessionReferenceNoMatches.
  ///
  /// In en, this message translates to:
  /// **'No matching sessions on this page'**
  String get sessionReferenceNoMatches;

  /// No description provided for @sessionReferenceLimit.
  ///
  /// In en, this message translates to:
  /// **'Reference up to 16 sessions per message'**
  String get sessionReferenceLimit;

  /// No description provided for @sessionReferenceUnknownProject.
  ///
  /// In en, this message translates to:
  /// **'Project unavailable'**
  String get sessionReferenceUnknownProject;

  /// No description provided for @sessionReferenceCurrentProject.
  ///
  /// In en, this message translates to:
  /// **'This project'**
  String get sessionReferenceCurrentProject;

  /// No description provided for @sessionReferenceOtherProjects.
  ///
  /// In en, this message translates to:
  /// **'Other projects'**
  String get sessionReferenceOtherProjects;

  /// No description provided for @accountsNameColumn.
  ///
  /// In en, this message translates to:
  /// **'Account'**
  String get accountsNameColumn;

  /// No description provided for @accountsBillingColumn.
  ///
  /// In en, this message translates to:
  /// **'Billing'**
  String get accountsBillingColumn;

  /// No description provided for @accountsStateColumn.
  ///
  /// In en, this message translates to:
  /// **'Status'**
  String get accountsStateColumn;

  /// No description provided for @accountsUsageColumn.
  ///
  /// In en, this message translates to:
  /// **'Balance / Remaining'**
  String get accountsUsageColumn;

  /// No description provided for @accountsDisabledGroup.
  ///
  /// In en, this message translates to:
  /// **'Disabled'**
  String get accountsDisabledGroup;

  /// No description provided for @accountsUsageRetainedShort.
  ///
  /// In en, this message translates to:
  /// **'Last reading kept'**
  String get accountsUsageRetainedShort;

  /// No description provided for @accountsQuotaExhausted.
  ///
  /// In en, this message translates to:
  /// **'Quota exhausted'**
  String get accountsQuotaExhausted;

  /// No description provided for @accountsQuotaExpired.
  ///
  /// In en, this message translates to:
  /// **'Plan expired'**
  String get accountsQuotaExpired;

  /// No description provided for @accountsQuotaInsufficientBalance.
  ///
  /// In en, this message translates to:
  /// **'Insufficient balance'**
  String get accountsQuotaInsufficientBalance;

  /// No description provided for @accountsQuotaPendingVerification.
  ///
  /// In en, this message translates to:
  /// **'Pending verification'**
  String get accountsQuotaPendingVerification;

  /// No description provided for @accountsQuotaPendingVerificationHint.
  ///
  /// In en, this message translates to:
  /// **'Check time reached; awaiting the next request to confirm.'**
  String get accountsQuotaPendingVerificationHint;

  /// No description provided for @accountsQuotaScopeAccount.
  ///
  /// In en, this message translates to:
  /// **'Entire account'**
  String get accountsQuotaScopeAccount;

  /// No description provided for @accountsQuotaScopeModel.
  ///
  /// In en, this message translates to:
  /// **'Model {modelId}'**
  String accountsQuotaScopeModel(String modelId);

  /// No description provided for @accountsQuotaNextCheck.
  ///
  /// In en, this message translates to:
  /// **'Next check {time}'**
  String accountsQuotaNextCheck(String time);

  /// No description provided for @acpAccountConnectionTitle.
  ///
  /// In en, this message translates to:
  /// **'Connection & sign-in'**
  String get acpAccountConnectionTitle;

  /// No description provided for @acpAccountRestart.
  ///
  /// In en, this message translates to:
  /// **'Restart and retry'**
  String get acpAccountRestart;

  /// No description provided for @acpAccountRestarting.
  ///
  /// In en, this message translates to:
  /// **'Restarting connection…'**
  String get acpAccountRestarting;

  /// No description provided for @acpAccountRestartBusy.
  ///
  /// In en, this message translates to:
  /// **'Restart did not run: the connection was in use or closing. Finish the active work or wait for it to close, then retry. No conversation was interrupted.'**
  String get acpAccountRestartBusy;

  /// No description provided for @accountsChatGptRefreshLogin.
  ///
  /// In en, this message translates to:
  /// **'Refresh login status'**
  String get accountsChatGptRefreshLogin;

  /// No description provided for @accountsChatGptRefreshingLogin.
  ///
  /// In en, this message translates to:
  /// **'Checking login status…'**
  String get accountsChatGptRefreshingLogin;

  /// No description provided for @accountsChatGptLoginRefreshed.
  ///
  /// In en, this message translates to:
  /// **'Online login check succeeded'**
  String get accountsChatGptLoginRefreshed;

  /// No description provided for @accountsChatGptRefreshUnauthorized.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT did not authorize the online check. Refresh again to retry.'**
  String get accountsChatGptRefreshUnauthorized;

  /// No description provided for @accountsChatGptRefreshForbidden.
  ///
  /// In en, this message translates to:
  /// **'ChatGPT denied access. Check this account’s permissions or subscription, then retry.'**
  String get accountsChatGptRefreshForbidden;

  /// No description provided for @accountsChatGptRefreshUnknown.
  ///
  /// In en, this message translates to:
  /// **'Could not verify the result of this online check. Refresh again to retry.'**
  String get accountsChatGptRefreshUnknown;

  /// No description provided for @accountsChatGptRefreshNetwork.
  ///
  /// In en, this message translates to:
  /// **'Could not reach ChatGPT. Check your network, then retry.'**
  String get accountsChatGptRefreshNetwork;

  /// No description provided for @accountsChatGptSignInAgain.
  ///
  /// In en, this message translates to:
  /// **'Sign in again'**
  String get accountsChatGptSignInAgain;

  /// No description provided for @accountsUsageAttemptFailedAt.
  ///
  /// In en, this message translates to:
  /// **'Failed at {time}'**
  String accountsUsageAttemptFailedAt(String time);
}

class _AppLocalizationsDelegate
    extends LocalizationsDelegate<AppLocalizations> {
  const _AppLocalizationsDelegate();

  @override
  Future<AppLocalizations> load(Locale locale) {
    return SynchronousFuture<AppLocalizations>(lookupAppLocalizations(locale));
  }

  @override
  bool isSupported(Locale locale) =>
      <String>['en', 'zh'].contains(locale.languageCode);

  @override
  bool shouldReload(_AppLocalizationsDelegate old) => false;
}

AppLocalizations lookupAppLocalizations(Locale locale) {
  // Lookup logic when only language code is specified.
  switch (locale.languageCode) {
    case 'en':
      return AppLocalizationsEn();
    case 'zh':
      return AppLocalizationsZh();
  }

  throw FlutterError(
    'AppLocalizations.delegate failed to load unsupported locale "$locale". This is likely '
    'an issue with the localizations generation tool. Please file an issue '
    'on GitHub with a reproducible sample app and the gen-l10n configuration '
    'that was used.',
  );
}
