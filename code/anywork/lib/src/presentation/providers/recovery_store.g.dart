// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'recovery_store.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// Read-only projection for shell consumers; the typed Client owns the state.

@ProviderFor(recoveryStore)
final recoveryStoreProvider = RecoveryStoreProvider._();

/// Read-only projection for shell consumers; the typed Client owns the state.

final class RecoveryStoreProvider
    extends
        $FunctionalProvider<
          CanonicalClockState<RecoveryStateSnapshot>,
          CanonicalClockState<RecoveryStateSnapshot>,
          CanonicalClockState<RecoveryStateSnapshot>
        >
    with $Provider<CanonicalClockState<RecoveryStateSnapshot>> {
  /// Read-only projection for shell consumers; the typed Client owns the state.
  RecoveryStoreProvider._()
    : super(
        from: null,
        argument: null,
        retry: null,
        name: r'recoveryStoreProvider',
        isAutoDispose: true,
        dependencies: null,
        $allTransitiveDependencies: null,
      );

  @override
  String debugGetCreateSourceHash() => _$recoveryStoreHash();

  @$internal
  @override
  $ProviderElement<CanonicalClockState<RecoveryStateSnapshot>> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  CanonicalClockState<RecoveryStateSnapshot> create(Ref ref) {
    return recoveryStore(ref);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(CanonicalClockState<RecoveryStateSnapshot> value) {
    return $ProviderOverride(
      origin: this,
      providerOverride:
          $SyncValueProvider<CanonicalClockState<RecoveryStateSnapshot>>(value),
    );
  }
}

String _$recoveryStoreHash() => r'3bd53eb3e1108bba37b10848b2634f5218ed5833';
