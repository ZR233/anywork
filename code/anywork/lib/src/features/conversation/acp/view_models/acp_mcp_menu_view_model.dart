import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/mcp_store.dart'
    show threadMcpProvider;
import '../../../status/started_mcp_section.dart' show mcpReconnectKey;

part 'acp_mcp_menu_view_model.g.dart';

/// ACP 会话菜单的 MCP 命令状态。
///
/// 只持有菜单内的在途与错误，连接事实仍由 Client 的 Thread MCP 镜像提供；
/// 键与准入规则和 Native 菜单共用，避免两套冲突判定。
@riverpod
class AcpMcpMenuViewModel extends _$AcpMcpMenuViewModel {
  final _pending = <String>{};
  final _errors = <String, String>{};
  void Function()? _closeRetention;

  /// 当前会话实例代次。
  ///
  /// Thread MCP 的权威活跃事实每跨越一次 owner 边界（出现或退出）即换一代：同
  /// `threadId` 重开会先关闭旧实例再发布新实例，因此命令结果只对发起它的那一代
  /// 有效。切换会话由 family 参数区分，不需要在这里清理。
  int _instance = 0;

  @override
  ({Set<String> pending, Map<String, String> errors}) build(String threadId) {
    ref.listen(threadMcpProvider(threadId), (previous, next) {
      final wasActive = previous?.value?.active ?? false;
      final isActive = next.value?.active ?? false;
      if (wasActive == isActive) return;
      _instance += 1;
      if (_errors.isEmpty) return;
      // 上一代实例已经退出，它遗留的错误不再描述当前菜单。
      _errors.clear();
      if (ref.mounted) _publish();
    });
    return (
      pending: Set<String>.unmodifiable(_pending),
      errors: Map<String, String>.unmodifiable(_errors),
    );
  }

  Future<void> reconnect([String? serverId]) async {
    final key = mcpReconnectKey(serverId);
    // 同一键只受理一次：双击或与全部重连冲突的请求直接丢弃。
    if (!_pending.add(key)) return;
    // 命令真正完成前保持存活；关闭菜单不取消 Client 的共享命令。
    _closeRetention ??= ref.keepAlive().close;
    _errors.remove(key);
    _publish();
    // 失败只在发起它的同一会话实例中成立：命令是跨层的异步结果，旧实例的错误不能
    // 显示在同 threadId 重开后的新实例上。
    final instance = _instance;
    try {
      await ref
          .read(anyworkClientProvider)
          .directoryCommands
          .reconnectThreadMcp(threadId: threadId, serverId: serverId);
    } catch (error) {
      if (instance == _instance) _errors[key] = error.toString();
    } finally {
      _pending.remove(key);
      if (ref.mounted) _publish();
      if (_pending.isEmpty) {
        _closeRetention?.call();
        _closeRetention = null;
      }
    }
  }

  void _publish() {
    state = (
      pending: Set<String>.unmodifiable(_pending),
      errors: Map<String, String>.unmodifiable(_errors),
    );
  }
}
