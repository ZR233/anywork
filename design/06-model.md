# 06 - 模型层

本文是厂商协议适配、账号模型目录、传输层（transport）、流式事件归一化、模型可调参数与调用计量的唯一权威源；账号、模板与持久化配置迁移见 [20](./20-config.md)。账号是具备稳定身份标识的接入实例，不等同于模型厂商或底层线协议（wire API）。

## 6.1 职责与边界

### 核心定位与职责域

`pl-model` 是模型目录、账号端点（endpoint）与模型协议适配层，负责将核心层的统一完成请求转换为具体的厂商 API 请求，并将流式响应归一化为厂商无关的模型事件与完成回执。Studio 显式构造模型适配器并注入 `any-agent` 的模型会话契约；`any-agent` 不代理账号或模型配置。`pl-model` 不维护产品层的智能体或会话历史、不解析命令行参数、也不决策产品工作流阶段；它仅维护与单个会话线程（`Thread`）同生命周期的模型会话（包含物理连接、脱敏请求指纹与 Responses 协议续接状态）。`pl-model` 可直接消费上层已解析的自定义模型列表，自身不直接读取本地配置文件。

内部职责划分为五个稳定领域：
1. **模型定义与内置目录**：描述模型元数据、能力矩阵与可调参数声明。
2. **账号、账号模板及路由配置**：管理接入实例与模板默认值。
3. **厂商协议与已解析端点**：封装协议方言、鉴权与网络传输参数。
4. **厂商无关的规范完成接口（Canonical Completion）**：统一请求、流式事件与完成响应。
5. **单模型运行时（`ModelRuntime`）**：绑定一个已解析的账号模型：模型绑定描述线协议、连接策略、请求与媒体编码、参数映射及计价规则；已解析路由将这些绑定材料与稳定的账号身份组合。序列化时可组合上述值对象，但禁止将裸模型名称直接当作账号或厂商身份。

### 内置型号退役与历史身份

内置目录只保留当前可推荐使用的型号。官网明确标记 deprecated／retired，或已公布退役日期的型号，从内置定义及推荐引用中清退；保留精确型号、官方来源与日期作为变更依据。仅有后继型号、未找到报价或在已查页面中未见退役公告，均不能据此推断退役或保证仍在服务。

清退内置型号不等于移除供应商协议支持，也不删除用户自定义模型、账号路由、历史会话或账单快照。已有路由保留原始型号身份，不静默替换为后继型号；无法解析为当前可用模型时，沿统一的型号不可用状态明确呈现。历史读取使用原快照，不依赖当前目录恢复被移除型号的定义或重算价格。

### 流式归一化与历史推理回放

智谱 Responses 可能把字符串数组编码为 JSON 字符串。适配器依据本次实际发送的工具参数声明，只规范化明确声明为字符串数组的字段。重复参数键和无法按数组解析的值交回常规参数处理。流结束回放与流中完成事件使用相同规则。

- **统一流式事件**：OpenAI Responses WebSocket、Responses HTTP/SSE、OpenAI Chat Completions、DeepSeek 及智谱/GLM 等兼容接口，在进入唯一累积器（accumulator）前必须先归一化为统一的规范事件：响应开始及 ID、正文增量、思考内容、推理概要（reasoning summary）、工具参数增量、工具就绪/完成、用量报告以及完成/失败终态。`any-agent`、Studio 时间线与外部集成方均不解析厂商原始 JSON。
- **单点类型化归一化**：同一协议族的用量字段别名、缓存明细、推理明细与工具身份只能由共享的类型化归一化器（normalizer）解析一次；SSE、WebSocket 与非流式测试解析器仅负责提取各自的外层传输信封（envelope），不得各自维护字段优先级或回退逻辑——相同的用量或工具报文无论经由哪种传输通道进入，都必须产出完全一致的规范用量与工具身份。底层事件流、解码器与累积器仅服务于单模型运行时及只读诊断投影，不作为宿主公共 API；外部宿主通过运行时的路由构造入口获取模型绑定或辅助请求客户端，执行器接收已构造的运行时及冻结的推理参数。
- **Responses 正文开始边界**：原生可见协议按官方 [`response.content_part.added`](https://developers.openai.com/api/reference/resources/responses/streaming-events#response.content_part.added) 的真实 `output_text` part 建立规范正文开始；即使 `text` 为空且尚无 delta，也立即沿既有 item 身份、频道及 `content_index` 发出原 `BlockOpened`，进入原可靠 start 接纳链，不等 item done 才补开始。SSE 与 WebSocket 复用同一解码器；同一未闭合 part 的重复 added、后续 delta 和 done 沿原身份归并，不重复开始、复制正文或伪造空 delta。message added 本身不证明存在正文 part，refusal／reasoning part 也不冒充正文；缺失或非法的已知正文 part 结构、身份或索引按原 `invalid_response` 路径失败，已接纳内容仍保留。完成事实继续由原终态路径交付，空正文不产生可见空卡，零字符结构开始不构成首内容延迟或吞吐内容样本。
- **历史推理字段出站规则**：历史推理文本的出站字段严格遵循目标模型的能力声明，分别映射至 `reasoning_content` 或 `reasoning`；目标模型未声明交错推理（interleaved reasoning）能力时不发送额外推理字段。结构化的 `reasoning_details` 严禁从纯文本伪造，若缺少原始结构数据则在请求准备阶段明确拒绝，内部已保存的响应材料不会因此丢失。
- **会话请求诊断**：每个模型会话独立维护请求诊断状态，记录实际规范请求的指令、工具和上下文散列值及其变化原因。诊断世代（generation）递增不会触发厂商提示缓存键轮换；缺乏诊断数据的历史旧回执保持为未知状态。

独立模型成员的权威结束必须先经唯一累积器的身份、内容冲突、输出与 replay 预算校验，再交付给 Core 的可靠完成端口；实时 progress 可合并更新，不是该端口。不能把仅为通道切换产生的 block 关闭当作成员结束，也不能在校验之前发布不可撤销事实。可靠结束、未提供结束的协议边界以及与最终调用回执的幂等交接统一见 [26 §26.1](./26-timeline-content.md#261-架构全景与职责边界)。

可靠完成端口与进度预留共用 `row_parts()` 判断展示身份。没有公开片段的推理项仍参与校验，保留在调用回执与原生回放中，不单独登记完成成员或写入成员历史。带索引但文本为空的推理片段和空消息仍交付完成成员。

### 工具调用身份

工具结果使用 [09](./09-tool-runtime.md#91-工具身份所有权与历史落盘栅栏) 的同一作者结果。普通 Responses、Chat Completions 与 Gemini 调用读取 `content`；托管程序调用读取配对工具记录中的 `tool_data`。明确的媒体类别才进入媒体解码与资源验证，普通 Opaque 不能因内容恰好可解析就成为附件。历史缺少程序值时不从正文补造。

Responses 托管调用需要对象载体，使用 `{"data": <作者值>}` 并配套输出声明；调用未提供值或旧历史未记录值时，使用声明中的 `tool_data_unavailable` 错误分支，保留公开诊断。作者 schema 作为独立的 JSON Schema 2020-12 资源嵌入，局部引用仍指向作者根；不兼容方言、缺失引用基准或冲突资源身份在请求准备时失败，不能用任意对象声明掩盖差异。未声明程序返回 schema 的工具不虚报托管调用资格。

完成模块内部的流状态机负责生成稳定的工具调用身份。工具调用一经解码即具备必填的双重标识（条目标识 `item_id` 与调用标识 `call_id`）：
- **Responses 协议**：直接使用事件携带的 `item_id` 与 `call_id`，两者同时缺失视为协议错误。由于 Responses 可能先下发仅含上游 `item_id` 的 `output_item.added` 事件，在后续增量或完成事件中才补齐独立的 `call_id`，因此同一工具调用一旦通过任一非空标识进入累积器，后续迟到的元数据必须原地升级该累积器并归并至同一未闭合的工具调用中，严禁拆分为第二个工具调用或第二个模型成员。
- **Chat Completions 协议**：按工具调用分块中的数字索引识别并重组同一响应的调用；下发给执行器与后续模型回放都按数字索引顺序。上游工具项 ID 作为 `item_id`，并令 `call_id = item_id`。系统不存在可选的 `call_id` 或将两个标识互作回退的归一化路径。
- **Gemini GenerateContent 协议**：完整 `functionCall` 按原始 `parts` 的出现顺序归一化为参数完成与调用就绪事实，不能等响应结束后从无序集合恢复调用顺序。上游 `functionCall.id` 可选；缺省或空串不构成可用的上游身份，内部仍须有稳定的调用标识。解码、回放校验和工具结果投影使用相同的身份规则；出站 `functionResponse.id` 由对应原始调用决定，不通过内部标识的字符串前缀推断。
- **观察锚点**：模型成员与 Current 中的工具输入保留最早稳定的上游条目标识及实际接纳的身份升级；原始 `item_id` 与 `call_id` 继续进入回执，用于协议回放和工具结果匹配。

上述是 provider 或单次流内部的身份规则；传给 Core 的调用身份还必须限定在其 attempt 内。模型层保存内部身份与原始 `item_id`、`call_id` 的映射，以内部身份关联 Current 上下文和工具结果，出站 Responses、Chat 等协议仍使用各自要求的原始身份。不同 attempt 的同名 provider 调用不能冲突，也不得改写原生 replay、签名或未知字段。完整 Current、effect original cut 与 schema 25 History 的边界见 [15](./15-session-storage.md#native-current-与历史解耦的目标合同)。

Gemini 的一个模型响应构成一个工具调用批次。工具可并行执行、逆序完成，但提交给模型时，全部结果须按原调用顺序放入紧随其后的一个 `user` Content，并保持名称及可用上游 ID 对应；同名、无 ID 调用仍按原位置配对。下一步依赖工具结果的调用由下一次模型生成决定，各步的原始模型 Parts 分别完整回放，包括首调用签名、空文本尾部签名及未知字段，不能从显示文本重建或合并带签名的 Part。调用就绪不替代整次生成成功，失败、取消或缺失成功终态的响应不进入成功工具派发路径。

Gemini 的 `FINISH_REASON_UNSPECIFIED` 与缺省的 `finishReason` 一样表示生成尚未结束。若 HTTP 正文随后读取失败，保留原始传输失败；若流正常关闭但缺少完成帧，按流提前结束处理。两种情况都受共享重试预算与副作用保护约束，失败尝试已收到的用量单独保存。结束原因见 [GenerateContent 响应](https://aistudio.google.com/api-reference/generate-content#Resource:Candidate)。

`ESCALATION` 表示请求被升级过滤规则拦截，`MISSING_THOUGHT_SIGNATURE` 表示工具历史缺少请求所需的签名，`PUP_LIMITED_DISABLED` 表示账号受供应商政策限制。这三种结束原因分别归为内容拦截、无效请求与授权失败。失败保留原始结束原因和经过脱敏的 `finishMessage`。

开启 `includeThoughts` 后，Gemini 返回的 `thought: true` 文本以思考摘要呈现。连续摘要分片归入同一展示项，切换到回答或工具调用时结束该项。原始 Parts 仍用于请求回放，思考词元由供应商的 `thoughtsTokenCount` 计算。见 [Gemini 思考摘要](https://aistudio.google.com/docs/thinking?generate-content=true#summaries)。

当前 Gemini 适配仅接收完整工具参数。普通 SSE 分块与 Vertex 可选的 `streamFunctionCallArguments` 是不同能力；未实现参数增量组装时，开启该模式的请求及带实际 `partialArgs`／参数续片控制的响应必须明确拒绝，不得将缺少完整参数的首片解释为可执行的空参数调用。完整 `args` 对象可携带空 `partialArgs` 或 `willContinue: false` 这些中性值；缺少完整对象时不能以中性控制值冒充完整调用。公开请求构造与历史回放同样遵循调用批次、身份唯一性和完整参数约束。规则依据对应 API 的 [GenerateContent 函数调用](https://aistudio.google.com/docs/function-calling?generate-content=true)、[thought signatures](https://aistudio.google.com/docs/thought-signatures?generate-content=true) 与 [Vertex 函数调用](https://docs.cloud.google.com/gemini-enterprise-agent-platform/models/tools/function-calling)；Interactions API 的结果映射和 SDK 的自动执行策略不改变本契约。

Gemini 的自动工具选择映射为官方 `VALIDATED` 模式：模型仍可选择自然语言或工具调用，服务端同时约束参数结构；强制调用与禁止调用分别映射为 `ANY`、`NONE`。使用完整 `parametersJsonSchema`，不将 JSON Schema 原样发送到旧 `parameters` 的受限 Schema 接口。仅由封闭对象分支组成且没有根参数表的顶层 `oneOf`／`anyOf`，在出站副本的根 `properties` 中用空 schema 声明各参数名，并补齐共同必填项；实际类型、说明、分支必填项、额外字段限制和引用仍留在原分支，避免重复发送和改变引用作用域。不删除联合校验、不将不同操作的字段全部设为必填，也不改写作者声明。无法保持语义的无根字段联合明确报错。契约见 [FunctionDeclaration](https://googleapis.github.io/js-genai/release_docs/interfaces/types.FunctionDeclaration.html) 与 [函数调用模式](https://aistudio.google.com/docs/function-calling?generate-content=true#function_calling_modes)。

Gemini 工具参数在流解码、公开回放和出站请求中均须为 JSON 对象；不能将非法原文包装成 `raw` 或 `input` 后继续发送。通用历史用 `call_id` 配对原生函数调用和结果，内部 `item_id` 不冒充上游调用 ID；原始 Gemini 回放继续按实际可选 ID 投影。响应仅支持一个索引为零的候选，异常角色、字段结构、同批重复调用 ID、生成媒体和服务端工具 Parts 明确失败，不能静默跳过后提交空答案；同一帧已收到的用量仍保留。

当前 Gemini 是单次输出上限 65,536 的流式绑定，尚未实现 `CONTINUATION` 的原始请求冻结及多跳续接；不接收超出此上限的配置或外部注入的续接令牌，也不把 `CONTINUATION` 视为 `STOP` 或重新生成异常。普通采样选项、结构化输出约束等原生配置仍按当前 API 发送；系统指令的 camelCase／snake_case 拼写都不能绕过统一 `SystemPrompt` 入口。内置 Gemini 4 不声明上游已忽略的温度能力。目录的 `supportedGenerationMethods` 只用于识别生成方法，不能据此覆盖已核实的媒体限制或凭空声明未知模型的图像／文件能力。

精确选择后交给模型的 Lua 工具输入与输出 schema 也复用模型层的同一精简投影，删除嵌套生成器元数据和未引用定义，保留参数说明、约束、引用以及 `enum`／`const` 中的原始数据；不另写递归过滤器，不修改作者声明或工具的真实默认行为。

普通自动轮次中，收到追加消息可取消正在执行的单次模型请求。传输层在等待连接、读取响应流和重试退避时监听请求取消令牌，在本地结束等待并释放旧流。已发出的请求仍可能在服务端产生用量。可靠成员及实际回执按原路径结算，外层循环不丢弃整个调用任务。详见 [核心契约](./16-core-contracts.md)。

模型生产者拥有完整流合并事实和不透明保存格式：保留已接受的正文、推理、成员关系和阶段、部分工具输入原文、完整调用、原生 replay、已观察用量和来源。部分参数是不可执行的字符串，不解析补全为工具调用。捕获与生产者退出交接遵循 [15](./15-session-storage.md#捕获保存与关闭)；它们不提供跨进程续接，旧流只供暂停展示，新请求使用新的物理会话和累积器。用户继续后采用当前确认的模型和工具配置，通过普通准备流程检查原生上下文的来源隔离及兼容族；必要原生材料不兼容时保留原件并在发送前报错，普通请求也遵循相同规则。

保存的旧流观察仅在会话恢复或导入的正式维护边界转换，普通流观察解码器只接受当前格式。转换保留正文、部分工具输入和已观察计数；旧格式由完成状态推断的终态用量不能升级为已确认事实，也不能据此补造结算。转换在完整候选上完成，任何失败保留原件；暂停展示不授予续接、工具执行或新增计量资格。

## 6.2 依赖与公开 API

`pl-model` 的供应商会话与 `any-agent` 的执行所有者共用 `pl-model-types` 的模型请求、状态、展示身份和观察端口。执行所有者注入预算和观察能力，模型协议栈无需依赖执行循环。账号、目录、路由与厂商协议由各自模型域定义。Studio 产品 DTO 由 `pl-studio-runtime` 定义，共享基础原语由 `pl-protocol` 定义。厂商协议适配层内部可使用 `reqwest`、`tokio-tungstenite` 与 `serde` 处理底层网络传输、类型化协议请求及流事件解析，这些传输实现隐藏在模型会话端口之后。

公开 API 按五个稳定领域模块组织：`completion`、`config`、`model`、`protocol`、`runtime`。认证协议和身份类型由独立的 `pl-model-auth::chatgpt` 提供。消费方统一通过领域模块前缀访问类型；crate 根模块仅重导出基础错误类型与 `Result`，确保同一公开接口仅有一条规范导入路径。各领域模块精确重导出其公共签名中直接引用的 `pl-protocol` 类型，使消费方仅依赖 `pl-model` 即可完整命名公开签名，同时禁止与公共签名无关的成套镜像转发。

工具作者声明来自 `pl-agent-tool`，唯一模型投影为 `completion::tool_definition_to_spec`：完整 `ToolDefinition` 与宿主显式的 `ToolCallPolicy` 转成现有 `ToolSpec`，再经原运行时声明编码进入 core。`ToolSpec` 是模型投影 DTO，保留 Function、Custom、programmatic 与 provider-hosted 线协议形状，不再承担另一套作者构造入口。`DirectOnly` 保持空 `allowed_callers`；`DirectAndProgrammatic` 只有在作者提供真实输出 schema 时才声明 Direct 与 Programmatic 两类 caller，缺声明时不授予托管程序调用资格，也不补开放对象 schema。两种策略对 Function 与 Custom 一致，不授予执行权限；托管工具不经过作者投影，也不生成本地占位执行器。

Responses Function 声明显式发送 `strict: false`，保留可选参数与角色分支约束，避免服务端自动严格化改变参数语义；HTTP 与 WebSocket 使用同一编码。作者 schema 与 Grammar 字节保持完整；供应商所需的根标题/方言修剪、对象联合投影及 strict 限制只作用于实际请求，不改写冻结声明或统一强制拒绝额外字段。模型继续拥有 Custom 原生/Function 回退与原始参数恢复。`pl.model.tool-spec` 沿用声明编码；工具结果与历史的存储迁移遵循 [17](./17-studio-storage.md)，不通过重放当前工具补历史字段。

所有厂商的出站工具输入声明共用精简投影，ChatGPT 会话路由也复用同一规则：只保留参数形状、说明、引用与必要约束，删除生成器标题、方言声明、默认值、示例与内部扩展字段，并裁掉未引用的本地定义。闭合对象联合的分支引用父级公共参数定义，只发送允许的参数名、不同限制与额外必填项；禁止的参数从可用参数表移除，仍由分支对象闭合拒绝，不再重复整份参数 schema 或发送布尔属性 schema。其他布尔 schema 在必要处转为对象形式。枚举/常量中的 JSON 实例不递归当成 schema 改写。完整作者声明、冻结上下文与宿主 Profile / 权限校验保持原状；Custom/Grammar 原生表示及必要的 Function 回退沿用原协议适配。子智能体创建的内部 metadata 不进入模型参数声明。仅允许直接调用的工具声明不携带输出 schema；允许托管编程式调用的声明可同时供普通调用使用，其输出载体遵循下文契约。此设计对照本地 Codex 的独立 API 工具表示与 schema 清理边界；xAI 对布尔属性 schema 的拒绝见 [JSON Schema support](https://docs.x.ai/developers/model-capabilities/text/structured-outputs#json-schema-support)。

Responses 的工具输出声明与实际载体必须一致。按配对调用的真实 caller 选择结果：普通调用使用保存的作者 `content`，托管编程式调用使用保存的真实 `data`，明确编码为 `{"data": authorValue}`；工具具备托管资格不能把普通调用改为返回程序值。作者 schema 描述该 `data` 的实际类型，协议外层同时声明缺值分支 `{"error":{"code":"tool_data_unavailable","message":...}}`；没有程序值的调用或历史记录走此分支，不反解正文补值。作者输出 schema 以 draft 2020-12 独立资源嵌入，保留局部引用、递归根和合法绝对资源身份；嵌套资源按实际基准 URI 解析后检查身份冲突，不能改成任意对象。历史回放仍按保存的真实 caller 选择内容或程序值，当前目录资格变化不改变作者语义，不改写历史正文，也不重复执行工具。

同一 Function 声明可以允许普通与托管调用，并带有 `output_schema`。[Responses 官方契约](https://developers.openai.com/api/reference/resources/responses/methods/create)规定，这个 schema 只描述字符串输出中编码的 JSON，不描述内容数组。该情况下普通调用使用 `input_text` 等合法内容数组保留作者内容，托管调用使用声明一致的 JSON 字符串；不能把普通正文直接当作符合 schema 的字符串，也不能按 caller 豁免字符串校验。协议编码不从正文推导程序值，媒体仍沿类型化内容及来源关联交付。本地协议替身保留非法 JSON 字符串拒绝，并覆盖内容数组及同一声明的两类调用；替身通过不等于真实供应商已接受。

## 6.3 模型能力矩阵

模型能力声明统一采用结构化的 `capabilities` 对象，不使用位标志（bitflag）或扁平的输入模态列表：

- **基础能力**：流式输出（`streaming`）、采样温度控制（`temperature`）、推理思考（`reasoning`）、联网搜索（`web_search`）。
- **输入与输出模态**：`input` 与 `output` 集合，取值为 `text`、`image`、`audio`、`video`、`pdf`。
- **工具调用能力**：函数调用（`function_calling`）、并行工具调用（`supports_parallel_tool_calls`）、自定义工具（`custom_tools`）、自由格式工具（`freeform_tools`）、编程式工具调用（`programmatic_tool_calling`）。
- **交错推理字段**：`interleaved.field`，当前支持 `reasoning`、`reasoning_content`、`reasoning_details`。

Studio 读取能力矩阵用于会话装配校验与界面展示：图片输入要求目标模型声明 `image` 输入能力，工具调用需匹配工具能力，推理强度配置需匹配 `reasoning` 能力；厂商私有差异归对应协议 crate，`any-agent` 消费统一的模型契约。

两项外部服务能力与模型自身能力严格解耦：
- **提示词缓存（Prompt Cache）**：不由 `model_id` 隐式推断。账号服务能力声明端点的缓存方言，模型目录声明该模型是否上报缓存写入词元（token），模型层将两者与线协议合成为穷尽的有效缓存策略。OpenAI 和通用 OpenAI 兼容账号在 Responses 上默认发送缓存键，其他提供商按各自的端点声明处理。
- **图像生成（Images）**：属于账号端点的服务能力而非对话模型能力。端点声明图像方言、生图模型标识前缀（slug prefix）与首选模型；目录中的生图模型仅作为该服务可用性的核验依据，不进入对话能力矩阵、模型路由选择器或附件输入校验（见 §6.13）。

模型协议配置归属模型绑定：传输配置声明连接方式，请求选项严格区分 Responses 与 Chat Completions。Responses 仅携带最大输出词元字段与编程式工具调用配置；Chat Completions 仅携带最大输出词元字段、并行工具开关、用量包含标志（`include_usage`）与工具流（`tool_stream`）配置。厂商原生扩展选项在具体客户端上公开，通用调用与原生调用共用同一底层执行器；参数映射与原生扩展仅在协议适配边界解析，`any-agent` 不拼接任何厂商私有字段。例如 MiMo 使用 `max_completion_tokens`，智谱按显式模型能力开启 `tool_stream` 并保留思考内容，通用兼容客户端则仅发送所选协议的标准字段。

## 6.4 厂商协议、账号与运行时

原生 OpenAI 账号的 API Key 与 ChatGPT 订阅认证遵循 [20.18](./20-config.md#2018-openai-api-与-chatgpt-订阅认证)。认证与厂商协议、Wire API、连接方式和计费意图是独立维度；订阅令牌由账号共享凭据所有者按请求解析和刷新，不建立平行模型执行路径，也不把 API 模板的全部服务能力自动授予订阅账号。

### 官方 OpenAI Responses 的公共路径

官方 `https://api.openai.com/v1` 的 Responses 请求无论使用 API Key 还是 ChatGPT 订阅，都使用同一套请求编码、历史投影、事件解码、提交计量和[安全恢复规则](#重试预算与透明恢复)。官方资源和线协议决定公共传输行为，只有已绑定的订阅凭据才能启用下节的订阅特例。自定义网关不因模型同名而套用官方重放规则。

HTTP 与 WebSocket 由同一端点合成认证头和模型头。官方连接遵循系统及环境代理和平台证书校验；WebSocket 统一使用 Hyper 连接器，按目标选择直连或代理隧道，升级失败不绕过代理。自定义网关保留其地址、连接策略和协议方言。握手和排队不扣生成预算，实际提交时扣一次。发送失败须确认发送任务已停止再判定能否重放；续接仅在发送成功后计数。

官方两种认证的普通生成均为 `store: false`。HTTP 为 `stream: true`，始终发送完整输入，不带续接 ID。WebSocket 的 `response.create` 不带 `stream` 或 `stream_id`；仅在同一有效连接、历史前缀精确匹配且有新增输入时发送增量，空增量也改发完整输入。固定请求体或参数映射与传输字段冲突时，在发送前报告字段名，不复用外部指定的 `previous_response_id`。API Key 的原生压缩仍走带专用头的 HTTP，订阅的压缩触发项可以在原连接上续接。

### ChatGPT 订阅的 Responses 请求契约

订阅的端点、请求格式、模型目录和流式终态遵循 OpenAI [模型与推理](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)，支持范围以[预览限制](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)为准。Anywork 按[账号认证绑定](./20-config.md#2018-openai-api-与-chatgpt-订阅认证)选择订阅策略，不从模型名、URL 或计费标签推断。

- **传输**。订阅默认优先使用 [Responses WebSocket](https://developers.openai.com/api/docs/guides/websocket-mode)，仅向官方 `wss://api.openai.com/v1/responses` 发送。显式 HTTP 和安全回退使用同一资源的 HTTPS POST。两种方式都执行订阅专属准入与请求头校验，禁用重定向。
- **上下文**。本地始终保有完整输入，受信指令合并为一条 developer 消息。多步调用仅回放当前注册与模型支持的加密推理项。订阅沿用通用 Responses 精确前缀判断，只有同一认证连接上成功完成的上一响应才能由传输层生成 `previous_response_id` 并只发新增条目。历史改写、压缩或参数变化后发送完整输入；换凭据、重连、取消、切换作用域后清除旧续接。HTTP 一律发完整输入且不带续接 ID。目录中的输出上限用于本地容量估算，推理强度候选沿用模型声明，不从目录内部元数据构造请求。
- **订阅缓存**。HTTP 与 WebSocket 握手使用相同的[会话亲和性与请求追踪规则](./20-config.md#推理请求的会话亲和性)。增量续接减少上传量，不代表服务端缓存命中或免计费；缓存命中以 `usage.input_tokens_details.cached_tokens` 为准。参见 [OpenAI 提示词缓存](https://developers.openai.com/api/docs/guides/prompt-caching)。
- **流式收束**。仅订阅 Responses 的 HTTP 200 在媒体类型缺失或误标时允许按事件流读取。仍执行相同的大小限制、事件解码和终态校验。独立的 `[DONE]` 不结束 Responses，只有 `response.completed` 产生成功回执。失败、未完成或断流时保留已观测内容与用量，标记为非成功。仅完整输出项可留档，丢弃未完成的工具调用，不执行、不写入回放或压缩基线。
- **本地工具声明**：采用官方 [`additional_tools` 输入项](https://developers.openai.com/api/docs/guides/tools-tool-search#add-tools-at-a-specific-point-in-the-input)，以 `role: developer` 提供当前步骤冻结的 function/custom `ToolSpec`；该项位于受信指令之后、已有对话输入之前，相同工具计划保持声明顺序与前缀位置稳定。复用现有工具名称、参数 schema、自由格式 grammar、调用身份和调用者限制，不为订阅账号建立新工具目录或补造 namespace 身份。该项只是本次请求投影，不改写 canonical 历史；既有用户、助手、工具结果及不透明回放项的顺序与配对身份不变。本地执行工具不等于服务端 hosted tool。
- **请求校验**。主回合、标题、自动审核、压缩、重试与子智能体共用同一策略。模型固定请求体、参数映射和调用材料合并后，在请求捕获与发送前检查。显式指定不支持的能力或字段时报告具体路径，不静默丢弃、不自动换用 API Key。普通本地工具与子代理仍由原有调度器执行。
- **失败处理**。HTTP 和流内错误按 OpenAI [错误与恢复](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery)统一分类。限额和资格拒绝暂停相应注册的订阅调用，保留登录和目录，用户显式刷新目录成功后可重试。迟到的失败不能暂停新凭据。普通限流不推断为订阅耗尽，未知重置时间保持未知。诊断只保留状态、请求 ID 和有界脱敏摘要。

### 协议栈分工与执行器单点所有权

- `pl-model` 通过静态 `ProtocolRegistry` 按开放的 `ProtocolId` 装配协议。账户保存稳定 ID，配置装配拒绝未注册的协议，历史回执独立读取原始 ID。端点能力控制文件、图像、托管工具、凭据请求头（`ApiKeyHeaderScheme`：`Authorization: Bearer` 或 Google API 的 `x-goog-api-key`）和缓存。OpenAI 官方和通用自定义端点由同一 crate 提供独立装配，分别声明默认能力。
- `pl-model-types` 定义通用消息、元数据、流事件、身份、认证请求头方案、流式资源读取契约以及协议无关的附件交付核心 `attachment_delivery`（`FileMethod<C, P>`、`Method`、`BoundMethods`、`negotiate`、`prepare_batch`）。协议无关的模型绑定、`ProtocolFiles` 文件适配器契约、HTTP/SSE 传输及统一抽象 `WireCodec`/`WireStreamDecoder` 归 `pl-model-wire`；OpenAI Chat Completions、Responses 编解码归 `pl-model-openai-wire`；原生 Gemini REST（`generateContent` / `streamGenerateContent`）编解码与目录独立归属 `pl-model-gemini`，不依赖 OpenAI wire crate。Responses 原生上下文在内存中携带带格式与版本的 `OpaquePayload`，按现有 Responses 形状读写历史；Gemini 原生回放保留候选内容部分（含空文本附带的不透明 `thoughtSignature` 与 `functionCall.id`）。HTTP/SSE 与 WebSocket 使用同一份 Responses 事件契约。
一次调用按 Top-Level Orchestration + Stepdown Rule 组织。每个入口先给出本层执行顺序，具体规则放在对应步骤。路由在调用前绑定，一个逻辑调用可以包含多次传输尝试。

1. **调用生命周期**。[`complete_with_report`](../code/model-protocols/pl-model-runtime/src/runtime/invocation.rs) 接管进度和 Current 生产者，等待执行收束，再交接最终快照和结算记录。调用方取消、会话关闭和宿主关闭都等待同一次调用完成清理。
2. **执行与恢复**。[`Invocation::run`](../code/model-protocols/pl-model-runtime/src/runtime/invocation/recovery.rs) 在会话许可内检查准入、准备附件、选择连接、执行并结算。失败后按重放安全性、剩余预算和服务端等待要求选择下一步。附件修复与连接回退共用预算，出现不可重复的副作用后禁止重发。连接事件与单次结算分别由 `incidents` 和 `settlement` 维护。
3. **单次尝试**。[`run_stream_attempt`](../code/model-protocols/pl-model-runtime/src/runtime/invocation/attempt.rs) 组织编码、打开连接、收集事件和预算结算。普通完成和压缩共用同一流程。原生压缩只传调用意图，OpenAI 编码器在已投影的上下文中追加触发项并合并专用请求头。附件交付复用 `ProtocolFiles::bind` 选出的文件方法。
4. **连接与传输**。[`stream_events`](../code/model-protocols/pl-model-runtime/src/runtime/invocation/connection.rs) 在解析凭据前校验路由，随后分派 HTTP 或 Responses WebSocket。HTTP 在发送前复查最终请求和实时准入。提交边界只扣一次推理预算，握手与校验不扣费。
5. **事件与结果**。[`SsePolicy`](../code/model-protocols/pl-model-wire/src/wire_codec.rs) 选择媒体类型和结束标记的处理规则。HTTP 负责有界读取与分帧，协议解码器判定事件语义，流累积器生成统一结果。实时进度、可靠成员交付与 Current 捕获共用这次执行的观察结果。

- SSE 增量扫描新到达的字节，兼容 LF、CRLF、CR 和跨网络分块的 UTF-8。取消或提前结束时，请求与未完成缓冲区随读取器释放。
- `pl-model-auth` 持有 OAuth/OIDC、身份和刷新状态，运行时通过已绑定的凭据接口按请求获取令牌。OpenAI 协议持有订阅请求契约与订阅专属错误分类，不再提供订阅额度查询。API Key 协议示例可以独立运行。使用命令见 [协议示例](../code/model-protocols/README.md)。

### 供应商错误扩展与归一化

`Adapter` 将 `WireCodec`、`ProviderErrorPolicy` 与 `ProtocolFiles` 组合绑定。codec 解释外层格式；`ProtocolFiles` 负责按端点与模型声明组装有序文件交付候选表（`FileMethod<NativeFileIo, WirePart>`，采用原生 RPITIT + `Send` 与库内私有擦除，禁用 `#[async_trait]`）；供应商策略使用本地类型化错误解释业务语义；运行时独占重放资格、预算及恢复决定。新增协议的附件方式（如自定义 Files API、内联编码、外部上传或私有 wire 片段）只需实现对应 trait 并在 `Adapter` / `ProtocolRegistry` 登记一次，附件规划器、执行管线与回退引擎零中央分支。共享 Chat/Responses 结构在 `pl-model-openai-wire` 复用，供应商业务码留在各协议 crate；上层不枚举供应商。

发送前，运行时先用绑定 codec 的 `preflight` 执行无需网络或附件物化的请求约束校验。像 MiniMax 的推理控制和协议保留字段等可预先拒绝的错误，不得等到托管上传已发生才报错。若账号有专用凭据约束，校验覆盖实际选中的请求头；模型级覆盖不能使公开 SDK 调用或托管上传绕过账号约束。

策略区分已识别错误、未识别结构和已确认结构损坏。明确失败的 HTTP 状态或流事件即使未识别业务结构也须产生通用失败；完整坏帧不得退化成 EOF。已识别的业务原因优先于宽泛 HTTP 状态，未知原因保持未知；不按消息文案、模型名或 URL 猜测。供应商数字码、字符串码、错误类型、状态和安全诊断保留来源。

HTTP 非成功状态已独立证明请求失败。若错误体是纯文本、HTML、损坏的 JSON 或不符合预期的错误对象，不能仅因无法提取业务字段就把可恢复的 HTTP 故障改判为永久协议错误；仍按 HTTP 状态和可用的等待提示裁决。已识别的结构化业务码和参数优先，保留原有鉴权、额度和重放限制。成功状态下的无效事件则没有上述 HTTP 失败依据，不能据此推断限流或服务繁忙。

原生 HTTP SSE 的失败诊断以一次真实发送为单位。可观察时，区分收到响应头、首个字节、首内容、最近的响应体字节及有效事件；同时记录协议、状态、关联标识、请求与接收规模及终止原因。字节或心跳不是首内容，缺失终态的 EOF 也应保留本次观测。不从耗时反推网络阶段，不为诊断二次发送或重新解析流。正文捕获的授权和保留边界见[诊断内容与隐私脱敏](./17-studio-storage.md#179-诊断内容与隐私脱敏)。

无须请求现场且信息完整的本地错误以具体 `From` 转为通用分类结果；可失败解码使用 `Result`/`TryFrom`。阶段、请求标识、HTTP 状态和收到提示时刻由显式上下文装配入口附齐，不在无上下文转换中填默认事实。`ProviderFailure` 是唯一跨层失败语义，转换为 `PureError` 不丢字段；规范失败事件、累积器和回执只传递既有分类，不再次按原始 code 推断。Core 的类型化结果由模型适配层映射，不引入 Core 对供应商或 `pl-protocol` 的依赖。

类别、暂时性质、恢复建议和实际停止原因分别表达。鉴权、权限、余额/长期配额、短期限流、服务繁忙、上下文超限、非法请求、内容阻断、输出限制、传输与协议故障不得混为同一控制原因。底层 source 留在运行期错误链，产品与历史只接收脱敏事实；本地修复失败附加到原失败，不能覆盖供应商原因。

同一次失败可能先观察到错误结构损坏，随后又读流失败。`ProviderFailure::with_source` 按观察顺序追加独立原因，`Error::source` 继续暴露首因，`sources()` 保留全部原因及各自原始链；这些运行期对象不进入序列化或诊断 `Debug`。上传端点不支持的状态也必须完整读完响应才能允许内联回退，响应截断仍表示提交结果未知。

### 附件准备与文件输入协议

附件在消息中按顺序保存。模型请求准备阶段才决定传内容还是给出可供工具使用的位置，见[附件交付](#66-多模态消息)。
- **Trait 驱动懒规划与流式上传**：`negotiate` 依据冻结的 `FileFacts`（含出现次数、阶段 `FirstSend/Replay`、体积、尺寸与位置可披露性）和各候选 `FileMethod::quote` 在纯内存中完成整批与同模态组预算规划，零全量读、零 Base64、零远程 I/O。`prepare_batch` 仅对选中项执行实际准备：走上传方法时经 `ResourceAccess::open_stream` 取得已验证流租约直接流式上传，**不分配全量 Base64 也不额外 `to_vec()`**；走内联方法时才延迟编码；当任一项无合法直投候选或超出批预算时，若有受控位置解析端口，自动降级为结构化位置文本 part，不拖垮同批其余合法直投项。
- **会话级上传缓存**：持久化历史仅保存资源引用与位置事实，上传所得的 `file_id` 作为按「账号/端点、服务修订、内容摘要、上传语义（如 purpose）」隔离的可重建会话缓存维护，并防止同源并发重复首传。DeepSeek 文件上传按 MIME 类型选择用途并申请 24 小时租期；遇到用户取消或上传结果未知（`MethodFailure::UnknownEffect`）时严禁盲目重复发起 `POST` 或自动切换为内联，仅当端点明确不支持文件上传（`MethodFailure::UnavailableBeforeSend`）时才允许排除该候选并在推理请求发出前重规划回退至下一候选。
- **上传失败事实**：单次上传通过 `FileUploadFailure` 分别交付原始错误与 `UploadFailureOutcome`。`Rejected` 只表示边界确认没有创建文件，允许清除该次 Pending；`Unknown` 保留 Pending 并以副作用不确定停止恢复。预发送校验失败或接口明确拒绝可以确认未提交；断联、读体失败、成功响应缺少文件 ID，以及无结构的 500/503 均不能证明未创建。运行时不通过状态码或供应商名称推断安全重放，也不把原错误的暂时性质改成永久来表达停止原因。
- OpenAI 的图片、文档和音频输入遵循[图片指南](https://developers.openai.com/api/docs/guides/images-vision)、[文件指南](https://developers.openai.com/api/docs/guides/file-inputs)和[音频指南](https://developers.openai.com/api/docs/guides/audio-understanding)。模型目录显式声明的能力优先，缺省时沿用同协议的内置声明。ChatGPT 账号还受[订阅渠道限制](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)约束。

Codex 目录用 `input_modalities` 描述模型可处理的文本与图像。Responses 端点还可以通过 `input_file` 把文档解析为模型输入。合成时保留同一账号、同一模型已经声明的文档类型、发送方式和大小限制。在线或手填的 `capabilities.input` 可以显式指定完整准入集合。标准模型声明也可通过 `input_modalities = ["text", "file"]` 为 Responses 模型启用文件输入。Web Search 消费明确的 `supports_web_search`、`web_search_tool_type` 或 `capabilities.web_search` 声明，显式账号服务策略优先。独立搜索 API 与 Responses 托管搜索分别解析。

| 已验证的 Responses 路径 | 文件输入 | 搜索 |
| --- | --- | --- |
| DeepSeek Flash | UTF-8 文本以 `user_data` 上传，PDF 以 `text_recognition` 上传。multipart 的 `purpose` 在 `file` 前发送，两者都用 `input_file.file_id` 读取 | 独立 Search API |
| GLM Coding Plan Flash | PDF 使用 `input_file.file_data` 或 `file_url`。该端点拒绝内联纯文本文件 | Responses `web_search` |
| GPT-6.2 Sol | UTF-8 文本和 PDF 均可使用 `input_file.file_data`。可用的上传接口取决于账号端点 | Responses `web_search` |

### 账号身份绑定与历史载荷版本解码

- **强制稳定账号 ID**：模型绑定必须显式携带稳定的账号 ID（`account_id`），即使直接构造运行时的调用方也不得以端点名称或 URL 替代。`AccountModelKey` 的两个组成字段严格源自冻结的账号路由；实际发送的模型别名与服务端返回的模型名归属诊断维度。提示词诊断同样记录稳定账号 ID，其账号指纹由该 ID 与影响请求的端点属性合成，显示名称不参与身份计算；即使两个账号的端点 URL 相同，也不共享诊断身份。
- **生产者载荷版本边界**：模型层生成的持久化载荷通过正式迁移转换到各自现行版本，包括 `pl.model.assistant`、`pl.model.failure`、`pl.model.prepared-request` 和携带冻结绑定的原生压缩载荷 `pl.model.compaction`。正常读取只消费现行结构；旧版本的终态计量材料与逐次结算事实由迁移边界明确区分，不凭缺失字段切换运行期补账路径。升级旧版原生压缩载荷时，完整保留加密正文、兼容族标识与冻结隔离事实，仅转换归属模型层的绑定元数据，不重新发起压缩请求或从当前目录回填来源。旧版已准备请求（prepared request）中非空的提示词诊断快照同步执行该转换：账号 ID 严格取自同一回执冻结的模型绑定，不使用旧快照中的显示名称；原有诊断水位、散列值与时间戳保持不变，待下一次实际调用时再按当前指纹规则判定是否轮换，全过程不改写不透明的厂商原始输出，也无需批量激活冷历史会话。

### 工具下发与账号模板路由

`any-agent` 负责冻结每步的工具计划（`ToolPlan`）并管理权限审批、并发调度与结果提交；`pl-model` 厂商适配边界负责落实原生的函数/自定义工具、编程式调用方（programmatic caller）、托管搜索（hosted search）、思考开关与工具流优化。启用厂商原生优化不得丢失其他已注册工具，且推理内容、调用方标识、不透明上下文与工具结果的配对关系在多轮对话、自动重试与冷恢复中必须保持完整。是否启用特定优化严格取决于模型与端点的显式能力声明，不根据 `model_id` 或 URL 字符串猜测。

内置模型由对应协议 crate 用 Rust 类型声明。模型较多时用 `models/` 下独立模块保存型号差异，共享家族预设负责构造模型绑定和能力。账号模板从目录读取推荐模型，在线目录仍由供应商响应归一化。

每个账号实例保存模板身份、端点覆盖项、凭据关联、自定义请求头、工具线协议策略、服务能力与模型目录绑定；具体使用哪个模型由角色路由（route）指定，账号自身不维护第二份默认模型。唯一有效模型目录由统一解析入口产出，每个目录成员均标记明确来源（内置默认 `bundled`、在线同步 `online`、用户手动添加 `manual`），不由外层投影或界面自行推导。

账号声明允许暂时没有模型，宿主可以保存和重载未被路由引用的空账号；声明校验成功不授予模型选择或执行资格。严格可用性校验仍拒绝空目录，新增或改变路由必须解析到该账号的真实可用模型。空目录不豁免名称、模板、模型声明及覆盖引用的其他校验，已有 Explicit 路由引用缺失模型仍为配置错误，不借用在线目录撤下后的不可用保留策略。

各内置账号模板与自定义协议约束如下：
- **OpenAI 兼容自定义模型**。手填成员只需要模型标识。账号提供基础地址、认证和默认线协议。用户可以单独指定使用 Chat Completions HTTP 或 Responses，以及该模型的连接方式。
- **智谱（Zhipu）与智谱 Coding Plan**：共用智谱协议适配器。普通智谱模板指向通用 Chat Completions 端点及通用目录；Coding Plan 模板默认指向官方 Responses 协议端点（`https://open.bigmodel.cn/api/v1`）并绑定独立的智谱 Responses 目录（含 `GLM-5.3` 与 `GLM-5.3-Flash`）。
- **MiMo**：MiMo API 与 Token Plan 为两个独立账号模板，共享同一份 MiMo 模型目录。
- **xAI**：默认指向 `https://api.x.ai/v1` 并绑定独立的 xAI Responses 目录；官方规范端点声明支持 Responses `prompt_cache_key`（用户覆盖自定义 `base_url` 后自动关闭该继承能力），不声明托管搜索、文件上传、远程压缩或 WebSocket。
- **Google Gemini / Vertex AI（`protocol = "gemini"`，`gemini_generate_content`）**：共用独立 `pl-model-gemini` 协议栈，默认凭据请求头使用 `x-goog-api-key`；支持图像（JPEG/PNG/WEBP/GIF）与文件（PDF/纯文本）内联多模态输入（`inlineData` Base64）及原生思考权重映射与 `thoughtSignature` 完整回放。`vertex-ai` 模板默认指向 `https://aiplatform.googleapis.com/v1/publishers/google`（环境变量 `GCP_API_KEY`），因 Vertex AI `ListPublisherModels` API 不支持 API Key，故关闭自动在线 `/models` 发现并直接使用内置目录；`gemini` 模板指向 `https://generativelanguage.googleapis.com/v1beta`（环境变量 `GEMINI_API_KEY`），支持通过 `/models?pageSize=1000` 与 `pageToken` 有界分页发现并按 `supportedGenerationMethods` 中的 `generateContent` 过滤。

## 6.5 协议与传输层（Transport）

### 协议维度与连接模式覆盖

`pl-model` 内部支持 Responses API、Chat Completions API 与原生 Gemini GenerateContent API 三类线协议，核心层仅消费统一绑定后的运行时、规范完成请求/响应及厂商无关的模型事件。厂商适配器、线协议与物理连接模式是三个正交维度：Responses 支持 WebSocket 或 HTTP（SSE），Chat Completions 与 Gemini GenerateContent 仅支持 HTTP（SSE）；线协议由模型绑定声明，厂商适配器由账号选择，因此同一账号下的不同模型可各自使用不同的线协议而不改变账号身份。

模型的 `ModelBinding` 保存连接候选、默认连接和请求配置。请求配置由 `ProtocolModel` 区分 Responses、Chat Completions 和 Gemini GenerateContent，协议种类只由这个枚举决定。`ModelTransportProfile` 是目录发现和构造时使用的传输要求。账号在 `catalog.models."<型号>".connection` 保存连接偏好。配置保存阶段严格拦截非法组合（如 `Chat + WebSocket`、`GeminiGenerateContent + WebSocket`、支持列表为空、默认模式不在支持列表中、或覆盖项指向未知/不支持的连接模式），校验失败返回携带 `model_id` 与涉事模态/协议上下文的类型化错误。若在线目录更新导致用户原先保存的合法选择变为不可用，系统保留该用户配置并报告外部绑定不可用，不将其判为用户数据损坏，也不静默篡改用户选择。

各厂商默认连接绑定如下：
- **OpenAI**：使用 Responses 协议，同时支持 WebSocket 与 HTTP 且默认采用 WebSocket；当切换为 HTTP 时仍调用 `/responses` 端点消费 SSE，绝不隐式降级为 Chat Completions。
- **GPT-6.1 Terra**：作为 OpenAI 目录的独立型号沿用上述 Responses 绑定，工具调用不走 Chat Completions；支持文本、图片及已声明的 PDF/文本文件输入，输出为文本。其 `effort` 候选为 `none`、`low`、`medium`、`high`、`xhigh`、`max`，独立默认值为 `medium`，不因 `none` 排在首位而改变默认推理强度。模型未预设自动压缩阈值，按 §6.7 的 Codex 公式推导，不继承其他型号的预设；新增目录成员不改变推荐型号或已有路由。能力与参数依据 [Terra 模型说明](https://developers.openai.com/api/docs/models/gpt-6.1-terra)及 [GPT-6 指南](https://developers.openai.com/api/docs/guides/latest-model)，价格及核验时间由内置目录维护。
- **DeepSeek / xAI / 智谱 Coding Plan**：使用 `Responses + HTTP`。
- **智谱通用目录 / MiMo**：使用 `Chat Completions + HTTP`。
- **Google Gemini / Vertex AI**：使用 `GeminiGenerateContent + HTTP`（调用 `/models/{model}:streamGenerateContent?alt=sse`）。

### 连接生命周期与超时边界

- **Responses WebSocket 会话管理**：通过 `/responses` 端点完成 WebSocket 握手并发送固定 `store: false` 的 `response.create` 帧。物理连接与续接状态（continuation）归属当前线程的模型会话，按「模型、协议、连接模式」严格隔离；一旦发生断线、取消、流未完整消费或续接状态失效，立即丢弃旧连接，并在新连接上发送冻结的完整输入与附件。建连过程保留系统 DNS 解析、IPv4/IPv6 双栈交错竞争（Happy Eyeballs）及 15 秒握手超时上限。
- **物理连接与会话生命周期分离**：Responses WebSocket 从握手成功以单调时钟计龄。复用前核对身份、健康和年龄，满 60 分钟先退役回收再重建，不切断在途生成，不预热，不耗推理重试次数。新连接首发完整输入，不带旧 `previous_response_id`。空闲关闭、尚未发送或首帧明确拒绝（`websocket_connection_limit_reached`，鉴权、权限和额度错误优先）换新连接；限时本身不触发粘性降级。关闭码 1000 不证明已成功或未受理。重置物理连接仅丢弃当前套接字与续接状态，保留当前会话内尚未到期的 HTTP 回退状态。若空闲连接已断开，则在发送新请求前自动重建；一旦开始发送请求即建立取消安全的连接独占责任，若发送中途被取消，严禁复用状态不明的旧连接。WebSocket 收包任务独立处理空闲期 `Ping`；响应积压时按原 32 帧／64 MiB 队列预算异步等待消费，暂停继续读包，不能把正常突发或可靠成员接纳期间的队列暂满当作断线。队列外只保留当前待交付的一个有界帧；单帧连同计量开销超过字节上限仍明确拒绝，不能无限等待不可能取得的预算。协议错误与网络断开保持可观察终态；取消使当前连接退役，显式关闭模型会话时必须中断容量等待并汇合当前在用及已退役的全部收包任务。
- **超时与缓冲区硬上限**：
  - **响应空闲超时（Idle Timeout）**：Native 流式 HTTP 首次进展默认等待 **120 秒**（含响应头），WebSocket 首次进展和两种传输的后续进展间隔默认 **300 秒**。推理、文本、工具实质增量和终态可推进，保活注释、空数据、重复空状态和 Ping/Pong 不续期。保留底层读保护，不把本地消费背压计为远端停顿，不限制持续有进展的总时长。原生账号显式 `response_idle_timeout_secs`（`15..=3600` 秒）同时覆写两段。
  - **建连与发送上限**：TCP/TLS 建连上限为 15 秒；WebSocket 握手上限为 15 秒，发送默认上限为 300 秒，账号的响应空闲时限也控制发送；底层 HTTP 客户端沿用网络库默认连接保活策略，不额外设置 TCP Keepalive。
  - **缓冲与附件上限**：SSE 单行缓冲与单事件累计缓冲上限各为 64 MiB；非成功 HTTP 错误响应正文最多读取 16 KiB、总等待最多 15 秒；附件下载与上传总时限为 300 秒。
  - **取消与关闭**：用户主动取消独立于超时机制立即生效，且绝不自动重试已被用户停止的调用；会话关闭时先封闭新请求准入，再取消在途调用并等待所有调用与连接任务退出。

### 重试预算与透明恢复

每个传输阶段在首次发送之外最多允许重试 **5 次**，唯一恢复所有者是模型运行时。供应商策略只描述错误，Core、Studio、Flutter 不另设模型自动重试循环。

- **官方 Responses 的重放边界**。API Key 和订阅均须区分尚未提交、明确拒绝与可能已受理。服务端明确拒绝无效续接且未受理生成时，清除旧状态后可发完整输入。订阅特有的准入拒绝码只对订阅有效。不能把普通 HTTP 5xx 或 POST 连接中断当作未受理的证明。可能已受理时，只有无副作用风险的普通生成可因 WS 断流（含关闭码 1000）或响应超时自动重放一次，可能产生额外用量。存在托管工具执行可能、工具已交付执行、上传或压缩结果未知、终态已接纳或用户取消时不得重发。失效连接丢弃，已观测用量保留，失败片段不拼入新结果。阶段重试次数用于决策与展示，不标识某次失败；失败观察按请求内的发生顺序追加，切换传输不重新编号。
- **Responses 帧故障**：已建立的 WebSocket 无法解码线路帧时，记录脱敏的底层类别而非帧内容，退役连接并清除续接状态。允许安全重放时，支持 HTTP 的模型临时回退并发送冻结的完整输入，仅支持 WebSocket 的模型重新建连。容量超限、服务端明确的协议拒绝和完整消息内的业务解码错误不按线路帧故障重试。
- **请求与流阶段超时退避**：每个逻辑请求因响应等待超时最多重试一次，跨传输共用这一次机会。HTTP 请求在收到响应头前超时、或已建立响应流（HTTP 读超时 / WebSocket 业务空闲超时）触发传输超时且没有服务端等待提示时，按共享重试序号采用约 5、10、20、40、60 秒的抖动退避；普通连接断开/重置等非超时故障仍使用 200ms 起步的抖动退避。只在传输层能确认时标记为建连超时，不以耗时猜测网络故障位置。通用非结构化 HTTP 错误兜底将 `504`（Gateway Timeout）与 `500`/`503` 一并归为暂时服务故障（`ServiceBusy`，可重试），保留各厂商既有专属状态码规则（如 OpenAI 的 `408`/`502` 与 `route_rate_limit_exceeded` 429）。
- **分阶段重试与回退**。WebSocket 和 HTTP 各至多尝试 6 次，仅支持 WebSocket 的路由不切换。两阶段共享副作用、未知受理和超时限制。鉴权、权限、配额、已交付工具、用户取消及终态接纳后均禁止通过切换重复生成。HTTP 426 使本会话保持 HTTP。握手公布的消息字节上限、首个应用事件前的 1009 或可恢复故障耗尽 WebSocket 预算时，暂用 HTTP 至少 5 分钟，并遵守更长的服务端等待期限。当前请求保持 HTTP，冷却结束后的新请求可重新建连。
- **分片与流控**。使用与 Codex 相同版本的 WebSocket 库协商逐消息压缩。按 UTF-8 字节把超过 1 MiB 的请求拆为一个文本消息的多个连续帧，上传时同步读取控制帧和有界响应。消息上限检查针对完整序列化请求，分片不绕过上限。
- **永久错误与瞬态传输故障判别**：鉴权失败、配置错误、请求参数非法等永久性错误立即返回，不消耗重试预算。HTTP 流式请求首先按本节规则校验响应媒体类型：除上述官方 ChatGPT 会话的缺失响应头适配外，非 `text/event-stream` 的响应即使状态码为 `2xx`，也必须从有界响应体中提取厂商结构化错误并保留业务错误码与消息，未识别的非流式响应直接报告协议不匹配。在响应流建立后，底层字节流读取中断或传输层分块解码失败归类为**瞬态传输故障**（不因底层网络库报错文案含“body decode error”而误判为永久协议错误，亦不依赖英文错误文本匹配）；而完整字节交付后的 JSON 语法错误或模型事件结构错误仍归为永久协议错误。已建立响应流读取失败时，诊断记录保留实际 HTTP 版本、已接收字节数、读取耗时、清洗后的请求标识（至多 128 字节安全字符）及至多 8 层底层错误类别（仅记录已知网络库与系统 I/O 错误分类，不输出原始错误正文、URL 或鉴权头）。
- **OpenAI 网关错误**。OpenAI 官方与通用 OpenAI 兼容适配器遇到 HTTP 502 时，即使响应体没有可识别的错误结构，也会将其归类为暂时服务故障。HTTP 请求和 WebSocket 握手共用这项判定。已识别的永久错误优先，重发仍受统一预算、等待时间和副作用保护约束。
- **流内上游错误与请求追踪**：Responses 的 `error` 与 `response.failed` 按各自协议位置提取结构化错误；兼容端点返回的 `upstream_error` 作为可恢复的上游服务故障使用同一重试预算，明确的鉴权、权限与请求配置错误优先于通用上游错误码；不根据消息文本分类，也不将其他未知错误一律视为可重试。响应生命周期 `status` 的非数字枚举不得遮蔽独立的 `status_code`。HTTP 响应头中的已校验、脱敏请求标识同时进入传输读错与已解析的流内失败回执；成功的外层 HTTP 状态不代替流内业务错误状态。
- **协议拥有错误分类**：流解码器直接交付完整的类型化失败，内容归一化与累积器不得再次从厂商错误码推导并覆盖分类。Gemini 的 Google RPC 错误保留协议层已确定的鉴权、权限、非法请求、限流或暂时服务失败及重试语义；例如 `INVALID_ARGUMENT` 是不可重试的非法请求，`RESOURCE_EXHAUSTED`／`UNAVAILABLE` 按供应商结构化原因分类。`RESOURCE_EXHAUSTED` 伴随 HTTP 402 表示额度不足，即使缺少配额详情也不重试。流内 RPC 的数值码不冒充外层 HTTP 状态，错误码与实际请求标识继续进入原始回执。
- **生成格式错误**：Gemini 的结构化 `finishReason = MALFORMED_RESPONSE` 表示模型生成了格式异常的响应，归为可重试的协议失败，复用同一冻结输入、退避和重试预算；保留原始错误码与请求标识。[官方结束原因](https://aistudio.google.com/api-reference/generate-content#Resource:Candidate)仅定义该异常，重新生成是本产品在副作用保护下采用的恢复策略。`MALFORMED_FUNCTION_CALL`、安全拦截、输出上限、未知结束原因及客户端 JSON 解码错误不因此变为可重试。 `FINISH_REASON_UNSPECIFIED` 是未使用的默认枚举值，中间帧仍可继续交付后续签名与内容；若流结束仍无有效结束原因，则以协议失败保留该原始值和已观察用量，不能当作成功回放。
- **安全重放边界与副作用保护**：普通文本、推理思考及尚未交付执行的本地工具参数，失败尝试完成终态投递后，允许因可重试故障重发同一冻结输入。Usage 表示已知消耗，不单独证明副作用，也不单独禁止重试。托管工具可能已执行、上传结果未知、原生压缩结果条目已经到达或完整终态已经接纳时禁止自动重放。压缩仅收到开始/模型元数据时仍可按同一机制恢复。附件刷新只能失效明确过期的已知引用，不清除 Pending/未知提交；OAuth 一次性提交由认证所有者处理。
- **观察代次与用量隔离**：透明重试维持逻辑请求与已准备输入，子尝试拥有稳定身份、独立观察代次及累积器（见 [16](./16-core-contracts.md) §16.3）。复用模型 Current 生产者的前序代次捕获，失败片段保留展示；失败的已知用量、完整性和冻结价格通过 `ApiCallEventSink::try_admit_receipt` 非阻塞投递终态并返回受理结果（`ReceiptTicket` 或 `ReceiptAdmissionError`，禁止静默丢弃），下一次发送按重放条件和预算推进。累计用量帧只更新 `OwnerObservation` 唯一权威的 `ApiLiveCut`（严格按 `(turn_id, request_id, transport_attempt)` 归属，结束/取消/非法样本清除为 `None` 并递增 `revision`，旧尝试迟到回调不得复活已清除样本），经 `API_LIVE_CHANGED`（`pl-bus` `Signal`）唤醒按需读取。调用库按子尝试身份累计实际费用，缺失用量保持未知。上下文大小与成功速度使用当前/最终成功子尝试的事实，不使用累计花费 token 或退避时间。取消、预算耗尽及修复失败均保留原材料，成功子尝试推进模型上下文和本地工具执行。
- **等待与取消**：收到服务端秒数、HTTP 日期、毫秒字段或有据的结构化提示时固定最早发送时刻；多个最低等待约束合并后不得提前。运行期使用单调时钟，传递、连接修复和回退不重启计时；历史只保存可解释的时间事实。有效长提示不截到 30 秒，也不设任意总等待上限；无法安全表示的超大提示停止而不提前重发。没有有效提示时使用统一有界指数退避与抖动。等待、建连、读流可取消，发送前再次检查取消；取消不丢已观察用量。重启后按现有暂停/继续机制接续，不从历史自动恢复定时器。
- **上下文恢复与产品事实**：上下文超限必须是类型化原因，Core 只在运行时允许恢复、原预算仍有剩余且压缩确实缩短输入时继续；一次强制压缩恢复不重置原生成预算或副作用保护。压缩调用独立计量并复用同一执行器。进度显示真实原因、次数、等待和停止原因，不把所有错误统称连接中断；失败进度只进入界面与历史，不注入模型上下文，既有工具结果与用户输入不重放。
连接中断与恢复仍通过可靠成员保存为结构化边界事件，用于切分工作区间；重试等待和具体失败诊断沿原恢复事实交付。 OpenAI 的 `websocket_connection_limit_reached` 按[官方连接寿命说明](https://developers.openai.com/api/docs/guides/error-codes)归为连接故障，保留中断与重连边界；不将普通服务繁忙或限流误记为断线。

### 请求组装与系统指令分发

- **可调参数通用透传**：推理强度（`effort`）等可调参数通过声明式规则写入请求体，协议层不为特定厂商硬编码字段映射。组装请求时，先将强类型核心字段（`model`、`messages`、`stream`、`tools` 等）序列化为基础 JSON 对象，再依次叠加上模型的固定请求体（`base body`，如 DeepSeek 固定注入 `thinking.type = enabled`）以及参数线协议映射（`parameter wire`，见 §6.8），覆盖优先级严格为：`parameter wire` > `base body` > 协议默认字段。
- **模型身份三元观察**：每次推理在请求体完成全部字段覆盖后冻结三项模型身份：`configuredModel`（目录中选中的 `model_id`）、`sentModel`（请求体实际发出的 `model` 字段值，缺失或空白则在发送前以协议错误拒绝）以及 `reportedModel`（服务端响应中实际声明的模型名，归一化为 `ResponseModelObserved` 事件，去除首尾空白后须非空、无控制字符且不超过 256 字节，无效或缺失则记为未知）。三项观察随成功回执、失败报告与只读诊断统一传播，各业务路径不再自行推断。
- **思考概要请求与回放**：OpenAI Responses 的 `reasoning.summary` 由推理配置的概要选项独立驱动（`Auto` 与兼容层 `Enabled` 均发送 `auto`，`Disabled` 不发送该字段）；当路由选择了非 `none` 的思考强度时，HTTP 与 WebSocket 统一同步请求 `summary: auto`。思考概要与原始思考正文分别进入各自独立的规范内容域，概要专属响应中的空 `content` 不会抹除已有概要；服务端未返回原始思考正文时保持缺失，不从词元计数或回答正文反推。Chat Completions 协议下，模型返回的 `reasoning_content` 归一化为规范推理事件，并在后续历史回放时写回助手消息的 `reasoning_content` 字段。
- **受信系统指令（`SystemPrompt`）角色映射**：完成请求通过类型化的 `SystemPrompt` 表达厂商无关的受信指令正文，调用方不直接指定线协议角色（role）。Studio 预先组合基础指令、智能体角色指令与其他受信规则，`any-agent` 冻结该指令记录，最终由 `pl-model` 的厂商协议适配器按明确协议契约决定发送角色（参考 [OpenAI Responses 规范](https://developers.openai.com/api/reference/resources/responses/methods/create)与 [DeepSeek Responses 规范](https://api-docs.deepseek.com/guides/responses_api/)，后者将 `developer` 视为普通用户角色）：
  - OpenAI Responses 及其他标准 Responses 适配器使用 `developer` 角色；
  - DeepSeek Responses 与所有 Chat Completions 适配器使用 `system` 角色。
  基础指令不再通过独立的顶层 `instructions` 字段与历史消息双轨发送；若固定请求体或参数映射试图重新注入顶层 `instructions`，在请求准备阶段直接报错拒绝。
- **工具规格（`ToolSpec`）**：每个 Native Step 仅携带 `run_code`、`api`、`task` 的已冻结声明。`pl-model` 编码厂商请求并还原完整调用，动态业务工具经授权目录进入 Lua。历史记录保存原参数与工具名。独立协议使用方仍可消费其供应商托管工具声明。
- **工具调用解析拒绝**：助手工具名与本地稳定工具 ID 分属不同身份空间，仅允许通过本次冻结声明精确解析。未知名称和已知工具的参数转换失败分别向内核提供类型化拒绝事实，保存原始工具名、调用 ID、原始参数与转换原因，不将未知名称用作执行身份，不将转换错误吞并为未知工具。内核统一负责整批拒绝与受宿主步骤策略约束的纠正（见 [16](./16-core-contracts.md) §16.3）；模型适配层不另行重试。纠正请求从已提交上下文重建并提供当前有效工具声明，被拒绝响应的协议回放材料与私有续接状态不参与后续请求，正常工具结果继续按原供应商调用身份配对。

## 6.6 多模态消息

### 持久化形态与模型媒体能力校验

用户添加任何格式的文件后，Studio 先[保存会话原件](./17-studio-storage.md#会话附件)，消息按顺序引用附件。音频沿用文件类型，按 MIME 选择编码。历史和重试不依赖用户原路径，不保存临时地址、Base64、账号凭据或服务商文件 ID 作为消息内容。

模型路由取模型输入能力、账号渠道和协议实现的交集。原生发送、切换模型和历史重放使用同一组 `FileMethod`。先用 `negotiate` 检查可行性，再由 `prepare_batch` 准备当前请求。支持直传且满足预算的项直接交付，其余用户附件按原顺序传递文件名和授权位置。模型可按需调用工具读取、解压或转换，不自动调用其他账号或转录服务。独立调用方没有位置解析端口时，无法直传的附件在请求前报错。

本次发送方式不写回原件。仍在上下文中的用户附件在每次推理时重新协商，切换到支持该类型的模型后可以直传，包括先前只传过位置的文件。无法安全解码的图片只提供位置。旧会话仅有外部位置的记录没有上传授权，保持位置引用。压缩仍保留当前任务的用户记录和附件引用，不把完整附件历史重新插入摘要。重试与上传副作用约束见 §6.5。

### 工具读取图像与 MCP 媒体归档

智能体按需选择 `view_image` 后读取工作区图像，本地与 SSH 远程工作区共用同一套工具声明、图像归一化与媒体归档流程。对于 MCP 工具返回的类型化图像内容（image content），仅当调用该工具的当前模型声明支持图像输入、具备完整快照重放档案且当前线程已挂载附件运行时，才进入相同的媒体归档通道；否则仅生成有界诊断文本，不持久化为仅供界面展示的孤立附件。MCP 图像在持久化前必须通过编码长度检查、严格 Base64 解码、声明 MIME 与真实文件魔数（magic bytes）比对以及尺寸上限校验；单次 MCP 结果中任一图像校验或写入失败则整批不发布，工具结果、追踪日志与 SQLite 库均不保存原始 Base64 字符串。

工具成功读取图像后，先以常规的类型化工具结果闭合该次工具调用；待同一批次的全部工具调用闭合后，`any-agent` 再按调用顺序追加一条**工具媒体上下文条目**（仅保存 `call_id`、安全展示标签与归属当前线程的附件元数据）。该条目不属于用户消息，不进入用户时间线；Responses 与 Chat Completions 适配器均将其投影为一条内部的多部分用户消息（按“标签文本 → 图像内容”顺序排列），从而保证 Chat 协议下并行工具消息（tool messages）的连续性。图像字节在请求准备期由宿主附件加载器从归档存储物化，同轮次后续推理、失败重试与冷恢复均不再读取原始工作区文件路径。

### 用户展示与模型输入分离

`show_files` 按 [09](./09-tool-runtime.md) 保存用户展示事实，并向模型提供有界的逐项结果摘要。归档项保留精确字节和原资源引用。待下载项和网络图片保留来源元数据，分别由桌面下载操作和图片呈现读取。上述来源信息归展示回执所有，文件内容和来源定位都不会作为模型多模态输入或随文件名发送至外部渠道。

### 各厂商媒体传输路线

- OpenAI 共用 Responses 编码，订阅仅收窄可选的交付方式。最终请求仍校验实际发送的内容。
- **MiniMax（OpenAI Chat Completions）**：图片使用 `image_url`，视频使用 `video_url`。官方端点的本地视频可使用 `POST /v1/files/upload`，其 `purpose` 固定为 `video_understanding`，聊天引用为 `video_url.url = "mm_file://{file_id}"`。上传引用是有期限的账号内优化，不是历史事实；重放保留资源快照，按该账号当前能力重新准备，已知过期的引用不再复用。上传结果不明时遵循统一的副作用保护，不换表示盲目重发。远程媒体必须符合对应 URL 限制，自定义端点不继承托管上传；实际限制取宿主、传输和模型约束的交集。其他 Files API 用途不属于聊天输入。
- **智谱（GLM-5.3-Flash）**：当前声明支持 `text` 与 `image`。通用 Chat API 下远程图片首发优先使用 URL，本地图片及历史重放统一使用 Data URL；Coding Plan 的 Responses 端点则使用 `input_image`。
- **DeepSeek（DeepSeek V4.1 Flash）**：声明支持 `text` 与 `image`，通过 Responses `input_image` 发送。首发优先级依次为「账号文件上传（`file_id`） → 远程 URL → Data URL」，历史重放优先级为「账号文件上传 → Data URL」。受支持的快照格式固定为 JPEG、PNG、GIF、WebP；针对官方对图片数量与边长的分档限制，规范档案统一采用全批次通用的 4096 像素最大边长与 32 MiB 单批快照总字节上限，确保转换为 Data URL 重放时不会突破接口的 48 MiB 请求体上限。

## 6.7 模型目录、启用资格与远程压缩

### 复合模型身份与在线目录合成

产品宿主负责读取并校验本地配置文件，解析出完整的模型路由后再交由 `pl-model` 构造运行时；`any-agent` 与 `pl-model` 均不直接读取 `~/.anywork/config.toml`。可调用模型统一使用 `AccountModelKey(account_id, model_id)` 复合身份，其中 `model_id`（JSON 协议字段为 `modelId`）按原始字符串大小写敏感精确匹配。内置只读模型定义可被多个账号模板引用，但在线目录观察、用户覆盖项、显示名称、上下文预算、模态能力、可调参数候选及默认值、凭据、传输方式与价格均严格限制在各自账号内部解析，绝不跨账号借用或覆盖。

模型从目录到调用分为三步。

1. 各供应商的解析器读取自己的原生声明。OpenAI 兼容协议处理 `data/id` 和 `models/slug`，Gemini 处理 `models/name` 和 Vertex 的 `publisherModels`。内置型号由各自的型号表构造。原生记录保留供应商扩展，只有明确声明的字段参与覆盖。
2. 账号按精确型号取内置、在线和 `manual = true` 的成员并集，订阅名单另受授权约束。内置定义提供默认值，在线声明更新已提供的字段，`catalog.models` 中的显式字段最后生效。省略 `manual` 的补充项不会创建成员。`CatalogModel` 组合可调用的 `ModelSpec`、独立的 `ModelRates` 和观测资料，直接查询与目录重建使用相同的解析规则。
3. `ModelInfo` 只为通用读取提供元数据、能力、输出上限和参数。编码器接收 `ModelSpec`，读取实际调用协议的选项。`WireCodec::prepare_attempt` 为本次发送同时构造请求与独占的响应解码器，重试重新构造。账号价格、选模资料与原生目录扩展均留在调用协议之外。

思考强度、服务档位、输出详细程度等开放值保留供应商字符串。`ModelParameter` 同时持有有序候选、默认值、展示名称及必要的编码规则。界面直接使用候选值，路由对当前型号做精确校验。增加档位无需修改枚举。默认按调用协议选择字段，供应商的特殊规则由该适配器声明。例如 DeepSeek 标准目录使用顶层 `reasoning_effort`，通用 Responses 使用 `reasoning.effort`。协议分支、连接模式及需要专用处理的媒体编码依然由类型约束。

`reference = { catalog = "gemini", model_id = "gemini-4-hydrogen" }` 可为代理别名指定标准型号。缺省只在账号绑定的内置目录中精确匹配，显式引用必须指向现有内置型号。引用仅提供官方标准价格与只读选模资料，不替换请求型号、协议、权限、能力及预算。账号实际费用遵循本账号策略，配置单价优先于同账号在线报价，引用的官方表只作比较。已冻结的历史账单保持原样。

订阅账号的目录只使用官方 `GET https://api.openai.com/v1/models`（携带所选账号自身令牌），禁止 `client_version` 参数、Codex 亲和身份头、自定义 host 或查询参数。订阅认证、刷新、撤销、目录与推理的 HTTP 请求和其他供应商一致，由 reqwest 按系统及环境代理设置选择连接路径，不单独配置代理或强制直连。代理不改变官方 HTTPS 目标、证书校验与禁止重定向的要求。解码记录 `slug`、`display_name`、`visibility` 以及服务端声明的上下文与能力；界面按官方顺序展示 `visibility = list` 的模型，选择与调用只接受该账号最近一次成功官方目录准入的 `slug`，不以内置名单或手工填写扩大权限，`visibility` 非 `list` 的成员不出现在新会话可选目录，也不主动调用隐藏模型。目录先以账号资格决定集合与顺序，再按 `slug` 合并内置元数据（价格参考、阈值、安全能力与用户元数据覆盖）及既有启用状态。换账号或注册变更清理对应目录身份，同一注册内的刷新不串用资格缓存；已授权注册的最后成功快照遇暂时错误可标记陈旧后继续使用，新注册首次查询失败时不得用本地名单填补，权限失效、退出或注册变更不得沿用旧快照。成功目录剔除失去资格的模型，历史引用保持可读，下一次调用明确要求重新选择模型。普通 API Key 与其他兼容端点的目录机制保持现状。

MiniMax 使用官方标准 `GET /models`。该目录只提供模型标识等基础元数据，不声明推理、输入限制或费率。内置定义与官方标准费率按账号绑定的区域提供，接入地址与该区域一致时费率生效。M Plan 默认保留标准估算，超额策略和用量未经确认时实际费用保持未知；官网标为旧款的模型可作为在线成员保留，并不因此成为内置或推荐项。聊天使用 `max_completion_tokens`，同一轮工具回传时重放该轮的 `reasoning_content` 与工具调用。其官方缓存自动命中，`prompt_tokens` 已含 `prompt_tokens_details.cached_tokens`，命中部分单独按缓存读取价格计算。

模型清单中的音频能力与当前登录渠道分开判断。内置 [GPT-6.3 Astra](https://developers.openai.com/api/docs/models/gpt-6.3-astra) 与在线模型复用同一份 Responses 音频编码声明。

模型基础提示词可由同账号的手填模型定义或内置目录提供。账号应用在线目录时忽略 `model_messages.instructions_template`，实时查询和已保存的在线目录缓存遵循同一规则。基础提示词的选用顺序见 [20.6 提示词配置](./20-config.md#206-提示词配置)。

展示名称依次采用本账号显式填写的 `display_name`、在线名称、同账号内置名称和原始 `model_id`。没有手动名称时，在线 `display_name` 或其协议别名明确提供的非空白值优先，即使该值恰好等于原始 `model_id` 也原样展示；仅在在线未提供名称、为空或仅含空白时回退内置名称。字段是否由在线明确声明与解码器的默认名称须区分，不能仅凭名称与 ID 相同判定缺失。不改变有效名称的大小写、空格或标点，不根据模型 ID 猜测命名，也不得从其他账号补齐名称。此规则同时适用于新发现与既有成功缓存，直接账号查询和规范目录重建须保持一致；不重写在线观察、用户配置、路由或历史快照，模型身份与其他字段的合成规则不受影响。

账号模型目录将当前在线声明中带整数 `priority` 的模型排在前面，数值越小越靠前。同优先级和未标记成员各自沿用原有的 `model_id` 顺序，整个目录没有可用优先级时也沿用该顺序。优先级来自同一账号最新一次成功的在线目录，沿用 OpenAI 模型目录的字段语义。账号管理与会话模型选择使用同一顺序，会话仍按文本资格和启用状态过滤。

在线请求保留账号端点的反向代理路径、查询参数与鉴权头。发现操作总时限为 10 秒，响应体上限为 4 MiB，禁用重定向。兼容端点共用 Codex 富目录解码器，支持标准列表的协议可补充解释自己的计价单位或字段别名。各协议共享带币种和 token 价格区间的 `pricing.kind = "rates"` 结构。缓存保留发现的全部模型，调用方按用途筛选。

### 模型启用状态与统一选择资格

Native 账号的 `enabled` 是独立于单模型开关的执行准入条件，缺省为 `true`。禁用账号不修改凭据、目录、模型覆盖、保存的路由或预设；账号管理仍可查看和编辑。重新启用仅移除账号这一层限制。

账号配置通过 `catalog.models."<型号>".enabled` 保存按精确 `model_id` 标识的显式启用意图，`true` 表示强制开启，`false` 表示关闭。缺项时，模型层根据当前账号最后一次成功的在线目录解析默认值：在线成员与独立手填成员默认开启，在线目录中缺席的内置 ID 默认关闭。同 ID 的手动元数据编辑沿用该内置 ID 的默认状态。成功空名单也适用该规则。首次成功前或不支持发现时，使用内置声明并默认开启。查询失败保留上次成功目录及其默认状态。

线上缺席的内置项仍保留在管理目录中，用户可以从账号模型页开启。显式开关在来源变化、重启及模型重新出现后继续生效；覆盖本身不能创建未知成员，也不能保留已撤下的在线独有模型。管理页直接消费后端解析的 `enabled`。

对话模型的选择资格由**文本类型过滤**与**有效启用状态**先后叠加决定：
1. 首先筛选最终合并结果同时支持文本输入（`text` input）与文本输出（`text` output）、且无相互矛盾的容量声明的模型；
2. 再排除账号已禁用的全部模型，以及启用账号中单独禁用的模型。

会话选模、智能体预设和子智能体分发查询与实际派发共用该资格入口。禁用保存生效后，后续使用该账号的模型请求在发送前读取最新准入状态并报告账号已禁用；已驻留会话及同一轮后续调用不能绕过检查，已发出的请求不被强制取消。冷恢复和新派发同样不使用禁用账号。保存的选择保留为不可用，不自动替换。单模型禁用同样保留原选择，并拦截新轮次、冷恢复激活与派发。

### 选模参考资料与账号计费类别

- **只读选模资料**：模型目录可附带与协议能力及系统提示词分离的只读参考资料（包含简短定位、适用任务、局限性，以及来自官方文档、独立基准测试或社区反馈的出处、核验日期与测量条件）。内置参考资料严格绑定具体目录型号，不按名称模糊匹配，也不作为系统提示词发送给模型。带有数值分数的基准测试必须同时注明非空的评测集版本与推理强度档位，不将不同口径拼凑为综合总分。
- **双维计费与账号实际计费策略（`billing_policy`）**：每次模型调用独立求值两个正交维度——**标准费用（`Standard`）**与**实际费用（`Actual`）**，所有单价与金额均采用精确十进制 `Decimal` 表示，绝不跨币种换算，也不允许标准与实际互为 fallback 或将 `Unknown` 静默视为零。标准费用始终依据模型目录官方标准费率（`StandardTariff`）与用量评估，用于跨模型/跨账号横向资源消耗对比，不受订阅制或不计费影响；实际费用依据账号实际计费策略 `AccountBillingPolicy`（`metered` 含可选 `tariff` 费率来源、`subscription` 含显式超额策略 `overage: unknown | included | metered`、`noCharge`、`unknown`）与服务商上报费用联合评估。Native 与 ACP 账号均支持省略字段时的自动推导（仅官方规范模板与规范端点匹配时自动推导，自定义端点保持 `unknown`）及手动显式覆盖，且「清除覆盖恢复自动」与「显式设为 `unknown`」严格区分。订阅制在 `overage = unknown` 时实际费用保持 `Unknown`，仅在显式 `overage = included` 时记为已知零（`Zero`）；原生线程累计读数通过 `UsagePricingSummary` 独立暴露 `standard` 与 `actual`（含单次分项及独立反事实 `cache_savings` 参考值）。

### 上下文窗口、自动压缩阈值与远程压缩

设置和调用使用同一份解析结果，数值单位均为 token。

- 最大上下文取 `max_context_window`，缺失时取 `context_window`。两者都缺失时保留未知，允许发起文本调用。
- 默认自动压缩阈值全协议（Gemini、OpenAI 及兼容协议等）共享同一解析实现，均以 `context_window`（缺失时取 `max_context_window`）乘以 9 再除以 10 向下取整作为 90% 安全上限：
  - **内置模型及命中内置 ID 的目录成员**（含在绑定内置目录的账号中用 `catalog.models` 仅做同 ID 微调的成员）：当存在显式 `auto_compact_token_limit`（如内置 Gemini 4 的 `512,000` 或在线字段）且同时已知上下文窗口时取显式值与 90% 上限的较小值；未声明显式值时取 90% 上限；两者皆缺失时不启用自动压缩。
  - **在线发现但无内置对应的模型，以及非内置手动配置模型**：未显式声明 `auto_compact_token_limit` 时，采用 `256,000`（`DEFAULT_FALLBACK_AUTO_COMPACT_LIMIT`）作为默认回退阈值——若已声明上下文窗口，则取 `min(256,000, floor(window × 9 / 10))`（若 90% 向下取整为 `0` 则保持不启用）；若上下文窗口未知，则直接取 `256,000` 并保持 `context_window` 未知，且不将该回退值回写进用户配置文件。若显式声明了 `auto_compact_token_limit`，则遵循显式值（已知上下文时仍受 90% 安全上限约束）。
- 用户可按账号和模型保存正整数阈值，最大为最大上下文的 90%（含边界，向下取整）。新阈值超限会提示修改。目录之后降容会约束生效阈值，保留用户原设置。删除覆盖即恢复当时的目录默认。最大输出只描述一次生成的输出限制。
- **请求期冻结**：每次模型调用在请求准备阶段将已解析的 `context_window`、`max_context_window` 与 `auto_compact_limit` 一并冻结到请求及结果回执中，历史记录解码时若缺失这些可选字段则保持为未知，绝不读取当前目录或当前配置回填历史。
- **账号级远程压缩**：阈值决定何时压缩，账号策略独立决定如何压缩。Model 在绑定时按当前线协议、经过验证的资源能力和账号策略统一解析，手动、自动与 SDK 共用已冻结的决策。变更于下次绑定生效，不改变在途请求。
  - 官方 OpenAI 资源的 API Key 和 ChatGPT 订阅共享 Responses 压缩策略。`auto` 按资源能力选择，官方资源默认使用原生压缩，未知兼容资源使用文本摘要。`enabled` 强制尝试原生压缩，`disabled` 使用文本摘要。非 Responses 沿用文本路径。
  - Anywork 在本地决定触发时机，按[官方显式压缩指南](https://developers.openai.com/api/docs/guides/compaction#request-compaction-with-an-explicit-trigger)发起请求。订阅复用[正常推理入口](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference)并遵循[订阅限制](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)，不添加 Codex 专用请求头。原生压缩和文本摘要都会消耗用量。
  - 切换本身不触发压缩。遇到原生压缩不支持的输入附件，`auto` 可使用文本摘要，`enabled` 明确失败并保留历史。原生请求失败不自动改发摘要请求；已观测用量仍归实际调用。
- **原生 checkpoint 与回放**。订阅使用活动连接发送原生压缩触发项，前缀匹配时只上传新增条目。API Key 路由通过 HTTP 发送带压缩功能头的请求。仅在请求成功终止、收到唯一非空加密压缩项且历史修订仍匹配时提交替换。回放需匹配原账号、凭据隔离身份、模型和协议。切换压缩策略不改变来源，关闭原生压缩后仍可回放匹配的历史。实际压缩方式以完成回执为准。
- **换模型后继续会话**。新模型无法读取原生压缩项时，下次发送先沿[当前会话保留的压缩路径](17-studio-storage.md)还原对话，遇到此前的文本摘要即复用它。逐次核对压缩项和保留消息，去掉重叠记录，用当前指令和运行事实重新准备请求。多次压缩之间可能因旧记录已不在活动上下文而复用局部记录 ID（例如任务回执）；还原时只给较早的保留副本分配恢复身份，当前活动记录身份保持不变。新的任务回执身份包含写入时的上下文修订，避免跨压缩复用。恢复只使用目标模型。目标窗口能容纳时直接重建，达到压缩阈值时用目标模型生成文本摘要，可产生多次用量。旧账号不发起推理，旧模型的加密推理、私有签名和检查点均不进入目标请求。路径缺失或不一致时停止发送，提示切回原模型、新开会话或手工恢复。摘要失败或取消保留原上下文。

#### 迁移计划的线上算例

2026-11-23 用同一账号的在线目录核对了下面三条记录。三者均未给出更低的显式压缩值。下表数值单位为 token，属于当次观测，后续同步会重新计算。

| 模型 | 目录 `context_window` | 最大上下文 | 默认压缩阈值 | 用户可设上限 |
| --- | ---: | ---: | ---: | ---: |
| `gpt-6.2-astra` | 272,000 | 872,000 | 244,800 | 784,800 |
| `gpt-6.2-sol` | 500,000 | 872,000 | 450,000 | 784,800 |
| `gpt-6-luna` | 272,000 | 872,000 | 244,800 | 784,800 |


## 6.8 模型可调参数

推理强度（`effort`）由型号声明。模型目录维护候选值、显示名称、默认值和请求写入规则（`wire`）。角色路由只保存选中的候选值。

- **声明结构与选择优先级**：每个参数声明包含参数名（如 `effort`）、可选显示名、有序候选值列表、可选默认候选值以及按候选值索引的静态写入规则表。生效候选值的选择优先级依次为：有效的用户显式选择 > 配置默认值 > 模型声明默认值 > 候选列表首项。若模型未声明 `effort` 参数，则角色路由中的对应选择必须为空，最终请求体亦不注入任何默认推理字段。
- **点分路径写入与移除规则**：每条写入规则由 `set` 列表（形如 `reasoning.effort`、`thinking.type` 的嵌套点分路径及目标字符串值）和 `remove` 列表（待移除的点分路径）组成。组装请求体时按点分路径逐层写入或移除 JSON 字段，移除不存在的字段时静默忽略。

在线目录、账号补充的候选值和手动型号共用实际调用协议的参数映射。供应商适配器可以指定该协议使用的字段和启用思考所需的请求选项，账号显式提供的 `wire` 优先。Gemini 目录中的 `thinking` 只声明思考能力，不能据此推断支持哪些强度。仅声明能力时，按协议选项发送 `includeThoughts`，不写入 `thinkingLevel`。

各厂商协议的 `effort` 线协议映射规则如下（本文为唯一权威源）：

| 厂商协议 / 模型系列 | 候选值域（`candidates`） | 字段写入规则（`set`） | 字段移除规则（`remove`） |
| --- | --- | --- | --- |
| Gemini GenerateContent | 型号声明的字符串 | `generationConfig.thinkingConfig.thinkingLevel` = 选中值 | — |
| 通用 Chat Completions | 型号声明的字符串 | `reasoning_effort` = 选中值 | — |
| OpenAI Responses | 模型有效声明的候选集（内置源自协议 crate 的 Rust 声明，在线源自 API） | `reasoning.effort` = 选中值 | — |
| DeepSeek | 模型有效声明的候选集（内置源自协议 crate 的 Rust 声明，在线源自 API） | `reasoning_effort` = 选中值（存在 `effort` 时固定注入 `thinking.type = enabled` 作为基础请求体） | — |
| 智谱通用模型 | `none` / `enabled` | `thinking.type` = 选中值 | — |
| `GLM-5.2` | `none` / `high` / `max` | `high` / `max`：设置 `reasoning_effort` + `thinking.type = enabled` + `thinking.clear_thinking = false`；`none`：设置 `thinking.type = disabled` | `none` 时移除 `reasoning_effort` |
| `GLM-5.3` / `GLM-5.3-Flash`（通用 Chat API） | `low` / `high` / `max` | 三档均设置 `reasoning_effort` + `thinking.type = enabled` + `thinking.clear_thinking = false` | — |
| `GLM-5.3` / `GLM-5.3-Flash`（Coding Plan Responses） | `low` / `high` / `max` | `reasoning.effort` = 选中值 | — |
| MiMo | `disabled` / `enabled` | `thinking.type` = 选中值 | — |
| MiniMax 内置聊天模型 | `low` / `medium` / `high` / `xhigh` / `max`（默认 `max`） | `reasoning_effort` = 选中值，保持 adaptive thinking；推理输出使用 `reasoning_content` | — |

内置模型的候选值按思考强度从弱到强排列，在线发现的候选集保持服务端返回的原始顺序。内部摘要类辅助请求（如会话自动生成标题）复用探索智能体（`explorer`）路由所绑定的模型，并固定选取该模型候选列表的首项（最轻量档位）。

### 会话速度档位

速度（`service_tier`）选择同一模型的服务档位，与推理强度独立。提速可能影响额度或费用。同一账号的在线目录通过结构化 `service_tiers` 声明有序候选，`id` 是选择和发送的精确值，`name` 是可选展示名。`default_service_tier` 只在命中候选时作为目录元数据。共享目录按记录中的声明读取，厂商专有目录由对应适配器解释。账号登录方式、厂商标识和 HTTP／WebSocket 连接方式本身不决定候选。缺失字段不创建候选，显式空列表撤回该模型的候选。模型名字、套餐、旧 `additional_speed_tiers` 和其他账号的目录不参与合成。请求层只接受该字段的固定顶层写入规则。

选择标准速度时，请求不携带显式档位。显式选择需要命中该账号模型的候选，并随该次请求绑定冻结。会话保留已撤回的保存值，下一次请求准入时要求重新选择。Responses HTTP、Responses WebSocket 和 Chat Completions 的完成请求将选择写入顶层 `service_tier`，例如 `priority`（Fast）或 `ultrafast`（Ultrafast）。目录升级后首次刷新获取完整正文，失败时保留上次成功快照。请求值与上游实际处理档位可能不同。[OpenAI Fast](https://developers.openai.com/api/docs/guides/fast-mode) · [Ultrafast](https://developers.openai.com/api/docs/guides/ultrafast-mode) · [Responses WebSocket](https://developers.openai.com/api/reference/resources/responses/websocket-events)

模型性能统计按调用发出前冻结的**请求**速度档位归组，不读取响应的 `service_tier` 来决定样本归属。适用的请求未选择加速即为标准；不适用的调用与没有历史请求档位证据的调用均不得归入标准。实测速率和时延用于计算组内指标，不参与归组。样本保留及分组见 [17](./17-studio-storage.md)。

## 6.9 模型家族预设与完整助手回放

### 模型家族预设

内置目录使用 `ModelFamily` 共享能力、截断策略、可调参数与基础请求体。各供应商按型号声明差异、标准身份和标准费率。`ModelFamily::instantiate` 分别生成调用配置与计价资料。推理和自动审查使用相同的调用身份，目录记录的获取时间和排序变化不会引起模型重新绑定。

### 完整助手回放（Assistant Replay）

Responses、Chat Completions 和 Gemini 的回放收集层按协议保留原始条目或正文，不按累计字节数截断或拒绝回放。Responses 已完成条目替换同一身份的待完成条目，并与带身份的结束事件输出核对。传输缓冲和实时输出的资源预算由各自的所有者管理。

模型完成响应中的回放数据（`AssistantReplay`，挂载于 `CompletionResponse.replay`）是独立于最终回答正文与界面展示投影的冻结事实：
- **协议保真**：Responses 协议按原始 `output` 顺序完整保留消息、阶段标识（`phase`）、推理项、工具调用身份及参数原文；Chat Completions 协议保留可见标签解析前的完整助手正文（其完成态展示项由同一标签解码器从完整回放派生，区分 `commentary` 与 `final` 通道，但展示层段落身份不反写回模型回放）。
- **单点提交流转**：仅成功完成的子尝试在通过校验后随线程上下文提交至内存，供后续常规请求、摘要生成、原生压缩与输入容量估算直接消费；失败、取消或被拒的候选输出不进入已提交历史。持久化助手回执只保存一份原生回放，运行时校验使用的重复原生上下文项不写入上下文存储；既有历史中的该可选字段仍可兼容读取。Responses 的 HTTP 与 WebSocket 模式共用同一套原生历史转换逻辑；仅当「上次完整请求输入 + 已提交输出按下一次请求规则转换后的条目」恰好构成当前请求输入的精确前缀时，WebSocket 才启用增量续接（设置 `previous_response_id`），其余情况发送完整的出站上下文。
- **Responses 出站历史**：保留本地原始输出。请求按回放区间直接输出原始条目并跳过其语义投影，避免同一助手内容重复发送。请求只携带正文所需的文本和阶段信息，去掉输出文本的逐词概率、解析缓存并清空引用明细。与 Codex 及官方输入项投影一致，省略推理项中不含 `reasoning_text` 的空 `content`、输出专用 `status`、`created_by`、`parsed` 和 `parsed_arguments` 等非输入字段。纯文本消息、含原始参数的函数调用和含原始输入的自定义工具调用省略额外的加密输出副本。托管搜索的 `search` 动作保留查询，省略结果和来源列表。推理与压缩检查点保留续接所需的加密状态；单个助手回执包含超过 64 条或合计超过 512 KiB 的异常加密推理项时，只有实际上传该回执时才省略其加密推理，保留明文、工具调用和结果。同连接的有效引用保留服务端状态，额外比较原加密项指纹，防止可见正文相同的不同回执错误续接，正常回执仍完整回放。WebSocket 缓存的上一响应按相同规则转换后参与前缀比较，续接失效后的全量请求也使用该转换。
- **跨模型与跨账号隔离校验**：只有来源账号、连接隔离命名空间、协议适配器、线协议和模型均相同才按原协议回放私有内容。兼容族不能单独授权跨来源回放。

## 6.10 提示词缓存（Prompt Cache）

### 稳定指令前缀与工作上下文追加

- **稳定指令前缀**：由统一组装的基础指令、智能体角色指令、工作模式指令、平台与全局受信规则以及稳定的技能目录共同构成。工作区与项目文档（如 `AGENTS.md`）保持捕获时的用户/运行时事实归属，不会因为参与前缀复用而提升为系统级受信指令；每轮激活的技能与推荐信息写入当轮规范上下文，不插入历史记录之前的固定前缀。
- **隐藏工作上下文快照**：模型可见的工作上下文（working context）在内容发生变化时，以隐藏的用户角色（`user-role`）运行事实快照形式追加到对话历史末尾。资源包只提交自己负责的事实来源，其他来源留在当前上下文。内容未变化时复用内存中已冻结的记录，内容清空时追加显式失效声明。同一轮次内的多次状态更新同样采用只追加（append-only）策略，保留模型此前已观察到的请求前缀。上下文压缩时先移除旧的工作上下文快照，再将最新状态注入压缩后的新窗口。证据账本（Evidence Ledger）与会话笔记的完整正文不进入模型上下文。
- **工具计划线协议指纹**：工具定义由每步冻结的工具计划提供，其与缓存的关联仅通过工具计划的线协议指纹（wire fingerprint）表达——即将实际发送的全部工具规格按模型可见名称排序，并对 JSON Schema 递归采用确定性字段顺序后计算的规范散列值；注册表修订号、分组标识或内部执行器代次均不参与散列。DeepSeek 依赖服务端隐式共同前缀匹配，不发送 `prompt_cache_key` 或断点标记。
- **对话缓存归属**。宿主在创建执行线程时确定 `CacheScopeId`。普通会话和只收到任务或摘录的子代理各用自己的作用域。完整对话分支可继承来源的有效作用域，也可选择独立作用域，详见[分支与恢复](16-core-contracts.md#1611-空白-agent-的渐进接口)。主调用与压缩共用该归属，重试、冷恢复、工具或指令修订不主动轮换。标题生成和工具审核按实际 Thread 和用途单独隔离。
- **出站缓存键**。对于启用显式键的 Responses 请求，`pl-model` 结合账号、连接隔离、模型、Wire API 和作用域生成 64 字符散列。宿主传递逻辑作用域，模型固定 body、参数 wire 和原生压缩材料不得覆盖解析结果，冲突在请求捕获和网络之前报错。历史路由身份独立计算，不随分支变化。线程身份、权限、调用计量和诊断仍归实际执行者。

缓存能力声明仅控制客户端是否发送显式提示，`none` 不表示关闭服务端自动缓存。`open_ai` 与 `open_ai_compatible` 适配器对自定义地址和无模板账号也默认启用 Responses 缓存键。HTTP 和 WebSocket 使用同一规则，Chat Completions 不发送该字段。显式账号声明优先，网关拒绝字段时保留原始错误，不自动去键重试。共同前缀仍须匹配；缓存键不能保证命中率，也不是会话历史或权限隔离机制。OpenAI 的不同模型代际对键的路由及计量语义不同，真实对照应记录完整缓存读写和实际费用，不把发送字段当作收益证明。

缓存实测复用产品的真实模型调用与[统一实验方法](./24-testing.md#2414-官方无头工具与界面设计对齐)，不保留专项示例程序或第二套预算系统。执行前明确账号、模型、缓存方言、对照输入、输出上限、次数及费用授权；显式缓存键与隐式前缀的对照分别命名，不向不支持的方言发送缓存键。需要线协议证据时通过 `ANYWORK_WIRE_CAPTURE_DIR` 捕获最终请求，结合真实用量及独立费用账本核对，保留兼容服务额外计入指令、未知用量和未完成对照的事实。发送缓存字段或模拟请求通过都不证明真实命中收益。

### 上下文压缩与超窗恢复

系统在每次采样前估算完整物化请求的词元数：当达到当前模型路由的生效压缩阈值（`auto_compact_limit`），或服务端上次返回的实际词元用量已达阈值时，触发版本化的上下文替换（Compaction Replacement），随后将当前工作上下文重新注入新窗口。压缩过程严格保持工具调用与工具结果的配对完整性以及当前用户任务描述。

若服务端明确返回上下文超限错误，模型适配器保留原始错误并将其归类为 `ContextLimit`；Core 只凭运行时授予且不可重复消费的恢复资格执行一次强制压缩，后续生成保持原逻辑请求身份及剩余重试预算。压缩成功且输入确实缩短后，准备流程可刷新输入与工具绑定，但即使结果仍超过自动阈值，也不再自动压缩一次。若压缩后上下文未缩短、再次触发超限、用户取消或压缩调用自身失败，则轮次明确终止，不重复消费用户输入或重跑已完成的工具。原超限失败始终保留；压缩执行、保存或输入未缩短的修复原因独立附加，不能覆盖原类别、请求标识与诊断，压缩自身用量仍须保存。

切换账号、协议或模型时，按 [Pi 的消息转换规则](https://github.com/earendil-works/pi/blob/ef8965ac9fc1b4ba27907802bd32530f7467f21f/packages/ai/src/api/transform-messages.ts) 为目标请求投影当前有效历史，不向旧模型请求交接摘要，也不改写原记录。新供应商可以看到原文和工具结果。按每条响应的保存来源分别判断，不以最近一次选择代表全部历史。

- 异源助手消息只保留公开正文、工具调用和结果，去掉可读及加密推理、签名和私有协议字段。按目标协议同步转换调用和结果 ID。跳过失败或中止的残缺助手消息，不重放未完成参数。
- 调用与结果之间的系统消息延至结果后；到下一条助手、用户消息或末尾仍缺结果的调用仅在请求内补 `No result provided` 错误，不重跑工具或写入虚假结果。
- 目标不支持视觉时，有授权位置的历史用户图像仍能通过工具访问。没有位置端口的历史图片、历史工具图片和失效的旧位置只保留文字占位，不披露内部存储路径。
- 按目标窗口估算和正常压缩。既有文本摘要继续可用；若必要历史仅有不兼容的私有检查点，无法从留存事实无损恢复，则保留原件并在发送前明确失败。

### 6.10.1 上下文准备与指令修订

- **冻结预览与最近工具批次保留**：输入容量检查基于包含本步待消费输入的冻结预览执行，而压缩仅替换已提交的历史记录（准备期间新到达的消息留待下一步处理）。压缩结果在生成摘要的同时，完整保留本轮最近一次工具调用批次及其执行结果、当前用户任务与显式派发输入，使模型可直接依据刚获取的执行证据继续推理，无需为核实摘要而重复调用查询工具。
- **指令更新策略（前缀替换与历史追加）**：有效系统指令的发送角色与更新方式由已解析的协议分发策略决定。仅当目标模型明确声明支持完整快照历史覆盖（如 DeepSeek Anthropic Messages API 的 `in-history` 能力，归属 `api_capabilities.anthropic_messages`）且端点接受当前发送角色时，才在历史中追加携带修订号、内容散列与替代关系的指令快照；当前 DeepSeek Responses/HTTP 绑定及未知能力模型默认采用**前缀替换**策略，即在指令变化时直接更新首部系统指令，不保留已废止的旧版权限、角色或模式规则。宿主将最后投影的路由身份与指令更新策略保存在会话扩展中，在候选准备提交时一并原子更新。
- **上下文估算**。校验账号和模型、工具计划、输入前缀以及对应助手记录的身份。匹配时使用服务端最近的总用量，加上未上报的尾部。服务端未声明已计入推理时，补计最后一条用户输入和已测输出边界之前的旧加密推理。边界失效或缺失时按本次目标模型的完整投影重算，原生回放和语义副本只计一次。加密推理按每项 `max(0, 3 × 密文字节数 / 4 − 650)` 估算内容字节，再按每 4 字节约 1 词元向上取整。检查点按每 12 字节约 1 词元估算。未知媒体开销标为下界。异常回执只有在可复用连接能引用时才计其隐含推理。
- **压缩请求的容量**。请求预留输出和摘要指令开销。整段不适用时，优先按对话切分，单轮仍过长时在完整工具批次之间切分。后段携带上段的检查点或摘要。只有一个已读工具批次单独超限时，允许在压缩输入副本中保留旧结果文本的首尾并标明省略。原件、参数、结构化结果和最新未读批次保持完整。单项仍放不下时明确失败。全部成功后只提交一次替换，途中失败或取消保留原上下文，每次发送独立结算。原生检查点额外保留完整用户文本，预算不超过 64,000 词元和自动阈值的三分之一，优先保留开头任务，再从最近的输入向前选取。
- **容量拒绝**。推理 POST 的 HTTP 413 进入超限恢复。强制压缩提交与再次发送前，在无附件的 Responses 请求上验证目标协议投影的输入确实缩短。文件上传错误单独处理。

## 6.11 联网搜索（Web Search）与账号边界

Native 的联网搜索以 Lua 业务工具装配。OpenAI 独立搜索接口（`/alpha/search`）提供 `web_search`。DeepSeek 官方工具接口提供 `deepseek_web_search` 与 `deepseek_web_fetch`。多个已启用的独立后端和 MCP 服务可以并存，通过 `api` 查询各自的调用签名。

### DeepSeek 语音服务

本地候选只证明账号和端点满足配置要求。启动、展示和选模型不额外发起付费语音请求。使用时区分鉴权拒绝（401/403）、支付限制（402，`permissionDenied` 且 `details.reason = speechPaymentRequired`）、端点不支持（404/405）与限流（429，`overloaded`）。不通过解析供应商错误文本判断原因。

桌面语音是账号提供的两项独立服务，不是对话补全、附件或智能体工具。DeepSeek 的 `/models` 并不列出这两项服务。Studio 按服务类型和显式账号投影候选，不往聊天目录添加模型，不把 `audio` 模态当作转写或合成能力，也不向接口传 `model`。凭据、端点前缀和禁止重定向、自动重试的策略复用 DeepSeek 工具客户端；不使用搜索服务的账号仲裁。只发送本次用户主动选择的录音或回复正文，不附带上下文，不留音频、正文、凭据或原始错误响应供诊断。

- [语音识别](https://api-docs.deepseek.com/zh-cn/guides/asr/)：16 kHz 单声道有符号 16 位小端 PCM 在内存封装为 WAV，停止后以 `multipart/form-data` 的 `file` 提交到 `/v1/tools/asr`。最长 120 秒，文件最大 8 MiB，完整结果取 `text`，静音可能无文本。
- [朗读](https://api-docs.deepseek.com/zh-cn/guides/tts/)：`POST /v1/tools/tts` 只传 `text`、`voice_id`、`format = "pcm"` 和 `filter_markdown = true`。限制 10,000 计费字符及 64 KiB 请求，逐块播放 24 kHz 单声道 16 位小端 PCM，最长 30 分钟。取消要停止读取和播放；已开始返回后断流同样是失败，不能把部分播放当作成功或自动重发。

### 独立搜索服务规划与 DeepSeek 工具客户端契约

OpenAI 独立搜索沿用当前轮发送给供应商的模型标识（含 `api_model` 覆盖），前缀区分大小写且必须是 `gpt-`。其他模型使用 `gpt-6-luna`，设置页也以它作为无会话时的默认搜索模型。搜索优先使用声明 `/alpha/search` 且有可用凭据的当前账号，其余候选按账号 ID 排序。账号目录用于补充输出上限和判断显式禁用状态，搜索服务实际接受的模型以端点响应为准。DeepSeek 独立搜索直接调用原生工具端点。

OpenAI 内置目录已移除 `gpt-5.5`。现有路由保留已保存的模型标识，当所属账号没有该模型时显示为不可用。供应商在线目录及用户显式添加的模型仍由所属账号管理。

同一 Thread 的 OpenAI 独立搜索请求共享会话标识。后续的打开、查找等命令可在服务端引用先前的搜索结果。

DeepSeek 搜索与抓取客户端位于公开模块 `pl_model::protocol::deepseek::tools`：
- **端点构造与请求规范**：基于账号 `base_url` 移除末尾 `/` 及单层 `/v1` 后，分别拼接 `/v1/tools/search` 与 `/v1/tools/fetch`（若地址指向 `/anthropic` 兼容端点则直接报配置错误；覆盖非官方规范 `base_url` 时默认撤销继承的 `DeepSeekToolsApi` 能力，须显式声明方可启用）。请求仅发送 `Authorization: Bearer <key>`，不跟随重定向、不自动重试，默认整体超时 60 秒、默认单次返回上限 `count = 10`（允许范围 `1..=50`），固定 `need_content = false`。发起请求前严格校验查询词非空且不超过 128 个 Unicode 字符、抓取 URL 非空且不超过 8192 字符并含有效主机名。
- **响应解析与无损取证**：严格校验 `results` 数组结构，将 `date` 映射为 `published_at` 并按 `url` 首现去重。已完整接收的响应正文一律通过 `ToolsError::observed_response()` 留存进不透明历史载荷（若非合法 JSON 或非 UTF-8 字节则以 Base64 封装保留），对外错误消息截断至 512 字符以内且严禁包含凭据。`pl-tool` 层对搜索与抓取结果统一应用 12,000 字节的模型可见输出预算截断。

### 托管搜索回放

旧 Native 记录及独立协议使用方的 `web_search_call` 可由原协议解码与历史呈现读取。原始条目随响应帧保存，读取历史不会给新的 Native 请求添加托管搜索工具。

## 6.12 计量与价格

### 单次调用计量与吞吐速度口径（TPS / TTFT）

单次模型调用的规范计量结果（`InferenceAccounting`）包含服务端用量报告、完整性标志、计价状态与冻结的价格快照。无论调用成功、失败、截断或取消，均保留已收到的服务端用量（Chat Completions 必须消费末尾独立的 `usage` 数据块后方能终结），未收到报告则保持为未知。

用量样本是否已终结由 wire 事件显式交付（`ModelStreamEvent::Usage { usage, terminal }`），与请求是否成功分别记录。终态失败帧携带的报告可以是终态样本；成功但没有收到报告不能标记为终态用量。累计帧更新报告及其终态标记，累积器、Current、完成结果与逐次账单原样保留这一事实，不按成功状态或 token 非零推导；终态也不补齐未知的 token 维度。

客户端性能指标严格定义如下：
- **调用终态发布**：实际发出的每一次模型请求在终态冻结用量、价格和计时，并通过绑定到所属 Agent 执行实例的统计写端交付给唯一统计服务，由调用库唯一 writer 落账。重试直接按照模型的恢复决策继续。受理失败或存储不可用时，该 Agent 的统计健康标记缺口。实时吞吐仍使用独立的传输观测通道，且只作为 Agent 快照中的当前执行状态，不入账本、不参与金额与累计。

- **总响应耗时**：从产生最终结果的传输尝试（transport attempt）发出请求开始，至收到归一化终止事件为止；取消、空闲超时、直接传输错误或缺少终止事件的 EOF，则在执行器实际观察到该 attempt 结束的边界冻结终点。已收到终止事件时不改写原终点（透明重试的每次子尝试独立使用单调时钟计时，不混入失败尝试、退避等待或工具执行耗时；终态后的展示与落盘开销不计入）。
- **首内容延迟（TTFT）**：从同一传输尝试起点至客户端首次观察到非空文本、推理或工具参数内容为止。首次通过完整工具参数完成项交付的内容也构成观测，但必须区分增量观测、完整工具项观测与历史来源未知，不能冒充供应商生成首 token 的时刻。元数据、空增量、工具名称与无内容终态不构成观测；重复完成项不重置首内容边界。终态补齐首次交付工具内容时，观测可与总响应结束重合。首内容后耗时由 `总响应耗时 - TTFT` 派生，仅作诊断展示，不作为吞吐率分母；没有内容边界时保持未知。
- **平均输出吞吐率（TPS）**：仅采用服务端上报的输出词元数（含未逐词元流式下发的内部推理词元，不重复累加，亦不用输入词元或字符/字节数估算），表示**包含首字等待在内的客户端实测平均输出吞吐率**（参考 [sub2api 的含首字等待输出速率定义](https://github.com/Wei-Shaw/sub2api/blob/8f2cbb53d9d1c40e1865b07ac460571f7d4c48de/frontend/src/utils/latencyHealth.ts#L79-L91)）：
  $$\text{TPS} = \frac{\text{输出词元数} \times 1000}{\text{总响应毫秒数}}$$
  多样本聚合吞吐率必须使用成对加权公式 $\frac{\sum \text{输出词元数} \times 1000}{\sum \text{总响应毫秒数}}$，禁止对单次速率做算术平均或单侧累加。平均 TTFT 仅在已知首字延迟的有效样本上独立求均值。

统计服务是这些计量事实的消费者而不是第二个解释者：Native 终态直接由原始回执派生，用量、完整性、计时、模型身份与请求速度档位原样取自回执，`record_id` 即物理传输子尝试的 `inference_id`（同一 domain request 的多次重试各有独立账本行）；协议字段、用量校验与 `service_tier` 归属由 `pl-model` 决定，统计服务不重新解析协议，也不按当前价目表重新定价。费用来源统一采用双维 `UsageCosts`（独立承载 `standard: CostAssessment` 与 `actual: CostAssessment`，区分 `Amount`、`Zero(reason)` 与 `Unknown(reason)`，以及 `Estimated` / `Confirmed` 证据语义）：单条终态完整冻结当次请求期的标准与实际评估结果，显式不计费或订阅套餐内含记为已知零（`Zero`），未定价、缺少用量或未知策略保持 `Unknown` 而不是零；按 Agent／会话／全局的账本累计费用统一由 `pl-studio-statistics` 按范围读取已提交明细并归并为 `CostSummary`，与线程实时读数 `UsagePricingSummary` 保持边界分离，互不回填。Native 样本进入实测证据总体，上述吞吐率与聚合公式由与 ACP 共用的纯 reducer 实现；ACP 不再产生正文估算，既有估算独立保留，不参与模型排行。

主推理、标题和压缩共用模型执行器产生的计量事实，辅助结果转换不得丢弃已测得的计时，也不得在产品层重新包围投影或保存过程计时。成功、失败、取消、拒绝与中断保留真实终态及已收到的用量；原始报告中的总量不能被推导值覆盖，只有缺少总量时才允许另行派生。辅助调用的费用与调用身份同样进入所属 Agent 的统计，不覆盖前台执行的实时速度。通用用量分析与累计边界见 [16.7](./16-core-contracts.md#167-用量计量与调用回执)，统计身份与终态幂等见 [16.7](./16-core-contracts.md#统计身份与终态幂等)，持久化与来源诊断见 [15](./15-session-storage.md)，按 Agent 的费用读模型见 [18.2.2](./18-studio-state.md#1822-统计观察与不可变读取)。

主推理、标题、工具自动评审与压缩共用逐次结算入口。调用开始时绑定所属 Thread、调用身份、用途和唯一交付端口；持久化调用缺少可靠保存能力时，在首次网络发送前拒绝。独立非持久调用须显式选择内存交付，持久化装配不能被该选择降级。开始后的执行器只调用已绑定端口，不在每次结算时重新选择保存模式或按正文观察端口决定交付优先级。

一次实际发送收束为一份包含结果、已知用量、完整性、冻结费用和副作用证据的尝试记录，再交原 owner 受理与保存。成功、失败和取消共用该收尾；失败尝试经原 Thread effect 与 writer 确认该次提交后才允许再次发送，不能把 trace、内存受理或无关保存水位当确认。受理幂等、旧身份核验与关闭责任遵循 [16](./16-core-contracts.md)。保存失败保留原件、已知消耗和原供应商原因，停止恢复；评审失败仍拒绝工具执行。

是否发生推理尝试由请求交给 HTTP／WebSocket 传输执行的边界明确记录。此前的认证、请求头或捕获准备失败，以及认证等待期间取消，保留原错误但不生成推理结算、不增加推理次数。已交给传输的连接或握手失败仍是一笔真实尝试，用量未知时保持未知；不能按错误文案、类别或阶段名称反推是否发送。

新的模型调用只由逐次记录增加累计消耗，终态不补造账单，也不以已转交标记选择另一条计量路径。最终成功结果仅引用对应尝试记录更新当前上下文及响应速度，不能覆盖前序失败消耗。各 Thread 的自身摘要与会话总览可见时机遵循 [15](./15-session-storage.md) 与 [17](./17-studio-storage.md)。

压缩前移除旧工作流、计划及计划正文的运行时快照，避免把过期阶段写入摘要。压缩只替换开始时已提交的历史前缀。提交时若原前缀仍在，按原顺序接回期间追加的记录，合并运行时信息的更新与清除。扩展变化时根据最新状态重建指令、工作流、计划及写入操作，保留新加载或重新激活的技能。摘要、追加记录、当前事实及成功回执一次提交。

若原历史已撤回或改写，丢弃旧摘要，保留最新历史及已结算压缩消耗，报告冲突。容量恢复同时保留原超限错误。禁止因提交冲突重新发起收费压缩。尚未获得压缩结果的普通准备仍可按原规则刷新依赖。

活动与历史汇总均消费每次样本的 `usage_is_terminal`：字段齐全的中途累计报告仍是不完整消耗，保留已知计数及冻结费用，后续成功不能清除前次的不完整性。已有样本但缺少终态报告通过 `NonTerminalSample` 诊断表达，产品 JSON 使用 `nonTerminalSample`；客户端只展示该事实，不从计数齐全推导完整性。旧账单没有尝试元数据时保留未知，不补造终态标记或缺失 token。

`InferenceTiming.firstOutputSource` 明确区分 `incremental`、`completedToolInput`、`unobserved` 与 `legacyUnknown`。来源与首内容时刻作为同一观测保存；宿主只透传执行器测量，不根据响应内容、调用 ID 或历史耗时补造来源。完成项首内容观测与终态重合时允许首内容后耗时为零。

### 本地费用估算与历史账单不可变性

模型公开标准价格由 `standard_tariffs` 列表承载，每张 `StandardTariff` 独立保存币种、官方来源、核验日期与 `ModelPricing` 规则。多币种价表不混入同一张表的长度阶梯。账号实际计费策略 `billing_policy` 与公开参考价独立；增加官网 USD 表不能改变原账号的实际计价币种、订阅覆盖或扣费语义。每个内置型号应提供可核验的美元参考价。只有参考用途的价表标记 `reference_only`，不参与实际计费。内置型号的具体单价属于目录运营数据，不在设计文档保存静态价格快照。

外部模型的公开参考资料与可执行路由分离。服务身份及精确模型值共同决定能否引用标准价格和选模资料；只允许有来源依据的别名及档位映射，不按名称近似匹配，不因有价格而增加可选模型。已知档位变体复用基础型号价格。组合模型按角色列出参考价格（例如 [Antigravity Orchestrator](https://antigravity.google/docs/models/#orchestrator) 的规划模型和默认执行模型），实际组合和消耗比例可变，不发布虚构的整轮单价。外部账号的 API 对标价只供比较，资料缺失保持未知，不参与对端实报金额结算。

`pl-model-types` 是价格规则和费用计算的共同所有者。选模、目录展示及调用结算共用同一解析入口，按币种、服务档位、输入/输出长度与请求时刻解析适用费率；时段按官方声明的时区和边界匹配，不使用 UI 本地时区猜测。上层只传条件、消费已解析结果，不再实现另一套时段倍率或阶梯判断。普通输入、缓存读取、缓存写入的互斥或累加规则遵循对应供应商契约；没有匹配价表或缺少必要用量时保留未知，不以第一项、最低价、相似型号或跨币种换算补齐。

目录 DTO 的 `standardPricing` 发布价格表列表；自动选模列表的 `officialUsdPerMtok` 和详情的 `officialUsdPrice` 共用同一解析器，只发布当前查询时刻、输入与输出 token 数均为零时解析出的官网 USD 基准单价。同批比较采用同一时间基准，详情返回解析时刻与必要有效期；时段切换后的查询重新解析。零 token 是基础阶梯的匹配条件，不是将所有模型的总费用算为零。选模不估算未来上下文或总费用，也不假设必然命中缓存；长上下文实际加价不包含在此参考基准中，模型上下文容量仍按任务真实要求检查。无适用 USD 表时官方报价保持未知，不回退本币数值。显式型号可单独声明 `reference_usd_per_mtok` 用于候选比较，详见[候选模型查询工具与上下文预算](./12-collaboration.md#候选模型查询工具与上下文预算)。该字段只保留在目录条目，不进入推理模型、标准费率、实际计费或历史账单。

每次物理请求（含重试）使用自己的发送时刻与冻结计费材料。结果返回后，使用该请求冻结的价格规则、账号计费策略及最终真实用量解析长度阶梯和单价，保存最终费率、匹配条件与费用证据；响应跨时段不按完成时刻重新定价，调用期间目录更新不替换冻结规则。需要供应商最终用量才能确定的条件在结算时求值，不能借用当时最新目录。现有账本与统计读取保存的快照，不另建历史价格重算路径。

`TariffSnapshot::snapshot_id()` 标识完整冻结快照内容，而非仅标识价格规则。标识由版本标签与完整快照的序列化内容求哈希得到；其中 `resolved_at` 保存该物理请求的开始时刻，因此即使费率相同，不同解析时间也属于不同快照内容。相同完整内容的标识稳定，未写入快照的账号标识等调用元数据不参与身份。账本以该标识为主键去重，不能从哈希中排除已保存的解析时间，否则不同调用条件可能共用同一键而丢失快照证据。价格规则身份与完整快照身份分别承担规则追溯和冻结证据存储职责。

计量结果明确区分「显式不计费（`noCharge`）」「价格或用量不足（未计价）」「已估算费用」与「估算为零费用」四种状态。所有已持久化的历史记录直接读取调用时冻结的账单快照（绑定 `(account_id, model_id)` 复合身份，并以推理强度 `effort` 作为二级细分维度），后续模型下线、目录来源切换或单价调整均不会触发历史账单重算。会话自动生成标题等无独立上下文的内部辅助推理，其冻结账单归入所属根线程的内部账单并随累计费用一并原子提交，但不覆盖主会话的上下文窗口用量。

## 6.13 图像生成协议边界

图像生成属于账号端点的外部服务能力，由目录声明图像协议方言、生图模型标识前缀（slug prefix）与首选模型。生图工具的注册可用性由三项条件共同决定：**目录声明了该服务能力**、**当前在线观察名单中存在匹配前缀的生图模型**、且**账号凭据可正常解析**；任一条件不满足时不向模型注册生图工具，观察名单或凭据更新后通过热目录刷新动态重规划（见 [09](./09-tool-runtime.md)）。

后端模型选择按账号稳定顺序执行：若在线名单中存在声明的首选模型则直接锁定，否则解析模型标识前缀后的语义化版本号 `N[.M[.P]]` 择优录取（高版本优先 → 无变体后缀优先 → 字典序）。请求直接发送至账号 `base_url` 拼接方言路径，仅携带提示词、模型名与可选背景模式（尺寸、质量、张数交由服务端默认处理），且只接受内联 Base64 图像响应。

图像生成作为线程后台任务运行：调用受理后立即返回运行中回执，生成完毕后将图像经由工具媒体归档写入资源库与时间线，并通过邮箱在后续轮次准入时交付终态结果。配套的**图像展示工具**仅从当前冻结上下文已有的类型化附件或 `image/*` 资源引用中提取已归档图片，生成带说明文案的独立时间线卡片（这是唯一不依赖当前对话模型具备图像输入能力的界面图片附件来源）。

Native 的 `run_code` 声明为文本（含可选 `--! args=raw` 与 `--! arg NAME` 原始文本参数段）。支持自由文本工具的 Responses 使用 Custom，其他端点通过唯一字符串字段 `input` 原样传输，不经额外 JSON 解码。重放使用原始调用种类、标识及载荷。
