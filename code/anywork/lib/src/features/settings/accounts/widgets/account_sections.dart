import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';

export 'account_billing_control.dart';
export 'account_menu_button.dart';

Color accountGroupSurface(BuildContext context) =>
    Theme.of(context).colorScheme.brightness == Brightness.light
    ? Color.alphaBlend(
        Colors.white.withValues(alpha: 0.68),
        Theme.of(context).colorScheme.surfaceContainerLowest,
      )
    : Theme.of(context).colorScheme.surfaceContainerHigh;

ButtonStyle accountActionButtonStyle(BuildContext context) => ButtonStyle(
  minimumSize: const WidgetStatePropertyAll(Size(0, 44)),
  visualDensity: VisualDensity.standard,
  textStyle: WidgetStatePropertyAll(Theme.of(context).textTheme.labelLarge),
);

String accountBillingLabel(AppLocalizations l10n, AccountBilling billing) =>
    switch (billing) {
      AccountBilling.unknown => l10n.settingsBillingUnknown,
      AccountBilling.metered => l10n.settingsBillingMetered,
      AccountBilling.subscription => l10n.settingsBillingSubscription,
      AccountBilling.noCharge => l10n.settingsNoCharge,
    };

String accountConnectionLabel(AppLocalizations l10n, AccountConnection value) =>
    switch (value) {
      AccountConnection.automatic => l10n.accountsAutomatic,
      AccountConnection.http => l10n.accountsHttp,
      AccountConnection.webSocket => l10n.accountsWebSocket,
    };

const accountToolbarIconStyle = ButtonStyle(
  minimumSize: WidgetStatePropertyAll(Size(44, 44)),
  visualDensity: VisualDensity.standard,
  padding: WidgetStatePropertyAll(EdgeInsets.zero),
);

/// An account readout and its related actions. Keep the action order when
/// wrapping; narrow panes place the same group below the readout, at the end.
class AccountActionLayout extends StatelessWidget {
  const AccountActionLayout({
    required this.information,
    required this.actions,
    this.minInlineWidth = 460,
    super.key,
  });

  final Widget information;
  final List<Widget> actions;
  final double minInlineWidth;

  @override
  Widget build(BuildContext context) {
    if (actions.isEmpty) return information;
    final buttons = Wrap(
      alignment: WrapAlignment.end,
      crossAxisAlignment: WrapCrossAlignment.center,
      spacing: 8,
      runSpacing: 6,
      children: actions,
    );
    return LayoutBuilder(
      builder: (context, constraints) {
        final scale = MediaQuery.textScalerOf(context).scale(14) / 14;
        if (!constraints.hasBoundedWidth ||
            constraints.maxWidth < minInlineWidth * scale) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 8,
            children: [information, buttons],
          );
        }
        return Row(
          spacing: 12,
          children: [
            Expanded(child: information),
            ConstrainedBox(
              constraints: BoxConstraints(
                maxWidth: (constraints.maxWidth - 12) * .64,
              ),
              child: buttons,
            ),
          ],
        );
      },
    );
  }
}

/// Account-domain section, not a replacement design system.
class AccountSection extends StatelessWidget {
  const AccountSection({
    this.title,
    required this.child,
    this.actions = const [],
    super.key,
  });
  final String? title;
  final Widget child;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    final heading = title?.trim();
    final hasHeading = heading != null && heading.isNotEmpty;
    return Padding(
      padding: const EdgeInsets.only(bottom: 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (hasHeading || actions.isNotEmpty) ...[
            Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 12,
              runSpacing: 8,
              children: [
                if (hasHeading)
                  Text(
                    heading,
                    style: Theme.of(context).textTheme.titleSmall?.copyWith(
                      color: Theme.of(context).colorScheme.onSurface,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                if (actions.isNotEmpty)
                  Wrap(spacing: 8, runSpacing: 8, children: actions),
              ],
            ),
            const SizedBox(height: 8),
          ],
          Material(
            color: accountGroupSurface(context),
            borderRadius: BorderRadius.circular(12),
            clipBehavior: Clip.antiAlias,
            child: Padding(
              padding: const EdgeInsets.all(16),
              child: DefaultTextStyle.merge(
                style: Theme.of(context).textTheme.bodyMedium!,
                child: child,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// A selectable value owns only its text-scroll storage. The local PageStorage
/// boundary stops ancestor page/ExpansionTile keys from identifying this offset.
class AccountSelectableText extends StatefulWidget {
  const AccountSelectableText(this.data, {this.style, super.key});
  final String data;
  final TextStyle? style;

  @override
  State<AccountSelectableText> createState() => _AccountSelectableTextState();
}

class _AccountSelectableTextState extends State<AccountSelectableText> {
  final PageStorageBucket _scrollStorage = PageStorageBucket();

  @override
  Widget build(BuildContext context) => PageStorage(
    bucket: _scrollStorage,
    child: SelectableText(
      widget.data,
      key: const PageStorageKey<String>('account-selectable-text-scroll'),
      style: widget.style,
    ),
  );
}

class AccountFacts extends StatelessWidget {
  const AccountFacts({required this.facts, super.key});
  final List<AccountDisplayFact> facts;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      for (final fact in facts)
        Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: LayoutBuilder(
            builder: (context, constraints) {
              final label = Text(
                fact.label,
                style: Theme.of(context).textTheme.bodyMedium?.copyWith(
                  color: Theme.of(context).colorScheme.onSurfaceVariant,
                ),
              );
              final value = AccountSelectableText(
                fact.value,
                style: Theme.of(context).textTheme.bodyMedium,
              );
              return constraints.maxWidth < 460
                  ? Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [label, const SizedBox(height: 4), value],
                    )
                  : Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        SizedBox(width: 180, child: label),
                        Expanded(child: value),
                      ],
                    );
            },
          ),
        ),
    ],
  );
}

class AccountInlineError extends StatelessWidget {
  const AccountInlineError({
    required this.message,
    this.onRetry,
    this.callout = false,
    super.key,
  });
  final String message;
  final VoidCallback? onRetry;
  final bool callout;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final content = _messageRow(context);
    return callout
        ? DecoratedBox(
            decoration: BoxDecoration(
              color: scheme.errorContainer,
              borderRadius: BorderRadius.circular(10),
              border: Border.all(color: scheme.error.withValues(alpha: .25)),
            ),
            child: Padding(padding: const EdgeInsets.all(12), child: content),
          )
        : Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: content,
          );
  }

  Widget _messageRow(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Icon(Icons.error_outline, size: 18, color: scheme.error),
        ),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                message,
                style:
                    (callout
                            ? theme.textTheme.bodySmall
                            : theme.textTheme.bodyMedium)
                        ?.copyWith(
                          color: callout
                              ? scheme.onErrorContainer
                              : scheme.error,
                        ),
              ),
              if (onRetry != null)
                Align(
                  alignment: AlignmentDirectional.centerEnd,
                  child: TextButton(
                    style: accountActionButtonStyle(context).copyWith(
                      foregroundColor: WidgetStatePropertyAll(scheme.error),
                    ),
                    onPressed: onRetry,
                    child: Text(AppLocalizations.of(context).accountsRetry),
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }
}

/// Controller owns only Flutter editing geometry/composing, never a business draft.
/// External raw values remain authoritative; change callbacks contain raw input.
class AccountRawTextField extends StatefulWidget {
  const AccountRawTextField({
    required this.value,
    required this.label,
    required this.onChanged,
    this.enabled = true,
    this.obscure = false,
    this.maxLines = 1,
    this.keyboardType,
    this.hint,
    this.suffix,
    this.prefixIcon,
    this.suffixIcon,
    this.decoration,
    this.focusNode,
    this.autofocus = false,
    super.key,
  });
  final AccountTextPresentation value;
  final String label;
  final ValueChanged<String> onChanged;
  final bool enabled;
  final bool obscure;
  final int maxLines;
  final TextInputType? keyboardType;
  final String? hint;
  final String? suffix;
  final Widget? prefixIcon;
  final Widget? suffixIcon;
  final InputDecoration? decoration;
  final FocusNode? focusNode;
  final bool autofocus;

  @override
  State<AccountRawTextField> createState() => _AccountRawTextFieldState();
}

class _AccountRawTextFieldState extends State<AccountRawTextField> {
  // Keep input geometry in this field's lifetime, never in an ancestor's
  // expansion-bool or page-scroll entry. Flutter owns the inner ScrollController.
  final PageStorageBucket _scrollStorage = PageStorageBucket();
  late final TextEditingController _controller = TextEditingController(
    text: widget.value.raw,
  );
  bool _reveal = false;

  @override
  void didUpdateWidget(covariant AccountRawTextField oldWidget) {
    super.didUpdateWidget(oldWidget);
    // An unrelated rebuild must not replace active IME composing geometry.
    // A changed external raw value is an intentional authoritative update.
    if (oldWidget.value.raw != widget.value.raw &&
        _controller.text != widget.value.raw) {
      final oldSelection = _controller.selection;
      final length = widget.value.raw.length;
      _controller.value = TextEditingValue(
        text: widget.value.raw,
        selection: oldSelection.isValid
            ? TextSelection(
                baseOffset: oldSelection.baseOffset.clamp(0, length),
                extentOffset: oldSelection.extentOffset.clamp(0, length),
              )
            : TextSelection.collapsed(offset: length),
      );
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => PageStorage(
    bucket: _scrollStorage,
    child: TextField(
      key: const PageStorageKey<String>('account-input-scroll'),
      controller: _controller,
      focusNode: widget.focusNode,
      autofocus: widget.autofocus,
      onChanged: widget.onChanged,
      enabled: widget.enabled,
      obscureText: widget.obscure && !_reveal,
      autocorrect: !widget.obscure,
      enableSuggestions: !widget.obscure,
      maxLines: widget.maxLines,
      keyboardType: widget.keyboardType,
      style: Theme.of(context).textTheme.bodyLarge,
      decoration:
          widget.decoration ??
          InputDecoration(
            labelStyle: Theme.of(context).textTheme.bodyLarge,
            prefixIcon: widget.prefixIcon,
            labelText: widget.label,
            hintText: widget.hint,
            suffixText: widget.suffix,
            errorText: widget.value.error,
            helperText: widget.value.helper,
            errorMaxLines: 4,
            helperMaxLines: 4,
            suffixIcon: widget.obscure
                ? IconButton(
                    tooltip: _reveal
                        ? AppLocalizations.of(context).accountsHideCredential
                        : AppLocalizations.of(context).accountsShowCredential,
                    onPressed: widget.enabled
                        ? () => setState(() => _reveal = !_reveal)
                        : null,
                    icon: Icon(
                      _reveal
                          ? Icons.visibility_off_outlined
                          : Icons.visibility_outlined,
                    ),
                  )
                : widget.suffixIcon,
          ),
    ),
  );
}
