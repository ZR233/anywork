// GENERATED CODE - DO NOT MODIFY BY HAND

part of 'acp_mcp_menu_view_model.dart';

// **************************************************************************
// RiverpodGenerator
// **************************************************************************

// GENERATED CODE - DO NOT MODIFY BY HAND
// ignore_for_file: type=lint, type=warning
/// ACP 会话菜单的 MCP 命令状态。
///
/// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
/// 键与准入规则和 Native 菜单共用，避免两套冲突判定。

@ProviderFor(AcpMcpMenuViewModel)
final acpMcpMenuViewModelProvider = AcpMcpMenuViewModelFamily._();

/// ACP 会话菜单的 MCP 命令状态。
///
/// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
/// 键与准入规则和 Native 菜单共用，避免两套冲突判定。
final class AcpMcpMenuViewModelProvider
    extends
        $NotifierProvider<
          AcpMcpMenuViewModel,
          ({Map<String, String> errors, Set<String> pending})
        > {
  /// ACP 会话菜单的 MCP 命令状态。
  ///
  /// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
  /// 键与准入规则和 Native 菜单共用，避免两套冲突判定。
  AcpMcpMenuViewModelProvider._({
    required AcpMcpMenuViewModelFamily super.from,
    required String super.argument,
  }) : super(
         retry: null,
         name: r'acpMcpMenuViewModelProvider',
         isAutoDispose: true,
         dependencies: null,
         $allTransitiveDependencies: null,
       );

  @override
  String debugGetCreateSourceHash() => _$acpMcpMenuViewModelHash();

  @override
  String toString() {
    return r'acpMcpMenuViewModelProvider'
        ''
        '($argument)';
  }

  @$internal
  @override
  AcpMcpMenuViewModel create() => AcpMcpMenuViewModel();

  /// {@macro riverpod.override_with_value}
  Override overrideWithValue(
    ({Map<String, String> errors, Set<String> pending}) value,
  ) {
    return $ProviderOverride(
      origin: this,
      providerOverride:
          $SyncValueProvider<
            ({Map<String, String> errors, Set<String> pending})
          >(value),
    );
  }

  @override
  bool operator ==(Object other) {
    return other is AcpMcpMenuViewModelProvider && other.argument == argument;
  }

  @override
  int get hashCode {
    return argument.hashCode;
  }
}

String _$acpMcpMenuViewModelHash() =>
    r'e129173cb50382452a98d6e8684c8b48c809be59';

/// ACP 会话菜单的 MCP 命令状态。
///
/// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
/// 键与准入规则和 Native 菜单共用，避免两套冲突判定。

final class AcpMcpMenuViewModelFamily extends $Family
    with
        $ClassFamilyOverride<
          AcpMcpMenuViewModel,
          ({Map<String, String> errors, Set<String> pending}),
          ({Map<String, String> errors, Set<String> pending}),
          ({Map<String, String> errors, Set<String> pending}),
          String
        > {
  AcpMcpMenuViewModelFamily._()
    : super(
        retry: null,
        name: r'acpMcpMenuViewModelProvider',
        dependencies: null,
        $allTransitiveDependencies: null,
        isAutoDispose: true,
      );

  /// ACP 会话菜单的 MCP 命令状态。
  ///
  /// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
  /// 键与准入规则和 Native 菜单共用，避免两套冲突判定。

  AcpMcpMenuViewModelProvider call(String threadId) =>
      AcpMcpMenuViewModelProvider._(argument: threadId, from: this);

  @override
  String toString() => r'acpMcpMenuViewModelProvider';
}

/// ACP 会话菜单的 MCP 命令状态。
///
/// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
/// 键与准入规则和 Native 菜单共用，避免两套冲突判定。

abstract class _$AcpMcpMenuViewModel
    extends $Notifier<({Map<String, String> errors, Set<String> pending})> {
  late final _$args = ref.$arg as String;
  String get threadId => _$args;

  ({Map<String, String> errors, Set<String> pending}) build(String threadId);
  @$mustCallSuper
  @override
  WhenComplete runBuild() {
    final ref =
        this.ref
            as $Ref<
              ({Map<String, String> errors, Set<String> pending}),
              ({Map<String, String> errors, Set<String> pending})
            >;
    final element =
        ref.element
            as $ClassProviderElement<
              AnyNotifier<
                ({Map<String, String> errors, Set<String> pending}),
                ({Map<String, String> errors, Set<String> pending})
              >,
              ({Map<String, String> errors, Set<String> pending}),
              Object?,
              Object?
            >;
    return element.handleCreate(ref, () => build(_$args));
  }
}
