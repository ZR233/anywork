import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../l10n/studio_l10n.dart';
import '../view_models/subagent_list_view_model.dart';
import '../views/subagent_list.dart';

class SubagentListConnector extends ConsumerWidget {
  const SubagentListConnector({
    required this.threadId,
    required this.currentDetails,
    required this.childDetails,
    super.key,
  });

  final Widget currentDetails;
  final ChildDetailsBuilder childDetails;
  final String threadId;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final provider = subagentListViewModelProvider(threadId);
    final data = ref.watch(provider);
    if (data.isEmpty) return currentDetails;
    return SubagentList(
      key: ValueKey(threadId),
      data: data,
      currentDetails: currentDetails,
      childDetails: childDetails,
      onOpen: (id) async {
        try {
          await ref.read(provider.notifier).open(id);
        } catch (error) {
          if (!context.mounted) return;
          ScaffoldMessenger.of(context).showSnackBar(
            SnackBar(content: Text(context.recoveryIssueFailureLabel(error))),
          );
        }
      },
    );
  }
}
