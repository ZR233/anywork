## 作者与声明

- 独立工具按能力家族组成 crate，同家族命令用模块组织，自己拥有声明、校验、领域编排与结果，不机械为每工具造包；动态 MCP 与资源门面同家族，不按远端名称造包。家族与独立支持层不得传递依赖 core/model/Studio/`pl-tool`；家族专属支持内聚，真正跨家族共享才抽取窄支持层。用领域能力注入，不把 `CallContext`/`ToolOutput` 搬进接口库，也不把完整旧工具 execute 作为宿主回调。
- 普通 JSON 作者使用 `#[pl_agent_tool::tool_args]` 与 `#[pl_agent_tool::tool(name = "...")]`，或手写 `typed::TypedTool`；宏只生成参数派生与 RPITIT + Send 转发，不装箱、spawn 或赋予权限。工具可以持有业务服务，无需无关的 Debug/Clone/Serialize 约束。
- `ToolDefinition` 是名称、描述、完整 JsonSchema/Text/Grammar 输入和可选输出 schema 的唯一作者声明。静态 typed 与动态 Rust Args 共用 `typed::input_schema_for`，在绑定时生成一次；MCP 使用冻结的远端完整 schema。不在生产作者中构造 ToolSpec；`pl_model::completion::tool_definition_to_spec` 是唯一模型投影入口。
- 可编排工具明确声明真实程序值的输出 schema，包括可检查业务失败的形状。复用 `typed::output_schema_for<R: JsonSchema>()` 按序列化方向生成，与输入的反序列化方向区分；不得用任意对象声明兜底。输出声明描述作者数据，不描述任务台账、归档或模型文字。
- 静态 JSON 工具由类型化适配器从同一个 `Args` 生成声明并解码。动态绑定使用 `any_agent::binding::decode_tool_input`，需要原文的动态调用使用 `json_input_text` 后交给作者解码。共用 `typed::decode_json` 保留实际字段/索引路径、JSON 原因和文档末尾检查。Schema 生成不执行所有 JSON Schema 约束，业务检查仍在 handler。普通 flatten 和 map 遵循 Serde。共享业务结构需要严格拒绝未知字段时，用私有、非 flatten 的传输类型和 `From` 转换。
- exec 专属诊断、原始补丁、动态 MCP 和 ordinary/review finish 等特殊路径直接实现 `pl_agent_tool::Tool`，持有不可变 Definition，不增加第二套消费契约或宽泛参数兜底。

## 工具概要、详情和参数

- **概要**使用工具说明的第一行，写清对象、动作和选择此工具的理由。必要时写出会改变选用决定的主要效果，例如归档文件或停止子会话。用一句完整、独立的短句，最多 120 个 Unicode 字符。发现列表直接展示这一行。
- **详情**从概要后的新段开始。解释工具间的分工、调用顺序、结果使用方式、会影响操作的权限和副作用，以及常见恢复步骤。只有组合方式容易误用时才放一个小示例。
- **输入声明**由实际参数类型或动态协议生成。逐字段说明含义、来源、单位和缺省语义。必填、可空、范围、枚举和互斥应由类型、结构化声明和真实校验表达。可复制的调用形式由发现工具生成。
- **输出声明与错误回执**分别说明模型可读取的值与真实失败。输出值的字段、形状、单位和缺失值由结果类型定义。具体失败原因、参数路径和适用的修复建议由诊断回执提供。

`api({})` 返回分组和数量。按 `query` 搜索、`group` 筛选或 `ids` 精确查询均返回调用方式与参数摘要。按 `ids` 查询时加 `full=true` 返回完整说明、输入声明、输出声明和执行方式。第三方只提供长单行说明时，列表使用有界预览，详情保留完整原文。

类型化注册会在编译时校验 `TypedTool::DESCRIPTION`。直接构造内置工具声明时，对静态描述使用 `const { pl_agent_tool::checked_tool_description("概要\n\n详情") }`。需要按运行状态补充详情时，先校验静态概要，再拼接动态段落。外部协议提供的动态描述由发现列表生成预览。
