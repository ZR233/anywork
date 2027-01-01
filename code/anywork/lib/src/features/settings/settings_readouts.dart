import 'package:flutter/semantics.dart';
import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';
import '../../shared/studio_chrome.dart';

class SettingsReadout extends StatelessWidget {
  const SettingsReadout({super.key, required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 7),
      child: LayoutBuilder(
        builder: (context, constraints) {
          final labelText = Text(
            label,
            style: Theme.of(context).textTheme.bodySmall?.copyWith(
              color: Theme.of(context).colorScheme.onSurfaceVariant,
            ),
          );
          if (constraints.maxWidth <
              500 * MediaQuery.textScalerOf(context).scale(16) / 16) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [labelText, const SizedBox(height: 4), Text(value)],
            );
          }
          return Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              SizedBox(width: constraints.maxWidth * 0.3, child: labelText),
              const SizedBox(width: 12),
              Expanded(child: Text(value)),
            ],
          );
        },
      ),
    );
  }
}

class SettingsMiniMeta extends StatelessWidget {
  const SettingsMiniMeta({super.key, required this.icon, required this.label});

  final IconData icon;
  final String label;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(icon, size: 13, color: context.colors.onSurfaceVariant),
        const SizedBox(width: 5),
        Flexible(
          child: Text(
            label,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
        ),
      ],
    );
  }
}

class SettingsInfoPill extends StatelessWidget {
  const SettingsInfoPill({super.key, required this.icon, required this.label});

  final IconData icon;
  final String label;

  @override
  Widget build(BuildContext context) {
    return StudioCompactChip(icon: icon, label: label, maxWidth: 220);
  }
}

class SettingsMetric extends StatelessWidget {
  const SettingsMetric(
    this.label,
    this.value, {
    this.labelStyle,
    this.valueStyle,
    this.valueWidget,
    this.footer,
    this.crossAxisAlignment = CrossAxisAlignment.start,
    super.key,
  });

  final String label;
  final String value;
  final TextStyle? labelStyle;
  final TextStyle? valueStyle;
  final Widget? valueWidget;
  final Widget? footer;
  final CrossAxisAlignment crossAxisAlignment;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Column(
      crossAxisAlignment: crossAxisAlignment,
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(label, style: labelStyle ?? theme.textTheme.labelSmall),
        valueWidget ??
            Text(value, style: valueStyle ?? theme.textTheme.bodyMedium),
        ?footer,
      ],
    );
  }
}

/// Multi-column metric grid that keeps label tops and value tops aligned on
/// shared horizontal lines per row without fixed heights or blank padding.
class SettingsMetricGrid extends StatelessWidget {
  const SettingsMetricGrid({
    required this.items,
    required this.columns,
    this.spacing = 8,
    this.runSpacing = 8,
    super.key,
  });

  final List<SettingsMetric?> items;
  final int columns;
  final double spacing;
  final double runSpacing;

  @override
  Widget build(BuildContext context) {
    if (columns <= 1) {
      final single = [for (final item in items) ?item];
      if (single.isEmpty) return const SizedBox.shrink();
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: runSpacing,
        children: single,
      );
    }
    if (items.isEmpty) return const SizedBox.shrink();
    final rows = <Widget>[];
    for (var i = 0; i < items.length; i += columns) {
      final slice = items.sublist(i, (i + columns).clamp(0, items.length));
      rows.add(_buildRowSlice(context, slice));
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: runSpacing,
      children: rows,
    );
  }

  Widget _buildRowSlice(BuildContext context, List<SettingsMetric?> slice) {
    final theme = Theme.of(context);
    final hasFooter = slice.any((item) => item?.footer != null);
    return Semantics(
      explicitChildNodes: true,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          _buildBand(
            slice,
            slot: 0,
            builder: (item) => Text(
              item.label,
              style: item.labelStyle ?? theme.textTheme.labelSmall,
            ),
          ),
          _buildBand(
            slice,
            slot: 1,
            builder: (item) =>
                item.valueWidget ??
                Text(
                  item.value,
                  style: item.valueStyle ?? theme.textTheme.bodyMedium,
                ),
          ),
          if (hasFooter)
            _buildBand(
              slice,
              slot: 2,
              builder: (item) => item.footer ?? const SizedBox.shrink(),
            ),
        ],
      ),
    );
  }

  Widget _buildBand(
    List<SettingsMetric?> slice, {
    required int slot,
    required Widget Function(SettingsMetric item) builder,
  }) => Row(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      for (var c = 0; c < columns; c++) ...[
        if (c > 0) SizedBox(width: spacing),
        Expanded(
          child: c < slice.length && slice[c] != null
              ? Semantics(
                  sortKey: OrdinalSortKey(c * 3.0 + slot),
                  child: Column(
                    key: slot == 0 ? slice[c]!.key : null,
                    crossAxisAlignment: slice[c]!.crossAxisAlignment,
                    mainAxisSize: MainAxisSize.min,
                    children: [builder(slice[c]!)],
                  ),
                )
              : const SizedBox.shrink(),
        ),
      ],
    ],
  );
}
