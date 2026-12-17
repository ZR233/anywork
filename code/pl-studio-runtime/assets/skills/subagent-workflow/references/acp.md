# ACP 协作边界

先识别 Profile 的 Native/ACP 后端。ACP 根会话与 Native 根会话完全复用同一套上下文保护、分工判定与自动选模策略：
- **保护主上下文、严禁旁路宿主模型池**：仅当读取用户指明且必须进主上下文的短问题文档或处理已知单文件小改时，可直接读写文件；一旦涉及多文件源码探索、跨模块修改或独立测试验收，必须通过 `anywork_run_code` 调用 `tools.list_delegation_models`、`tools.spawn_agent` 与 `anywork_wait` 分发给宿主模型池中的合适 Native 子智能体（廉价探索者 → 合适执行者 → 独立非 review 测试验收者），不要在昂贵的 ACP 主会话中用自有文件/终端工具通读多文件源码，也不要用外部代理自带单模型子代理替代宿主模型池。
- **路由与能力边界**：自动选模与 `modelSelection` 只服务 Native child；ACP child 引用实际用户级服务定义，省略 `acpConfig` 时使用其新会话默认配置，不继承父会话模型。需要指定模型等选项时，使用对端实际声明的有序 `acpConfig: [{id, value}]`，由宿主在首消息前设置并回读；失败回执可能保留已创建但未接受消息的成员，应按真实身份检查或关闭，不自动回退默认模型。不填假的 Native 模型、effort 或持久输入序号。ACP 不承接 Native structured review、workflow 或 `writablePaths` 限制，也不注册 `agent_once`；声明与宿主校验均按实际支持范围裁剪。

ACP 调用宿主协作时使用实际暴露的 `anywork_` MCP 工具，普通 `anywork_run_code` 直接等待结果，需要并行时才用 `mode=detach`。多个独立只读探索可在同一次 `anywork_run_code` 中一并 `spawn_agent`，保留全部 `runRef` 后通过统一游标的 `anywork_wait`（`until="all"`）观测终态或交互报告。收到游标后在下一次观察携带；遇到客户端硬超时时可对精确目标显式 `park`，收到 `parked` 即结束当前 prompt，等待宿主续跑；仅当 `spawn_agent` / `send_message` 失败或出现游标失配间隔时，用 `list_agents` 与 `get_agent_detail` 核对状态。Native 父会话派发成功后，先推进独立工作；若只剩等待已受理的子任务报告，直接结束本次模型响应，不发出工具调用。宿主持有唤醒租约，自动挂起当前 Turn，子智能体完成、失败或交互解决后唤醒下一 Step；不调用 `wait`、`return_control_now` 或轮询工具。只有确实要放弃本 Turn 的后续工作并立即交还控制权时，才使用 `return_control_now`；它不是等待工具。桌面提前结束后报告只静默入箱，等用户下次发言；一次性 CLI 则可能退出并取消尚未完成的子任务。仍需报告、整合、审查或验收时不得调用。最新报告可能早于刚发送的消息，取消或失败也可能属于被替换的旧轮，须核对真实身份。前缀和提示词不能禁用外部 agent 自有工具，也不能替代宿主权限检查。

ACP v1 未公告 HTTP MCP 不等于没有 MCP；宿主可提供标准 stdio 接入。HTTP 与 stdio 使用同一 MCP 服务逻辑，stdio 经本地 IPC 调用原运行时，不经 HTTP MCP 桥接。临时连接和凭据由宿主配置，不要求模型修改服务自己的 MCP 设置。协议能力、收到配置、实际连接与真实工具调用分别核对，不能仅凭模型自述或注入成功宣称协作可用。

SSH 项目中的 ACP 进程仍在宿主运行；使用实际提供的 `anywork_` 命令、文件及任务工具操作
已绑定的远程工作区，不自行再 SSH 一次、安装远程代理、复制凭据或建立隧道。本机协议 cwd
不是业务根；按宿主交付的执行端、Shell、路径和原回执继续任务。工具任务等待与子代理报告
等待是两种事实，不能互相代替；外部代理自带的本机工具也不受 MCP 前缀隔离。
