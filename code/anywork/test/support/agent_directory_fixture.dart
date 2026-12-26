import 'package:anywork/src/features/agent_info/connectors/agent_directory.dart';
import 'package:anywork/src/features/agent_info/view_models/subagent_list_view_model.dart';
import 'package:anywork/src/features/shell/agent_list_button.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';

Widget directoryFixture({
  Key? key,
  required List<StudioAgentView> agents,
  required List<SessionDirectoryRow> workspaceRows,
  required String? selectedThreadId,
  List<StudioRecoveryIssue> recoveryIssues = const [],
}) {
  final members = [
    if (selectedThreadId != null &&
        !agents.any((a) => a.threadId == selectedThreadId))
      StudioAgentView(
        agentId: selectedThreadId,
        sessionId: agents.first.sessionId,
        threadId: selectedThreadId,
        parentAgentId: null,
        role: 'root',
        task: 'Root',
        delegationMode: DelegationMode.profile,
        delegationPreference: DelegationPreference.balanced,
        activity: const NativeStudioAgentActivity(state: IdleStudioAgent()),
        updatedAt: DateTime.utc(2026),
      ),
    ...agents,
  ];
  final data = subagentListData(
    threadId: selectedThreadId ?? '',
    agents: members,
    directoryRow: (id) =>
        workspaceRows.where((row) => row.threadId == id).firstOrNull,
  );
  return Column(
    children: [
      AgentListButton(
        agents: agents,
        workspaceRows: workspaceRows,
        onPressed: () {},
      ),
      Expanded(
        child: AgentDirectory(
          key: key,
          snapshot: (data: data, agents: members, workspaceId: null),
          recoveryIssues: recoveryIssues,
          currentDetails: const Text('Current details'),
          childDetails: (row, overview) => overview(null),
          onOpen: (_) => throw StateError('Unexpected navigation'),
        ),
      ),
    ],
  );
}
