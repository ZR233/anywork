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
    final contentWidth = (MediaQuery.sizeOf(context).width - 144).clamp(
      160.0,
      420.0,
    );
    bool hasPrice(Iterable<AcpSelectChoicePresentation> options) =>
        isModel &&
        options.any((option) {
          final reference = references[option.value];
          return reference?.quote != null ||
              reference?.planner != null ||
              reference?.executor != null;
        });
    Widget choice(AcpSelectChoicePresentation option, bool showPrices) =>
        Tooltip(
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
            style: showPrices
                ? MenuItemButton.styleFrom(
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    visualDensity: VisualDensity.standard,
                  )
                : null,
            leadingIcon: Icon(
              option.value == current ? Icons.check_rounded : null,
              size: 16,
            ),
            child: _choiceLabel(
              context,
              option.name,
              isModel ? references[option.value] : null,
              showPrices ? contentWidth : null,
            ),
          ),
        );
    return [
      if (hasPrice(flat)) _priceHeader(context, contentWidth),
      for (final option in flat) choice(option, hasPrice(flat)),
      for (final group in groups)
        SubmenuButton(
          key: ValueKey(('acp-config-group', control.id, group.id)),
          menuChildren: [
            if (hasPrice(group.options)) _priceHeader(context, contentWidth),
            for (final option in group.options)
              choice(option, hasPrice(group.options)),
          ],
          child: Text(group.name),
        ),
    ];
  }
}

Widget _choiceLabel(
  BuildContext context,
  String name,
  AcpModelReferencePresentation? reference,
  double? width,
) {
  if (width == null) return Text(name);
  final l10n = context.l10n;
  final columnWidth = _priceColumnWidth(width);
  final style = Theme.of(context).textTheme.bodySmall;
  Widget priceCell(String value) => SizedBox(
    width: columnWidth,
    child: Align(
      alignment: Alignment.centerRight,
      child: FittedBox(
        fit: BoxFit.scaleDown,
        child: Text('\$$value', textAlign: TextAlign.end, style: style),
      ),
    ),
  );
  Widget line(
    String label,
    AcpReferenceRatePresentation? rate, {
    bool isName = false,
  }) => Row(
    children: [
      Expanded(
        child: Text(
          label,
          maxLines: isName ? 2 : null,
          overflow: isName ? TextOverflow.ellipsis : null,
          style: isName ? null : style,
        ),
      ),
      if (rate != null) ...[
        priceCell(rate.input),
        priceCell(rate.output),
      ] else
        SizedBox(width: columnWidth * 2),
    ],
  );
  final sources = <String>{
    if (reference?.quote case final quote?) quote.source,
    if (reference?.planner case final planner?) planner.source,
    if (reference?.executor case final executor?) executor.source,
  };
  final rows = <Widget>[
    if (reference?.quote case final quote?)
      line(name, quote, isName: true)
    else
      line(name, null, isName: true),
    if (reference?.planner case final planner?)
      Padding(
        padding: const EdgeInsets.only(top: 2),
        child: line(l10n.acpModelPricePlanner, planner),
      ),
    if (reference?.executor case final executor?)
      Padding(
        padding: const EdgeInsets.only(top: 2),
        child: line(l10n.acpModelPriceExecutor, executor),
      ),
  ];
  final content = SizedBox(
    width: width,
    child: Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: rows,
    ),
  );
  if (sources.isEmpty) return content;
  return Tooltip(
    message: '${l10n.acpModelPriceReference}\n${sources.join('\n')}',
    child: content,
  );
}

double _priceColumnWidth(double width) => (width * .22).clamp(52.0, 74.0);

Widget _priceHeader(BuildContext context, double width) {
  final l10n = context.l10n;
  final columnWidth = _priceColumnWidth(width);
  final style = Theme.of(context).textTheme.bodySmall;
  Widget heading(String text) => SizedBox(
    width: columnWidth,
    child: Align(
      alignment: Alignment.centerRight,
      child: FittedBox(
        fit: BoxFit.scaleDown,
        child: Text(text, style: style),
      ),
    ),
  );
  return IgnorePointer(
    child: Padding(
      padding: EdgeInsets.fromLTRB(
        28 +
            (12 + Theme.of(context).visualDensity.horizontal * 2).clamp(
              4.0,
              20.0,
            ),
        8,
        12,
        4,
      ),
      child: SizedBox(
        width: width,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              '${l10n.acpModelPriceReferenceLabel} · ${l10n.acpModelPriceUnit}',
              style: style,
            ),
            Row(
              children: [
                const Expanded(child: SizedBox()),
                heading(l10n.acpModelPriceInput),
                heading(l10n.acpModelPriceOutput),
              ],
            ),
          ],
        ),
      ),
    ),
  );
}

StudioMenuLabel _inlineLabel(
  AcpConfigControlPresentation control,
  bool interactive,
) => StudioMenuLabel(
  label: _currentLabel(control),
  enabled: interactive,
  maxWidth: 160,
);
