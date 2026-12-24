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
  const McpTab({
    super.key,
    required this.visible,
    required this.onScope,
    this.sshAlias,
  });

  final bool visible;
  final String? sshAlias;
  final ValueChanged<McpScope> onScope;

  McpScope get scope => switch (sshAlias) {
    final alias? => McpScope.ssh(sshAlias: alias),
    null => const McpScope.host(),
  };

  @override
  ConsumerState<McpTab> createState() => _McpTabState();
}

class _McpTabState extends ConsumerState<McpTab> {
  List<SshServer>? _sshServers;
  String? _sshError;
  int _sshRequest = 0;
  int _scopeGeneration = 0;

  McpScope get _selectedScope => widget.scope;
  bool get _scopeAvailable =>
      widget.sshAlias == null ||
      (_sshServers?.any((server) => server.alias == widget.sshAlias) ?? false);
  bool _ownsScope(int generation) =>
      mounted && widget.visible && generation == _scopeGeneration;
  String? _error;
  bool _busy = false;
  ComputerUseDetection? _detection;
  bool _detecting = false;

  DirectoryCommands get _commands =>
      ref.read(anyworkClientProvider).directoryCommands;

  @override
  void initState() {
    super.initState();
    _startVisibleWork(reloadAliases: true);
  }

  @override
  void didUpdateWidget(covariant McpTab oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.sshAlias != widget.sshAlias ||
        oldWidget.visible != widget.visible) {
      _scopeGeneration++;
      _error = null;
      _busy = false;
      _startVisibleWork(reloadAliases: !oldWidget.visible);
    }
  }

  void _startVisibleWork({required bool reloadAliases}) {
    if (!widget.visible) return;
    if (reloadAliases) unawaited(_loadSshServers());
    if (widget.sshAlias == null && _detection == null && !_detecting) {
      unawaited(_detect(automatic: true));
    }
  }

  Future<void> _loadSshServers() async {
    final request = ++_sshRequest;
    try {
      final servers = await ref
          .read(anyworkClientProvider)
          .remote
          .listSshServers();
      if (!mounted || request != _sshRequest) return;
      setState(() {
        _sshServers = servers;
        _sshError = null;
      });
    } catch (error) {
      if (mounted && request == _sshRequest) {
        setState(() => _sshError = error.toString());
      }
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
    if (_busy || !widget.visible) return;
    final generation = _scopeGeneration;
    setState(() {
      _error = null;
      _busy = true;
    });
    try {
      await operation();
    } catch (error) {
      if (_ownsScope(generation)) setState(() => _error = error.toString());
    } finally {
      if (_ownsScope(generation)) setState(() => _busy = false);
    }
  }

  Future<void> _edit({
    McpCatalogEntry? entry,
    McpDocumentRef? repair,
    bool override = false,
  }) async {
    final scope = _selectedScope;
    final generation = _scopeGeneration;
    final commands = _commands;
    final document = repair ?? entry?.document;
    final current = document == null || override
        ? null
        : await commands.readMcpDocument(document);
    if (!mounted || !_ownsScope(generation)) return;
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
        catalogNote: entry?.configStatus == McpConfigStatusKind.missingPrereq
            ? null
            : entry?.message,
        initial: initial,
        repair: repair != null,
        isOverride: override,
        chooseExecutable: ref.read(executablePathPickerProvider),
        convert: (source, edit) =>
            commands.mcpDocumentDraft(scope, source, edit: edit),
        save: (draft) async {
          if (!_ownsScope(generation) || !_scopeAvailable) {
            throw StateError(context.l10n.settingsMcpScopeUnavailable);
          }
          if (current != null) {
            await commands.updateMcpDocument(
              document: current.document,
              expectedRevision: current.revision,
              rawToml: draft.source,
            );
          } else {
            await commands.createMcpDocument(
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
    final commands = _commands;
    final document = entry.document!;
    final current = await commands.readMcpDocument(document);
    final original = await commands.mcpDocumentDraft(
      document.scope,
      current.rawToml,
    );
    final next = await commands.mcpDocumentDraft(
      document.scope,
      current.rawToml,
      edit: original.form.withEnabled(enabled),
    );
    await commands.updateMcpDocument(
      document: document,
      expectedRevision: current.revision,
      rawToml: next.source,
    );
  }

  Future<void> _disableHere(McpCatalogEntry entry) async {
    final scope = _selectedScope;
    final commands = _commands;
    if (!entry.inheritedFromHost || !entry.canDisableInSsh) return;
    final raw = await commands.mcpDocumentDraft(
      scope,
      '',
      edit: McpForm(id: entry.id, kind: 'disabled', enabled: false),
    );
    await commands.createMcpDocument(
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
    final generation = _scopeGeneration;
    final commands = _commands;
    final current = await commands.readMcpDocument(document);
    if (!mounted || !_ownsScope(generation)) return;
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
    if (confirm == true && _ownsScope(generation) && _scopeAvailable) {
      await commands.deleteMcpDocument(
        document: document,
        expectedRevision: current.revision,
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final visible = widget.visible && _scopeAvailable;
    final mcp = ref.watch(
      settingsScopedMcpViewProvider((scope: _selectedScope, visible: visible)),
    );
    final alias = widget.sshAlias;
    final aliases = {
      for (final server in _sshServers ?? const <SshServer>[]) server.alias,
      ?alias,
    }.toList();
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
      aliases: aliases,
      scopeAvailable: _scopeAvailable,
      busy: _busy,
      error:
          _error ??
          _sshError ??
          (alias != null && _sshServers != null && !_scopeAvailable
              ? context.l10n.settingsMcpScopeUnavailable
              : null),
      detection: _detection,
      detecting: _detecting,
      onScope: widget.onScope,
      onRefresh: () => _run(() async {
        final generation = _scopeGeneration;
        final scope = _selectedScope;
        final commands = _commands;
        await _loadSshServers();
        if (_ownsScope(generation) && _scopeAvailable) {
          await commands.reloadMcpCatalog(scope);
        }
      }),
      onAdd: () => _run(() => _edit()),
      onRepair: (document) => _run(() => _edit(repair: document)),
      onDelete: (document, id, restore) =>
          _run(() => _delete(document, id, restore: restore)),
      onDetect: () => _detect(),
      onChoose: () => _run(() async {
        final generation = _scopeGeneration;
        final path = await ref.read(executablePathPickerProvider)();
        if (path != null && _ownsScope(generation)) {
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

class ProjectMcpTab extends ConsumerWidget {
  const ProjectMcpTab({
    super.key,
    required this.scope,
    required this.visible,
    required this.onManage,
  });

  final McpScope scope;
  final bool visible;
  final VoidCallback onManage;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final view = ref.watch(
      settingsScopedMcpViewProvider((scope: scope, visible: visible)),
    );
    return McpCatalogView.readOnly(
      scope: scope,
      entries: view.entries,
      diagnostics: view.diagnostics,
      ready: view.sync.isReady,
      observation: SettingsObservationStatus<McpCatalogSnapshot>(
        sync: view.sync,
        resourceKey: scope,
      ),
      onManage: onManage,
    );
  }
}
