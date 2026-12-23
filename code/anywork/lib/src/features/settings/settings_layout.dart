import 'package:material_ui/material_ui.dart';

import '../../app/theme/studio_tokens.dart';

class SettingsHeader extends StatelessWidget {
  const SettingsHeader({
    super.key,
    required this.title,
    required this.subtitle,
    this.leading,
    this.trailing,
  });

  final String title;
  final String subtitle;
  final Widget? leading;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final compact =
            constraints.maxWidth <
            720 * MediaQuery.textScalerOf(context).scale(16) / 16;
        final titleBlock = _buildTitle(context);
        final titleWithLeading = leading == null
            ? titleBlock
            : Row(
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  leading!,
                  const SizedBox(width: 14),
                  Expanded(child: titleBlock),
                ],
              );
        if (trailing == null) return titleWithLeading;
        if (compact) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              titleWithLeading,
              const SizedBox(height: 12),
              Align(alignment: Alignment.centerLeft, child: trailing!),
            ],
          );
        }
        return Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Expanded(child: titleWithLeading),
            const SizedBox(width: 16),
            ConstrainedBox(
              constraints: BoxConstraints(
                maxWidth: constraints.maxWidth * 0.60,
              ),
              child: trailing!,
            ),
          ],
        );
      },
    );
  }

  Widget _buildTitle(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(
        title,
        style: Theme.of(context).textTheme.headlineSmall?.copyWith(
          color: context.colors.onSurface,
          fontWeight: FontWeight.w600,
          height: 1.12,
        ),
      ),
      if (subtitle.isNotEmpty) ...[
        const SizedBox(height: 5),
        Text(
          subtitle,
          style: Theme.of(context).textTheme.bodySmall
              ?.copyWith(color: context.colors.onSurfaceVariant),
        ),
      ],
    ],
  );
}

class SettingsSectionPanel extends StatelessWidget {
  const SettingsSectionPanel({
    super.key,
    required this.title,
    required this.children,
    this.trailing,
  });

  final String title;
  final List<Widget> children;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(top: 16, bottom: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  title,
                  style: Theme.of(context).textTheme.titleSmall?.copyWith(
                    color: context.colors.onSurface,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              ?trailing,
            ],
          ),
          const SizedBox(height: 10),
          ...children,
        ],
      ),
    );
  }
}

class SettingsGroup extends StatelessWidget {
  const SettingsGroup({super.key, required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return Material(
      color: context.colors.surfaceContainerLowest,
      clipBehavior: Clip.antiAlias,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(12),
        side: BorderSide(
          color: context.colors.outlineVariant.withValues(alpha: 0.72),
        ),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (var index = 0; index < children.length; index++) ...[
            children[index],
            if (index < children.length - 1)
              Divider(
                height: 1,
                color: context.colors.outlineVariant.withValues(alpha: 0.65),
              ),
          ],
        ],
      ),
    );
  }
}

/// Shared heading, actions and scrollable content, adapted to the actual panel.
class SettingsPane extends StatelessWidget {
  const SettingsPane({
    required this.header,
    required this.children,
    this.toolbar,
    this.maxWidth = 1040,
    super.key,
  });

  final Widget header;
  final List<Widget> children;
  final double maxWidth;
  final Widget? toolbar;

  @override
  Widget build(BuildContext context) => SettingsPageLayout(
    header: header,
    toolbar: toolbar,
    maxWidth: maxWidth,
    child: ListView(
      key: const ValueKey('settings-pane-scroll'),
      padding: const EdgeInsets.only(bottom: 24),
      children: children,
    ),
  );
}

/// The body inherits NestedScrollView's primary controller so short pages
/// collapse their heading before scrolling their content. Body owners should
/// use that controller rather than attach an unrelated vertical controller.
class SettingsPageLayout extends StatefulWidget {
  const SettingsPageLayout({
    required this.header,
    required this.child,
    this.toolbar,
    this.footer,
    this.maxWidth = 1040,
    super.key,
  });

  final Widget header;
  final Widget child;
  final Widget? toolbar;
  final Widget? footer;
  final double maxWidth;

  @override
  State<SettingsPageLayout> createState() => _SettingsPageLayoutState();
}

class _SettingsPageLayoutState extends State<SettingsPageLayout> {
  final _headingKey = GlobalKey();
  bool _pinned = false;
  bool _measurementScheduled = false;
  double _availableHeight = 0;
  double _textScale = 1;

  bool get _showPinnedHeading =>
      _pinned && _availableHeight >= 640 * _textScale;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      final panelWidth = constraints.maxWidth.clamp(0.0, widget.maxWidth);
      _availableHeight = constraints.maxHeight;
      _textScale = MediaQuery.textScalerOf(context).scale(16) / 16;
      _measureHeading();
      return Align(
        alignment: Alignment.topCenter,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxWidth: widget.maxWidth),
          child: Padding(
            padding: EdgeInsets.symmetric(
              horizontal: panelWidth < 700 ? 16 : 28,
            ),
            child: _buildPage(),
          ),
        ),
      );
    },
  );

  void _measureHeading() {
    if (_measurementScheduled) return;
    _measurementScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _measurementScheduled = false;
      if (!mounted) return;
      final heading = _headingKey.currentContext?.size;
      if (heading == null) return;
      // Use the rendered heading, not an estimate based on title line counts.
      // Reserve enough room for content even when a toolbar wraps to many rows.
      final canPin =
          _availableHeight >= 640 * _textScale &&
          heading.height < _availableHeight * 0.45;
      if (_pinned != canPin) setState(() => _pinned = canPin);
    });
  }

  Widget _buildPage() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      // Moving only this keyed presentation block keeps the body, its primary
      // controller and its form/focus subtree in the same slot at every size.
      if (_showPinnedHeading)
        ConstrainedBox(
          // Also bound the first layout after a resize/content change, before
          // the post-layout measurement can release the pinned heading.
          constraints: BoxConstraints(maxHeight: _availableHeight * 0.45),
          child: SingleChildScrollView(primary: false, child: _buildHeading()),
        )
      else
        const SizedBox.shrink(),
      Expanded(
        child: NestedScrollView(
          headerSliverBuilder: (context, innerBoxIsScrolled) => [
            if (!_showPinnedHeading) SliverToBoxAdapter(child: _buildHeading()),
          ],
          body: widget.child,
        ),
      ),
      if (widget.footer != null) _buildFooter(),
    ],
  );

  Widget _buildHeading() => Column(
    key: _headingKey,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    mainAxisSize: MainAxisSize.min,
    children: [
      Padding(
        padding: const EdgeInsets.symmetric(vertical: 22),
        child: widget.header,
      ),
      if (widget.toolbar != null)
        Padding(
          padding: const EdgeInsets.only(bottom: 16),
          child: widget.toolbar!,
        ),
    ],
  );

  Widget _buildFooter() => ConstrainedBox(
    constraints: BoxConstraints(maxHeight: _availableHeight * 0.35),
    child: SingleChildScrollView(
      primary: false,
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          const Divider(height: 1),
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 12),
            child: widget.footer!,
          ),
        ],
      ),
    ),
  );
}
