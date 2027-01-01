# 22 - SSH 远程开发

## 22.1 架构边界与实例生命周期

SSH 是本地产品运行时选择的执行位置。Flutter 仅展示类型化产品快照；`pl-tool::remote::SshManager` 管理系统 OpenSSH、认证、资产引导及连接；`pl-remote-helper` library 提供统一 `Executor / Command / Child`、目标路径、流式文件与 HTTP。同 package 的 binary 在远端以前台 `--stdio` 运行，不保存 Thread、模型、工具注册、Git 工作树租约或授权策略。

原生宿主或受控观察可通过 `StudioRuntimeOptions.ssh_config` 传入既有 `SshConfigFile::at` 句柄；同一文件同时用于服务器目录解析和 OpenSSH 的显式 `-F` 参数，不依赖改变 `HOME` 推断 OpenSSH 会读取哪个文件。省略时保留用户默认配置及 OpenSSH 默认选项行为。该句柄是进程启动依赖，不是新的用户配置文件格式，也不能由模型工具覆盖；目录、认证、辅助进程上传及重连继续由原 `SshManager` 持有。

多个 Thread 可以共享同一 SSH 物理通道与 server，但各自持有独立的 MCP client、协议会话及 stdio 进程，不能因共用服务器而合并 Dart 项目根或调试状态。连接关闭后，旧 MCP 会话明确失效；用户显式重新连接后，新操作绑定新的执行器，不重发结果未知的进程启动或工具调用，不静默转到 Host。关闭一个成员不关闭其他成员的 MCP 或共享通道。MCP 层的错误分类、重连接口及会话状态重置见 [09](./09-tool-runtime.md#96-mcp-能力声明thread-独占运行时与轮次租约)。

每个运行时内的服务器别名至多有一条活动 SSH 连接和一个前台 server。并发 Connect 共享同一个初始化结果，单个观察者取消不取消其他观察者。稳定执行阶段的一条 SSH stdio 承载一条 h2 连接，多个 Thread、工作区、MCP、LSP、Git 与 CLI 共享它；首次平台探测和资产上传仍使用短期引导进程。引导 shell 可以 exec 进入 server，server 不被业务程序替换。

执行器不持有默认工作区。工作区只绑定具体 `{ executor, root }`，Thread 拥有自己创建的 Child、协议运行态和临时目录。关闭一个 Thread 或 MCP 不关闭其他 Thread 共享的 SSH。旧句柄固定绑定创建它的具体连接，连接关闭后永久失效；显式新建连接不能恢复或替换旧句柄。

连接所有者在接纳可用执行器时通知该别名的业务观察者，在撤销准入时清除该代次。Native 工具刷新以这条通知取得精确代次的工作区绑定，安装前复查该代次及其存活状态。重连到同一 SSH 地址也会产生新的执行器身份。界面状态可以稍后发布，工具刷新独立完成。

状态为 `disconnected → connecting → ready → closing → disconnected`，连接或握手失败为 `failed`。不提供自动重连、接续、租约、心跳、h2 PING 监视、输出回放、操作去重或结果追索。网络故障发现跟随 OpenSSH；业务期限与连接存活独立。显式重新连接创建新 server，不重新提交旧操作。SSH 断线事件的 recoverable 表示用户可以恢复连接。时间线显示「设置 → SSH → 重新连接」，不显示自动重试进度。恢复后从会话重新打开文档，旧文档链接不能沿用新连接。

SSH EOF、SSH 退出、h2 致命错误或 Disconnect 使 owner 一次进入 Closing：停止准入、取消准备与 I/O、终止仍持有的直接子进程并回收。客户端和 server 各自从观察到关闭起最多等待两秒；客户端超时保留已登记的本地清理 owner，不能宣称远端清理完成。server 超时从同步 main 对 runtime 执行零等待关闭并以非零码退出，避免 runtime 析构无限等待阻塞 I/O。SIGKILL、机器故障、不可中断内核等待及自行脱离的后代不提供全部回收保证。

## 22.2 传输、流控与文件

本地和远程 helper 按规范化的 Git 公共目录协调操作。关联工作树共享同一准入边界，安全的只读操作可并行，修改独占；已启动的操作持有准入直至实际结束，不因调用方停止等待而提前放行。

一次 Hello 精确核对私有 wire 版本 **4**、helper 构建、目标 OS/arch、home、初始目录和 shell；不传完整环境或恢复身份。版本不符在业务请求前失败，不降级。一次登录 shell 环境采集用于目标 PATH 与工具链初始化，与已删除的 session attach listener 无关。每条命令继承目标执行器冻结环境，再施加 `env_clear/env/env_remove`；不复制桌面环境，不改变全局 cwd 或环境。

进程启动及根退出使用一条主流，stdin/stdout/stderr 各用独立原始字节流，kill 使用独立控制请求。h2 负责多路复用和流控；普通准入 240、控制保留 16，server 同时流上限 256，每流窗口 64 KiB，连接窗口 32 MiB。真实 reader、writer、pump 与未归还流控引用持有许可，EOS 不提前释放未读 reader。公开 AsyncRead 实际交付字节后归还已 poll 的 credit。慢输出、文件或 HTTP 消费不阻塞另一进程的根退出和终止请求。

连接驱动不等待消费者、磁盘或子进程。根退出与输出 EOF／捕获完成独立保存；后者失败不覆盖已知根退出。业务退出码 255 与本地 SSH 退出码分属不同 owner。spawn 错误区分明确未启动、已启动与结果未知。单次参数、文件、非零退出或流取消不关闭共享连接；副作用操作不自动重试。

文件元数据与小型描述有界，内容使用双向原始字节流。read/read_dir 增量返回，目录项支持换行等 UTF-8 名称，非 UTF-8 明确失败。宿主浏览游标持有真实 reader 与至多一个待交付条目；server 不设工作区或游标服务。取消 next 不丢失已读取但尚未交付的条目。

write 必须显式 finish 才校验长度、flush 和发布；flush 不发布，shutdown 返回 Unsupported。ReplaceAtomic 与 CreateNew 使用同目录临时文件，分别原子替换或排他发布；取消或不完整传输保留旧目标。Append 允许留下已写前缀。响应丢失可能发生在发布之后，只报告未知。单执行器复制一次在目标端完成，递归复制不跟随符号链接，复制链接项本身；其他重解析点明确拒绝；跨执行器由产品泵送 reader 到 writer。Overwrite 合并目录并保留无关目标项；FailIfExists 在目标 OS 发布时排他拒绝已有目标，rename 跨设备明确失败，不降级为复制再删除。排他重命名复用目标系统能力：[Linux renameat2](https://man7.org/linux/man-pages/man2/rename.2.html)、[Apple RENAME_EXCL](https://developer.apple.com/documentation/foundation/urlresourcekey/volumesupportsexclusiverenamingkey)、[Windows MoveFileExW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefileexw)，底层不支持时保留原始错误。

wire v4 新增 `/git` 和 `/git/result`。每个前台服务仅属于一条连接，在该连接内保留至多 32 个操作回执，容量不足时淘汰已完成项。执行请求与查询分开，重置流后客户端只查询原编号。新连接、已淘汰的回执或无法确定的执行结果均不得触发自动重发。服务端按执行器绑定解释路径，阻塞调用持有许可至实际返回，查询不等待该许可。持久化的工作树意图仍由原产品所有者维护。

wire v3 为跨执行域大文件断点续传新增窄目标端原语（`begin/status`、`read-range`、`write-chunk`、`commit/abort`），全部长度与偏移使用 checked `u64` 支持任意大小文件（>4 GiB / 10 GB+）：单写者按 `{transferId, writerEpoch, expectedOffset, length}` 向受控私有 staging 顺序写入并分批持久化检查点（与目标端 `sha2 0.11.1` 可序列化 `Sha256` 内部状态绑定，正常提交 O(1) 校验标准整文件 SHA-256 免重读 10 GB）；同卷排他发布前写入可校验意图、发布后记录 `Published` 回执，丢 ACK 核对身份重建回执或返回 `UnknownPublication`；仅允许目标端文件事务元数据落盘，helper 仍不保存 Thread、凭据、业务授权或独立后台任务。文件 DATA 传输窗口与并发配额独立于普通控制流缓冲，确保不饥饿并发 MCP/LSP/进程控制。

补丁文本由工具层在单一入口提取可选 `*** Domain: <domain>` 路由头并剥离后，将不含路由头的干净补丁一次送至目标执行器，由共享 `pl-patch` 算法按顺序执行；`pl-remote-helper` 等单目标执行后端收到任何 `*** Domain:` 路由头必须显式拒绝（不升级 helper 线协议版本，不静默忽略或二次路由）。16 MiB 请求和 1 MiB 报告分别预检；不提供跨文件事务。产品按 `(stable_endpoint_identity, canonical_target_path)` 持有协同写锁（并观察取消），预检 Add/Delete/Update 和 Move 两端的只读约束及显式 `writablePaths`（不因路径位于工作区外而跳过 `writablePaths` 检查），返回有序报告或结构化部分失败，并仅向绑定同一物理执行器且匹配订阅根目录的 LSP 监听器发送变更通知，不重放。已经开始的 native I/O 由登记任务持有并等待，取消观察不丢弃在途系统操作。

HTTP 在选择的执行侧由 reqwest 发起，使用该侧 DNS、代理、TLS 和 token 环境。状态码、多值原始头和响应体交给 MCP；显式 Authorization 优先。Host 默认仅同源 307/308，SSH 默认不重定向。JSON 可复用有限字节，流式请求不整份缓存。合法提前响应可停止未完成上传并保留完整响应；取消本次交换不关闭共享连接。

## 22.3 工具装配与 SSH 配置

模型使用相同工具名称与结构。SSH 原生会话同时装配默认 `workspace`（远端目标机）与 `host`（Studio 宿主机）两个执行域，并经 `TargetInfo.arch` 透传远端真实架构；`tools.exec`（`domain` 字段）与 `apply_patch`（`*** Domain:` 头）共享同一多域能力，且都不附加“禁止越出工作区”的范围封锁。普通命令、stdio MCP、LSP、ACP 及通过命令执行的 Git 使用受管 Child（远端 MCP 通过 `WorkspaceExecutionBinding` 与统一 stdio 启动准备挂载到同一绑定）；server 不解析 MCP/LSP。内部文件后端（`apply_patch`、项目指令与临时目录）通过同一个 `ExecutorWorkspaceFileBackend` 操作各执行域（SSH 远端工作区与 `<Studio home>/host-workspaces/<ws-key>/<thread-key>/` 彼此独立），命令归档通过同一个执行器 reader 只保存已确认的原始前缀。Thread 配置、所有权、媒体与可靠存储仍由产品持有。

Windows 本地 `TargetPath` 的相对路径投影按完整组件比较，并识别同一盘符或 UNC 卷的常规与 verbatim 前缀。长文件的 canonical 结果可能必须保留 `\\?\`，即使工作区根可以简化；比较不改变实际 I/O 路径、不折叠文件名大小写或 `..`，仍须先执行原有物理路径与链接边界校验。

桌面本地文件路径与 Windows 规则的统一分层见 [30](./30-local-paths.md)；SSH 目标路径仍按本节规则由目标执行器解释。

### `~/.ssh/config` 管理块读写契约

SSH 服务器列表直接读取并解析用户的 `~/.ssh/config` 文件；新增、修改与删除受管服务器时，以带标记的管理块原子写回该文件，未触及的内容（含原始注释与行尾换行符风格）逐字节原样保留。管理块采用以下定界符包裹 `Host`、`HostName`、`Port`、`User` 与 `IdentityFile` 指令：

```sshconfig
# BEGIN anywork server: <alias>
Host <alias>
    HostName <hostname>
    Port <port>
    User <user>
    IdentityFile <path>
# END anywork server: <alias>
```

`Host` 别名即服务器的唯一身份（创建后不可改名，必须为非空单词元且不含通配符或否定字符）。配置解析遵循 OpenSSH 的首次匹配语义（每个关键字取块内首次出现的值，`HostName` 缺省回退为别名）；包含通配符、多模式或 `Include` 指令的复杂条目不进入可选列表，用户手写的普通 `Host` 条目以只读方式展示，编辑与删除仅对 `anywork` 管理块开放。新建别名若与文件中已有 `Host` 冲突则自动分配无冲突后缀；运行时内部发起的 `ssh` 调用仅传递 `Host` 别名，端口、用户名、私钥与跳转配置（`ProxyJump`）全部交由系统 OpenSSH 根据配置文件解析，运行时不维护第二份连接参数。

### 冻结端点与工作区

持久 SSH profile、规范项目路径及具体活动 Executor 是三个独立事实。工作树、审查绑定与清理须同时核对原端点和路径，旧句柄不能通过别名自动查询新连接。审查的只读归属核验复用原连接，不主动建连、上传或创建模型授权；原连接不可用时明确拒绝。普通显式创建、恢复与用户重新连接仍可创建新的执行绑定。

Native 与 ACP 装配复用 SSH backend 已解析的 `WorkspaceExecutionBinding` 和执行环境。命令、补丁、Git、LSP 与传输使用这一组物理工作区事实。传输登记共用原端点、规范根、会话身份和取消边界，续接仍须验证原端点和根。Native 可继续提供独立的 Studio 宿主执行域，ACP 的本机协议工作目录只服务协议进程。

SSH 项目支持 local 与 worktree；后者在远端用户主目录 `$HOME/.anywork/worktrees/<thread-slot>/<repo-name>`（子智能体位于 `children/<child-slot>/<repo-name>`）中建立受管 Git 工作树，宿主消费 helper `TargetInfo.home` 并经 POSIX 绝对路径校验，不再写入远端项目仓库内的 `.anywork/worktrees/`。历史遗留的远端仓库内旧工作树在升级启动时不连网，仅标记 `PendingRemoteMove`，在首次显式打开/激活时按冻结绑定按需迁移，或在直接归档/删除时就地清理。租约与生命周期按 [12.5](./12-collaboration.md#125-git-工作树worktree生命周期与故障恢复)，归档快照与清理按 [17.16](./17-studio-storage.md#1716-会话归档与临时数据清理)。离线不表示目录不存在，失败保留原责任；不以递归目录删除兜底 Git 移除，也不清理未知目录或用户原件。

持久远端项目、租约与端点比较使用标准 POSIX 绝对路径，由 `normalize_remote_absolute_path` 验证；命令与文件参数则交给所选执行域绑定 Executor 的 TargetPath，不在桌面折叠 `link/..`。操作只在目标端解析现有路径或祖先。执行域（`domain`）仅选择目标机器，不再保留 `CommandAccess`（`WorkspaceOnly` / `HostGranted` / `HostApproval`）或 `allow_workspace_escape`；专用工作区文件工具继续遵守真实 `Confined` 边界，`apply_patch` 与 `tools.exec` 不设越出工作区限制但仍严格执行只读约束、显式 `writablePaths` 写纪律与存在目录校验。普通路径检查与操作之间仍存在文件系统竞争，不宣称提供沙箱。

SSH 固定使用 `-T/-x` 与建连超时，不注入 ServerAliveInterval/ServerAliveCountMax，用户 OpenSSH 配置继续生效。应用关闭先等待依赖 SSH 的工具、MCP/LSP 和生产者，再关闭 SSH owner。顶栏外部终端是用户独立启动的交互会话，不承载本协议、不随 Studio 退出终止。SSH 项目技能与桌面只读用户／系统来源的合并规则见 [10](./10-skills.md)。

## 22.4 凭据、路径与持久化

钥匙串和临时文件操作在阻塞执行环境完成，不跨这些操作持有全局密码表锁。同别名的凭据读取、替换与删除保持有序，不允许迟到读取恢复已删除的密码。

系统直接调用 `PATH` 中的系统 OpenSSH，完整复用用户的 `ssh_config`、`known_hosts`、`ProxyJump`、`ssh-agent` 与显式配置的代理转发（agent forwarding）：
- **密码凭据存储与 `SSH_ASKPASS` 非交互注入**。认证支持 `ssh-agent`、公钥文件及可选的 SSH 密码。持久密码使用与模型供应商 API 密钥共用的操作系统凭据库 `CredentialStore`，账户键名为 `ssh:<alias>`。会话密码保存在 Studio 进程内存。编辑支持 `Preserve`、`Replace` 和 `Clear`。有可用密码时，OpenSSH 通过受控临时 `SSH_ASKPASS` 脚本和该子进程专属的环境变量取得密码。
- **凭据撤销顺序**。删除受管主机时，Studio 在别名锁内先校验管理归属，再清除系统凭据，最后提交配置删除。清除失败时保留原配置与授权以便重试。凭据已清除且配置写入失败时，Studio 撤销旧工作区域的授权、退休原连接并返回文件错误。认证结果只在发起尝试仍持有当前缓存身份时更新凭据，失败时恢复该尝试之前已确认的值。
- **免密优先探测与服务端认证方式判据**：每次建立连接固定遵循“免密优先”顺序——先以 `BatchMode=yes` 非交互探测 `ssh-agent` 与公钥文件（含默认私钥、`IdentityFile` 与 `ProxyJump`）；若免密探测成功则直接完成连接，不弹出密码输入框。仅当免密探测以认证失败结束，且 OpenSSH 失败诊断 `Permission denied (<methods>)` 表明服务端接受密码类认证（方法列表包含 `password` 或 `keyboard-interactive`，或方法列表缺失）时，才通过 `StudioError` 的 `details` 字段（`sshErrorKind: "authenticationFailed"` 与布尔值 `sshPasswordOffered`）通知 GUI 弹出密码输入框；若服务端仅公布 `publickey` 等非密码认证方式（`sshPasswordOffered: false`），GUI 不弹出密码框，而是就地提示需配置密钥或 `ssh-agent`。前端与 SDK 仅消费这两个类型化字段，不解析 OpenSSH `stderr` 原始文本。
- **打开远程项目窗口契约**：Studio 的「打开远程项目」窗口绑定 `~/.ssh/config` 中的一个 `Host` 别名，仅接受该服务器上的绝对 POSIX 目录路径（不解析 `~`、相对路径、`ssh://` URI 或 `user@host:path`）。目录导航与手动输入路径均须先经 `browseRemoteDirectories` 获取权威目录列表；仅当路径已验证且与当前输入一致时才允许提交给 `openRemoteProject`，并在目录刷新及显式选中意图采纳该权威项目后才关闭窗口。浏览与打开操作严格串行化，失败时保留窗口与用户输入供原地修正重试。
- **产品数据库结构与历史迁移**：Studio 数据库不设独立的 SSH 服务器表，远端项目通过 `projects.ssh_alias` 可空列直接引用 `~/.ssh/config` 中的 `Host` 别名（本地项目按 `path` 唯一，远端项目按 `(ssh_alias, path)` 唯一且保存权威 POSIX 路径）。在数据库版本 `v20 → v21` 升级时，启动协调器先备份产品库，再将旧 `ssh_servers` 表中的记录幂等迁移为 `~/.ssh/config` 管理块，并在同一事务内将 `projects.ssh_server_id` 重写为最终别名后删除旧表。

## 22.5 辅助进程资产构建与随包分发

`pl-remote-helper` 编译为去除符号（stripped）的静态链接 `musl` 可执行文件（覆盖 `aarch64-unknown-linux-musl` 与 `x86_64-unknown-linux-musl` 两种 Linux 架构），由 `cargo xtask` 独立构建并使用 `zstd` 压缩后随 Flutter 桌面发行包分发，不嵌入 Rust 桥接动态库内部。Windows 与 Linux 的 CMake 构建脚本将资产安装至应用可执行文件同级的 `data/remote-helper/<target>/` 目录下，每个目标架构包含 `pl-remote-helper.zst` 与 `pl-remote-helper.metadata.json`（采用 `camelCase` 记录 `target`、`workerProtocolVersion` 与原始可执行文件的 `sha256` 摘要）。

随包资产仅服务远端 server。本地执行器使用相同 native 实现直接创建业务进程，不要求 PATH 中存在 helper，也不为本地 MCP、LSP 或 ACP 再启动监督 helper。

- 宿主根据可执行文件位置解析随包资产并显式注入。缺失、解压失败、架构／协议／摘要不符时明确失败，不回退 PATH、开发目录或网络下载；未使用远端能力时不因此阻断本地启动。外部模式可用于开发与验证，由显式资产适配器提供远端构件。
- **按内容摘要幂等上传与原子发布**：远端目标架构由 `uname -s` 与 `uname -m` 穷尽映射。连接建立后，核心层先探测远端架构，请求宿主适配器解压唯一匹配的辅助进程字节流，并上传至远端共享资产目录 `$HOME/.anywork/remote-helper/<version>/<digest>/`（若该摘要下已存在可执行文件则直接复用，免去重复传输）。每次上传在目标目录内创建具备私有权限的独立临时文件，校验接收字节数等于完整资产长度后原子重命名发布，防止因连接提前中断而缓存截断残片；该目录仅存放辅助进程资产，禁止模型将其用作临时工作区（scratch）。

## 22.6 桌面只读网络盘

同一连接和根目录的并发挂载共享一次启动结果。启动中和已就绪的卷占用名额，失败不长期占位；后续独立请求可重新启动，不自行循环重试。目录创建不占用共享卷表锁。

桌面用户主动打开远程文档或映射工作区时，Studio 可为原 SSH Executor 与规范工作区根创建一个只读系统卷。同一根的活动会话共享卷，最多同时挂载四个项目。仅允许有完整工作区授权的非 confined 项目映射。别名、展示路径和历史记录不授予挂载权限。撤销最后一个使用者、原连接关闭、用户卸载或 Studio 关闭时停止准入并回收进程。新连接不能接管旧挂载。已读字节、系统缓存和已打开的应用句柄无法追回。

Rclone 以前台进程使用仅本机回环地址的独立 WebDAV 服务，每个卷用独立随机认证和并发限制。服务复用 Executor 的目录、元数据及带版本的分段读取，不新增 SSH 或远端监听。只接受读取请求，拒绝符号链接、越根和写操作。路径校验与目标文件系统操作间仍可能有竞态，不能作为沙箱。Windows 使用 WinFsp 网络盘，Linux 使用 FUSE，macOS 使用 macFUSE。目录短暂缓存，关闭磁盘内容缓存，不保证与远端并发修改强一致。

普通消息、图片、归档和文件下载不经过挂载。聊天链接以当前工作区为基准，文档链接以原文档所在目录为基准。工作区 Markdown 卡片保留归档正文，SSH 来源只附带后端确认的项目内相对路径。打开时绑定当前连接，图片和文内链接按原文档所在目录读取，并重新校验工作区权限。从已校验的文档目录出发，前导 `../` 最多回到项目根，不折叠未经验证的 `子目录/../`。离线仍可阅读归档正文，没有可信来源的归档不推断目录。用户点击后才允许系统打开支持的文档和媒体。远端普通文件无法映射时可流式发布到 Studio home 下独立的 cache/opened/ 子目录，修改不会回写，退出时保留。原文件版本、连接或授权失效直接拒绝。桌面接口不会通过 HTTP 发布本机路径。

发布流水线在原生包归档前运行 `python3 .github/scripts/stage_rclone.py dist/anywork-release`，按平台验证固定版本的 ZIP 摘要和可执行文件版本，随包保留上游许可。开发时可在 `cargo xtask build-gui` 后执行同一命令，再用 `cargo xtask run-gui --release` 验证。未准备文件的开发包仍可使用独立副本。

验证系统卷时，先用 `cargo test --locked -p pl-remote-mount --lib --no-run` 获取测试程序所在目录，将该目录作为上述准备命令的目标，再运行 `cargo test --locked -p pl-remote-mount --lib system_volume_shares_reads_and_retires_on_revocation -- --ignored`。测试使用临时目录、真实 Rclone 和本机驱动，远端助手通过内存连接传输，无需已配置的 SSH 主机。
