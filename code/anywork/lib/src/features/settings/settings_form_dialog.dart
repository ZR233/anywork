import 'package:material_ui/material_ui.dart';

/// Bounded editor with independently reachable title, content and actions.
/// The form owner provides its scrollable content and controls save/cancel semantics.
class SettingsFormDialog extends StatelessWidget {
  const SettingsFormDialog({
    required this.title,
    required this.content,
    required this.actions,
    super.key,
  });

  final Widget title;
  final Widget content;
  final List<Widget> actions;

  @override
  Widget build(BuildContext context) {
    return Dialog(
      backgroundColor: Theme.of(context).colorScheme.surface,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(8)),
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: BoxConstraints(
          maxWidth: 680,
          maxHeight: MediaQuery.sizeOf(context).height * 0.88,
        ),
        child: LayoutBuilder(
          builder: (context, constraints) {
            final padding = constraints.maxWidth < 440 ? 16.0 : 24.0;
            final contentHeight = (constraints.maxHeight - padding * 2).clamp(
              0.0,
              double.infinity,
            );
            return Padding(
              padding: EdgeInsets.all(padding),
              child: _buildBody(context, contentHeight),
            );
          },
        ),
      ),
    );
  }

  Widget _buildBody(BuildContext context, double availableHeight) => Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      _buildTitle(context, availableHeight * 0.25),
      const SizedBox(height: 16),
      Flexible(child: content),
      const Divider(height: 24),
      _buildActions(availableHeight * 0.3),
    ],
  );

  Widget _buildTitle(BuildContext context, double maxHeight) => ConstrainedBox(
    constraints: BoxConstraints(maxHeight: maxHeight),
    child: SingleChildScrollView(
      primary: false,
      child: DefaultTextStyle(
        style: Theme.of(context).textTheme.titleLarge!,
        child: title,
      ),
    ),
  );

  Widget _buildActions(double maxHeight) => ConstrainedBox(
    constraints: BoxConstraints(maxHeight: maxHeight),
    child: SingleChildScrollView(
      primary: false,
      child: Wrap(
        alignment: WrapAlignment.end,
        spacing: 8,
        runSpacing: 8,
        children: actions,
      ),
    ),
  );
}
