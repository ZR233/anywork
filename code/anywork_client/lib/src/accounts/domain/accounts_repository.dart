import '../../statistics/agent/domain/agent_statistics_models.dart'
    show BillingPolicy;
import '../../contracts/stamps.dart';
import '../../commands/mutation_board.dart';
import '../../lifecycle/client_resource.dart';
import '../../observation/latest_value.dart';
import 'account_identity.dart';
import 'account_intents.dart';
import 'account_values.dart';
import 'account_authentication.dart';

/// Releasing display demand never cancels a previously admitted mutation.
abstract interface class AccountDemand implements ClientLease {}

/// All settings writes return this operation's frozen failure after admission;
/// errors before admission still throw. A normal return may still be pending.
abstract interface class AccountsRepository {
  ValueObservation<AccountsState> get state;
  ValueObservation<AccountResource<AccountDetails>> details(
    AccountIdentity identity,
  );
  ValueObservation<AccountResource<ChatGptLoginSnapshot>> chatGptLogin(
    String loginId,
  );
  AccountDemand registerChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
  });
  AccountDemand observeChatGptLogin(String loginId);
  Future<ChatGptLoginSnapshot> startChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
    bool confirmLegacyRebind = false,
    bool requestPlanConsent = false,
  });

  /// Discards only an unverified registration, not a saved identity.
  Future<void> discardChatGptPendingRegistration(String accountId);

  /// The receipt says whether remote revocation was confirmed. Account state
  /// still comes from the account summaries and details observations.
  Future<ChatGptSignOutResult> signOutChatGpt(String accountId);

  Future<ChatGptLoginSnapshot> cancelChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
  });
  AccountDemand observeSummaries();
  AccountDemand observeDetails(AccountIdentity identity);
  Future<void> loadTemplates();
  Future<OperationState> create(
    CreateAccountCommand command, {
    DraftStamp? draft,
  });
  Future<OperationState> patch(
    PatchAccountCommand command, {
    DraftStamp? draft,
  });
  Future<OperationState> remove(
    NativeAccountIdentity identity, {
    NativeAccountIdentity? replacement,
  });
  Future<OperationState> setDefault(NativeAccountIdentity identity);
  Future<OperationState> setBillingPolicy(
    NativeAccountIdentity identity,
    BillingPolicy? policy,
  );
}
