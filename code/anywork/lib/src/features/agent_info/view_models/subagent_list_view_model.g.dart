// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'subagent_list_view_model.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// The visible conversation owns the observations. Never open a child or
/// request its timeline just to display a row in the sidebar.

@ProviderFor(SubagentListViewModel)
final subagentListViewModelProvider = SubagentListViewModelFamily._();

/// The visible conversation owns the observations. Never open a child or
/// request its timeline just to display a row in the sidebar.
final class SubagentListViewModelProvider
    extends $NotifierProvider<SubagentListViewModel, SubagentListData> {
  /// The visible conversation owns the observations. Never open a child or
  /// request its timeline just to display a row in the sidebar.
  SubagentListViewModelProvider._({
    required SubagentListViewModelFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'subagentListViewModelProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$subagentListViewModelHash();

  @override
  String toString() {
    return r'subagentListViewModelProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  SubagentListViewModel create() => SubagentListViewModel();

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(SubagentListData value) {
    return $ProviderOverride(
      origin: this,
      providerOverride: $SyncValueProvider<SubagentListData>(value),
    );
  }

  @override
  bool operator ==(Object other) {
    return other is SubagentListViewModelProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$subagentListViewModelHash() =>
    r'13da4a8d2b391aa0f52939998eb22554ed41ef12';

/// The visible conversation owns the observations. Never open a child or
/// request its timeline just to display a row in the sidebar.

final class SubagentListViewModelFamily extends $Family
    with
        $ClassFamilyOverride<
          SubagentListViewModel,
          SubagentListData,
          SubagentListData,
          SubagentListData,
          String
        > {
  SubagentListViewModelFamily._()
    : super(
        retry: null,
        name: r'subagentListViewModelProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// The visible conversation owns the observations. Never open a child or
  /// request its timeline just to display a row in the sidebar.

  SubagentListViewModelProvider call(String threadId) =>
      SubagentListViewModelProvider._(argument: threadId, from: this);

  @override
  String toString() => r'subagentListViewModelProvider';
}

/// The visible conversation owns the observations. Never open a child or
/// request its timeline just to display a row in the sidebar.

abstract class _$SubagentListViewModel extends $Notifier<SubagentListData> {
  late final _$args = ref.$arg as String;
  String get threadId => _$args;

  SubagentListData build(String threadId);
  @$mustCallSuper
  @override
  WhenComplete runBuild() {
    final ref = this.ref as $Ref<SubagentListData, SubagentListData>;
    final element =
        ref.element
            as $ClassProviderElement<
              AnyNotifier<SubagentListData, SubagentListData>,
              SubagentListData,
              Object?,
              Object?
            >;
    return element.handleCreate(ref, () => build(_$args));
  }
}
