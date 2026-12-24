import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/mcp_catalog_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

@Preview(group: 'MCP', name: 'Host · desktop', size: Size(900, 720))
Widget mcpHostPreview() => _catalog();

@Preview(group: 'MCP', name: 'Host · Zhipu unavailable', size: Size(900, 720))
Widget mcpZhipuUnavailablePreview() => _catalog(zhipuAvailable: false);

@Preview(group: 'MCP', name: 'Host · narrow', size: Size(380, 720))
Widget mcpNarrowPreview() => _catalog();

@Preview(group: 'MCP', name: 'Project · SSH catalog', size: Size(420, 720))
Widget projectMcpPreview() {
  const scope = SshMcpScope(sshAlias: 'gpu-box');
  return _host(
    McpCatalogView.readOnly(
      scope: scope,
      entries: const [
        McpCatalogEntry(
          id: 'dart',
          configStatus: McpConfigStatusKind.enabled,
          effectiveSource: McpEffectiveSource.sshOverrideServer,
          document: McpDocumentRef(
            scope: scope,
            relativePath: 'ssh/gpu-box/mcp/dart.toml',
          ),
          executionLocation: SshRemoteMcpExecutionLocation(sshAlias: 'gpu-box'),
          transport: 'stdio',
          endpointSummary: 'dart mcp-server',
        ),
        McpCatalogEntry(
          id: 'docs',
          configStatus: McpConfigStatusKind.enabled,
          effectiveSource: McpEffectiveSource.inheritedHostServer,
          inheritedFromHost: true,
          document: McpDocumentRef(
            scope: HostMcpScope(),
            relativePath: 'mcp/docs.toml',
          ),
          executionLocation: HostRemoteStreamableHttpMcpExecutionLocation(),
          transport: 'streamableHttp',
          endpointSummary: 'https://docs.example.com/mcp',
        ),
      ],
      diagnostics: const [],
      ready: true,
      onManage: () {},
    ),
  );
}

Widget _catalog({bool zhipuAvailable = true}) {
  const host = HostMcpScope();
  McpCatalogEntry entry(
    String id,
    String endpoint, {
    bool builtIn = false,
    McpConfigStatusKind status = McpConfigStatusKind.enabled,
  }) => McpCatalogEntry(
    id: id,
    builtIn: builtIn,
    document: McpDocumentRef(scope: host, relativePath: 'mcp/host/$id.toml'),
    configStatus: status,
    transport: endpoint.startsWith('https') ? 'streamableHttp' : 'stdio',
    effectiveSource: builtIn
        ? McpEffectiveSource.hostBuiltin
        : McpEffectiveSource.hostServer,
    executionLocation: endpoint.startsWith('https')
        ? const HostRemoteStreamableHttpMcpExecutionLocation()
        : const HostLocalMcpExecutionLocation(),
    endpointSummary: endpoint,
  );
  final zhipuStatus = zhipuAvailable
      ? McpConfigStatusKind.enabled
      : McpConfigStatusKind.missingPrereq;
  return _host(
    McpCatalogView(
      scope: host,
      entries: [
        if (zhipuAvailable)
          entry('dsh_cua', 'dsh --profile cua-mcp', builtIn: true),
        entry(
          'zhipu_search',
          'https://open.bigmodel.cn/api/mcp/web_search_prime/mcp',
          builtIn: true,
          status: zhipuStatus,
        ),
        entry(
          'zhipu_reader',
          'https://open.bigmodel.cn/api/mcp/web_reader/mcp',
          builtIn: true,
          status: zhipuStatus,
        ),
        entry(
          'zhipu_zread',
          'https://open.bigmodel.cn/api/mcp/zread/mcp',
          builtIn: true,
          status: zhipuStatus,
        ),
        entry(
          'zhipu_vision',
          'npx -y @z_ai/mcp-server',
          builtIn: true,
          status: zhipuAvailable
              ? McpConfigStatusKind.disabled
              : McpConfigStatusKind.missingPrereq,
        ),
        entry('dart', 'dart mcp-server'),
        entry('docs', 'https://docs.example.com/mcp'),
      ],
      diagnostics: const [],
      aliases: const ['gpu-box'],
      ready: true,
      detection: zhipuAvailable
          ? const ComputerUseDetection(
              ComputerUseStatus.configured,
              version: '1.0',
            )
          : const ComputerUseDetection(ComputerUseStatus.notFound),
      onScope: (_) {},
      onAdd: () {},
      onRefresh: () {},
      onRepair: (_) {},
      onDelete: (_, _, _) {},
      onDetect: () {},
      onChoose: () {},
      onToggle: (_, _) {},
      onEdit: (_, _) {},
      onDisable: (_) {},
    ),
  );
}

Widget _host(Widget body) {
  const locale = Locale('zh');
  return MaterialApp(
    debugShowCheckedModeBanner: false,
    locale: locale,
    theme: pureStudioTheme(locale: locale),
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
    builder: (context, child) =>
        ListTileTheme(data: Theme.of(context).listTileTheme, child: child!),
    home: Scaffold(body: body),
  );
}
