# 07 - 会话线程实时流

本文描述 Native 会话的历史与瞬态订阅、`ConversationFeed` 观察端口与产品主题传输边界。存储与执行边界见 [15](./15-session-storage.md)，时间线封组与状态机契约见 [26](./26-timeline-content.md)，客户端资源所有权见 [25](./25-frontend-state.md)，产品状态查询见 [18](./18-studio-state.md)。ACP 继续遵循 [28](./28-acp.md)，不套用 Native 协议。

## 7.1 两类独立观察

| 观察 | 内容 | 生命周期 |
| --- | --- | --- |
| 会话阅读流（`ConversationFeed`） | 主时间线增量补丁（`TimelinePatch`）、实时状态栏快照（`LiveStatusSnapshot`）、低频会话元数据（`SessionMetaSnapshot`）及按需大字段/工作组/历史页查询 | 由单一 `ConversationFeed` 打开和关闭 |
| 产品主题（Product Topics） | 目录、设置、账号、统计、更新器、MCP/LSP 等低频领域 | 由各领域 owner 的 typed topic 提供 |

Native 会话只使用上述单一 `ConversationFeed` 观察端口，不再拆分为互不协调的 `CurrentReader` 与 `HistoryReader` 双端口，也不在客户端同时开启多条观察流拼装时间线。

## 7.2 历史提交与瞬态快照

原生会话由 Owner 冻结一次模型进度，同时作为快照和实时增量的依据。每个观察版本只对应一个已发布视图。进度生产者之后的修改由下一次发布处理。工具进度按任务合并，已结束任务不会从延迟刷新中重新出现。

- **发布节奏**。首次内容、重试切换和执行边界立即发布。连续文本和推理按 24 ms 合并，连续工具进度按 50 ms 合并。共用最近的截止时间，后续变化不能推迟它。期间任意状态发布一并带走待发布变化并撤销截止时间。模型结算时接住最后的进度并终止该次流。截止时间约束调度意图，实际延迟还受命令批次和任务调度影响。
- **按需投影**。无实时订阅时仍维护快照和提交水位，跳过模型增量、工具展示事件与广播批次构造。重新观察时以此前发布的视图初始化增量跟踪器。计算增量、归属与字节预算在发布锁外完成。计算期间登记的订阅者获得旧基线和紧接着的增量，发布完成后登记的订阅者直接获得新基线。
- **交付与恢复**。共享总线的 `THREAD_LIVE_EVENTS` 广播只保留 128 帧，每帧按 16 KiB 保守核算。超限只发重建标记。订阅者先读登记时的基线，再通过 `LoopEventSubscription::next_update` 顺序接收 `Delta`。落后、序号缺口、超限或代次不符时原子重订，`Reset` 表示用新基线完整替换预览，空基线清空旧内容。关闭返回 `None`。
- **文本归属**。SDK 按轮次、渠道按前台执行筛选增量。文本身份包含尝试、重试代次和条目。工具调用提交与最后一段正文同批时，渠道清除该次预览并丢弃待刷新的旧正文。可靠答案仍经提交历史取得。

1. **对话事实**由驻留投影统一产生，以 `history_events.timeline_role`（`0=hidden`／`1=work`／`2=boundary`）分类。实时状态与后台写入器共享驻留投影准备的完成事件及正文引用。后台写入器将一个就绪队列前缀写入 Schema 29 历史库，在 SQLite 事务中分配序号并提交。事务成功后以 `watch<u64>` 发布最新提交水位。
2. **瞬态实时信号**包括流式文本、思考增量、工具进度、压缩以及连接恢复进度。`ThreadPresentationSource` 从执行所有者的权威快照切面（`OwnerPublication`）与已提交历史投影实时状态与低频会话元数据，不再经由 `MetaEventBus` 串行转发或常驻 16 ms 轮询定时器；流式文本仅在存在 dirty 内容时安排一次性 deadline 合并。

模型适配器在传输边界更新 `OwnerObservation` 唯一权威的 `ApiLiveCut`（含 `runtime_epoch`、`revision` 与 `Option<Arc<ApiLiveSample>>`，严格按 `(turn_id, request_id, transport_attempt)` 归属；结束、取消、绑定切换或非法样本置为 `None` 并递增 `revision`，旧尝试迟到回调不得复活已清除样本），仅在切面实际变更时于锁外通过共享 `pl-bus::Bus` 发送 `API_LIVE_CHANGED`（`Signal`），不再保留双源 `Latest` 缓存或无生产消费者的瞬态广播通道。不再为每个物化 Native 执行启动常驻订阅转发任务（`LiveForwarder`）：统计服务仅在目标 Agent 存在活跃观察者时按需登记 `API_LIVE_CHANGED` 信号、`mark_current()` 后拉取 `ApiLiveCut` 并比对 `(runtime_epoch, revision)`（以 `attachment_id` 隔离旧挂载迟到结果），在该 Agent 的快照内按同一 `(instance, run, transport_attempt)` 的两条有效累计观测差分计算实时速度。Live 只是当前前台执行的状态：不入账本、不累加到终态总量、不参与金额，也不读取数据库；遇到 `sample: None`、滞后或非法样本时同步清除本实例的差分基线并标记 `live_gap`（绝不污染累计完整度或写入 `statistics_admission_gaps`），后续两条有效同 attempt 观测重新计算。模型调用终态通过窄类型化 `ApiCallEventSink::try_admit_receipt` 与 `StatisticsFact` / `try_submit_fact` 进入调用库唯一 writer；受理失败显式返回错误并持久化有界准入缺口。GUI 与线程观察不再自行差分或累加速度。

主时间线从独立只读连接读取已提交历史。通知只携带最新提交序号，观察者用自己的游标按主键范围分批追平。

## 7.3 ConversationFeed 观察与按需查询

`ConversationFeed` 是 Native 会话面向 FRB 与纯 Dart 客户端的唯一观察端口，内部基于 `pl-observation` `ObservationGate` 直接拉取 `ThreadPresentationSource` 的 `watch` 最新切面与已提交历史页（无每阅读者 `mpsc` 转发队列与常驻 pump 任务）。每个可见会话仅建立一条连接：

- **初始化与订阅**：打开 `ConversationFeed` 时先登记运行所有者、提交水位与展示源信号，再从 SQLite 建立初始时间线切面并读取最新瞬态快照，随后输出 `ConversationEvent`：
  - `Timeline(TimelinePatch)`：`Reset`、`PrependOlder`、`Append`、`Update`、`Remove`，与 Flyer Chat 的 `ChatOperation` 1:1 对齐；
  - `LiveStatus(LiveStatusSnapshot)`：实时状态栏互斥状态机快照（仅在有 dirty 流式文本时按一次性 deadline 合并增量）；
  - `SessionMeta(SessionMetaSnapshot)`：低频元数据（用量、吞吐、待决交互摘要、Plan 头、工作流摘要、存储状态）；
  - `InputPresented { input_id, item_id }`：已入列主时间线的输入及其条目 ID，用于结算临时发送回显。
- **按需有界点查（复用同一句柄）**：
  - `load_older(cursor, page_size)`：向上翻页读取更早历史（读取初始 SQLite 切面），返回 `PrependOlder`；
  - `reset_to_latest(page_size)`：从历史浏览模式追平最新窗口（直接在 `ObservationGate` 读状态内重建切面，不再受限于转发队列满导致的 `Busy`）；
  - `load_work_group_members(after_seq, before_seq)`：读取同切面的小型成员头，必要时补充同调用的跨界起始头；
  - `read_body_window(body_ref, offset, max_bytes)`：按 64 KiB 窗口读取 `> 16 KiB` 大正文或二进制附件，正文引用必须属于当前历史与原事件，内部任务执行回执仅供运行时；
  - `read_session_detail(kind, offset, max_bytes)`：从 Feed 已应用的内存快照读取 Plan、待决交互、Todo、Workflow 或 Active Skills/MCP/LSP 的 JSON 字节窗口。窗口最多 64 KiB，按字节偏移读取。非 ASCII 字符可能跨窗，拼接时必须核对 `owner_epoch`、`revision`、偏移和总长度，再解码 UTF-8。超过末尾返回空窗口。

客户端消费速度低于写入速度时，提交通知仍保留最新序号。会话从冷态进入运行态后使用同一只读连接补读，SSH 等直接入库事件也经同一序号交付。遇到实际读库错误或提交序号缺口时，Feed 发出 `ResyncRequired`。

## 7.4 FRB 边界

FRB 暴露 `ConversationFeed` 的强类型 DTO。类型化工具条目同时可携带原有工具负载，供工具注册表选择对应的呈现格式。下表描述 `ConversationFeed` 自身的特殊协议，不定义普通观察的跨桥接口。

| 能力 | FRB 单句柄方法 |
| --- | --- |
| 打开并订阅事件流 | `open_conversation_feed` 及 `next_event` |
| 读取会话元数据 | `session_meta_snapshot` |
| 向上翻页 | `load_older` |
| 回到最新窗口 | `reset_to_latest` |
| 读取历史成员页 | `load_work_group_members` |
| 读取一个历史成员的详情 | `read_work_member_detail` |
| 读取事件正文目录 | `read_event_contents` |
| 读取大正文窗口 | `read_body_window` |
| 读取延迟详情字段 | `read_session_detail` |
| 请求关闭与汇合 | `request_close` / `close` |

工作组展开请求接受 `afterSeq`、`beforeSeq`、`cursor` 和 `limit`，默认返回 32 条成员摘要及可空的 `next`。摘要包含稳定成员身份、时间、状态和呈现所需的小字段。首次请求省略游标，续页复用原查询边界并提交 `next`。

单成员详情请求接受摘要中的 `reference` 和可选 `cursor`，在对应切面交付类型化详情、内容引用及可延迟展开的目录签名。有额外事件时用详情续页游标读取。直接事件详情也可交付同一种签名。通过 `read_event_contents` 提交签名 `catalog` 及可选续页游标，或提交最多八个逻辑键进行精确读取。精确读取按请求顺序返回存在的条目，使用原目录声明的可见范围。两种请求都返回正文引用，读取原字节继续使用同一 Feed 的正文窗口。关闭 Feed 后，原有游标和引用失效。

CLI（`anywk`）、机器人与内部运行导出使用同一套 SQLite 历史查询（`events_page`、`turns_page`、`read_body`）。

## 7.5 产品主题流、用量与关闭生命周期

产品观察流（项目、目录、设置、账号、ACP、MCP/LSP、模型统计、会话费用、Token 速度、更新器、持久化与队列、恢复、机器人、启动与关机进度）均已由各领域 Owner 原地提供基于运行时共享注入 `pl-bus::Bus`／`watch` 与 `pl-observation` 的受管观察源，不再经过集中式 `ProductEventBus` 主题广播或按领域自建私有 `Bus`。无关领域变更不得触发会话 `ConversationFeed` 重建。

普通观察（含 `AgentStatistics`、`TokenSpeed` 与 `RecoveryState`）统一通过单一跨桥入口 `open_observation` / `BridgeObservationHandle` 消费（不再保留独立 `open_agent_statistics_feed` 或 `BridgeAgentStatisticsFeed`）。`ConversationFeed`、历史与时间线读取以及全局统计冻结读取作用域 feed 继续保留其专属协议与确认规则。

会话元数据中的累计用量使用调用库已提交的按线程摘要。运行期间由统计所有者在同一读事务取得所属 Agent 的统计和该线程的累计摘要，冷打开直接查询摘要。实时用量和速度从同一发布切面映射。选模资格观察该线程保存的账号及模型，存储状态取所属 History 通道和执行状态。Current 保存、History 交接和终态回执沿执行快照、所属通道与原重试信号驱动。可靠所有者接续 Current 和 History 后即可处理交接。首帧展示就绪时才公开观察源。打开会话登记本运行代次的展示请求，展示失败时返回该次读取错误；重新打开可重试，可靠交接照常进行。完成交接后登记待发布的元数据，由展示路径构建。展示失败保留最后成功内容，统计读失败由统计所有者按目标作用域补读。Plan 只推送状态和修订信息，详情经 `read_session_detail` 读取。待决交互和侧栏所需的当前集合也随元数据提供，详情读取失败只影响对应面板。

打开、切换和关闭 `ConversationFeed` 只管理观察，不激活或停止执行。打开时先登记观察，再取得基线。没有运行所有者时，从只读保存状态取得暂停信息并读取历史；已有执行时只消费原观察所有者发布的当前状态。观察所有者先接住事件并准备历史来源与首份元数据，再发布可用观察源；准备期间的读取等待同一生命周期的完成、失败或取消，不另从执行句柄拼装一份修订含义不同的元数据。执行恢复边界见 [15](./15-session-storage.md#冷加载暂停与继续)。

冷打开与运行期间的初始化、分页、展开和正文查询使用同一个只读数据库来源。生命周期通知仅更新瞬态订阅与提交水位订阅。旧分页游标固定原历史上界，新的水位由各 Feed 从 SQLite 按序补读。写入快于消费时水位自动合并。只有读取失败或实际序号缺口才触发 `ResyncRequired`。

关闭 `ConversationFeed` 先同步调用 `request_close()` 封闭查询准入、撤销订阅与在途异步查询，再 `close()` 汇合等待所有在途任务退出并释放读取来源。失败保留原资源与重试责任，后台运行的业务 Thread 和共享 Store 的持久化写入器沿自身生命周期继续处理。

## 7.6 统计、账号、ACP 与目录观察边界

配置所有者提交后只通知对应设置或模型目录的修订。产品主题在实际有接收者读取时构造首帧和更新，FRB 按领域契约交付基线和更新。启动聚合和命令回执按各自合同显式读取相应快照。各执行所有者退出时仅调用 `Bus::retire` 退役自身 `ChannelKey` 代次，绝不关闭共享总线；运行时退出撤销产品观察流和配置类账号观察，最后由 `StudioRuntime` 组合根统一调用 `bus.close()` 关闭共享 `pl-bus::Bus`。

全局模型统计的桌面界面继续使用独立 typed feed 推送头部摘要与冻结读取作用域；按 Agent 的用量、实时速度、费用与调用历史统一经 `open_observation` 的 `AgentStatistics` 与 `TokenSpeed` 观察（共享同一个 `AgentStatisticsWatch` 与 `ObservationGate`），同 key 多观察者共享一条按需租约（见 [18.2.2](./18-studio-state.md#1822-统计观察与不可变读取) 与 [25.13](./25-frontend-state.md#2513-独立统计领域与呈现模块)）。账号配置、模型目录与 ACP 各自保持其领域所有权与独立观察边界（详见 [25](./25-frontend-state.md) 与 [28](./28-acp.md)）。可变目录查询沿用固定 query/window pull 与独立成员观察契约，详情见 [18.7.1](./18-studio-state.md#1871-可变目录的查询观察)。

全局统计 feed 在自身协议中管理有界在途帧、连续消费确认和关闭。Dart 接收端退出后，推送任务取消生产并请求关闭统计 feed。关闭回执等待已登记的任务和读取资源完成清理，并报告真实的清理失败。桌面统计页基线读取的生命周期见 [25.13](./25-frontend-state.md#2513-独立统计领域与呈现模块)。


### 领域发布与消费者

各领域观察均遵循“先登记唤醒/通道，再读权威基线”的顺序。有值增量通道使用有界广播，落后时返回 `Lagged` 并重同步该作用域；只需重读最新快照的观察使用合并唤醒的 `watch`，由对应所有者按需读取当前值。退出时释放原注册，同一作用域重新打开获得独立订阅身份。可靠完成事实继续从已持久化的历史按水位交付。

普通观察通道由 `pl-bus` 提供：有界广播直接使用 Tokio `broadcast<Arc<T>>`，最新值使用 `watch<Option<Arc<T>>>`，仅需唤醒的信号使用 `watch<()>`；`Bus::stats()` 提供零热路径开销的只读活跃家族/通道/接收端与关闭状态统计。键和值是消息值或不可变事实，不直接或间接强持总线、发布者、订阅、接收端、任务、执行或 IO 等业务资源，也不携带任意用户回调；不要求值实现 `Clone` 或序列化。通道不另外维护用于保活的值队列或后台回收任务。键的比较、复制和析构以及值的析构须遵守非阻塞、无重入和锁顺序约束。

登记、发布准入、单键退役（`Bus::retire`）和全局关闭在同一受保护边界裁决；没有订阅者时发布不创建登记。订阅不强持总线或发送端，也不复制接收身份。最后一个接收者离开后回收对应代次，旧代次不能删除重建后的登记。`Bus::retire(key)` 摘除目标 `ChannelKey` 当前代次并使该代次准入失效，在锁外发出退役通知并释放发送端，覆盖 `Broadcast`、`Latest`、`Signal` 三种策略：等待中与尚有未领取缓冲的旧订阅均立即判为 `Closed`，不影响共享总线上的其他键，且退役后重订可创建全新代次而无 ABA。显式全局关闭仅在组合根退出时执行，先封闭准入，尚未接纳的旧缓冲不再交付；已交付的值仍归调用者持有。受管观察须唤醒并汇合已准入读取，实际释放自己持有的接收端。发布成功只表示接纳，不证明消费者已经处理。

普通最新值观察的版本与快照取自同一个权威切面。同一 `ownerEpoch` 内修订号只向前，可以跳号；相同修订号不再交付。发现回退时，Rust 读取门控返回 `Protocol` 错误且保留上一接纳水位，SDK 跨桥接纳边界同样拒绝回退。新所有者的基线使用新代次，不能以旧代次内版本倒退表示重置。拥有独立语义的目录、会话与全局统计冻结读取协议仍按各自契约处理。

普通观察（含 `AgentStatistics` 与 `TokenSpeed`）的跨桥接口由 `code/anywork/rust/src/api/studio/observation/` 显式手写 `BridgeObservationRequest`／`BridgeObservationValue`／`BridgeObservationFrame` 与单一入口 `open_observation` + `BridgeObservationHandle`（`&self` 异步 `next`／`close`，复用 `ManagedResource`／`ScopeHandle`），不设同步跨桥关闭入口，也不维护自定义扫描/代码生成器，直接经官方 FRB 2.13（`cargo xtask generate-gui`）生成 Dart 绑定。Dart 侧通过 `ObservationClient` 同步封闭本地需求与代次，并立即启动唯一的原生异步关闭，等待原生关闭与旧读取真实退出；失败保留原句柄和错误，只重试该资源，不并行打开替代句柄，也不关闭业务所有者。会话费用观察改为基于调用账本的 `ledger_revision` 快照，不再返回旧 write-behind 切点字段。上文 `ConversationFeed` 及全局统计冻结读取 feed 继续遵守各自协议。

| 领域 | 生产者与权威切面 | 现有消费 |
| --- | --- | --- |
| 项目、会话、Agent 与待决交互 | 产品目录提交及交互所有者，按目录修订和所属会话身份 | 桌面目录查询与按范围观察 |
| 设置、模型目录、配置档案与工作模式 | 配置提交及各目录所有者，各自保存修订 | 桌面设置或账号观察，选模和会话入口 |
| ACP 认证、安装、本机检测 | 账号连接、安装与探测各自结算操作身份、连接代次及修订 | FRB 账号及配置场景 |
| MCP、LSP、技能 | 对应资源所有者，按 Host、工作区或会话作用域及该资源版本 | 桌面工具管理、编辑器和技能列表 |
| 全局模型性能 | `StatisticsService` 内采用不可变汇总与历史，独立统计流使用同一快照与自身确认水位 | FRB 统计页 |
| 会话费用 | 调用账本保存已提交的会话汇总，目录直接按会话身份核实归属。变化信号只唤醒目标会话的消费者，查询按会话主键读取 | FRB 当前会话费用 |
| Agent 用量与实时统计 | 同一统计服务按 `AgentKey` 读取已提交累计行（含字段级 `FieldCoverage`、`legacy_usage_carry` 与水位对齐的 `admission_gaps`）并附上最近终态及按需由 `API_LIVE_CHANGED` 唤醒拉取的 `ApiLiveCut`；与 `TokenSpeed` 共用同一个 `AgentStatisticsWatch` | FRB `open_observation` (`AgentStatistics` / `TokenSpeed`) 及调用记录分页查询 |
| 持久化与队列 | 目录写入器、Current／History 协调器和调用写入器提供各自进度。先登记实际写入来源，诊断读者取得各来源的同源值及版本 | 保存提示读取轻量健康，展开的诊断面板读取队列 |
| 恢复、更新与待决交互 | 观察按恢复修订、安装器展示修订或根会话身份读取当前值 | 桌面对应页面。可靠操作继续沿命令与历史入口结算 |
| 机器人及 ACP 操作 | 实例、连接、注册、操作终态保留有序主题和领域修订，只在需要值交付时构造事件 | 桌面和连接管理。命令回执仍由操作所有者确认 |
| 会话正文及可靠终态 | 原会话执行与持久化写入者，按提交水位及各自作用域观察 | `ConversationFeed` 及导出、历史读取 |

模型性能主题与统计流共享冻结事实和修订，各有自己的读取窗口和确认方式。根费用主题先注册目录、目标会话写入和共享写入健康信号，再读取当前值。FRB 字段 `rootThreadId` 仍承载会话身份。真实根线程只用于复用目录唤醒。一次提交按所有受影响的会话键通知在用租约。其他会话的金额或票据推进无需查询目标会话，队列出现或清除共享错误时仍唤醒实际订阅。每个句柄最多一个在途读取，信号可合并，读期间的变化留给后续读取。若读取消或失败，句柄保留待读义务。关闭唤醒等待中的调用，交付层等待已准入读取结束后释放登记。FRB 在交付边界包装观察帧，产品总线无需维护根费用的值集合或重放。传输遇到读取故障时，FRB 返回类型化错误。

智能体累计和会话费用在调用写入事务内更新各自的提交修订。智能体快照的 `committedRevision` 标识累计用量（按字段独立的 `FieldCoverage` / `CoverageReasons`）、`legacy_usage_carry` 历史结转、费用、最新终态与水位对齐的持久化 `admission_gaps` 所对应的数据库切面；实时信号滞后或 `sample: None` 只触发 `live_gap`/重置速度基线，绝不进入 `admission_gaps` 或污染累计完整度。连接内的 `revision` 还覆盖实时及健康变化。接纳票据只描述排队和处理进度。没有观察者时，写入器仍提交必要累计，统计服务仅保留待更新水位，无需读取展示数据或订阅 `API_LIVE_CHANGED`。

持久化、恢复、全局 LSP、技能、工作模式、更新器、MCP 配置目录、配置级智能体模板和根会话待决交互使用完整值替换。先登记 watch 或主题唤醒，再由实际读者生成首帧与更新。修订可以跳过中间展示状态，传输沿用相同的基线和类型化事件。会话级 MCP、LSP 的绑定和代次变化以及 ACP、机器人操作仍按原有有值通道交付。命令回执、安装结果、History flush 和退出汇合各有完成点。具体来源和通知范围见 [18.2.1](./18-studio-state.md#1821-按职责订阅)。
