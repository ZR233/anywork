import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../domain/models/studio_models.dart';
import '../../l10n/studio_l10n.dart';
import 'settings_common.dart';

class InstructionsTab extends StatefulWidget {
  const InstructionsTab({
    super.key,
    required this.settings,
    required this.onCommand,
  });

  final InstructionsSettingsView settings;
  final Future<void> Function(SettingsFieldCommand) onCommand;

  @override
  State<InstructionsTab> createState() => _InstructionsTabState();
}

class _InstructionsTabState extends State<InstructionsTab> {
  late final TextEditingController _baseController;
  late final TextEditingController _developerController;
  late final TextEditingController _userController;
  Timer? _saveTimer;
  bool _saving = false;
  int _section = 0;
  String? _error;

  @override
  void initState() {
    super.initState();
    _baseController = TextEditingController(text: widget.settings.baseOverride);
    _developerController = TextEditingController(
      text: widget.settings.developer,
    );
    _userController = TextEditingController(text: widget.settings.user);
  }

  @override
  void didUpdateWidget(covariant InstructionsTab oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (_saving) {
      return;
    }
    if (oldWidget.settings.baseOverride != widget.settings.baseOverride &&
        _baseController.text != widget.settings.baseOverride) {
      _baseController.text = widget.settings.baseOverride;
    }
    if (oldWidget.settings.developer != widget.settings.developer &&
        _developerController.text != widget.settings.developer) {
      _developerController.text = widget.settings.developer;
    }
    if (oldWidget.settings.user != widget.settings.user &&
        _userController.text != widget.settings.user) {
      _userController.text = widget.settings.user;
    }
  }

  @override
  void dispose() {
    _saveTimer?.cancel();
    _baseController.dispose();
    _developerController.dispose();
    _userController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final labels = [
      context.l10n.settingsBaseInstructions,
      context.l10n.settingsDeveloperInstructions,
      context.l10n.settingsUserContext,
    ];
    final hints = [
      context.l10n.settingsBaseInstructionsHint,
      context.l10n.settingsDeveloperInstructionsHint,
      context.l10n.settingsUserContextHint,
    ];
    final controllers = [
      _baseController,
      _developerController,
      _userController,
    ];
    return SettingsPageLayout(
      header: SettingsHeader(
        title: context.l10n.settingsInstructionsTitle,
        subtitle: context.l10n.settingsInstructionsSubtitle,
        trailing: _saving
            ? const SizedBox(width: 80, child: LinearProgressIndicator())
            : null,
      ),
      toolbar: Align(
        alignment: Alignment.centerLeft,
        child: Container(
          padding: const EdgeInsets.all(3),
          decoration: BoxDecoration(
            color: context.colors.surfaceContainerHigh,
            borderRadius: BorderRadius.circular(10),
            border: Border.all(
              color: context.colors.outlineVariant.withValues(alpha: 0.72),
            ),
          ),
          child: Wrap(
            spacing: 4,
            runSpacing: 4,
            children: [
              for (var index = 0; index < labels.length; index++)
                TextButton(
                  key: ValueKey('instruction-section-$index'),
                  onPressed: () => setState(() => _section = index),
                  style: TextButton.styleFrom(
                    foregroundColor: index == _section
                        ? context.colors.onSurface
                        : context.colors.onSurfaceVariant,
                    backgroundColor: index == _section
                        ? context.colors.surfaceContainerLowest
                        : Colors.transparent,
                    padding: const EdgeInsets.symmetric(
                      horizontal: 14,
                      vertical: 8,
                    ),
                    minimumSize: const Size(0, 34),
                    tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                    shape: RoundedRectangleBorder(
                      borderRadius: BorderRadius.circular(7),
                    ),
                    textStyle: context.text.labelLarge?.copyWith(
                      fontWeight: index == _section
                          ? FontWeight.w600
                          : FontWeight.w500,
                    ),
                  ),
                  child: Text(labels[index]),
                ),
            ],
          ),
        ),
      ),
      child: ListView(
        padding: const EdgeInsets.only(bottom: 24),
        children: [
          TextField(
            key: ValueKey('instruction-editor-$_section'),
            controller: controllers[_section],
            minLines: 16,
            maxLines: null,
            style: context.text.bodyMedium?.copyWith(height: 1.7),
            decoration: InputDecoration(
              filled: true,
              fillColor: context.colors.surfaceContainerLowest,
              hintText: hints[_section],
              alignLabelWithHint: true,
              contentPadding: const EdgeInsets.all(20),
            ),
            onChanged: (_) => _scheduleSave(),
          ),
          if (_error != null) ...[
            const SizedBox(height: 12),
            SettingsInlineError(message: _error!),
          ],
        ],
      ),
    );
  }

  void _scheduleSave() {
    _saveTimer?.cancel();
    _saveTimer = Timer(const Duration(milliseconds: 650), () {
      unawaited(_save());
    });
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _error = null;
    });
    try {
      if (_baseController.text != widget.settings.baseOverride) {
        await widget.onCommand(
          InstructionBaseOverrideCommand(_baseController.text),
        );
      }
      if (_developerController.text != widget.settings.developer) {
        await widget.onCommand(
          InstructionDeveloperCommand(_developerController.text),
        );
      }
      if (_userController.text != widget.settings.user) {
        await widget.onCommand(InstructionUserCommand(_userController.text));
      }
    } catch (error) {
      if (mounted) {
        setState(() => _error = error.toString());
      }
    } finally {
      if (mounted) {
        setState(() => _saving = false);
      }
    }
  }
}
