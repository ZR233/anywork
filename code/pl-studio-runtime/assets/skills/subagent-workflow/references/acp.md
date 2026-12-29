# ACP 协作边界

Native 和 ACP 根智能体均可派发直接 ACP 子智能体，也可在同一会话内混合派发 Native 与 ACP 子智能体。非根成员的协作工具目录不包含 `spawn_agent`、`agent_once` 等派发能力；ACP 子智能体不能再派发孙子智能体。四个内置子智能体预设都是 Native 角色；自定义 ACP 预设由用户创建。自动模式另有按账号派生的 `directory` 入口，必须显式选模。

- **选模与权限**：`automatic` 模式下，从同一候选池按 `profileIds` 选预设，原样传 `modelSelection {accountId, modelId, effort?}`；无模型选项时按声明使用默认值。`profile` 模式使用固定路由。ACP Profile 在两种模式下均可用，始终使用其绑定的 ACP 账号，只支持 `unrestricted`、`directory`、`worktree`。不得传 `writablePaths`、`parallel=true`、`reviewTargetAgentId` 或 `reviewFeedback`，也不得使用 `review` 工作区模式或 Native workflow。
- **保护主上下文**：ACP 根智能体按宿主声明委派多文件探索、跨模块修改与独立验收。动态选模时比较宿主池中合适的模型；不使用外部代理自带的子代理绕过宿主。
- **首轮配置**：自动选模由宿主转换为首配，自动模式禁止传 `acpConfig`。固定模式可通过有序 `acpConfig: [{id, value}]` 传入，使用对端当前声明的选项 ID 和选项值 ID 或布尔值。新建时仅同账号 ACP 父子可以尽力继承父线程的 `DesiredConfig` 作为初值，不继承动态 Native 路由。成员发布后，宿主逐项设置和回读，再复核全部请求值未被后续设置覆盖；仅将显式确认的条目写入子线程自身的 `DesiredConfig`，不从整份快照推断。冷恢复沿用该子线程的持久配置意图，后续配置归该子会话自身管理。
- **看清受理边界**：Native 与 ACP 共用同一成员目录和生命周期。宿主先私下准备，远端关联落定后先装好报告投递闸门，再原子发布成员并移交其工作区，最后完成首配核验才提交首条 prompt。远端关联落定前失败或取消，由准备和预约的所有者回收资源，不留成员、租约或容量占用。远端关联已落定但驻留发布失败时，目录保留可关闭的冷成员，按回执核对现场。已发布但首配失败或在首条 prompt 提交前失败或取消时，保留成员并返回 `messageAccepted=false`，不要静默重建或重试。已受理则保留 `messageAccepted=true` 和真实 `runRef`，即使父级观察登记失败也不改报；首条消息结果未知时不要自动重放。显式关闭根会话时，宿主先封闭准入并取消在途准备，再等待操作许可。
- **按身份查证和关闭**：`SpawnReceipt` 和 `list_agents` 的 `backend` 区分 `"native"` / `"acp"`；准备中未知身份不猜测。ACP 派发回执省略 `model`、`messageSequence`；`runRef` 形如 `run.acp.v1.<len>:<generation>:<instance>:<sequence>`，使用完整引用，不自行生成。读取 ACP 子智能体报告时，`read_agent_session` 必须传精确 `reportRef`；不可用就如实报告，不读最新报告顶替。`evaluate_agent` 仅用于直接 Native 子智能体；关闭 ACP 子智能体须显式传 `skipEvaluation=true`。

ACP 调用宿主协作时使用实际暴露的 `anywork_` MCP 工具，普通 `anywork_run_code` 直接等待结果，需要并行时才用 `mode=detach`。多个独立只读探索可在同一次 `anywork_run_code` 中一并 `spawn_agent`，保留全部 `runRef` 后通过统一游标的 `anywork_wait`（`until="all"`）观测终态或交互报告。收到游标后在下一次观察携带；遇到客户端硬超时时可对精确目标显式 `park`，收到 `parked` 即结束当前 prompt，等待宿主续跑；仅当 `spawn_agent` / `send_message` 失败或出现游标失配间隔时，用 `list_agents` 与 `get_agent_detail` 核对状态。Native 父会话派发成功后，先推进独立工作；若只剩等待已受理的子任务报告，直接结束本次模型响应，不发出工具调用。宿主持有唤醒租约，自动挂起当前 Turn，子智能体完成、失败或交互解决后唤醒下一 Step；不调用 `wait`、`return_control_now` 或轮询工具。只有确实要放弃本 Turn 的后续工作并立即交还控制权时，才使用 `return_control_now`；它不是等待工具。桌面提前结束后报告只静默入箱，等用户下次发言；一次性 CLI 则可能退出并取消尚未完成的子任务。仍需报告、整合、审查或验收时不得调用。最新报告可能早于刚发送的消息，取消或失败也可能属于被替换的旧轮，须核对真实身份。前缀和提示词不能禁用外部 agent 自有工具，也不能替代宿主权限检查。

ACP 子智能体向 Native 父级交付走 Native inbox 与 `child_report`，不使用 Native→Native automatic 的 `receipt_wake` 回执合并；向 ACP 父级交付走 Host MCP 事件流与 `anywork_wait`，按 `(runRef, reportRef)` 去重。ACP v1 未公告 HTTP MCP 不等于没有 MCP；宿主可提供标准 stdio 接入。HTTP capability 与 stdio `pl-studio-mcp` 共用同一 handler，stdio 经本地 IPC 调用原运行时，不经 HTTP MCP 桥接。临时连接和凭据由宿主配置，不要求模型修改服务自己的 MCP 设置。协议能力、收到配置、实际连接与真实工具调用分别核对，不能仅凭模型自述或注入成功宣称协作可用。

SSH 项目中的 ACP 进程仍在宿主运行；使用实际提供的 `anywork_` 命令、文件及任务工具操作
已绑定的远程工作区，不自行再 SSH 一次、安装远程代理、复制凭据或建立隧道。本机协议 cwd
不是业务根；按宿主交付的执行端、Shell、路径和原回执继续任务。工具任务等待与子代理报告
等待是两种事实，不能互相代替；外部代理自带的本机工具也不受 MCP 前缀隔离。
