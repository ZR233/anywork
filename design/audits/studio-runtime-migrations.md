# Studio Runtime 旧格式迁移台账

第 02 阶段 [#728](https://github.com/ZR233/anywork/issues/728) 延续 [#727 的运行路径和计量台账](./studio-runtime-baseline.md)。工作从 #738 合并后的 `7f5de37ceb17224ff72811e8d4f294b7c4406cf1` 开始；比较基线随主线更新至 `d5685a4a05cc3ece7b12d585a5bbc03aa20280e9`，不把 #739 的集成测试变化归给本阶段。本文件用于追踪实现边界，不另定存储契约；契约见 [15](../15-session-storage.md)、[17](../17-studio-storage.md)、[20](../20-config.md)、[26](../26-timeline-content.md)。

## 升级所有者和正常路径

下文 Rust 路径相对于 `code/pl-studio-runtime/src/`。旧格式识别、转换和必要写入留在原资格持有者；冷读遇到需要维护的库返回真实错误，不导入、不修复、不以空记录替代。

| 数据与版本 | 有权升级的路径 | 原件、事务与正常入口 |
| --- | --- | --- |
| Native History 24 → 25 → 26 → 27，及 27 内部维护修订 | `studio/storage/history_migration` 交接 `history/upgrade`；桌面显式维护与既有会话写端准入沿原历史维护资格进入 | 保留备份、迁移标识和报告恢复；25/26 升级复用已有正文，保留事件身份与原有顺序。普通 `history` reader 只读取校验通过的 27，不解析旧表、不接续报告。 |
| v2 TOML checkpoint 与关联文件 → 既有历史升级链 | `studio/storage/legacy_checkpoint`，由恢复写端的维护准备调用；显式 History 维护不导入 TOML-only 会话 | 保留旧原件；已有 Current 时不从旧 TOML 恢复覆盖。冻结 v24 store 是迁移输入，不作正常查询兜底。 |
| `current.json` v1/v2 → v3 | 独占维护或执行恢复，经 Current owner 校验会话身份和资源引用；现役读写使用 v3 | 冷观察可把 v2 在内存中转成 v3，不写盘、不产生备份；v1 冷读仍拒绝。History 不从 Current 补造缺失事件，Current 也不从 History 补造恢复上下文。 |
| v2 布局 → 无版本号的 `data/` | `studio/startup/storage_layout` 的启动准备 | 继续隔离 v2 前会话，不导入、不启用；原件和迁移记录归原所有者。正常读写不回退到旧路径。 |
| `config.toml` → schema 35；Profile → v3；附属文档与凭据 | `config/schema_migration` 恢复 journal、准备转换并发布；按原顺序交付凭据和文件 | 保留候选原字节和 hash；恢复历史目标 journal 时不预先按最新布局重写。日常读写解码当前文件；Settings 等附属文档独立版本化。模型缓存的旧 JSON 表示仍有 `config/model_catalog.rs` 的正常读取者，不是主配置的旧路径回退。 |
| 调用统计与历史 JSONL，当前 Calls schema 13 | `CallsStore::prepare` 按既有启动策略构建索引；v2 checkpoint 导入走独立导入入口 | `legacy_auxiliary_usage` 和 `legacy_call_fences` 仍是 schema 13 的组成部分；保留 v1/v2/无版本日志的旧来源分类，费用未知不能推断为零或当前终态。 |
| 工作树 lease schema 2–4 → 5 | `studio/worktree/worktree_lease/migration` 由 Runtime 启动所有者调用 | 同一事务读取和升级待处理记录；保留端点证据限制，无端点的旧 SSH 记录不猜所有权。`studio/store/schema.rs` 的退役标记仍为正常删除准入提供隔离证据，不作为旧库回退。 |
| 当前 History／Current 中已支持的旧生产者负载 | `studio/producer_migration` 及各 producer 的表示边界 | 维护可以准备并发布外置资源；正常展示仍允许现有纯内存投影，不把旧 Plan／权限等已保存事实抹掉或回写。与把旧 History 表升级成当前结构不同。 |

## 本阶段的路径变化

- History 写端原先直接打开冻结库，`StateStore` 还承担旧 checkpoint 解码和导入。现在写端只请求准备 History，冻结库只在维护侧打开。恢复保留锁外来源探测和锁内重新验证；桌面显式维护不导入仅有 TOML 的会话。
- 主配置和 Profile 原先引用 `config/document_migration` 内的现役文档类型，现在从 `config/current_document` 编解码；`config/document_wire` 共享未改变的持久化字段，`document_migration` 的历史链汇入同一当前文档。普通加载的凭据恢复、解析和绑定校验共用一条路径；启动 journal 不改用普通加载处理。
- 旧租约在同一事务中归一成当前行，校验所有行，只写需要升级的行；删除历史行的第二次序列化和 hash 生成。Calls 的无 Agent 身份 sink 夹具只在测试编译中可见，不移除生产统计读取或旧调用日志解释。

Rust 体积以 [`runtime-source-baseline`](../../xtask/runtime-source-baseline.md) 的同工具版本比较。两个独占的 TOML 转换文件单列；现行 codec、共享字段、启动／准入编排和混合校验保留在生产分类。文件移动和重新分类不是源码删除。
