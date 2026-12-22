import 'package:material_ui/material_ui.dart';

class ChatGptPlanUsage extends StatelessWidget {
  const ChatGptPlanUsage({
    required this.label,
    required this.manageUsageLabel,
    required this.onManageUsage,
    super.key,
  });

  final String label;
  final String manageUsageLabel;
  final VoidCallback onManageUsage;

  @override
  Widget build(BuildContext context) => Wrap(
    spacing: 8,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      Text(label, style: Theme.of(context).textTheme.labelMedium),
      TextButton(onPressed: onManageUsage, child: Text(manageUsageLabel)),
    ],
  );
}
