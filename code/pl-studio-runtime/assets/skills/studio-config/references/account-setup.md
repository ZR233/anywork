# Account setup and management

`anywk acp-options` discovers real ACP session options without a prompt;
`anywk exec-acp` applies explicit service options and executes one task. See the
[CLI reference](cli.md#acp-command-line-sessions); Native model flags do not apply.

ACP programs and authentication remain on the Studio host for SSH projects too.
Enabled ACP accounts prepare one shared background instance and check existing
authentication without interactive login. Disabling or deleting an account stops
its sessions and pending reconnects; see [ACP account lifecycle](acp-accounts.md).
Remote workspace tools use the ordinary session execution binding through Host MCP;
see [ACP accounts](acp-accounts.md) for host configuration.

A Native account defaults to enabled. Set `enabled = false` in its
`[models.accounts.<id>]` table to prevent new model requests, including from open
sessions. The account remains editable; credentials, model switches and saved
routes stay in place. See the [Native account example](model-catalog.md#native-account-enablement).

Use [Sign in with ChatGPT](native-accounts.md#chatgpt-subscription-sign-in)
in Settings to connect an OpenAI subscription or reconnect a migrated account.
The first successful plan enablement shows a one-time plan confirmation, remembered
in the app-maintained `[ui].chat_gpt_plan_acknowledged_users` list; do not edit that
list by hand. Responses accounts, including ChatGPT subscriptions, use the
account-level `remote_compaction_policy`. See
[Remote compaction policy](native-accounts.md#remote-compaction-policy).
Any Native account can also override its LLM response idle timeout with
`response_idle_timeout_secs` (`15..=3600`, HTTP initial progress `120`, WebSocket send and initial progress `300`, subsequent idle `300`). See
[Response idle timeout](native-accounts.md#response-idle-timeout).

账号按 `catalog.models."<型号>"` 保存显式字段，示例见[模型目录与账号补充资料](model-catalog.md#模型目录与账号补充资料)。只补价格或公开参考资料时省略 `manual`，
新增手填型号时设 `manual = true`。使用 `supports_parallel_tool_calls` 声明并行工具能力。
通过[模型启用设置](model-catalog.md#native-account-enablement)调整已有成员，
ChatGPT 订阅仍要求当前官方目录授予访问资格。

Gemini 的对象参数、单候选、输出上限及系统指令保留字段见
[Gemini 请求限制](provider-options.md#gemini-请求限制)，原生请求配置不能绕过这些边界。

在账号列表按计费方式筛选，在账号详情选择自动、订阅、按量、不计费或未知。
ChatGPT 订阅默认按订阅处理，手动设置优先；ACP 账号在自己的定义文件中使用相同的 `billing_policy`。
恢复自动需清除覆盖，显式未知不是自动。模型公开参考价不代表实际扣费，组合模型按角色查看。
配置示例、超额规则与合同价格的时区、时段及有效期见
[Account billing policy](billing.md#account-billing-policy)。
已保存路由的型号被移出目录后，不会自动改成后继型号；应主动选择有效型号。

使用 [MiniMax 账号模板](provider-options.md#minimax-账号模板)时，按 Key 的地区
和计费方式选择模板。按量 Key 查余额，M Plan／Token Plan Key 查订阅额度。该节也列出
内置模型的默认自动压缩阈值和账号覆盖方式。

When editing a Mode, Agent Profile or ACP account through Studio, open its current document before saving. Another editor can save a different document independently. If the same document changed, keep your draft and reopen the current version to reconcile the edits. A new document requires an unused ID. Ordinary settings switches and sidebar pins save individual changes. Saving an Agent Profile with the same effective contents preserves the file, including its comments. Repair malformed Profile TOML in the file before reloading settings. Reloading an MCP scope also applies its current configuration to open sessions in that scope. On Windows and macOS the desktop app detects an installed DeepSeek Harness automatically. Manage Computer Use under Host MCP. Turn it off there to keep it off across restarts. See the [managed document and probe checks](mcp.md#deepseek-computer-use).
