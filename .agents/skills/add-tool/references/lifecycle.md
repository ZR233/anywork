## 生命周期与执行边界

Host MCP 暴露工作区工具时，复用普通会话的独立作者、冻结工作区/执行端口和必要任务基础，
不要在 MCP handler 中重写命令、文件或 Git 算法，也不要构造 Native Thread/Turn 来借工具。
目录及执行绑定同源，非 JSON 输入只在传输边界做原文适配。受理后的任务、进程、捕获与归档
必须由真实成员 owner 持有并参与关闭；MCP 断开只结束观察，不等于业务取消或退出。
本机 ACP cwd 与 SSH 业务路径分开，具体契约见 `design/28`，不把提示词或工具前缀当作沙箱。

MCP 输入投影使用统一策略而非工具名特例：JSON 保留完整 schema，必要封装以及 Text/Grammar
使用声明的 `input` 载体；保留 `$defs`、`$ref` 的原根作用域和严格未知字段检查。先完成静态
适配，再做唯一句柄擦除；声明准备失败不能消耗活实例。结果保留原业务失败及已观测输出，
不公开私有错误链，不因传输、编码或归档失败重执行工具。

Host MCP 同时投影作者 content 与 data。错误的结构化诊断通过 `_meta["io.anywork/error"]` 传递。外部 MCP 若只有失败文本，适配层保留该文本作为原因。存在 data 时，JSON 对象直接作为 `structuredContent`；数组、标量和显式 null 使用协议要求的对象载体 `{"result": data}`。输出 schema 按同一形状投影并保留作者 schema 的独立引用根。普通 Native 协议读取 content，Hosted 程序调用读取 data 与配套 schema；缺值保持缺值，文本保持原文。实际错误状态和授权由宿主决定。

工作区、命令、路径、文件权限、LSP、MCP、SSH 与归档由工具后端负责；文件许可不隐含 exec/Git/MCP 权限。CallContext 由宿主分配，参数不扩大能力。

Handle 不可 Clone、不实现工具 trait、不在 Drop 自动关闭。原 core owner/lease 负责停止准入、等待在途、catch execute/close future 构造与轮询、收束拒绝候选，并保留 close 失败的原实例重试；不能以强引用计数替换显式 lease 计数，不在注册锁内 await/IO/外部回调。

MCP 固定原 server/raw name/generation/turn lease，已接受请求继续等待并保存结果；close 只释放该工具租约，不 shutdown 共享 runtime。媒体先归档精确字节，失败保存收到结果与原错误，不重发调用。hosted 工具由 model 处理，无本地占位 executor。
