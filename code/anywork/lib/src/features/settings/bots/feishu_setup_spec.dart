import 'dart:convert';

/// 飞书中国版开发者后台固定入口；仅本机点击打开，不携带凭据或票据。
const feishuDeveloperConsoleUrl = 'https://open.feishu.cn/app';

/// 飞书机器人应用所需的租户权限列表，与后端 `connectors/platforms/feishu/protocol/addons.rs` 保持一致。
const feishuRequiredTenantScopes = <String>[
  'im:message:send_as_bot',
  'im:message.p2p_msg:readonly',
  'im:message.group_at_msg:readonly',
  'im:chat:readonly',
  'im:message:readonly',
  'im:resource',
  'cardkit:card:write',
];

/// 飞书长连接事件订阅名。
const feishuRequiredEvent = 'im.message.receive_v1';

/// 飞书开放平台「权限管理 -> 批量导入/导出权限」官方 JSON 格式。
final String feishuBatchPermissionsJson = const JsonEncoder.withIndent('  ')
    .convert(<String, Object>{
      'scopes': <String, Object>{
        'tenant': feishuRequiredTenantScopes,
        'user': const <String>[],
      },
    });
