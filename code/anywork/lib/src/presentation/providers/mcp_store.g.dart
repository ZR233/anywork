// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'mcp_store.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning

@ProviderFor(threadMcp)
final threadMcpProvider = ThreadMcpFamily._();

final class ThreadMcpProvider
    extends
        $FunctionalProvider<
          CanonicalClockState<ThreadMcpStateSnapshot>,
          CanonicalClockState<ThreadMcpStateSnapshot>,
          CanonicalClockState<ThreadMcpStateSnapshot>
        >
    with $Provider<CanonicalClockState<ThreadMcpStateSnapshot>> {
  ThreadMcpProvider._({
    required ThreadMcpFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'threadMcpProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$threadMcpHash();

  @override
  String toString() {
    return r'threadMcpProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  $ProviderElement<CanonicalClockState<ThreadMcpStateSnapshot>> $createElement(
    $ProviderPointer pointer,
  ) => $ProviderElement(pointer);

  @override
  CanonicalClockState<ThreadMcpStateSnapshot> create(Ref ref) {
    final argument = this.argument as String;
    return threadMcp(ref, argument);
  }

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(
    CanonicalClockState<ThreadMcpStateSnapshot> value,
  ) {
    return $ProviderOverride(
      origin: this,
      providerOverride:
          $SyncValueProvider<CanonicalClockState<ThreadMcpStateSnapshot>>(
            value,
          ),
    );
  }

  @override
  bool operator ==(Object other) {
    return other is ThreadMcpProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$threadMcpHash() => r'224276a26150e738889d1706dfff48e7053a4132';

final class ThreadMcpFamily extends $Family
    with
        $FunctionalFamilyOverride<
          CanonicalClockState<ThreadMcpStateSnapshot>,
          String
        > {
  ThreadMcpFamily._()
    : super(
        retry: null,
        name: r'threadMcpProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  ThreadMcpProvider call(String threadId) =>
      ThreadMcpProvider._(argument: threadId, from: this);

  @override
  String toString() => r'threadMcpProvider';
}
