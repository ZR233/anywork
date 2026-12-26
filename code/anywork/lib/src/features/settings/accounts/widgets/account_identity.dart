import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../shared/widgets/account_brand.dart';
import 'account_sections.dart';

/// Shared account identity geometry. Layout, never provider identity inference.
enum AccountIdentityLayout { list, header, compact }

enum AccountIdentitySubtitleLayout { selectable, singleLine }

class AccountIdentity extends StatelessWidget {
  const AccountIdentity({
    required this.name,
    this.iconKey,
    this.subtitle,
    this.isDefault = false,
    this.layout = AccountIdentityLayout.list,
    this.subtitleLayout = AccountIdentitySubtitleLayout.selectable,
    this.badge,
    super.key,
  });
  final String name;
  final String? iconKey;
  final String? subtitle;
  final bool isDefault;
  final AccountIdentityLayout layout;
  final AccountIdentitySubtitleLayout subtitleLayout;
  final Widget? badge;

  @override
  Widget build(BuildContext context) {
    final header = layout == AccountIdentityLayout.header;
    final subtitleStyle = Theme.of(context).textTheme.bodySmall
        ?.copyWith(color: Theme.of(context).colorScheme.onSurfaceVariant);
    return Row(
      children: [
        AccountBrandMark(
          fallbackName: name,
          iconKey: iconKey,
          size: header
              ? 48
              : layout == AccountIdentityLayout.compact
              ? 28
              : 36,
          active: isDefault,
        ),
        SizedBox(width: header ? 14 : 12),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Wrap(
                spacing: 8,
                runSpacing: 4,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  Text(
                    name,
                    style:
                        (header
                                ? Theme.of(context).textTheme.headlineSmall
                                : Theme.of(context).textTheme.titleMedium)
                            ?.copyWith(fontWeight: FontWeight.w700),
                  ),
                  if (isDefault)
                    Chip(
                      label: Text(
                        AppLocalizations.of(context).settingsDefaultBadge,
                      ),
                      visualDensity: VisualDensity.compact,
                      padding: EdgeInsets.zero,
                      labelStyle: Theme.of(context).textTheme.labelSmall,
                    ),
                  ?badge,
                ],
              ),
              if (subtitle != null && subtitle!.isNotEmpty)
                switch (subtitleLayout) {
                  AccountIdentitySubtitleLayout.selectable =>
                    AccountSelectableText(subtitle!, style: subtitleStyle),
                  AccountIdentitySubtitleLayout.singleLine => Tooltip(
                    message: subtitle!,
                    child: Text(
                      subtitle!,
                      maxLines: 1,
                      softWrap: false,
                      overflow: TextOverflow.ellipsis,
                      style: subtitleStyle,
                    ),
                  ),
                },
            ],
          ),
        ),
      ],
    );
  }
}

class AccountEnabledSwitch extends StatelessWidget {
  const AccountEnabledSwitch({
    required this.name,
    required this.enabled,
    required this.onChanged,
    super.key,
  });

  final String name;
  final bool enabled;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final label = enabled
        ? l10n.accountsDisableAccount
        : l10n.accountsEnableAccount;
    return Material(
      type: MaterialType.transparency,
      child: InkWell(
        borderRadius: BorderRadius.circular(StudioRadii.md),
        onTap: onChanged == null ? null : () => onChanged!(!enabled),
        child: Padding(
          padding: const EdgeInsets.only(left: 6),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                enabled
                    ? l10n.settingsCapabilityEnabled
                    : l10n.accountsDisabled,
                style: Theme.of(context).textTheme.labelMedium,
              ),
              const SizedBox(width: 8),
              Tooltip(
                message: label,
                excludeFromSemantics: true,
                child: Semantics(
                  label: '${l10n.accountsEnableAccount} · $name',
                  child: Switch(value: enabled, onChanged: onChanged),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
