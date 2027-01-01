import 'dart:async';
import 'dart:math';

import 'package:anywork_client/accounts.dart'
    hide
        AccountAuthenticationMethod,
        ChatGptConnectionState,
        ChatGptLoginFailureCode,
        ChatGptLoginPhase,
        ChatGptLoginSnapshot;
import 'package:anywork_client/accounts.dart'
    as account_domain
    show
        AccountAuthenticationMethod,
        ChatGptConnectionState,
        ChatGptLoginFailureCode,
        ChatGptLoginPhase,
        ChatGptLoginSnapshot,
        RemoteCompactionPolicy;
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart'
    show
        DraftStamp,
        OperationPhase,
        OperationState,
        OperationId,
        StudioFailure,
        StudioFailureCode;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/account_domains.dart';
import '../state/account_presentations.dart';
import '../state/account_view_state.dart';
import '../state/account_gemini_connection.dart';
import 'account_operation_result.dart';
import 'account_projection.dart';
import 'account_models_view_model.dart';
import 'acp_account_view_model.dart';
import 'native_account_draft.dart';
import 'acp_command_notice.dart';

part 'account_editor_view_model.g.dart';

/// One form owns raw input, baseline, dirty and revision. No Widget controller
/// or canonical mirror is used to decide whether a save completed this draft.
@riverpod
class AccountEditorViewModel extends _$AccountEditorViewModel {
  late AccountEditorKey _key;
  late AccountsRepository _accounts;
  late ModelsRepository _models;
  late AcpService _acp;
  AccountStrings _strings = const AccountStrings.empty();
  NativeAccountDraft? _raw;
  NativeAccountDraft? _baseline;
  NativeAccountDetails? _initialNative;
  AcpAccountSettingsView? _initialAcp;
  AccountAcpKey? _acpKey;
  String? _acpName;
  String? _baselineAcpName;
  AcpAccountSource _acpSource = AcpAccountSource.local;
  String _acpCommand = 'agy';
  List<String> _acpArgs = ['acp'];
  List<AcpEnvironmentEntry> _acpEnvironment = [];
  bool _acpEnabled = true;
  AcpAccountUpdateView? _baselineAcpDefinition;
  BillingPolicy? _acpBillingPolicy;

  void changeAcpBilling(BillingPolicy? policy) {
    if (_finished || _saving) return;
    _acpBillingPolicy = policy;
    _revision++;
    _publish();
  }

  AcpAccountSource? _baselineAcpSource;
  AccountDemand? _detectionDemand;
  Observation? _detectionWatch;
  String? _detectionOperation;
  int _detectionSequence = 0;
  int _launchIntent = 0;
  int? _detectionIntent;
  AcpLocalDetectionSnapshotView? _detection;
  String? _detectionError;
  bool _detectionIssued = false;
  bool _detectionUnknown = false;
  bool _detectionPending = false;
  final Map<String, Future<AcpLocalDetectionCommandReply>> _detectionCleanup =
      {};
  bool _created = false;
  bool _saving = false;
  bool _finished = false;
  bool _unknownResult = false;
  bool _setDefaultOnCreate = false;
  bool _baselineSetDefaultOnCreate = false;
  String? _baselineOwnerEpoch;
  bool _baselineInvalidated = false;
  int _revision = 0;
  int _rowSequence = 0;
  String? _addModelEntryEditorKey;
  String? _error;
  AcpCommandNotice? _configurationNotice;
  void Function()? _closeRetention;
  ValueObservation<AccountResource<AccountDetails>>? _details;
  AccountAcpKey? _subscribedAcpKey;
  void Function()? _closeAcpListener;
  AccountDemand? _detailDemand;
  AccountDemand? _modelDemand;
  AccountDemand? _chatGptLoginDemand;
  AccountDemand? _chatGptIntentDemand;
  ValueObservation<AccountResource<account_domain.ChatGptLoginSnapshot>>?
  _chatGptLoginValue;
  Observation? _chatGptLoginWatch;
  account_domain.ChatGptLoginSnapshot? _chatGptLoginSnapshot;
  ({String issuer, String subject})? _submittedChatGptPlanUser;
  Future<void>? _chatGptLoginStart;
  String? _authenticationError;
  bool _chatGptAccountCommandPending = false;

  /// Intersects the submitted login with the account owner's committed result.
  /// The saved connection, not the OAuth callback alone, establishes access.
  ({String issuer, String subject})? readCommittedChatGptPlanUser() {
    final submitted = _submittedChatGptPlanUser;
    if (submitted == null) return null;
    final state = _accounts.state.value;
    if (!state.loaded || state.stale) return null;
    final saved = state.account(domainIdentity(_key.target));
    final info = saved?.chatgptAccount;
    return saved?.chatgptConnection ==
                account_domain
                    .ChatGptConnectionState
                    .connectedWithSubscription &&
            info?.issuer == submitted.issuer &&
            info?.subject == submitted.subject
        ? submitted
        : null;
  }

  @override
  FutureOr<AccountEditorViewState> build(AccountEditorKey key) {
    _key = key;
    _accounts = ref.read(accountsRepositoryProvider);
    _models = ref.read(modelsRepositoryProvider);
    _acp = ref.read(acpServiceProvider);
    final retention = ref.keepAlive();
    _closeRetention = retention.close;
    final observations = <Observation>[
      _accounts.state.watch((_) => _changed()),
      _models.state.watch((_) => _changed()),
      _acp.templates.watch((_) => _changed()),
      _acp.install.watch((_) => _publish()),
    ];
    if (!key.creating) {
      _detailDemand = _accounts.observeDetails(domainIdentity(key.target));
      _details = _accounts.details(domainIdentity(key.target));
      observations.add(_details!.watch((_) => _changed()));
      if (key.target.kind == AccountKind.native) {
        _modelDemand = _models.observeAccount(
          NativeAccountIdentity(key.target.id),
        );
      }
    }
    ref.onDispose(() {
      _releaseDetection();
      final login = _raw?.loginId;
      final cancelLogin = login != null;
      _chatGptLoginWatch?.cancel();
      _releaseChatGptLogin();
      if (cancelLogin) {
        unawaited(_cancelChatGptLogin(login));
      }
      _closeAcpListener?.call();
      releaseAccountDemand(_detailDemand);
      releaseAccountDemand(_modelDemand);
      for (final observation in observations) {
        observation.cancel();
      }
    });
    _initialize();
    return _derive();
  }

  Future<void> loadTemplates() async {
    try {
      await Future.wait([_accounts.loadTemplates(), _acp.loadTemplates()]);
    } catch (error) {
      if (ref.mounted && !_finished) {
        _error = safeAccountError(error, _strings);
        _publish();
      }
    }
  }

  /// Diagnostic read of this editor's existing subscription only. A new form
  /// without an observed canonical target remains unknown.
  AccountResource<AccountDetails>? readObservedDetails() => _details?.value;

  void retryObservation() {
    if (_details == null) {
      unawaited(loadTemplates());
      return;
    }
    releaseAccountDemand(_detailDemand);
    _detailDemand = _accounts.observeDetails(domainIdentity(_key.target));
    if (_key.target.kind == AccountKind.native) {
      releaseAccountDemand(_modelDemand);
      _modelDemand = _models.observeAccount(
        NativeAccountIdentity(_key.target.id),
      );
    }
  }

  void setStrings(AccountStrings strings) {
    _strings = strings;
    _publish();
  }

  Future<void> prepareSelectedTemplate() async {
    final key = _acpKey;
    if (!_key.creating || key?.templateId == null || _finished) return;
    await ref.read(acpAccountViewModelProvider(key!).notifier).prepare();
  }

  void _initialize() {
    if (_raw != null || _acpName != null) return;
    final detail = _details?.value;
    if (_key.creating) {
      final templateKey = _key.template;
      if (_key.target.kind == AccountKind.native) {
        final template = _accounts.state.value.templates.template(
          templateKey?.id ?? '',
        );
        if (template != null) {
          _raw = NativeAccountDraft.fromTemplate(template)
              .withName(_availableTemplateName(template.displayName));
          _baseline = _raw;
        }
      } else {
        final template = _acp.templates.value.templates
            .where((value) => value.provider.wire == templateKey?.id)
            .firstOrNull;
        if (template != null || templateKey?.id == 'command') {
          _acpSource = template == null
              ? AcpAccountSource.local
              : AcpAccountSource.managed;
          _acpName = _availableTemplateName(template?.displayName ?? 'agy');
          _baselineAcpName = _acpName;
          _acpKey = AccountAcpKey(
            target: _key.target,
            templateId: template?.provider.wire,
            connectionRevision: 0,
            editorId: _key.editorId,
            creating: true,
          );
          _baselineAcpDefinition = _acpDefinition;
          _baselineAcpSource = _acpSource;
          _enterLocalDetection();
        }
      }
    } else if (detail?.loaded == true) {
      switch (detail!.value) {
        case NativeAccountDetails native:
          final configuration =
              _models.state.value.configurations[native.identity];
          if (configuration?.loaded != true) return;
          _initialNative = native;
          _raw =
              NativeAccountDraft.fromDetails(
                native,
                configuration!.value?.connections ?? const {},
              ).withBilling(
                _accounts.state.value
                    .account(native.identity)
                    ?.billingPolicyOverride,
              );
          _baseline = _raw;
        case AcpAccountDetails(:final account):
          _initialAcp = account;
          _acpBillingPolicy = account.billingPolicy;
          _acpSource = account.template != null
              ? AcpAccountSource.managed
              : account.command == 'agy' &&
                    account.args.length == 1 &&
                    account.args.single == 'acp'
              ? AcpAccountSource.local
              : AcpAccountSource.command;
          _acpCommand = account.command ?? 'agy';
          _acpArgs = List.of(account.args);
          _acpEnvironment = [
            for (final entry in account.env.entries)
              AcpEnvironmentEntry(key: entry.key, value: entry.value),
          ];
          _acpEnabled = account.enabled;
          _acpName = account.name;
          _baselineAcpName = account.name;
          _acpKey = AccountAcpKey(
            target: _key.target,
            templateId: account.template?.wire,
            connectionRevision: account.connectionRevision,
            editorId: _key.editorId,
          );
          _baselineAcpDefinition = _acpDefinition;
          _baselineAcpSource = _acpSource;
        default:
          break;
      }
    }
    if (_raw != null || _acpName != null) {
      _baselineOwnerEpoch = _accounts.state.value.stamp?.ownerEpoch;
    }
    _observeAcp();
  }

  void _observeAcp() {
    final acpKey = _acpKey;
    if (acpKey != null && _subscribedAcpKey != acpKey) {
      _closeAcpListener?.call();
      _subscribedAcpKey = acpKey;
      _closeAcpListener = ref
          .listen(acpAccountViewModelProvider(acpKey), (_, _) => _publish())
          .close;
    }
  }

  void _observeCreatedDetails() {
    if (_details != null) return;
    _detailDemand = _accounts.observeDetails(domainIdentity(_key.target));
    _details = _accounts.details(domainIdentity(_key.target));
    final observation = _details!.watch((_) => _changed());
    _modelDemand = _key.target.kind == AccountKind.native
        ? _models.observeAccount(NativeAccountIdentity(_key.target.id))
        : null;
    ref.onDispose(() {
      observation.cancel();
    });
  }

  // Creation is a submit intent, not a difference from the template baseline.
  bool get _dirty =>
      !_finished &&
      ((_key.creating &&
              _key.target.kind == AccountKind.native &&
              _setDefaultOnCreate != _baselineSetDefaultOnCreate) ||
          (_raw != null &&
              _baseline != null &&
              !_raw!.sameFields(_baseline!)) ||
          (_acpName != null &&
              (_acpName != _baselineAcpName ||
                  _acpDefinition != _baselineAcpDefinition ||
                  _acpSource != _baselineAcpSource)));
  bool get _stale =>
      _baselineInvalidated ||
      _accounts.state.value.stale ||
      _details?.value.stale == true ||
      (_initialAcp != null &&
          _details?.value.value is AcpAccountDetails &&
          (_details!.value.value as AcpAccountDetails)
                  .account
                  .documentRevision !=
              _initialAcp!.documentRevision) ||
      (_key.target.kind == AccountKind.native &&
          !_key.creating &&
          _models
                  .state
                  .value
                  .configurations[NativeAccountIdentity(_key.target.id)]
                  ?.loaded !=
              true);

  void changeField(NativeAccountField field, String raw) {
    final draft = _raw;
    if (draft == null || _finished) return;
    _raw = draft.field(field, raw);
    _revision++;
    _publish();
  }

  void changeAuthentication(AccountAuthenticationMethod method) {
    final authentication = switch (method) {
      AccountAuthenticationMethod.apiKey =>
        account_domain.AccountAuthenticationMethod.apiKey,
      AccountAuthenticationMethod.chatGpt =>
        account_domain.AccountAuthenticationMethod.chatGpt,
    };
    final draft = _raw;
    if (draft == null ||
        _finished ||
        _chatGptAccountCommandPending ||
        draft.authentication == authentication ||
        !_offersChatGpt(draft)) {
      return;
    }
    final loginId = draft.loginId;
    if (loginId != null) {
      unawaited(_cancelChatGptLogin(loginId));
    }
    _releaseChatGptLogin();
    _authenticationError = null;
    _raw = draft.withAuthentication(
      authentication,
      defaultApiEndpoint: _accounts.state.value.templates
          .template(draft.templateId ?? '')
          ?.baseUrl,
    );
    _revision++;
    _publish();
  }

  AccountSummary? get _savedAccount =>
      _accounts.state.value.account(domainIdentity(_key.target));

  ChatGptConnectionState? get _savedChatGptConnection =>
      displayChatGptConnection(_savedAccount?.chatgptConnection);

  bool _offersChatGpt(NativeAccountDraft draft) =>
      draft.templateId == 'openai' || _savedChatGptConnection != null;

  bool get _isChatGptLoginActive => _currentChatGptLogin?.isTerminal == false;

  account_domain.ChatGptLoginSnapshot? get _currentChatGptLogin {
    final draft = _raw;
    final snapshot = _chatGptLoginSnapshot;
    if (draft?.loginId == null ||
        snapshot == null ||
        snapshot.loginId != draft!.loginId ||
        snapshot.editorId != _key.editorId ||
        snapshot.accountId != _key.target.id) {
      return null;
    }
    return snapshot;
  }

  Future<void> startChatGptLogin({
    bool confirmLegacyRebind = false,
    bool requestPlanConsent = false,
  }) async {
    final draft = _raw;
    if (draft == null ||
        _finished ||
        _saving ||
        _stale ||
        _unknownResult ||
        _chatGptAccountCommandPending ||
        ((_savedChatGptConnection == ChatGptConnectionState.needsMigration) !=
            confirmLegacyRebind) ||
        (requestPlanConsent &&
            !canRequestChatGptPlanConsent(
              _savedChatGptConnection,
              _chatGptLoginPresentation(_currentChatGptLogin)?.failure,
            )) ||
        !_offersChatGpt(draft) ||
        draft.authentication !=
            account_domain.AccountAuthenticationMethod.chatGpt) {
      return;
    }
    final current = _currentChatGptLogin;
    if (_chatGptLoginStart != null ||
        current?.phase == account_domain.ChatGptLoginPhase.succeeded ||
        (current != null && !current.isTerminal)) {
      return;
    }
    final retryIdempotentStart =
        draft.loginId != null &&
        current == null &&
        _authenticationError != null;
    _releaseChatGptLogin(releaseIntent: !retryIdempotentStart);
    final loginId = retryIdempotentStart ? draft.loginId! : _newLoginId();
    _raw = draft.withAuthentication(
      account_domain.AccountAuthenticationMethod.chatGpt,
      loginId: loginId,
    );
    _authenticationError = null;
    try {
      // Register a local typed read model before dispatch. The Rust pull demand
      // is admitted only after start returns a canonical stamped reply.
      _chatGptIntentDemand ??= _accounts.registerChatGptLogin(
        loginId: loginId,
        editorId: _key.editorId,
        accountId: _key.target.id,
      );
      _chatGptLoginValue = _accounts.chatGptLogin(loginId);
      _chatGptLoginWatch = _chatGptLoginValue!.watch((_) {
        _acceptChatGptLoginObservation(loginId);
      });
      _acceptChatGptLoginObservation(loginId);
      _revision++;
      final pending = _accounts.startChatGptLogin(
        loginId: loginId,
        editorId: _key.editorId,
        accountId: _key.target.id,
        confirmLegacyRebind: confirmLegacyRebind,
        requestPlanConsent: requestPlanConsent,
      );
      _chatGptLoginStart = pending.then<void>(
        (_) {},
        onError: (Object _, StackTrace _) {},
      );
      _publish();
      await pending;
      if (!ref.mounted || _finished || _raw?.loginId != loginId) return;
      _acceptChatGptLoginObservation(loginId);
      _chatGptLoginDemand ??= _accounts.observeChatGptLogin(loginId);
    } catch (error) {
      if (ref.mounted && !_finished && _raw?.loginId == loginId) {
        _authenticationError = safeAccountError(error, _strings);
        _publish();
      }
    } finally {
      _chatGptLoginStart = null;
      _publish();
    }
  }

  Future<void> cancelChatGptLogin() async {
    final loginId = _raw?.loginId;
    if (loginId == null ||
        (!_isChatGptLoginActive && _chatGptLoginStart == null)) {
      return;
    }
    await _cancelChatGptLogin(loginId);
  }

  Future<void> _cancelChatGptLogin(String loginId) async {
    final starting = _chatGptLoginStart;
    if (starting != null) {
      await starting.catchError((Object _) {});
    }
    try {
      await _accounts.cancelChatGptLogin(
        loginId: loginId,
        editorId: _key.editorId,
        accountId: _key.target.id,
      );
      _acceptChatGptLoginObservation(loginId);
    } catch (error) {
      if (ref.mounted && !_finished && _raw?.loginId == loginId) {
        _authenticationError = safeAccountError(error, _strings);
        _publish();
      }
    }
  }

  Future<void> discardChatGptPendingRegistration() async {
    final login = _currentChatGptLogin;
    if (login?.phase == account_domain.ChatGptLoginPhase.succeeded ||
        (login?.pendingIssuedClientId == null &&
            _savedChatGptConnection !=
                ChatGptConnectionState.pendingVerification)) {
      return;
    }
    await _runChatGptAccountCommand(() async {
      await _accounts.discardChatGptPendingRegistration(_key.target.id);
      if (!ref.mounted || _finished) return;
      final draft = _raw!;
      _raw = draft.withAuthentication(draft.authentication);
      _releaseChatGptLogin();
      _revision++;
    });
  }

  Future<ChatGptSignOutResult?> signOutChatGpt() async {
    if (_currentChatGptLogin?.phase ==
            account_domain.ChatGptLoginPhase.succeeded ||
        !canSignOutChatGpt(_savedChatGptConnection)) {
      return null;
    }
    return _runChatGptAccountCommand(() async {
      final receipt = await _accounts.signOutChatGpt(_key.target.id);
      if (ref.mounted && !_finished && _raw?.loginId != null) {
        final draft = _raw!;
        _raw = draft.withAuthentication(draft.authentication);
        _releaseChatGptLogin();
        _revision++;
      }
      return receipt;
    });
  }

  Future<T?> _runChatGptAccountCommand<T>(Future<T> Function() command) async {
    if (_finished ||
        _saving ||
        _stale ||
        _unknownResult ||
        _chatGptAccountCommandPending ||
        _chatGptLoginStart != null ||
        _isChatGptLoginActive ||
        _raw?.authentication !=
            account_domain.AccountAuthenticationMethod.chatGpt) {
      return null;
    }
    _chatGptAccountCommandPending = true;
    _authenticationError = null;
    _publish();
    try {
      return await command();
    } catch (error) {
      _authenticationError = safeAccountError(error, _strings);
      return null;
    } finally {
      _chatGptAccountCommandPending = false;
      _publish();
    }
  }

  void _releaseChatGptLogin({bool releaseIntent = true}) {
    _chatGptLoginWatch?.cancel();
    _chatGptLoginWatch = null;
    releaseAccountDemand(_chatGptLoginDemand);
    _chatGptLoginDemand = null;
    if (releaseIntent) {
      releaseAccountDemand(_chatGptIntentDemand);
      _chatGptIntentDemand = null;
    }
    _chatGptLoginValue = null;
    _chatGptLoginSnapshot = null;
  }

  void _acceptChatGptLoginObservation(String loginId) {
    final resource = _chatGptLoginValue?.value;
    final snapshot = resource?.value;
    final failure = resource?.failure;
    if (_raw?.loginId == loginId && failure != null) {
      _authenticationError = safeAccountError(failure, _strings);
      if (ref.mounted && !_finished) _publish();
      return;
    }
    if (_raw?.loginId != loginId ||
        snapshot == null ||
        snapshot.loginId != loginId ||
        snapshot.editorId != _key.editorId ||
        snapshot.accountId != _key.target.id) {
      return;
    }
    _chatGptLoginSnapshot = snapshot;
    _authenticationError = null;
    if (ref.mounted && !_finished) _publish();
  }

  static String _newLoginId() {
    final random = Random.secure();
    final bytes = List<int>.generate(16, (_) => random.nextInt(256));
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    final hex = bytes.map((value) => value.toRadixString(16).padLeft(2, '0'));
    final value = hex.join();
    return '${value.substring(0, 8)}-${value.substring(8, 12)}-'
        '${value.substring(12, 16)}-${value.substring(16, 20)}-'
        '${value.substring(20)}';
  }

  void changeName(String raw) {
    if (_finished) return;
    _acpName = raw;
    _revision++;
    _publish();
  }

  AcpAccountUpdateView get _acpDefinition => AcpAccountUpdateView(
    accountId: _key.target.id,
    name: _acpName?.trim() ?? '',
    template: _acpSource == AcpAccountSource.managed
        ? AcpProviderView.fromWire(_acpKey?.templateId ?? '')
        : null,
    command: _acpSource == AcpAccountSource.managed ? null : _acpCommand.trim(),
    args: _acpSource == AcpAccountSource.managed
        ? null
        : List.unmodifiable(_acpArgs),
    env: Map.unmodifiable({
      for (final entry in _acpEnvironment) entry.key: entry.value,
    }),
    enabled: _acpEnabled,
    billingPolicy: _acpBillingPolicy == _initialAcp?.billingPolicy
        ? null
        : (value: _acpBillingPolicy),
  );

  String? get _acpValidation {
    if (_acpName == null) return null;
    if (_acpSource == AcpAccountSource.managed) {
      if (_acpKey?.templateId == null) return _strings['unknownTemplate'];
    } else {
      final command = _acpCommand.trim();
      final absolute =
          command.startsWith('/') ||
          RegExp(r'^[A-Za-z]:[\\/]').hasMatch(command);
      if (command.isEmpty ||
          command.contains('\u0000') ||
          command.contains('~') ||
          command.contains(r'$') ||
          (!absolute &&
              (command.contains('/') ||
                  command.contains(r'\') ||
                  RegExp(r'\s').hasMatch(command) ||
                  command == '.' ||
                  command == '..')) ||
          _acpArgs.any((arg) => arg.contains('\u0000'))) {
        return _strings['acpInvalidCommand'];
      }
    }
    final keys = <String>{};
    for (final entry in _acpEnvironment) {
      if (entry.key.isEmpty ||
          entry.key.contains('=') ||
          entry.key.contains('\u0000') ||
          entry.value.contains('\u0000') ||
          !keys.add(entry.key)) {
        return _strings['acpInvalidEnvironment'];
      }
    }
    return null;
  }

  void changeAcpSource(AcpAccountSource source) {
    if (_finished || _saving || _unknownResult || source == _acpSource) return;
    _acpSource = source;
    _launchIntent++;
    _revision++;
    _acpKey = _acpKey?.copyWith(
      templateId: source == AcpAccountSource.managed
          ? _acp.templates.value.templates.firstOrNull?.provider.wire
          : null,
    );
    _observeAcp();
    _publish();
  }

  void changeAcpCommand(String command) {
    if (_finished || _saving) return;
    _acpCommand = command;
    _launchIntent++;
    _revision++;
    _publish();
  }

  void changeAcpArgs(List<String> args) {
    if (_finished || _saving) return;
    _acpArgs = List.of(args);
    _launchIntent++;
    _revision++;
    _publish();
  }

  void changeAcpEnvironment(List<AcpEnvironmentEntry> entries) {
    if (_finished || _saving) return;
    _acpEnvironment = List.of(entries);
    _revision++;
    _publish();
  }

  void changeAcpEnabled(bool enabled) {
    if (_finished || _saving) return;
    _acpEnabled = enabled;
    _revision++;
    _publish();
  }

  void _enterLocalDetection() {
    if (_detectionIssued || !_key.creating) return;
    _detectionIssued = true;
    _detectionDemand = _acp.observeLocalDetection();
    _detectionWatch = _acp.localDetection.watch((_) => _receiveDetection());
    // Admission is an editor-entry effect, never a directory/read/build effect.
    unawaited(Future<void>(() => refreshLocalDetection()));
  }

  Future<void> refreshLocalDetection() async {
    if (_finished || _detectionPending || _detection?.isBusy == true) return;
    _detectionDemand ??= _acp.observeLocalDetection();
    _detectionWatch ??= _acp.localDetection.watch((_) => _receiveDetection());
    final operation = '${_key.editorId}:detect:${++_detectionSequence}';
    _detectionOperation = operation;
    _detectionIntent = _launchIntent;
    _detection = null;
    _detectionError = null;
    _detectionPending = true;
    _publish();
    try {
      final request = _acp.startLocalDetection(OperationId(operation));
      _detectionCleanup[operation] = request;
      await request;
      _receiveDetection();
    } catch (error) {
      if (!ref.mounted || _finished || _detectionOperation != operation) return;
      // A lost reply retains its original cancellation responsibility. An
      // explicit refresh uses a new identity without releasing the unknown one.
      _detectionUnknown =
          !(error is StudioFailure &&
              {
                StudioFailureCode.busy,
                StudioFailureCode.invalidArgument,
                StudioFailureCode.notInitialized,
                StudioFailureCode.permissionDenied,
                StudioFailureCode.overloaded,
              }.contains(error.code));
      if (!_detectionUnknown) _detectionCleanup.remove(operation);
      _detectionError = safeAccountError(error, _strings);
      _publish();
    } finally {
      if (ref.mounted && !_finished && _detectionOperation == operation) {
        _detectionPending = false;
        _publish();
      }
    }
  }

  void _receiveDetection() {
    if (!ref.mounted || _finished) return;
    final resource = _acp.localDetection.value;
    final snapshot = resource.value;
    if (!resource.stale && snapshot != null && !snapshot.isBusy) {
      _detectionCleanup.remove(snapshot.operationId);
    }
    if (resource.stale || snapshot?.operationId != _detectionOperation) return;
    _detection = snapshot;
    _detectionUnknown = false;
    _publish();
  }

  void _releaseDetection() {
    _detectionWatch?.cancel();
    _detectionWatch = null;
    releaseAccountDemand(_detectionDemand);
    _detectionDemand = null;
    _detectionOperation = null;
    final cleanup = _detectionCleanup.entries.toList();
    _detectionCleanup.clear();
    for (final entry in cleanup) {
      final cancellation = OperationId(
        '${_key.editorId}:detect-cancel:${++_detectionSequence}',
      );
      // If entry teardown races acceptance, cancel after that exact request
      // settles; a failed/unknown start is still addressed by its original ID.
      unawaited(() async {
        try {
          await entry.value;
        } catch (_) {
          // Cancellation still targets this request even if its reply was lost.
        }
        try {
          await _acp.cancelLocalDetection(
            operationId: cancellation,
            targetOperationId: OperationId(entry.key),
          );
        } catch (_) {
          // Host retains cleanup responsibility until the probe really joins.
        }
      }());
    }
  }

  void changeBilling(BillingPolicy? value) {
    if (_raw == null || _finished) return;
    _raw = _raw!.withBilling(value);
    _revision++;
    _publish();
  }

  void changeRemoteCompactionPolicy(RemoteCompactionPolicy value) {
    if (_raw == null || _finished) return;
    _raw = _raw!.withRemoteCompactionPolicy(switch (value) {
      RemoteCompactionPolicy.auto => account_domain.RemoteCompactionPolicy.auto,
      RemoteCompactionPolicy.enabled =>
        account_domain.RemoteCompactionPolicy.enabled,
      RemoteCompactionPolicy.disabled =>
        account_domain.RemoteCompactionPolicy.disabled,
    });
    _revision++;
    _publish();
  }

  void changeSetDefaultOnCreate(bool value) {
    if (!_key.creating ||
        _key.target.kind != AccountKind.native ||
        _finished ||
        _saving ||
        _unknownResult ||
        value == _setDefaultOnCreate) {
      return;
    }
    _setDefaultOnCreate = value;
    _revision++;
    _publish();
  }

  void addModel() {
    if (_raw == null || _finished) return;
    _appendModelRow();
    _publish();
  }

  /// An entry request is consumed by this editor, not by a Connector mount.
  /// Removing its row never authorizes an automatic replacement on a remount.
  String? addModelEntryEditorKey() => _addModelEntryEditorKey;

  String? consumeAddModelEntry({required bool requested}) {
    if (_finished || !requested) return null;
    if (_addModelEntryEditorKey != null) return _addModelEntryEditorKey;
    if (_raw == null || _saving || _stale) return null;
    _addModelEntryEditorKey = _appendModelRow();
    _publish();
    return _addModelEntryEditorKey;
  }

  String _appendModelRow() {
    final editorKey = '${_key.editorId}-row-${++_rowSequence}';
    final wireApi = _raw!.protocol == 'gemini'
        ? AccountWireApi.geminiGenerateContent
        : AccountWireApi.chatCompletions;
    _raw = _raw!.withRows([
      ..._raw!.rows,
      ManualModelDraft(editorKey: editorKey, wireApi: wireApi),
    ]);
    _revision++;
    return editorKey;
  }

  void changeModel(
    String editorKey, {
    ManualModelField? field,
    String? raw,
    AccountWireApi? api,
    AccountConnection? connection,
  }) {
    final draft = _raw;
    if (draft == null || _finished) return;
    _raw = draft.withRows([
      for (final row in draft.rows)
        if (row.editorKey == editorKey)
          row.change(field: field, raw: raw, api: api, mode: connection)
        else
          row,
    ]);
    _revision++;
    _publish();
  }

  bool isSavedModel(String editorKey) =>
      _raw?.rows.any(
        (row) => row.editorKey == editorKey && row.savedId != null,
      ) ==
      true;
  String modelName(String editorKey) =>
      _raw?.rows.where((row) => row.editorKey == editorKey).firstOrNull?.name ??
      editorKey;
  Future<bool> removeModel(
    String editorKey, {
    AccountModelsViewModel? modelsOwner,
    Object? expectedCompactToken,
  }) async {
    final row = _raw?.rows
        .where((row) => row.editorKey == editorKey)
        .firstOrNull;
    if (row == null || _saving || _finished || _unknownResult) return false;
    final savedRow = row.savedId != null;
    final sourceToken = leaveToken();
    if (savedRow) {
      // Only compare the captured resource with its existing typed family.
      // Never create/adopt a latest Models owner to complete an old action.
      final provider = accountModelsViewModelProvider(_key.target);
      if (modelsOwner == null ||
          expectedCompactToken == null ||
          !modelsOwner.canRemove(expectedToken: expectedCompactToken) ||
          !ref.read(provider.exists) ||
          !identical(ref.read(provider.notifier), modelsOwner)) {
        return false;
      }
    }
    if (savedRow) {
      _saving = true;
      _error = null;
    }
    try {
      if (savedRow) {
        // The unique Models admission installs its deleting qualification before
        // either owner's notification can re-enter an input handler.
        final pending = modelsOwner!.removeManual(
          row.savedId!,
          expectedToken: expectedCompactToken!,
        );
        _publish();
        final result = await pending;
        if (result == null || !_acceptSettled(result)) return false;
        if (!matchesLeaveToken(sourceToken) ||
            !identical(
              _raw?.rows
                  .where((value) => value.editorKey == editorKey)
                  .firstOrNull,
              row,
            )) {
          return false;
        }
        _baseline = _baseline?.withRows([
          for (final value in _baseline!.rows)
            if (value.savedId != row.savedId) value,
        ]);
      }
      _raw = _raw?.withRows([
        for (final value in _raw!.rows)
          if (value.editorKey != editorKey) value,
      ]);
      _revision++;
      _publish();
      return true;
    } catch (error) {
      if (ref.mounted && !_finished) {
        _error = safeAccountError(error, _strings);
        _publish();
      }
      return false;
    } finally {
      if (savedRow && ref.mounted && !_finished) {
        _saving = false;
        _publish();
      }
    }
  }

  /// The submitted revision and all input intent are captured before awaiting.
  /// Success of an earlier revision never clears later input or allows leaving.
  Future<bool> save() async {
    if (!_derive().canSave || _saving || _finished) return false;
    final revision = _revision;
    final raw = _raw;
    final chatGptLogin = _currentChatGptLogin;
    final chatGptAccount =
        raw?.loginId != null &&
            raw?.loginId == chatGptLogin?.loginId &&
            chatGptLogin?.phase == account_domain.ChatGptLoginPhase.succeeded
        ? chatGptLogin?.account
        : null;
    final baseline = _baseline;
    final acpName = _acpName;
    final acpKey = _acpKey;
    final acpDefinition = _acpName == null ? null : _acpDefinition;
    final acpSource = _acpSource;
    final expectedDocumentRevision = _initialAcp?.documentRevision;
    final target = _key.target;
    final creating = _key.creating;
    final wasCreating = creating && !_created;
    final defaultIntent = _setDefaultOnCreate;
    final defaultBaseline = _baselineSetDefaultOnCreate;
    final stamp = DraftStamp(draftId: _key.editorId, revision: revision);
    var settingDefault = false;
    _saving = true;
    _error = null;
    _configurationNotice = null;
    _publish();
    try {
      if (raw != null && baseline != null) {
        final identity = NativeAccountIdentity(target.id);
        // A retry of only the follow-up intent must not patch or create again.
        if (wasCreating || !raw.sameFields(baseline)) {
          final result = wasCreating
              ? await _accounts.create(
                  raw.create(identity, editorId: _key.editorId),
                  draft: stamp,
                )
              : await _accounts.patch(
                  raw.patch(identity, baseline, editorId: _key.editorId),
                  draft: stamp,
                );
          if (!await _accept(result)) return false;
          if (raw.loginId != null ||
              raw.authentication ==
                  account_domain.AccountAuthenticationMethod.apiKey) {
            _submittedChatGptPlanUser = chatGptAccount == null
                ? null
                : (
                    issuer: chatGptAccount.issuer,
                    subject: chatGptAccount.subject,
                  );
          }
          _created = true;
          final savedRows = [for (final row in raw.rows) row.saved()];
          // Mark only declaration identity, never replace newer field contents.
          // If an unsaved id was changed while saving, retain the newly persisted
          // row alongside the newer raw row. Removing it now requires confirmation.
          final currentRows = [...?_raw?.rows];
          for (final saved in savedRows) {
            final index = currentRows.indexWhere(
              (row) => row.editorKey == saved.editorKey,
            );
            if (index >= 0 && currentRows[index].id.trim() == saved.id.trim()) {
              currentRows[index] = currentRows[index].saved();
            } else {
              currentRows.add(
                saved.saved(key: '${saved.editorKey}-persisted-${saved.id}'),
              );
            }
          }
          _raw = _raw?.withRows(currentRows);
          // Configuration is already saved even if a following narrow step fails.
          _baseline = NativeAccountDraft(
            name: raw.name,
            endpoint: raw.endpoint,
            credential: raw.credential,
            protocol: raw.protocol,
            templateId: raw.templateId,
            rows: [
              for (final row in savedRows)
                row.change(
                  mode: wasCreating
                      ? row.connection
                      : baseline.rows
                                .where((old) => old.id == row.id)
                                .firstOrNull
                                ?.connection ??
                            AccountConnection.automatic,
                ),
            ],
            billing: wasCreating ? raw.billing : baseline.billing,
            responseIdleTimeout: raw.responseIdleTimeout,
            remoteCompactionPolicy: raw.remoteCompactionPolicy,
            hasResponsesModels: raw.hasResponsesModels,
            authentication: raw.authentication,
            loginId: null,
            apiEndpoint: raw.apiEndpoint,
            mustEnterApiKey: raw.mustEnterApiKey,
          );
          if (_raw?.loginId == raw.loginId) {
            _raw = _raw?.withAuthentication(raw.authentication);
          }
          if (raw.loginId != null) _releaseChatGptLogin();
          // Opening a display subscription may fail independently. Record the
          // already-durable configuration first, including saved model identity.
          _observeCreatedDetails();
          if (!wasCreating) {
            for (final row in raw.rows) {
              final old = baseline.rows
                  .where((value) => value.id == row.id)
                  .firstOrNull;
              if (row.connection ==
                  (old?.connection ?? AccountConnection.automatic)) {
                continue;
              }
              final connectionResult = await _models.setConnection(
                AccountModelIdentity(account: identity, modelId: row.id.trim()),
                switch (row.connection) {
                  AccountConnection.automatic =>
                    const ModelConnectionIntent.clear(),
                  AccountConnection.http => const ModelConnectionIntent.set(
                    AccountConnectionMode.http,
                  ),
                  AccountConnection.webSocket =>
                    const ModelConnectionIntent.set(
                      AccountConnectionMode.webSocket,
                    ),
                },
              );
              if (!await _accept(connectionResult)) return false;
              _baseline = _baseline!.withRows([
                for (final value in _baseline!.rows)
                  value.id == row.id
                      ? value.change(mode: row.connection)
                      : value,
              ]);
            }
            if (raw.billing != baseline.billing) {
              if (!await _accept(
                await _accounts.setBillingPolicy(identity, raw.billing),
              )) {
                return false;
              }
            }
          }
          _baseline = raw
              .withRows(savedRows)
              .withAuthentication(raw.authentication);
        }
        if (creating) {
          if (defaultIntent && !defaultBaseline) {
            settingDefault = true;
            if (!await _accept(await _accounts.setDefault(identity))) {
              if (ref.mounted && !_finished) {
                _error =
                    '${_strings['createdDefaultIncomplete']} ${_error ?? _strings['saveFailed']}';
              }
              return false;
            }
            settingDefault = false;
          }
          // Settle only the submitted local preference, never later form edits.
          // Opting out does not undo a default route already saved earlier.
          _baselineSetDefaultOnCreate = defaultIntent;
        }
      } else if (acpKey != null && acpName != null) {
        final command = acpDefinition!;
        if (_key.creating && !_created) {
          final result = await _acp.saveAndConnect(
            command,
            expectedDocumentRevision: expectedDocumentRevision,
            draft: stamp,
          );
          if (!ref.mounted || _finished || _baselineInvalidated) return false;
          if (!await _accept(result.operation)) return false;
          // The Client supplies typed saved details only for this confirmed save.
          final saved = result.saved!;
          _created = true;
          _baselineAcpName = acpName;
          _baselineAcpSource = acpSource;
          _initialAcp = saved;
          _baselineAcpDefinition = _acpDefinition;
          _observeCreatedDetails();
          _acpKey = AccountAcpKey(
            target: _key.target,
            templateId: saved.template?.wire,
            connectionRevision: saved.connectionRevision,
            editorId: _key.editorId,
          );
          _observeAcp();
          if (result.checkFailure != null) {
            _error =
                '${_strings['savedConnectionFailed']} ${result.checkFailure!.message}';
            return false;
          }
        } else {
          if (!await _accept(
            await _acp.save(
              command,
              expectedDocumentRevision: expectedDocumentRevision,
              draft: stamp,
            ),
          )) {
            return false;
          }
          _baselineAcpName = acpName;
          _baselineAcpSource = acpSource;
          final saved = _details?.value.value;
          if (saved is AcpAccountDetails) {
            _initialAcp = saved.account;
            _baselineAcpDefinition = _acpDefinition;
            _acpKey = _acpKey?.copyWith(
              connectionRevision: saved.account.connectionRevision,
            );
            _observeAcp();
          }
        }
      }
      return ref.mounted && !_finished && _revision == revision && !_dirty;
    } catch (error) {
      if (ref.mounted && !_finished) {
        if (_initialAcp case final account?) {
          _configurationNotice = AcpCommandNotice(
            kind: AcpCommandNoticeKind.configuration,
            summary: safeAccountError(error, _strings),
            accountId: account.accountId,
            connectionRevision: account.connectionRevision,
          );
        } else {
          final message = safeAccountError(error, _strings);
          _error = settingDefault
              ? '${_strings['createdDefaultIncomplete']} $message'
              : message;
        }
      }
      return false;
    } finally {
      if (ref.mounted && !_finished) {
        _saving = false;
        _publish();
      }
    }
  }

  Future<bool> _accept(OperationState result) async {
    if (!ref.mounted || _finished) return false;
    final settled = await observeAccountOperation(ref, result);
    return settled != null && _acceptSettled(settled);
  }

  // A delegated deletion is already settled once by its admitting Models owner.
  // Reusing the same acceptance logic must not look up a later board snapshot.
  bool _acceptSettled(OperationState settled) {
    if (!ref.mounted || _finished) return false;
    _unknownResult =
        settled.failurePhase == OperationPhase.unknownOutcome ||
        settled.failurePhase == OperationPhase.syncFailed ||
        (settled.failurePhase == null && !operationSaved(settled));
    _error = operationMessage(settled, _strings);
    return !_baselineInvalidated && operationSaved(settled);
  }

  /// UI supplies only the user's choice. A permission result never retires the
  /// form: the actual route-entry disposal or template commit calls finish.
  bool hasUnconfirmedSave() => _unknownResult;
  bool leaveBlocked() => _saving || _chatGptAccountCommandPending;
  Object leaveToken() => (_revision, _baselineInvalidated);
  bool matchesLeaveToken(Object token) =>
      ref.mounted && !_finished && token == leaveToken();

  Future<bool> requestLeave(AccountLeaveChoice choice) async {
    if (leaveBlocked() || _finished || choice == AccountLeaveChoice.cancel) {
      return false;
    }
    if (choice == AccountLeaveChoice.save) {
      if (_unknownResult || (_dirty && !await save())) return false;
    } else if (choice == AccountLeaveChoice.discard) {
      final loginId = _raw?.loginId;
      if (loginId != null) {
        await _cancelChatGptLogin(loginId);
      }
      final draft = _raw;
      if (draft?.loginId != null) {
        _raw = draft!.withAuthentication(draft.authentication);
        _releaseChatGptLogin();
        _revision++;
        _publish();
      }
    }
    return true;
  }

  /// Called only on actual entry removal or committed template replacement. It
  /// releases local retention, never domain preparation/authentication/writes.
  void finish() {
    if (_finished) return;
    _releaseDetection();
    final login = _raw?.loginId;
    if (login != null) {
      unawaited(_cancelChatGptLogin(login));
    }
    _releaseChatGptLogin();
    _finished = true;
    final key = _acpKey;
    if (key != null && ref.read(acpAccountViewModelProvider(key).exists)) {
      ref.read(acpAccountViewModelProvider(key).notifier).finish();
    }
    _closeRetention?.call();
    _closeRetention = null;
  }

  AccountEditorViewState presentation({
    AcpAccountPresentation? panel,
    AccountCatalogPresentation? catalog,
  }) {
    final value = _derive();
    if (value.native != null &&
        catalog != null &&
        (!_key.creating || _created)) {
      return value.copyWith(
        native: value.native!.copyWith(
          declaredModels: catalog.models
              .where((model) => model.origin != AccountModelOrigin.manual)
              .map((model) => model.copyWith(compact: null))
              .toList(),
        ),
      );
    }
    return value.acp == null || panel == null
        ? value
        : value.copyWith(acp: value.acp!.copyWith(preparation: panel));
  }

  AccountEditorViewState _derive() {
    final draft = _raw;
    final catalog = _accounts.state.value.templates;
    final template = draft?.templateId == null
        ? null
        : catalog.template(draft!.templateId!);
    final summary = _accounts.state.value.account(domainIdentity(_key.target));
    final unknownTemplate =
        draft?.templateId != null &&
        catalog.revision.isNotEmpty &&
        template == null;
    final validation =
        draft?.validate(_strings) ??
        (_acpName?.trim().isEmpty == true
            ? _strings['required']
            : _acpValidation);
    final nameValidation = _nameValidation(draft?.name ?? _acpName ?? '');
    final login = _currentChatGptLogin;
    final keepsSavedChatGpt =
        (!_key.creating || _created) &&
        _baseline?.authentication ==
            account_domain.AccountAuthenticationMethod.chatGpt &&
        draft?.authentication ==
            account_domain.AccountAuthenticationMethod.chatGpt &&
        draft?.loginId == null;
    final chatGptLoginReady =
        login?.phase == account_domain.ChatGptLoginPhase.succeeded &&
        login?.account != null;
    final authenticationReady = draft == null
        ? true
        : draft.authentication ==
              account_domain.AccountAuthenticationMethod.apiKey
        ? !(draft.mustEnterApiKey && draft.credential.trim().isEmpty)
        : keepsSavedChatGpt || chatGptLoginReady;
    final authenticationValidation =
        !authenticationReady &&
            draft.authentication ==
                account_domain.AccountAuthenticationMethod.apiKey
        ? _strings['chatGptApiKeyRequired']
        : null;
    final isReady = draft != null || _acpName != null;
    final acpKey = _acpKey;
    final prepared =
        acpKey != null &&
        ref.read(acpAccountViewModelProvider(acpKey).exists) &&
        ref
                .read(acpAccountViewModelProvider(acpKey))
                .asData
                ?.value
                .preparedForEditor ==
            true;
    final canSave =
        isReady &&
        _accounts.state.value.loaded &&
        (draft?.templateId == null || catalog.revision.isNotEmpty) &&
        ((_key.creating && !_created) || _dirty) &&
        !_saving &&
        !_chatGptAccountCommandPending &&
        !_unknownResult &&
        !_stale &&
        !unknownTemplate &&
        validation == null &&
        nameValidation == null &&
        authenticationReady &&
        (acpKey == null ||
            _acpSource != AcpAccountSource.managed ||
            !_key.creating ||
            _created ||
            prepared);
    final current = _details?.value.value;
    final currentNative = current is NativeAccountDetails ? current : null;
    final configurationError = current is AcpAccountDetails
        ? visibleAcpCommandNotice(
            _configurationNotice,
            current.account,
            const AcpUncheckedState(),
          )?.summary
        : null;
    final error = _stale
        ? _strings['stale']
        : _error ??
              _authenticationError ??
              configurationError ??
              (unknownTemplate ? _strings['unknownTemplate'] : null) ??
              (_key.target.kind == AccountKind.native
                  ? _models
                        .state
                        .value
                        .configurations[NativeAccountIdentity(_key.target.id)]
                        ?.failure
                        ?.message
                  : null) ??
              (!isReady &&
                      _key.creating &&
                      (_key.target.kind == AccountKind.native
                          ? catalog.revision.isNotEmpty
                          : _acp.templates.value.isUsable)
                  ? _strings['unknownTemplate']
                  : null) ??
              _details?.value.failure?.message;
    final inferredBilling =
        summary?.billingPolicyOverride == null &&
            summary?.billingPolicy != null &&
            draft?.authentication == _baseline?.authentication &&
            draft?.endpoint == _baseline?.endpoint
        ? summary!.billingPolicy!
        : _key.creating &&
              !_created &&
              template != null &&
              draft?.authentication ==
                  account_domain.AccountAuthenticationMethod.apiKey &&
              draft?.endpoint == template.baseUrl
        ? template.defaultBillingPolicy
        : null;
    return AccountEditorViewState(
      key: _key,
      acpKey: acpKey,
      loading: !isReady && error == null,
      dirty: _dirty,
      saving: _saving,
      canSave: canSave,
      draftRevision: _revision,
      stale: _stale,
      error: error,
      native: draft == null
          ? null
          : NativeAccountEditorPresentation(
              editorId: _key.editorId,
              accountKey: _key.creating && !_created ? null : _key.target,
              templateKey: AccountTemplateKey(
                kind: AccountKind.native,
                id: draft.templateId ?? '',
              ),
              templates: [
                for (final value in catalog.templates)
                  projectAccountTemplate(value),
              ],
              name: AccountTextPresentation(
                raw: draft.name,
                error: draft.name.trim().isEmpty
                    ? _strings['required']
                    : nameValidation,
                helper: template?.description,
              ),
              endpoint: AccountTextPresentation(
                raw: draft.endpoint,
                error: draft.endpoint.trim().isEmpty
                    ? _strings['required']
                    : null,
              ),
              credential: AccountTextPresentation(
                raw: draft.credential,
                helper: [
                  if (template != null) template.credentialLabel,
                  if (template?.credentialEnv.isNotEmpty == true)
                    template!.credentialEnv,
                ].join(' · '),
              ),
              authentication:
                  draft.authentication ==
                      account_domain.AccountAuthenticationMethod.chatGpt
                  ? AccountAuthenticationMethod.chatGpt
                  : AccountAuthenticationMethod.apiKey,
              isOpenAiTemplate: draft.templateId == 'openai',
              chatGptLogin: _chatGptLoginPresentation(login),
              savedChatGptConnection: displayChatGptConnection(
                summary?.chatgptConnection,
              ),
              savedChatGptEmail: summary?.chatgptAccount?.email,
              chatGptCommandPending:
                  _chatGptAccountCommandPending || _chatGptLoginStart != null,
              protocolLabel: draft.protocol,
              geminiConnection: projectGeminiConnection(
                protocol: draft.protocol,
                templateId: draft.templateId,
                endpoint: draft.endpoint,
                canSwitchMode:
                    _key.creating &&
                    !_created &&
                    !_saving &&
                    catalog.template('gemini') != null &&
                    catalog.template('vertex-ai') != null,
                supportsModelDiscovery: template?.supportsModelDiscovery,
                hasBundledCatalog:
                    catalog
                        .modelCatalogs[template?.modelCatalogId]
                        ?.isNotEmpty ??
                    false,
              ),
              setDefaultOnCreate: _setDefaultOnCreate,
              showSetDefaultOnCreate: _key.creating,
              canChangeTemplate: _key.creating && !_created && !_saving,
              hasStoredCredential:
                  currentNative?.hasBearerToken ??
                  (_initialNative?.hasBearerToken == true ||
                      (_created &&
                          _baseline?.credential.trim().isNotEmpty == true)),
              credentialRequired:
                  _initialNative?.credentialRequired ??
                  template?.credentialEnv.isNotEmpty ??
                  false,
              responseIdleTimeout: AccountTextPresentation(
                raw: draft.responseIdleTimeout,
                error: draft.validateResponseIdleTimeout(_strings),
                helper: _strings['responseIdleTimeoutHelper'],
              ),
              showRemoteCompactionPolicy:
                  draft.hasResponsesModels ||
                  (catalog.modelCatalogs[template?.modelCatalogId]?.any(
                        (model) => model.wireApi == 'responses',
                      ) ??
                      false) ||
                  draft.rows.any(
                    (model) => model.wireApi == AccountWireApi.responses,
                  ),
              remoteCompactionPolicy: switch (draft.remoteCompactionPolicy) {
                account_domain.RemoteCompactionPolicy.auto =>
                  RemoteCompactionPolicy.auto,
                account_domain.RemoteCompactionPolicy.enabled =>
                  RemoteCompactionPolicy.enabled,
                account_domain.RemoteCompactionPolicy.disabled =>
                  RemoteCompactionPolicy.disabled,
              },
              dirty: _dirty,
              saving: _saving,
              canSave: canSave,
              canAddModel: !_finished,
              manualModels: [
                for (final row in draft.rows)
                  row
                      .presentation(
                        _strings,
                        _models.state.value.model(
                          AccountModelIdentity(
                            account: NativeAccountIdentity(_key.target.id),
                            modelId: row.id,
                          ),
                        ),
                        accountProtocol: draft.protocol,
                      )
                      .copyWith(canRemove: !_saving && !_unknownResult),
              ],
              declaredModels: [
                if (_key.creating && !_created && template != null)
                  for (final model in catalog.modelsFor(
                    template.modelCatalogId,
                  ))
                    AccountModelPresentation(
                      key: AccountModelKey(
                        account: _key.target,
                        modelId: model.modelId,
                      ),
                      name: model.displayName,
                      origin: AccountModelOrigin.bundled,
                      summary: model.description,
                    ),
              ],
              billing: AccountBillingPresentation(
                effective:
                    draft.billing ??
                    inferredBilling ??
                    const BillingPolicy.unknown(),
                inferred: inferredBilling,
                billingPolicyOverride: draft.billing,
                allowedOverrides: AccountBilling.values,
              ),
              error: error ?? validation ?? authenticationValidation,
            ),
      acp: _acpName == null
          ? null
          : AcpAccountEditorPresentation(
              editorId: _key.editorId,
              accountKey: _key.creating && !_created ? null : _key.target,
              templateName: acpKey?.templateId == null
                  ? ''
                  : _acp.templates.value.templates
                            .where(
                              (value) =>
                                  value.provider.wire == acpKey!.templateId,
                            )
                            .firstOrNull
                            ?.displayName ??
                        _initialAcp?.template?.wire ??
                        '',
              name: AccountTextPresentation(
                raw: _acpName!,
                error: _acpName!.trim().isEmpty
                    ? _strings['required']
                    : nameValidation,
              ),
              billing: AccountBillingPresentation(
                effective: _acpBillingPolicy ?? const BillingPolicy.unknown(),
                billingPolicyOverride: _acpBillingPolicy,
                allowedOverrides: AccountBilling.values,
                saving: _saving,
              ),
              source: _acpSource,
              command: _acpCommand,
              args: List.unmodifiable(_acpArgs),
              environment: List.unmodifiable(_acpEnvironment),
              enabled: _acpEnabled,
              detectionPhase: _detectionPending
                  ? AcpDetectionPhase.checking
                  : _detection?.isBusy == true
                  ? AcpDetectionPhase.values.byName(_detection!.state.name)
                  : _detectionUnknown
                  ? AcpDetectionPhase.failed
                  : _detectionIntent != _launchIntent
                  ? AcpDetectionPhase.idle
                  : AcpDetectionPhase.values.byName(
                      (_detection?.state ?? AcpLocalDetectionPhaseView.idle)
                          .name,
                    ),
              detectedProgram: _detectionIntent == _launchIntent
                  ? _detection?.program
                  : null,
              detectedVersion: _detectionIntent == _launchIntent
                  ? _detection?.version
                  : null,
              detectionError:
                  _detectionError ??
                  (_detectionIntent == _launchIntent
                      ? _detection?.failure?.message
                      : null),
              preparation: AcpAccountPresentation(
                phase: AcpPresentationPhase.idle,
                status: _strings['acp.idle'],
              ),
              prepared: prepared,
              dirty: _dirty,
              saving: _saving,
              canSave: canSave,
              saveAndConnect: _key.creating && !_created,
              error: error ?? validation,
            ),
    );
  }

  String _availableTemplateName(String templateName) {
    final baseName = templateName.trim();
    if (!_nameTaken(baseName)) return baseName;
    var suffix = 2;
    while (_nameTaken('$baseName$suffix')) {
      suffix++;
    }
    return '$baseName$suffix';
  }

  String? _nameValidation(String raw) =>
      _nameTaken(raw.trim()) ? _strings['accountNameDuplicate'] : null;

  bool _nameTaken(String candidate) {
    if (candidate.isEmpty) return false;
    return _accounts.state.value.accounts.any(
      (account) =>
          account.identity != domainIdentity(_key.target) &&
          account.name.trim() == candidate,
    );
  }

  void _changed() {
    if (!ref.mounted || _finished) return;
    if (_raw != null || _acpName != null) {
      final source = _accounts.state.value;
      if (source.stale ||
          (source.stamp != null &&
              _baselineOwnerEpoch != null &&
              source.stamp!.ownerEpoch != _baselineOwnerEpoch)) {
        _baselineInvalidated = true;
      }
      _baselineOwnerEpoch ??= source.stamp?.ownerEpoch;
    }
    _initialize();
    _publish();
  }

  void _publish() {
    if (ref.mounted && !_finished) state = AsyncData(_derive());
  }
}

ChatGptLoginSnapshot? _chatGptLoginPresentation(
  account_domain.ChatGptLoginSnapshot? snapshot,
) => snapshot == null
    ? null
    : ChatGptLoginSnapshot(
        phase: switch (snapshot.phase) {
          account_domain.ChatGptLoginPhase.preparing =>
            ChatGptLoginPhase.preparing,
          account_domain.ChatGptLoginPhase.awaitingBrowser =>
            ChatGptLoginPhase.awaitingBrowser,
          account_domain.ChatGptLoginPhase.exchangingCode =>
            ChatGptLoginPhase.exchangingCode,
          account_domain.ChatGptLoginPhase.succeeded =>
            ChatGptLoginPhase.succeeded,
          account_domain.ChatGptLoginPhase.cancelled =>
            ChatGptLoginPhase.cancelled,
          account_domain.ChatGptLoginPhase.failed => ChatGptLoginPhase.failed,
        },
        email: snapshot.account?.email,
        hasSubscriptionPermission:
            snapshot.account?.hasSubscriptionPermission ?? false,
        hasPendingRegistration: snapshot.pendingIssuedClientId != null,
        failure: switch (snapshot.failure?.code) {
          account_domain.ChatGptLoginFailureCode.authorizationDenied =>
            ChatGptLoginFailureCode.authorizationDenied,
          account_domain.ChatGptLoginFailureCode.invalidClient =>
            ChatGptLoginFailureCode.invalidClient,
          account_domain.ChatGptLoginFailureCode.browserUnavailable =>
            ChatGptLoginFailureCode.browserUnavailable,
          account_domain.ChatGptLoginFailureCode.expired =>
            ChatGptLoginFailureCode.expired,
          null => null,
          _ => ChatGptLoginFailureCode.other,
        },
      );
