# 26 - Native 时间线、实时状态机与 Flyer Chat 增量接入

本文是 Native 时间线与实时状态栏架构的唯一权威源。线程主循环见 [03](./03-pipeline.md)，单一会话阅读流见 [07](./07-streaming.md)，存储与执行边界见 [15](./15-session-storage.md)，当前物理结构与迁移见 [17](./17-studio-storage.md)，客户端资源归 [25](./25-frontend-state.md)，视觉规范见 [19](./19-studio-ui.md)。ACP 内容仍由其外部协议定义，不转换成这里的 Native 元事件。

### 工作组所有权迁移

#833 将展示分组迁到 Flutter；下文的 Rust 分组实现随消费者迁移替换。Rust 继续提供固定提交切点、稳定身份和顺序、必要边界事实、分页与资源授权。Flutter 只对获得的事实做展示分组并持有展开等局部状态。分页和实时间的稳定接力不能依赖扫描全集。Bot 和 CLI 查询事实不经 Flutter；History、父子报告、导出和终态由业务所有者交付，不依赖界面是否订阅。

## 26.1 架构全景与职责边界

Native 时间线在 Rust `pl-studio-runtime` 中读取已提交的历史，并订阅最新的实时状态，经单一强类型 `ConversationFeed` 端口通过 FRB 向 Flutter 交付贴近 Flyer Chat `ChatOperation` 的增量补丁和实时状态栏快照：

```mermaid
flowchart TD
    Loop["会话执行所有者"] -->|"可靠交接"| Project["驻留对话投影"]
    Project -->|"对话事实与正文"| HistoryWriter["后台历史写入器"]
    HistoryWriter --> Store["HistoryStore"]
    Store --> History[("history.sqlite · WAL")]
    Store -->|"提交水位 watch"| Feed["ConversationFeed"]
    History -->|"固定历史切面与按序补读"| Feed
    SSH["SSH 状态观察"] -->|"直接提交连接边界"| Store

    Loop -->|"文本、进度与执行状态"| Live["实时状态与会话元数据"]
    Project -->|"已受理的条目变化"| Live
    Live -->|"最新快照 watch"| Feed

    Model["模型调用"] -->|"终态回执"| Ledger[("calls.sqlite · WAL")]
    Model -->|"传输遥测"| Live
    Ledger -->|"费用与性能统计"| Product["统计投影"]
    Feed --> UI["FRB → Flutter"]
```

同一阅读流中的会话元数据与实时状态必须归属于同一个执行所有者身份。发布新执行的动态状态前，先交付该执行对应的控制资格；不能出现新执行已经显示为运行中、停止操作仍引用旧执行的窗口。尚不能与元数据匹配的动态状态等待原投影追上，不借用旧身份，也不放宽停止入口的陈旧身份校验。重新绑定观察来源时隔离原总线代次，旧来源的迟到状态不能覆盖新来源。身份与发布顺序由 Rust 阅读流负责，Client 和 Flutter 不另建执行身份源。

## 26.2 `timeline_role` 作为唯一分组隔断定义

主时间线以历史事件的 `timeline_role` 分类决定展示与封组。实时追加按已提交 SQLite 事件的分类和序号推进。冷启动和按需历史查询使用同一分类在历史记录上重建分组，不解码旧时间线表或从迁移备份拼装内容；旧记录的转换由[独占存储维护](./17-studio-storage.md#172-启动与按需激活)负责。当前格式沿用以下分类：

- **`timeline_role = 2`（`Boundary`，直接展示与天然隔断）**：用户输入（`input_accepted`）、助手可见完成正文（`text_completed`）、上下文压缩完成（`compaction_completed`）、计划公开决议（`plan_resolved`）、模型或 SSH 连接状态迁移（`connection_disconnected` / `connection_reconnected`）、轮次异常/中断回执（`turn_receipt_recorded`）以及具备独立展示资格的终态工具（问答回执、媒体展示等）。
- **`timeline_role = 1`（`Work`，折叠工作项）**：工具生命周期（`tool_called` / `tool_waiting_approval` / `tool_backgrounded` / `tool_cancel_requested` / `tool_completed`）、推理终态（`reasoning_completed`）、子智能体终态（`agent_completed`）与等待/技能/文件过程事件。不直接推送给主时间线。
- **`timeline_role = 0`（`Hidden`，内部审计与控制）**：`run_*`、`turn_*`、`source_*`、`parent_report_recorded`、`review_delivery_recorded`、`input_consumed`、`input_discarded` 等事件不进入主时间线，也不触发封组。现役执行不再产生 `step_preempted`；旧历史中的该记录、原 payload 及其非终局 `Commentary` 正文沿用原读取规则，不为清理生产链删除历史。

模型推理项没有任何公开片段时，模型层保留原始回执和续接数据，时间线不预留位置，也不生成思考行。带索引的摘要或正文片段即使最终文本为空，仍按原身份收束已开始的预览。完成时没有可用文本，实时工作组标题保留本组最近的有效摘要，切换工作组时清除。该标题不回填到模型回执或历史正文。历史中可确认的无片段、无摘要、无正文的已完成推理占位项不参与工作组边界和成员分页，增量读取按隐藏事件推进原序号，不改写历史。

`compaction_completed` 表示压缩操作结束。时间线按该事件的实际结果区分成功、失败、取消和未知状态，只有成功时显示“已完成压缩”。模型请求成功后，本地提交仍可能失败。

工作组稳定身份使用组内**第一条工作事件的单调序号 `work:<first_work_seq>`**，边界事件使用 `msg:<seq>`。实时和历史都以接下来的 `Boundary` 封组。最新边界之后尚未封口的工作保留为待封组摘要，重开或重启时继续等待下一条边界。分页接缝按同一边界归属分组。

## 26.3 双状态机与天然封组时序

### 26.3.1 实时状态栏状态机（`LiveStatusDataLayer`）

模型请求与其中每个输出项的生命周期分开。供应商结束一个输出项后，累计观察保留该项及正文，实时状态栏和活动摘要只从尚未结束的片段选择当前输出。同一请求在进度说明后继续返回无可见内容的推理项时，状态栏回到 `Working`。重复快照和跳过中间帧后的重建遵守同一规则。后续新正文可以再次进入 `StreamingText`。项结束不代表请求结束，不提前消费收件箱，也不改变历史提交、重试或计量。

`LiveStatusDataLayer` 与主时间线的 `Work`（折叠/隐藏）vs `Boundary`（直接可见）分割在语义上严格对齐：实时状态栏只展示当前活动类型，收到类型不一致的事件（例如从 `Work` 切到 `StreamingText`、`Compacting`、`Reconnecting`、`Stopping` 或 `Boundary`）立即切换状态；凡属于 `Work` / hide 的内容（轮次准备、等待模型 API 响应、思考推理、普通工具调用、`run_code` 程序、运行中 `exec` 命令、`ExecutionPhase::Waiting` 以及从属子智能体等待）统一收敛入 **`Working`（思考中工作组）**。驱动后端仍以六个互斥相位（`Idle`、`Working`、`StreamingText`、`Compacting`、`Reconnecting`、`Stopping`）输出，并在 Flutter 侧合并权威交互与存储状态，最终形成 **7 个扁平互斥展示态**（`Hidden`、`Working`、`Streaming`、`Compacting`、`Reconnecting`、`Stopping`、`StorageBlocked`）：

1. **执行启动即入思考态（`Working`），存储暂停不误入思考态**：一旦收到 `RunActivity` 进入执行、`TurnStarted`、`InputAccepted` 或后端仍处在等待 API / 轮次准备 / 推理 / 工具 / 等待阶段，立即切入 `Working`（但 `ExecutionPhase::AwaitingStorage` 必须归位 `Idle`，不得进入或继续计时 `Working`）。仅当执行循环处于 `ExecutionPhase::Waiting` 时，顶栏显示**「等待中」**，暂时覆盖思考摘要，保留工作组、展开状态和计时。唤醒后恢复常规标题规则。等待模型 API 响应或后台程序单独运行不触发此文案。准备和中断接续时分别显示“准备中”和“正在接续”，优先于推理摘要。等待模型响应满 60 秒时，按本次尝试的等待起点展示等待时长，与工作组总耗时区分；缺少起点不推算。等待模型响应时，若本组没有非空思考摘要，立即显示“等待响应”；否则保留本组最新的非空思考摘要，等待满 60 秒时即使没有新事件也自动切换为“等待响应”。每次模型调用按自身等待起点独立计时，不改变工作组耗时，换组不继承摘要。其余情况下，标题默认展示**「思考中」**与**趴卧摇尾猫**图标；一旦本组出现最新有效思考摘要 `reasoningPreview`（单行 Markdown），顶行立即原位替换为该思考摘要，工作容器仍可折叠展开查看全部工作成员。
2. **复用 `Work` 角色与统一 `WorkGroupMember` 累加工作项**：持久化层 `timeline_role = 1`（`Work`：工具生命周期、推理终态、子智能体起止、文件变更与技能激活）与实时 `ReasoningDelta` / `ToolProgress` 进入当前 `Working` 容器；前端同时将仍在运行的 `Program`（`run_code`）、`Process`（`exec`）及活动工具按稳定 `callId` 折叠合入 `LiveStatusWorkingState.items`，不再在状态栏下方额外堆叠命令条。`LiveStatusPhase::Working.items` 直接使用与历史详情相同的强类型 `WorkGroupMember`（`Reasoning`、`ToolCall`、`Agent`、`FileChange`、`Skill`、`Fallback`，已移除旧 `LiveWorkItem`/`LiveWorkMember`），经共享 `member_decoder` 解码并按调用/实体身份原位更新（保留初次开始时间；`is_summary` 思考摘要优先于原始正文片段，已有有效进展摘要不被终态参数回退覆盖）；`latest_reasoning_summary_preview` 仅提取最新非空单行及其最新强调片段，超长时从右端安全截断并在需要时补全闭合 `**`，避免 `****` 乱码或左端截断破坏 Markdown 语法；未匹配到前序开始的终态事件直接追加为已完成；处于 `Idle` 非执行态的迟到终态事件不重开 `Working`（防止状态栏误弹）。
3. **展示类／边界事件天然切分工作组，脱离进程不在非 `Working` 态展示**：任意展示类信号（`TextStreamStarted` / `TextStreamDelta`、`CompactionStarted`、`ModelRecovery`、`RunActivity(Stopping)`）或持久化 `timeline_role = 2`（`Boundary`）到达时，立即切换对应相位并清空前序 `Working` 容器，无需等待在途工具全部收齐终态；脱离前序 Turn 仍在后台运行的 `Process`（`exec`）在 `Idle` / `Streaming` / `Compacting` / `Reconnecting` / `Stopping` 相位下**不在实时状态栏单独展示**，避免打断状态栏互斥切换，并在下次重新进入 `Working` 时自动回到当前 `Working` 工作组内展示（同时长期常驻于智能体详情右侧栏「后台任务」分区，随当前运行中子线程列表一并供随时查看与跳转）。
4. **`Stopping` 与执行收束**：执行阶段进入停止中即切入 `Stopping` 并绑定所属执行身份，屏蔽该执行迟到的推理/工具/文本增量。已跟踪执行只有收到执行所有者发布、匹配该执行身份的结束事实才归位 `Idle`；空活动基线、历史轮次结束或轮次回执不代证所属执行及工具已经收束。旧执行事件不能结束新执行，迟到回执也不能重新开启已结束执行。停止展示由 Rust 执行投影及关联操作回执派生，不能成为 Flutter 独立维护的运行事实。

`ToolProgress` 只更新已经开启的 `Working` 容器，不创建或恢复前台生命周期。执行结束后的迟到进度，以及空闲基线中仍存活后台任务的进度，都不能重新打开 `Working`；实时事件与基线回放遵循同一规则，后台任务原事实及智能体详情中的可见性不受影响。

停止、继续与插入采用 [14.6.1](./14-runtime-host.md#1461-会话执行输入与恢复的状态边界) 的状态和原因，不以通用失败卡片替代正常操作。用户补充输入保留普通消息身份，确有待处理事实时在消息附近提供紧凑状态；已处理后不永久追加成功说明。主动停止在对应回复末尾保留中性终态，继续操作由主要操作区提供，当前停止、恢复或发送状态不在多处重复。内部替换不是用户主动停止或异常失败；实际错误、未知结果及恢复动作仍可达，部分正文和原始历史不得因此删除或改写。技术原因由结构化事实映射为本地化展示，不向主时间线直接输出实现侧调试说明。

Native 消息已进入 History 不等于输入已被模型请求消费。消息旁待处理标记依据 Core 持久输入状态，经同一 Rust 运行元数据投影发布，以 `inputId` 与不可变历史消息逐行关联；实时更新、冷恢复与历史分页沿用该关联，不按正文匹配，也不回写历史或重建输入队列。提交展示交接不清除该标记；停止或关闭本身不是消费，尚未消费的已受理输入在无活动执行时仍保持标记。请求准入消费或明确撤销后仅移除原行标记，不生成第二条消息；标记移除不宣称对端已接收或模型已阅读。

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> Working : RunActivity(active) / TurnStarted / InputAccepted / ReasoningDelta / 活跃 Work
    Idle --> Compacting : CompactionStarted (手动压缩)
    Idle --> Stopping : RunActivity(Stopping)

    Working --> Working : Work(role=1) / ReasoningDelta / ToolProgress (按身份就地更新或直显完成, 保留 started_at)
    Working --> Working : Boundary(role=2) (Turn 仍活跃 -> 清空旧工作容器, 新建思考容器)
    Working --> StreamingText : TextStreamStarted / TextStreamDelta (清空旧工作容器)
    Working --> Compacting : CompactionStarted (清空旧工作容器)
    Working --> Reconnecting : ModelRecovery(Repairing/Waiting/Retrying) (携带 attempt/max_attempts)
    Working --> Stopping : RunActivity(Stopping)
    Working --> Idle : TurnEnded / RunEnded / TurnReceiptRecorded / RunActivity(None)

    StreamingText --> StreamingText : TextStreamDelta (仅在有 dirty 文本时设一次性 deadline 合并增量)
    StreamingText --> Working : TextStreamEnded / Boundary (Turn 仍活跃 & 非 Stopping -> 清空旧流与推理缓冲并开新思考容器)
    StreamingText --> Compacting : CompactionStarted
    StreamingText --> Reconnecting : ModelRecovery(Repairing/Waiting/Retrying)
    StreamingText --> Stopping : RunActivity(Stopping)
    StreamingText --> Idle : TurnEnded / RunEnded / TurnReceiptRecorded / RunActivity(None)

    Compacting --> Working : CompactionCompleted (Turn 仍活跃 -> 开新思考容器)
    Compacting --> Idle : CompactionCompleted (手动压缩结束) / TurnEnded / RunActivity(None)
    Compacting --> Reconnecting : ModelRecovery(Repairing/Waiting/Retrying)
    Compacting --> Stopping : RunActivity(Stopping)

    Reconnecting --> StreamingText : TextStreamStarted / TextStreamDelta
    Reconnecting --> Working : ModelRecovery(Recovered..) / ModelRecoveryCleared (Turn 仍活跃)
    Reconnecting --> Stopping : RunActivity(Stopping)
    Reconnecting --> Idle : TurnEnded / RunActivity(None) / ConnectionDisconnected

    Stopping --> Idle : RunActivity(None) / TurnEnded / RunEnded / TurnReceiptRecorded
```

Flutter 侧只依据上述快照配合权威待决交互与存储状态投影为 **7 态扁平互斥展示态**（`Hidden`、`Working`、`Streaming`、`Compacting`、`Reconnecting`、`Stopping`、`StorageBlocked`）：任何存在待决交互的会话（根线程由交互 Dock 承载、子线程由底部只读面板 `AgentReadOnlyDockView` 承载详情）均收敛为 `Hidden`；其次为 `Stopping`；当权威存储状态显示 `execution == paused` 且存在存储硬故障或待恢复闩时，`StorageBlocked` 优先于 `Working`/`Streaming`/`Compacting`/`Reconnecting` 呈现，防止暂停态下残留运行计时；`LiveStatusSurfaceView` 直接呈现实时成员。主时间线 `CompletionRunConnector` 先呈现历史成员摘要，展开详情后与实时工作组共用 `WorkGroupMemberView`、成员注册表和专用适配器，实时工作组采用 `AnimatedList` + 按条目 `ValueNotifier<WorkGroupMemberPresentation>` 与槽位子树缓存（`cachedChild`），新条目插入或单条输出更新时保持外层折叠外壳 `TimelineWorkGroupShell` 实例、展开状态与已展开条目详情不被整体重刷，兄弟节点零重建；工作组折叠内容直接呈现在实时容器导轨内（单行紧凑条目，无二级描述，无冗余 `思考 · ` 前缀，完成态保留类别图标、失败使用可辨识的异常图标而不覆写目标、子智能体与协作工具不裸露 `thread-...`，并支持实时组内按需展开查看详情），`StreamingText` 按 `itemId` 复用同一个有界响应窗口随增量刷新，停止、重连与存储阻塞各由独立单态承接而不堆叠多行；持续存在的后台任务（`Program` / `Process`）与当前智能体运行中子线程列表统一展示于智能体详情右侧栏 `AgentInfoPanelView`。

普通会话与 ACP 的工作项收起时按「动作图标、主要目标、必要状态、展开入口」排列。文件突出文件名，重名时用上级目录区分，多文件可附剩余数量；搜索与导航突出查询或符号，协作突出成员与任务，其他已知项突出实际对象，未知项保留可辨识名称。窄屏优先保留目标和状态。运行中有动态标记；受理不代表完成，真实成功不重复标注「已完成」，失败保留已有短原因或退出码，不仅靠颜色区分。详情先呈现有效内容，再提供诊断信息。

内置 `exec` 的实时项、历史项和右栏运行进程以同一 `purpose` 为标题，默认工作区不显示位置前缀，仅明确在主机执行时标记主机。展开后才展示完整命令、可用工作目录和输出。无目的的历史记录保留命令摘要，不改写历史。ACP 仅使用实际交付的目的、标题或操作对象，不推测意图。审批直接展示真实命令，不以目的替代。

普通会话和 ACP 中由 Anywork 执行的工具共用工具注册表、工作项展示规则和详情组件。宿主以会话内稳定调用身份交付实际操作、父子关系、状态及已有的转发证据；实时更新与历史重建使用相同规则。摘要、活动标题与展开列表依据同一份可见操作，不重复统计受理回显。只有外部记录时不根据工具名、Lua 文本或相邻顺序推测内部操作。详见 [ACP 工具身份](28-acp.md)。

普通会话与 ACP 的代码执行工作项共用 Flutter 执行项布局；两条入口只映射各自已交付的字段，不共享或补造分组、状态、耗时、退出码等业务事实。工作项展开后正文直接显示已有 Lua 源码、命令与有效结果，按内容出现且不重复，不为缺少的字段留空区。源码与命令复用 Markdown 组件的代码块并直接传入原文，不将其重新解析成 Markdown。截断的源码预览不提供复制，查看完整已交付内容时可复制原文。权限请求、终端、文件与差异等原有操作能力保持可达，协议和资源的所有权不变。

执行结果在同一个展开正文内按语义呈现：已有失败原因优先，普通返回文本保留原文，明确交付的标准错误和可用诊断单独显示。已识别的结果信封只提取面向用户的输出和错误，不把封装格式、空字段或内部计量当作结果。协议或工具确实以结构化数据交付的公开结果可以简洁地分字段呈现；字段只是返回内容，不自动成为执行状态或退出码。日志、Lua 返回的字符串以及资源窗口中的 JSON 字样仍是原文，不作二次结构化解释。完整已交付正文或公开原始结果通过原有按需入口保留，不额外读取或改变资源归属。

运行时根据 `run_code` 实际调用和返回的结果判断外层输出是否可以收起；对于经原生可空投影进入 Lua 视图的子工具结果，转发等价比对以投影后的 Lua 视图为准，无法证明等价时安全退化为不转发。仅转交子调用结果的成功 Program 可在终态输出描述中提供 `forwardedCallIds`。实时与历史工作组共用展示规则。对应调用均可在当前成员页确认、都已结束且可展示时，外层详情归入显示顺序里的第一项操作：已有 Lua 源码直接进入该工作项展开后的正文，不嵌套完整工具卡或另设源码折叠，独有信息仍可查看。跨页的外层记录保留独立条目。每项操作保留自己的行与状态。独立输出、失败、进行中、跨组或缺少可靠关联的外层记录有自己的条目。工具调用及原始结果仍各自保存。

普通问答沿同一回执交付原问题、选项和实际回答。Lua Program 保留透传结果及其子调用身份，界面据此避免重复展示。公开资源窗口读取接口 `read_resource_window(thread_id, resource_id, offset, max_bytes)` 按范围读取已获本线程授权的资源；资源引用、读取校验与授权边界统一见 [17.26 资源单一事实源与 UUID 引用迁移](./17-studio-storage.md#1726-资源单一事实源与-uuid-引用迁移)。

终端命令与补丁调用在具备真实执行证据时展示执行域标识（如 `workspace` / `host` 或扩展域 ID）与目标工作目录：实时运行与后台任务消费冻结目标后提交的结构化执行元数据（不混入 `ToolProgress` 文本预览），终态与历史记录消费与模型程序值同源的冻结执行事实；`apply_patch` 的 Diff 展示剥离 `*** Domain:` 路由头并单独呈现执行域。历史旧记录若缺失目标执行域证据，一律隐藏徽章或显示未知，禁止根据当前工作区配置反向猜测。展开详情优先显示已有失败原因；命令用可选择、可横向滚动的等宽代码块呈现，保留换行和空格。输出区只显示实际存在的标准输出、标准错误、诊断和读取状态。标准错误单独标识，退出码不重复。纯文本结果保持原样，只有工具明确交付的结构化值用于拆分流，文本窗口中的 JSON 字样仍是普通输出。历史与实时沿用有界、按需的正文读取；长代码和输出直接呈现有界片段，完整内容与独立的原始详情可按需查看。

### 26.3.2 主时间线天然封组状态机（`TimelineDataLayer`）

```mermaid
stateDiagram-v2
    [*] --> Clean : 初始空 (pending_work 为空)

    Clean --> Clean : Boundary 事件 (timeline_role = 2) -> 直接 Append Boundary
    Clean --> Accumulating : Work 事件 (timeline_role = 1) -> 记录 first_seq 并放入 pending_work (不推送)

    Accumulating --> Accumulating : 后续 Work 事件 -> 继续折叠进 pending_work (不推送)
    Accumulating --> Clean : 任意 Boundary 事件 -> 先封组 Append [WorkGroup, Boundary], 清空 pending_work
```

冷打开和实时追加使用相同的折叠规则。冷读在固定切面上按工作事件索引扫描可见边界所涉及的区间，每批最多 64 条。每批归并后即释放原始事件。封组前保留首尾序号、时间及用于归并同一工具多次更新的成员时序。折叠阶段按索引读取事件头，不加载正文。封存组不计算展示摘要、组状态或成员计数；成员级状态按展开需求读取。界面按工作组摘要、成员页和单成员详情逐级请求，通过统一资源窗口 `read_resource_window` 按需分页读取 `ResourceContentRef` 对应的会话资源。封组后释放摘要。旧页固定原查询上界，分页交界使用游标记录的后继边界。同一游标重复读取返回同一组范围。新材料从已提交行序号之后补入。

### 26.3.3 已提交时间线与瞬态状态

当前轮次元数据和运行时预览复用执行所有者的不可变发布。所属 Agent 的统计或保存模型资格变化只更新可重读元数据。History 通道按原提交顺序处理未交接事实，并在其写入器确认后发布持久水位；页面开关和元数据变化不参与交接。

```mermaid
sequenceDiagram
    participant Projection as 可靠对话交接
    participant Presentation as ThreadPresentationSource
    participant Writer as HistoryStore
    participant SQLite as history.sqlite
    participant TL as TimelineDataLayer
    participant UI as Flutter

    Projection->>Writer: 经后台写入器提交输入、工具与最终正文历史事件
    Writer->>SQLite: 异步事务写入
    Writer-->>TL: 提交后发布最新 seq
    TL->>SQLite: 按 seq 范围读取追加事件
    TL-->>UI: 发出输入补丁，按下一条边界封闭工作组
    Presentation-->>UI: 经 ConversationFeed (ObservationGate) 拉取最新瞬态快照
```

上级智能体发给子会话的消息由收件箱接纳事件确定身份、来源和接收时间。翻译器恢复较早的接纳事件前，可能先看到消息已被本轮消费，此时仍由原始接纳事件生成唯一的历史记录。

## 26.4 资源引用分页、工作组折叠与单条回退

1. **公共内容与统一资源分页**。有界消息与结构化骨架随 `anywork.event/3` 信封首次呈现；所有超过 32 KiB 的字符串叶子（或触发 64 KiB 事件聚合护栏的叶子）、流式工具大输出与二进制内容统一以 `ResourceReference`（`{ resourceId, bytes, mediaType }`）表示，Native、ACP、工具回执与客户端采用同一形状。非受控供应商 `toolData` 超过阈值时由 Studio 整块外置为顶层受控 `toolDataRef`（`application/json`）并清零生产者注入的同名键，避免在非受控子树内改写叶子。客户端仅通过统一的线程级接口 `read_resource_window(thread_id, resource_id, offset, max_bytes)`（单窗 `1..=65536` 字节）与 `TimelineResourceRangeView` 分页阅读；服务端直接读取当前窗口，不扫描全文或计算资源摘要，对 UTF-8 文本自动回退最多 3 字节对齐字符边界，客户端游标严格按**实际返回的 UTF-8 或 Base64 解码字节数**推进，文件下载和复制沿原明确意图。存储与引用契约见 [Index、Head 与 Data](15-session-storage.md#1522-通用-indexhead-与-data)。
2. **L1 时间线**。按提交 cut、现有边界、`timeline_role` 和公共生命周期读取直接消息及工作组摘要。封存组提供稳定身份、首尾序号、展开边界与时长；进行中状态独立交付，成员级状态从成员页或详情读取。直接消息保留作者、顺序和公共状态。用户与助手消息内联文本直接渲染，超限外置字段自动通过 `TimelineResourceRangeView` 按需展开。普通问答展开后按可见问题呈现，复制整个问答时按原顺序读取全文。实时状态栏继续消费内存投影。
3. **L2 成员页**。展开组以默认 32 条取得小型 Head。游标绑定原组边界、固定 cut 和已交付的最后一个 canonical member 的首序号。先取有限锚点，再批量查询公共元信息和可选作者预览，包括同一真实调用跨边界的起始头。SQL 选择通用信封位置。精确 ID、呈现契约及关系禁止截断。普通 Lua 转发经现有适配器核对父子、状态与同页资格；缺少同页关系保持原成员可访问。
4. **L3 单成员详情与工具适配器**。签名 MemberRef 绑定 reader、库、会话、组界、cut 与成员首序号。首次以同一切面的索引定位真实起始及最新有效事实，交付稳定主卡与成员载荷（单次详情响应限定 1 MiB）。同一卡片内的多个 `ResourceReference` 各自独立分页（例如 `exec` 的 `stdoutRef` 与 `stderrRef` 彻底取消 64 KiB 截断上限，零字节流为 `null` 不渲染空白分页；`apply_patch` 直接消费结构化 `files` 增删统计与 `patchRef` 分页 diff，不在前端重解析输入）。先前阶段在实际展开时按有界序号游标读取，每项保留原身份、契约及内联/资源引用载荷。
5. **引用鉴权、状态接力与局部失败**。`read_resource_window` 与整块附件读取共用线程级资源授权解析，授权来源及路径、长度边界见 [资源存储](17-studio-storage.md#1726-资源单一事实源与-uuid-引用迁移)。可见事件只从受控产品字段取得严格 `ResourceReference`，不从 `receiptRef` 或非受控 `toolData` 子树传递授权；显式保留事实、实时交付与附件所有权按同一解析入口核实。运行时与桥接层读取为线程级能力、不依赖 feed 句柄存活；UI 会话租约退休后仍丢弃迟到异步结果，同一租约内工作组实时工具行与历史归档行通过稳定 `callId` 接力展开态、窗口游标与滚动偏移（不使用跨父节点 `GlobalKey`，不缓存正文，底部实时状态栏仅作流式预览）。已认识的事件携带未知工具契约时以通用组件展示并可按需读取外置资源；真实损坏和不识别的事件格式在原行报告。详情失败只影响对应成员。组件的可见范围与代次控制见 [前端状态](25-frontend-state.md#2515-会话草稿与呈现分域)。
6. **旧路径清理**。运行态不保留 `BodyRef`、`EventContent::Ref`、`TimelineContentPage`、`read_event_contents`、`read_body_window`、`inlineText` 双态分支、`tool.output-artifacts` 64 KiB 上限及隐藏回执的 `SizedBox.shrink()` 绕行，也不保留资源四字段引用或 ACP 专用旧格式解析。线程状态、暂停、等待、问答/Plan、文件、图片和工具卡保持原功能，跨端（Rust / FRB / `anywork_client` / Flutter）资源值统一为三字段契约，不在运行时转换两套领域引用类型。
7. **消息操作**。普通会话与 ACP 在鼠标悬停或键盘聚焦时显示操作栏。用户及上级智能体输入在气泡下方末端显示复制。每轮正常结束后，仅最后一条非空答复在正文下方起始侧显示复制和本地完成时刻，当天显示时分，跨天附日期。移入操作栏保持显示，移出不改变布局。中间文本、思考、仍在生成及未成功结束的回复没有消息操作栏，也不留占位。代码块、工具、错误详情及分段正文原有复制范围保持不变。
   普通会话以同一轮次的成功结束记录和最后一条已提交报告配对。实时订阅与历史分页按同一语义交付成功的 `TurnOutcome`，它只提供结束时间，不占显示行或切分工作组。ACP 在正常 `EndTurn` 且无本地停止时，以 `FinalText` 标记该次请求最后一个非空文本部分的位置和结束时刻，驻留回放保留此标记。外部历史缺少结束事实时不推断完成时间或最终回复。

文件工具的组件选择与展示共用同一份已解析的工具呈现值。文件回执根据公共状态及 `ResourceReference` 可访问，外置资源可按需单独分页查看；同一材料可带不同文件名、媒体类型和模态，展示元数据不能改变资源长度或成为材料冲突的判据。

## 26.5 Flyer Chat 增量接入与零整表重刷约束

Flutter 侧 `TimelineSessionOwner` 与 `TimelineMessageController` 仅维持一个串行队列，将后端 `TimelinePatch` 1:1 映射为 Flyer `InMemoryChatController` 操作：

| 后端 `TimelinePatch` | Flyer `ChatController` 操作 | 已有历史消息重建次数 |
| --- | --- | --- |
| `Reset` | `setMessages(mapped, animated: false)`（并更换 `Chat` widget key） | 仅切会话 / lag 重建时触发 |
| `PrependOlder` | `insertAllMessages(mapped, index: 0, animated: false)` | **0**（反向列表顶部天然锚定不跳动） |
| `Append` | `insertAllMessages(mapped, animated: false)` | **0**（尾部插入仅构建新增行） |
| `Remove` | `removeMessage(oldMsg, animated: false)` | **0** |

为根除整表重建，前端必须同时满足以下结构性约束：
- 外层壳体（`StudioShell`、`AgentWorkspacePane`、`SessionHeader`）只通过窄字段 `.select(...)` 订阅低频 `SessionMeta`，严禁把流式 token、`LiveStatus` 或高频用量变化传经包含 `TimelineView` 的父子树；
- `TimelineView` 缓存稳定的 `Builders` 实例，行按消息 ID 标识。连接层以展示代次复用行的构建和资源读取回调，分页状态、临时发送回显或滚动模式变化时可复用未变化的行内容；
- 直接使用 `ChatAnimatedList(reversed: true, ...)`（ACP 会话继续沿用其既有 Flyer Chat 反向列表与内容投影）；用户上滑进入历史浏览模式时暂停应用新到的 `Append`，将其暂存在有界缓冲队列（上限 64 条）并点亮“回到最新”提示；回到底缘时若未溢出直接增量 `insertAllMessages` 补齐，溢出才调用 `reset_to_latest`；
- 时间线滚动条沿用 Flyer Chat 列表从 Flutter 滚动配置获得的桌面滚动条。用户滚动时显示滑块，停止后自动淡出，使用同一个列表滚动控制器。
- 保留全部内置工具适配器（`timeline/tools/items/` 独立实现 + `tool_item_registry.dart` 集中索引，含 `collaboration/` 下全部子智能体协作工具适配器，未知工具回退 `generic@1`，旧工具记录可用历史呈现或通用组件读取）、工作组成员统一注册分派（`timeline/work_group/` 独立实现 + `WorkGroupMemberRegistry` + `WorkGroupMemberView`，供实时状态栏与历史已封存工作组共用）、单条未知/损坏 `payload_json` 原地降级回退、待确认 Plan 摘要卡、交互表单/回执、发送临时回显结算（按 `input_id` 消费 `InputPresented`）、子智能体只读底栏、以及底部 `LiveStatusBar`（直连 `LiveStatusSnapshot`，零触碰主时间线）；
- **连接断连／重连状态迁移与紧邻同故障配对**：同一次模型或 SSH 连接故障的 `connection_disconnected` 与 `connection_reconnected` 共享稳定故障 `entity_id` 并携带类型化 `reasonKind`、`transport`／`fallbackTransport` 与 `durationMs`。Rust 按提交顺序交付两条独立的 `ConnectionNotice` 事实。Flutter 仅将同一冷读页内或实时追加时紧邻且同一 `entity_id` 的断连与恢复合并展示，沿用断连行的稳定 ID；中间夹有工作组、其他边界（含不显示的恢复提示边界）或不同故障时保持独立。旧页不跨分页接缝替换已显示的行。暂停缓冲未溢出时按序刷新，溢出则通过 Reset 重建，不跨丢弃的事实配对。实时重试阶段由 `LiveStatusDataLayer` 通过 `LiveStatusPhase::Reconnecting` 传递 `transport`、`fallback_transport`、`reason_kind`、`started_at_ms` 与 `retry_after_ms`，供 `LiveStatusSurfaceView` 与主时间线 `TimelineConnectionStrip` 共用结构化详情面板与原始诊断复制。
- **连接信息的展示层级**：实时与历史首行以连接状态和有事实依据的耗时为主，不默认显示描述副行、传输徽章、重试预算或原始诊断。需要排查时展开现有详情。已有结构化连接事件承接的同次连接恢复，不再额外以模型请求恢复提示占据主时间线；实时和回读遵循同一展示边界。同一请求后续若耗尽额度，之前已恢复的那次重试也不重复展示为耗尽。切换传输前后可能出现相同的重试次数，不能据此把后一次失败归入先前的重连。独立的终止结果仍显示，耗尽次数与本次失败回执一致。不能确认归属的重试仍保留，独立的非连接重试和未恢复的终止结果不因去重被隐藏。底层失败与重试事实仍保留。
