import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_semantic_colors.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_identity.dart';
import 'account_sections.dart';
import 'account_usage_view.dart' show AccountStatusBadge;

class AccountDetailsHeader extends StatelessWidget {
  const AccountDetailsHeader({
    required this.value,
    required this.onEdit,
    this.onBack,
    this.onEnabledChanged,
    required this.onDelete,
    required this.onSetDefault,
    this.onRestart,
    super.key,
  });
  final AccountDetailsPresentation value;
  final VoidCallback onEdit;
  final VoidCallback? onBack;
  final ValueChanged<bool>? onEnabledChanged;
  final VoidCallback onDelete;
  final VoidCallback onSetDefault;
  final VoidCallback? onRestart;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final scale = MediaQuery.textScalerOf(context).scale(14) / 14;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 12,
        children: [
          _navigationBar(context, compact: constraints.maxWidth < 300 * scale),
          _identityRow(context, compact: constraints.maxWidth < 300 * scale),
        ],
      );
    },
  );

  Widget _navigationBar(BuildContext context, {required bool compact}) {
    final l10n = AppLocalizations.of(context);
    final menu = _managementMenu(context, l10n);
    return Row(
      spacing: 4,
      children: [
        Expanded(
          child: Align(
            alignment: AlignmentDirectional.centerStart,
            child: onBack == null
                ? null
                : _toolbarAction(
                    context,
                    key: const ValueKey<String>('account-back'),
                    label: l10n.accountsBack,
                    tooltip: l10n.accountsBack,
                    icon: Icons.arrow_back,
                    onPressed: onBack!,
                    compact: compact,
                  ),
          ),
        ),
        if (value.canEdit)
          _toolbarAction(
            context,
            key: const ValueKey<String>('account-edit'),
            label: l10n.settingsEdit,
            tooltip: l10n.settingsEditAccount,
            icon: Icons.edit_outlined,
            onPressed: onEdit,
            compact: compact,
          ),
        ?menu,
      ],
    );
  }

  Widget? _managementMenu(BuildContext context, AppLocalizations l10n) {
    if (onRestart == null && !value.canSetDefault && !value.canDelete) {
      return null;
    }
    final scheme = Theme.of(context).colorScheme;
    const restart = AcpAccountAction.restart;
    return AccountMenuButton(
      buttonKey: const ValueKey<String>('account-details-menu'),
      iconStyle: accountToolbarIconStyle,
      tooltip: l10n.settingsAccountActions,
      menuChildren: [
        if (onRestart != null)
          MenuItemButton(
            key: ValueKey<String>(AccountViewKeyValues.acpAction(restart.name)),
            leadingIcon: const Icon(Icons.restart_alt),
            onPressed: onRestart,
            child: Text(l10n.acpAccountRestart),
          ),
        if (value.canSetDefault)
          MenuItemButton(
            key: const ValueKey<String>('account-details-set-default'),
            leadingIcon: const Icon(Icons.star_outline),
            onPressed: onSetDefault,
            child: Text(l10n.settingsSetAsDefaultAccount),
          ),
        if (value.canDelete && (onRestart != null || value.canSetDefault))
          const Divider(height: 9),
        if (value.canDelete)
          MenuItemButton(
            key: const ValueKey<String>('account-details-delete'),
            style: MenuItemButton.styleFrom(
              foregroundColor: scheme.error,
              iconColor: scheme.error,
            ),
            leadingIcon: const Icon(Icons.delete_outline),
            onPressed: onDelete,
            child: Text(l10n.settingsDeleteAccount),
          ),
      ],
    );
  }

  Widget _toolbarAction(
    BuildContext context, {
    required Key key,
    required String label,
    required String tooltip,
    required IconData icon,
    required VoidCallback onPressed,
    required bool compact,
  }) => compact
      ? IconButton(
          key: key,
          tooltip: tooltip,
          style: accountToolbarIconStyle,
          onPressed: onPressed,
          icon: Icon(icon, size: 20),
        )
      : Tooltip(
          message: tooltip,
          excludeFromSemantics: true,
          child: TextButton.icon(
            key: key,
            style: accountActionButtonStyle(context),
            onPressed: onPressed,
            icon: Icon(icon, size: 18),
            label: Text(label),
          ),
        );

  Widget _identityRow(BuildContext context, {required bool compact}) {
    final l10n = AppLocalizations.of(context);
    return Row(
      spacing: 8,
      children: [
        Expanded(
          child: AccountIdentity(
            name: value.name,
            iconKey: value.iconKey,
            subtitle: value.endpoint,
            layout: AccountIdentityLayout.header,
            badge: switch (value.content) {
              NativeAccountDetailsContent() => null,
              AcpAccountDetailsContent() => AccountStatusBadge(
                label: l10n.acpAccountProviderChip,
                indicator: Theme.of(context)
                    .extension<StudioSemanticColors>()
                    ?.activeIndicator,
              ),
            },
          ),
        ),
        if (value.enabled case final enabled?)
          AccountEnabledSwitch(
            name: value.name,
            enabled: enabled,
            compact: compact,
            onChanged: value.canEdit ? onEnabledChanged : null,
          ),
      ],
    );
  }
}
