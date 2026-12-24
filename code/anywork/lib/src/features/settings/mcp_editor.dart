import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import '../../shared/resource_labels.dart';
import '../../shared/studio_messages.dart';
import 'settings_feedback.dart';

class McpEditor extends StatefulWidget {
  const McpEditor({
    super.key,
    required this.chooseExecutable,
    required this.scope,
    required this.current,
    required this.initial,
    required this.repair,
    required this.isOverride,
    required this.convert,
    required this.save,
    this.catalogNote,
  });
  final McpScope scope;
  final McpDocumentContent? current;
  final String? catalogNote;
  final McpForm initial;
  final bool repair, isOverride;
  final Future<String?> Function() chooseExecutable;
  final Future<McpDraft> Function(String, McpForm?) convert;
  final Future<void> Function(McpDraft) save;
  @override
  State<McpEditor> createState() => _McpEditorState();
}

class _McpEditorState extends State<McpEditor> {
  final _fields = <String, TextEditingController>{};
  TextEditingController _field(String key) =>
      _fields.putIfAbsent(key, TextEditingController.new);
  late McpForm _original;
  late bool _http, _enabled, _required, _limit;
  late String _startup;
  bool _raw = false, _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load(widget.initial);
    _field('toml').text = widget.current?.rawToml ?? '';
    _raw = widget.current != null;
    if (_raw && !widget.repair) unawaited(_convert(save: false));
  }

  @override
  void dispose() {
    for (final field in _fields.values) {
      field.dispose();
    }
    super.dispose();
  }

  void _load(McpForm form) {
    _original = form;
    _http = form.transport == 'streamableHttp';
    _enabled = form.enabled;
    _required = form.required;
    _limit = form.enabledTools != null;
    _startup = form.startupMode;
    final values = {
      'id': form.id,
      'command': _http ? '' : form.endpoint,
      'url': _http ? form.endpoint : '',
      'args': form.args.join('\n'),
      'cwd': form.cwd ?? '',
      'token': form.bearerTokenEnvVar ?? '',
      'env': '',
      'headers': '',
      'startup': form.startupTimeout ?? '',
      'tool': form.toolTimeout ?? '',
      'allow': form.enabledTools?.join('\n') ?? '',
      'block': form.disabledTools.join('\n'),
    };
    values[_http ? 'headers' : 'env'] = form.variables.entries
        .map((e) => '${e.key}=${e.value}')
        .join('\n');
    for (final item in values.entries) {
      _field(item.key).text = item.value;
    }
  }

  McpForm _read() {
    String? optional(String name) {
      final value = _field(name).text.trim();
      return value.isEmpty ? null : value;
    }

    String? seconds(String name) {
      final value = optional(name);
      if (value != null && (int.tryParse(value) ?? 0) <= 0) {
        throw FormatException(context.l10n.mcpInvalidNumber);
      }
      return value;
    }

    List<String> lines(String name, List<String> original) {
      final raw = _field(name).text;
      if (raw == original.join('\n')) return original;
      return raw.isEmpty ? <String>[] : raw.split('\n');
    }

    final vars = <String, String>{};
    final raw = _field(_http ? 'headers' : 'env').text;
    if (_http == (_original.transport == 'streamableHttp') &&
        raw ==
            _original.variables.entries
                .map((e) => '${e.key}=${e.value}')
                .join('\n')) {
      vars.addAll(_original.variables);
    } else {
      for (final line in raw.split('\n').where((s) => s.trim().isNotEmpty)) {
        final split = line.indexOf('=');
        final key = split < 1 ? '' : line.substring(0, split).trim();
        if (key.isEmpty || vars.containsKey(key)) {
          throw FormatException(context.l10n.mcpInvalidPair);
        }
        vars[key] = line.substring(split + 1);
      }
    }
    return McpForm(
      id: _field('id').text.trim(),
      kind: _original.kind,
      enabled: _enabled,
      required: _required,
      transport: _http ? 'streamableHttp' : 'stdio',
      endpoint: _field(_http ? 'url' : 'command').text.trim(),
      args: _http ? const [] : lines('args', _original.args),
      variables: vars,
      cwd: _http ? null : optional('cwd'),
      bearerTokenEnvVar: _http ? optional('token') : null,
      startupMode: _startup,
      startupTimeout: seconds('startup'),
      toolTimeout: seconds('tool'),
      enabledTools: _limit
          ? lines('allow', _original.enabledTools ?? const [])
          : null,
      disabledTools: lines('block', _original.disabledTools),
    );
  }

  Future<void> _convert({required bool save}) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      final source = _field('toml').text;
      if (!_raw &&
          !save &&
          source.isEmpty &&
          _field('id').text.isEmpty &&
          _field(_http ? 'url' : 'command').text.isEmpty) {
        setState(() => _raw = true);
        return;
      }
      final draft = await widget.convert(source, _raw ? null : _read());
      if (!mounted) return;
      if (save) {
        await widget.save(draft);
        if (mounted) Navigator.pop(context);
      } else {
        setState(() {
          _field('toml').text = draft.source;
          _load(draft.form);
          _raw = !_raw;
        });
      }
    } catch (error) {
      if (mounted) {
        setState(
          () => _error = error is FormatException
              ? error.message
              : error.toString(),
        );
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Widget _input(
    String key,
    String label, {
    int lines = 1,
    bool locked = false,
    String? hint,
    Widget? suffix,
  }) => Padding(
    padding: const EdgeInsets.only(top: 16),
    child: TextField(
      key: ValueKey(switch (key) {
        'id' => 'mcp-create-id-input',
        'toml' => 'mcp-create-toml-input',
        _ => 'mcp-input-$key',
      }),
      controller: _field(key),
      enabled: !_busy,
      readOnly: locked,
      autocorrect: false,
      enableSuggestions: false,
      minLines: lines,
      maxLines: lines == 1 ? 1 : null,
      style: key == 'toml'
          ? context.text.bodyMedium?.copyWith(fontFamily: 'monospace')
          : null,
      decoration: InputDecoration(
        labelText: label,
        hintText: hint,
        alignLabelWithHint: lines > 1,
        suffixIcon: suffix,
        border: const OutlineInputBorder(),
      ),
    ),
  );

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final wide = MediaQuery.sizeOf(context).width >= 720;
    final server = _original.kind == 'server';
    final title = widget.isOverride
        ? l.mcpOverride
        : widget.current == null
        ? l.mcpAdd
        : l.mcpEdit;
    final content = SafeArea(
      child: Padding(
        padding: const EdgeInsets.fromLTRB(22, 18, 22, 16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              children: [
                Expanded(
                  child: ResourceTitle(
                    title,
                    labels: [
                      if (_original.kind == 'builtin') ResourceLabel.builtin,
                      switch (widget.scope) {
                        HostMcpScope() => ResourceLabel.host,
                        SshMcpScope() => ResourceLabel.remote,
                      },
                    ],
                    style: context.text.titleLarge,
                  ),
                ),
                IconButton(
                  onPressed: _busy ? null : () => Navigator.pop(context),
                  tooltip: MaterialLocalizations.of(context).closeButtonTooltip,
                  icon: const Icon(Icons.close),
                ),
              ],
            ),
            const SizedBox(height: 16),
            SegmentedButton<bool>(
              showSelectedIcon: false,
              segments: [
                ButtonSegment(value: false, label: Text(l.mcpForm)),
                const ButtonSegment(value: true, label: Text('TOML')),
              ],
              selected: {_raw},
              onSelectionChanged: _busy ? null : (_) => _convert(save: false),
            ),
            Expanded(
              child: SingleChildScrollView(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (widget.current?.document.relativePath case final path?)
                      Padding(
                        padding: const EdgeInsets.only(bottom: 12),
                        child: StudioDiagnosticText(
                          path,
                          copyable: true,
                          style: context.text.bodySmall,
                        ),
                      ),
                    if (widget.catalogNote case final note?)
                      Padding(
                        padding: const EdgeInsets.only(bottom: 12),
                        child: StudioDiagnosticText(
                          note,
                          style: context.text.bodySmall,
                        ),
                      ),
                    if (_raw)
                      _input('toml', 'TOML', lines: 12)
                    else ...[
                      _input(
                        'id',
                        l.mcpId,
                        locked: widget.current != null || widget.isOverride,
                        hint: 'git_tools',
                      ),
                      if (server) ...[
                        const SizedBox(height: 18),
                        SegmentedButton<bool>(
                          showSelectedIcon: false,
                          segments: [
                            ButtonSegment(
                              value: false,
                              label: Text(l.mcpLocal),
                            ),
                            const ButtonSegment(
                              value: true,
                              label: Text('HTTP'),
                            ),
                          ],
                          selected: {_http},
                          onSelectionChanged: (v) =>
                              setState(() => _http = v.single),
                        ),
                        if (_http)
                          _input(
                            'url',
                            l.mcpRemote,
                            hint: 'https://example.com/mcp',
                          )
                        else ...[
                          _input(
                            'command',
                            l.mcpCommand,
                            hint: 'uvx',
                            suffix: widget.scope is HostMcpScope
                                ? IconButton(
                                    icon: const Icon(
                                      Icons.folder_open_outlined,
                                    ),
                                    tooltip: l.mcpCommand,
                                    onPressed: () async {
                                      final path = await widget
                                          .chooseExecutable();
                                      if (path != null && mounted) {
                                        _field('command').text = path;
                                      }
                                    },
                                  )
                                : null,
                          ),
                          _input(
                            'args',
                            l.mcpArgs,
                            lines: 2,
                            hint: 'mcp-server-git',
                          ),
                        ],
                      ],
                      SwitchListTile(
                        contentPadding: EdgeInsets.zero,
                        title: Text(l.mcpEnable),
                        value: _enabled,
                        onChanged: (v) => setState(() => _enabled = v),
                      ),
                      ExpansionTile(
                        title: Text(l.mcpAdvanced),
                        tilePadding: EdgeInsets.zero,
                        shape: const Border(),
                        children: [
                          if (server) ...[
                            if (_http) _input('token', l.mcpToken),
                            _input(
                              _http ? 'headers' : 'env',
                              _http ? l.mcpHeaders : l.mcpEnv,
                              lines: 2,
                            ),
                            if (!_http) _input('cwd', l.mcpCwd),
                            const SizedBox(height: 16),
                            DropdownButtonFormField<String>(
                              decoration: InputDecoration(
                                labelText: l.mcpStartup,
                              ),
                              initialValue: _startup,
                              items: [
                                for (final item in [
                                  'auto',
                                  'initialize',
                                  'discover',
                                ])
                                  DropdownMenuItem(
                                    value: item,
                                    child: Text(item),
                                  ),
                              ],
                              onChanged: (v) => setState(() => _startup = v!),
                            ),
                            _input('startup', l.mcpStartupTimeout),
                            _input('tool', l.mcpToolTimeout),
                            CheckboxListTile(
                              contentPadding: EdgeInsets.zero,
                              title: Text(l.mcpLimit),
                              value: _limit,
                              onChanged: (v) => setState(() => _limit = v!),
                            ),
                            if (_limit) _input('allow', l.mcpAllow, lines: 2),
                            _input('block', l.mcpBlock, lines: 2),
                          ] else if (_original.id == 'zhipu_vision')
                            _input('cwd', l.mcpCwd),
                          CheckboxListTile(
                            contentPadding: EdgeInsets.zero,
                            title: Text(l.mcpRequired),
                            value: _required,
                            onChanged: (v) => setState(() => _required = v!),
                          ),
                        ],
                      ),
                    ],
                    const SizedBox(height: 16),
                  ],
                ),
              ),
            ),
            if (_error != null)
              ConstrainedBox(
                constraints: BoxConstraints(
                  maxHeight: MediaQuery.sizeOf(context).height * .22,
                ),
                child: SingleChildScrollView(
                  child: SettingsInlineError(message: _error!),
                ),
              ),
            const SizedBox(height: 12),
            Wrap(
              alignment: WrapAlignment.end,
              spacing: 12,
              runSpacing: 8,
              children: [
                TextButton(
                  onPressed: _busy ? null : () => Navigator.pop(context),
                  child: Text(l.settingsCancel),
                ),
                FilledButton(
                  key: const ValueKey('mcp-create-confirm'),
                  onPressed: _busy ? null : () => _convert(save: true),
                  child: Text(l.settingsSave),
                ),
              ],
            ),
          ],
        ),
      ),
    );
    return wide
        ? Dialog(
            alignment: Alignment.centerRight,
            insetPadding: EdgeInsets.zero,
            shape: const RoundedRectangleBorder(),
            child: SizedBox(width: 520, child: content),
          )
        : Dialog.fullscreen(child: content);
  }
}
