import 'dart:async';

import 'package:anywork_client/studio_client.dart' show DirectoryCommands;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../presentation/providers/client_provider.dart';
import '../../platform/file_picking.dart';
import 'mcp_catalog_view.dart';
import 'mcp_editor.dart';
import 'settings_scope.dart';
import 'settings_views.dart';

class McpTab extends ConsumerStatefulWidget {
  const McpTab({super.key, required this.tabIndex});

  /// 本页在设置壳中的 tab 索引，用于「仅在可见时做显示观察」。
  final int tabIndex;

  @override
  ConsumerState<McpTab> createState() => _McpTabState();
}

class _McpTabState extends ConsumerState<McpTab> {
  McpScope _selectedScope = const HostMcpScope();
  List<SshServer> _sshServers = const [];
  String? _error;
  bool _busy = false;
  ComputerUseDetection? _detection;
  bool _detecting = false;

  DirectoryCommands get _commands =>
      ref.read(anyworkClientProvider).directoryCommands;

  @override
  void initState() {
    super.initState();
    unawaited(_loadSshServers());
    unawaited(_detect(automatic: true));
  }

  Future<void> _loadSshServers() async {
    try {
      final servers = await ref
          .read(anyworkClientProvider)
          .remote
          .listSshServers();
      if (!mounted) return;
      setState(() {
        _sshServers = servers;
        if (_selectedScope case SshMcpScope(:final sshAlias)) {
          if (!servers.any((server) => server.alias == sshAlias)) {
            _selectedScope = const HostMcpScope();
          }
        }
      });
    } catch (_) {
      // SSH server list is optional for Host MCP configuration.
    }
  }

  Future<void> _detect({bool automatic = false, String? command}) async {
    if (_detecting) return;
    setState(() => _detecting = true);
    final value = await _commands.detectComputerUse(
      automatic: automatic,
      command: command,
    );
    if (mounted) {
      setState(() {
        _detection = value;
        _detecting = false;
      });
    }
  }

  Future<void> _run(Future<void> Function() operation) async {
    if (_busy) return;
    setState(() {
      _error = null;
      _busy = true;
    });
    try {
      await operation();
    } catch (error) {
      if (mounted) setState(() => _error = error.toString());
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _edit({
    McpCatalogEntry? entry,
    McpDocumentRef? repair,
    bool override = false,
  }) async {
    final scope = _selectedScope;
    final document = repair ?? entry?.document;
    final current = document == null || override
        ? null
        : await _commands.readMcpDocument(document);
    if (!mounted) return;
    // An SSH override starts empty. Never copy local args, headers or credentials to a remote host.
    final initial = McpForm(
      id: entry?.id ?? '',
      kind: entry?.builtIn == true ? 'builtin' : 'server',
      transport: entry?.transport ?? 'stdio',
    );
    await showDialog<void>(
      context: context,
      barrierDismissible: false,
      builder: (context) => McpEditor(
        scope: scope,
        current: current,
        initial: initial,
        repair: repair != null,
        isOverride: override,
        chooseExecutable: ref.read(executablePathPickerProvider),
        convert: (source, edit) =>
            _commands.mcpDocumentDraft(scope, source, edit: edit),
        save: (draft) async {
          if (current != null) {
            await _commands.updateMcpDocument(
              document: current.document,
              expectedRevision: current.revision,
              rawToml: draft.source,
            );
          } else {
            await _commands.createMcpDocument(
              scope: scope,
              id: draft.form.id,
              rawToml: draft.source,
            );
          }
        },
      ),
    );
  }

  Future<void> _toggle(McpCatalogEntry entry, bool enabled) async {
    final document = entry.document!;
    final current = await _commands.readMcpDocument(document);
    final original = await _commands.mcpDocumentDraft(
      document.scope,
      current.rawToml,
    );
    final next = await _commands.mcpDocumentDraft(
      document.scope,
      current.rawToml,
      edit: original.form.withEnabled(enabled),
    );
    await _commands.updateMcpDocument(
      document: document,
      expectedRevision: current.revision,
      rawToml: next.source,
    );
  }

  Future<void> _disableHere(McpCatalogEntry entry) async {
    final scope = _selectedScope;
    if (!entry.inheritedFromHost || !entry.canDisableInSsh) return;
    final raw = await _commands.mcpDocumentDraft(
      scope,
      '',
      edit: McpForm(id: entry.id, kind: 'disabled', enabled: false),
    );
    await _commands.createMcpDocument(
      scope: scope,
      id: entry.id,
      rawToml: raw.source,
    );
  }

  Future<void> _delete(
    McpDocumentRef document,
    String id, {
    bool restore = false,
  }) async {
    final current = await _commands.readMcpDocument(document);
    if (!mounted) return;
    final confirm = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text(
          restore ? context.l10n.mcpRestoreTitle : context.l10n.mcpDeleteTitle,
        ),
        content: Text(id),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context, false),
            child: Text(context.l10n.settingsCancel),
          ),
          FilledButton(
            key: const ValueKey('mcp-delete-confirm'),
            onPressed: () => Navigator.pop(context, true),
            child: Text(
              restore ? context.l10n.mcpRestore : context.l10n.mcpDelete,
            ),
          ),
        ],
      ),
    );
    if (confirm == true && mounted) {
      await _commands.deleteMcpDocument(
        document: document,
        expectedRevision: current.revision,
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final visible = ref.watch(settingsVisibleTabProvider) == widget.tabIndex;
    final mcp = ref.watch(
      settingsScopedMcpViewProvider((scope: _selectedScope, visible: visible)),
    );
    return McpCatalogView(
      scope: _selectedScope,
      entries: mcp.entries,
      diagnostics: mcp.diagnostics,
      ready: mcp.sync.isReady,
      observation: visible
          ? SettingsObservationStatus<McpCatalogSnapshot>(
              sync: mcp.sync,
              resourceKey: _selectedScope,
            )
          : null,
      aliases: _sshServers.map((s) => s.alias).toList(),
      busy: _busy,
      error: _error,
      detection: _detection,
      detecting: _detecting,
      onScope: (scope) => setState(() {
        _selectedScope = scope;
        _error = null;
      }),
      onRefresh: () => _run(() async {
        await _loadSshServers();
        if (mounted) await _commands.reloadMcpCatalog(_selectedScope);
      }),
      onAdd: () => _run(() => _edit()),
      onRepair: (document) => _run(() => _edit(repair: document)),
      onDelete: (document, id, restore) =>
          _run(() => _delete(document, id, restore: restore)),
      onDetect: () => _detect(),
      onChoose: () => _run(() async {
        final path = await ref.read(executablePathPickerProvider)();
        if (path != null && mounted) {
          await _detect(command: path);
        }
      }),
      onToggle: (entry, value) => _run(() => _toggle(entry, value)),
      onEdit: (entry, override) =>
          _run(() => _edit(entry: entry, override: override)),
      onDisable: (entry) => _run(() => _disableHere(entry)),
    );
  }
}
