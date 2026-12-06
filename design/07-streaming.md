# 07 - 会话线程实时流

本文描述 Native 会话的历史与瞬态订阅、`ConversationFeed` 观察端口与产品主题传输边界。存储与执行边界见 [15](./15-session-storage.md)，时间线封组与状态机契约见 [26](./26-timeline-content.md)，客户端资源所有权见 [25](./25-frontend-state.md)，产品状态查询见 [18](./18-studio-state.md)。ACP 继续遵循 [28](./28-acp.md)，不套用 Native 协议。

## 7.1 两类独立观察

| 观察 | 内容 | 生命周期 |
| --- | --- | --- |
| 会话阅读流（`ConversationFeed`） | 主时间线增量补丁（`TimelinePatch`）、实时状态栏快照（`LiveStatusSnapshot`）、低频会话元数据（`SessionMetaSnapshot`）及按需大字段/工作组/历史页查询 | 由单一 `ConversationFeed` 打开和关闭 |
| 产品主题（Product Topics） | 目录、设置、账号、统计、更新器、MCP/LSP 等低频领域 | 由各领域 owner 的 typed topic 提供 |

Native 会话只使用上述单一 `ConversationFeed` 观察端口，不再拆分为互不协调的 `CurrentReader` 与 `HistoryReader` 双端口，也不在客户端同时开启多条观察流拼装时间线。

## 7.2 历史提交与瞬态快照

原生会话主循环通过 `LoopEventBus` 发布瞬态信号，通过可靠保存通道交接对话事实。瞬态订阅原子取得运行代次与内存基线，广播追不上时重新订阅基线。可靠交接按提交顺序推进，不受瞬态广播缺口影响。

1. **对话事实**由驻留投影统一产生，以 `history_events.timeline_role`（`0=hidden`／`1=work`／`2=boundary`）分类。实时状态与后台写入器共享驻留投影准备的完成事件及正文引用。后台写入器将一个就绪队列前缀写入 Schema 27 历史库，在 SQLite 事务中分配序号并提交。事务成功后以 `watch<u64>` 发布最新提交水位。
2. **瞬态实时信号**包括流式文本、思考增量、工具进度、压缩以及连接恢复进度。状态机从内存投影取得轮次和条目变化，实时状态与低频会话元数据分别通过各自的 `watch` 发布最新快照。流式文本按 16 ms 节拍合并。

模型适配器在传输边界通过独立 `ApiTelemetryBus` 发布实时观测。该通道独享容量与序号。Studio 的统计适配器为每个物化 Native 执行拥有一个订阅转发任务：订阅先于任何模型调用建立、随执行实例结束，只把非终态用量样本转换为统计输入的 Live 事实，由唯一统计服务在该 Agent 的快照内按同一 `(instance, run, transport_attempt)` 的两条有效累计观测差分计算实时速度。Live 只是当前前台执行的状态：不入账本、不累加到终态总量、不参与金额，也不读取数据库；订阅 `Lagged` 时清除本实例的差分基线并标记 live gap，后续两条有效同 attempt 观测重新计算。模型调用终态通过绑定同一执行身份的 `ApiCallEventSink` 进入调用库唯一 writer。GUI 与线程观察不再自行差分或累加速度。

主时间线从独立只读连接读取已提交历史。通知只携带最新提交序号，观察者用自己的游标按主键范围分批追平。

## 7.3 ConversationFeed 观察与按需查询

`ConversationFeed` 是 Native 会话面向 FRB、HTTP 与纯 Dart 客户端的唯一观察端口。每个可见会话仅建立一条连接：

- **初始化与订阅**：打开 `ConversationFeed` 时订阅运行所有者的变化，从 SQLite 建立初始时间线切面，并读取已有瞬态快照，随后输出 `ConversationEvent`：
  - `Timeline(TimelinePatch)`：`Reset`、`PrependOlder`、`Append`、`Update`、`Remove`，与 Flyer Chat 的 `ChatOperation` 1:1 对齐；
  - `LiveStatus(LiveStatusSnapshot)`：实时状态栏互斥状态机快照（经过 16ms 节拍合并高频流式文本增量）；
  - `SessionMeta(SessionMetaSnapshot)`：低频元数据（用量、吞吐、待决交互摘要、Plan 头、工作流摘要、存储状态）；
  - `InputPresented { input_id, item_id }`：已入列主时间线的输入及其条目 ID，用于结算临时发送回显。
- **按需有界点查（复用同一句柄）**：
  - `load_older(cursor, page_size)`：向上翻页读取更早历史（读取初始 SQLite 切面），返回 `PrependOlder`；
  - `reset_to_latest(page_size)`：从历史浏览模式追平最新窗口；
  - `load_work_group_members(after_seq, before_seq)`：读取同切面的小型成员头，必要时补充同调用的跨界起始头；
  - `read_body_window(body_ref, offset, max_bytes)`：按 64 KiB 窗口读取 `> 16 KiB` 大正文或二进制附件，正文引用必须属于当前历史与原事件，内部任务执行回执仅供运行时；
  - `read_session_detail(kind, offset, max_bytes)`：从 Feed 已应用的内存快照读取 Plan、待决交互、Todo、Workflow 或 Active Skills/MCP/LSP 的 JSON 字节窗口。窗口最多 64 KiB，按字节偏移读取。非 ASCII 字符可能跨窗，拼接时必须核对 `owner_epoch`、`revision`、偏移和总长度，再解码 UTF-8。超过末尾返回空窗口。

客户端消费速度低于写入速度时，提交通知仍保留最新序号。会话从冷态进入运行态后使用同一只读连接补读，SSH 等直接入库事件也经同一序号交付。遇到实际读库错误或提交序号缺口时，Feed 发出 `ResyncRequired`。

## 7.4 HTTP 与 FRB 边界

HTTP Server 与 FRB 共用 `ConversationFeed` 和强类型 DTO。类型化工具条目同时可携带原有工具负载，供工具注册表选择对应的呈现格式。

| 能力 | FRB 单句柄方法 | HTTP 端点（相对于 `/api/v1/threads/{thread_id}/feed`） |
| --- | --- | --- |
| 打开并订阅事件流 | `open_conversation_feed` 及 `next_event` | `POST /open` + `GET /{feed_id}/events`（SSE `ConversationEvent`） |
| 读取会话元数据 | `session_meta_snapshot` | `GET /{feed_id}/meta` |
| 向上翻页 | `load_older` | `POST /{feed_id}/older` |
| 回到最新窗口 | `reset_to_latest` | `POST /{feed_id}/reset` |
| 读取历史成员页 | `load_work_group_members` | `POST /{feed_id}/work-group` |
| 读取一个历史成员的详情 | `read_work_member_detail` | `POST /{feed_id}/work-member` |
| 读取事件正文目录 | `read_event_contents` | `POST /{feed_id}/event-contents` |
| 读取大正文窗口 | `read_body_window` | `POST /{feed_id}/body` |
| 读取延迟详情字段 | `read_session_detail` | `POST /detail` |
| 请求关闭与汇合 | `request_close` / `close` | `POST /{feed_id}/close` |

工作组展开请求接受 `afterSeq`、`beforeSeq`、`cursor` 和 `limit`，默认返回 32 条成员摘要及可空的 `next`。摘要包含稳定成员身份、时间、状态和呈现所需的小字段。首次请求省略游标，续页复用原查询边界并提交 `next`。

单成员详情请求接受摘要中的 `reference` 和可选 `cursor`，在对应切面交付类型化详情、内容引用及可延迟展开的目录签名。有额外事件时用详情续页游标读取。直接事件详情也可交付同一种签名。通过 `event-contents` 提交签名 `catalog` 及可选续页游标，或提交最多八个逻辑键进行精确读取。精确读取按请求顺序返回存在的条目，使用原目录声明的可见范围。两种请求都返回正文引用，读取原字节继续使用同一 Feed 的正文窗口。关闭 Feed 后，原有游标和引用失效。

CLI（`anywk`）、机器人与内部运行导出使用同一套 SQLite 历史查询（`events_page`、`turns_page`、`read_body`）。

## 7.5 产品主题流、用量与关闭生命周期

产品主题流（项目、目录、设置、账号、ACP、MCP/LSP、模型统计、更新器、启动与关机进度）沿用各自 typed topic 与既有 pull/feed 机制。无关领域变更不得触发会话 `ConversationFeed` 重建。

会话元数据中的累计用量使用调用库已提交的按线程摘要。运行期间由统计所有者在同一读事务取得所属 Agent 的统计和该线程的累计摘要，冷打开直接查询摘要。实时用量和速度从同一发布切面映射。选模资格观察该线程保存的账号及模型，存储状态取所属 History 通道和执行状态。Current 保存、History 交接和终态回执沿执行快照、所属通道与原重试信号驱动。可靠所有者接续 Current 和 History 后即可处理交接。首帧展示就绪时才公开观察源。打开会话登记本运行代次的展示请求，展示失败时返回该次读取错误；重新打开可重试，可靠交接照常进行。完成交接后登记待发布的元数据，由展示路径构建。展示失败保留最后成功内容，统计读失败由统计所有者按目标作用域补读。Plan 只推送状态和修订信息，详情经 `read_session_detail` 读取。待决交互和侧栏所需的当前集合也随元数据提供，详情读取失败只影响对应面板。

打开、切换和关闭 `ConversationFeed` 只管理观察，不激活或停止执行。打开时先登记观察，再取得基线。没有运行所有者时，从只读保存状态取得暂停信息并读取历史；已有执行时只消费原观察所有者发布的当前状态。观察所有者先接住事件并准备历史来源与首份元数据，再发布可用观察源；准备期间的读取等待同一生命周期的完成、失败或取消，不另从执行句柄拼装一份修订含义不同的元数据。执行恢复边界见 [15](./15-session-storage.md#冷加载暂停与继续)。

冷打开与运行期间的初始化、分页、展开和正文查询使用同一个只读数据库来源。生命周期通知仅更新瞬态订阅与提交水位订阅。旧分页游标固定原历史上界，新的水位由各 Feed 从 SQLite 按序补读。写入快于消费时水位自动合并。只有读取失败或实际序号缺口才触发 `ResyncRequired`。

关闭 `ConversationFeed` 先同步调用 `request_close()` 封闭查询准入、撤销订阅与在途异步查询，再 `close()` 汇合等待所有在途任务退出并释放读取来源。失败保留原资源与重试责任，后台运行的业务 Thread 和共享 Store 的持久化写入器沿自身生命周期继续处理。

## 7.6 统计、账号、ACP 与目录观察边界

配置所有者提交后只通知对应设置或模型目录的修订。产品主题在实际有接收者读取时构造首帧和更新，HTTP 与 FRB 继续使用同一类基线、事件载荷及重连规则。启动聚合和命令回执按各自合同显式读取相应快照。运行时退出同时撤销两种产品主题和配置类账号观察。

全局模型统计的桌面界面继续使用独立 typed feed 推送头部摘要与传输状态；按 Agent 的用量、实时速度、费用与调用历史经独立于 `ConversationFeed` 的 Agent 统计读模型消费，同 key 多观察者共享一条按需读 feed（见 [18.2.2](./18-studio-state.md#1822-统计观察与不可变读取) 与 [25.13](./25-frontend-state.md#2513-独立统计领域与呈现模块)）。账号配置、模型目录与 ACP 各自保持其领域所有权与独立观察边界（详见 [25](./25-frontend-state.md) 与 [28](./28-acp.md)）。可变目录查询沿用固定 query/window pull 与独立成员观察契约，详情见 [18.7.1](./18-studio-state.md#1871-可变目录的查询观察)。

统计 feed 在自身协议中管理有界在途帧、连续消费确认和关闭。Dart 接收端退出后，推送任务取消生产并请求关闭统计 feed。关闭回执等待已登记的任务和读取资源完成清理，并报告真实的清理失败。桌面统计页基线读取的生命周期见 [25.13](./25-frontend-state.md#2513-独立统计领域与呈现模块)。


### 领域发布与消费者

产品主题先注册再读权威基线，帧按主题传输。每条有值通道最多保留 256 帧，落后时返回 `Lagged` 并重读该主题。只需重读的观察使用合并唤醒的 `watch`，由对应所有者提供当前值。退出时释放原注册，同一主题重新打开获得独立订阅身份。可靠完成事实继续从已持久化的历史按水位交付。

| 领域 | 生产者与权威切面 | 现有消费 |
| --- | --- | --- |
| 项目、会话、Agent 与待决交互 | 产品目录提交及交互所有者，按目录修订和所属会话身份 | HTTP 主题，桌面目录查询与按范围观察 |
| 设置、模型目录、配置档案与工作模式 | 配置提交及各目录所有者，各自保存修订 | HTTP 与桌面设置或账号观察，选模和会话入口 |
| ACP 认证、安装、本机检测 | 账号连接、安装与探测各自结算操作身份、连接代次及修订 | HTTP、FRB 账号及配置场景 |
| MCP、LSP、技能 | 对应资源所有者，按 Host、工作区或会话作用域及该资源版本 | HTTP 与桌面工具管理、编辑器和技能列表 |
| 全局模型性能 | `StatisticsService` 内采用不可变汇总与历史，独立统计流使用同一快照与自身确认水位 | HTTP 模型性能主题和 FRB 统计页 |
| 会话费用 | 调用账本保存已提交的会话汇总，目录直接按会话身份核实归属。变化信号只唤醒目标会话的消费者，查询按会话主键读取 | HTTP 会话费用主题、兼容全量状态查询、FRB 当前会话费用 |
| Agent 用量与实时统计 | 同一统计服务按 `AgentKey` 读取已提交累计行并附上最近终态与实时状态，单独管理订阅、删除和运行代次 | HTTP、FRB 的 Agent 用量、速度及调用记录 |
| 持久化、队列、恢复、更新与机器人 | 协调器及各领域所有者的正式快照，发布实际队列、诊断、状态或配置变化 | HTTP 与桌面对应观察 |
| 会话正文及可靠终态 | 原会话执行与持久化写入者，按提交水位及各自作用域观察 | `ConversationFeed` 及导出、历史读取 |

模型性能主题与统计流共享冻结事实和修订，各有自己的读取窗口和确认方式。根费用主题先注册目录、目标会话写入和共享写入健康信号，再读取当前值。历史 HTTP 与桥接字段 `rootThreadId` 承载会话身份。真实根线程只用于复用目录唤醒。一次提交按所有受影响的会话键通知在用租约。其他会话的金额或票据推进无需查询目标会话，队列出现或清除共享错误时仍唤醒实际订阅。每个句柄最多一个在途读取，信号可合并，读期间的变化留给后续读取。若读取消或失败，句柄保留待读义务。关闭唤醒等待中的调用，交付层等待已准入读取结束后释放登记。HTTP 和 FRB 在交付边界包装现有主题帧，产品总线无需维护根费用的值集合或重放。传输遇到读取故障时，FRB 返回类型化错误，SSE 发出带基线地址的 `stale` 帧后结束。

智能体累计和会话费用在调用写入事务内更新各自的提交修订。智能体快照的 `committedRevision` 标识累计用量、费用、最新终态所对应的数据库切面。连接内的 `revision` 还覆盖实时及健康变化。接纳票据只描述排队和处理进度。没有观察者时，写入器仍提交必要累计，统计服务仅保留待更新水位，无需读取展示数据。
