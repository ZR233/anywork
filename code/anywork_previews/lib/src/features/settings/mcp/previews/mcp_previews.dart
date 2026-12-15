import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/mcp_catalog_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

@Preview(group: 'MCP', name: 'Host · desktop', size: Size(900, 640))
Widget mcpHostPreview() => _catalog();

@Preview(group: 'MCP', name: 'Host · narrow', size: Size(380, 720))
Widget mcpNarrowPreview() => _catalog();

Widget _catalog() {
  const locale = Locale('zh');
  const host = HostMcpScope();
  McpCatalogEntry entry(
    String id,
    String endpoint, {
    bool builtIn = false,
    bool enabled = true,
  }) => McpCatalogEntry(
    id: id,
    builtIn: builtIn,
    document: McpDocumentRef(scope: host, relativePath: 'mcp/host/$id.toml'),
    configStatus: enabled
        ? McpConfigStatusKind.enabled
        : McpConfigStatusKind.disabled,
    transport: endpoint.startsWith('https') ? 'streamableHttp' : 'stdio',
    effectiveSource: builtIn
        ? McpEffectiveSource.hostBuiltin
        : McpEffectiveSource.hostServer,
    endpointSummary: endpoint,
  );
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
    home: Scaffold(
      body: McpCatalogView(
        scope: host,
        entries: [
          entry('dsh_cua', 'dsh --profile cua-mcp', builtIn: true),
          entry(
            'zhipu_search',
            'https://open.bigmodel.cn/api/mcp/web_search_prime/mcp',
            builtIn: true,
            enabled: false,
          ),
          entry('dart', 'dart mcp-server'),
          entry('docs', 'https://docs.example.com/mcp'),
        ],
        diagnostics: const [],
        aliases: const ['gpu-box'],
        ready: true,
        detection: const ComputerUseDetection(
          ComputerUseStatus.configured,
          version: '1.0',
        ),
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
    ),
  );
}
