import 'package:anywork_client/studio_client.dart'
    show
        DomainSyncPhase,
        McpEffectiveSource,
        HostRemoteStreamableHttpMcpExecutionLocation,
        SshRemoteMcpExecutionLocation,
        SshRemoteStreamableHttpMcpExecutionLocation,
        DomainSyncStatus,
        ThreadMcpLifecycleKind,
        ThreadMcpServerState;
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/resource_labels.dart';
import '../../shared/studio_driver_keys.dart';
import 'started_items_state.dart';

/// MCP 重连命令键。全部重连与单项重连共用一套键，Native 与 ACP 一致。
String mcpReconnectKey(String? serverId) =>
    serverId == null ? 'mcp' : 'mcp:$serverId';

/// 在途裁决：全部重连在途时不再受理任何 MCP 命令；单项在途时挡住该项与
/// 全部重连，避免两条冲突命令并发改写同一 owner。
bool mcpReconnectBlocked(Set<String> pending, String? serverId) {
  if (pending.contains('mcp')) return true;
  if (serverId == null) {
    return pending.any((key) => key.startsWith('mcp:'));
  }
  return pending.contains(mcpReconnectKey(serverId));
}

/// 运行快照到显示行的唯一映射：保留生命周期、工具数、来源、位置与真实消息。
StartedService startedMcpService(ThreadMcpServerState server) => StartedService(
  id: server.id,
  name: server.id,
  status: switch (server.lifecycle) {
    ThreadMcpLifecycleKind.available => StartedServiceStatus.ready,
    ThreadMcpLifecycleKind.connecting => StartedServiceStatus.connecting,
    ThreadMcpLifecycleKind.shuttingDown => StartedServiceStatus.stopping,
    ThreadMcpLifecycleKind.unavailable => StartedServiceStatus.failed,
    ThreadMcpLifecycleKind.unsupported => StartedServiceStatus.unsupported,
  },
  toolCount: server.toolCount,
  source: server.effectiveSource,
  location: server.executionLocation,
  diagnostic: server.message,
);

/// 行内事实：来源、执行位置与工具数，缺失项不补造。
///
/// 工具数只表达真实声明数量，0 个工具仍是可用的已连接状态。
String? startedMcpServiceDetail(BuildContext context, StartedService service) {
  final count = service.toolCount;
  final parts = <String>[
    if (service.source == McpEffectiveSource.inheritedHostServer ||
        service.source == McpEffectiveSource.inheritedHostBuiltin)
      context.l10n.mcpInherited,
    if (service.source == McpEffectiveSource.hostServer) context.l10n.mcpCustom,
    if (service.source == McpEffectiveSource.sshOverrideServer ||
        service.source == McpEffectiveSource.sshOverrideBuiltin)
      'SSH',
    if (service.location is HostRemoteStreamableHttpMcpExecutionLocation ||
        service.location is SshRemoteStreamableHttpMcpExecutionLocation)
      'HTTP',
    if (service.location
        case SshRemoteMcpExecutionLocation(:final sshAlias) ||
            SshRemoteStreamableHttpMcpExecutionLocation(:final sshAlias))
      sshAlias,
    if (count != null) context.l10n.statusMcpToolCount(count),
  ];
  return parts.isEmpty ? null : parts.join(' · ');
}

bool _isComputer(StartedService server) =>
    server.id == 'dsh_cua' && server.source == McpEffectiveSource.hostBuiltin;

/// 共享 MCP 分区。只渲染调用方给出的真实事实与命令准入结果，不持有主题、
/// 不推断连接状态，也不读取 Native 会话源。
class StartedMcpSection extends StatelessWidget {
  const StartedMcpSection({
    required this.services,
    required this.sync,
    this.total,
    this.emptyLabel,
    this.pending = const <String>{},
    this.errors = const <String, String>{},
    this.onRetrySync,
    this.hasMore = false,
    this.loadingMore = false,
    this.onLoadMore,
    this.onReconnect,
    this.onReconnectAll,
    this.showDivider = true,
    super.key,
  });

  final List<StartedService> services;
  final DomainSyncStatus sync;
  final int? total;

  /// 无服务行时的真实说明。调用方只在能如实说明时提供（已加载且确认为空，
  /// 或明确未活动/不可用），不要用“0 个服务”替代尚未观察到的状态。
  final String? emptyLabel;
  final Set<String> pending;
  final Map<String, String> errors;

  /// 同步失败时重新取得该分区事实的入口；没有它时不渲染重试，不伪造其他命令。
  final VoidCallback? onRetrySync;
  final bool hasMore;
  final bool loadingMore;
  final VoidCallback? onLoadMore;
  final void Function(String serverId)? onReconnect;
  final VoidCallback? onReconnectAll;
  final bool showDivider;

  @override
  Widget build(BuildContext context) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      StartedGroupHeading(
        title: context.l10n.statusMcpSection,
        count: sync.isReady ? total : null,
        sync: sync,
        action: onRetrySync == null && onReconnectAll == null
            ? null
            : Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (onRetrySync != null)
                    IconButton(
                      key: StudioDriverKeys.mcpSyncRetry,
                      tooltip: context.l10n.sidebarRetry,
                      visualDensity: VisualDensity.compact,
                      constraints: const BoxConstraints.tightFor(
                        width: 32,
                        height: 32,
                      ),
                      padding: EdgeInsets.zero,
                      style: IconButton.styleFrom(
                        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      ),
                      onPressed: onRetrySync,
                      icon: const Icon(Icons.refresh, size: 16),
                    ),
                  if (onReconnectAll != null)
                    StartedReconnectButton(
                      key: StudioDriverKeys.mcpResetAll,
                      pending: pending.contains('mcp'),
                      error: errors['mcp'],
                      onPressed: mcpReconnectBlocked(pending, null)
                          ? null
                          : onReconnectAll,
                    ),
                ],
              ),
      ),
      if (services.isEmpty && emptyLabel != null)
        StartedEmptyRow(label: emptyLabel!),
      for (final server in services)
        StartedServiceRow(
          key: StudioDriverKeys.mcpServerRow(server.id),
          icon: _isComputer(server)
              ? Icons.desktop_windows_outlined
              : Icons.hub_outlined,
          name: _isComputer(server) ? context.l10n.mcpComputer : server.name,
          labels: ResourceLabel.mcp(server.source, server.location),
          detail: startedMcpServiceDetail(context, server),
          status: server.status,
          diagnostic: errors[mcpReconnectKey(server.id)] ?? server.diagnostic,
          action: onReconnect == null
              ? null
              : StartedReconnectButton(
                  key: StudioDriverKeys.mcpResetServer(server.id),
                  pending: pending.contains(mcpReconnectKey(server.id)),
                  error: errors[mcpReconnectKey(server.id)],
                  onPressed: mcpReconnectBlocked(pending, server.id)
                      ? null
                      : () => onReconnect!(server.id),
                ),
        ),
      if (hasMore)
        TextButton(
          onPressed: loadingMore ? null : onLoadMore,
          child: Text(
            loadingMore
                ? context.l10n.settingsStateChecking
                : '${services.length}/${total ?? services.length}',
          ),
        ),
      if (showDivider) const Divider(height: 20),
    ],
  );
}

/// 分区标题：名称、真实计数与传输同步状态。
class StartedGroupHeading extends StatelessWidget {
  const StartedGroupHeading({
    required this.title,
    required this.count,
    this.action,
    this.sync,
    super.key,
  });

  final String title;
  final int? count;
  final Widget? action;
  final DomainSyncStatus? sync;

  @override
  Widget build(BuildContext context) {
    final sync = this.sync;
    return SizedBox(
      height: 32,
      child: Row(
        children: [
          Expanded(
            child: Row(
              children: [
                Flexible(
                  child: Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: context.text.labelMedium?.copyWith(
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ),
                if (count != null) ...[
                  const SizedBox(width: 8),
                  Text(
                    '$count',
                    style: context.text.labelSmall?.copyWith(
                      color: context.colors.onSurfaceVariant,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ],
              ],
            ),
          ),
          if (sync != null && !sync.isReady)
            Tooltip(
              message:
                  sync.errorMessage ?? startedSyncLabel(context, sync.phase),
              child: Icon(
                sync.phase == DomainSyncPhase.failed
                    ? Icons.error_outline
                    : Icons.sync,
                size: 14,
                color: sync.phase == DomainSyncPhase.failed
                    ? context.colors.error
                    : context.colors.onSurfaceVariant,
                semanticLabel: startedSyncLabel(context, sync.phase),
              ),
            ),
          ?action,
        ],
      ),
    );
  }
}

String startedSyncLabel(BuildContext context, DomainSyncPhase phase) =>
    switch (phase) {
      DomainSyncPhase.failed => context.l10n.settingsLspPhaseFailed,
      DomainSyncPhase.ready => context.l10n.settingsLspPhaseReady,
      _ => context.l10n.settingsStateChecking,
    };

class StartedEmptyRow extends StatelessWidget {
  const StartedEmptyRow({required this.label, super.key});

  final String label;

  @override
  Widget build(BuildContext context) => SizedBox(
    height: 32,
    child: Align(
      alignment: Alignment.centerLeft,
      child: Text(
        label,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: context.text.bodySmall?.copyWith(
          color: context.colors.onSurfaceVariant,
        ),
      ),
    ),
  );
}

class StartedReconnectButton extends StatelessWidget {
  const StartedReconnectButton({
    required this.pending,
    required this.onPressed,
    this.error,
    super.key,
  });

  final bool pending;
  final String? error;
  final VoidCallback? onPressed;

  @override
  Widget build(BuildContext context) => IconButton(
    tooltip: error == null
        ? context.l10n.settingsMcpReconnect
        : '${context.l10n.settingsLspPhaseFailed}: $error',
    visualDensity: VisualDensity.compact,
    constraints: const BoxConstraints.tightFor(width: 32, height: 32),
    padding: EdgeInsets.zero,
    style: IconButton.styleFrom(
      tapTargetSize: MaterialTapTargetSize.shrinkWrap,
    ),
    onPressed: onPressed,
    icon: pending
        ? const SizedBox.square(
            dimension: 14,
            child: CircularProgressIndicator(strokeWidth: 1.5),
          )
        : Icon(
            error == null ? Icons.refresh : Icons.error_outline,
            size: 16,
            color: error == null ? null : context.colors.error,
          ),
  );
}

/// 一行已启动服务：名称、真实事实、状态与可选命令。
class StartedServiceRow extends StatelessWidget {
  const StartedServiceRow({
    required this.icon,
    required this.name,
    this.detail,
    this.labels = const [],
    this.status,
    this.percentage,
    this.diagnostic,
    this.action,
    super.key,
  });

  final IconData icon;
  final String name;
  final String? detail;
  final List<ResourceLabel> labels;
  final StartedServiceStatus? status;
  final int? percentage;
  final String? diagnostic;
  final Widget? action;

  @override
  Widget build(BuildContext context) {
    final status = this.status;
    final tone = switch (status) {
      StartedServiceStatus.ready => StudioTone.success,
      StartedServiceStatus.failed ||
      StartedServiceStatus.unsupported => StudioTone.error,
      StartedServiceStatus.checking ||
      StartedServiceStatus.loading ||
      StartedServiceStatus.probing ||
      StartedServiceStatus.starting ||
      StartedServiceStatus.initializing ||
      StartedServiceStatus.connecting ||
      StartedServiceStatus.stopping ||
      StartedServiceStatus.indexing ||
      StartedServiceStatus.busy => StudioTone.warning,
      _ => StudioTone.neutral,
    };
    final label = status == null
        ? ''
        : startedServiceStatusLabel(context, status);
    final progress = percentage;
    final detail = this.detail;
    final diagnostic = this.diagnostic;
    final facts = [
      ?detail,
      if (diagnostic != null && diagnostic.isNotEmpty) diagnostic,
    ].join('\n');
    return ConstrainedBox(
      constraints: const BoxConstraints(minHeight: 36),
      child: Row(
        children: [
          Icon(icon, size: 16, color: context.colors.onSurfaceVariant),
          const SizedBox(width: 8),
          Expanded(
            flex: 3,
            child: Tooltip(
              message: facts.isEmpty ? name : '$name\n$facts',
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  ResourceTitle(
                    name,
                    labels: labels,
                    style: context.text.bodySmall,
                  ),
                  if (detail != null)
                    Text(
                      detail,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: context.text.labelSmall?.copyWith(
                        color: context.colors.onSurfaceVariant,
                      ),
                    ),
                ],
              ),
            ),
          ),
          if (status != null) ...[
            const SizedBox(width: 8),
            Expanded(
              flex: 2,
              child: Tooltip(
                message: diagnostic?.isNotEmpty == true ? diagnostic! : label,
                child: Text(
                  '$label${progress == null ? '' : ' ${context.l10n.statusLspActivityPercentage(progress)}'}',
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.right,
                  style: context.text.labelSmall?.copyWith(
                    color: tone.indicator(context),
                  ),
                ),
              ),
            ),
          ],
          SizedBox(width: 32, child: action),
        ],
      ),
    );
  }
}

String startedServiceStatusLabel(
  BuildContext context,
  StartedServiceStatus status,
) => switch (status) {
  StartedServiceStatus.checking => context.l10n.settingsStateChecking,
  StartedServiceStatus.loading => context.l10n.settingsLspPhaseLoading,
  StartedServiceStatus.probing => context.l10n.settingsLspPhaseProbing,
  StartedServiceStatus.starting => context.l10n.settingsLspPhaseStarting,
  StartedServiceStatus.initializing =>
    context.l10n.settingsLspPhaseInitializing,
  StartedServiceStatus.connecting => context.l10n.statusServiceConnecting,
  StartedServiceStatus.stopping => context.l10n.statusServiceStopping,
  StartedServiceStatus.indexing => context.l10n.statusLspIndexing,
  StartedServiceStatus.busy => context.l10n.statusLspBusy,
  StartedServiceStatus.ready => context.l10n.settingsLspPhaseReady,
  StartedServiceStatus.failed => context.l10n.settingsLspPhaseFailed,
  StartedServiceStatus.disabled => context.l10n.settingsStateDisabled,
  StartedServiceStatus.unsupported => context.l10n.statusServiceUnsupported,
};
