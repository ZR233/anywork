import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';

/// 只确认目标配置；调用方持有打开确认框时的 bot 身份与 revision。
class BotDeleteDialog extends StatelessWidget {
  const BotDeleteDialog({super.key, required this.name});

  final String name;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return AlertDialog(
      key: StudioDriverKeys.botsDeleteDialog,
      scrollable: true,
      title: Text(context.l10n.botsDeleteConfigTitle(name)),
      content: Text(context.l10n.botsDeleteConfigBody),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(false),
          child: Text(context.l10n.commonCancel),
        ),
        FilledButton(
          key: StudioDriverKeys.botsDeleteConfirm,
          style: FilledButton.styleFrom(
            backgroundColor: scheme.error,
            foregroundColor: scheme.onError,
          ),
          onPressed: () => Navigator.of(context).pop(true),
          child: Text(context.l10n.botsDeleteConfig),
        ),
      ],
    );
  }
}
