import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_feedback.dart';
import 'bot_status_widgets.dart';

class BotEdits {
  const BotEdits({
    required this.name,
    required this.workspaceId,
    required this.appId,
    required this.secret,
  });

  final String name;
  final String workspaceId;
  final String appId;
  final BotSecretUpdate secret;
}

/// App Secret 仅存在于当前打开的编辑弹窗内存和提交命令中。
/// 关闭或保存后立即清空，绝不写入任何草稿或 driver 投影。
class BotEditorDialog extends StatefulWidget {
  const BotEditorDialog({
    super.key,
    required this.bot,
    required this.projects,
    required this.onSave,
  });

  final BotSnapshot bot;
  final List<StudioProject> projects;
  final Future<void> Function(BotEdits) onSave;

  @override
  State<BotEditorDialog> createState() => _BotEditorDialogState();
}

class _BotEditorDialogState extends State<BotEditorDialog> {
  late final _name = TextEditingController(text: widget.bot.name);
  late final _appId = TextEditingController(text: widget.bot.appId);
  final _secret = TextEditingController();
  late String _workspaceId = widget.bot.workspaceId;
  bool _obscureSecret = true;
  bool _clearSecret = false;
  bool _busy = false;
  String? _error;

  @override
  void dispose() {
    _secret.clear();
    _secret.dispose();
    _name.dispose();
    _appId.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    setState(() {
      _busy = true;
      _error = null;
    });
    final secret = _clearSecret
        ? const BotSecretClear()
        : _secret.text.isEmpty
        ? const BotSecretPreserve()
        : BotSecretReplace(_secret.text);
    try {
      await widget.onSave(
        BotEdits(
          name: _name.text,
          workspaceId: _workspaceId,
          appId: _appId.text,
          secret: secret,
        ),
      );
      _secret.clear();
      if (mounted) Navigator.pop(context);
    } catch (error) {
      if (mounted) {
        setState(() {
          _error = error is StudioFailure
              ? error.message
              : context.l10n.settingsBotsOperationFailed;
        });
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AlertDialog(
      backgroundColor: scheme.surfaceContainerLowest,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(18),
        side: BorderSide(color: scheme.outlineVariant.withValues(alpha: 0.65)),
      ),
      title: Row(
        children: [
          const BotAvatar(size: 36),
          const SizedBox(width: 12),
          Expanded(
            child: Text(
              context.l10n.settingsBotsEdit,
              style: Theme.of(context).textTheme.titleLarge
                  ?.copyWith(fontWeight: FontWeight.w600),
            ),
          ),
        ],
      ),
      content: SizedBox(
        width: 460,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (_error case final error?) ...[
                SettingsInlineError(message: error),
                const SizedBox(height: 14),
              ],
              Text(
                context.l10n.botsEditorBasicSection,
                style: Theme.of(context).textTheme.labelLarge?.copyWith(
                  color: scheme.onSurfaceVariant,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 10),
              TextField(
                key: StudioDriverKeys.botsName,
                controller: _name,
                enabled: !_busy,
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsName,
                ),
              ),
              const SizedBox(height: 12),
              DropdownButtonFormField<String>(
                initialValue: _workspaceId,
                isExpanded: true,
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsProject,
                ),
                items: [
                  DropdownMenuItem(
                    value: '',
                    child: Text(context.l10n.settingsBotsNoProject),
                  ),
                  for (final project in widget.projects)
                    DropdownMenuItem(
                      value: project.id,
                      child: Text(
                        project.name,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                  if (_workspaceId.isNotEmpty &&
                      !widget.projects.any(
                        (project) => project.id == _workspaceId,
                      ))
                    DropdownMenuItem(
                      value: _workspaceId,
                      child: Text(
                        _workspaceId,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                ],
                onChanged: _busy
                    ? null
                    : (id) => setState(() => _workspaceId = id ?? ''),
              ),
              const SizedBox(height: 20),
              Row(
                children: [
                  Expanded(
                    child: Text(
                      context.l10n.botsEditorCredentialsSection,
                      style: Theme.of(context).textTheme.labelLarge?.copyWith(
                        color: scheme.onSurfaceVariant,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                  BotStatusPill(
                    label: botCredentialLabel(context, widget.bot.credential),
                    tone: botCredentialTone(widget.bot.credential),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              TextField(
                controller: _appId,
                readOnly: !widget.bot.canChangeAppId,
                enabled: !_busy,
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsAppId,
                  suffixIcon: widget.bot.canChangeAppId
                      ? null
                      : const Icon(Icons.lock_outline, size: 18),
                ),
              ),
              if (!widget.bot.canChangeAppId) ...[
                const SizedBox(height: 6),
                Align(
                  alignment: Alignment.centerLeft,
                  child: BotStatusPill(
                    label: context.l10n.settingsBotsAppIdLocked,
                    tone: StudioTone.neutral,
                    icon: Icons.lock_outline,
                  ),
                ),
              ],
              const SizedBox(height: 12),
              TextField(
                controller: _secret,
                obscureText: _obscureSecret,
                enabled: !_busy && !_clearSecret,
                autocorrect: false,
                enableSuggestions: false,
                decoration: InputDecoration(
                  labelText: context.l10n.settingsBotsSecret,
                  helperText: context.l10n.settingsBotsPreserveSecret,
                  suffixIcon: IconButton(
                    onPressed: _busy || _clearSecret
                        ? null
                        : () =>
                              setState(() => _obscureSecret = !_obscureSecret),
                    icon: Icon(
                      _obscureSecret
                          ? Icons.visibility_outlined
                          : Icons.visibility_off_outlined,
                      size: 18,
                    ),
                  ),
                ),
              ),
              const SizedBox(height: 8),
              SwitchListTile(
                contentPadding: EdgeInsets.zero,
                dense: true,
                value: _clearSecret,
                title: Text(
                  context.l10n.settingsBotsClearSecret,
                  style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                    color: _clearSecret
                        ? context.colors.error
                        : context.colors.onSurface,
                  ),
                ),
                onChanged: _busy
                    ? null
                    : (value) => setState(() {
                        _clearSecret = value;
                        if (_clearSecret) _secret.clear();
                      }),
              ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: _busy ? null : () => Navigator.pop(context),
          child: Text(context.l10n.settingsBotsDismiss),
        ),
        FilledButton(
          key: StudioDriverKeys.botsSave,
          onPressed: _busy ? null : _submit,
          child: Text(context.l10n.settingsBotsSave),
        ),
      ],
    );
  }
}
