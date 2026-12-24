import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/studio_driver_keys.dart';
import '../../shared/studio_messages.dart';
import 'settings_layout.dart';
import 'settings_feedback.dart';
import 'settings_resource_row.dart';

class McpCatalogView extends StatefulWidget {
  const McpCatalogView({
    super.key,
    required this.scope,
    required this.entries,
    required this.diagnostics,
    required this.aliases,
    required this.ready,
    this.observation,
    this.error,
    this.busy = false,
    this.detecting = false,
    this.detection,
    this.scopeAvailable = true,
    required this.onScope,
    required this.onAdd,
    required this.onRefresh,
    required this.onRepair,
    required this.onDelete,
    required this.onDetect,
    required this.onChoose,
    required this.onToggle,
    required this.onEdit,
    required this.onDisable,
  }) : onManage = null;

  const McpCatalogView.readOnly({
    super.key,
    required this.scope,
    required this.entries,
    required this.diagnostics,
    required this.ready,
    required VoidCallback this.onManage,
    this.observation,
  }) : aliases = const [],
       scopeAvailable = true,
       busy = false,
       detecting = false,
       error = null,
       detection = null,
       onScope = null,
       onAdd = null,
       onRefresh = null,
       onRepair = null,
       onDelete = null,
       onDetect = null,
       onChoose = null,
       onToggle = null,
       onEdit = null,
       onDisable = null;
  final McpScope scope;
  final List<McpCatalogEntry> entries;
  final List<McpDocumentDiagnostic> diagnostics;
  final List<String> aliases;
  final bool ready, busy, detecting, scopeAvailable;
  final Widget? observation;
  final String? error;
  final ComputerUseDetection? detection;
  final VoidCallback? onManage;
  final ValueChanged<McpScope>? onScope;
  final VoidCallback? onAdd, onRefresh, onDetect, onChoose;
  final ValueChanged<McpDocumentRef>? onRepair;
  final void Function(McpDocumentRef, String, bool)? onDelete;
  final void Function(McpCatalogEntry, bool)? onToggle, onEdit;
  final ValueChanged<McpCatalogEntry>? onDisable;

  bool get readOnly => onManage != null;
  @override
  State<McpCatalogView> createState() => _McpCatalogViewState();
}

class _McpCatalogViewState extends State<McpCatalogView> {
  String _query = '';
  bool _expanded = false;
  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final host = widget.scope is HostMcpScope;
    bool matches(String value) => value.toLowerCase().contains(_query);
    final entries = widget.entries.where(
      (e) => e.configStatus != McpConfigStatusKind.invalidDocument,
    );
    final computer = !widget.readOnly && host
        ? entries.where((e) => e.builtIn && e.id == 'dsh_cua').firstOrNull
        : null;
    final showComputer =
        !widget.readOnly &&
        host &&
        !entries.any((e) => e.id == 'dsh_cua' && !e.builtIn) &&
        matches(
          [
            'DeepSeek Harness dsh_cua Computer Use ${l.mcpComputer}',
            ?computer?.endpointSummary,
            ?computer?.document?.relativePath,
            ?widget.detection?.command,
          ].join(' '),
        );
    final other = entries.where(
      (e) =>
          e != computer &&
          matches(
            [
              e.id,
              ?e.endpointSummary,
              ?e.transport,
              ?e.document?.relativePath,
            ].join(' '),
          ),
    );
    final custom = other.where((e) => !e.builtIn);
    final builtin = other.where((e) => e.builtIn);
    final invalid = widget.diagnostics.where(
      (e) => matches('${e.document.relativePath} ${e.code}: ${e.message}'),
    );
    return SettingsPane(
      header: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          SettingsHeader(
            title: l.settingsMcpTitle,
            subtitle: '',
            trailing: widget.readOnly
                ? OutlinedButton.icon(
                    key: const ValueKey('settings-manage-mcp'),
                    onPressed: widget.onManage,
                    icon: const Icon(Icons.settings_outlined),
                    label: Text(l.settingsManageGlobal),
                  )
                : Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      OutlinedButton.icon(
                        key: StudioDriverKeys.mcpRefresh,
                        onPressed: widget.busy ? null : widget.onRefresh,
                        icon: const Icon(Icons.refresh, size: 17),
                        label: Text(l.settingsMcpRefresh),
                      ),
                      FilledButton.icon(
                        key: const ValueKey('mcp-create-document'),
                        onPressed: widget.busy || !widget.scopeAvailable
                            ? null
                            : widget.onAdd,
                        icon: const Icon(Icons.add, size: 18),
                        label: Text(l.mcpAdd),
                      ),
                    ],
                  ),
          ),
          if (widget.readOnly)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Text(switch (widget.scope) {
                HostMcpScope() => l.mcpHost,
                SshMcpScope(:final sshAlias) => 'SSH · $sshAlias',
              }, style: context.text.labelMedium),
            ),
          ?widget.observation,
        ],
      ),
      toolbar: _buildToolbar(context),
      children: [
        if (widget.error != null) SettingsInlineError(message: widget.error!),
        if (invalid.isNotEmpty) ...[
          _heading(l.mcpInvalid),
          for (final issue in invalid)
            SettingsResourceRow(
              key: ValueKey('mcp-diagnostic-${issue.document.relativePath}'),
              title: issue.document.relativePath,
              icon: Icons.warning_amber_outlined,
              actions: [
                if (!widget.readOnly &&
                    widget.scopeAvailable &&
                    issue.document.scope == widget.scope) ...[
                  TextButton(
                    onPressed: () => widget.onRepair?.call(issue.document),
                    child: Text(l.mcpRepair),
                  ),
                  IconButton(
                    tooltip: l.mcpDelete,
                    onPressed: () => widget.onDelete?.call(
                      issue.document,
                      issue.document.relativePath,
                      false,
                    ),
                    icon: const Icon(Icons.delete_outline),
                  ),
                ],
              ],
              children: [
                StudioDiagnosticText(
                  '${issue.code}: ${issue.message}',
                  copyable: true,
                  style: context.text.bodySmall?.copyWith(
                    color: context.colors.error,
                  ),
                ),
              ],
            ),
        ],
        if (showComputer || builtin.isNotEmpty) ...[
          _heading(l.mcpBuiltin),
          SettingsGroup(
            children: [
              if (showComputer) _computerRow(computer),
              for (final entry in builtin) _serverRow(entry),
            ],
          ),
        ],
        if (custom.isNotEmpty) ...[
          _heading(l.mcpCustom),
          SettingsGroup(
            children: [for (final entry in custom) _serverRow(entry)],
          ),
        ],
        if (!showComputer && other.isEmpty && invalid.isEmpty && widget.ready)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 36),
            child: Center(
              child: Text(
                _query.isEmpty ? l.settingsMcpEmptyTitle : l.mcpNoResults,
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildToolbar(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final paired =
            constraints.maxWidth >=
            540 * MediaQuery.textScalerOf(context).scale(14) / 14;
        final scopeWidth = paired ? 220.0 : constraints.maxWidth;
        final searchWidth = paired && widget.aliases.isNotEmpty
            ? constraints.maxWidth - scopeWidth - 12
            : constraints.maxWidth;
        return Wrap(
          spacing: 12,
          runSpacing: 12,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            SizedBox(
              width: searchWidth,
              child: TextField(
                key: const ValueKey('mcp-search'),
                onChanged: (text) =>
                    setState(() => _query = text.trim().toLowerCase()),
                decoration: InputDecoration(
                  isDense: true,
                  hintText: context.l10n.mcpSearch,
                  prefixIcon: const Icon(Icons.search, size: 20),
                ),
              ),
            ),
            if (widget.aliases.isNotEmpty)
              SizedBox(width: scopeWidth, child: _buildScopeSelector(context)),
          ],
        );
      },
    );
  }

  Widget _buildScopeSelector(BuildContext context) {
    final choices = <McpScope, String>{
      const HostMcpScope(): context.l10n.mcpHost,
      for (final server in widget.aliases)
        SshMcpScope(sshAlias: server): 'SSH · $server',
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12),
      decoration: BoxDecoration(
        color: context.colors.surfaceContainerLowest,
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        border: Border.all(
          color: context.colors.outlineVariant.withValues(alpha: 0.9),
        ),
      ),
      child: DropdownButtonHideUnderline(
        child: DropdownButton<McpScope>(
          key: const ValueKey('mcp-scope-selector'),
          value: widget.scope,
          isExpanded: true,
          isDense: false,
          itemHeight: null,
          padding: const EdgeInsets.symmetric(vertical: 8),
          // IndexedStack measures every button child, including hidden ones.
          // Only the selected label should determine the closed button height.
          selectedItemBuilder: (context) => [
            for (final choice in choices.entries)
              if (choice.key == widget.scope)
                Text(choice.value)
              else
                const SizedBox.shrink(),
          ],
          items: [
            for (final choice in choices.entries)
              DropdownMenuItem(value: choice.key, child: Text(choice.value)),
          ],
          onChanged: widget.busy
              ? null
              : (next) {
                  if (next != null) widget.onScope?.call(next);
                },
        ),
      ),
    );
  }

  Widget _heading(String label) => Padding(
    padding: const EdgeInsets.fromLTRB(0, 16, 0, 10),
    child: Text(
      label,
      style: context.text.titleSmall?.copyWith(
        color: context.colors.onSurface,
        fontWeight: FontWeight.w600,
      ),
    ),
  );

  Widget _computerRow(McpCatalogEntry? entry) {
    final l = context.l10n;
    final status = widget.detection?.status;
    final supported = status != ComputerUseStatus.unsupported;
    final subtitle = widget.detecting
        ? l.mcpDetecting
        : switch (status) {
            ComputerUseStatus.unsupported => l.mcpUnsupported,
            ComputerUseStatus.failed => l.mcpFailed,
            ComputerUseStatus.notFound => l.mcpNotFound,
            _ => null,
          };
    return ExpansionTile(
      key: StudioDriverKeys.mcpServerRow('dsh_cua'),
      onExpansionChanged: (expanded) => setState(() => _expanded = expanded),
      tilePadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 4),
      expandedAlignment: Alignment.centerLeft,
      childrenPadding: const EdgeInsets.fromLTRB(48, 0, 14, 14),
      shape: const Border(),
      collapsedShape: const Border(),
      leading: Icon(
        Icons.desktop_windows_outlined,
        color: entry?.enabled == true
            ? context.colors.primary
            : context.colors.onSurfaceVariant,
      ),
      title: _rowTitle(l.mcpComputer, [?subtitle]),

      trailing: entry == null || entry.document?.scope != widget.scope
          ? null
          : Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                _switch(entry, disabled: !supported || widget.detecting),
                SizedBox(
                  width: 40,
                  child: Icon(
                    _expanded ? Icons.expand_less : Icons.expand_more,
                    size: 20,
                  ),
                ),
              ],
            ),
      expandedCrossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          entry == null ? l.mcpComputerHint : l.mcpComputerDetail,
          style: context.text.bodyMedium,
        ),
        if (widget.detection?.version ?? entry?.message case final version?)
          Padding(
            padding: const EdgeInsets.only(top: 8),
            child: Text(version, style: context.text.bodySmall),
          ),
        if (entry?.endpointSummary ?? widget.detection?.command
            case final command?)
          Padding(
            padding: const EdgeInsets.only(top: 8),
            child: SelectableText(command, style: context.text.bodySmall),
          ),
        if (entry?.document?.relativePath case final path?)
          Padding(
            padding: const EdgeInsets.only(top: 8),
            child: StudioDiagnosticText(
              path,
              copyable: true,
              style: context.text.bodySmall,
            ),
          ),
        if (widget.detection?.error case final error?)
          StudioDiagnosticText(
            error,
            copyable: true,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.error,
            ),
          ),
        if (supported)
          Wrap(
            spacing: 8,
            children: [
              TextButton.icon(
                key: const ValueKey('mcp-detect'),
                icon: const Icon(Icons.refresh, size: 18),
                label: Text(l.mcpDetect),
                onPressed: widget.detecting ? null : widget.onDetect,
              ),
              TextButton.icon(
                icon: const Icon(Icons.folder_open_outlined, size: 18),
                label: Text(l.mcpChoose),
                onPressed: widget.detecting ? null : widget.onChoose,
              ),
            ],
          ),
      ],
    );
  }

  Widget _switch(McpCatalogEntry entry, {bool disabled = false}) =>
      Switch.adaptive(
        key: ValueKey('mcp-toggle-${entry.id}'),
        value: entry.configStatus != McpConfigStatusKind.disabled,
        onChanged: widget.busy || disabled
            ? null
            : (value) => widget.onToggle?.call(entry, value),
      );

  Widget _rowTitle(String name, List<String> labels) => Wrap(
    spacing: 8,
    runSpacing: 2,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      Text(name, style: context.text.titleSmall),
      for (final label in labels)
        Text(
          label,
          style: context.text.labelSmall?.copyWith(
            color: context.colors.onSurfaceVariant,
          ),
        ),
    ],
  );

  void _showEndpoint(McpCatalogEntry entry) {
    final endpoint = entry.endpointSummary;
    if (endpoint == null || endpoint.trim().isEmpty) return;
    unawaited(
      showDialog<void>(
        context: context,
        builder: (context) => AlertDialog(
          title: Text(entry.id),
          scrollable: true,
          content: StudioDiagnosticText(endpoint, copyable: true),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(context),
              child: Text(MaterialLocalizations.of(context).closeButtonLabel),
            ),
          ],
        ),
      ),
    );
  }

  Widget _serverRow(McpCatalogEntry entry) {
    final l = context.l10n;
    final doc = entry.document;
    final inherited = entry.inheritedFromHost;
    final tombstone =
        entry.effectiveSource == McpEffectiveSource.sshDisabledTombstone;
    final missing = entry.configStatus == McpConfigStatusKind.missingPrereq;
    final builtinUnavailable = entry.builtIn && missing;
    final editable =
        !widget.readOnly &&
        widget.scopeAvailable &&
        !inherited &&
        doc != null &&
        doc.scope == widget.scope;
    final canEdit = editable && !tombstone && !builtinUnavailable;
    final restore = entry.canRestoreInheritance;
    final title = _rowTitle(entry.id, [
      if (inherited && !tombstone) l.mcpInherited,
      if (tombstone)
        l.mcpDisabledHere
      else if (!canEdit)
        ...switch (entry.configStatus) {
          McpConfigStatusKind.enabled => [
            if (widget.readOnly) l.settingsMcpEntryEnabled,
          ],
          McpConfigStatusKind.disabled ||
          McpConfigStatusKind.shadowedDisable => [l.settingsStateDisabled],
          McpConfigStatusKind.missingPrereq ||
          McpConfigStatusKind.invalidDocument => const <String>[],
        },
    ]);
    final actions = [
      if (canEdit) _switch(entry),
      if ((tombstone || (builtinUnavailable && restore)) && editable)
        IconButton(
          key: ValueKey('mcp-delete-${entry.id}'),
          tooltip: l.mcpRestore,
          icon: const Icon(Icons.restore),
          onPressed: () => widget.onDelete?.call(doc, entry.id, true),
        )
      else if (!widget.readOnly &&
          widget.scopeAvailable &&
          !builtinUnavailable &&
          (editable ||
              (inherited && (entry.canOverrideInSsh || entry.canDisableInSsh))))
        PopupMenuButton<String>(
          key: ValueKey('mcp-more-${entry.id}'),
          tooltip: l.mcpMore,
          onSelected: (value) => switch (value) {
            'endpoint' => _showEndpoint(entry),
            'edit' => widget.onEdit?.call(entry, false),
            'override' => widget.onEdit?.call(entry, true),
            'disable' => widget.onDisable?.call(entry),
            _ => widget.onDelete?.call(doc!, entry.id, restore),
          },
          itemBuilder: (_) => [
            if (canEdit &&
                entry.builtIn &&
                entry.endpointSummary?.trim().isNotEmpty == true)
              PopupMenuItem(
                value: 'endpoint',
                child: Text(l.settingsOpenDetails),
              ),
            if (editable)
              PopupMenuItem(value: 'edit', child: Text(l.settingsEdit)),
            if (inherited && entry.canOverrideInSsh)
              PopupMenuItem(value: 'override', child: Text(l.mcpOverride)),
            if (inherited && entry.canDisableInSsh)
              PopupMenuItem(
                key: ValueKey('mcp-disable-${entry.id}'),
                value: 'disable',
                child: Text(l.mcpDisableHere),
              ),
            if (editable)
              PopupMenuItem(
                key: ValueKey('mcp-delete-${entry.id}'),
                value: 'delete',
                child: Text(restore ? l.mcpRestore : l.mcpDelete),
              ),
          ],
        ),
    ];
    final trailing = actions.isEmpty
        ? null
        : Row(mainAxisSize: MainAxisSize.min, children: actions);
    final details = [
      if (doc case McpDocumentRef(:final relativePath))
        (text: relativePath, copyable: true),
      if (!tombstone)
        if (entry.endpointSummary case final command?)
          (text: command, copyable: true),
      if (!missing && !tombstone)
        if (entry.message case final message?) (text: message, copyable: false),
    ].where((detail) => detail.text.trim().isNotEmpty);
    final row = Column(
      key: StudioDriverKeys.mcpServerRow(entry.id),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!canEdit && details.isNotEmpty)
          ExpansionTile(
            key: PageStorageKey((widget.scope, entry.id)),
            controlAffinity: ListTileControlAffinity.leading,
            dense: true,
            tilePadding: const EdgeInsets.symmetric(horizontal: 14),
            childrenPadding: const EdgeInsets.fromLTRB(14, 0, 14, 12),
            expandedCrossAxisAlignment: CrossAxisAlignment.stretch,
            shape: const Border(),
            collapsedShape: const Border(),
            title: title,
            trailing: trailing,
            children: [
              for (final detail in details)
                Padding(
                  padding: const EdgeInsets.only(top: 4),
                  child: StudioDiagnosticText(
                    detail.text,
                    copyable: detail.copyable,
                    style: context.text.bodySmall,
                  ),
                ),
            ],
          )
        else
          ListTile(
            dense: true,
            contentPadding: const EdgeInsets.symmetric(horizontal: 14),
            title: title,
            trailing: trailing,
            onTap: canEdit ? () => widget.onEdit?.call(entry, false) : null,
          ),
        if (missing)
          Padding(
            padding: const EdgeInsets.fromLTRB(14, 0, 14, 10),
            child: StudioDiagnosticText(
              builtinUnavailable
                  ? l.mcpZhipuAccountRequired
                  : (entry.message ?? l.mcpMissing),
              textKey: builtinUnavailable
                  ? null
                  : StudioDriverKeys.mcpServerError(entry.id),
              copyable: !builtinUnavailable,
              style: context.text.bodySmall?.copyWith(
                color: builtinUnavailable
                    ? context.colors.onSurfaceVariant
                    : context.colors.error,
              ),
            ),
          ),
      ],
    );
    if (!builtinUnavailable) return row;
    return ColoredBox(
      color: context.colors.surfaceContainerLow.withValues(alpha: 0.72),
      child: row,
    );
  }
}
