import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';

/// A resource's identity, state and actions reflow within their actual panel.
/// Callers own all commands and canonical data; this widget only arranges content.
class SettingsResourceRow extends StatelessWidget {
  const SettingsResourceRow({
    required this.title,
    this.subtitle,
    this.icon,
    this.status,
    this.actions = const [],
    this.children = const [],
    super.key,
  });

  final String title;
  final String? subtitle;
  final IconData? icon;
  final Widget? status;
  final List<Widget> actions;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 14),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        LayoutBuilder(builder: _buildSummary),
        if (children.isNotEmpty) ...[const SizedBox(height: 12), ...children],
      ],
    ),
  );

  Widget _buildSummary(BuildContext context, BoxConstraints constraints) {
    final identity = _buildIdentity(context);
    if (status == null && actions.isEmpty) return identity;
    final wide =
        constraints.maxWidth >=
        650 * MediaQuery.textScalerOf(context).scale(16) / 16;
    final controls = _buildControls(wide);
    if (!wide) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [identity, const SizedBox(height: 10), controls],
      );
    }
    return Row(
      children: [
        Expanded(child: identity),
        const SizedBox(width: 16),
        ConstrainedBox(
          constraints: BoxConstraints(maxWidth: constraints.maxWidth * 0.62),
          child: controls,
        ),
      ],
    );
  }

  Widget _buildIdentity(BuildContext context) => Row(
    children: [
      if (icon != null) ...[
        Icon(icon, size: 20, color: context.colors.onSurfaceVariant),
        const SizedBox(width: 12),
      ],
      Expanded(child: _buildDescription(context)),
    ],
  );

  Widget _buildDescription(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        title,
        style: context.text.titleSmall?.copyWith(fontWeight: FontWeight.w600),
      ),
      if (subtitle?.isNotEmpty ?? false) ...[
        const SizedBox(height: 4),
        Text(
          subtitle!,
          style: context.text.bodySmall?.copyWith(
            color: context.colors.onSurfaceVariant,
          ),
        ),
      ],
    ],
  );

  Widget _buildControls(bool wide) => Wrap(
    spacing: 8,
    runSpacing: 6,
    alignment: wide ? WrapAlignment.end : WrapAlignment.start,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [?status, ...actions],
  );
}
