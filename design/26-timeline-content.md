# 26 - Native 时间线、实时状态机与 Flyer Chat 增量接入

本文是 Native 时间线与实时状态栏架构的唯一权威源。线程主循环见 [03](./03-pipeline.md)，单一会话阅读流见 [07](./07-streaming.md)，存储与执行边界见 [15](./15-session-storage.md)，Schema 27 物理结构见 [17](./17-studio-storage.md)，客户端资源归 [25](./25-frontend-state.md)，视觉规范见 [19](./19-studio-ui.md)。ACP 内容仍由其外部协议定义，不转换成这里的 Native 元事件。

## 26.1 架构全景与职责边界

Native 时间线在 Rust `pl-studio-runtime` 中读取已提交的历史，并订阅最新的实时状态，经单一强类型 `ConversationFeed` 端口向 FRB / HTTP / Flutter 直接交付贴近 Flyer Chat `ChatOperation` 的增量补丁和实时状态栏快照：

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
    Feed --> UI["FRB／HTTP 与 Flutter"]
```

## 26.2 `timeline_role` 作为唯一分组隔断定义（Schema 27 零迁移）

主时间线以历史事件的 `timeline_role` 分类决定展示与封组。实时追加按已提交 SQLite 事件的分类和序号推进。冷启动和按需历史查询使用同一分类在历史记录上重建分组，不解码旧时间线表或从迁移备份拼装内容；旧记录的转换由[独占存储维护](./17-studio-storage.md#172-启动与按需激活)负责。Schema 27 沿用现有字段：

- **`timeline_role = 2`（`Boundary`，直接展示与天然隔断）**：用户输入（`input_accepted`）、助手可见完成正文（`text_completed`）、上下文压缩完成（`compaction_completed`）、计划公开决议（`plan_resolved`）、模型或 SSH 连接状态迁移（`connection_disconnected` / `connection_reconnected`）、轮次异常/中断回执（`turn_receipt_recorded`）以及具备独立展示资格的终态工具（问答回执、媒体展示等）。
- **`timeline_role = 1`（`Work`，折叠工作项）**：工具生命周期（`tool_called` / `tool_waiting_approval` / `tool_backgrounded` / `tool_cancel_requested` / `tool_completed`）、推理终态（`reasoning_completed`）、子智能体终态（`agent_completed`）与等待/技能/文件过程事件。不直接推送给主时间线。
- **`timeline_role = 0`（`Hidden`，内部审计与控制）**：`run_*`、`turn_*`、`source_*`、`parent_report_recorded`、`review_delivery_recorded`、`input_consumed`、`input_discarded` 等事件不进入主时间线，也不触发封组。旧历史中的 `step_preempted` 及其非终局 `Commentary` 正文沿用原读取规则。

工作组稳定身份使用组内**第一条工作事件的单调序号 `work:<first_work_seq>`**，边界事件使用 `msg:<seq>`。实时和历史都以接下来的 `Boundary` 封组。最新边界之后尚未封口的工作保留为待封组摘要，重开或重启时继续等待下一条边界。分页接缝按同一边界归属分组。

## 26.3 双状态机与天然封组时序

### 26.3.1 实时状态栏状态机（`LiveStatusDataLayer`）

`LiveStatusDataLayer` 与主时间线的 `Work`（折叠/隐藏）vs `Boundary`（直接可见）分割在语义上严格对齐：实时状态栏只展示当前活动类型，收到类型不一致的事件（例如从 `Work` 切到 `StreamingText`、`Compacting`、`Reconnecting`、`Stopping` 或 `Boundary`）立即切换状态；凡属于 `Work` / hide 的内容（轮次准备、等待模型 API 响应、思考推理、普通工具调用、`run_code` 程序、运行中 `exec` 命令、`ExecutionPhase::Waiting` 以及从属子智能体等待）统一收敛入 **`Working`（思考中工作组）**。驱动后端仍以六个互斥相位（`Idle`、`Working`、`StreamingText`、`Compacting`、`Reconnecting`、`Stopping`）输出，并在 Flutter 侧合并权威交互与存储状态，最终形成 **7 个扁平互斥展示态**（`Hidden`、`Working`、`Streaming`、`Compacting`、`Reconnecting`、`Stopping`、`StorageBlocked`）：

1. **执行启动即入思考态（`Working`）**：一旦收到 `RunActivity` 进入执行、`TurnStarted`、`InputAccepted` 或后端仍处在等待 API / 轮次准备 / 推理 / 工具 / 等待阶段，立即切入 `Working`。标题默认展示**「思考中」**与**趴卧摇尾猫**图标；一旦本组出现最新有效思考摘要 `reasoningPreview`（单行 Markdown），顶行立即原位替换为该思考摘要，工作容器仍可折叠展开查看全部工作成员。
2. **复用 `Work` 角色与统一 `WorkGroupMember` 累加工作项**：持久化层 `timeline_role = 1`（`Work`：工具生命周期、推理终态、子智能体起止、文件变更与技能激活）与实时 `ReasoningDelta` / `ToolProgress` 进入当前 `Working` 容器；前端同时将仍在运行的 `Program`（`run_code`）、`Process`（`exec`）及活动工具按稳定 `callId` 折叠合入 `LiveStatusWorkingState.items`，不再在状态栏下方额外堆叠命令条。`LiveStatusPhase::Working.items` 直接复用与历史工作组同一套强类型 `WorkGroupMember`（`Reasoning`、`ToolCall`、`Agent`、`FileChange`、`Skill`、`Fallback`，已移除旧 `LiveWorkItem`/`LiveWorkMember`），经共享 `member_decoder` 解码并按调用/实体身份原位更新（保留初次开始时间；`is_summary` 思考摘要优先于原始正文片段，已有有效进展摘要不被终态参数回退覆盖）；`latest_reasoning_summary_preview` 仅提取最新非空单行及其最新强调片段，超长时从右端安全截断并在需要时补全闭合 `**`，避免 `****` 乱码或左端截断破坏 Markdown 语法；未匹配到前序开始的终态事件直接追加为已完成；处于 `Idle` 非执行态的迟到终态事件不重开 `Working`（防止状态栏误弹）。
3. **展示类／边界事件天然切分工作组，脱离进程不在非 `Working` 态展示**：任意展示类信号（`TextStreamStarted` / `TextStreamDelta`、`CompactionStarted`、`ModelRecovery`、`RunActivity(Stopping)`）或持久化 `timeline_role = 2`（`Boundary`）到达时，立即切换对应相位并清空前序 `Working` 容器，无需等待在途工具全部收齐终态；脱离前序 Turn 仍在后台运行的 `Process`（`exec`）在 `Idle` / `Streaming` / `Compacting` / `Reconnecting` / `Stopping` 相位下**不在实时状态栏单独展示**，避免打断状态栏互斥切换，并在下次重新进入 `Working` 时自动回到当前 `Working` 工作组内展示（同时长期常驻于智能体详情右侧栏「后台任务」分区，随当前运行中子线程列表一并供随时查看与跳转）。
4. **`Stopping` 锁存与归零**：执行阶段进入停止中即切入 `Stopping` 并锁存，屏蔽迟到的推理/工具/文本增量，直到执行彻底结束（`RunActivity(None)`、`TurnEnded`、`RunEnded` 或 `TurnReceiptRecorded`）归位 `Idle`。

```mermaid
stateDiagram-v2
    [*] --> Idle

    Idle --> Working : RunActivity(active) / TurnStarted / InputAccepted / ReasoningDelta / ToolProgress / 活跃 Work
    Idle --> Compacting : CompactionStarted (手动压缩)
    Idle --> Stopping : RunActivity(Stopping)

    Working --> Working : Work(role=1) / ReasoningDelta / ToolProgress (按身份就地更新或直显完成, 保留 started_at)
    Working --> Working : Boundary(role=2) (Turn 仍活跃 -> 清空旧工作容器, 新建思考容器)
    Working --> StreamingText : TextStreamStarted / TextStreamDelta (清空旧工作容器)
    Working --> Compacting : CompactionStarted (清空旧工作容器)
    Working --> Reconnecting : ModelRecovery(Repairing/Waiting/Retrying) (携带 attempt/max_attempts)
    Working --> Stopping : RunActivity(Stopping)
    Working --> Idle : TurnEnded / RunEnded / TurnReceiptRecorded / RunActivity(None)

    StreamingText --> StreamingText : TextStreamDelta (16ms 节拍合并增量)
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

Flutter 侧只依据上述快照配合权威待决交互与存储状态投影为 **7 态扁平互斥展示态**（`Hidden`、`Working`、`Streaming`、`Compacting`、`Reconnecting`、`Stopping`、`StorageBlocked`）：任何存在待决交互的会话（根线程由交互 Dock 承载、子线程由底部只读面板 `AgentReadOnlyDockView` 承载详情）均收敛为 `Hidden`；`LiveStatusSurfaceView` 与主时间线 `CompletionRunConnector` 共用 `timeline/work_group/` 下的 `WorkGroupMemberView` 渲染实时与历史工作组成员（由 `WorkGroupMemberRegistry` 与 `WorkGroupMemberAdapter` 为每种成员类型提供独立适配器），实时工作组采用 `AnimatedList` + 按条目 `ValueNotifier<WorkGroupMemberPresentation>` 与槽位子树缓存（`cachedChild`），新条目插入或单条输出更新时保持外层折叠外壳 `TimelineWorkGroupShell` 实例、展开状态与已展开条目详情不被整体重刷，兄弟节点零重建；工作组折叠内容直接呈现在实时容器导轨内（单行紧凑条目，无二级描述，无冗余 `思考 · ` 前缀，完成态保留类别图标、失败仅图标变红而不覆写命令、子智能体与协作工具不裸露 `thread-...`，并支持实时组内按需展开查看详情），`StreamingText` 按 `itemId` 复用同一个有界响应窗口随增量刷新，停止、重连与存储阻塞各由独立单态承接而不堆叠多行；持续存在的后台任务（`Program` / `Process`）与当前智能体运行中子线程列表统一展示于智能体详情右侧栏 `AgentInfoPanelView`。

通用工具和终端命令的成功状态统一为「已完成」。终端命令将操作对象放在行首，失败时显示失败状态及可用退出码。

运行时根据 `run_code` 实际调用和返回的结果判断外层输出是否可以收起；对于经原生可空投影进入 Lua 视图的子工具结果，转发等价比对以投影后的 Lua 视图为准，无法证明等价时安全退化为不转发。仅转交子调用结果的成功 Program 可在终态输出描述中提供 `forwardedCallIds`。实时与历史工作组共用展示规则。对应调用均在同一组、都已结束且可展示时，外层详情收进显示顺序里的第一项操作。每项操作保留自己的行与状态。独立输出、失败、进行中、跨组或缺少可靠关联的外层记录有自己的条目。工具调用及原始结果仍各自保存。

普通问答沿同一回执交付原问题、选项和实际回答。Lua Program 保留透传结果及其子调用身份，界面据此避免重复展示。公开历史正文清单与窗口读取均排除内部 Native 执行回执，并校验真实正文引用的归属。窗口直接读取 SQLite 中的正文分块。

终端命令与补丁调用在具备真实执行证据时展示执行域标识（如 `workspace` / `host` 或扩展域 ID）与目标工作目录：实时运行与后台任务消费冻结目标后提交的结构化执行元数据（不混入 `ToolProgress` 文本预览），终态与历史记录消费与模型程序值同源的冻结执行事实；`apply_patch` 的 Diff 展示剥离 `*** Domain:` 路由头并单独呈现执行域。历史旧记录若缺失目标执行域证据，一律隐藏徽章或显示未知，禁止根据当前工作区配置反向猜测。终端命令的展开详情按执行顺序呈现：顶部用可选择、可横向滚动的等宽代码块呈现完整命令，输出区只显示实际存在的标准输出、标准错误、诊断和读取状态。标准错误单独标识，退出码在摘要与详情之间避免重复。命令本身的换行和空格保留。纯文本结果保持原样，只有工具明确交付的结构化值用于拆分流，文本窗口中的 JSON 字样仍是普通输出。历史与实时沿用有界、按需的正文读取。折叠在实际操作下的外层 `exec` 仍可展开查看原编排和独有信息，已展示的命令结果保留可按需读取的原始详情。

### 26.3.2 主时间线天然封组状态机（`TimelineDataLayer`）

```mermaid
stateDiagram-v2
    [*] --> Clean : 初始空 (pending_work 为空)

    Clean --> Clean : Boundary 事件 (timeline_role = 2) -> 直接 Append Boundary
    Clean --> Accumulating : Work 事件 (timeline_role = 1) -> 记录 first_seq 并放入 pending_work (不推送)

    Accumulating --> Accumulating : 后续 Work 事件 -> 继续折叠进 pending_work (不推送)
    Accumulating --> Clean : 任意 Boundary 事件 -> 先封组 Append [WorkGroup, Boundary], 清空 pending_work
```

冷打开和实时追加使用相同的折叠规则。冷读在固定切面上按工作事件索引扫描可见边界所涉及的区间，每批最多 64 条。每批归并后即释放原始事件。封组前只保留首尾序号、时间和每个独立成员的身份、类别、终态与工具名称。折叠阶段直接解码摘要字段，内存随该区间的独立成员数变化。界面通过展开接口请求成员详情，通过正文窗口读取大正文分块。封组后释放摘要。旧页固定原查询上界，分页交界使用游标记录的后继边界。同一游标重复读取返回同一组范围。新材料从已提交行序号之后补入。

### 26.3.3 已提交时间线与瞬态状态

```mermaid
sequenceDiagram
    participant Projection as 可靠对话交接
    participant Bus as MetaEventBus
    participant Writer as HistoryStore
    participant SQLite as history.sqlite
    participant TL as TimelineDataLayer
    participant UI as Flutter

    Projection->>Writer: 经后台写入器提交输入、工具与最终正文历史事件
    Writer->>SQLite: 异步事务写入
    Writer-->>TL: 提交后发布最新 seq
    TL->>SQLite: 按 seq 范围读取追加事件
    TL-->>UI: 发出输入补丁，按下一条边界封闭工作组
    Bus-->>UI: 经 ConversationFeed 发布最新瞬态快照
```

上级智能体发给子会话的消息由收件箱接纳事件确定身份、来源和接收时间。翻译器恢复较早的接纳事件前，可能先看到消息已被本轮消费，此时仍由原始接纳事件生成唯一的历史记录。

## 26.4 混合正文、工作组折叠与单条回退

1. **16 KiB 混合正文**：单正文 `<= 16 KiB` 且单事件累计内联 `<= 16 KiB` 的有效 UTF-8 直接以内联文本交付，首帧直出。`show_files` 的 JSON 回执记录文件名、来源和资源引用，按同一预算随文件行交付。超限正文、超限回执、二进制附件和已有历史引用使用 `read_body_window` 的 64 KiB 分段读取。`show_files` 原件按资源引用读取。文件组件按回执和读取资格更新，其他消息字段变化时保留已显示的附件和在途操作。
2. **工作组展开折叠**：展开时，Rust 在同一个已提交历史切面中，按调用或实体首次出现的顺序分页。SQLite 在固定区间里用已有调用、实体与事件索引排除已出现的成员，只返回本页和一个预读锚点。首次读取确定是否有缺少索引列的旧行，并将该判断写入受签名保护的续页游标。正常后续页跳过兼容检查。已由写入者打开的格式 27 数据库维护缺列行的稀疏索引。读取器不缓存全组成员。详情每批最多归并 8 个成员，数据库先按字节长度选取有界记录，再读取载荷。页大小包含包装和游标，续页从上一页实际交付的最后一个成员继续。跨组调用在同一切面内批量查询起始事件，并兼容旧导入缺少索引列的记录。历史分页、冷态摘要和已提交事件都使用同一规范键。无法解码的事件保留原定位，且不覆盖同一成员的有效状态。原生实时状态继续消费 Core 事实。现有正文引用照常通过 SQLite 正文分块读取。工具参数和结果由生产者与迁移流程按正文存储规则外置。遇到超限事件，详情查询仅去掉呈现契约未使用的扩展字段，继续用该事件的类型、状态和真实正文引用归并整个成员。Flutter、FRB 和 HTTP 共用成员页和续页游标。工具转发在同页具备完整关联证据时合并展示。

   单个工作组成员的投影超过分页预算时，页中保留该成员的类型、状态和可保留的真实正文引用，并在 `limitedMembers` 标明详情不完整。后续事件继续更新同一成员，分页游标继续交付之后的成员。

3. **单条独立降级**：未知工具契约回退内置 `generic@1` 适配器；未知事件 `kind`、未知 `payload_schema` 或损坏记录在单条原地转为 `Fallback` 卡片，绝不中断整页读取。
4. **复制按钮约定**：用户及上级智能体输入气泡外下方末端对齐显示复制图标；智能体输出中仅成功提交的原始报告正文在下方起始侧显示复制图标（涵盖内联正文与分段正文）；思考项无独立复制按钮。

## 26.5 Flyer Chat 增量接入与零整表重刷约束

Flutter 侧 `TimelineSessionOwner` 与 `TimelineMessageController` 仅维持一个串行队列，将后端 `TimelinePatch` 1:1 映射为 Flyer `InMemoryChatController` 操作：

| 后端 `TimelinePatch` | Flyer `ChatController` 操作 | 已有历史消息重建次数 |
| --- | --- | --- |
| `Reset` | `setMessages(mapped, animated: false)`（并更换 `Chat` widget key） | 仅切会话 / lag 重建时触发 |
| `PrependOlder` | `insertAllMessages(mapped, index: 0, animated: false)` | **0**（反向列表顶部天然锚定不跳动） |
| `Append` | `insertAllMessages(mapped, animated: false)` | **0**（尾部插入仅构建新增行） |
| `Update` | `updateMessage(oldMsg, newMsg)` | **0**（仅目标单行重建） |
| `Remove` | `removeMessage(oldMsg, animated: false)` | **0** |

为根除整表重建，前端必须同时满足以下结构性约束：
- 外层壳体（`StudioShell`、`AgentWorkspacePane`、`SessionHeader`）只通过窄字段 `.select(...)` 订阅低频 `SessionMeta`，严禁把流式 token、`LiveStatus` 或高频用量变化传经包含 `TimelineView` 的父子树；
- `TimelineView` 缓存稳定的 `Builders` 实例，行按消息 ID 标识。连接层以展示代次复用行的构建和资源读取回调，分页状态、临时发送回显或滚动模式变化时可复用未变化的行内容；
- 直接使用 `ChatAnimatedList(reversed: true, ...)`（ACP 会话继续沿用其既有 Flyer Chat 反向列表与内容投影）；用户上滑进入历史浏览模式时暂停应用新到的 `Append`，将其暂存在有界缓冲队列（上限 64 条）并点亮“回到最新”提示；回到底缘时若未溢出直接增量 `insertAllMessages` 补齐，溢出才调用 `reset_to_latest`；
- 时间线滚动条沿用 Flyer Chat 列表从 Flutter 滚动配置获得的桌面滚动条。用户滚动时显示滑块，停止后自动淡出，使用同一个列表滚动控制器。
- 保留全部内置工具适配器（`timeline/tools/items/` 独立实现 + `tool_item_registry.dart` 集中索引，含 `collaboration/` 下全部子智能体协作工具适配器，未知工具回退 `generic@1`，旧工具记录可用历史呈现或通用组件读取）、工作组成员统一注册分派（`timeline/work_group/` 独立实现 + `WorkGroupMemberRegistry` + `WorkGroupMemberView`，供实时状态栏与历史已封存工作组共用）、单条未知/损坏 `payload_json` 原地降级回退、待确认 Plan 摘要卡、交互表单/回执、发送临时回显结算（按 `input_id` 消费 `InputPresented`）、子智能体只读底栏、以及底部 `LiveStatusBar`（直连 `LiveStatusSnapshot`，包括模型重试断连倒计时，零触碰主时间线）。
