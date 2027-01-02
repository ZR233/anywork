import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/model_directory.dart';

enum ChatModelSetupStep {
  loading,
  retry,
  addAccount,
  chooseModel,
  addModel,
  enableAccount,
  fixAccount,
  addKey,
  reselectModel,
}

/// The next explicit step, not a fallback route or a settings mutation.
final class ChatModelSetup {
  const ChatModelSetup(
    this.step, {
    this.accountId,
    this.problem,
    this.unavailableModelId,
  });

  final ChatModelSetupStep step;
  final String? accountId;
  final String? problem;
  final String? unavailableModelId;
}

ChatModelSetup? resolveChatModelSetup({
  required bool settingsLoaded,
  required AccountsState accounts,
  required ModelDirectoryState directory,
  required String? accountId,
  required String? modelId,
  bool routeRejected = false,
}) {
  if (!settingsLoaded) return const ChatModelSetup(ChatModelSetupStep.loading);
  if (accounts.failure case final failure?) {
    if (!accounts.loaded || accounts.accounts.isEmpty) {
      return ChatModelSetup(ChatModelSetupStep.retry, problem: failure.message);
    }
  }
  if (!accounts.loaded || accounts.loading) {
    return const ChatModelSetup(ChatModelSetupStep.loading);
  }
  final native = accounts.accounts
      .where((account) => account.identity is NativeAccountIdentity)
      .toList();
  final options = usableChatModelAccounts(accounts, directory);
  if (native.isEmpty) {
    return const ChatModelSetup(ChatModelSetupStep.addAccount);
  }
  final selected = native
      .where((account) => account.identity.accountId == accountId)
      .firstOrNull;
  if (selected != null) {
    final repair = _repairAccount(selected);
    if (repair != null) return repair;
    final catalog = directory.accounts[selected.identity];
    final unresolved = _unresolvedCatalog(selected, catalog);
    if (unresolved != null) return unresolved;
    if (modelId?.isNotEmpty == true &&
        options.any(
          (account) =>
              account.id == accountId &&
              account
                  .modelsFor(type: ModelType.text)
                  .any((model) => model.modelId == modelId),
        ) &&
        !routeRejected) {
      return null;
    }
  }

  if (options.isNotEmpty) {
    final reselect = modelId?.isNotEmpty == true;
    return ChatModelSetup(
      reselect
          ? ChatModelSetupStep.reselectModel
          : ChatModelSetupStep.chooseModel,
      unavailableModelId: reselect ? modelId : null,
    );
  }
  final ready = native.where((account) => _repairAccount(account) == null);
  final candidates = selected != null
      ? [selected]
      : [
          ...ready.where((account) => account.isDefault),
          ...ready.where((account) => !account.isDefault),
        ];
  ChatModelSetup? unresolved;
  AccountSummary? canAddModel;
  for (final account in candidates) {
    final catalog = directory.accounts[account.identity];
    final pending = _unresolvedCatalog(account, catalog);
    if (pending != null) {
      if (unresolved == null || pending.step == ChatModelSetupStep.loading) {
        unresolved = pending;
      }
      continue;
    }
    if (account.capabilities.editModels) canAddModel ??= account;
  }
  if (unresolved != null) return unresolved;
  if (canAddModel != null) {
    return ChatModelSetup(
      ChatModelSetupStep.addModel,
      accountId: canAddModel.identity.accountId,
    );
  }
  final repairTarget = _preferredAccount(native);
  return _repairAccount(repairTarget) ??
      ChatModelSetup(
        ChatModelSetupStep.fixAccount,
        accountId: repairTarget.identity.accountId,
      );
}

List<ModelSelectionAccount> usableChatModelAccounts(
  AccountsState accounts,
  ModelDirectoryState directory,
) => modelSelectionAccounts(accounts, directory)
    .where((entry) {
      final summary = accounts.account(NativeAccountIdentity(entry.id));
      return summary != null &&
          _repairAccount(summary) == null &&
          entry
              .modelsFor(type: ModelType.text)
              .any((model) => model.modelId.isNotEmpty);
    })
    .toList(growable: false);

ChatModelSetup? _repairAccount(AccountSummary account) {
  final id = account.identity.accountId;
  if (account.nativeEnabled == false) {
    return ChatModelSetup(ChatModelSetupStep.enableAccount, accountId: id);
  }
  if (account.chatgptConnection case final connection?
      when connection != ChatGptConnectionState.connectedWithSubscription) {
    return ChatModelSetup(ChatModelSetupStep.fixAccount, accountId: id);
  }
  if (account.credentialReady == false) {
    return ChatModelSetup(ChatModelSetupStep.addKey, accountId: id);
  }
  return null;
}

ChatModelSetup? _unresolvedCatalog(
  AccountSummary account,
  AccountResource<AccountModelCatalog>? catalog,
) {
  final id = account.identity.accountId;
  if (catalog?.failure case final failure? when catalog?.loaded != true) {
    return ChatModelSetup(
      ChatModelSetupStep.retry,
      accountId: id,
      problem: failure.message,
    );
  }
  if (catalog?.loaded != true) {
    return ChatModelSetup(ChatModelSetupStep.loading, accountId: id);
  }
  return null;
}

AccountSummary _preferredAccount(List<AccountSummary> accounts) =>
    accounts.where((account) => account.isDefault).firstOrNull ??
    accounts.first;
