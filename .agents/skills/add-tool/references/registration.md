## 准备、附着与注册

1. 独立作者使用领域上下文、结果与错误，宿主静态适配后再注册。返回原生 `ToolOutput` 或 `ToolError` 的适配器使用 `prepare_native_tool`。普通可序列化结果优先使用 `any_agent::binding::prepare_tool`。需要定制宿主上下文时使用 `prepare_json_tool`。原始领域错误默认交给 `ToolError::new`，只有明确的领域诊断或保密边界才另设错误映射。独立应用用 `typed::prepare_json`，无需依赖 core 或 RMCP。
2. 使用 `binding::prepare_registration` 先完成模型投影、原 opaque 声明编码和内部 ID 校验，再创建/移动服务实例。prepared adapter 的 attach 不失败，全部静态包装完成后只调用一次 `ToolHandle::new`；由 `PreparedRegistration::attach` 接管固定 `RuntimeTool`。core-only 消费方直接准备其不透明声明。
3. 所有控制、曝光、授权和调度 builder 仍在 Registration。内部 tool_id 与模型名不要求相同。消费实例的 registration 便利方法只能接收已准备材料，不能在错误路径 drop 活资源。
4. 在 StudioThreadFactory/Assembler 中显式装配根会话、子会话与恢复工具。每个 Thread 独占实例和命令管理器，共用物理服务使用隔离租约。Native 工具目录、执行绑定与事实通过 `InstallRuntimeBundle` 同时安装，从同一发布读取当前绑定。普通刷新复用仍有效的授权与物理租约，明确撤权后由原所有者取消并收束对应任务。
5. 可共享宿主工具进入所属能力家族的公共注册入口，由 Native/MCP 消费器准备各自投影并附着实例。新增工具不要再写一份 ACP 名称分支、参数 schema 或 execute 闭包；业务上下文只包含真实所需能力，Native 状态效果仍交原 owner。不要用假 CallContext 借执行入口，也不要在通用接口库增加产品注册表。

## Native Lua 程序输入

Native 的 `run_code` 作者声明为 Text，统一由模型适配层处理协议差异。宿主收到 `text/plain` v1 后无损传递源码，只解释文件开头的连续执行参数指令。程序用局部变量和 table 表达数据。新时间线使用 `builtin.run_code@3`，旧版条目走通用展示。普通工具继续使用各自的作者声明。

## 输出、失败与控制

- 作者通过 `ToolResult<C>` 交付结果。`data` 是程序值，`content` 是模型内容，`details` 存放界面和保存所需的附加材料。Core `ToolOutput` 承载这个结果和独立可信控制。`ToolData::Absent`、JSON null、空数组、空对象和字符串分别保留。作者在序列化类型中省略缺省的 `Option` 字段。明确返回的 JSON null 在 Lua 中为 `json.null`。展示契约和工具名称不修改程序数据。看起来像 JSON 的字符串仍是字符串。普通 native 工具在 Lua 中通过 `tools.<name>(args)`（或 Custom 文本工具 `tools.<name>(text)`）读写普通值；外部 `mcp__*` 工具通过 `mcp.call("mcp__...", json_text)` 以原始 UTF-8 JSON 字符串透传（静态载荷可用 Lua 长字符串，动态载荷用 `json.encode` 构造），输出由脚本的 print/return 选择，不反解正文或替换成原呈现。
- 失败从原始类型化原因生成一份 `ToolDiagnostic`。`ToolError::new` 和 `from_boxed` 保留已有 `ToolError`、错误类型、分类与已观察输出。参数解码器提供错误码和真实字段路径，业务作者可直接交付类型化诊断。直接调用、任务查询、Lua 和宿主 MCP 共用该诊断。适配层只添加各自拥有的调用身份、源码位置与传输信息。错误文案不用于分类，不为工具名称建立转发表。
- 已执行且有可检查业务结果的失败用 `ToolError::operation`。调用失败使用 `ToolError::new`，有已观察结果时通过 `with_output` 保存。状态由任务所有者提交。Lua 可检查业务失败结果，也可通过 `pcall` 观察调用失败。长错误原件可通过任务读取入口分页取回，失败预览先显示诊断。原文参数模式中的动态原因和路径只由授权的子回执持有。
- 嵌套调用消费 owner 提交后的 `ToolCompletion`，先判断真实终态，再读取可选 output 和原 typed error。取消／中断仍是错误，活跃父脚本可以从 `err.output` 读取部分数据；父脚本自己取消仍需退出并收束。没有完成事实的准入／提交故障不伪装成作者结果。
- 外部 MCP 的程序值只来自 `structuredContent`。`mcp.call` 成功有结构值时返回原始 JSON 字符串（含 `"null"`），无输出 schema 的成功回执缺结构值时返回 `nil`；已声明 schema 的成功回执缺值时明确失败。`isError=true` 保持调用失败，`pcall` 的 `err.output` 在有已观察结构值时为 JSON 字符串，缺值则为 `nil`；不能把协议 content record 冒充程序值。禁止为外部 MCP 保留 `tools.mcp__*` 旧表入口或普通 native 占用 `mcp__` 前缀。发现回执的调用形式和参数说明派生自同一份作者声明。直接调用 `api` 时用 `query` 搜索，或用 `full=true` 和 `ids` 读取声明。`run_code` 常驻入口独立于本次冻结的业务绑定数量。
- 私有后端错误在宿主边界保留原始 typed 值及显式受信访问入口；对外标准 source 链、序列化和 Debug 只含安全诊断。保留原始来源不等于把凭据或私有远端诊断沿错误链写入模型与历史。
- 普通 JSON helper 从业务返回值生成 JSON data 与默认 Text，复用共用呈现，不创建旧 `application/json@1` 结果信封，也不猜测 content/message/path。编码失败保留 JsonOutputError 的阶段与 serde source，明确可能已有副作用，不重执行。
- 后台完成通知只带事件类型、任务 ID、任务类别和终态。作者内容紧随通知交付一次。需要主动查询任务时，快照才生成有界预览；分页读取仍保留原件字节。
- 完整作者结果与实际 delivered_context 保留各自含义，等价内容可共享不可变材料。状态发布不能覆盖已保存的完成结果；有界缓存裁剪后通过原保存 owner 回读。预览、命令 capture 或临时路径不能冒充可靠资源，完整命令捕获由 `details.command` 接入资源保留。重开只读原保存材料，不调用当前渲染器。
- 图片通过显式 `ContextContent::Media` 交付，先依据已提交终态确认允许交付；取消、中断及调用失败的媒体保留在原件，不自动进入父脚本结果。普通 Resource 仅在脚本输出明确选择其 ID 时交付，不凭 MIME 自动展示；领域 Opaque 不猜媒体。需要专用产品呈现时，将明确详情交给所属 artifact，例如 `fileDisplay`。详情不自动进入模型上下文，不再把专用 JSON 回执编码成 Opaque 结果信封。
- 普通模型调用消费 content，Hosted 调用消费 data，必须依据实际 caller，不能用工具的 Hosted 资格替代。同一声明允许两类 caller 时一起验证；Responses 的 output_schema 仅约束字符串中的 JSON，普通内容可使用官方内容数组，不能靠放宽 schema 或解析正文规避协议边界。具体映射遵循 `design/06`。
- 结束 Turn、CAS、交互、发现、等待和取消必须显式注册授权并返回类型化控制。JSON 字段、名称、schema 或 MCP annotations 都不授予权限。Note/Todo/Skill 状态从 CallContext 冻结扩展计算候选，不维护第二份可写状态。
