import 'package:anywork/src/features/agent_info/models/subagent_list_data.dart';
import 'package:anywork/src/features/agent_info/view_models/subagent_list_view_model.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';

const _sessionId = 'session-acp';
const _rootThreadId = 'thread-root';
const _automaticAcpThreadId = 'thread-acp-automatic';
const _profileAcpThreadId = 'thread-acp-profile';
const _nativeThreadId = 'thread-native';

StudioAgentView _agent({
  required String agentId,
  required String threadId,
  required String role,
  required String task,
  required StudioAgentActivity activity,
  String? parentAgentId,
  NewThreadModelRoute? frozenModel,
}) => StudioAgentView(
  agentId: agentId,
  sessionId: _sessionId,
  parentAgentId: parentAgentId,
  threadId: threadId,
  role: role,
  delegationMode: DelegationMode.profile,
  delegationPreference: DelegationPreference.balanced,
  frozenModel: frozenModel,
  task: task,
  activity: activity,
  updatedAt: DateTime.utc(2026, 1, 1),
);

List<StudioAgentView> _agents() => [
  _agent(
    agentId: 'root',
    threadId: _rootThreadId,
    role: 'root',
    task: '协调协议接入',
    activity: const NativeStudioAgentActivity(state: RunningStudioAgent('t1')),
  ),
  // 宿主派生的 ACP 入口：目录里的角色是内部命名空间的 Profile ID。
  _agent(
    agentId: 'acp-automatic',
    threadId: _automaticAcpThreadId,
    role: 'automatic-acp:command-acme',
    task: '核对协议配置',
    parentAgentId: 'root',
    activity: const AcpStudioAgentActivity(explicitlyClosed: false),
  ),
  // 已保存的 Profile：角色本身可读。
  _agent(
    agentId: 'acp-profile',
    threadId: _profileAcpThreadId,
    role: 'reviewer',
    task: '整理宿主指令',
    parentAgentId: 'root',
    activity: const AcpStudioAgentActivity(explicitlyClosed: false),
  ),
  _agent(
    agentId: 'native-child',
    threadId: _nativeThreadId,
    role: 'executor',
    task: '实现拼音匹配',
    parentAgentId: 'root',
    activity: const NativeStudioAgentActivity(state: RunningStudioAgent('t2')),
    frozenModel: const NewThreadModelRoute(
      accountId: 'openai',
      modelId: 'gpt-5.4',
      effort: 'medium',
    ),
  ),
];

SubagentRowData _row(SubagentListData data, String threadId) =>
    data.members.firstWhere((row) => row.threadId == threadId);

AcpAgentInfoSnapshot _snapshot({AcpReportedConfigValue? reportedModel}) =>
    AcpAgentInfoSnapshot(
      threadId: _automaticAcpThreadId,
      role: 'automatic-acp:command-acme',
      isChild: true,
      accountId: 'command-acme',
      accountDisplayName: 'Claude Code',
      connectionStatus: 'ready',
      isLive: true,
      reportedModel: reportedModel,
      hostInstructions: const AcpHostInstructionsInfo(
        state: AcpHostInstructionsState.deliveredOnOpen,
        charCount: 0,
        byteCount: 0,
      ),
      snapshotAt: 0,
    );

void main() {
  final data = subagentListData(threadId: _rootThreadId, agents: _agents());

  test('ACP 内部标识不进入成员行', () {
    final row = _row(data, _automaticAcpThreadId);
    expect(row.isAcp, isTrue);
    expect(row.role, isEmpty);
    expect(row.role, isNot(contains('automatic-acp')));
    // ACP 成员没有已发布的模型事实，目录不冒充对端模型。
    expect(row.model, isNull);
  });

  test('已保存 Profile 的 ACP 成员保留可读角色', () {
    final row = _row(data, _profileAcpThreadId);
    expect(row.role, 'reviewer');
    expect(row.model, isNull);
  });

  test('Native 成员继续使用冻结路由的模型', () {
    final row = _row(data, _nativeThreadId);
    expect(row.role, 'executor');
    expect(row.model, 'gpt-5.4');
  });

  test('对端上报的模型进入成员行', () {
    expect(
      acpReportedModel(
        _snapshot(
          reportedModel: const AcpReportedConfigValue(
            configId: 'model',
            configName: 'Model',
            valueId: 'claude-sonnet-4-5',
            valueLabel: 'Claude 4.5 Sonnet',
          ),
        ),
      ),
      'Claude 4.5 Sonnet',
    );
    expect(acpReportedModel(_snapshot()), isNull);
  });

  test('自动路由的 ACP 行只用已知模型，不用账号名补角色', () {
    final row = _row(data, _automaticAcpThreadId);
    final model = acpReportedModel(
      _snapshot(
        reportedModel: const AcpReportedConfigValue(
          configId: 'model',
          configName: 'Model',
          valueId: 'claude-sonnet-4-5',
          valueLabel: 'Claude 4.5 Sonnet',
        ),
      ),
    );
    expect(agentRowRole(row.role), isNull);
    expect(
      acpAgentSubtitle(
        role: agentRowRole(row.role),
        model: model,
        title: row.task,
      ),
      'Claude 4.5 Sonnet',
    );
  });

  test('角色与模型都缺失时不显示第二行', () {
    final row = _row(data, _automaticAcpThreadId);
    expect(agentRowRole(row.role), isNull);
    expect(
      acpAgentSubtitle(
        role: agentRowRole(row.role),
        model: null,
        title: row.task,
      ),
      isNull,
    );
  });

  test('角色与模型同名时只留一次', () {
    expect(acpAgentSubtitle(role: 'Sonnet', model: 'Sonnet'), 'Sonnet');
  });

  test('可读角色与真实模型同行展示', () {
    final row = _row(data, _profileAcpThreadId);
    expect(
      acpAgentSubtitle(
        role: agentRowRole(row.role),
        model: 'Claude 4.5 Sonnet',
        title: row.task,
      ),
      'reviewer · Claude 4.5 Sonnet',
    );
  });
}
