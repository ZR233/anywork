import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/account_usage.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/app_graph.dart';
import 'observe_client.dart';
import 'use_client_resource.dart';

final accountsRepositoryProvider = Provider<AccountsRepository>(
  (ref) => ref.read(appGraphProvider).accounts,
);
final modelsRepositoryProvider = Provider<ModelsRepository>(
  (ref) => ref.read(appGraphProvider).models,
);
final accountUsageRepositoryProvider = Provider<AccountUsageRepository>(
  (ref) => ref.read(appGraphProvider).accountUsage,
);
final acpServiceProvider = Provider<AcpService>(
  (ref) => ref.read(appGraphProvider).acp,
);

final accountsStateProvider = Provider.autoDispose<AccountsState>((ref) {
  final accounts = ref.read(accountsRepositoryProvider);
  return observeClient(ref, accounts.state, (_) => ref.invalidateSelf());
});

/// Name-only consumers do not need the model directory or account details.
final accountSummariesProvider = Provider.autoDispose<AccountsState>((ref) {
  ref.watch(_accountSummariesDemandProvider);
  return ref.watch(accountsStateProvider);
});

// Keep the lease alive across state publications. If the last consumer
// releases it on every update, reopening can itself publish a new snapshot.
final _accountSummariesDemandProvider = Provider.autoDispose<void>((ref) {
  useClientResource(
    ref,
    () => ref.read(accountsRepositoryProvider).observeSummaries(),
    owner: 'account-summaries',
  );
});

final accountDisplayNamesProvider = Provider.autoDispose<Map<String, String>>((
  ref,
) {
  final accounts = ref.watch(accountSummariesByIdProvider);
  return Map.unmodifiable({
    for (final entry in accounts.entries)
      if (entry.value.name.trim().isNotEmpty)
        entry.key: entry.value.name.trim(),
  });
});

/// Some historical data has a bare ID, without the Native/ACP discriminator.
/// Do not attribute it to whichever account happened to load last.
final accountSummariesByIdProvider =
    Provider.autoDispose<Map<String, AccountSummary>>((ref) {
      final accounts = ref.watch(accountSummariesProvider).accounts;
      final summaries = <String, AccountSummary>{};
      final seen = <String>{};
      for (final account in accounts) {
        final id = account.identity.accountId;
        if (seen.add(id)) {
          summaries[id] = account;
        } else {
          summaries.remove(id);
        }
      }
      return Map.unmodifiable(summaries);
    });

final _modelSelectionDemandProvider = Provider.autoDispose<void>((ref) {
  ref.watch(_accountSummariesDemandProvider);
  useClientResource(
    ref,
    () => ref.read(modelsRepositoryProvider).observeDirectory(),
    owner: 'model-selection-directory',
  );
});

final modelDirectoryStateProvider = Provider.autoDispose<ModelDirectoryState>((
  ref,
) {
  final models = ref.read(modelsRepositoryProvider);
  return observeClient(ref, models.state, (_) => ref.invalidateSelf());
});

/// Shared selectors request the directory explicitly. Merely watching an
/// account list does not materialize every account's model descriptors.
final modelSelectionAccountsProvider =
    Provider.autoDispose<List<ModelSelectionAccount>>((ref) {
      ref.watch(_modelSelectionDemandProvider);
      final accounts = ref.watch(accountsStateProvider);
      final directory = ref.watch(modelDirectoryStateProvider);
      return modelSelectionAccounts(accounts, directory);
    });

final accountUsageStateProvider =
    Provider.autoDispose<
      AccountResource<Map<NativeAccountIdentity, AccountUsageObservation>>
    >((ref) {
      final usage = ref.read(accountUsageRepositoryProvider);
      return observeClient(ref, usage.state, (_) => ref.invalidateSelf());
    });

/// Transport diagnostics remain separate from canonical provider health.
final accountUsageQueryFailuresProvider =
    Provider.autoDispose<Map<NativeAccountIdentity, StudioFailure>>((ref) {
      final usage = ref.read(accountUsageRepositoryProvider);
      return observeClient(
        ref,
        usage.queryFailures,
        (_) => ref.invalidateSelf(),
      );
    });

final acpAuthStateProvider =
    Provider.autoDispose<AccountResource<AcpAuthSnapshotView>>((ref) {
      final service = ref.read(acpServiceProvider);
      return observeClient(ref, service.auth, (_) => ref.invalidateSelf());
    });

final acpInstallStateProvider =
    Provider.autoDispose<AccountResource<AcpInstallSnapshotView>>((ref) {
      final service = ref.read(acpServiceProvider);
      return observeClient(ref, service.install, (_) => ref.invalidateSelf());
    });
