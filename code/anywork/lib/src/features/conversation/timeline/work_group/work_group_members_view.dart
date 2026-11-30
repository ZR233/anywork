import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../state/chat_item_presentation.dart';
import 'work_group_member_view.dart';
import 'work_group_presentation.dart';

/// Historical and live groups share the same forwarding projection and rows.
class WorkGroupMembersView extends StatelessWidget {
  const WorkGroupMembersView({
    required this.members,
    this.isLive = false,
    this.now,
    this.bodyBuilder,
    this.attachmentBuilder,
    this.isDisplayActive,
    this.monotonicMicros,
    this.onContentLayout,
    super.key,
  });

  final List<WorkGroupMember> members;
  final bool isLive;
  final DateTime Function()? now;
  final Widget Function(String, String)? bodyBuilder;
  final Widget Function(ChatItemPresentation)? attachmentBuilder;
  final bool Function()? isDisplayActive;
  final int Function()? monotonicMicros;
  final void Function(String, int)? onContentLayout;

  @override
  Widget build(BuildContext context) {
    final rows = workGroupPresentation(members);
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var i = 0; i < rows.length; i++) ...[
          if (i > 0 && isLive) const SizedBox(height: 2),
          WorkGroupMemberView(
            key: ValueKey(rows[i].member.id),
            member: rows[i].member,
            forwardedCalls: rows[i].forwardedCalls,
            isLive: isLive,
            now: now,
            bodyBuilder: bodyBuilder,
            attachmentBuilder: attachmentBuilder,
            isDisplayActive: isDisplayActive,
            monotonicMicros: monotonicMicros,
            onContentLayout: onContentLayout,
          ),
        ],
      ],
    );
  }
}
