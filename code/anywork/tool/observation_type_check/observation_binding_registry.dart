/// Runtime counterpart of the generation-time check: generated glue must build
/// the observation bindings **as a list first**, verify uniqueness with the real
/// Dart `Type`, and only then construct the lookup map.
///
/// This file deliberately imports nothing from `package:analyzer`: it is emitted
/// into / reused by runtime glue, not by the generator.
library;

/// One generated observation binding.
final class ObservationBinding<T> {
  const ObservationBinding({
    required this.exportId,
    required this.type,
    required this.value,
  });

  final String exportId;
  final Type type;
  final T value;
}

/// One pair of bindings that share the same runtime `Type`.
final class DuplicateObservationBinding {
  const DuplicateObservationBinding({
    required this.type,
    required this.firstExportId,
    required this.duplicateExportId,
  });

  final Type type;
  final String firstExportId;
  final String duplicateExportId;

  @override
  String toString() => '$firstExportId and $duplicateExportId share Type $type';
}

/// Result of the list-first uniqueness check.
final class ObservationBindingTypeReport {
  const ObservationBindingTypeReport(this.duplicates);

  final List<DuplicateObservationBinding> duplicates;

  bool get isUnique => duplicates.isEmpty;
}

/// Thrown before any map is built when two bindings share a runtime `Type`.
final class DuplicateObservationBindingType implements Exception {
  const DuplicateObservationBindingType(this.duplicates);

  final List<DuplicateObservationBinding> duplicates;

  @override
  String toString() => 'duplicate observation types: ${duplicates.join(', ')}';
}

/// Compares every binding against the earlier ones using `Type ==`, so a later
/// entry can never overwrite an earlier one silently.
ObservationBindingTypeReport checkObservationBindingTypes<T>(
  List<ObservationBinding<T>> bindings,
) {
  final seen = <Type, String>{};
  final duplicates = <DuplicateObservationBinding>[];
  for (final binding in bindings) {
    final first = seen[binding.type];
    if (first != null) {
      duplicates.add(
        DuplicateObservationBinding(
          type: binding.type,
          firstExportId: first,
          duplicateExportId: binding.exportId,
        ),
      );
    } else {
      seen[binding.type] = binding.exportId;
    }
  }
  return ObservationBindingTypeReport(List.unmodifiable(duplicates));
}

/// Validates first, then builds the map. Throws [DuplicateObservationBindingType]
/// when the list is not unique; no partially built map escapes.
Map<Type, T> buildObservationBindingMap<T>(
  List<ObservationBinding<T>> bindings,
) {
  final report = checkObservationBindingTypes(bindings);
  if (!report.isUnique) {
    throw DuplicateObservationBindingType(report.duplicates);
  }
  return {for (final binding in bindings) binding.type: binding.value};
}
