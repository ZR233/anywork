import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../state/acp_model_reference_presentation.dart';
import '../state/acp_view_state.dart';
import '../view_models/acp_model_reference_provider.dart';

/// Resolves only the current account and current server-declared model choices.
Map<String, AcpModelReferencePresentation> watchAcpModelReferences(
  WidgetRef ref,
  String? accountId,
  List<AcpConfigControlPresentation> controls,
) {
  final modelIds = <String>{
    for (final control in controls)
      if (control is AcpSelectConfigControl &&
          control.category == AcpConfigCategoryKind.model) ...[
        ...control.flatOptions.map((choice) => choice.value),
        for (final group in control.groups)
          ...group.options.map((choice) => choice.value),
      ],
  };
  if (accountId == null || modelIds.isEmpty) return const {};
  final result = ref.watch(
    acpModelReferencesProvider(AcpModelReferenceKey(accountId, modelIds)),
  );
  return result.isLoading || result.hasError
      ? const {}
      : result.value ?? const {};
}
