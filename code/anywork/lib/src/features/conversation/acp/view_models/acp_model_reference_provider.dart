import 'package:anywork_client/acp.dart';
import 'package:flutter/foundation.dart' show listEquals;
import 'package:riverpod/riverpod.dart';

import '../../../../presentation/providers/account_domains.dart';
import '../state/acp_model_reference_presentation.dart';

/// Stable value key for one account and an immutable set of exact model IDs.
final class AcpModelReferenceKey {
  AcpModelReferenceKey(this.accountId, Iterable<String> modelIds)
    : modelIds = List.unmodifiable(modelIds.toSet().toList()..sort());

  final String accountId;
  final List<String> modelIds;

  @override
  bool operator ==(Object other) =>
      other is AcpModelReferenceKey &&
      accountId == other.accountId &&
      listEquals(modelIds, other.modelIds);

  @override
  int get hashCode => Object.hash(accountId, Object.hashAll(modelIds));
}

Map<String, AcpModelReferencePresentation> mapAcpModelReferences(
  Iterable<AcpModelReference> references,
) {
  AcpReferenceRatePresentation? rate(AcpReferenceRate? value) => value == null
      ? null
      : AcpReferenceRatePresentation(value.input, value.output, value.source);
  return {
    for (final reference in references)
      reference.modelId: AcpModelReferencePresentation(
        quote: rate(reference.quote),
        planner: rate(reference.planner),
        executor: rate(reference.executor),
      ),
  };
}

final acpModelReferencesProvider = FutureProvider.autoDispose
    .family<Map<String, AcpModelReferencePresentation>, AcpModelReferenceKey>((
      ref,
      key,
    ) async {
      final revision = ref.watch(
        accountsStateProvider.select((state) {
          for (final account in state.accounts) {
            if (account.identity == AcpAccountIdentity(key.accountId)) {
              return account.acpConnectionRevision;
            }
          }
          return null;
        }),
      );
      if (revision == null) return const {};
      final service = ref.watch(acpServiceProvider);
      final references = await service.readModelReferences(
        account: AcpAccountIdentity(key.accountId),
        modelIds: key.modelIds,
      );
      return mapAcpModelReferences(references);
    });
