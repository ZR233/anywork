import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/composer_configuration_bar.dart';
import '../../../../shared/studio_chrome.dart';
import '../../../../shared/studio_menu_label.dart';
import '../../../../shared/widgets/studio_menu_button.dart';
import '../state/acp_view_state.dart';
import '../state/acp_model_reference_presentation.dart';

String _currentLabel(AcpConfigControlPresentation control) => switch (control) {
  AcpSelectConfigControl(:final currentLabel) => currentLabel,
  AcpLegacyModeConfigControl(:final currentModeLabel) => currentModeLabel,
  AcpBooleanConfigControl(:final name) => name,
};

Key _controlKey(AcpConfigControlPresentation control) =>
    control is AcpLegacyModeConfigControl
    ? const ValueKey(AcpViewKeyValues.configLegacyMode)
    : ValueKey(AcpViewKeyValues.configControl(control.id));

String _controlName(
  BuildContext context,
  AcpConfigControlPresentation control,
) => switch (control) {
  AcpSelectConfigControl(:final name) => name,
  AcpBooleanConfigControl(:final name) => name,
  AcpLegacyModeConfigControl() => context.l10n.acpConfigModeFallbackLabel,
};

String _controlTooltip(
  BuildContext context,
  AcpConfigControlPresentation control,
) {
  final description = control.description?.trim();
  final name = _controlName(context, control);
  return description == null || description.isEmpty
      ? name
      : '$name\n$description';
}

bool _isCommon(AcpConfigControlPresentation control) => switch (control) {
  AcpLegacyModeConfigControl() => true,
  AcpSelectConfigControl(:final category) =>
    category == AcpConfigCategoryKind.mode ||
        category == AcpConfigCategoryKind.model ||
        category == AcpConfigCategoryKind.thoughtLevel,
  AcpBooleanConfigControl() => false,
};

/// Presents server-owned configuration without inferring categories or values.
class AcpConfigurationBar extends StatelessWidget {
  const AcpConfigurationBar({
    super.key,
    required this.state,
    required this.onSelectValue,
    required this.onBooleanChanged,
    required this.onSelectLegacyMode,
    this.disabledTooltip,
    this.leadingEntries = const [],
    this.references = const {},
  });

  final AcpConfigurationViewState state;
  final void Function(String configId, String valueId) onSelectValue;
  final void Function(String configId, bool value) onBooleanChanged;
  final ValueChanged<String> onSelectLegacyMode;
  final String? disabledTooltip;
  final List<ComposerConfigurationEntry> leadingEntries;
  final Map<String, AcpModelReferencePresentation> references;

  @override
  Widget build(BuildContext context) {
    final interactive = state.enabled && !state.pending;
    final commonCategories = <AcpConfigCategoryKind>{};
    final inlineIds = <String>{};
    for (final control in state.controls) {
      if (!_isCommon(control)) continue;
      final category = switch (control) {
        AcpSelectConfigControl(:final category) => category,
        AcpLegacyModeConfigControl() => AcpConfigCategoryKind.mode,
        AcpBooleanConfigControl() => null,
      };
      if (category != null && commonCategories.add(category)) {
        inlineIds.add(control.id);
      }
    }
    final lockedMessage = state.pending
        ? context.l10n.acpConfigApplying
        : disabledTooltip ?? context.l10n.acpComposerBlockerNotReady;
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (state.errorMessage case final error?)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: StudioInlineMessage(
              icon: Icons.error_outline_rounded,
              message: context.l10n.acpConfigFailed(error),
              color: context.colors.error,
            ),
          ),
        ComposerConfigurationBar(
          moreTooltip: context.l10n.acpConfigMoreLabel,
          entries: [
            ...leadingEntries,
            for (final control in state.controls)
              ComposerConfigurationEntry(
                id: control.id,
                measureInlineWidth: inlineIds.contains(control.id)
                    ? (context) => _inlineLabel(
                        control,
                        interactive,
                      ).measureWidth(context)
                    : null,
                inline: inlineIds.contains(control.id)
                    ? StudioMenuButton(
                        key: _controlKey(control),
                        enabled: interactive,
                        tooltip: interactive
                            ? _controlTooltip(context, control)
                            : lockedMessage,
                        menuChildren: _choices(
                          context,
                          control,
                          interactive,
                          references,
                        ),
                        buttonStyle: TextButton.styleFrom(
                          padding: EdgeInsets.zero,
                          minimumSize: Size.zero,
                          tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                        ),
                        child: _inlineLabel(control, interactive),
                      )
                    : null,
                menuItem: Tooltip(
                  key: _controlKey(control),
                  message: interactive
                      ? _controlTooltip(context, control)
                      : lockedMessage,
                  child: control is AcpBooleanConfigControl
                      ? CheckboxMenuButton(
                          value: control.currentValue,
                          onChanged: interactive
                              ? (value) {
                                  if (value != null) {
                                    onBooleanChanged(control.id, value);
                                  }
                                }
                              : null,
                          child: Text(control.name),
                        )
                      : SubmenuButton(
                          menuChildren: interactive
                              ? _choices(
                                  context,
                                  control,
                                  interactive,
                                  references,
                                )
                              : const [],
                          child: Text(
                            '${_controlName(context, control)} · ${_currentLabel(control)}',
                          ),
                        ),
                ),
              ),
          ],
        ),
      ],
    );
  }

  List<Widget> _choices(
    BuildContext context,
    AcpConfigControlPresentation control,
    bool interactive,
    Map<String, AcpModelReferencePresentation> references,
  ) {
    final (flat, groups, current) = switch (control) {
      AcpSelectConfigControl(
        :final flatOptions,
        :final groups,
        :final currentValue,
      ) =>
        (flatOptions, groups, currentValue),
      AcpLegacyModeConfigControl(:final modes, :final currentModeId) => (
        modes,
        const <AcpSelectGroupPresentation>[],
        currentModeId,
      ),
      AcpBooleanConfigControl() => (
        const <AcpSelectChoicePresentation>[],
        const <AcpSelectGroupPresentation>[],
        '',
      ),
    };
    final isModel =
        control is AcpSelectConfigControl &&
        control.category == AcpConfigCategoryKind.model;
    List<Widget> items(List<AcpSelectChoicePresentation> options) {
      final showPrices =
          isModel &&
          options.any((option) {
            final reference = references[option.value];
            return reference?.quote != null ||
                reference?.planner != null ||
                reference?.executor != null;
          });
      final layout = showPrices ? _ModelPriceLayout(context) : null;

      Widget choice(AcpSelectChoicePresentation option) {
        final reference = showPrices ? references[option.value] : null;
        final selected = option.value == current;
        return Tooltip(
          message: option.description ?? option.name,
          child: MenuItemButton(
            key: ValueKey(
              AcpViewKeyValues.configChoice(control.id, option.value),
            ),
            onPressed: interactive
                ? () => control is AcpLegacyModeConfigControl
                      ? onSelectLegacyMode(option.value)
                      : onSelectValue(control.id, option.value)
                : null,
            style: layout == null ? null : _ModelPriceLayout.itemStyle,
            leadingIcon: layout == null
                ? Icon(selected ? Icons.check_rounded : null, size: 16)
                : null,
            child:
                layout?.choice(context, option.name, reference, selected) ??
                Text(option.name),
          ),
        );
      }

      return [
        if (layout != null) layout.header(context),
        for (final option in options) choice(option),
      ];
    }

    return [
      ...items(flat),
      for (final group in groups)
        SubmenuButton(
          key: ValueKey(('acp-config-group', control.id, group.id)),
          menuChildren: items(group.options),
          child: Text(group.name),
        ),
    ];
  }
}

class _ModelPriceLayout {
  _ModelPriceLayout(BuildContext context)
    : width =
          (MediaQuery.sizeOf(context).width -
                  MediaQuery.paddingOf(context).horizontal -
                  24)
              .clamp(0.0, 420.0);

  static const _inset = 12.0;
  static const _checkWidth = 16.0;
  static const _gap = 8.0;
  static const _roleWidth = 98.0;

  // Both header and choice own the same padding and check slot; no alignment
  // depends on Material's automatic leading-icon spacing or theme density.
  static const itemStyle = ButtonStyle(
    padding: WidgetStatePropertyAll(EdgeInsets.zero),
    minimumSize: WidgetStatePropertyAll(Size.zero),
    visualDensity: VisualDensity.standard,
  );

  final double width;
  bool get _stacked => width < 360;
  double get _priceWidth => (width * .13).clamp(0.0, 54.0);

  Widget _frame(Widget content, {bool selected = false}) => SizedBox(
    width: width,
    child: Padding(
      padding: const EdgeInsets.symmetric(horizontal: _inset),
      child: Row(
        children: [
          SizedBox(
            width: _checkWidth,
            child: selected
                ? const Icon(Icons.check_rounded, size: _checkWidth)
                : null,
          ),
          const SizedBox(width: _gap),
          Expanded(child: content),
        ],
      ),
    ),
  );

  Widget _columns(Widget label, {Widget? input, Widget? output}) => Row(
    children: [
      Expanded(child: label),
      for (final cell in [input, output])
        SizedBox(
          width: _priceWidth,
          child: Align(alignment: AlignmentDirectional.centerEnd, child: cell),
        ),
    ],
  );

  Widget header(BuildContext context) {
    final l10n = context.l10n;
    final style = Theme.of(context).textTheme.bodySmall;
    return IgnorePointer(
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          _frame(
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 6),
              child: _columns(
                Text(
                  '${l10n.acpModelPriceReferenceLabel} · ${l10n.acpModelPriceUnit}',
                  style: style,
                ),
                input: Text(l10n.acpModelPriceInput, style: style),
                output: Text(l10n.acpModelPriceOutput, style: style),
              ),
            ),
          ),
          SizedBox(
            width: width,
            child: const Divider(height: 5, indent: _inset, endIndent: _inset),
          ),
        ],
      ),
    );
  }

  Widget choice(
    BuildContext context,
    String name,
    AcpModelReferencePresentation? reference,
    bool selected,
  ) {
    final l10n = context.l10n;
    final style = Theme.of(context).textTheme.bodySmall;
    final digits = style?.copyWith(
      fontFeatures: const [FontFeature.tabularFigures()],
    );
    Widget amount(String value) => FittedBox(
      fit: BoxFit.scaleDown,
      child: Text('\$$value', style: digits),
    );
    Widget rateRow(Widget label, AcpReferenceRatePresentation? rate) =>
        _columns(
          label,
          input: rate == null ? null : amount(rate.input),
          output: rate == null ? null : amount(rate.output),
        );

    final nameLabel = Text(name, maxLines: 2, overflow: TextOverflow.ellipsis);
    final quote = reference?.quote;
    final planner = reference?.planner;
    final executor = reference?.executor;
    final combined = planner != null || executor != null;
    final roles = Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        if (planner != null)
          rateRow(Text(l10n.acpModelPricePlanner, style: style), planner),
        if (planner != null && executor != null) const SizedBox(height: 4),
        if (executor != null)
          rateRow(Text(l10n.acpModelPriceExecutor, style: style), executor),
      ],
    );
    final Widget details;
    if (!combined) {
      details = rateRow(nameLabel, quote);
    } else if (_stacked || quote != null) {
      details = Column(
        mainAxisSize: MainAxisSize.min,
        children: [rateRow(nameLabel, quote), const SizedBox(height: 4), roles],
      );
    } else {
      details = Row(
        children: [
          Expanded(child: nameLabel),
          const SizedBox(width: _gap),
          SizedBox(width: _roleWidth + _priceWidth * 2, child: roles),
        ],
      );
    }
    final content = _frame(
      ConstrainedBox(
        constraints: BoxConstraints(minHeight: combined ? 60 : 40),
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 6),
          child: Align(
            alignment: AlignmentDirectional.centerStart,
            child: details,
          ),
        ),
      ),
      selected: selected,
    );
    final sources = {
      if (quote != null) quote.source,
      if (planner != null) planner.source,
      if (executor != null) executor.source,
    };
    return sources.isEmpty
        ? content
        : Tooltip(
            message: '${l10n.acpModelPriceReference}\n${sources.join('\n')}',
            child: content,
          );
  }
}

StudioMenuLabel _inlineLabel(
  AcpConfigControlPresentation control,
  bool interactive,
) => StudioMenuLabel(
  label: _currentLabel(control),
  enabled: interactive,
  maxWidth: 160,
);
