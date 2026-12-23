import 'package:anywork_client/studio_client.dart';
import 'package:freezed_annotation/freezed_annotation.dart';

part 'started_items_state.freezed.dart';

enum StartedServiceStatus {
  checking,
  loading,
  probing,
  starting,
  initializing,
  connecting,
  stopping,
  indexing,
  busy,
  ready,
  failed,
  disabled,
  unsupported,
}

@freezed
abstract class StartedService with _$StartedService {
  const factory StartedService({
    required String id,
    required String name,
    required StartedServiceStatus status,
    // MCP 运行的真实事实：工具数、有效来源与执行位置。LSP 等其它服务不填。
    int? toolCount,
    McpEffectiveSource? source,
    McpExecutionLocation? location,
    int? percentage,
    String? diagnostic,
    @Default(true) bool canReconnect,
  }) = _StartedService;
}

@freezed
abstract class StartedItemsState with _$StartedItemsState {
  const factory StartedItemsState({
    @Default(<ActiveSkill>[]) List<ActiveSkill> skills,
    @Default(0) int skillsTotal,
    @Default(false) bool skillsHasMore,
    @Default(false) bool skillsLoading,
    @Default(0) int mcpStateTotal,
    @Default(false) bool mcpStateHasMore,
    @Default(false) bool mcpStateLoading,
    @Default(0) int lspStateTotal,
    @Default(false) bool lspStateHasMore,
    @Default(false) bool lspStateLoading,
    @Default(<StartedService>[]) List<StartedService> mcp,
    @Default(<StartedService>[]) List<StartedService> lsp,
    required DomainSyncStatus mcpSync,
    required DomainSyncStatus lspSync,
    @Default(<String>{}) Set<String> pending,
    @Default(<String, String>{}) Map<String, String> errors,
  }) = _StartedItemsState;
}
