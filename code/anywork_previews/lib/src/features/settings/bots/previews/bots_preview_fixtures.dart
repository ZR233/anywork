import 'package:anywork_client/studio_client.dart';

/// 飞书机器人设置页预览用的纯前端夹具数据（不含真实密钥或真实飞书票据）。
abstract final class BotsPreviewFixtures {
  static const int _nowSec = 1776000000;

  static const projects = <StudioProject>[
    StudioProject(
      id: 'proj-studio',
      name: 'anywork-studio',
      path: '/home/dev/workspaces/anywork-studio',
    ),
    StudioProject(
      id: 'proj-docs',
      name: 'feishu-knowledge-base',
      path: '/home/dev/workspaces/feishu-knowledge-base',
    ),
  ];

  static const healthyBot = BotSnapshot(
    id: 'bot-dev-assistant',
    name: '研发助手',
    workspaceId: 'proj-studio',
    appId: 'cli_a782f9c4e1201',
    platform: BotPlatform.feishuChina,
    enabled: true,
    toolsEnabled: true,
    modelRoute: BotModelRoute(
      accountId: 'acc-openai',
      modelId: 'gpt-5.4',
      effort: 'high',
    ),
    lastActivityAt: _nowSec - 180,
    workspacePath: '/home/dev/.anywork/bots/bot-dev-assistant',
    configRevision: 6,
    trustedOpenIds: ['ou_91e2a7c4d0f1', 'ou_3b84f190ae22'],
    trustedChatIds: ['oc_7f9c4a120b88'],
    connection: BotConnectionConnected(),
    credential: BotCredentialAvailability.stored,
    pairing: [
      BotPairingRequest(
        requestId: 'pair-1',
        botId: 'bot-dev-assistant',
        openId: 'ou_4b9a81f2c301',
        displayName: '林晓',
        createdAt: _nowSec - 90,
      ),
      BotPairingRequest(
        requestId: 'pair-2',
        botId: 'bot-dev-assistant',
        openId: 'ou_7c1d9e0a5b44',
        displayName: '陈思远',
        createdAt: _nowSec - 45,
      ),
    ],
    canChangeAppId: false,
    createdAt: _nowSec - 86400 * 5,
    updatedAt: _nowSec - 180,
  );

  static const policyErrorBot = BotSnapshot(
    id: 'bot-oncall',
    name: '值班告警机器人',
    workspaceId: 'proj-docs',
    appId: 'cli_a782f9c4e1202',
    platform: BotPlatform.feishuChina,
    enabled: true,
    toolsEnabled: false,
    modelRoute: BotModelRoute(
      accountId: 'acc-anthropic',
      modelId: 'claude-sonnet-4-6',
    ),
    lastActivityAt: _nowSec - 3600,
    workspacePath: '/home/dev/.anywork/bots/bot-oncall',
    configRevision: 3,
    trustedOpenIds: [],
    trustedChatIds: [],
    connection: BotConnectionFailed(
      code: 'feishu_policy_denied',
      message: 'API access rejected by tenant policy',
      retryable: true,
      platformCode: '21001',
    ),
    credential: BotCredentialAvailability.sessionOnly,
    pairing: [],
    diagnostic: BotDiagnostic(
      code: 'pairing_cleanup_pending',
      message: '上次清理待处理配对记录时未收到确认，建议核对后重试',
      retryable: true,
    ),
    canChangeAppId: true,
    createdAt: _nowSec - 86400 * 2,
    updatedAt: _nowSec - 3600,
  );

  static const reconnectingBot = BotSnapshot(
    id: 'bot-docs',
    name: '文档整理助手',
    workspaceId: '',
    appId: 'cli_a782f9c4e1203',
    platform: BotPlatform.feishuChina,
    enabled: true,
    toolsEnabled: false,
    lastActivityAt: _nowSec - 7200,
    workspacePath: '/home/dev/.anywork/bots/bot-docs',
    configRevision: 2,
    trustedOpenIds: ['ou_91e2a7c4d0f1'],
    trustedChatIds: [],
    connection: BotConnectionReconnecting(attempt: 2),
    credential: BotCredentialAvailability.stored,
    pairing: [],
    canChangeAppId: true,
    createdAt: _nowSec - 86400 * 7,
    updatedAt: _nowSec - 7200,
  );

  static const disabledBot = BotSnapshot(
    id: 'bot-sandbox',
    name: '测试沙箱机器人',
    workspaceId: '',
    appId: 'cli_a782f9c4e1204',
    platform: BotPlatform.feishuChina,
    enabled: false,
    toolsEnabled: false,
    workspacePath: '/home/dev/.anywork/bots/bot-sandbox',
    configRevision: 1,
    trustedOpenIds: [],
    trustedChatIds: [],
    connection: BotConnectionDisabled(),
    credential: BotCredentialAvailability.missing,
    pairing: [],
    canChangeAppId: true,
    createdAt: _nowSec - 86400 * 10,
    updatedAt: _nowSec - 86400 * 10,
  );

  static const emptySnapshot = BotsStateSnapshot.empty();

  static const overviewSnapshot = BotsStateSnapshot(
    revision: 12,
    updatedAt: _nowSec,
    bots: [healthyBot, policyErrorBot, reconnectingBot, disabledBot],
  );

  static const registrationWaitingSnapshot = BotsStateSnapshot(
    revision: 13,
    updatedAt: _nowSec,
    bots: [healthyBot, disabledBot],
    registration: BotRegistrationAttempt(
      attemptId: 'attempt-preview-01',
      name: '运维值班助手',
      workspaceId: '',
      status: BotRegistrationWaiting(
        attemptId: 'attempt-preview-01',
        verificationUrl: 'https://open.feishu.cn/app/register?preview=demo',
        expiresAt: _nowSec + 600,
        intervalSeconds: 3,
      ),
    ),
  );

  static const conversations = <BotConversation>[
    BotConversation(
      chatId: 'oc_7f9c4a120b88',
      kind: BotConversationKind.group,
      source: BotConversationSource.remoteGroup,
      name: '核心研发群',
      lastObservedAt: _nowSec - 180,
    ),
    BotConversation(
      chatId: 'oc_91d2e3f40a11',
      kind: BotConversationKind.group,
      source: BotConversationSource.remoteGroup,
      name: '产品需求评审',
      lastObservedAt: _nowSec - 3200,
    ),
    BotConversation(
      chatId: 'oc_direct_linxiao',
      kind: BotConversationKind.direct,
      source: BotConversationSource.observedDirect,
      name: '林晓',
      lastObservedAt: _nowSec - 900,
    ),
  ];

  static const conversationPage = BotConversationPage(
    botId: 'bot-dev-assistant',
    conversations: conversations,
    nextCursor: 'cursor-next-conv',
  );

  static const emptyConversationPage = BotConversationPage(
    botId: 'bot-oncall',
    conversations: [],
  );

  static const messagePage = BotMessagePage(
    botId: 'bot-dev-assistant',
    chatId: 'oc_7f9c4a120b88',
    nextCursor: 'cursor-next-msg',
    messages: [
      BotMessage(
        messageId: 'om_001',
        chatId: 'oc_7f9c4a120b88',
        senderOpenId: 'ou_91e2a7c4d0f1',
        createdAt: _nowSec - 420,
        body: BotTextMessageBody('@研发助手 帮我汇总一下今天 main 分支的 PR 合并记录'),
      ),
      BotMessage(
        messageId: 'om_002',
        chatId: 'oc_7f9c4a120b88',
        senderOpenId: 'cli_a782f9c4e1201',
        createdAt: _nowSec - 390,
        body: BotPostMessageBody(
          '今日共合并 3 个 PR：\n1. feat(studio): 账号页模型配置优化\n2. fix(feishu): 长连接断线退避重连\n3. docs: 补充飞书事件订阅顺序说明',
        ),
      ),
      BotMessage(
        messageId: 'om_003',
        chatId: 'oc_7f9c4a120b88',
        senderOpenId: 'ou_3b84f190ae22',
        createdAt: _nowSec - 180,
        body: BotUnsupportedMessageBody(
          msgType: 'file',
          notice: '[文件消息暂不支持直接展开预览]',
        ),
      ),
    ],
  );

  static final partialSendResult = BotSendResult(
    operationId: 'op-send-20261201-9a8f',
    botId: 'bot-dev-assistant',
    chatId: 'oc_7f9c4a120b88',
    status: BotSendStatus.partial,
    segments: const [
      BotSendSegment(
        index: 0,
        status: BotSendStatus.succeeded,
        platformMessageId: 'om_reply_01',
      ),
      BotSendSegment(
        index: 1,
        status: BotSendStatus.unknown,
        diagnostic: BotDiagnostic(
          code: 'feishu_timeout',
          message: '飞书接口响应超时，无法确认第 2 段是否已送达',
          retryable: false,
        ),
      ),
    ],
    receipt: StudioCommandReceipt(
      operationId: const OperationId('op-send-20261201-9a8f'),
      disposition: CommitDisposition.applied,
      targets: const [],
      effect: EffectPoint.immediate,
      effective: true,
      durable: true,
    ),
  );
}
