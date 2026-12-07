import 'package:anywork_client/models.dart'
    show
        HostLocalMcpExecutionLocation,
        HostRemoteStreamableHttpMcpExecutionLocation,
        McpEffectiveSource,
        McpExecutionLocation,
        SshRemoteMcpExecutionLocation,
        SshRemoteStreamableHttpMcpExecutionLocation;

/// 有效来源与执行位置的稳定短标识。
///
/// 会话菜单与设置页共用这一份映射，避免两处对同一配置来源给出不同词汇。
/// 这些标识是配置诊断用的协议级 token，不随界面语言改写。
String mcpSourceLabel(McpEffectiveSource source) => switch (source) {
  McpEffectiveSource.hostServer => 'host',
  McpEffectiveSource.hostBuiltin => 'builtin',
  McpEffectiveSource.inheritedHostServer => 'inherited',
  McpEffectiveSource.inheritedHostBuiltin => 'inherited builtin',
  McpEffectiveSource.sshOverrideServer => 'ssh override',
  McpEffectiveSource.sshOverrideBuiltin => 'ssh builtin',
  McpEffectiveSource.sshDisabledTombstone => 'ssh disabled',
  McpEffectiveSource.invalidFile => 'invalid',
};

String mcpLocationLabel(McpExecutionLocation location) => switch (location) {
  HostLocalMcpExecutionLocation() => 'host-local',
  HostRemoteStreamableHttpMcpExecutionLocation() => 'host-http',
  SshRemoteMcpExecutionLocation(:final sshAlias) => 'ssh:$sshAlias',
  SshRemoteStreamableHttpMcpExecutionLocation(:final sshAlias) =>
    'ssh-http:$sshAlias',
};
